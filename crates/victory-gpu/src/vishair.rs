//! mac: `VICTORY_VISHAIR_PROBE=1` reads the lock words of the emulated 64-bit
//! image atomics back out of the Metal path and says, every window, how many
//! were left taken and how many lanes ever gave one up; `VICTORY_VISHAIR_FIX=1`
//! runs the hair's visibility pass (`CS_VisHair`) in a compute encoder of its
//! own, so nothing that follows it in the command buffer can overlap the writes
//! it makes into its output texture.
//!
//! Why (`~/MIXVI-runs/vishair`): the strand draws are issued with millions of
//! instances and the strand buffers hold data, so the buzzed hair is lost after
//! the draw - in `CS_VisHair_969c6f85`'s output (`u10`, 1066x600, an
//! `RG32Uint` texture at `metal::format`'s `RG32_UINT`) or in whatever reads it.
//! That pass makes exactly one 64-bit image atomic, a `umax`, emulated under a
//! lock word (`victory_shader::emit`, "Atomic locks"), and the run evidence for
//! "no lane ever gave up a lock" does not exist on this path: the give-up count
//! is read by the D3D12 relay host only (`host::shadow::take_gave_up`,
//! `host::free_locks`), and no run has used it. Meanwhile every texture of the
//! port is `MTLHazardTrackingModeUntracked` (`tools/macos/metal-bridge.sh`) and
//! compute encoders default to `MTLDispatchTypeConcurrent`, so a pass's output
//! is ordered against what follows it by the barriers and fences the command
//! stream carries, not by Metal.
//!
//! So this is two things a run can use, and nothing else:
//!
//! - **`VICTORY_VISHAIR_PROBE=1`**: one line a window, the words at
//!   [`ATOMIC_LOCKS_AT`] and [`ATOMIC_LOCKS_GAVE_UP_AT`] of the bitmap buffer
//!   the Metal path binds at `u1` (`metal::pages::view_writes`), read from the
//!   CPU side of that shared buffer: `taken` lock words at the window's tick,
//!   and `gave_up` lanes in the window and since the run began. A lane past its
//!   bound goes on without the lock, so its update can be lost; a word left
//!   taken never frees again on this path, which would make every later atomic
//!   on it give up. `islands` is the other switch's count.
//! - **`VICTORY_VISHAIR_FIX=1`**: a compute boundary (the bridge ends the
//!   encoder and the next one waits on the submission's fence,
//!   `metal-bridge.sh`'s `compute_boundary`) before and after the hair's
//!   visibility pass. Its output is then complete before anything after it can
//!   run, whatever the title did or did not barrier. Cost: two encoder
//!   boundaries a dispatch of that program - the pass runs ~90 times a frame
//!   (`VICTORY_GPU_PASS_STATS` counted `CS_VisHair calls=89.7`), so this is an
//!   A/B switch and not a default.
//!
//! The rules are plain std, so their tests run everywhere.

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use victory_shader::emit::{ATOMIC_LOCKS, ATOMIC_LOCKS_AT, ATOMIC_LOCKS_GAVE_UP_AT};
#[cfg(any(windows, test))]
use victory_shader::emit::VIEW_WRITES_BYTES;

/// Lock words left taken and lanes that gave one up, as the buffer holds them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Locks {
    /// Lock words not zero at the read: a lane holds one, or one was left.
    pub(crate) taken: u32,
    /// Lanes that waited out their bound and went on without a lock, since
    /// the run began (the word only ever grows).
    pub(crate) gave_up: u32,
}

/// What the lock words of `words` - the dwords of the bitmap buffer the shaders
/// take at `u1`, [`VIEW_WRITES_BYTES`] of them - say. The pages and the read
/// marks before the lock words, and the give-up count after them, are not
/// counted as taken.
pub(crate) fn count_words(words: &[u32]) -> Locks {
    let first = (ATOMIC_LOCKS_AT / 4) as usize;
    let end = (first + ATOMIC_LOCKS as usize).min(words.len());
    let taken = words.get(first..end).map_or(0, |w| w.iter().filter(|&&x| x != 0).count() as u32);
    let gave_up = words.get((ATOMIC_LOCKS_GAVE_UP_AT / 4) as usize).copied().unwrap_or(0);
    Locks { taken, gave_up }
}

/// Whether the hair's visibility pass is `hash`: the program
/// [`crate::hair_probe::is_vis`] names, kept in one place.
pub(crate) fn is_vis(hash: &str) -> bool {
    crate::hair_probe::is_vis(hash)
}

/// The register the pass writes its output through: `u10`, 1066x600
/// `RG32Uint`, the tile visibility buffer the hair is resolved from
/// (`~/MIXVI-runs/vishair/report.md` §1).
pub(crate) const OUT_REGISTER: u32 = 10;

/// Whether `register` is the pass's output slot.
pub(crate) fn is_out(register: u32) -> bool {
    register == OUT_REGISTER
}

/// Whether `VICTORY_VISHAIR_CLEAR` is on, read once: zero the pass's output
/// texture before its first pass of a frame.
pub(crate) fn clearing() -> bool {
    static CLEAR: OnceLock<bool> = OnceLock::new();
    *CLEAR.get_or_init(|| {
        let on = crate::switch::on("VICTORY_VISHAIR_CLEAR");
        if on {
            tracing::info!(
                "VICTORY_VISHAIR_CLEAR=1: the hair's visibility output (u10) is zeroed once a \
                 frame, before its first pass writes it, with the clear kernel a \
                 ClearUnorderedAccessView of that slot would use"
            );
        }
        on
    })
}

/// Whether anything here counts at all: the counters below are one OnceLock
/// read away when no switch names them.
pub(crate) fn counting() -> bool {
    on() || fix() || clearing()
}

/// What one `ClearUnorderedAccessView*` of the command stream did, as the
/// clear body (`crate::list::metal::clear_unordered`) settled it. Every one of
/// its silent `return`s has a name here, so a run can say whether the title
/// asks for `u10` to be cleared and whether the port carried it out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Clear {
    /// The clear kernel ran on a texture view: the case `u10` would take.
    Texture,
    /// The clear kernel ran on title memory's own bytes (a buffer's).
    Memory,
    /// No values, or a view that is neither unordered nor placed.
    UnknownView,
    /// An unordered view of a texture the port could not make or find (the
    /// cache's cap, a descriptor with no memory behind it).
    NoTexture,
    /// A depth/stencil texture with no writable twin, or a plane it lacks.
    NoTwin,
    /// The texture's format is not shader-writable.
    NotWritable,
    /// No Metal view of it in the view's format, kind and range.
    NoView,
    /// A buffer clear whose range came out empty.
    EmptyRange,
}

impl Clear {
    /// Every kind, for the window's line.
    pub(crate) const ALL: [Clear; 8] = [
        Clear::Texture,
        Clear::Memory,
        Clear::UnknownView,
        Clear::NoTexture,
        Clear::NoTwin,
        Clear::NotWritable,
        Clear::NoView,
        Clear::EmptyRange,
    ];

    /// How the line names it.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Clear::Texture => "texture",
            Clear::Memory => "memory",
            Clear::UnknownView => "no-view",
            Clear::NoTexture => "no-texture",
            Clear::NoTwin => "no-twin",
            Clear::NotWritable => "not-writable",
            Clear::NoView => "no-metal-view",
            Clear::EmptyRange => "empty-range",
        }
    }
}

/// Clears of a kind in the window.
static CLEARS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];

/// One `ClearUnorderedAccessView*` the command stream carried, by how the
/// clear body settled it.
pub(crate) fn note_clear(what: Clear) {
    if !counting() {
        return;
    }
    CLEARS[what as usize].fetch_add(1, Ordering::Relaxed);
}

/// The door a write into title memory came through, for the window's line. A
/// render target is a private texture on this path, so bytes a write puts at
/// its console address are not bytes the target holds: that is the class
/// [`note_write`] counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Write {
    /// A buffer copy (`copy_memory`, `CopyBufferRegion`).
    Copy,
    /// A value write (`WriteBufferImmediate`, `WriteValue`).
    Value,
    /// A fill or clear kernel over title memory (a buffer `ClearUnorderedAccessView`).
    Fill,
    /// A discard of a texture in that memory (`DiscardResource`, a no-op here).
    Discard,
}

impl Write {
    /// Every kind, for the window's line.
    pub(crate) const ALL: [Write; 4] = [Write::Copy, Write::Value, Write::Fill, Write::Discard];

    /// How the line names it.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Write::Copy => "copy",
            Write::Value => "value",
            Write::Fill => "fill",
            Write::Discard => "discard",
        }
    }
}

/// Writes of a kind over a live render target's span in the window.
static OVER_TARGET: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Writes of a kind over the pass's own output span in the window.
static OVER_OUT: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

/// Title memory of the pass's output texture, learned from the slot a dispatch
/// binds ([`note_out`]): what [`note_write`] matches against and what the
/// window's line samples.
static OUT: Mutex<Option<(usize, usize)>> = Mutex::new(None);

/// The pass's output texture lies in title memory `[memory, memory + len)`:
/// recorded from its slot, under the probe.
#[cfg(windows)]
pub(crate) fn note_out(memory: usize, len: usize) {
    if !counting() {
        return;
    }
    *OUT.lock().unwrap_or_else(|e| e.into_inner()) =
        (memory != 0 && len != 0).then_some((memory, memory.saturating_add(len)));
}

/// Clears that landed on the pass's own output texture, in the window.
static CLEARS_OUT: AtomicU64 = AtomicU64::new(0);

/// A clear kernel that ran on the texture at title memory `[memory, memory +
/// len)`: whether that texture is the pass's own output.
#[cfg(windows)]
pub(crate) fn note_clear_out(memory: usize, len: usize) {
    if !counting() || memory == 0 || len == 0 {
        return;
    }
    let out = *OUT.lock().unwrap_or_else(|e| e.into_inner());
    if out.is_some_and(|(start, end)| crate::alias_blame::overlaps(memory, len, (start, end))) {
        CLEARS_OUT.fetch_add(1, Ordering::Relaxed);
    }
}

/// mac (`VICTORY_VISHAIR_PROBE`): a `DiscardResource` of `resource`, counted
/// when the texture's memory is inside a live render target's span. The region
/// is not read: the line counts discards, not their rectangles.
#[cfg(windows)]
pub(crate) fn note_discard(resource: crate::object::This) {
    if !counting() {
        return;
    }
    let Some((memory, _)) = crate::resource::texture_memory(resource) else { return };
    let Some((_, _, size)) = crate::resource::title_texture(resource) else { return };
    note_write(Write::Discard, memory as usize, size);
}

/// A write of `kind` into title memory `[memory, memory + len)`, counted when
/// it overlaps a live render target's span - the target's texture never sees
/// those bytes - and again when it overlaps the pass's own output's span.
#[cfg(windows)]
pub(crate) fn note_write(kind: Write, memory: usize, len: usize) {
    if !counting() || memory == 0 || len == 0 {
        return;
    }
    let out = *OUT.lock().unwrap_or_else(|e| e.into_inner());
    if crate::metal::texture::target_span_overlapping(memory, len).is_none() {
        return;
    }
    OVER_TARGET[kind as usize].fetch_add(1, Ordering::Relaxed);
    if out.is_some_and(|(start, end)| crate::alias_blame::overlaps(memory, len, (start, end))) {
        OVER_OUT[kind as usize].fetch_add(1, Ordering::Relaxed);
    }
}

/// The object record `CS_VisHair` reads its own work from: `t71` holds 336
/// bytes (`0x150`) an object, indexed by the fourth root constant (`s9`,
/// `s_mul_i32 s42, s9, 0x150` at code offset 0x34). The program's own text is
/// `~/MIXVI-runs/vishair/vishair.sp3.txt`.
pub(crate) const RECORD: usize = 0x150;

