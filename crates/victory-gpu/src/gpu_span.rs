//! mac: how long the GPU was busy at all, from the intervals its command
//! buffers ran in (`VICTORY_GPU=metal`).
//!
//! `gpu_ms` in the Metal frame summary is a sum: the library adds each
//! command buffer's `GPUEndTime - GPUStartTime`, so two buffers that ran at
//! the same time are counted twice and the sum is only an upper bound. The
//! library records each buffer's `[start, end)` beside that sum (a ring of
//! [`SLOTS`] pairs, [`pointers`]), and [`drain`] merges them, so the frame
//! line can print the time the GPU was busy at all and the longest single
//! buffer. A few intervals a frame: no switch.
//!
//! Plain std, so its tests run everywhere; unused where the backend is the
//! D3D12 host's.
#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::atomic::{AtomicU64, Ordering};

/// Intervals the ring holds between two drains. A drain runs once per 5 s
/// report ([`crate::metal`]'s `REPORT`), and a window holds one interval per
/// command buffer committed in it: at the 30 fps cap and
/// `VICTORY_METAL_EARLY_COMMIT`'s ~52 buffers a frame that is ~7,800 — the
/// ring used to hold 2,048, so a drain kept the last quarter of a window and
/// `gpu_busy_ms` read 10 ms a frame where the buffers' own sum said 32.4.
/// This holds such a window eight times over. A drain that still finds it
/// full loses the oldest ones ([`Span::lost`]) and says so in the report.
pub(crate) const SLOTS: usize = 65_536;

/// The count of intervals recorded so far (the library publishes it after
/// the pair it names).
static HEAD: AtomicU64 = AtomicU64::new(0);
/// The intervals' `(start, end)` in nanoseconds, at `index % SLOTS`.
static RING: [AtomicU64; SLOTS * 2] = [const { AtomicU64::new(0) }; SLOTS * 2];
/// The count this side has read.
static READ: AtomicU64 = AtomicU64::new(0);

/// The three words the library is given at init: where to count the
/// intervals, where to write them, and how many fit.
pub(crate) fn pointers() -> (u64, u64, u64) {
    (
        HEAD.as_ptr() as u64,
        RING.as_ptr() as u64,
        SLOTS as u64,
    )
}

/// What a drain found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Span {
    /// The time covered by the merged intervals: the GPU busy time (ns).
    pub(crate) busy_ns: u64,
    /// How many merged intervals that is (fewer than the buffers when they
    /// ran at the same time or back to back).
    pub(crate) spans: u64,
    /// The longest single command buffer (ns).
    pub(crate) longest_ns: u64,
    /// Intervals recorded into the ring between two drains that did not fit
    /// (lost, never counted).
    pub(crate) lost: u64,
}

/// The union of `ranges`, in place: overlapping, touching (one ends where
/// the next starts) and nested ranges become one, and an unsorted list is
/// sorted first. Ranges that end at or before they start are dropped.
/// Returns the time covered and how many ranges that is.
pub(crate) fn merge(ranges: &mut Vec<(u64, u64)>) -> (u64, u64) {
    ranges.retain(|(start, end)| end > start);
    ranges.sort_unstable();
    let mut busy = 0;
    let mut spans = 0;
    let mut cur: Option<(u64, u64)> = None;
    for &(start, end) in ranges.iter() {
        match cur {
            Some((from, to)) if start <= to => cur = Some((from, to.max(end))),
            Some((from, to)) => {
                busy += to - from;
                spans += 1;
                cur = Some((start, end));
            }
            None => cur = Some((start, end)),
        }
    }
    if let Some((from, to)) = cur {
        busy += to - from;
        spans += 1;
    }
    (busy, spans)
}

