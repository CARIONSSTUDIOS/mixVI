//! GPU-read-only title memory clipped out of shader write declarations
//! (`VICTORY_GPU_RO_SKIP`, ported from VIctory-Hydra `68ab1499`,
//! `crates/victory-gpu/src/shadow.rs` there; GPL-3.0-or-later). Plain std,
//! so its tests run everywhere.
//!
//! A shader that declares an unordered-access view over a big range of title
//! memory ([`crate::shadow::Shadow::shader_writes`]) makes the frame keep
//! that range's bytes before the submission and compare them after it
//! (`crate::shadow::Shadow::writing`, `::copy_back`). Much of what such a
//! declaration covers cannot be written at all: the title's `XMemVirtualAlloc`
//! protection gives the console's GPU access bits to memory shaders may only
//! read (`PAGE_GRAPHICS_READONLY` and the execute/execute-read pair), and no
//! shader can write a byte there.
//!
//! With the switch on, this table holds those ranges, kept merged and sorted,
//! and a write declaration is clipped to the sub-ranges outside them
//! ([`writable_subranges`]): the frame keeps and compares what shaders can
//! change. A declaration that overlaps nothing (the common case) takes two
//! atomic loads and returns.
//!
//! Correctness comes first: `VICTORY_GPU_RO_CHECK=1` turns the skip off and
//! compares instead ([`check_changed`]): a copy-back piece or page that
//! differs from its bytes before the submission while lying in a range the
//! table calls read-only means the table is wrong, and it is warned about by
//! address for a human to read. The count is on the frame line
//! ([`frame_line`]) in both modes. Hydra measured +16 % median fps on Windows
//! with the skip on and 0 warnings in the check mode. Here the check mode ran
//! clean and the switch ships **off** (`VICTORY_GPU_RO_SKIP=1` asks for it):
//! nothing has yet run with the skip on, so no picture on this Mac has been
//! compared with the picture as it was.

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{OnceLock, RwLock};

/// Bytes of write declarations clipped as GPU-read-only since the last frame
/// line.
static CLIPPED: AtomicU64 = AtomicU64::new(0);
/// Write declarations clipped since the last frame line.
static CLIPPED_RANGES: AtomicU64 = AtomicU64::new(0);
/// Sub-ranges the clipped declarations kept.
static KEPT_RANGES: AtomicU64 = AtomicU64::new(0);
/// What the check mode compared since the last frame line: changed pieces
/// and pages seen, and those inside a range the table calls read-only.
static CHECKED: AtomicU64 = AtomicU64::new(0);
static WARNINGS: AtomicU64 = AtomicU64::new(0);
/// Warnings since boot: the per-warning log lines stop after
/// [`WARN_LINES`], the count does not.
static WARNED_TOTAL: AtomicU64 = AtomicU64::new(0);
/// Log lines per table change (first ones) and warnings ever.
const WARN_LINES: u64 = 16;
const NOTED_LINES: u64 = 8;

/// Whether shader write declarations exclude GPU-read-only sub-ranges.
///
/// Off unless asked for (`VICTORY_GPU_RO_SKIP=1`; `0`, empty or unset: off),
/// where Hydra ships it on. The difference is what has been measured here:
/// the check mode ran clean (0 warnings), but nothing has yet run with the
/// skip on, so no frame here has been compared with the picture as it was.
/// A skip that hid a real write would show as a wrong picture, so the switch
/// stays off until a run compares the two. `VICTORY_GPU_RO_CHECK=1` forces it
/// off and declares full ranges, so that the compare can check the table.
pub(crate) fn skip() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = !check() && switch_rule(std::env::var("VICTORY_GPU_RO_SKIP").ok().as_deref());
        tracing::info!(
            on,
            "VICTORY_GPU_RO_SKIP: shader write declarations leave out title memory the GPU only reads ({on} here)"
        );
        on
    })
}

/// `VICTORY_GPU_RO_SKIP`'s rule: on only for `1`, so that a run says so.
fn switch_rule(value: Option<&str>) -> bool {
    value.map(str::trim) == Some("1")
}

/// Verification mode (`VICTORY_GPU_RO_CHECK=1`, off by default): shader write
/// declarations keep their whole range, and a copy-back piece or page that
/// differs inside a GPU-read-only range is warned about
/// ([`check_changed`]).
pub(crate) fn check() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("VICTORY_GPU_RO_CHECK").is_some_and(|v| v == "1");
        if on {
            tracing::info!(
                "VICTORY_GPU_RO_CHECK=1: shader write declarations are not clipped; a copy-back piece that differs inside GPU-read-only title memory is warned about"
            );
        }
        on
    })
}