/// The dword of a record the shader reads where, as the console program
/// reads them (`vishair.sp3.txt`; offsets are inside the 336-byte record).
pub(crate) const REC_N: usize = 0x54;
pub(crate) const REC_INSTANCE: usize = 0x58;
pub(crate) const REC_MASK: usize = 0x8c;
pub(crate) const REC_A: usize = 0x104;
pub(crate) const REC_B: usize = 0x10c;
/// Where the object's strands start in `t73`, as the two programs read it:
/// `+0x6c` when the first root constant is 0, else `+0x7c + +0x80 * (flag - 1)`
/// (`VS_HairStrandGeometry` `0x00a4`-`0x00f0`, `CS_VisHair` `0x0176`-`0x01bc`).
/// A window's buffer holds every object's strands, so a walk that starts at the
/// buffer's head samples whichever object comes first.
pub(crate) const REC_BASE: usize = 0x7c;
pub(crate) const REC_BASE_STEP: usize = 0x80;
pub(crate) const REC_BASE_ONE: usize = 0x6c;

/// The value `CS_VisHair` decides a whole strand from: the last record of a
/// strand in `t73` (16 bytes a record) must hold an `f16` above `1e-4` at
/// `+12`, or every thread of that strand ends at code offset `0x230` (the test
/// is at `0x228`).
pub(crate) const STRAND_RECORD: usize = 16;
pub(crate) const STRAND_TAIL: usize = 12;

/// What `CS_VisHair` works out about itself before it renders a strand, read
/// from the bytes it reads (`t71`'s object record, `t73`'s strand records).
///
/// Every one of these is a gate the pass exits on: `strands * (n - 1)` is the
/// thread index it compares a lane against (`0xbc`..`0xc0`), `mask` is the 2x2 pixel
/// parity it dithered the write through (`0xb40`..`0xb70`), `instance` picks
/// the transform it projects with (`s1 = rec[0x58] * 0xb0`), and `alive` of
/// `looked` strands is the strand-width cull at `0x228`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Gates {
    /// Which object record of `t71` this dispatch reads (`s9`).
    pub(crate) task: u32,
    /// Records a strand: one a segment, and the last of them is the one the
    /// strand-width cull reads.
    pub(crate) n: u32,
    /// Strands the object has, the two counts at `0x104` and `0x10c` added: the
    /// shader asks for `strands * (n - 1)` threads, one a segment.
    pub(crate) strands: u32,
    /// Where the object's strands start in the strand buffer
    /// ([`strand_base`]): a walk that starts at the buffer's head reads
    /// another object's strands.
    pub(crate) base: u64,
    /// The 2x2 pixel parity mask in the record's top byte at `0x8c`: a pixel
    /// whose bit is clear is never written (`0xb40`..`0xb70`).
    pub(crate) mask: u32,
    /// The instance whose transform it projects the strand with (`0x58`).
    pub(crate) instance: u32,
    /// Strands of this object whose last record holds an `f16` above `1e-4`
    /// (`0x228`), and how many were looked at.
    pub(crate) alive: u32,
    pub(crate) looked: u32,
}

/// The dword at byte `at` of `bytes`, if it is all there.
fn word(bytes: &[u8], at: usize) -> Option<u32> {
    let slice = bytes.get(at..at + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// An `f16`'s bits above `1e-4` (`0x38d1b717`): whether the cull at `0x228`
/// keeps the lane. The shader compares the `f16` widened to `f32` against that
/// constant, which rounds to `0x068e` in `f16` (1678, one above the nearest
/// `f16` at or below it), so anything above is greater and anything else is
/// not.
/// The strands a window's reading of `t73` looks at: the first of them, a
/// sample of the work rather than all of it (each is `n` records of 16 bytes).
pub(crate) const LOOKED: usize = 64;

pub(crate) fn tail_kept(bits: u16) -> bool {
    bits & 0x8000 == 0 && bits > 1677
}

/// The records a strand has, out of its object record's `0x54`: `flag` (the
/// root constants' first dword) picks the byte, and the two programs that read
/// it pick the same one the same way. `CS_VisHair` (`vishair.sp3.txt`) loads
/// `0x54` into `s0` at code offset 92, takes bits 16-23 with
/// `s_bfe_u32 s8, s0, lit(0x00080010)` at 104 and bits 24-31 with
/// `s_lshr_b32 s3, s0, 24` at 112, then keeps bits 16-23 when `s6` is 0
/// (`s_cselect_b64 s[0:1], exec, 0` at 124, `v_cndmask_b32 v1, s3, v1,
/// s[0:1]` at 160) and bits 24-31 otherwise. `VS_HairStrandGeometry` branches
/// the other way round on the same question: `s_cmp_eq_u32 s10, 0` at `0x0088`
/// with `s_cbranch_scc1` at `0x00a0` takes the bits 16-23 path
/// (`s_bfe_u32 s12, s10, lit(0x00080010)` at `0x011c`) when the first root
/// constant is 0, and `s_lshr_b32 s12, s12, 24` at `0x00d8` when it is not.
/// One rule for both, and it is the byte the programs use, not the other one.
pub(crate) fn strand_count(record: &[u8], flag: u32) -> Option<u32> {
    let counts = word(record, REC_N)?;
    Some(if flag == 0 {
        (counts >> 16) & 0xff
    } else {
        counts >> 24
    })
}

/// Where the object's strands start in the strand buffer: `+0x6c` when the
/// first root constant is 0, else `+0x7c + +0x80 * (flag - 1)`, the two forms
/// `VS_HairStrandGeometry` (`0x00a4`-`0x00f0`) and `CS_VisHair`
/// (`0x0176`-`0x01bc`) take. The buffer a window reads holds every object's
/// strands, so a walk that starts at its head samples whichever object comes
/// first, not the one the draw reads.
pub(crate) fn strand_base(record: &[u8], flag: u32) -> Option<u64> {
    if flag == 0 {
        return Some(u64::from(word(record, REC_BASE_ONE)?));
    }
    let base = u64::from(word(record, REC_BASE)?);
    let step = u64::from(word(record, REC_BASE_STEP)?);
    Some(base.wrapping_add(step.wrapping_mul(u64::from(flag.wrapping_sub(1)))))
}

/// The byte offset of strand `i`'s tail in the object's strand buffer:
/// `base + i * stride + (n - 1) * 16 + 12`, which is what the vertex program
/// loads at `0x02d4`-`0x02ec` and the compute pass at `0x020c`-`0x0224`.
fn tail_at(base: u64, stride: usize, n: u32, i: usize) -> Option<usize> {
    let at = usize::try_from(base).ok()?;
    at.checked_add(i.checked_mul(stride)?)?
        .checked_add((n as usize - 1).checked_mul(STRAND_RECORD)? + STRAND_TAIL)
}

/// What the pass's own bytes say about this dispatch's work: `None` when the
/// record is not all there, which is what a record outside the buffer or a
/// buffer without the slot looks like. `flag` is the root constants' first
/// dword (`s6`), which picks the byte of `0x54` that is the record count
/// ([`strand_count`]) and which form the strand base takes ([`strand_base`]).
pub(crate) fn gates(record: &[u8], strands: &[u8], flag: u32) -> Option<Gates> {
    let n = strand_count(record, flag)?;
    let mut out = Gates {
        task: 0,
        n,
        base: 0,
        strands: word(record, REC_A)?.wrapping_add(word(record, REC_B)?),
        mask: (word(record, REC_MASK)? >> 24) & 0xf,
        instance: word(record, REC_INSTANCE)?,
        alive: 0,
        looked: 0,
    };
    let base = strand_base(record, flag)?;
    out.base = base;
    // A strand is `n` records of 16 bytes; the cull reads the last of them.
    let stride = STRAND_RECORD.checked_mul(n as usize)?;
    if stride == 0 {
        return Some(out);
    }
    let tails = (strands.len() as u64).saturating_sub(base) / stride as u64;
    out.looked = tails.min(LOOKED as u64) as u32;
    for i in 0..out.looked as usize {
        let Some(at) = tail_at(base, stride, n, i) else { break };
        let Some(half) = strands.get(at..at + 2) else { break };
        if tail_kept(u16::from_le_bytes([half[0], half[1]])) {
            out.alive += 1;
        }
    }
    Some(out)
}

/// What the strand records say about the two half floats the strand hair's
/// vertex program reads its ribbon width from (`VS_HairStrandGeometry`,
/// `1df91ec81a678fd0`, `~/MIXVI-runs/vishair/hairstrand.vs.txt`):
///
/// - each strand's own half is the low 16 bits of the dword at [`STRAND_TAIL`]
///   of its **last** record, loaded at `0x02e0` and widened at `0x02ec`; a
///   strand at or below `1e-4` takes the `v_cndmask` path at `0x0604`-`0x0614`
///   and exports `(-4, -4, 0, 1)`, which clips away (the test is `0x03d4`);
/// - the ribbon's **seed** is not in the records at all: it is bits 16-31 of
///   the draw's third root constant, shifted down at `0x0084` and widened at
///   `0x02b4`, and the program scales it by `1/256` (`0x0350`) and by the
///   segment's length before clamping the product to `[1e-6, 0.01]` world
///   units (`0x0500`, `0x0510`).
///
/// The seed is per draw, so it is the window's ([`WidthSeeds`]); this is the
/// records' own half, sampled over the first [`LOOKED`] strands of the
/// captured bytes.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Strands {
    /// Records a strand (`strand_count`), so the bytes between one strand and
    /// the next are `n * 16`.
    pub(crate) n: u32,
    /// Where the object's strands start in the captured bytes
    /// ([`strand_base`]), as the line prints it.
    pub(crate) base: u64,
    /// Strands looked at.
    pub(crate) looked: u32,
    /// Of those, the ones whose own half is at or below `1e-4`: the program
    /// clips them away whatever the ribbon width is.
    pub(crate) culled: u32,
    /// The own half of those strands, the least, the median and the most, as
    /// the `f16` values they are.
    pub(crate) halves: (f32, f32, f32),
}

/// `bits` as an `f16`'s value.
fn value16(bits: u16) -> f32 {
    let (sign, exp, man) = ((bits >> 15) as u32, ((bits >> 10) & 0x1f) as i32, (bits & 0x3ff) as f32);
    let v = match exp {
        0 => man * 2f32.powi(-24),
        31 if man != 0.0 => f32::NAN,
        31 => f32::INFINITY,
        e => (1.0 + man / 1024.0) * 2f32.powi(e - 15),
    };
    if sign == 1 { -v } else { v }
}

/// The strands' own half out of the captured `t73` bytes: `None` when the
/// object record is not there to say how many records a strand has.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn strand_widths(record: &[u8], strands: &[u8], flag: u32) -> Option<Strands> {
    let n = strand_count(record, flag)?;
    let base = strand_base(record, flag)?;
    let mut out = Strands {
        n,
        base,
        ..Strands::default()
    };
    let stride = STRAND_RECORD.checked_mul(n as usize)?;
    if stride == 0 {
        return Some(out);
    }
    let tails = ((strands.len() as u64).saturating_sub(base) / stride as u64) as usize;
    let mut halves: Vec<f32> = Vec::new();
    for i in 0..tails.min(LOOKED) {
        let Some(at) = tail_at(base, stride, n, i) else {
            break;
        };
        let Some(half) = strands.get(at..at + 2) else {
            break;
        };
        let bits = u16::from_le_bytes([half[0], half[1]]);
        if !tail_kept(bits) {
            out.culled += 1;
        }
        halves.push(value16(bits));
    }
    out.looked = halves.len() as u32;
    if !halves.is_empty() {
        halves.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        out.halves = (halves[0], halves[halves.len() / 2], halves[halves.len() - 1]);
    }
    Some(out)
}

/// One window's strand draws' ribbon width seeds: the `f16` in bits 16-31 of
/// each draw's third root constant merged into a translation override
/// (`VICTORY_HAIR_WIDTH_SCALE`, `victory_shader::emit`).
#[derive(Debug, Default)]
struct WidthSeeds {
    /// The least and the most seed the window's draws asked for.
    low: Option<f32>,
    high: Option<f32>,
    /// The last one's bits, as the line prints them.
    bits: Option<u16>,
    /// The window's first draw's four root constants: which object record
    /// (`[3]`) and which count byte (`[0]`) the copied records belong to.
    first: Option<[u32; 4]>,
    draws: u64,
}

