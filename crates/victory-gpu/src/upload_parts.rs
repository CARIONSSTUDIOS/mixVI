//! mac: what a frame's upload job spent its time on. Plain std, so its rule's
//! test runs anywhere.
//!
//! The submit worker's `w:detile` on the site line is one `Refresh` job:
//! 3.2 ms a frame in `c8-a`, 12.4 ms in its slowest window, and the detiling
//! of bytes is 0.12 ms of it. With `VICTORY_TEXCACHE_STATS=1` the same replay
//! detiled 0.08 MiB a frame (`cache-a`: 1,071 MiB and 1,577 ms of CPU over
//! 13,449 frames), because the write watch and the per-page hashes skip what
//! the title did not rewrite: `up_cnt=[0, 1.4, 0]` a frame, and no sampled
//! check ever found a change. What the rest of the job is can only be guessed
//! at from the lines beside it, so the job itself says it, by part:
//!
//! - [`Part::Plan`]: the walk over the viewed textures
//!   (`metal::texture::refresh_viewed`'s locked pass, the dirty-page budget,
//!   the untracked checks it hands on);
//! - [`Part::Take`]: taking each planned texture's dirty pages (its tracker,
//!   its pages, `note_used`);
//! - [`Part::Detile`]: reading them out of the title's memory, hashing the
//!   pages and copying the rows that changed into staging -- what
//!   `VICTORY_TEXCACHE_STATS=1` also times, as `copy_stats`'s last field;
//! - [`Part::Larp`]: the fill of larp's handles
//!   (`metal::larp_textures::drain`, which reports its own slowest drain as
//!   `drain_max_ms`).
//!
//! The frame line prints them as `upload_parts_ms=[plan take detile larp]`, so
//! the rest of the job is `upload_job_ms` less their sum, and the next run
//! says which of the four that rest is instead of a guess. The parts are taken
//! by the thread the job runs on -- the detile thread by default
//! (`crate::metal_async_upload`), the submit worker when it is told to keep
//! them -- so they are CPU time across those threads, not wall time.
//!
//! With the parts off nothing here is called at all; they are on with the
//! rest of the frame line, and each costs one `Instant::elapsed` a frame.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// A part of the frame's upload job, counted apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    /// The walk over the viewed textures, before anything is taken.
    Plan,
    /// Taking the planned textures' dirty pages.
    Take,
    /// Reading, hashing and detiling them into staging.
    Detile,
    /// Larp's fill of its handles.
    Larp,
}

impl Part {
    /// Every part, in the order the frame line prints them.
    pub(crate) const ALL: [Part; 4] = [Part::Plan, Part::Take, Part::Detile, Part::Larp];

    /// The name it goes by on the frame line.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Part::Plan => "plan",
            Part::Take => "take",
            Part::Detile => "detile",
            Part::Larp => "larp",
        }
    }
}

/// Nanoseconds each part took since the last [`take`].
static NS: [AtomicU64; 4] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];

/// Records that `part` of the job took `took`.
pub(crate) fn add(part: Part, took: Duration) {
    let index = Part::ALL.iter().position(|&p| p == part).unwrap_or(0);
    NS[index].fetch_add(took.as_nanos() as u64, Ordering::Relaxed);
}

/// The nanoseconds each part took, in [`Part::ALL`]'s order, and starts the
/// window again.
pub(crate) fn take() -> [u64; 4] {
    let mut out = [0u64; 4];
    for (slot, counter) in out.iter_mut().zip(NS.iter()) {
        *slot = counter.swap(0, Ordering::Relaxed);
    }
    out
}

/// The parts of the job as the frame line prints them, a millisecond a frame
/// for the `frames` of the window, and starts the window again:
/// `plan 0.10 take 0.30 detile 0.12 larp 1.50`.
pub(crate) fn line(frames: f64) -> String {
    let frames = frames.max(1.0);
    let mut out = String::new();
    for (ns, part) in take().iter().zip(Part::ALL) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&format!("{} {:.2}", part.name(), *ns as f64 / 1e6 / frames));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{NS, Part, add, line, take};
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    /// Each part is counted under its own place and name, printed as the line
    /// says, and a reading starts the window again. One test, because the
    /// counters are the process's and two tests would count each other.
    #[test]
    fn each_part_of_the_upload_job_is_counted_apart_and_read_once() {
        assert_eq!(Part::ALL.map(Part::name), ["plan", "take", "detile", "larp"]);
        add(Part::Detile, Duration::from_millis(3));
        add(Part::Larp, Duration::from_millis(2));
        add(Part::Detile, Duration::from_micros(500));
        assert_eq!(take(), [0, 0, 3_500_000, 2_000_000], "nanoseconds, by part");
        assert_eq!(take(), [0; 4], "a reading starts the window again");
        // What the frame line prints: milliseconds a frame, named.
        add(Part::Plan, Duration::from_micros(200));
        add(Part::Detile, Duration::from_millis(7));
        assert_eq!(line(2.0), "plan 0.10 take 0.00 detile 3.50 larp 0.00");
        // A part nobody recorded stays zero, in its own place; and the line
        // starts the counters over, so a second window shows only its own.
        add(Part::Take, Duration::from_micros(50));
        assert_eq!(line(1.0), "plan 0.00 take 0.05 detile 0.00 larp 0.00");
        assert_eq!(line(1.0), "plan 0.00 take 0.00 detile 0.00 larp 0.00");
        for counter in &NS {
            assert_eq!(counter.load(Ordering::Relaxed), 0);
        }
    }
}
