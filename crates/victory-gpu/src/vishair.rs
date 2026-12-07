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

/// Whether the probe still wants this window's snapshot of the output: one a
/// window, taken by the pass's first dispatch after a window's line has run.
static WANT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// mac (`VICTORY_VISHAIR_PROBE`): whether to download the pass's output now.
pub(crate) fn want_snapshot() -> bool {
    on() && WANT.swap(false, Ordering::Relaxed)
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
    if on() {
        WANT.store(true, Ordering::Relaxed);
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
        "hair locks held taken in the bitmap buffer, lanes that gave up waiting for one in the \
         window, passes the fix isolated, what the title asked to be cleared and whether the port \
         did it, writes into title memory a render target's span covers, the bytes the pass's \
         output memory holds, and what the GPU left in its texture"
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
}