/// mac (`VICTORY_VISHAIR_PROBE`): the root constants of one strand draw, whose
/// third dword holds the ribbon width's seed in its high half.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn note_strand_constants(constants: [u32; 4]) {
    if !on() {
        return;
    }
    let seed = value16((constants[2] >> 16) as u16);
    let mut w = WIDTH.lock().unwrap_or_else(|e| e.into_inner());
    w.draws += 1;
    w.bits = Some((constants[2] >> 16) as u16);
    w.low = Some(w.low.map_or(seed, |low| low.min(seed)));
    w.high = Some(w.high.map_or(seed, |high| high.max(seed)));
    w.first.get_or_insert(constants);
}

/// One window's width reading as its line prints it: what the strand records'
/// own half is, what the draw's seed is, and the segment length at which the
/// program's clamp takes over.
///
/// The width the program renders is `min(0.01, max(1e-6, seed / 256 * length))`
/// world units, with `length` the segment's in the space the program measures
/// it - after the object's own matrix, which this does not read. So the line
/// prints the seed and `per_unit` (the seed over 256: the width per unit of
/// segment length) and `cap_len`/`floor_len`, the segment lengths at which the
/// cap and the floor bind: a segment longer than `cap_len` is capped at `0.01`
/// world units, which is a fraction of a pixel at any third-person distance,
/// and a segment shorter than `floor_len` is at least `1e-6`.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn widths_line() -> String {
    let taken = {
        let mut w = WIDTH.lock().unwrap_or_else(|e| e.into_inner());
        let taken = WidthSeeds {
            low: w.low.take(),
            high: w.high.take(),
            bits: w.bits.take(),
            first: w.first.take(),
            draws: w.draws,
        };
        w.draws = 0;
        taken
    };
    let objects = OBJECTS.lock().unwrap_or_else(|e| e.into_inner());
    let strands = STRANDS_DRAWN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    widths_text(&taken, objects.as_deref(), strands.as_deref())
}

/// [`widths_line`]'s reading of one window's seeds, object records and strand
/// records: the seed the draws asked for, the segment lengths at which the
/// program's own clamps bind, and the halves the strands' records hold.
fn widths_text(seeds: &WidthSeeds, objects: Option<&[u8]>, strands: Option<&[u8]>) -> String {
    let Some(first) = seeds.first else {
        return "-".to_string();
    };
    let (seed_low, seed_high) = (seeds.low.unwrap_or(0.0), seeds.high.unwrap_or(0.0));
    let bits = seeds.bits.unwrap_or(0);
    // The seed as the program uses it: over 256, the width per unit of segment
    // length, and the lengths at which its own clamps bind.
    let per_unit = |seed: f32| seed / 256.0;
    let bind = |v: f32| {
        let u = per_unit(v);
        if u > 0.0 {
            format!("{:.4}", 0.01 / u)
        } else {
            "never".to_string()
        }
    };
    let floor = |v: f32| {
        let u = per_unit(v);
        if u > 0.0 {
            format!("{:.6}", 1e-6 / u)
        } else {
            "never".to_string()
        }
    };
    let record = objects.and_then(|bytes| {
        let at = first[3] as usize * RECORD;
        bytes.get(at..at + RECORD)
    });
    let widths = record
        .zip(strands)
        .and_then(|(record, strands)| strand_widths(record, strands, first[0]));
    let mut out = format!(
        "draws={} obj={} flag={:#010x} seed={seed_low:.6}..{seed_high:.6} bits={bits:#06x} \
         per_unit={:.6}..{:.6} cap_len={}..{} floor_len={}..{}",
        seeds.draws,
        first[3],
        first[0],
        per_unit(seed_low),
        per_unit(seed_high),
        bind(seed_low),
        bind(seed_high),
        floor(seed_low),
        floor(seed_high),
    );
    match widths {
        Some(w) => out.push_str(&format!(
            " n={} base={:#x} stride={} culled={}/{} halves={:.6}/{:.6}/{:.6}",
            w.n,
            w.base,
            w.n as usize * STRAND_RECORD,
            w.culled,
            w.looked,
            w.halves.0,
            w.halves.1,
            w.halves.2
        )),
        // Which of the two reads the window did not make: the object records
        // (`t71`, kept by the first strand draw that reads it) or the strand
        // records (`t73`, kept by the window's first such draw).
        None => out.push_str(&format!(
            " n=- culled=- halves=- rec={} t73={}",
            u8::from(record.is_some()),
            u8::from(strands.is_some())
        )),
    }
    out
}

/// One window's strand draws' own counts: what the title asked each draw to
/// launch. The scalp question this answers is whether a strand draw launches
/// the strands its object record says exist - the frame line's `strand_state`
/// `strands=` and [`widths_line`]'s `n=` against this line's `inst=`. A draw
/// that asks for fewer instances than the record names draws only part of the
/// hair, whatever the ribbons' width and whatever the records' tails say.
#[derive(Debug, Default)]
pub(crate) struct DrawCounts {
    /// Strand draws the window encoded, record-table ones included.
    pub(crate) draws: u64,
    /// The least and the most vertices one of them asked for.
    pub(crate) verts: Option<(u32, u32)>,
    /// And the least and the most instances.
    pub(crate) instances: Option<(u32, u32)>,
    /// Draws issued from a record table: their arguments are title memory and
    /// are read on the GPU at submission, so their counts are in neither span
    /// here - this count is all the line says about them.
    pub(crate) indirect: u64,
}

/// The window's strand draws' counts, as [`take_counts`] gives them up.
static COUNTS: Mutex<DrawCounts> = Mutex::new(DrawCounts {
    draws: 0,
    verts: None,
    instances: None,
    indirect: 0,
});

/// mac (`VICTORY_VISHAIR_PROBE`): one strand draw's counts, as the title asked
/// for them. `indirect` is a draw whose arguments are a record table's.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn note_counts(vertices: u32, instances: u32, indirect: bool) {
    if !on() {
        return;
    }
    let mut c = COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    c.draws += 1;
    if indirect {
        c.indirect += 1;
        return;
    }
    let widen = |span: Option<(u32, u32)>, v: u32| match span {
        Some((low, high)) => Some((low.min(v), high.max(v))),
        None => Some((v, v)),
    };
    let verts = widen(c.verts, vertices);
    let instances = widen(c.instances, instances);
    c.verts = verts;
    c.instances = instances;
}

/// [`take_counts`]'s reading of a window: `-` when it encoded no strand draw,
/// else what the least and the most of them asked for.
pub(crate) fn counts_text(counts: &DrawCounts) -> String {
    if counts.draws == 0 {
        return "-".to_string();
    }
    let span = |span: Option<(u32, u32)>| match span {
        Some((low, high)) => format!("{low}..{high}"),
        None => "-".to_string(),
    };
    let indirect = match counts.indirect {
        0 => String::new(),
        n => format!(" indirect={n}"),
    };
    format!(
        "draws={} verts={} inst={}{indirect}",
        counts.draws,
        span(counts.verts),
        span(counts.instances),
    )
}

/// The window's strand draws' counts for its line, and the next window's.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn take_counts() -> String {
    let mut c = COUNTS.lock().unwrap_or_else(|e| e.into_inner());
    let taken = std::mem::take(&mut *c);
    counts_text(&taken)
}

/// One `CS_VisHair` dispatch as the window's line prints it: what the port
/// launches (`groups` of `group_size`, or, from a record table, the record's
/// own counts read at encode time) against what the shader's own bytes say the
/// work is (`gates`).
pub(crate) fn work_line(
    groups: Option<[u32; 3]>,
    group_size: [u64; 3],
    args: Option<[u32; 3]>,
    gates: Option<Gates>,
) -> String {
    let tg = format!("{}x{}x{}", group_size[0], group_size[1], group_size[2]);
    let per_group: u64 = group_size.iter().product();
    let mut out = match (groups, args) {
        (Some(g), _) => {
            let launched: u64 = g.iter().map(|&n| u64::from(n)).product::<u64>() * per_group;
            format!(
                "form=direct groups={}x{}x{} tg={tg} launched={launched}",
                g[0], g[1], g[2]
            )
        }
        (None, Some(a)) => {
            let launched: u64 = a.iter().map(|&n| u64::from(n)).product::<u64>() * per_group;
            format!(
                "form=indirect args={}x{}x{} at encode tg={tg} launched={launched}",
                a[0], a[1], a[2]
            )
        }
        (None, None) => format!("form=indirect tg={tg}"),
    };
    let Some(g) = gates else {
        out.push_str(" work=-");
        return out;
    };
    let need = u64::from(g.strands).saturating_mul(u64::from(g.n.saturating_sub(1)));
    out.push_str(&format!(
        " task={} n={} strands={} base={:#x} need={need} mask={:#x} inst={} tails={}/{}",
        g.task, g.n, g.strands, g.base, g.mask, g.instance, g.alive, g.looked
    ));
    out
}

/// The pass's own work inputs, copied at encode time: `t71`'s object records
/// and `t73`'s strand records. A title buffer is wrapped in place, so these are
/// the bytes the GPU is about to read.
static RECORDS: Mutex<Option<Vec<u8>>> = Mutex::new(None);
static STRANDS: Mutex<Option<Vec<u8>>> = Mutex::new(None);

/// Dispatches of the pass this window has printed, of the
/// [`CAPTURES`] it prints at most.
static SAID: AtomicU64 = AtomicU64::new(0);

/// How many dispatches of the pass a window reads the work of: enough to see
/// the first object of the frame, and no more, since each copy is `t71` whole.
pub(crate) const CAPTURES: u64 = 3;

/// Whether the probe still wants this dispatch's work inputs read: off without
/// the switch, and only for the window's first [`CAPTURES`] dispatches.
pub(crate) fn wants_work() -> bool {
    on() && SAID.load(Ordering::Relaxed) < CAPTURES
}

/// How much of `t73` a capture keeps: the first 64 strands of a strand of up to
/// 256 records, which is what [`note_work`]'s sample looks at. `t73` is the
/// title's own buffer and has no size the port knows, so the copy is bounded.
pub(crate) const GATE_BYTES: usize = 64 * 256 * STRAND_RECORD;

/// The bytes of a slot the pass reads at encode time, kept for [`note_work`]:
/// `t71` (the object records, all of it) and `t73` (its first [`GATE_BYTES`]),
/// and nothing else.
#[cfg(windows)]
pub(crate) fn note_read(register: u32, bytes: &[u8]) {
    if !wants_work() {
        return;
    }
    let slot = match register {
        71 => &RECORDS,
        73 => &STRANDS,
        _ => return,
    };
    // The object records are 54 KB whole; the strand records are the title's
    // buffer and are cut to what the sample reads.
    let keep = if register == 71 { bytes.len() } else { GATE_BYTES };
    *slot.lock().unwrap_or_else(|e| e.into_inner()) =
        Some(bytes[..keep.min(bytes.len())].to_vec());
}

/// One dispatch of the pass, as its window's line prints it: the threads the
/// port launches (`groups` of `group_size`, or, from a record table, the counts
/// the record held at encode time, `args`), and what the pass's own bytes say
/// its work is. `task` is the object record the shader indexes `t71` by, its
/// fourth root constant.
#[cfg(windows)]
pub(crate) fn note_work(
    groups: Option<[u32; 3]>,
    group_size: [u64; 3],
    args: Option<[u32; 3]>,
    constants: Option<(u32, u32)>,
) {
    if !on() {
        return;
    }
    let said = SAID.fetch_add(1, Ordering::Relaxed);
    let records = RECORDS.lock().unwrap_or_else(|e| e.into_inner()).take();
    let strands = STRANDS.lock().unwrap_or_else(|e| e.into_inner()).take();
    let work = constants.and_then(|(flag, task)| {
        let records = records.as_deref()?;
        let copied = records.get(task as usize * RECORD..(task as usize + 1) * RECORD)?;
        let mut gates = gates(copied, strands.as_deref().unwrap_or_default(), flag);
        if let Some(g) = &mut gates {
            g.task = task;
        }
        gates
    });
    if said >= CAPTURES {
        return;
    }
    tracing::info!(
        frame = crate::frame::current(),
        work = %work_line(groups, group_size, args, work),
        "hair work: what CS_VisHair's dispatch launches against what the pass's own \
         record and strand bytes say its work is, the first dispatches of the window \
         (VICTORY_VISHAIR_PROBE)"
    );
}

