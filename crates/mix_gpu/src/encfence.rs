//! mac: `MIX_METAL_ENCODER_FENCES=deps` (off by default): an encoder starts
//! without waiting for the one before it where the port can prove it has to
//! wait for nothing.
//!
//! A frame is ~415 encoders (`gpupasses`' `stats/frame`), and today every one
//! of them but the first of its command buffer starts with
//! `waitForFence:local_fence` while the one before it ended with
//! `updateFence:local_fence` (`tools/macos/metal-bridge.sh`'s `COMPUTE`
//! `:5741`, `BLIT` `:5754`, `K_PASS` `:6397` and `END_COMPUTE`/`END_BLIT`/
//! `END_RENDER` `:5699`-`:5701`). The waits exist because the heaps and
//! textures are `MTLHazardTrackingModeUntracked`, so nothing else orders two
//! encoders — and each one is a point the GPU cannot overlap the next encoder
//! across. A fence is monotonic and one object per command buffer, so leaving
//! a wait out orders nothing: a later encoder that does wait still waits for
//! every encoder before it.
//!
//! **The rule.** Keep the wait when the encoder about to open
//!
//! * may read or write a resource one of the encoders since the last encoded
//!   wait wrote, or may write one of them read ([`Why::Conflict`]);
//! * may read anything the stream does not name while one of them wrote
//!   something it does name ([`Why::OwnRead`]);
//! * may write anything at all while one of them may have read something
//!   unnamed ([`Why::EarlierRead`]) — a write-after-read the GPU has to be
//!   ordered behind, or the earlier read sees the new bytes;
//! * may write anything the stream does not name while one of them touched
//!   anything at all ([`Why::OwnWrite`]);
//! * follows an encoder that may have written something unnamed
//!   ([`Why::EarlierWrite`]).
//!
//! Otherwise the wait is left out ([`SKIP`]). The command buffer's first
//! encoder is [`Why::First`]: the bridge already starts it without a wait,
//! because `local_fence` is created per command buffer.
//! The check covers subsequent commands that run inside the same encoder,
//! since its opening fence is their only wait on the preceding encoders.
//!
//! **What the stream names, and what it cannot.** A command's operands name
//! buffers, textures and attachments (see [`touches`]). Two things it cannot:
//!
//! * a shader that takes descriptors from the heap itself reads views no
//!   operand names (`mix_shader`'s `HostShader::heap`), and may write through
//!   them (`HostShader::heap_writes`). The recorder marks the command
//!   [`UNNAMED_READ`] and, when the program writes through the heap,
//!   [`UNNAMED_WRITE`]. This is the split that matters: the same program's
//!   binding poisoned *both* directions before, and a read-only program — a
//!   resolve, a sample, most pixel shaders — has no write to poison with.
//! * a title address in the operand or argument bytes names memory, not a
//!   handle. `Stream::fix_gpu`/`fix_bytes` mark the command, in the direction
//!   the recorder knows: a root view's pair index and raw address carry it
//!   (`ArgFix::PairIndex { uav }`, `ArgFix::Gpu { uav }`), and an index
//!   buffer's address in an operand is a read (`Stream::fix_gpu`'s
//!   `read_only`, which its two callers are). A direction the caller does not
//!   give is marked both ways.
//!
//! **Three habits keep it from being wrong, not just conservative.** Only a
//! wait the bridge really encodes may clear what is pending ([`certain`]), so
//! a command whose handler opens an encoder the walk cannot follow leaves the
//! set intact instead of letting a later encoder overlap work it depends on. A
//! command whose operand count is not the one the table reads names nothing
//! ([`shaped`]): reading a word that means something else would name the wrong
//! resource, and a missed conflict is the one error this rule may not make. And
//! a pass that makes the bridge encode work of its own before it opens (the
//! clamp batch of an indirect draw, a rectangle-list expansion) keeps its wait,
//! because the scratch it reads is not in the stream.
//!
//! Plain std, so its tests run on any host.

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// The switch, a mode rather than an on/off: `deps` is the rule, anything else
/// (and nothing) is every encoder waiting, as before.
const NAME: &str = "MIX_METAL_ENCODER_FENCES";

/// The switch a timing run sets: the line is printed under it too, so an A/B
/// reads both sides the same way.
const PERF: &str = "MIX_PERF_STATS";

/// Header bit 35, set by [`annotate`] on the command that opens an encoder the
/// bridge starts without `waitForFence:`. A header is `kind | length << 16`
/// (`metal::stream`), so the bit means nothing to the bridge unless it looks.
/// **Not bit 32**: that is `Stream::BARRIER_NO_INDIRECT_BIT`, the texture-only
/// barrier the bridge's clamp look-ahead crosses on.
pub(crate) const SKIP: u64 = 1 << 35;

/// `Stream::BARRIER_NO_INDIRECT_BIT` (header bit 32) as this module reads it:
/// the one barrier the bridge's clamp look-ahead may cross. Repeated because
/// `metal::stream` is the Windows build's; the assertion at the end of this
/// file pins the two.
const BARRIER_NO_INDIRECT: u64 = 1 << 32;

/// Header bit 33, set as a command is recorded when it reaches resources its
/// operands do not name and may *read* them: a program that takes descriptors
/// from the heap itself, a read-only root view, a title address with no
/// direction.
pub(crate) const UNNAMED_READ: u64 = 1 << 33;

/// Header bit 34, as above, when it may *write* them: a program that writes
/// through the heap, a writable root view, a title address with no direction.
pub(crate) const UNNAMED_WRITE: u64 = 1 << 34;

/// What a bound descriptor heap is to the programs that run with it, as far
/// as this rule can tell (`mix_shader`'s `HostShader::heap` and
/// `heap_writes`): the port records it on the command that binds the heap
/// (`metal::stream`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Heap {
    /// No program of the pipeline takes views from the heap itself: the
    /// binding is inert, and it names nothing.
    Unused,
    /// Some program takes views from it and none writes through them: the
    /// command reads resources its operands do not name, and writes none.
    Reads,
    /// Some program writes through it: the command may write any view the heap
    /// holds.
    Shared,
    /// The port has no program for a stage that binds it
    /// (`Shader::translated` is `None`), so what runs with the heap is not
    /// known: the command stays marked both ways.
    Unknown,
}

/// Whether the rule runs, read once.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let value = std::env::var(NAME).ok();
        let on = mode_of(value.as_deref()) == Mode::Deps;
        if on {
            tracing::info!(
                "{NAME}=deps: an encoder starts without waitForFence: where the port can prove it \
                 shares no resource with the encoders since the last wait, and keeps it where \
                 either side reaches what the stream does not name (a program reading or writing \
                 through a bound descriptor heap, a title address in the operands or the argument \
                 bytes); the frame line counts kept, why, and left out"
            );
        }
        on
    })
}

/// What [`NAME`] says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    /// Every encoder waits for the one before it, as it always has.
    Every,
    /// An encoder waits only for what it may touch: [`annotate`]'s rule.
    Deps,
}

/// `deps` is the rule; `1` is what a run that read the docs quickly types; every
/// other value, and no value, is off.
fn mode_of(value: Option<&str>) -> Mode {
    // Exactly the bridge's `fence_deps_get` (tools/macos/metal-bridge.sh): the
    // two must agree, or the port would set bits the bridge ignores.
    match value {
        Some("deps" | "1") => Mode::Deps,
        _ => Mode::Every,
    }
}