/// The GPU-read-only ranges of title memory: sorted, disjoint, merged.
fn table() -> &'static RwLock<Vec<(u64, u64)>> {
    static TABLE: OnceLock<RwLock<Vec<(u64, u64)>>> = OnceLock::new();
    TABLE.get_or_init(|| RwLock::new(Vec::new()))
}

/// The first and last byte the table covers, for the fast path: a range at or
/// past `[BOUNDS[0], BOUNDS[1])` cannot overlap it.
static BOUNDS: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

fn update_bounds(all: &[(u64, u64)]) {
    let (lo, hi) = match (all.first(), all.last()) {
        (Some(&(first, _)), Some(&(_, last))) => (first, last),
        _ => (0, 0),
    };
    BOUNDS[0].store(lo, Relaxed);
    BOUNDS[1].store(hi, Relaxed);
}

/// Records `[at, at + len)` as title memory the GPU cannot write.
pub fn title_memory_gpu_readonly(at: usize, len: usize) {
    if len == 0 {
        return;
    }
    let start = at as u64;
    let Some(end) = (at as u64).checked_add(len as u64) else {
        return;
    };
    let mut all = table().write().unwrap_or_else(|e| e.into_inner());
    let (mut cur_s, mut cur_e) = (start, end);
    let mut merged = Vec::with_capacity(all.len() + 1);
    let mut inserted = false;
    for &(a, b) in all.iter() {
        if b < cur_s {
            merged.push((a, b));
        } else if a > cur_e {
            if !inserted {
                merged.push((cur_s, cur_e));
                inserted = true;
            }
            merged.push((a, b));
        } else {
            cur_s = cur_s.min(a);
            cur_e = cur_e.max(b);
        }
    }
    if !inserted {
        merged.push((cur_s, cur_e));
    }
    let n = merged.len() as u64;
    let total: u64 = merged.iter().map(|&(a, b)| b - a).sum();
    *all = merged;
    update_bounds(&all);
    drop(all);
    if n <= NOTED_LINES || n.is_power_of_two() {
        tracing::info!(
            at = format_args!("{start:#x}"),
            len = format_args!("{len:#x}"),
            ranges = n,
            mb = format_args!("{:.1}", total as f64 / 1e6),
            "GPU-read-only title memory noted (VICTORY_GPU_RO_SKIP)"
        );
    }
}

/// Forgets `[at, at + len)` as GPU-read-only title memory: the title gave the
/// range a protection that lets shaders write it (or gave it back).
pub fn title_memory_gpu_writable(at: usize, len: usize) {
    if len == 0 {
        return;
    }
    let start = at as u64;
    let end = start.saturating_add(len as u64);
    if BOUNDS[1].load(Relaxed) <= start || BOUNDS[0].load(Relaxed) >= end {
        return;
    }
    let mut all = table().write().unwrap_or_else(|e| e.into_inner());
    let mut next = Vec::with_capacity(all.len() + 1);
    for &(a, b) in all.iter() {
        if b <= start || a >= end {
            next.push((a, b));
        } else {
            if a < start {
                next.push((a, start));
            }
            if b > end {
                next.push((end, b));
            }
        }
    }
    *all = next;
    update_bounds(&all);
}

/// The title let go of the memory at `at`: with `len` 0 (the extent is not
/// known) the range that starts there is forgotten, else `[at, at + len)`.
pub fn title_memory_gpu_freed(at: usize, len: usize) {
    let start = at as u64;
    if BOUNDS[1].load(Relaxed) <= start {
        return;
    }
    if len != 0 {
        title_memory_gpu_writable(at, len);
        return;
    }
    let mut all = table().write().unwrap_or_else(|e| e.into_inner());
    let before = all.len();
    all.retain(|&(a, _)| a != start);
    if all.len() != before {
        update_bounds(&all);
    }
}