/// Whether a dispatch of `hash` runs in an encoder of its own, given whether the
/// switch is on.
pub(crate) fn alone_with(on: bool, hash: &str) -> bool {
    on && is_vis(hash)
}

/// Whether a dispatch of `hash` runs in an encoder of its own
/// (`VICTORY_VISHAIR_FIX=1`, off by default).
pub(crate) fn alone(hash: &str) -> bool {
    alone_with(fix(), hash)
}

/// Whether `VICTORY_VISHAIR_FIX` is on, read once.
pub(crate) fn fix() -> bool {
    static FIX: OnceLock<bool> = OnceLock::new();
    *FIX.get_or_init(|| {
        let on = crate::switch::on("VICTORY_VISHAIR_FIX");
        if on {
            tracing::info!(
                "VICTORY_VISHAIR_FIX=1: the hair's visibility pass runs between two compute \
                 boundaries, so its output is complete before anything after it can run"
            );
        }
        on
    })
}

/// Whether `VICTORY_VISHAIR_PROBE` is on, read once.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("VICTORY_VISHAIR_PROBE");
        if on {
            tracing::info!(
                "VICTORY_VISHAIR_PROBE=1: each window line reads back the lock words of the \
                 emulated 64-bit image atomics and the lanes that gave one up"
            );
        }
        on
    })
}

/// Boundaries the fix placed, for the window's line.
static ISLANDS: AtomicU64 = AtomicU64::new(0);

/// One pass the fix ran in an encoder of its own (its output is fenced from
/// what follows it).
pub(crate) fn note_island() {
    ISLANDS.fetch_add(1, Ordering::Relaxed);
}

/// The give-up total the last line reported, so a line can say what the window
/// added: the word is never cleared on this path.
static LAST_GAVE_UP: Mutex<u32> = Mutex::new(0);

/// The frame the switch last zeroed the output in, so it does it once a frame.
static CLEARED: AtomicU64 = AtomicU64::new(u64::MAX);

/// Whether the switch may zero the output in `frame`, given the frame it last
/// did: once a frame, and only with the switch on. A clear a pass - the
/// visibility pass runs ~90 dispatches a frame - would cost a kernel each.
pub(crate) fn clear_due(on: bool, frame: u64, last: u64) -> bool {
    on && frame != last
}

/// `VICTORY_VISHAIR_CLEAR`: zero the pass's output texture `t` before this
/// frame's first pass writes it, with the clear kernel the bridge already runs
/// for a `ClearUnorderedAccessView` of that slot (`stream.clear_uav`'s mode 2:
/// a 2D uint view, `metal-bridge.sh`'s `K_CLEAR_UAV`). Returns whether a clear
/// was recorded.
///
/// Only the format this title's output is in is handled (`RG32_UINT`, `f103`):
/// anything else is refused once, by name, rather than cleared in a mode the
/// bridge's kernels were not written for.
#[cfg(windows)]
pub(crate) fn clear_out(
    stream: &mut crate::metal::stream::Stream,
    t: &crate::metal::texture::MetalTexture,
) -> bool {
    if !clearing() {
        return false;
    }
    let frame = crate::frame::current();
    if !clear_due(true, frame, CLEARED.load(Ordering::Relaxed)) {
        return false;
    }
    if t.format != crate::metal::format::mtl::RG32_UINT || t.width == 0 || t.height == 0 {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            tracing::warn!(
                format = t.format,
                w = t.width,
                h = t.height,
                "VICTORY_VISHAIR_CLEAR: the hair's visibility output is not a 2D RG32_UINT \
                 texture: not cleared"
            )
        });
        return false;
    }
    let Some(v) = t.view((t.format, crate::metal::texture::kind::TWO, 0, 1, 0, 1, 0)) else {
        return false;
    };
    stream.clear_uav(
        2,
        v.handle,
        0,
        u64::from(t.width) | (u64::from(t.height) << 32),
        1,
        [0; 4],
    );
    CLEARED.store(frame, Ordering::Relaxed);
    PLACED.fetch_add(1, Ordering::Relaxed);
    true
}

/// One window's snapshot of one target: a window's line wants one, the draw or
/// dispatch that can take it arms it, and the end of the pass it was recorded
/// in lands it. A window keeps wanting until a snapshot is actually recorded,
/// so an arm whose pass ends without one (a pass whose encoder closes with the
/// hair's draw still in it, a target whose format the read-back refuses) costs
/// the window one frame, not the whole window.
#[derive(Debug)]
pub(crate) struct Pending {
    /// A window's line asked for this window's snapshot and none was recorded
    /// since.
    wanted: bool,
    /// A target is armed: the end of its pass downloads it.
    armed: bool,
}

impl Pending {
    const fn new() -> Self {
        Self { wanted: false, armed: false }
    }

    /// A window's line: the window wants its snapshot.
    fn want(&mut self) {
        self.wanted = true;
    }

    /// Whether a draw or dispatch may arm the snapshot now - the window wants
    /// one and nothing is waiting for its pass to end.
    fn arm(&mut self) -> bool {
        let arm = self.wanted && !self.armed;
        self.armed |= arm;
        arm
    }

    /// The armed target's pass ended and its download was (`recorded`) or was
    /// not recorded: the arm goes either way, and only a recorded download
    /// leaves the window done.
    fn land(&mut self, recorded: bool) {
        self.armed = false;
        if recorded {
            self.wanted = false;
        }
    }
}

/// Whether the probe still wants this window's snapshot of the output: one a
/// window, taken by the pass's first dispatch after a window's line has run.
static WANT: Mutex<Pending> = Mutex::new(Pending::new());

/// mac (`VICTORY_VISHAIR_PROBE`): whether to download the pass's output now.
pub(crate) fn arm_snapshot() -> bool {
    on() && WANT.lock().unwrap_or_else(|e| e.into_inner()).arm()
}

/// mac (`VICTORY_VISHAIR_PROBE`): the download of the pass's output was
/// (`recorded`) or was not recorded, so the window knows whether it is done.
pub(crate) fn land_snapshot(recorded: bool) {
    if on() {
        WANT.lock().unwrap_or_else(|e| e.into_inner()).land(recorded);
    }
}

/// The last snapshot of the output, as [`note_snapshot`] left it: texels not
/// zero, texels, and the mean of the high dword, and the frame it was taken in.
static SNAPSHOT: Mutex<Option<(u64, u64, u64, u64)>> = Mutex::new(None);

/// mac (`VICTORY_VISHAIR_PROBE`): what the GPU left in the pass's output
/// texture, read back into host memory once a window after a dispatch of the
/// pass.
pub(crate) fn note_snapshot(nonzero: u64, texels: u64, mean_high: u64) {
    if !on() {
        return;
    }
    *SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner()) =
        Some((nonzero, texels, mean_high, crate::frame::current()));
}

/// The window's view of the last snapshot: `nonzero/texels texels, mean high
/// dword N, in frame F`.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn snapshot_line() -> String {
    let taken = *SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner());
    taken.map_or_else(
        || "-".to_string(),
        |(nonzero, texels, mean, frame)| format!("{nonzero}/{texels} texels not zero, mean high {mean}, frame {frame}"),
    )
}

/// Whether the probe still wants this window's snapshot of the strand hair's
/// own render target: the raster path's visibility buffer, taken by the first
/// of its draws after a window's line has run.
static WANT_STRAND: Mutex<Pending> = Mutex::new(Pending::new());

/// mac (`VICTORY_VISHAIR_PROBE`): whether to remember the strand hair's own
/// render target now, to be downloaded at the end of the pass it was drawn in -
/// the one draw in this path that leaves the hair in a texture a later pass
/// classifies. Its own state, separate from the output's: the raster path and
/// the visibility pass are on in different windows.
pub(crate) fn arm_strand_snapshot() -> bool {
    on() && WANT_STRAND.lock().unwrap_or_else(|e| e.into_inner()).arm()
}

/// mac (`VICTORY_VISHAIR_PROBE`): the target's download was (`recorded`) or was
/// not recorded, so the window knows whether it is done.
pub(crate) fn land_strand_snapshot(recorded: bool) {
    if on() {
        WANT_STRAND.lock().unwrap_or_else(|e| e.into_inner()).land(recorded);
    }
}

/// The last snapshot of the strand hair's target, as [`note_strand_snapshot`]
/// left it.
static STRAND_SNAPSHOT: Mutex<Option<(u64, u64, u64, u64)>> = Mutex::new(None);

/// mac (`VICTORY_VISHAIR_PROBE`): what the GPU left in the strand hair's own
/// render target, read back into host memory once a window after its draws.
pub(crate) fn note_strand_snapshot(nonzero: u64, texels: u64, mean_high: u64) {
    if !on() {
        return;
    }
    *STRAND_SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner()) =
        Some((nonzero, texels, mean_high, crate::frame::current()));
}

/// The window's view of the strand target's last snapshot.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn strand_snapshot_line() -> String {
    let taken = *STRAND_SNAPSHOT.lock().unwrap_or_else(|e| e.into_inner());
    taken.map_or_else(
        || "-".to_string(),
        |(nonzero, texels, mean, frame)| format!("{nonzero}/{texels} texels not zero, mean high {mean}, frame {frame}"),
    )
}

/// The strand hair's target counted by block: the counts of
/// [`crate::texback::coverage`], with the picture they are of.
#[cfg(any(windows, test))]
static STRAND_BLOCKS: Mutex<Option<(Vec<u64>, u32, u32)>> = Mutex::new(None);

/// The most blocks [`blocks_line`] names: the fullest ones, which are where the
/// ribbons landed.
#[cfg(any(windows, test))]
const BLOCKS_NAMED: usize = 6;

/// mac (`VICTORY_VISHAIR_PROBE`): where in its target the strand draws left
/// their texels, block by block (`crate::texback::Snapshot::blocks`).
///
/// The whole-frame total says the ribbons wrote something; it cannot say *what*
/// they covered. A head's crown is a few blocks of this picture and the
/// ponytail behind it another few, so the fullest blocks, in texels, are what a
/// run reads to say whether a crown the picture shows as a buzzed cap has any
/// ribbon coverage at all - the one thing no run has said.
#[cfg(any(windows, test))]
pub(crate) fn note_strand_blocks(counts: Vec<u64>, width: u32, height: u32) {
    if !on() {
        return;
    }
    *STRAND_BLOCKS.lock().unwrap_or_else(|e| e.into_inner()) = Some((counts, width, height));
}

/// The window's view of that: the block grid, then the fullest blocks as the
/// texels they cover and how many were not zero.
#[cfg(any(windows, test))]
pub(crate) fn blocks_line() -> String {
    let taken = STRAND_BLOCKS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    taken.map_or_else(|| "-".to_string(), |(counts, width, height)| blocks_text(&counts, width, height))
}

/// [`blocks_line`]'s text for one picture: `16x10 bx0..bx1,by0..by1:n ...`.
#[cfg(any(windows, test))]
pub(crate) fn blocks_text(counts: &[u64], width: u32, height: u32) -> String {
    let (columns, bands) = crate::texback::BLOCKS;
    if counts.len() != (columns * bands) as usize || width == 0 || height == 0 {
        return "-".to_string();
    }
    let mut fullest: Vec<(usize, u64)> = counts.iter().copied().enumerate().filter(|&(_, n)| n > 0).collect();
    fullest.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let mut out = format!("{columns}x{bands}");
    for (at, n) in fullest.iter().copied().take(BLOCKS_NAMED) {
        let (column, band) = (at as u32 % columns, at as u32 / columns);
        let x0 = u64::from(column) * u64::from(width) / u64::from(columns);
        let x1 = u64::from(column + 1) * u64::from(width) / u64::from(columns);
        let y0 = u64::from(band) * u64::from(height) / u64::from(bands);
        let y1 = u64::from(band + 1) * u64::from(height) / u64::from(bands);
        out.push_str(&format!(" {x0}..{x1},{y0}..{y1}:{n}"));
    }
    if fullest.is_empty() {
        out.push_str(" nothing");
    }
    out
}