/// Waits kept since the last report.
static KEPT: AtomicU64 = AtomicU64::new(0);
/// …of those, kept while the previous encoder of the buffer had nothing before
/// it (the bridge starts it without a wait either way).
static FIRST: AtomicU64 = AtomicU64::new(0);
/// …of those, kept because both sides named a resource in common.
static CONFLICT: AtomicU64 = AtomicU64::new(0);
/// …of those, kept because an encoder before this one may have written
/// something unnamed. A program that writes through its heap puts every later
/// wait here.
static EARLIER_WRITE: AtomicU64 = AtomicU64::new(0);
/// …of those, kept because an encoder before this one may have read something
/// unnamed and this one writes. A pass that samples through its heap puts every
/// later writer here.
static EARLIER_READ: AtomicU64 = AtomicU64::new(0);
/// …of those, kept because this encoder may read unnamed what an earlier one
/// wrote by name.
static OWN_READ: AtomicU64 = AtomicU64::new(0);
/// …of those, kept because this encoder may write unnamed while an earlier one
/// touched anything.
static OWN_WRITE: AtomicU64 = AtomicU64::new(0);
/// …of those, kept because the bridge encodes a clamp batch or a
/// rectangle-list expansion before the pass opens, whose scratch it reads.
static CLAMP: AtomicU64 = AtomicU64::new(0);
/// Waits left out since the last report.
static SKIPPED: AtomicU64 = AtomicU64::new(0);

fn take(count: &AtomicU64) -> u64 {
    count.swap(0, Ordering::Relaxed)
}

/// What the rule decided since the last line, for the frame line's cadence.
/// Printed under `MIX_PERF_STATS` as well as under the switch, so an A/B reads
/// both sides the same way.
pub(crate) fn report(frame: u64) {
    if !on() && !crate::switch::on(PERF) {
        return;
    }
    let c = Counts {
        kept: take(&KEPT),
        first: take(&FIRST),
        conflict: take(&CONFLICT),
        earlier_write: take(&EARLIER_WRITE),
        earlier_read: take(&EARLIER_READ),
        own_read: take(&OWN_READ),
        own_write: take(&OWN_WRITE),
        clamp: take(&CLAMP),
        skipped: take(&SKIPPED),
    };
    if !on() && c.kept == 0 && c.skipped == 0 {
        return;
    }
    tracing::info!(
        frame,
        kept = c.kept,
        first = c.first,
        conflict = c.conflict,
        earlier_write = c.earlier_write,
        earlier_read = c.earlier_read,
        own_read = c.own_read,
        own_write = c.own_write,
        clamp = c.clamp,
        skipped = c.skipped,
        on = on(),
        "{NAME}: encoder waits kept and left out, and why a kept one was kept: the buffer's first \
         encoder (first=…), a resource both sides named (conflict=…), an encoder before this one \
         that may have written what its operands do not name (earlier_write=…), that may have read \
         what its operands do not name while this one writes (earlier_read=…), this one reading \
         unnamed what an earlier one wrote by name (own_read=…), this one writing unnamed while \
         an earlier one touched anything (own_write=…), or the bridge encoding a clamp batch the \
         pass then reads (clamp=…)"
    );
}

/// Which Metal encoder a command runs in. The bridge keeps at most one open,
/// and opening one ends the others.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Enc {
    Compute,
    Blit,
    Render,
}

/// The most resources one command's operands can name (16 vertex buffers, or a
/// pass's eight colour attachments, its depth and its stencil).
const MAX: usize = 20;
/// Resources a pending set holds before it stops believing it knows them.
const CAP: usize = 256;

/// What one command may touch: the handles its operands name, and whether it
/// reaches anything they do not.
#[derive(Clone, Copy, Debug)]
struct Touches {
    reads: [u64; MAX],
    writes: [u64; MAX],
    nreads: usize,
    nwrites: usize,
    reads_unnamed: bool,
    writes_unnamed: bool,
    /// The operand count is not the one this command's layout has, so nothing
    /// in it may be believed.
    malformed: bool,
}

impl Touches {
    fn none() -> Self {
        Touches {
            reads: [0; MAX],
            writes: [0; MAX],
            nreads: 0,
            nwrites: 0,
            reads_unnamed: false,
            writes_unnamed: false,
            malformed: false,
        }
    }

    fn read(&mut self, handle: u64) {
        self.push(handle, true);
    }

    fn write(&mut self, handle: u64) {
        self.push(handle, false);
    }

    fn push(&mut self, handle: u64, read: bool) {
        if handle == 0 {
            return;
        }
        let (set, n) = if read {
            (&mut self.reads, &mut self.nreads)
        } else {
            (&mut self.writes, &mut self.nwrites)
        };
        if *n == MAX {
            // More resources than one command's operands can name: not a
            // shape this rule understands, so it may be any of them.
            self.reads_unnamed = true;
            self.writes_unnamed = true;
            return;
        }
        set[*n] = handle;
        *n += 1;
    }

    /// The command reaches resources its operands do not name, in both
    /// directions.
    fn unnamed_both(&mut self) {
        self.reads_unnamed = true;
        self.writes_unnamed = true;
    }
}

/// Everything the encoders since the last encoded wait touched.
#[derive(Default)]
struct Pending {
    reads: Vec<u64>,
    writes: Vec<u64>,
    /// One of them may have written a resource its operands do not name.
    wrote_unnamed: bool,
    /// One of them may have read one: a later write of anything has to wait.
    read_unnamed: bool,
    /// One of them touched anything at all, named or not.
    touched: bool,
    /// More resources than [`CAP`]: the sets are no longer believed.
    lost: bool,
}

impl Pending {
    fn clear(&mut self) {
        self.reads.clear();
        self.writes.clear();
        self.wrote_unnamed = false;
        self.read_unnamed = false;
        self.touched = false;
        self.lost = false;
    }

    fn add(&mut self, t: &Touches) {
        if t.reads_unnamed || t.writes_unnamed {
            self.touched = true;
        }
        if t.writes_unnamed {
            self.wrote_unnamed = true;
        }
        if t.reads_unnamed {
            self.read_unnamed = true;
        }
        for &h in &t.reads[..t.nreads] {
            self.touched = true;
            if self.reads.len() >= CAP {
                self.lost = true;
                break;
            }
            if !self.reads.contains(&h) {
                self.reads.push(h);
            }
        }
        for &h in &t.writes[..t.nwrites] {
            self.touched = true;
            if self.writes.len() >= CAP {
                self.lost = true;
                break;
            }
            if !self.writes.contains(&h) {
                self.writes.push(h);
            }
        }
        // A set it stopped believing is a set that may hold either direction of
        // anything named since: the two buckets say so rather than forget.
        if self.lost {
            self.wrote_unnamed = true;
        }
    }
}

/// Why a wait was kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Why {
    /// This is the command buffer's first encoder: the bridge starts it without
    /// a wait whatever the stream says.
    First,
    /// The two sides named a resource in common.
    Conflict,
    /// An encoder before this one may have written something unnamed.
    EarlierWrite,
    /// This one may read unnamed what an earlier one wrote by name.
    OwnRead,
    /// This one writes, and an encoder before it may have read something
    /// unnamed: the write could land before that read.
    EarlierRead,
    /// This one may write unnamed while an earlier one touched anything.
    OwnWrite,
    /// The bridge encodes work of its own for this pass first (a clamp batch,
    /// a rectangle-list expansion) and the pass reads its scratch.
    Clamp,
}

/// What one command buffer's walk decided, and why the kept ones were kept.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Counts {
    kept: u64,
    first: u64,
    conflict: u64,
    earlier_write: u64,
    earlier_read: u64,
    own_read: u64,
    own_write: u64,
    clamp: u64,
    skipped: u64,
}