/// Takes the intervals recorded since the last drain and merges them.
pub(crate) fn drain() -> Span {
    let head = HEAD.load(Ordering::Acquire);
    let mut read = READ.load(Ordering::Relaxed);
    let mut lost = 0;
    if head.saturating_sub(read) > SLOTS as u64 {
        lost = head - read - SLOTS as u64;
        read = head - SLOTS as u64;
    }
    let mut intervals: Vec<(u64, u64)> = Vec::with_capacity((head - read) as usize);
    for index in read..head {
        let at = (index % SLOTS as u64) as usize * 2;
        intervals.push((
            RING[at].load(Ordering::Relaxed),
            RING[at + 1].load(Ordering::Relaxed),
        ));
    }
    READ.store(head, Ordering::Relaxed);
    let longest_ns = intervals.iter().map(|(start, end)| end - start).max().unwrap_or(0);
    let (busy_ns, spans) = merge(&mut intervals);
    Span { busy_ns, spans, longest_ns, lost }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn merged(ranges: &[(u64, u64)]) -> (u64, u64) {
        merge(&mut ranges.to_vec())
    }

    #[test]
    fn nothing_covers_nothing() {
        assert_eq!(merged(&[]), (0, 0));
        // Ranges that end where they start, or before.
        assert_eq!(merged(&[(10, 10), (20, 5)]), (0, 0));
    }

    #[test]
    fn overlapping_ranges_count_once() {
        assert_eq!(merged(&[(0, 10), (5, 20)]), (20, 1));
        assert_eq!(merged(&[(5, 20), (0, 10)]), (20, 1));
        assert_eq!(merged(&[(0, 10), (5, 20), (18, 30)]), (30, 1));
    }

    #[test]
    fn touching_ranges_are_one_interval() {
        assert_eq!(merged(&[(0, 10), (10, 20)]), (20, 1));
        // An interval that starts a nanosecond later is a gap.
        assert_eq!(merged(&[(0, 10), (11, 20)]), (19, 2));
    }

    #[test]
    fn nested_ranges_count_once_by_the_outer() {
        assert_eq!(merged(&[(0, 100), (10, 20), (30, 40)]), (100, 1));
        assert_eq!(merged(&[(10, 20), (0, 100), (30, 40)]), (100, 1));
        // One that pokes out of the outer one extends it.
        assert_eq!(merged(&[(0, 100), (90, 120)]), (120, 1));
    }

    #[test]
    fn unsorted_ranges_are_sorted_first() {
        assert_eq!(merged(&[(50, 60), (0, 10), (20, 30), (10, 20)]), (40, 2));
        assert_eq!(merged(&[(70, 80), (10, 20), (60, 70), (0, 5)]), (35, 3));
    }

    /// [`HEAD`], [`READ`] and [`RING`] are the process's, not a test's: one
    /// test at a time, and it starts from an empty ring.
    fn ring() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _ = drain();
        guard
    }

    /// What the library does: write the pair, then publish the count.
    fn record(start: u64, end: u64) {
        let index = HEAD.load(Ordering::Relaxed) + 1;
        let at = (index - 1) % SLOTS as u64;
        let at = at as usize * 2;
        RING[at].store(start, Ordering::Relaxed);
        RING[at + 1].store(end, Ordering::Relaxed);
        HEAD.store(index, Ordering::Release);
    }

    #[test]
    fn a_window_of_command_buffers_fits_the_ring() {
        let _ring = ring();
        // The old ring's size: 5 s of ~52 command buffers a frame at the
        // 30 fps cap (some 7,800 intervals) overflows it.
        const OLD_SLOTS: usize = 2048;
        const WINDOW: u64 = 7_800;
        // One command buffer's GPU time, and the gap to the next: back to
        // back, so the window is one merged interval.
        const EACH: u64 = 100_000;
        assert!(WINDOW as usize > OLD_SLOTS);
        for i in 0..WINDOW {
            record(i * EACH, (i + 1) * EACH);
        }
        let span = drain();
        // Nothing of the window is lost, so `gpu_busy_ms` is the window's
        // whole GPU time rather than the last `OLD_SLOTS` intervals' share.
        assert_eq!(span.lost, 0);
        assert_eq!(span.spans, 1);
        assert_eq!(span.busy_ns, WINDOW * EACH);
        assert_eq!(span.longest_ns, EACH);
    }

    #[test]
    fn the_ring_is_drained_and_merged() {
        let _ring = ring();
        record(1_000, 2_000);
        record(1_500, 3_000);
        record(5_000, 6_000);
        let span = drain();
        assert_eq!(
            span,
            Span { busy_ns: 3_000, spans: 2, longest_ns: 1_500, lost: 0 }
        );
        // Drained: nothing the second time, and the longest is the longest
        // single buffer, not a merged interval.
        assert_eq!(drain(), Span::default());
    }
}