/// The depth attachment a strand draw's pass binds, as the port holds it: the
/// Metal texture, the format it is viewed in, its size and sample count, and
/// the title memory behind it. Strand draws test depth with a compare and
/// write it, so a depth texture of the wrong size or contents - a half-res
/// copy, a stale buffer, a view of the wrong level - rejects them before the
/// pixel program's own gates are reached.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct DepthAttachment {
    /// The `MTLTexture`'s id (its handle), the one a run's own lines print.
    pub(crate) handle: u64,
    /// `MTLPixelFormat`.
    pub(crate) format: u64,
    /// The view's size, not the whole chain's.
    pub(crate) size: (u32, u32),
    pub(crate) samples: u32,
    /// The title memory the texture covers (`metal::texture::MetalTexture`).
    pub(crate) memory: usize,
}

/// The state the port gives the strand hair's draws (`PS_HairStrandVBuffer`,
/// the raster path's visibility buffer), beside the state the pass they land
/// in actually attaches: what a run reads to say whether the draw wrote into
/// the buffer its reader classifies.
///
/// Format numbers are `MTLPixelFormat` values, the ones the run's own lines
/// print (`f103` is `RG32_UINT`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct RasterState {
    /// The target formats the pipeline was made for (0: none).
    pub(crate) made: [u64; 8],
    /// [`crate::metal::bridge::blend_word`] per target: the write mask in bits
    /// 27 to 30, blending enabled in bit 0.
    pub(crate) blend: [u64; 8],
    pub(crate) samples: u64,
    pub(crate) alpha_to_coverage: bool,
    /// The depth state's `MTLCompareFunction` and its write flag, both 0 when
    /// the pipeline has no depth state at all.
    pub(crate) depth_compare: u64,
    pub(crate) depth_write: u64,
    /// The depth attachment the pass binds for the draw - what that depth
    /// state reads against - and the program that last wrote it with a depth
    /// write ([`note_depth_writer`]). A depth texture of another size or a
    /// stale one rejects strands before the pixel program runs.
    pub(crate) depth_attachment: Option<DepthAttachment>,
    pub(crate) depth_writer: Option<u64>,
    /// Whether this draw's pipeline had its depth compare made Always by
    /// `VICTORY_HAIR_DEPTH_ALWAYS` (`crate::hair_probe`).
    pub(crate) depth_always: bool,
    /// The formats the pass actually attaches (0: none), and their size.
    pub(crate) attached: [u64; 8],
    pub(crate) size: (u32, u32),
    /// The 2x2 quad mask the title's draw set, as the port keeps it for the
    /// pixel program to discard with (`VICTORY_SAMPLE_MASK`): `None` when no
    /// `OMSetSampleMaskX` precedes the draw, which keeps every pixel.
    pub(crate) sample_mask: Option<u8>,
    /// The first viewport (`x, y, width, height, min depth, max depth`) and
    /// scissor (`left, top, right, bottom`) the pass set.
    pub(crate) viewport: Option<[f32; 6]>,
    pub(crate) scissor: Option<[u32; 4]>,
    /// The object record `t71` the pixel program reads its own dither nibble
    /// from: the index (`s13`), the root constant that picks the record count's
    /// byte, and the record's fields as [`gates`] reads them. `None` when the
    /// bytes were not there to read.
    pub(crate) record: Option<(u32, u32, Gates)>,
    /// The pipeline's raster state: culling, winding, fill, depth bias, whether
    /// clipping is off.
    pub(crate) cull: u64,
    pub(crate) winding: u64,
    pub(crate) fill: u64,
    pub(crate) bias: [f32; 3],
    pub(crate) clip: u64,
    /// Whether the title's rasterizer state asked for conservative
    /// rasterization, which Metal has not (`crate::conservative`): a ribbon
    /// thinner than a pixel covers no pixel centre under fill rules, and this
    /// is the flag that says the console would have covered it anyway.
    pub(crate) conservative: bool,
}

/// `a,b` for the targets that are set, `-` for none.
fn formats(of: &[u64; 8]) -> String {
    let set: Vec<String> = of
        .iter()
        .copied()
        .take_while(|&f| f != 0)
        .map(|f| f.to_string())
        .collect();
    if set.is_empty() { "-".to_string() } else { set.join(",") }
}

/// The depth attachment as the line prints it: the Metal texture, its format,
/// size, sample count and title memory, whether that size is the colour
/// target's, and the program that last wrote it (`-` when nothing did, or when
/// the port saw no depth write since it last looked).
fn depth_line(d: Option<DepthAttachment>, writer: Option<u64>, colour: (u32, u32)) -> String {
    let Some(d) = d else { return "-".to_string() };
    // The size against the colour target's: a half-res depth is a copy of the
    // scene's, and a strand whose depth was written at full res tests against
    // texels that never held it.
    let size = if d.size == colour {
        "matches"
    } else if d.size.0.saturating_mul(2) == colour.0 && d.size.1.saturating_mul(2) == colour.1 {
        "HALF"
    } else if d.size.0 < colour.0 || d.size.1 < colour.1 {
        "smaller"
    } else {
        "bigger"
    };
    let writer = writer.map_or_else(|| "-".to_string(), |p| format!("{p:016x}"));
    format!(
        "{:#x} f{} {}x{} x{} mem={:#x} {size} last={writer}",
        d.handle, d.format, d.size.0, d.size.1, d.samples, d.memory
    )
}

/// The texture a depth-writing draw last wrote through, and its program: the
/// title texture the pass bound (`descriptor::RtvRecord::resource`) and the
/// pixel program's hash as a number. Two relaxed stores a draw, and nothing at
/// all while the probe is off.
static DEPTH_WRITER: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

/// mac (`VICTORY_VISHAIR_PROBE`): a draw of `program` writes depth through the
/// texture `resource`, so a strand draw after it knows what its depth holds.
/// A depth clear is not a draw: one after the last such draw leaves this
/// naming the draw before it, and a copy or a dispatch that writes depth is
/// not seen at all. Called only while the probe is on (`on` at the call site,
/// which is what keeps it off the hot path).
pub(crate) fn note_depth_writer(resource: usize, program: u64) {
    if program == 0 {
        return;
    }
    DEPTH_WRITER[0].store(resource as u64, Ordering::Relaxed);
    DEPTH_WRITER[1].store(program, Ordering::Relaxed);
}

/// The program that last wrote depth through `resource`: `None` when nothing
/// did, or when the last one was through another texture. The two words are
/// read apart, so a draw landing between them pairs one texture with the next
/// draw's program - a probe's answer, not a value anything acts on.
pub(crate) fn depth_writer(resource: usize) -> Option<u64> {
    let wrote = DEPTH_WRITER[0].load(Ordering::Relaxed);
    let program = DEPTH_WRITER[1].load(Ordering::Relaxed);
    (wrote == resource as u64 && program != 0).then_some(program)
}

/// One strand draw's state as the window's line prints it. The first field is
/// the format the pipeline was made for over the one the pass attaches: they
/// differ for a target the port backed with another format, which is a draw
/// that rasterises into a texture its reader may not be reading.
pub(crate) fn raster_line(s: &RasterState) -> String {
    let writes = (s.blend[0] >> 27) & 0xf;
    let blend = s.blend[0] & 1;
    let depth = if s.depth_compare == 0 && s.depth_write == 0 {
        "-".to_string()
    } else {
        format!("compare={} write={}", s.depth_compare, s.depth_write)
    };
    let vp = s.viewport.map_or_else(
        || "-".to_string(),
        |v| {
            format!(
                "{}x{}@{},{} z{}..{}",
                v[2].round(),
                v[3].round(),
                v[0].round(),
                v[1].round(),
                v[4],
                v[5]
            )
        },
    );
    let sc = s.scissor.map_or_else(
        || "-".to_string(),
        |r| format!("{}x{}@{},{}", r[2].saturating_sub(r[0]), r[3].saturating_sub(r[1]), r[0], r[1]),
    );
    let mask = s.sample_mask.map_or_else(|| "-".to_string(), |m| format!("{m:#x}"));
    let mut out = format!(
        "rt={}/{} {}x{} {} writes={writes:#x} blend={blend} samples={} a2c={} depth={depth} \
         depth_att={} quad_mask={mask} vp={vp} sc={sc} cull={} wind={} fill={} \
         bias={},{},{} clip={} cons={}",
        formats(&s.made),
        formats(&s.attached),
        s.size.0,
        s.size.1,
        if s.attached[0] == 0 {
            "NO-TARGET"
        } else if s.attached[0] != s.made[0] {
            "FORMAT-DIFFERS"
        } else {
            "match"
        },
        s.samples,
        u8::from(s.alpha_to_coverage),
        depth_line(s.depth_attachment, s.depth_writer, s.size),
        s.cull,
        s.winding,
        s.fill,
        s.bias[0],
        s.bias[1],
        s.bias[2],
        s.clip,
        u8::from(s.conservative),
    );
    out.push_str(&match s.record {
        // The record the pixel program dithers every pixel through: `mask` is
        // the nibble it tests, and a nibble of zero is no pixel at all.
        Some((index, _, g)) => format!(
            " rec={index} dither={:#x} n={} strands={} inst={}",
            g.mask, g.n, g.strands, g.instance
        ),
        None => " rec=-".to_string(),
    });
    if s.attached[0] != 0 && s.attached[0] != s.made[0] {
        out.push_str(" (the pass's view of the target is not the format the pipeline was made for)");
    }
    out
}

/// What the window learned about the strand hair's draws.
#[derive(Default)]
struct RasterWindow {
    /// The window's first state, as its line prints it.
    first: Option<String>,
    /// The state before this one, so a window counts the states it saw.
    last: Option<String>,
    states: u64,
    draws: u64,
    /// Draws whose pipeline had its depth compare made Always
    /// (`VICTORY_HAIR_DEPTH_ALWAYS`), counted so a run says the switch reached
    /// the draws and not only the pipelines.
    always: u64,
}

/// The object records `t71` held when the window's first strand draw was
/// encoded: the bytes the pixel program's dither reads (`REC_MASK`), copied
/// once a window because a title buffer is wrapped in place and this is what
/// the GPU is about to read.
static OBJECTS: Mutex<Option<Vec<u8>>> = Mutex::new(None);

/// Whether this draw's `t71` is worth copying: on, and only until the window
/// has its first strand draw's state (`note_raster`).
pub(crate) fn wants_object() -> bool {
    on() && RASTER.lock().unwrap_or_else(|e| e.into_inner()).first.is_none()
}

/// mac (`VICTORY_VISHAIR_PROBE`): the bytes of `t71` a strand draw reads at
/// encode time, kept for [`note_raster`] to find its object record in.
pub(crate) fn note_objects(bytes: &[u8]) {
    if !on() {
        return;
    }
    *OBJECTS.lock().unwrap_or_else(|e| e.into_inner()) = Some(bytes.to_vec());
}

/// The object record `index` of `t71`, as [`gates`] reads it, with the record
/// count's byte picked by `flag` (the draw's first root constant). `None` when
/// no bytes were captured or the record is outside them.
pub(crate) fn object_record(index: u32, flag: u32) -> Option<Gates> {
    let objects = OBJECTS.lock().unwrap_or_else(|e| e.into_inner());
    let bytes = objects.as_deref()?;
    let at = index as usize * RECORD;
    let record = bytes.get(at..at + RECORD)?;
    let mut g = gates(record, &[], flag)?;
    g.task = index;
    Some(g)
}

/// The strand records a *hair draw* reads at encode time (`t73`), kept for
/// [`widths_line`]: the first [`GATE_BYTES`] of the window's first such draw
/// (the same bound the work line's sample keeps: [`LOOKED`] strands of up to
/// 256 records). [`STRANDS`] is the compute pass's copy of the same buffer,
/// which [`note_work`] takes; the raster path's draws are another reader, so
/// they keep their own.
static STRANDS_DRAWN: Mutex<Option<Vec<u8>>> = Mutex::new(None);

/// The window's width seeds and the constants of its first strand draw.
static WIDTH: Mutex<WidthSeeds> = Mutex::new(WidthSeeds {
    low: None,
    high: None,
    bits: None,
    first: None,
    draws: 0,
});