/// Whether an encoder that may touch `t` has to wait for what is pending.
fn owed(pending: &Pending, t: &Touches, first: bool) -> Option<Why> {
    if first {
        return Some(Why::First);
    }
    // An encoder since the last encoded wait may have written anything: it
    // could have written what this one touches.
    if pending.wrote_unnamed {
        return Some(Why::EarlierWrite);
    }
    let names_written = t.reads[..t.nreads].iter().any(|h| pending.writes.contains(h))
        || t.writes[..t.nwrites].iter().any(|h| pending.writes.contains(h));
    let writes_read = t.writes[..t.nwrites].iter().any(|h| pending.reads.contains(h));
    if names_written || writes_read {
        return Some(Why::Conflict);
    }
    // This one writes something, and an earlier encoder may have read what its
    // operands do not name: the write could land before that read.
    if (t.nwrites > 0 || t.writes_unnamed) && pending.read_unnamed {
        return Some(Why::EarlierRead);
    }
    // This one reads through a heap (or a title address): the views it takes
    // are not in the stream, so any named write before it may be what it reads.
    if t.reads_unnamed && !pending.writes.is_empty() {
        return Some(Why::OwnRead);
    }
    // …and if it writes through one, what it writes may be what any encoder
    // before it read or wrote.
    if t.writes_unnamed && pending.touched {
        return Some(Why::OwnWrite);
    }
    None
}

/// The resources one command names, from its kind and operands
/// (`metal::stream` has the layout of each; `tools/macos/metal-bridge.sh` the
/// same operand indices).
fn touches(kind: u64, o: &[u64], read: bool, write: bool) -> Touches {
    let at = |i: usize| o.get(i).copied().unwrap_or(0);
    let mut t = Touches::none();
    // A command that does not come with the operand count this table reads is
    // not one of these: naming a word that means something else would name the
    // wrong resource, and a missed conflict is the one error this rule may not
    // make.
    t.malformed = !shaped(kind, o);
    if t.malformed {
        t.unnamed_both();
        return t;
    }
    t.reads_unnamed = read;
    t.writes_unnamed = write;
    if kind == kind::DISPATCH {
        // pipeline, resource heap, sampler heap, arguments address, bytes,
        // groups x y z, threads x y z. The heaps are reached through their
        // contents, which the recorder marked (`UNNAMED_READ`/`UNNAMED_WRITE`).
    } else if kind == kind::COPY {
        t.read(at(0));
        t.write(at(2));
    } else if kind == kind::FILL {
        t.write(at(0));
    } else if kind == kind::PASS {
        // 8 × (texture, level | slice << 16, load | store << 8, colour…), then
        // the depth and the stencil attachment, then size and samples.
        for i in 0..8 {
            attachment(&mut t, at(5 * i), at(5 * i + 2));
        }
        for base in [40, 44] {
            attachment(&mut t, at(base), at(base + 2));
        }
    } else if kind == kind::ARGS {
        // stage, arguments address, bytes, resource heap, sampler heap: as a
        // dispatch, the stage's program is what says whether the heaps are
        // reached.
    } else if kind == kind::DRAW_INDEXED {
        // primitive, count, wide, index buffer, offset, instances, base
        // vertex, base instance.
        t.read(at(3));
    } else if kind == kind::DRAW_GEOMETRY {
        // kind, index address, …, sizes. The address is a title address the
        // recorder marks unnamed (`Stream::fix_gpu`), so it is not read here.
    } else if kind == kind::UPLOAD {
        // buffer, offset, row, image, texture, level, slice, origin, size.
        t.read(at(0));
        t.write(at(4));
    } else if kind == kind::DOWNLOAD {
        // texture, level, slice, origin, size, buffer, offset, row, image.
        t.read(at(0));
        t.write(at(9));
    } else if kind == kind::INDIRECT {
        // kind, arguments buffer, offset, stride, records, count buffer…
        t.read(at(1));
        t.read(at(5));
        // What it runs is a dispatch through its own heaps or a draw, and the
        // bridge clamps its records into its own scratch first.
        t.unnamed_both();
    } else if kind == kind::VERTEX_BUFFERS {
        // count, then per buffer: slot, buffer, offset, stride.
        for i in 0..at(0).min(16) as usize {
            t.read(at(2 + 4 * i));
        }
    } else if kind == kind::SYNC_DEPTH {
        t.read(at(1));
        t.write(at(2));
        // The twin's own texture is made and reached inside the bridge.
        t.unnamed_both();
    } else if kind == kind::AMBIENT {
        t.read(at(2));
        t.read(at(3));
        t.write(at(1));
        // Its cell and point buffers belong to the bridge.
        t.unnamed_both();
    } else if kind == kind::CLEAR_UAV {
        t.write(at(1));
    } else if kind == kind::PROBE_CLAMPED_MESH {
        t.write(at(0));
        // It copies out of the bridge's clamped scratch.
        t.unnamed_both();
    } else if kind == kind::COPY_TEXTURE {
        // source texture, …, destination texture, ….
        t.read(at(0));
        t.write(at(9));
    } else if kind == kind::COPY_DEPTH_PLANE {
        // The same, but through the bridge's own `depth_scratch`, in two blit
        // encoders (`metal-bridge.sh`'s `END_BLIT BLIT … END_BLIT BLIT`).
        t.read(at(0));
        t.write(at(9));
        t.unnamed_both();
    } else if kind == kind::EXPAND_RECTS_INDIRECT {
        // It binds the expansion the bridge encoded before the pass opened.
        t.unnamed_both();
    }
    t
}

/// Whether `o` holds the operands [`touches`] reads for `kind` (`metal::stream`
/// writes them, `tools/macos/metal-bridge.sh` rejects every other count).
fn shaped(kind: u64, o: &[u64]) -> bool {
    let n = o.len();
    let at = |i: usize| o.get(i).copied().unwrap_or(0) as usize;
    if kind == kind::DISPATCH {
        n == 11
    } else if kind == kind::COPY {
        n == 5
    } else if kind == kind::FILL {
        n == 4
    } else if kind == kind::PASS {
        n == 52
    } else if kind == kind::ARGS {
        n == 5
    } else if kind == kind::DRAW_INDEXED {
        n == 8
    } else if kind == kind::DRAW_GEOMETRY {
        n == 10
    } else if kind == kind::UPLOAD || kind == kind::DOWNLOAD {
        n == 13
    } else if kind == kind::INDIRECT {
        n == 16
    } else if kind == kind::VERTEX_BUFFERS {
        // count, then slot, buffer, offset and stride each.
        n == 1 + 4 * at(0).min(16)
    } else if kind == kind::SYNC_DEPTH {
        n == 5
    } else if kind == kind::AMBIENT {
        n == 9
    } else if kind == kind::CLEAR_UAV {
        n == 7
    } else if kind == kind::PROBE_CLAMPED_MESH {
        n == 2
    } else if kind == kind::COPY_TEXTURE || kind == kind::COPY_DEPTH_PLANE {
        n == 15
    } else if kind == kind::EXPAND_RECTS_INDIRECT {
        // slot, source, …, element count, elements.
        n == 8 + at(5).min(16)
    } else {
        true
    }
}

/// One render attachment: `load` 0 keeps what it holds, so the pass reads it;
/// `store` 1 keeps nothing, so the pass may not write it at all.
fn attachment(t: &mut Touches, texture: u64, actions: u64) {
    if texture == 0 {
        return;
    }
    if actions & 0xff == 0 {
        t.read(texture);
    }
    if actions >> 8 & 0xff != 1 {
        t.write(texture);
    }
}