/// Subtracts the GPU-read-only ranges from `[start, start + len)`.
///
/// `None` when nothing overlaps (the fast path: no allocation, the table not
/// even read); else the GPU-writable sub-ranges it leaves, in order, empty
/// when shaders cannot write any of it.
pub(crate) fn writable_subranges(start: u64, len: u64) -> Option<Vec<(u64, u64)>> {
    let end = start.saturating_add(len);
    if len == 0 || BOUNDS[1].load(Relaxed) <= start || BOUNDS[0].load(Relaxed) >= end {
        return None;
    }
    let all = table().read().unwrap_or_else(|e| e.into_inner());
    subtract(&all, start, end)
}

/// [`writable_subranges`] over `all`, sorted the way the table keeps it.
fn subtract(all: &[(u64, u64)], start: u64, end: u64) -> Option<Vec<(u64, u64)>> {
    let mut i = all.partition_point(|&(_, b)| b <= start);
    if all.get(i).is_none_or(|&(a, _)| a >= end) {
        return None;
    }
    let mut out = Vec::new();
    let mut cursor = start;
    while let Some(&(a, b)) = all.get(i) {
        if a >= end {
            break;
        }
        if a > cursor {
            out.push((cursor, a));
        }
        cursor = cursor.max(b.min(end));
        if cursor >= end {
            break;
        }
        i += 1;
    }
    if cursor < end {
        out.push((cursor, end));
    }
    Some(out)
}

/// Whether `[start, start + len)` overlaps any GPU-read-only range.
pub(crate) fn overlaps(start: u64, len: u64) -> bool {
    let end = start.saturating_add(len);
    if len == 0 || BOUNDS[1].load(Relaxed) <= start || BOUNDS[0].load(Relaxed) >= end {
        return false;
    }
    let all = table().read().unwrap_or_else(|e| e.into_inner());
    let i = all.partition_point(|&(_, b)| b <= start);
    all.get(i).is_some_and(|&(a, _)| a < end)
}

/// Clips a shader's write declaration of `[at, at + len)` to what it can
/// write: `None` when the skip is off, or nothing of it is GPU-read-only
/// (declare the whole range, as before); else the sub-ranges to declare.
pub(crate) fn clip(at: u64, len: u64) -> Option<Vec<(u64, u64)>> {
    if !skip() {
        return None;
    }
    let ranges = writable_subranges(at, len)?;
    let kept: u64 = ranges.iter().map(|&(a, b)| b - a).sum();
    let clipped = len - kept;
    CLIPPED.fetch_add(clipped, Relaxed);
    CLIPPED_RANGES.fetch_add(1, Relaxed);
    KEPT_RANGES.fetch_add(ranges.len() as u64, Relaxed);
    log_clip(at, len, clipped, &ranges);
    Some(ranges)
}

/// The first declarations of a shape, at info: the few a picture bug would be
/// looked for in.
fn log_clip(at: u64, len: u64, clipped: u64, ranges: &[(u64, u64)]) {
    static LOGGED: RwLock<Option<std::collections::HashSet<(u64, u64)>>> = RwLock::new(None);
    let mut seen = LOGGED.write().unwrap_or_else(|e| e.into_inner());
    let set = seen.get_or_insert_with(Default::default);
    if set.len() >= 64 || !set.insert((at, len)) {
        return;
    }
    let kept: Vec<String> = ranges.iter().map(|&(a, b)| format!("{a:#x}..{b:#x}")).collect();
    tracing::info!(
        declared = format_args!("{at:#x}..{:#x}", at + len),
        clipped_mb = format_args!("{:.1}", clipped as f64 / 1e6),
        kept = kept.join(", "),
        "shader UAV write declaration clipped to what shaders can write (VICTORY_GPU_RO_SKIP=0 disables)"
    );
}

/// Check mode: a copy-back piece or page at `[at, at + len)` differs from its
/// bytes before the submission. Warn when the table calls it read-only: the
/// skip would have hidden a write shaders did make.
pub(crate) fn check_changed(at: usize, len: usize) {
    if !check() {
        return;
    }
    note_changed(at, len);
}

/// [`check_changed`]'s count and warning, without asking whether the check
/// mode is on (the tests count a piece directly).
fn note_changed(at: usize, len: usize) {
    CHECKED.fetch_add(1, Relaxed);
    if !overlaps(at as u64, len as u64) {
        return;
    }
    WARNINGS.fetch_add(1, Relaxed);
    let n = WARNED_TOTAL.fetch_add(1, Relaxed) + 1;
    if n <= WARN_LINES || n.is_power_of_two() {
        tracing::warn!(
            hit = n,
            piece = format_args!("{at:#x}..{:#x}", at as u64 + len as u64),
            "VICTORY_GPU_RO_CHECK: GPU compare saw changed bytes inside title memory the GPU is said only to read"
        );
    }
}