/// Whether a strand draw's `t73` read is copied for [`widths_line`]: the
/// vis-hair probe is on and the draw has the hair's programs.
///
/// The hair probe's own switch is not part of this rule. It used to be, through
/// the draw's `hair` flag in `crate::list::metal` (which is
/// `VICTORY_HAIR_PROBE && a hair stage`), and that is why runs c7-a and c7-b -
/// both of which set `VICTORY_VISHAIR_PROBE` and not `VICTORY_HAIR_PROBE`
/// (`header.txt`) - printed `n=- culled=- halves=-` in every window: the
/// records the line reads were never copied. `hair_program` is the same stage
/// test without a switch.
pub(crate) fn copies_strands(on: bool, hair_program: bool) -> bool {
    on && hair_program
}

/// Whether this draw's `t73` is worth copying: [`copies_strands`], and only
/// until the window's first strand draw has named the record it reads
/// (`note_strand_constants`).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn wants_strands(hair_program: bool) -> bool {
    copies_strands(on(), hair_program) && WIDTH.lock().unwrap_or_else(|e| e.into_inner()).first.is_none()
}

/// mac (`VICTORY_VISHAIR_PROBE`): the bytes of `t73` a hair draw reads at
/// encode time, capped at [`GATE_BYTES`], for [`widths_line`]'s reading of the
/// strands' own half.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn note_strands(bytes: &[u8]) {
    if !on() {
        return;
    }
    let keep = bytes.len().min(GATE_BYTES);
    *STRANDS_DRAWN.lock().unwrap_or_else(|e| e.into_inner()) = Some(bytes[..keep].to_vec());
}

static RASTER: Mutex<RasterWindow> = Mutex::new(RasterWindow {
    first: None,
    last: None,
    states: 0,
    draws: 0,
    always: 0,
});

/// mac (`VICTORY_VISHAIR_PROBE`): one draw of the strand hair, as its pipeline
/// and pass are set up. The window keeps the first state, counts the draws,
/// and counts how many *different* states it saw: more than one means the
/// title draws hair into more than one target format, which is what a
/// per-pipeline diagnosis needs to know.
pub(crate) fn note_raster(state: &RasterState) {
    if !on() {
        return;
    }
    let line = raster_line(state);
    let mut w = RASTER.lock().unwrap_or_else(|e| e.into_inner());
    w.note(line, state.depth_always);
}

impl RasterWindow {
    /// One draw under `line`, with the depth compare switched to Always or not:
    /// the first state is kept, every draw counted, a state unlike the one
    /// before it counted as a state of its own, and the switched ones counted
    /// apart.
    fn note(&mut self, line: String, always: bool) {
        self.draws += 1;
        if always {
            self.always += 1;
        }
        if self.last.as_deref() != Some(line.as_str()) {
            self.states += 1;
            self.last = Some(line.clone());
        }
        if self.first.is_none() {
            self.first = Some(line);
        }
    }
}

/// The window's strand-draw state, its draw count, its distinct states and the
/// draws the depth switch touched, taking them for the line.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn take_raster() -> (String, u64, u64, u64) {
    let mut w = RASTER.lock().unwrap_or_else(|e| e.into_inner());
    let first = w.first.take().unwrap_or_else(|| "-".to_string());
    let taken = (first, w.draws, w.states, w.always);
    w.last = None;
    w.draws = 0;
    w.states = 0;
    w.always = 0;
    taken
}

/// `name:count, ...` for the counts that are not zero: the shape a window's
/// line prints, so a quiet window is `-` and a busy one names its kinds.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn tally(names: impl Iterator<Item = (&'static str, u64)>) -> String {
    let mut out = String::new();
    for (name, n) in names {
        if n == 0 {
            continue;
        }
        if !out.is_empty() {
            out.push_str(", ");
        }
        out.push_str(&format!("{name}:{n}"));
    }
    if out.is_empty() {
        out.push('-');
    }
    out
}

/// `0x…+len` for the pass's output memory, as the line prints it.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn memory_of(start: usize, end: usize) -> String {
    format!("{start:#x}+{}", end.saturating_sub(start))
}

/// Clear kernels the switch placed in the window.
static PLACED: AtomicU64 = AtomicU64::new(0);

/// `VICTORY_VISHAIR_PROBE`: the bytes the pass's output memory holds in title
/// memory, sampled at encode time - `pieces` of `SAMPLE` bytes spread over the
/// span, as `<all-zero>/<pieces> zero, <nonzero>/<sampled> bytes not`. A target
/// texture is never uploaded from these bytes (`metal::texture`,
/// `title_written`), so they are the title's own picture of that memory: all
/// zero there while the texture holds a pass's output is a reset the port
/// dropped.
#[cfg(windows)]
fn sample_out() -> Option<String> {
    const PIECES: usize = 8;
    const SAMPLE: usize = 4096;
    let (start, end) = (*OUT.lock().unwrap_or_else(|e| e.into_inner()))?;
    let len = end.saturating_sub(start);
    if len == 0 {
        return None;
    }
    let mut buf = vec![0u8; SAMPLE];
    let (mut zero, mut sampled, mut nonzero) = (0, 0, 0);
    for i in 0..PIECES {
        let at = start + (len.saturating_mul(i) / PIECES).min(len.saturating_sub(SAMPLE));
        if at + SAMPLE > end {
            continue;
        }
        if !crate::host::read_into(at as *const u8, &mut buf) {
            continue;
        }
        sampled += buf.len();
        if buf.iter().all(|&b| b == 0) {
            zero += 1;
        }
        nonzero += buf.iter().filter(|&&b| b != 0).count();
    }
    (sampled > 0).then(|| format!("{zero}/{PIECES} zero, {nonzero}/{sampled} bytes not"))
}