/// The encoder a command may open. `None` where it runs in an encoder that is
/// already open, or in none (`tools/macos/metal-bridge.sh`'s macros). `open` is
/// what the walk believes is open, which `MIX_METAL_INLINE_COPY` needs.
fn opens(kind: u64, o: &[u64], open: Option<Enc>) -> Option<Enc> {
    let at = |i: usize| o.get(i).copied().unwrap_or(0);
    if kind == kind::DISPATCH {
        return Some(Enc::Compute);
    }
    if kind == kind::AMBIENT {
        // Only with `MIX_AMBIENT=estimate`: without it the bridge has no
        // pipelines and runs nothing ([`certain`] is what makes that safe).
        return Some(Enc::Compute);
    }
    if kind == kind::CLEAR_UAV {
        // Modes 0..=10 clear, and the bridge opens nothing for a target it has
        // no size for (`metal-bridge.sh`'s `if (!ca.w) break;` for a buffer and
        // `if (!ca.w || !ca.h)` for a view).
        let (w, h) = (at(3) & 0xffff_ffff, at(3) >> 32);
        let sizes = if at(0) == 0 { w != 0 } else if at(0) <= 10 { w != 0 && h != 0 } else { false };
        return (at(1) != 0 && sizes).then_some(Enc::Compute);
    }
    if kind == kind::INDIRECT {
        // A dispatch's records, not a draw's, and no records runs nothing.
        return (at(0) == 2 && at(4) != 0).then_some(Enc::Compute);
    }
    if kind == kind::SYNC_DEPTH {
        // The odd modes convert into the depth format with a compute pass, the
        // even ones copy it with a blit.
        return Some(if at(0) % 2 == 1 { Enc::Compute } else { Enc::Blit });
    }
    if kind == kind::COPY || kind == kind::FILL {
        // `MIX_METAL_INLINE_COPY=1`: a small copy or fill of one buffer runs in
        // the open compute encoder instead of a blit of its own, so no encoder
        // opens and no wait is encoded.
        if inline_copy() && open == Some(Enc::Compute) && inline_fits(kind, o) {
            return None;
        }
        return Some(Enc::Blit);
    }
    if kind == kind::UPLOAD
        || kind == kind::DOWNLOAD
        || kind == kind::COPY_TEXTURE
        || kind == kind::COPY_DEPTH_PLANE
        || kind == kind::PROBE_CLAMPED_MESH
    {
        return Some(Enc::Blit);
    }
    if kind == kind::PASS {
        return Some(Enc::Render);
    }
    None
}

/// The largest copy or fill `MIX_METAL_INLINE_COPY` keeps in the compute
/// encoder (the bridge's `INLINE_COPY_MAX`).
const INLINE_COPY_MAX: u64 = 256 << 10;

/// Whether `MIX_METAL_INLINE_COPY` is on (`tools/macos/metal-bridge.sh`'s
/// `inline_copy_on`).
fn inline_copy() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        // `inline_copy_on` wants a value that is set and not empty and not `0`;
        // `switch::on` treats an empty value as on, so this cannot use it.
        std::env::var_os("MIX_METAL_INLINE_COPY")
            .is_some_and(|v| !v.is_empty() && v != "0")
    })
}

/// The bridge's own test for running a copy or a fill in the open compute
/// encoder: small, one buffer, 4-byte aligned, and not overlapping itself.
fn inline_fits(kind: u64, o: &[u64]) -> bool {
    let at = |i: usize| o.get(i).copied().unwrap_or(0);
    if kind == kind::COPY {
        o.len() == 5
            && at(4) > 0
            && at(4) <= INLINE_COPY_MAX
            && ((at(1) | at(3) | at(4)) & 3) == 0
            && (at(0) != at(2) || at(1) + at(4) <= at(3) || at(3) + at(4) <= at(1))
    } else if kind == kind::FILL {
        o.len() == 4 && at(2) > 0 && at(2) <= INLINE_COPY_MAX && ((at(1) | at(2)) & 3) == 0
    } else {
        false
    }
}

/// Whether the walk can tell what the bridge left open after `kind`. Where it
/// cannot — a command whose handler opens an encoder only on some of its
/// operands, consumes more than one command, or needs a pipeline the bridge may
/// not have — a later encoder might be created where the walk says one is
/// already open. That matters because only a *real* wait may clear the pending
/// set: a kept wait the bridge never encoded would let the walk forget writes
/// that still have no fence between them and a later encoder.
fn certain(kind: u64) -> bool {
    !matches!(kind, x if x == kind::SYNC_DEPTH || x == kind::AMBIENT || x == kind::PROBE_CLAMPED_MESH)
}

/// Whether a kept wait for `kind` may clear the pending set. Two handlers can
/// return before they open anything, on state the walk cannot see: a clear
/// whose pipeline could not be made (`metal-bridge.sh`'s `if (!cp …) break;`),
/// and a depth-plane copy whose scratch is missing or too small (`if
/// (!depth_scratch) … break;`, `if (image * o[8] > depth_scratch.length) …`).
/// For those a kept wait may not have been encoded, so what is pending stays
/// pending: that costs a few later waits and cannot lose one.
fn clears_pending(kind: u64) -> bool {
    kind != kind::CLEAR_UAV && kind != kind::COPY_DEPTH_PLANE
}

/// Whether the pass whose body starts at `from` makes the bridge encode work
/// of its own before it opens: the clamp batch of an indirect draw, or a
/// rectangle-list expansion. Either writes the bridge's own `scratch`, which
/// the pass then reads, so the pass has to wait whatever else it touches.
///
/// The two look-aheads reach different distances and both are mirrored here,
/// because being short is the one error this may not make: the clamp batch
/// crosses render passes (`metal-bridge.sh`'s scan has no `K_PASS`/
/// `K_END_PASS` in its break list, so a pass's batch may clamp the indirects of
/// the passes after it), and the rectangle expansion stops at the next pass.
fn pass_reaches_scratch(words: &[u64], from: usize) -> bool {
    clamp_batch_possible(words, from) || rect_expansion_possible(words, from)
}

/// The bridge's clamp look-ahead, for the question this rule asks: does a batch
/// it encodes at this pass read an indirect command's arguments, and so write
/// the scratch the pass then reads? Mirrors `metal-bridge.sh`'s K_PASS scan
/// case for case; where the scan cannot decode a word it says yes.
fn clamp_batch_possible(words: &[u64], from: usize) -> bool {
    let mut i = from;
    while i < words.len() {
        let (kind, len) = (words[i] & 0xffff, (words[i] >> 16) & 0xffff);
        if len == 0 || i + len as usize > words.len() {
            return true;
        }
        let o = &words[i + 1..i + len as usize];
        let at = |n: usize| o.get(n).copied().unwrap_or(0);
        if kind == kind::INDIRECT {
            if len != 17 {
                return true;
            }
            // `if (w[i + 1] == 2) break;`: a compute dispatch's records stop
            // the batch.
            if at(0) == 2 {
                return false;
            }
            // `if (!clamped_at[k] && w[i + 5] && w[i + 2]) n_jobs++;`: records
            // counted at an argument buffer.
            if at(4) != 0 && at(1) != 0 {
                return true;
            }
        } else if kind == kind::BARRIER {
            // The batch may cross a texture-only barrier and nothing else.
            if words[i] & BARRIER_NO_INDIRECT == 0 {
                return false;
            }
        } else if kind == kind::DISPATCH
            || kind == kind::COPY
            || kind == kind::FILL
            || kind == kind::UPLOAD
            || kind == kind::DOWNLOAD
            || kind == kind::COPY_TEXTURE
            || kind == kind::SYNC_DEPTH
            || kind == kind::AMBIENT
            || kind == kind::CLEAR_UAV
        {
            return false;
        }
        i += len as usize;
    }
    false
}

/// The bridge's rectangle-expansion look-ahead: it stops at the next pass.
fn rect_expansion_possible(words: &[u64], from: usize) -> bool {
    let mut i = from;
    while i < words.len() {
        let (kind, len) = (words[i] & 0xffff, (words[i] >> 16) & 0xffff);
        if len == 0 || i + len as usize > words.len() {
            return true;
        }
        if kind == kind::END_PASS || kind == kind::PASS {
            return false;
        }
        if kind == kind::EXPAND_RECTS_INDIRECT {
            return true;
        }
        i += len as usize;
    }
    false
}