/// The frame line's part: what the skip clipped and what the check found,
/// since the last line (empty when neither switch is in play).
pub(crate) fn frame_line(frames: f64) -> String {
    if !skip() && !check() {
        return String::new();
    }
    format!("; gpu-ro{}", report(frames))
}

/// What the skip clipped and what the check found since the last line, for
/// the Metal frame summary (the D3D12 host's line is not the one a Metal run
/// prints): `": 1.2 MB/frame ..."`, or empty when neither switch is in play.
pub(crate) fn report(frames: f64) -> String {
    let frames = frames.max(1.0);
    let clipped = CLIPPED.swap(0, Relaxed) as f64 / 1e6 / frames;
    let clipped_ranges = CLIPPED_RANGES.swap(0, Relaxed) as f64 / frames;
    let kept = KEPT_RANGES.swap(0, Relaxed) as f64 / frames;
    let checked = CHECKED.swap(0, Relaxed) as f64 / frames;
    let warnings = WARNINGS.swap(0, Relaxed);
    if check() {
        return format!(" check: {checked:.0} changed pieces/frame compared with the read-only table, {warnings} warnings");
    }
    if skip() {
        return format!(
            ": {clipped:.1} MB/frame of shader writes left out in {clipped_ranges:.0} declarations ({kept:.0} ranges kept), {warnings} warnings"
        );
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The table as the tests set it: `[start, start + len)` read-only,
    /// nothing else.
    fn only(ranges: &[(u64, u64)]) -> Vec<(u64, u64)> {
        ranges.to_vec()
    }

    fn subtract_of(ranges: &[(u64, u64)], start: u64, end: u64) -> Option<Vec<(u64, u64)>> {
        subtract(&only(ranges), start, end)
    }

    #[test]
    fn the_skip_is_on_only_when_a_run_asks_for_it() {
        assert!(!switch_rule(None));
        assert!(!switch_rule(Some("0")));
        assert!(!switch_rule(Some("")));
        assert!(!switch_rule(Some("off")));
        assert!(switch_rule(Some("1")));
        assert!(switch_rule(Some(" 1 ")));
    }

    #[test]
    fn a_range_outside_the_table_is_left_alone() {
        assert_eq!(subtract_of(&[(0x1000, 0x2000)], 0x2000, 0x3000), None);
        assert_eq!(subtract_of(&[(0x1000, 0x2000)], 0x0000, 0x1000), None);
        assert_eq!(subtract_of(&[], 0x1000, 0x2000), None);
    }

    #[test]
    fn touching_ranges_do_not_clip() {
        // Declared range ends where the read-only one starts, and the other way round.
        assert_eq!(subtract_of(&[(0x2000, 0x3000)], 0x1000, 0x2000), None);
        assert_eq!(subtract_of(&[(0x1000, 0x2000)], 0x2000, 0x3000), None);
        // Two read-only ranges touching each other: still nothing inside the declaration.
        assert_eq!(subtract_of(&[(0x1000, 0x2000), (0x2000, 0x3000)], 0x3000, 0x4000), None);
    }

    #[test]
    fn a_nested_read_only_range_is_cut_out_of_the_middle() {
        assert_eq!(
            subtract_of(&[(0x2000, 0x3000)], 0x1000, 0x4000),
            Some(vec![(0x1000, 0x2000), (0x3000, 0x4000)])
        );
    }

    #[test]
    fn an_overlapping_read_only_range_is_cut_at_its_edge() {
        // Its end lies inside the declaration.
        assert_eq!(subtract_of(&[(0x1800, 0x2800)], 0x2000, 0x3000), Some(vec![(0x2800, 0x3000)]));
        // Its start lies inside the declaration.
        assert_eq!(subtract_of(&[(0x2800, 0x3800)], 0x2000, 0x3000), Some(vec![(0x2000, 0x2800)]));
    }

    #[test]
    fn a_read_only_range_covering_the_whole_declaration_leaves_nothing() {
        assert_eq!(subtract_of(&[(0x1000, 0x4000)], 0x2000, 0x3000), Some(vec![]));
        assert_eq!(subtract_of(&[(0x2000, 0x3000)], 0x2000, 0x3000), Some(vec![]));
    }

    #[test]
    fn several_read_only_ranges_and_an_already_empty_one() {
        assert_eq!(
            subtract_of(&[(0x1000, 0x2000), (0x2000, 0x3000), (0x4000, 0x5000)], 0x1000, 0x6000),
            Some(vec![(0x3000, 0x4000), (0x5000, 0x6000)])
        );
    }

    #[test]
    fn an_empty_declaration_clips_to_nothing_and_overlaps_nothing() {
        assert_eq!(subtract_of(&[(0x1000, 0x2000)], 0x1000, 0x1000), None);
        assert_eq!(subtract_of(&[(0x1000, 0x2000)], 0x2000, 0x1000), None);
    }

    #[test]
    fn the_table_merges_touching_and_overlapping_ranges_and_copying_it_out_clips() {
        // An address no other test and no title memory uses: the table is the process's.
        let at = 0x5a00_0000_usize;
        title_memory_gpu_readonly(at, 0x2000);
        title_memory_gpu_readonly(at + 0x2000, 0x2000);
        title_memory_gpu_readonly(at + 0x1000, 0x1000);
        {
            let all = table().read().unwrap_or_else(|e| e.into_inner());
            let mine: Vec<_> = all
                .iter()
                .copied()
                .filter(|&(a, b)| a >= at as u64 && b <= (at + 0x4000) as u64)
                .collect();
            assert_eq!(mine, vec![(at as u64, (at + 0x4000) as u64)]);
        }
        // Inside: the whole declaration is read-only.
        assert_eq!(writable_subranges(at as u64 + 0x100, 0x100), Some(vec![]));
        assert!(overlaps(at as u64 + 0x100, 0x100));
        // Straddling its end: only the rest is left.
        assert_eq!(
            writable_subranges(at as u64 + 0x3f00, 0x200),
            Some(vec![(at as u64 + 0x4000, at as u64 + 0x4100)])
        );
        // Away from it: the fast path.
        assert_eq!(writable_subranges(at as u64 + 0x8000, 0x100), None);
        // Given back: no longer read-only.
        title_memory_gpu_writable(at, 0x4000);
        assert_eq!(writable_subranges(at as u64 + 0x100, 0x100), None);
        assert!(!overlaps(at as u64 + 0x100, 0x100));
    }

    #[test]
    fn a_changed_piece_inside_a_read_only_range_is_a_warning() {
        let at = 0x5c00_0000_usize;
        title_memory_gpu_readonly(at, 0x2000);
        let (checked, warned) = (CHECKED.load(Relaxed), WARNINGS.load(Relaxed));
        // Inside: counted and warned.
        note_changed(at + 0x100, 0x100);
        assert_eq!(CHECKED.load(Relaxed) - checked, 1);
        assert_eq!(WARNINGS.load(Relaxed) - warned, 1);
        // Straddling its end: warned (the skip would have hidden part of it).
        note_changed(at + 0x1f00, 0x200);
        assert_eq!(WARNINGS.load(Relaxed) - warned, 2);
        // Outside, and empty: counted, not warned.
        note_changed(at + 0x8000, 0x100);
        note_changed(at, 0);
        assert_eq!(CHECKED.load(Relaxed) - checked, 4);
        assert_eq!(WARNINGS.load(Relaxed) - warned, 2);
        title_memory_gpu_writable(at, 0x2000);
    }

    #[test]
    fn freed_memory_is_forgotten() {
        let at = 0x5b00_0000_usize;
        title_memory_gpu_readonly(at, 0x1000);
        title_memory_gpu_readonly(at + 0x4000, 0x1000);
        // An extent: cut out of the range that holds it, so that only it
        // is left writable there.
        title_memory_gpu_freed(at + 0x100, 0x100);
        assert_eq!(writable_subranges(at as u64, 0x1000), Some(vec![(at as u64 + 0x100, at as u64 + 0x200)]));
        // Without one: the range that starts there, all of it writable again.
        title_memory_gpu_freed(at + 0x4000, 0);
        assert_eq!(writable_subranges(at as u64 + 0x4000, 0x1000), None);
        // Nothing read-only left of the first one either: nothing to clip.
        title_memory_gpu_writable(at, 0x1000);
        assert_eq!(writable_subranges(at as u64, 0x1000), None);
    }
}