/// One window's lock line (`VICTORY_VISHAIR_PROBE`), beside the frame summary.
#[cfg(windows)]
pub(crate) fn report(frame: u64) {
    if !counting() {
        return;
    }
    let islands = ISLANDS.swap(0, Ordering::Relaxed);
    let clears = tally(Clear::ALL.iter().zip(&CLEARS).map(|(k, c)| (k.name(), c.swap(0, Ordering::Relaxed))));
    let over_target = tally(Write::ALL.iter().zip(&OVER_TARGET).map(|(k, c)| (k.name(), c.swap(0, Ordering::Relaxed))));
    let over_out = tally(Write::ALL.iter().zip(&OVER_OUT).map(|(k, c)| (k.name(), c.swap(0, Ordering::Relaxed))));
    let placed = PLACED.swap(0, Ordering::Relaxed);
    let clears_out = CLEARS_OUT.swap(0, Ordering::Relaxed);
    let out = *OUT.lock().unwrap_or_else(|e| e.into_inner());
    let memory = out.map(|(start, end)| memory_of(start, end)).unwrap_or_else(|| "-".to_string());
    let values = crate::metal::pages::view_writes_cpu();
    let dwords = VIEW_WRITES_BYTES as usize / 4;
    // SAFETY: `view_writes_cpu` hands the CPU side of a shared buffer of ours of
    // at least `VIEW_WRITES_BYTES`, live for the process. The GPU may be writing
    // it as this reads it - a probe can see a word mid-change, which is what it
    // is counting, and a torn read only makes the count a moment's.
    let words = values.map(|at| unsafe { std::slice::from_raw_parts(at.cast::<u32>(), dwords) });
    let locks = words.map_or(Locks::default(), count_words);
    let before = {
        let mut last = LAST_GAVE_UP.lock().unwrap_or_else(|e| e.into_inner());
        let before = *last;
        *last = locks.gave_up;
        before
    };
    let sample = sample_out().unwrap_or_else(|| "-".to_string());
    let snapshot = snapshot_line();
    let strand_snapshot = strand_snapshot_line();
    // mac (`VICTORY_VISHAIR_PROBE`): and where in that target the texels are,
    // so a window says whether the crown of a head got ribbon coverage or only
    // the ponytail behind it did (`blocks_line`).
    let strand_blocks = blocks_line();
    let (raster, raster_draws, raster_states, raster_always) = take_raster();
    // mac: what the strand records and the draws' own constants say the
    // ribbon width is (`widths_line`).
    let strand_widths = widths_line();
    // mac (`VICTORY_VISHAIR_PROBE`): what the window's strand draws asked to
    // launch, against what their records say the work is (`take_counts`).
    let strand_counts = take_counts();
    // mac (`VICTORY_CONSERVATIVE_EMULATE`): the window's draws that were encoded
    // a second time as their triangles' edges, for the pipelines that asked for
    // conservative rasterization (`crate::conservative`).
    let cons_emulated = crate::conservative::take_emulated();
    if on() {
        WANT.lock().unwrap_or_else(|e| e.into_inner()).want();
        WANT_STRAND.lock().unwrap_or_else(|e| e.into_inner()).want();
        // The next window reads the work of its own first dispatches.
        SAID.store(0, Ordering::Relaxed);
    }
    tracing::info!(
        frame,
        taken = locks.taken,
        gave_up = locks.gave_up,
        window_gave_up = locks.gave_up.saturating_sub(before),
        islands,
        uav_clears = clears,
        clears_placed = placed,
        clears_over_u10 = clears_out,
        writes_over_target = over_target,
        writes_over_u10 = over_out,
        u10_memory = memory,
        u10_title_bytes = sample,
        u10_snapshot = snapshot,
        strand_draws = raster_draws,
        strand_states = raster_states,
        strand_state = raster,
        strand_depth_always = raster_always,
        strand_widths,
        strand_counts,
        cons_emulated,
        strand_snapshot = strand_snapshot,
        strand_blocks = strand_blocks,
        "hair locks held taken in the bitmap buffer, lanes that gave up waiting for one in the \
         window, passes the fix isolated, what the title asked to be cleared and whether the port \
         did it, writes into title memory a render target's span covers, the bytes the pass's \
         output memory holds, and what the GPU left in its texture - and, for the raster path, \
         what the port gave the strand draws and what they left in the target they rendered into"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bitmap buffer of the size the host makes, all zero.
    fn bitmap() -> Vec<u32> {
        vec![0; VIEW_WRITES_BYTES as usize / 4]
    }

    #[test]
    fn a_quiet_buffer_holds_no_locks_and_no_give_ups() {
        assert_eq!(count_words(&bitmap()), Locks::default());
    }

    #[test]
    fn the_words_before_and_after_the_locks_are_not_locks() {
        let mut words = bitmap();
        // The written pages and the read marks: before the lock words.
        words[0] = u32::MAX;
        words[((ATOMIC_LOCKS_AT / 4) - 1) as usize] = u32::MAX;
        // The give-up count: after them.
        words[(ATOMIC_LOCKS_GAVE_UP_AT / 4) as usize] = 3;
        let locks = count_words(&words);
        assert_eq!(locks.taken, 0, "a mark or a count is not a lock held");
        assert_eq!(locks.gave_up, 3, "and the count is read where it lies");
    }

    #[test]
    fn every_taken_word_of_the_lock_table_is_counted() {
        let mut words = bitmap();
        let first = (ATOMIC_LOCKS_AT / 4) as usize;
        words[first] = 1;
        words[first + 1] = 1;
        words[first + ATOMIC_LOCKS as usize - 1] = 1;
        assert_eq!(count_words(&words).taken, 3);
        // Past the table is the count again, not a lock.
        words[first + ATOMIC_LOCKS as usize] = 7;
        assert_eq!(count_words(&words), Locks { taken: 3, gave_up: 7 });
    }

    #[test]
    fn a_short_buffer_says_nothing_rather_than_panicking() {
        assert_eq!(count_words(&[]), Locks::default());
        assert_eq!(count_words(&[0; 4]), Locks::default());
    }

    #[test]
    fn only_the_visibility_pass_is_isolated_and_only_with_the_switch() {
        // The title's program, `CS_VisHair_969c6f85`.
        assert!(alone_with(true, "b6df66af105d8b2d"), "the hair's visibility pass");
        assert!(!alone_with(false, "b6df66af105d8b2d"), "off without the switch");
        // The hair's draw and any other program keep the encoder they are in.
        assert!(
            !alone_with(true, "2d0cace65bc05bb2"),
            "the hair's pixel program draws, it does not resolve"
        );
        assert!(!alone_with(true, "1df91ec81a678fd0"), "the hair's vertex program");
        assert!(!alone_with(true, "-"), "an unnamed program");
    }

    #[test]
    fn only_u10_is_the_pass_output() {
        assert!(is_out(OUT_REGISTER), "the register the dump names");
        assert!(is_out(10));
        for other in [0, 1, 9, 11, 71] {
            assert!(!is_out(other), "u{other} is not the output");
        }
    }

    #[test]
    fn a_window_names_the_counts_that_happened_and_nothing_else() {
        assert_eq!(tally(std::iter::empty()), "-", "a quiet window");
        assert_eq!(
            tally([("texture", 0u64), ("no-texture", 0), ("memory", 0)].into_iter()),
            "-",
            "counts of nothing say nothing"
        );
        assert_eq!(
            tally([("texture", 0u64), ("no-texture", 3), ("memory", 2)].into_iter()),
            "no-texture:3, memory:2",
            "each kind that happened, in the order given"
        );
    }

    #[test]
    fn every_kind_of_clear_and_write_has_its_own_name_and_slot() {
        // A counter array indexed by the kind needs the kinds to be distinct
        // and in range: a repeat would silently double one counter.
        let clears = Clear::ALL.map(|k| k.name());
        let mut seen = clears.to_vec();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), clears.len(), "one name each");
        for (i, k) in Clear::ALL.iter().enumerate() {
            assert_eq!(*k as usize, i, "{:?} is its own slot", k);
        }
        let writes = Write::ALL.map(|k| k.name());
        let mut seen = writes.to_vec();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), writes.len(), "one name each");
        for (i, k) in Write::ALL.iter().enumerate() {
            assert_eq!(*k as usize, i, "{:?} is its own slot", k);
        }
    }

    /// A strand draw's state: an 8-byte target the pipeline and the pass agree
    /// on, written whole, no blending, one sample, no depth, no quad mask.
    fn state() -> RasterState {
        RasterState {
            made: [103, 0, 0, 0, 0, 0, 0, 0],
            blend: [15 << 27, 0, 0, 0, 0, 0, 0, 0],
            samples: 1,
            alpha_to_coverage: false,
            depth_compare: 0,
            depth_write: 0,
            depth_attachment: None,
            depth_writer: None,
            depth_always: false,
            attached: [103, 0, 0, 0, 0, 0, 0, 0],
            size: (1066, 600),
            sample_mask: None,
            viewport: None,
            scissor: None,
            record: None,
            cull: 0,
            winding: 0,
            fill: 0,
            bias: [0.0; 3],
            clip: 0,
            conservative: false,
        }
    }

    #[test]
    fn the_strand_state_names_the_target_its_reader_needs() {
        let line = raster_line(&state());
        assert!(line.contains("rt=103/103 1066x600 match"), "{line}");
        assert!(line.contains("writes=0xf"), "{line}");
        assert!(line.contains("blend=0"), "{line}");
        assert!(line.contains("samples=1 a2c=0 depth=-"), "{line}");
        assert!(line.contains("quad_mask=-"), "no 0x470: every pixel, {line}");
        assert!(!line.contains("FORMAT-DIFFERS"), "{line}");
    }

    #[test]
    fn the_strand_state_says_whether_the_title_asked_for_conservative_raster() {
        // Off: the draw's rasterizer state asks for nothing the port drops.
        assert!(raster_line(&state()).contains(" clip=0 cons=0"), "{}", raster_line(&state()));
        // On: the console would have covered every pixel the ribbon touches,
        // which is the pass's own state and not the port's.
        let mut s = state();
        s.conservative = true;
        assert!(raster_line(&s).contains(" clip=0 cons=1"), "{}", raster_line(&s));
    }

    #[test]
    fn a_target_the_pass_attaches_in_another_format_is_named() {
        // Rendered into, read back as: one is the buffer the reader wants, the
        // other is a byte layout the key was not packed for.
        let mut s = state();
        s.attached[0] = 105;
        let line = raster_line(&s);
        assert!(line.contains("rt=103/105"), "{line}");
        assert!(line.contains("FORMAT-DIFFERS"), "{line}");
        // No target at all: the draw would reach nothing.
        s.attached = [0; 8];
        assert!(raster_line(&s).contains("NO-TARGET"), "{}", raster_line(&s));
    }

    #[test]
    fn the_depth_attachment_says_what_size_it_is_beside_the_colour_target() {
        // The strand draws' own depth, at the colour target's size: what the
        // scene pass wrote, and what the strands test against.
        let mut s = state();
        s.depth_attachment = Some(DepthAttachment {
            handle: 0x7f8a_2c00,
            format: 252,
            size: (1066, 600),
            samples: 1,
            memory: 0x10d2_0000,
        });
        s.depth_writer = Some(0x5d2c_3a1f_9e77_0b14);
        let line = raster_line(&s);
        assert!(
            line.contains(
                "depth_att=0x7f8a2c00 f252 1066x600 x1 mem=0x10d20000 matches last=5d2c3a1f9e770b14"
            ),
            "{line}"
        );
        // A depth a quarter of the target's is a copy of the scene's, not the
        // depth the scene drew into.
        s.depth_attachment.as_mut().expect("a depth").size = (533, 300);
        s.depth_writer = None;
        let half = raster_line(&s);
        assert!(half.contains("533x300 x1 mem=0x10d20000 HALF last=-"), "{half}");
        // A pass with no depth attachment at all.
        s.depth_attachment = None;
        assert!(raster_line(&s).contains("depth_att=-"), "{}", raster_line(&s));
    }

    #[test]
    fn a_depth_writer_names_the_program_that_wrote_that_texture_only() {
        // Nothing wrote this frame's depth through the texture yet.
        assert_eq!(depth_writer(0x1234), None);
        // A draw of the scene's program writes depth through it.
        note_depth_writer(0x1234, 0x0000_0000_5d2c_3a1f);
        assert_eq!(depth_writer(0x1234), Some(0x5d2c_3a1f), "the last writer");
        // Another texture's draw is not this one's writer.
        note_depth_writer(0x5678, 0x0000_0000_2d0c_ace6);
        assert_eq!(depth_writer(0x1234), None, "another depth texture took the record");
    }

    #[test]
    fn a_quad_mask_of_zero_and_a_depth_state_are_both_printed() {
        let mut s = state();
        s.sample_mask = Some(0);
        s.depth_compare = 3;
        s.depth_write = 1;
        s.viewport = Some([0.0, 0.0, 1066.0, 600.0, 0.0, 1.0]);
        s.scissor = Some([0, 0, 1066, 600]);
        let line = raster_line(&s);
        assert!(line.contains("quad_mask=0x0"), "a mask of zero drops the quad: {line}");
        assert!(line.contains("depth=compare=3 write=1"), "{line}");
        assert!(line.contains("vp=1066x600@0,0 z0..1"), "{line}");
        assert!(line.contains("sc=1066x600@0,0"), "{line}");
    }

    #[test]
    fn the_dither_the_pixel_program_tests_is_on_the_line() {
        // The nibble `rec[0x8c] >> 24` is the pixel program's first kill: one
        // bit a pixel of each 2x2 quad, and a nibble of zero is no pixel at all.
        let mut s = state();
        s.record = Some((7, 0, Gates { task: 7, n: 4, base: 0, strands: 9, mask: 0, instance: 3, alive: 0, looked: 0 }));
        let line = raster_line(&s);
        assert!(line.contains("rec=7 dither=0x0 n=4 strands=9 inst=3"), "{line}");
        s.record.as_mut().expect("a record").2.mask = 0b0101;
        assert!(raster_line(&s).contains("dither=0x5"), "{}", raster_line(&s));
        // No bytes captured: the line says so rather than printing a zero.
        s.record = None;
        assert!(raster_line(&s).ends_with("rec=-"), "{}", raster_line(&s));
    }

    #[test]
    fn a_window_counts_its_draws_and_the_states_it_saw() {
        let mut w = RasterWindow::default();
        // The same state three times: three draws, one state.
        for _ in 0..3 {
            w.note("a".into(), false);
        }
        assert_eq!((w.draws, w.states), (3, 1));
        assert_eq!(w.first.as_deref(), Some("a"), "the window keeps the first");
        assert_eq!(w.always, 0, "no depth switch on these");
        // A second state, then the first again: two changes, three states.
        w.note("b".into(), true);
        w.note("a".into(), false);
        assert_eq!((w.draws, w.states), (5, 3));
        assert_eq!(w.always, 1, "the one draw the depth switch touched");
        assert_eq!(w.first.as_deref(), Some("a"), "and only the first");
    }

    #[test]
    fn a_window_takes_its_state_and_starts_again() {
        // `note_raster` is quiet while the probe is off, which a test cannot
        // turn on, so the take itself is what is pinned here: a window that
        // left a state gives it up once, then reads empty.
        let mut w = RASTER.lock().unwrap_or_else(|e| e.into_inner());
        w.note(raster_line(&state()), false);
        drop(w);
        let (line, draws, states, always) = take_raster();
        assert_eq!((draws, states, always), (1, 1, 0), "one draw, no depth switch");
        assert!(line.contains("rt=103/103"), "{line}");
        let (line, draws, states, always) = take_raster();
        assert_eq!(line, "-", "nothing of this window's own left");
        assert_eq!((draws, states, always), (0, 0, 0));
    }

    #[test]
    fn the_output_is_zeroed_once_a_frame_and_only_with_the_switch() {
        assert!(!clear_due(false, 7, u64::MAX), "off, however stale the last clear");
        assert!(clear_due(true, 7, u64::MAX), "the first pass of a run");
        assert!(
            !clear_due(true, 7, 7),
            "the pass runs ~90 dispatches a frame: a clear each would cost a kernel each"
        );
        assert!(clear_due(true, 8, 7), "and again the next frame");
    }

    #[test]
    fn the_output_memory_is_printed_as_its_address_and_length() {
        assert_eq!(memory_of(0x1000, 0x3000), "0x1000+8192");
        assert_eq!(memory_of(0x1000, 0x1000), "0x1000+0", "a span of nothing");
    }

    /// An object record with the fields the pass reads, as `t71` holds them:
    /// a count in the high byte (`flag != 0`'s byte) and in the one below it.
    fn object(n: u32, segments: (u32, u32), mask: u32, instance: u32) -> Vec<u8> {
        let mut record = vec![0u8; RECORD];
        let mut put = |at: usize, v: u32| record[at..at + 4].copy_from_slice(&v.to_le_bytes());
        put(REC_N, (n << 24) | (n << 16));
        put(REC_INSTANCE, instance);
        put(REC_MASK, mask << 24);
        put(REC_A, segments.0);
        put(REC_B, segments.1);
        record
    }

    /// `strands` strands of `n` records, each record's tail set by `tail`.
    fn strand_records(n: u32, strands: usize, tail: impl Fn(usize) -> u16) -> Vec<u8> {
        let mut bytes = vec![0u8; STRAND_RECORD * n as usize * strands];
        for s in 0..strands {
            let at = s * STRAND_RECORD * n as usize + (n as usize - 1) * STRAND_RECORD + STRAND_TAIL;
            bytes[at..at + 2].copy_from_slice(&tail(s).to_le_bytes());
        }
        bytes
    }

    #[test]
    fn the_work_is_the_records_own_fields_where_the_shader_reads_them() {
        let record = object(4, (9, 6), 0b0101, 12);
        // 1.0 in `f16` keeps a strand, and so does anything above `1e-4`.
        let strands = strand_records(4, 3, |s| if s == 1 { 0 } else { 0x3c00 });
        let gates = gates(&record, &strands, 1).expect("a record and its strands");
        assert_eq!(gates.n, 4, "the record count is a byte of `0x54`");
        assert_eq!(
            super::gates(&record, &strands, 0).map(|g| g.n),
            Some(4),
            "and the same from the byte above it"
        );
        assert_eq!(gates.strands, 15, "the two counts at `0x104`/`0x10c` add");
        assert_eq!(gates.mask, 0b0101, "the 2x2 parity mask is the top byte of `0x8c`");
        assert_eq!(gates.instance, 12);
        assert_eq!((gates.alive, gates.looked), (2, 3), "one strand's tail is zero");
    }

    #[test]
    fn the_record_count_is_the_byte_the_programs_read() {
        // `CS_VisHair` takes bits 16-23 into `s8` (code offset 104) and bits
        // 24-31 into `s3` (112), and keeps `s8` when its `s6` is 0 (124, 160);
        // `VS_HairStrandGeometry` branches on its `s10` the same way (0x0088,
        // 0x00a0, 0x011c, 0x00d8). One rule for the two: the low byte when the
        // first root constant is 0, the top one when it is not.
        let mut record = vec![0u8; RECORD];
        record[REC_N..REC_N + 4].copy_from_slice(&(7u32 << 24 | 4 << 16).to_le_bytes());
        assert_eq!(strand_count(&record, 0), Some(4), "bits 16-23");
        assert_eq!(strand_count(&record, 1), Some(7), "bits 24-31");
        assert_eq!(strand_count(&record, 0x8000_0000), Some(7), "anything but 0");
        assert_eq!(strand_count(&[0u8; 8], 0), None, "a record cut short");
    }

    #[test]
    fn a_window_s_widths_are_the_seed_the_records_and_the_lengths_the_clamps_bind_at() {
        // Two records a strand, two strands: the first keeps itself, the
        // second's own half is zero and the program clips it away.
        let strands = strand_records(2, 2, |s| if s == 0 { 0x3c00 } else { 0 });
        let mut objects = vec![0u8; RECORD * 4];
        let record = object(2, (1, 1), 0xf, 1);
        objects[3 * RECORD..4 * RECORD].copy_from_slice(&record);
        // The draw's third root constant, its high half a half float of 1.0:
        // 1/256 world units a unit of segment length, so the 0.01 cap binds at
        // 2.56 and the 1e-6 floor at 0.000256.
        let seeds = WidthSeeds {
            low: Some(1.0),
            high: Some(1.0),
            bits: Some(0x3c00),
            first: Some([0, 0, 0x3c00_0000, 3]),
            draws: 4,
        };
        let line = widths_text(&seeds, Some(&objects), Some(&strands));
        for want in [
            "draws=4",
            // Which object record and which count byte the reading is: the
            // fourth root constant indexes `t71`, the first picks the byte of
            // `0x54` that is a strand's record count.
            "obj=3",
            "flag=0x00000000",
            "seed=1.000000..1.000000",
            "bits=0x3c00",
            "per_unit=0.003906..0.003906",
            "cap_len=2.5600..2.5600",
            "floor_len=0.000256..0.000256",
            "n=2 base=0x0 stride=32 culled=1/2 halves=0.000000/1.000000/1.000000",
        ] {
            assert!(line.contains(want), "{want:?} not in {line:?}");
        }
        // A seed of 0 never reaches the cap, and the floor is where it starts.
        let zero = WidthSeeds {
            low: Some(0.0),
            high: Some(0.0),
            ..seeds
        };
        let line = widths_text(&zero, Some(&objects), Some(&strands));
        assert!(line.contains("cap_len=never..never"), "{line}");
        assert!(line.contains("floor_len=never..never"), "{line}");
        // No strand records read: the seed's part still prints, the rest says
        // so - and which of the two reads is the one the window did not make.
        let line = widths_text(&seeds, Some(&objects), None);
        assert!(line.contains("n=- culled=- halves=- rec=1 t73=0"), "{line}");
        let line = widths_text(&seeds, None, Some(&strands));
        assert!(line.contains("n=- culled=- halves=- rec=0 t73=1"), "{line}");
    }

    #[test]
    fn a_strand_sample_starts_where_the_object_s_record_says_its_strands_start() {
        // One strand buffer holds every object's strands, so a walk from its
        // head reads whichever object comes first. Here another object's three
        // strands sit at the head with zero tails (every one of them culled),
        // and this object's two are kept: a sample that starts at 0 says
        // `culled=2/2` about the wrong strands.
        let n = 2usize;
        let stride = STRAND_RECORD * n;
        let head = 3 * stride;
        let mut bytes = vec![0u8; head + 2 * stride];
        for s in 0..2 {
            let at = head + s * stride + (n - 1) * STRAND_RECORD + STRAND_TAIL;
            bytes[at..at + 2].copy_from_slice(&0x3c00u16.to_le_bytes());
        }
        // The first root constant 0: the base is the dword at `0x6c`.
        let mut record = object(n as u32, (1, 1), 0xf, 1);
        record[REC_BASE_ONE..REC_BASE_ONE + 4].copy_from_slice(&(head as u32).to_le_bytes());
        let widths = strand_widths(&record, &bytes, 0).expect("a record");
        assert_eq!(widths.base, head as u64, "0x6c when the constant is 0");
        assert_eq!((widths.culled, widths.looked), (0, 2), "this object's, not the head's");
        assert_eq!(widths.halves, (1.0, 1.0, 1.0));
        // Anything else: `+0x7c + +0x80 * (flag - 1)`, so a flag of 2 steps
        // once from `0x7c` and lands on the same strands.
        let mut record = object(n as u32, (1, 1), 0xf, 1);
        record[REC_BASE_STEP..REC_BASE_STEP + 4].copy_from_slice(&(head as u32).to_le_bytes());
        let widths = strand_widths(&record, &bytes, 2).expect("a record");
        assert_eq!(widths.base, head as u64, "0x7c + 0x80 * (flag - 1)");
        assert_eq!((widths.culled, widths.looked), (0, 2));
        // The compute path's reading of the same record agrees, and its own
        // line prints the base it walked from.
        let gates = gates(&record, &bytes, 2).expect("a record");
        assert_eq!((gates.base, gates.alive, gates.looked), (head as u64, 2, 2));
        assert!(work_line(Some([1, 1, 1]), [64, 1, 1], None, Some(gates)).contains("base=0x60"));
        // A base past the captured bytes is no sample at all, not a wrong one.
        let mut record = object(n as u32, (1, 1), 0xf, 1);
        record[REC_BASE_ONE..REC_BASE_ONE + 4].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
        let widths = strand_widths(&record, &bytes, 0).expect("a record");
        assert_eq!((widths.culled, widths.looked), (0, 0));
    }

    #[test]
    fn the_strand_records_are_copied_for_the_vis_hair_probe_alone() {
        // c7-a and c7-b set `VICTORY_VISHAIR_PROBE` and not `VICTORY_HAIR_PROBE`
        // (`header.txt`) and printed `n=- culled=- halves=-` in every window.
        // The copy of `t73` was gated on the hair probe's switch through the
        // draw's `hair` flag, so the records the line reads were never taken:
        // the rule is the vis-hair probe and the draw's programs, nothing else.
        assert!(copies_strands(true, true), "the vis-hair probe, a hair draw");
        assert!(!copies_strands(false, true), "off: nothing is copied");
        assert!(!copies_strands(true, false), "another draw reads other slots");
    }

    #[test]
    fn the_fullest_blocks_name_where_the_ribbons_landed() {
        // a 1066 x 600 target in 16 x 10 blocks. Two blocks hold texels: the
        // one over a head (column 3, band 1) with 40, and the one over the
        // ponytail behind it (column 9, band 5) with 7.
        let mut counts = vec![0u64; 16 * 10];
        counts[1 * 16 + 3] = 40;
        counts[5 * 16 + 9] = 7;
        let text = blocks_text(&counts, 1066, 600);
        assert_eq!(
            text, "16x10 199..266,60..120:40 599..666,300..360:7",
            "the fullest first, each as the texels its block covers"
        );
        assert_eq!(blocks_text(&[0; 160], 1066, 600), "16x10 nothing", "nothing landed");
        assert_eq!(blocks_text(&[1, 2], 1066, 600), "-", "counts of no block grid");
        assert_eq!(blocks_text(&[0; 160], 0, 600), "-", "no picture");
    }

    #[test]
    fn a_window_s_strand_counts_are_what_its_draws_asked_for() {
        // The two numbers the scalp question compares: what a draw launches
        // (`inst=`) against the strands its record names (`strands=`).
        let mut counts = DrawCounts {
            draws: 0,
            verts: None,
            instances: None,
            indirect: 0,
        };
        assert_eq!(counts_text(&counts), "-", "a window without a strand draw");
        counts.draws = 3;
        counts.verts = Some((178, 178));
        counts.instances = Some((67, 5579));
        assert_eq!(counts_text(&counts), "draws=3 verts=178..178 inst=67..5579");
        // A draw issued from a record table has no counts of its own here: it
        // is counted apart rather than read twice.
        counts.indirect = 2;
        let line = counts_text(&counts);
        assert!(line.ends_with(" indirect=2"), "{line}");
        let steps_only = DrawCounts {
            draws: 2,
            verts: None,
            instances: None,
            indirect: 2,
        };
        assert_eq!(counts_text(&steps_only), "draws=2 verts=- inst=- indirect=2");
        let none = DrawCounts::default();
        assert_eq!(counts_text(&none), "-", "no draw, no counts");
    }

    #[test]
    fn a_window_without_a_strand_draw_prints_no_widths() {
        assert_eq!(widths_text(&WidthSeeds::default(), None, None), "-");
    }

    #[test]
    fn a_tail_at_or_below_the_threshold_kills_its_strand() {
        // The shader keeps a lane only where `1e-4 < f16`, and the nearest
        // `f16` below that constant is 1677: 1678 is the first that is above.
        assert!(!tail_kept(0), "a zero tail: the whole strand ends at 0x230");
        assert!(!tail_kept(1677));
        assert!(tail_kept(1678));
        assert!(tail_kept(0x3c00), "1.0");
        assert!(!tail_kept(0xbc00), "negative, however large its bits");
    }

    #[test]
    fn a_record_or_a_tail_that_is_not_all_there_says_nothing() {
        assert!(gates(&[0u8; 8], &[], 0).is_none(), "a record cut short");
        assert!(gates(&[0u8; RECORD], &[], 0).is_some(), "a zero record is a record");
        let short = vec![0u8; STRAND_RECORD - 2];
        let gates = gates(&object(2, (0, 0), 0, 0), &short, 1).expect("a record");
        assert_eq!((gates.alive, gates.looked), (0, 0), "no whole strand to look at");
    }

    #[test]
    fn the_work_line_prints_the_threads_asked_for_and_launched() {
        let record = object(3, (7, 0), 0xf, 1);
        let strands = strand_records(3, 2, |_| 0x3c00);
        let work = gates(&record, &strands, 1).expect("a record");
        // 2 groups of 64 threads = 128 launched; the shader asks for
        // 7 * (3 - 1) = 14.
        let line = work_line(Some([2, 1, 1]), [64, 1, 1], None, Some(work));
        assert!(line.contains("form=direct groups=2x1x1 tg=64x1x1 launched=128"), "{line}");
        assert!(line.contains("need=14"), "{line}");
        assert!(line.contains("mask=0xf"), "{line}");
        assert!(line.contains("tails=2/2"), "{line}");
        let indirect = work_line(None, [64, 1, 1], Some([5, 1, 1]), None);
        assert!(indirect.contains("form=indirect args=5x1x1 at encode"), "{indirect}");
        assert!(indirect.contains("launched=320"), "{indirect}");
        assert!(indirect.ends_with("work=-"), "{indirect}");
    }

    #[test]
    fn a_window_whose_arm_lost_its_download_still_wants_one() {
        // c3-a, frames 1720 to 3212: the window line ran, a strand draw armed
        // the hair's target, and the pass it drew in ended at the frame's
        // `Reset` with no download recorded - no visibility pass dispatched in
        // that window to end the pass early and let the next one land the arm.
        // The window must go on wanting, so the frame's next draw arms again
        // instead of the line reading one frame's snapshot for five seconds.
        let mut pending = Pending::new();
        pending.want();
        assert!(pending.arm(), "the window's first draw arms its target");
        pending.land(false);
        assert!(
            pending.arm(),
            "the window still wants a snapshot: nothing was recorded"
        );
    }

    #[test]
    fn a_recorded_download_ends_the_window_and_the_next_one_wants_again() {
        let mut pending = Pending::new();
        pending.want();
        assert!(pending.arm());
        assert!(!pending.arm(), "one arm at a time, however many draws");
        pending.land(true);
        assert!(!pending.arm(), "the window has its snapshot");
        pending.want();
        assert!(pending.arm(), "and the next window wants its own");
    }

    #[test]
    fn a_quiet_window_arms_nothing() {
        let mut pending = Pending::new();
        assert!(!pending.arm(), "no line has run yet");
    }
}