/// Whether the pass at `from` runs, under the encoder it is about to open, a
/// command that owes a wait against `pending`: its draws read the vertex and
/// index buffers and the views its stages take from a heap, and those marks are
/// on the commands *inside* the pass, not on the pass word the decision is made
/// at. A body it cannot follow keeps the wait.
fn pass_body_owes(pending: &Pending, words: &[u64], from: usize) -> Option<Why> {
    let mut i = from;
    while i < words.len() {
        let header = words[i];
        let (kind, len) = (header & 0xffff, (header >> 16) & 0xffff);
        if len == 0 || i + len as usize > words.len() {
            return Some(Why::EarlierWrite);
        }
        if kind == kind::END_PASS {
            return None;
        }
        let o = &words[i + 1..i + len as usize];
        let t = touches(kind, o, header & UNNAMED_READ != 0, header & UNNAMED_WRITE != 0);
        if let Some(why) = owed(pending, &t, false) {
            return Some(why);
        }
        i += len as usize;
    }
    // No end of pass: nothing after it can be trusted.
    Some(Why::EarlierWrite)
}

/// Check the commands that can share a compute or blit encoder with its opener.
/// The opener's fence is the only wait these commands get against prior encoders.
fn encoder_body_owes(pending: &Pending, words: &[u64], from: usize, enc: Enc) -> Option<Why> {
    let mut at = from;
    while at < words.len() {
        let header = words[at];
        let (kind, len) = (header & 0xffff, ((header >> 16) & 0xffff) as usize);
        if len == 0 || at + len > words.len() || !certain(kind) {
            return Some(Why::EarlierWrite);
        }
        let end = at + len;
        let operands = &words[at + 1..end];
        if !shaped(kind, operands) {
            return Some(Why::EarlierWrite);
        }
        if kind == kind::BARRIER && (enc == Enc::Blit || operands == [1]) {
            return None;
        }
        // A render pass can use the already-open compute encoder for its
        // clamp or rectangle expansion before it opens the render encoder.
        if enc == Enc::Compute && kind == kind::PASS && pass_reaches_scratch(words, end) {
            return Some(Why::Clamp);
        }
        if clears_pending(kind) && opens(kind, operands, Some(enc)).is_some_and(|next| next != enc) {
            return None;
        }
        let touched = touches(kind, operands, header & UNNAMED_READ != 0, header & UNNAMED_WRITE != 0);
        if let Some(why) = owed(pending, &touched, false) {
            return Some(why);
        }
        at = end;
    }
    None
}

/// Sets [`SKIP`] in the header of every command that opens an encoder the
/// bridge may start without waiting, and counts what it decided.
pub(crate) fn annotate(words: &mut [u64]) {
    if !on() {
        return;
    }
    let c = walk(words);
    KEPT.fetch_add(c.kept, Ordering::Relaxed);
    FIRST.fetch_add(c.first, Ordering::Relaxed);
    CONFLICT.fetch_add(c.conflict, Ordering::Relaxed);
    EARLIER_WRITE.fetch_add(c.earlier_write, Ordering::Relaxed);
    EARLIER_READ.fetch_add(c.earlier_read, Ordering::Relaxed);
    OWN_READ.fetch_add(c.own_read, Ordering::Relaxed);
    OWN_WRITE.fetch_add(c.own_write, Ordering::Relaxed);
    CLAMP.fetch_add(c.clamp, Ordering::Relaxed);
    SKIPPED.fetch_add(c.skipped, Ordering::Relaxed);
}

/// [`annotate`]'s rule over `words`. Clears the bit everywhere first, so
/// walking the same words twice decides once.
fn walk(words: &mut [u64]) -> Counts {
    let mut counts = Counts::default();
    let mut pending = Pending::default();
    let mut open: Option<Enc> = None;
    // Whether `open` is what the bridge has open ([`certain`]): while it is
    // not, no wait is left out and none is believed to have been encoded.
    let mut sure = true;
    let mut first = true;
    let mut i = 0;
    while i < words.len() {
        let header = words[i] & !SKIP;
        words[i] = header;
        let (kind, len) = (header & 0xffff, (header >> 16) & 0xffff);
        let (read, write) = (header & UNNAMED_READ != 0, header & UNNAMED_WRITE != 0);
        if len == 0 || i + len as usize > words.len() {
            break;
        }
        let (from, to) = (i + 1, i + len as usize);
        let o = &words[from..to];
        // A pass always opens a new render encoder; the others only when one
        // of their kind is not already open.
        let opening = opens(kind, o, open).filter(|&enc| enc == Enc::Render || open != Some(enc));
        let mut t = touches(kind, o, read, write);
        if kind == kind::END_PASS {
            // `END_RENDER` only: a compute or blit encoder a pass body opened
            // stays open, and one the walk did not expect leaves it unsure.
            if matches!(open, None | Some(Enc::Render)) {
                open = None;
                sure = true;
            }
        } else if !certain(kind) {
            sure = false;
        } else if kind == kind::BARRIER {
            // An operand of 1 ends the compute encoder to hand off through the
            // fence, and every barrier ends the blit encoder.
            if o.first() == Some(&1) && open == Some(Enc::Compute) {
                open = None;
            }
            if open == Some(Enc::Blit) {
                open = None;
            }
        } else if let Some(enc) = opening {
            // A pass that makes the bridge encode ahead has to wait for that
            // work too, whatever its attachments say, and whatever the pending
            // set holds: the clamp batch or the expansion is not in the stream,
            // and the pass reads what it wrote.
            let clamp = enc == Enc::Render && pass_reaches_scratch(words, to);
            if clamp {
                t.unnamed_both();
            }
            let why = if clamp {
                Some(Why::Clamp)
            } else if !sure {
                Some(Why::EarlierWrite)
            } else if let Some(why) = owed(&pending, &t, first) {
                Some(why)
            } else if enc == Enc::Render {
                // A pass's own body runs under this wait: the draws and the
                // arguments that follow the pass word are what reach the views
                // and buffers, and their marks are on those commands.
                pass_body_owes(&pending, words, to)
            } else {
                encoder_body_owes(&pending, words, to, enc)
            };
            match why {
                Some(why) => {
                    counts.kept += 1;
                    match why {
                        Why::First => counts.first += 1,
                        Why::Conflict => counts.conflict += 1,
                        Why::EarlierWrite => counts.earlier_write += 1,
                        Why::EarlierRead => counts.earlier_read += 1,
                        Why::OwnRead => counts.own_read += 1,
                        Why::OwnWrite => counts.own_write += 1,
                        Why::Clamp => counts.clamp += 1,
                    }
                    // Only a wait the bridge really encodes may clear what is
                    // pending; unsure, the set stays and every later decision
                    // is made against more than happened.
                    if sure && clears_pending(kind) {
                        pending.clear();
                    }
                }
                None => {
                    counts.skipped += 1;
                    words[i] |= SKIP;
                }
            }
            first = false;
            if enc == Enc::Render {
                // A pass always opens a render encoder, so what is open after
                // it is known again.
                sure = true;
            }
            open = Some(enc);
        }
        pending.add(&t);
        i = to;
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One command as the stream records it: a header word, then its operands.
    fn command(kind: u64, operands: &[u64]) -> Vec<u64> {
        let mut w = vec![kind | ((operands.len() as u64 + 1) << 16)];
        w.extend_from_slice(operands);
        w
    }

    /// A pass over `colors` (texture, `load | store << 8`), then the depth and
    /// the stencil attachment as `0`s, then size and samples.
    fn pass(colors: &[(u64, u64)]) -> Vec<u64> {
        let mut o = vec![0u64; 52];
        for (i, &(texture, actions)) in colors.iter().enumerate() {
            o[5 * i] = texture;
            o[5 * i + 2] = actions;
        }
        o[48] = 1920;
        o[49] = 1080;
        command(kind::PASS, &o)
    }

    fn end_pass() -> Vec<u64> {
        command(kind::END_PASS, &[])
    }

    /// A UAV clear the bridge really encodes: mode 1 (a writable view), a target,
    /// and a size — width in the low half of operand 3, height in the high
    /// (`metal-bridge.sh`'s `if (!ca.w || !ca.h) break;`).
    fn clear(handle: u64) -> Vec<u64> {
        command(kind::CLEAR_UAV, &[1, handle, 0, 16 | 16 << 32, 1, 0, 0])
    }

    fn copy(from: u64, to: u64) -> Vec<u64> {
        command(kind::COPY, &[from, 0, to, 0, 4096])
    }

    /// A dispatch with no heap reached (both operands 0, no marking).
    fn dispatch() -> Vec<u64> {
        command(kind::DISPATCH, &[1, 0, 0, 0, 0, 1, 1, 1, 8, 8, 1])
    }

    /// A dispatch whose program reads views it takes from the heap itself.
    fn dispatch_reading_heap() -> Vec<u64> {
        let mut w = dispatch();
        w[0] |= UNNAMED_READ;
        w
    }

    /// …and one that writes through them too.
    fn dispatch_writing_heap() -> Vec<u64> {
        let mut w = dispatch();
        w[0] |= UNNAMED_READ | UNNAMED_WRITE;
        w
    }

    fn stream(commands: &[Vec<u64>]) -> Vec<u64> {
        commands.concat()
    }

    /// The waits the rule left out, by the index of the command that opens the
    /// encoder.
    fn skipped_at(words: &mut [u64]) -> Vec<usize> {
        walk(words);
        let mut out = Vec::new();
        let mut i = 0;
        while i < words.len() {
            let len = ((words[i] >> 16) & 0xffff) as usize;
            assert_ne!(len, 0);
            if words[i] & SKIP != 0 {
                out.push(i);
            }
            i += len;
        }
        out
    }

    #[test]
    fn the_first_encoder_of_a_buffer_keeps_its_place() {
        // Two copies in a row share one blit encoder, so a pass is what puts a
        // boundary between them here.
        let c = walk(&mut stream(&[copy(1, 2), pass(&[(5, 0x01)]), end_pass(), copy(3, 4)]));
        // The bridge starts the buffer's first encoder without a wait; the pass
        // and the copy after it name nothing the encoder before them touched.
        assert_eq!((c.first, c.skipped), (1, 2));
    }

    /// Commands of one kind in a row run in the encoder already open, so they
    /// are not boundaries the rule decides on: it only looks at openings.
    #[test]
    fn a_second_copy_runs_in_the_open_blit_encoder() {
        let c = walk(&mut stream(&[copy(1, 2), copy(3, 4), copy(5, 6)]));
        assert_eq!((c.first, c.kept + c.skipped), (1, 1));
    }

    #[test]
    fn disjoint_named_sets_leave_the_wait_out() {
        // The clear writes 7; the copy reads 1 and writes 2.
        let mut w = stream(&[clear(7), copy(1, 2)]);
        let c = walk(&mut w);
        assert_eq!((c.first, c.skipped), (1, 1));
        assert_eq!(skipped_at(&mut stream(&[clear(7), copy(1, 2)])), vec![8], "the copy opens the blit encoder at word 8");
    }

    #[test]
    fn a_later_blit_reads_a_previous_encoders_write() {
        let mut commands = stream(&[clear(7), copy(1, 2), copy(7, 9)]);
        assert!(skipped_at(&mut commands).is_empty());
    }

    #[test]
    fn a_later_dispatch_reads_a_previous_encoders_write() {
        let mut commands = stream(&[copy(1, 2), dispatch(), dispatch_reading_heap()]);
        assert!(skipped_at(&mut commands).is_empty());
    }

    #[test]
    fn a_blit_barrier_ends_the_independent_encoder() {
        let mut commands = stream(&[clear(7), copy(1, 2), command(kind::BARRIER, &[]), copy(7, 9)]);
        assert_eq!(skipped_at(&mut commands), vec![8]);
    }

    #[test]
    fn a_read_of_what_was_written_keeps_the_wait() {
        // The clear writes 7 and the copy reads 7: without the wait it could
        // read a stale value.
        let c = walk(&mut stream(&[clear(7), copy(7, 9)]));
        assert_eq!((c.conflict, c.skipped), (1, 0));
    }

    #[test]
    fn a_write_of_what_was_written_keeps_the_wait() {
        let boundary = command(kind::BARRIER, &[1]);
        let c = walk(&mut stream(&[clear(7), boundary, clear(7)]));
        assert_eq!((c.conflict, c.skipped), (1, 0));
    }

    #[test]
    fn a_write_of_what_was_read_keeps_the_wait() {
        // The copy reads 7; the clear writes it: the write may land before the
        // read.
        let c = walk(&mut stream(&[copy(7, 9), clear(7)]));
        assert_eq!((c.conflict, c.skipped), (1, 0));
    }

    #[test]
    fn a_pass_of_disjoint_targets_leaves_the_wait_out() {
        // store = 0, load = 1 (clear): the pass writes 5 and reads nothing.
        let c = walk(&mut stream(&[clear(7), pass(&[(5, 0x01)]), end_pass()]));
        assert_eq!((c.first, c.skipped), (1, 1));
    }

    #[test]
    fn a_pass_that_loads_a_written_attachment_waits() {
        // load = 0 keeps what it holds, so the pass reads 5.
        let c = walk(&mut stream(&[clear(5), pass(&[(5, 0x00)]), end_pass()]));
        assert_eq!((c.conflict, c.skipped), (1, 0));
    }

    #[test]
    fn one_pass_writing_an_attachment_the_previous_one_cleared_waits() {
        let c = walk(&mut stream(&[pass(&[(5, 0x01)]), end_pass(), pass(&[(5, 0x01)]), end_pass()]));
        assert_eq!((c.conflict, c.skipped), (1, 0));
    }

    /// A pass that samples through its heap, and a pass after it that writes
    /// an attachment: the write could land before the sample.
    #[test]
    fn a_writer_waits_for_what_an_earlier_encoder_read_unnamed() {
        // A stage's arguments whose program takes views from the heap itself.
        let mut args = command(kind::ARGS, &[1, 0, 0, 0, 0]);
        args[0] |= UNNAMED_READ;
        let c = walk(&mut stream(&[pass(&[(5, 0x01)]), args, end_pass(), pass(&[(6, 0x01)]), end_pass()]));
        // The first pass is the buffer's first encoder; the second writes 6,
        // and the first may have read 6 through its heap.
        assert_eq!((c.first, c.earlier_read, c.skipped), (1, 1, 0));
    }

    #[test]
    fn a_program_reading_through_its_heap_waits_for_a_named_write() {
        // The clear wrote 7, and a handoff barrier separates the two compute
        // encoders; the dispatch reads views no operand names, so 7 may be one
        // of them.
        let boundary = command(kind::BARRIER, &[1]);
        let c = walk(&mut stream(&[clear(7), boundary.clone(), dispatch_reading_heap()]));
        assert_eq!((c.own_read, c.own_write, c.skipped), (1, 0, 0));
    }

    #[test]
    fn a_program_reading_through_its_heap_runs_after_a_reader() {
        // Two readers with nothing written between them: neither can see the
        // other's work, so the second starts without waiting. This is the
        // bucket the direction split exists for.
        let boundary = command(kind::BARRIER, &[1]);
        let c = walk(&mut stream(&[dispatch_reading_heap(), boundary, dispatch_reading_heap()]));
        assert_eq!((c.first, c.skipped, c.own_read), (1, 1, 0));
    }

    #[test]
    fn a_program_writing_through_its_heap_fences_the_next_encoder() {
        let c = walk(&mut stream(&[dispatch_writing_heap(), copy(1, 2)]));
        assert_eq!((c.earlier_write, c.skipped), (1, 0));
    }

    #[test]
    fn a_program_writing_through_its_heap_waits_for_what_was_touched() {
        // The copy wrote 3 and read 1: a write to an address the operand does
        // not name could land before either.
        let c = walk(&mut stream(&[copy(1, 3), dispatch_writing_heap()]));
        assert_eq!((c.own_read + c.own_write, c.skipped), (1, 0));
    }

    #[test]
    fn a_title_address_in_the_arguments_fences_both_ways() {
        // A title address with no direction the port records: the recorder
        // marks both bits (`Stream::fix_gpu`'s `read_only` is false there).
        let mut w = dispatch();
        w[0] |= UNNAMED_READ | UNNAMED_WRITE;
        let c = walk(&mut stream(&[w, copy(1, 2)]));
        assert_eq!((c.earlier_write, c.skipped), (1, 0));
    }

    #[test]
    fn a_title_address_read_only_leaves_the_next_encoder_alone() {
        // A root view the recorder knows is read (an index buffer's address):
        // it may read what was written, so a written resource keeps the wait,
        // and a reader after it does not.
        let mut w = dispatch();
        w[0] |= UNNAMED_READ;
        let c = walk(&mut stream(&[copy(1, 2), w.clone(), command(kind::BARRIER, &[1]), dispatch()]));
        assert_eq!((c.first, c.own_read, c.skipped), (1, 1, 1), "the read waits for the copy's write");
        // Nothing written before it: it starts without a wait.
        let c = walk(&mut stream(&[w, command(kind::BARRIER, &[1]), dispatch()]));
        assert_eq!((c.first, c.skipped), (1, 1));
    }

    #[test]
    fn a_pass_with_a_clamped_indirect_draw_waits() {
        // kind 1 (indexed draw), argument buffer 40, 3 records.
        let indirect = command(kind::INDIRECT, &[1, 40, 0, 20, 3, 41, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        let c = walk(&mut stream(&[clear(7), pass(&[(5, 0x01)]), indirect, end_pass()]));
        assert_eq!((c.kept, c.skipped, c.clamp), (2, 0, 1));
    }

    #[test]
    fn a_compute_boundary_opens_a_new_encoder() {
        let barrier = command(kind::BARRIER, &[1]);
        let c = walk(&mut stream(&[clear(7), barrier, clear(9)]));
        assert_eq!((c.first, c.skipped), (1, 1));
    }

    #[test]
    fn a_barrier_without_the_handoff_keeps_the_encoder_open() {
        // A scoped barrier inside an open compute encoder opens nothing, so the
        // second clear runs in the same encoder and there is no wait to decide.
        let barrier = command(kind::BARRIER, &[3]);
        let c = walk(&mut stream(&[clear(7), barrier, clear(9)]));
        assert_eq!((c.first, c.skipped), (1, 0));
    }

    #[test]
    fn a_skipped_wait_still_orders_against_everything_before_the_next_one() {
        // The fence is one object per buffer and a wait covers every encoder
        // that updated it, so leaving the middle wait out does not weaken the
        // last one: what the first encoder wrote is still ordered against the
        // third, which is what makes a skip safe at all.
        let words = &mut stream(&[clear(7), copy(3, 4), pass(&[(7, 0x00)]), end_pass()]);
        // 1 writes 7, 2 (skipped) names 3 → 4, 3 loads 7: the third waits.
        let c = walk(words);
        assert_eq!((c.first, c.skipped, c.conflict), (1, 1, 1));
        assert_eq!(skipped_at(&mut stream(&[clear(7), copy(3, 4), pass(&[(7, 0x00)]), end_pass()])), vec![8]);
    }

    #[test]
    fn a_twin_sync_makes_the_walk_conservative() {
        let sync = command(kind::SYNC_DEPTH, &[0, 7, 8, 64, 64]);
        let c = walk(&mut stream(&[
            clear(30),
            sync,
            // Disjoint from everything named so far, and still kept: what the
            // sync left open is not known, so no wait may be cleared.
            copy(1, 2),
            pass(&[(5, 0x01)]),
            end_pass(),
        ]));
        assert_eq!((c.kept, c.skipped), (3, 0));
    }

    #[test]
    fn a_command_of_another_shape_names_nothing() {
        // A copy with one operand too many: the walk may not read its words, so
        // it names nothing and may have touched anything.
        let odd = command(kind::COPY, &[1, 0, 2, 0, 4096, 7]);
        let c = walk(&mut stream(&[odd, dispatch(), copy(3, 4)]));
        // The dispatch waits for whatever the odd command may have touched; it
        // is a compute dispatch, so its own wait is one the walk can trust to
        // have been encoded, and the copy after it names nothing and skips.
        assert_eq!((c.earlier_write, c.skipped), (1, 1));
    }

    /// A clear's wait may not have been encoded (the bridge opens nothing for
    /// one whose pipeline it could not make), so it may not clear what is
    /// pending: the encoder after it waits for what the ones before it touched.
    #[test]
    fn a_clear_does_not_clear_what_is_pending() {
        let boundary = command(kind::BARRIER, &[1]);
        let c = walk(&mut stream(&[
            clear(7),
            boundary.clone(),
            clear(9),
            boundary,
            // Nothing between the clears and this copy wrote 7: if a clear had
            // cleared what was pending, 7 would be forgotten.
            copy(1, 7),
        ]));
        assert_eq!((c.skipped, c.conflict), (1, 1));
    }

    /// A copy through the bridge's own depth scratch, which its two blit
    /// encoders share: the next encoder may not be told those writes are done.
    #[test]
    fn a_depth_plane_copy_fences_the_next_encoder() {
        // 30 → 31 through the bridge's own scratch, disjoint from the clear.
        let plane = command(kind::COPY_DEPTH_PLANE, &[30, 0, 0, 0, 0, 0, 64, 64, 1, 31, 0, 0, 0, 0, 0]);
        let boundary = command(kind::BARRIER, &[1]);
        let c = walk(&mut stream(&[clear(7), boundary, plane, pass(&[(5, 0x01)]), end_pass()]));
        // The pass writes its own clear target and nothing names the scratch,
        // which is why the copy has to say it may have written anything.
        assert_eq!((c.earlier_write, c.skipped), (1, 0));
    }

    /// A depth-plane copy whose scratch is missing opens nothing and encodes no
    /// wait (`if (!depth_scratch) break;`), so it may not clear what is pending
    /// either — the copy itself keeps its wait, which is what makes the clearing
    /// question hard to see.
    #[test]
    fn a_depth_plane_copy_does_not_clear_what_is_pending() {
        let plane = command(kind::COPY_DEPTH_PLANE, &[30, 0, 0, 0, 0, 0, 64, 64, 1, 31, 0, 0, 0, 0, 0]);
        let boundary = command(kind::BARRIER, &[1]);
        let topology = || stream(&[clear(7), boundary.clone(), plane.clone(), boundary.clone(), copy(1, 2)]);
        let c = walk(&mut topology());
        // The copy names nothing the clear or the plane did. It is kept anyway:
        // the plane's wait may not have been encoded, so what is pending —
        // including the plane's own unnamed reach — survives it.
        assert_eq!((c.skipped, c.earlier_write), (0, 1));
    }

    /// The pass word names only its attachments; what its own draws and stages
    /// read arrives on the commands after it, under the same wait.
    #[test]
    fn a_pass_whose_body_reads_what_was_written_waits() {
        // A stage that samples through its heap, so 5 may be what the clear
        // wrote — even though the pass's attachment is 6.
        let mut args = command(kind::ARGS, &[1, 0, 0, 0, 0]);
        args[0] |= UNNAMED_READ;
        let c = walk(&mut stream(&[clear(5), pass(&[(6, 0x01)]), args, end_pass()]));
        assert_eq!((c.own_read, c.skipped), (1, 0));
    }

    /// …and a pass whose body names what was written waits for that too.
    #[test]
    fn a_pass_whose_body_draws_from_a_written_buffer_waits() {
        // The pass's own attachment 6 is disjoint from the copy's write of 4,
        // and its vertex buffer is 4: the draw reads what was written.
        let draw = command(kind::VERTEX_BUFFERS, &[1, 0, 4, 0, 16]);
        let c = walk(&mut stream(&[copy(1, 4), pass(&[(6, 0x01)]), draw, end_pass()]));
        assert_eq!((c.conflict, c.skipped), (1, 0));
    }

    /// The bridge's clamp batch at a pass crosses render passes, so a pass may
    /// read the clamped arguments of an indirect draw two passes later.
    #[test]
    fn a_pass_whose_batch_clamps_a_later_pass_waits() {
        let indirect = command(kind::INDIRECT, &[1, 40, 0, 20, 3, 41, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        // No indirect in the first pass's body, one in the second: the batch the
        // bridge encodes at the first still reads it.
        let c = walk(&mut stream(&[
            clear(7),
            pass(&[(5, 0x01)]),
            end_pass(),
            pass(&[(6, 0x01)]),
            indirect,
            end_pass(),
        ]));
        assert!(c.clamp >= 1, "the first pass's batch reads the second pass's indirect");
        assert_eq!(c.skipped, 0);
    }

    #[test]
    fn a_word_it_cannot_decode_leaves_the_rest_alone() {
        let mut w = stream(&[copy(1, 2), vec![0u64], copy(3, 4)]);
        let c = walk(&mut w);
        assert_eq!((c.first, c.skipped), (1, 0));
        assert_eq!(w.iter().filter(|&&word| word & SKIP != 0).count(), 0);
    }

    #[test]
    fn annotating_twice_decides_once() {
        let mut w = stream(&[clear(7), copy(1, 2)]);
        let first = skipped_at(&mut w);
        let second = skipped_at(&mut w);
        assert_eq!(first, second);
        assert_eq!(first.len(), 1);
    }

    #[test]
    fn the_switch_is_a_mode() {
        assert_eq!(mode_of(None), Mode::Every);
        assert_eq!(mode_of(Some("")), Mode::Every);
        assert_eq!(mode_of(Some("0")), Mode::Every);
        assert_eq!(mode_of(Some("every")), Mode::Every);
        assert_eq!(mode_of(Some("deps")), Mode::Deps);
        // Exactly what the bridge reads: no trimming, no other spelling.
        assert_eq!(mode_of(Some(" 1 ")), Mode::Every);
        assert_eq!(mode_of(Some("deps ")), Mode::Every);
        assert_eq!(mode_of(Some("1")), Mode::Deps);
    }

    /// The bridge's own test for keeping a copy or fill in the compute
    /// encoder: small, 4-byte aligned, inside one buffer.
    #[test]
    fn only_a_small_aligned_in_buffer_copy_is_inlined() {
        // 4 KiB, aligned, disjoint halves of one buffer.
        assert!(inline_fits(kind::COPY, &[7, 0, 7, 8192, 4096]));
        // Too big.
        assert!(!inline_fits(kind::COPY, &[7, 0, 7, 0, 512 << 10]));
        // Two buffers: the bridge's test allows it (the copy's source is what
        // has to be in bounds, and the pipeline reads and writes both).
        assert!(inline_fits(kind::COPY, &[7, 0, 8, 0, 4096]));
        // Overlapping.
        assert!(!inline_fits(kind::COPY, &[7, 0, 7, 16, 4096]));
        // Unaligned.
        assert!(!inline_fits(kind::COPY, &[7, 2, 7, 8192, 4096]));
        // A fill: aligned and small only.
        assert!(inline_fits(kind::FILL, &[7, 0, 4096, 0]));
        assert!(!inline_fits(kind::FILL, &[7, 2, 4096, 0]));
    }

    /// A header bit is the header's, not the kind's or the length's.
    #[test]
    fn the_bits_leave_the_kind_and_the_length_alone() {
        for bit in [SKIP, UNNAMED_READ, UNNAMED_WRITE] {
            assert_eq!(bit & 0xffff, 0);
            assert_eq!(bit & (0xffff << 16), 0);
        }
        assert_ne!(SKIP, UNNAMED_READ);
        assert_ne!(SKIP, UNNAMED_WRITE);
        assert_ne!(UNNAMED_READ, UNNAMED_WRITE);
    }
}

/// The command kinds [`touches`] and [`opens`] read, as `metal::stream`'s
/// `Kind` and `tools/macos/metal-bridge.sh`'s `K_*` number them. Repeated here
/// because `metal` is the Windows build's; the assertion below holds the two
/// together where both are compiled.
pub(crate) mod kind {
    pub(crate) const DISPATCH: u64 = 1;
    pub(crate) const BARRIER: u64 = 2;
    pub(crate) const COPY: u64 = 3;
    pub(crate) const FILL: u64 = 4;
    pub(crate) const PASS: u64 = 5;
    pub(crate) const END_PASS: u64 = 6;
    pub(crate) const ARGS: u64 = 13;
    pub(crate) const DRAW_INDEXED: u64 = 15;
    pub(crate) const DRAW_GEOMETRY: u64 = 19;
    pub(crate) const UPLOAD: u64 = 17;
    pub(crate) const DOWNLOAD: u64 = 18;
    pub(crate) const COPY_TEXTURE: u64 = 20;
    pub(crate) const INDIRECT: u64 = 21;
    pub(crate) const VERTEX_BUFFERS: u64 = 22;
    pub(crate) const SYNC_DEPTH: u64 = 23;
    pub(crate) const AMBIENT: u64 = 24;
    pub(crate) const CLEAR_UAV: u64 = 25;
    pub(crate) const EXPAND_RECTS_INDIRECT: u64 = 26;
    pub(crate) const PROBE_CLAMPED_MESH: u64 = 27;
    pub(crate) const COPY_DEPTH_PLANE: u64 = 28;
}

/// The numbers above are the stream's own: a stream that numbered a kind
/// differently would put these operands at another command.
#[cfg(windows)]
const _: () = {
    use crate::metal::stream::Kind;
    assert!(kind::DISPATCH == Kind::Dispatch as u64);
    assert!(kind::BARRIER == Kind::Barrier as u64);
    assert!(kind::COPY == Kind::Copy as u64);
    assert!(kind::FILL == Kind::Fill as u64);
    assert!(kind::PASS == Kind::Pass as u64);
    assert!(kind::END_PASS == Kind::EndPass as u64);
    assert!(kind::ARGS == Kind::Args as u64);
    assert!(kind::DRAW_INDEXED == Kind::DrawIndexed as u64);
    assert!(kind::DRAW_GEOMETRY == Kind::DrawGeometry as u64);
    assert!(kind::UPLOAD == Kind::Upload as u64);
    assert!(kind::DOWNLOAD == Kind::Download as u64);
    assert!(kind::COPY_TEXTURE == Kind::CopyTexture as u64);
    assert!(kind::INDIRECT == Kind::Indirect as u64);
    assert!(kind::VERTEX_BUFFERS == Kind::VertexBuffers as u64);
    assert!(kind::SYNC_DEPTH == Kind::SyncDepth as u64);
    assert!(kind::AMBIENT == Kind::Ambient as u64);
    assert!(kind::CLEAR_UAV == Kind::ClearUav as u64);
    assert!(kind::EXPAND_RECTS_INDIRECT == Kind::ExpandRectsIndirect as u64);
    assert!(kind::PROBE_CLAMPED_MESH == Kind::ProbeClampedMesh as u64);
    assert!(kind::COPY_DEPTH_PLANE == Kind::CopyDepthPlane as u64);
    assert!(BARRIER_NO_INDIRECT == crate::metal::stream::Stream::BARRIER_NO_INDIRECT_BIT);
    // And the bit this module sets is its own: nothing else in the stream's
    // header means it (`SKIP`, and the two directions).
    assert!(SKIP != crate::metal::stream::Stream::BARRIER_NO_INDIRECT_BIT);
    assert!(SKIP & 0xffff == 0 && SKIP & (0xffff << 16) == 0);
};
