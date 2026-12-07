//! mac: how much of a frame larp's texture drain may spend, and where its time
//! went.
//!
//! A drain ([`crate::metal::larp_textures::drain`]) makes and uploads the
//! Metal textures of the changes the title's streamed textures completed since
//! the last one. Its cost is per change and per byte --- a texture made, the
//! change's levels detiled into staging (about 1.5 ms a MiB under Rosetta) ---
//! and a scene's stream-in completes hundreds of changes between two frames.
//! One drain paid all of them: `drain_max_ms` is 11.08 ms at the median window
//! of `c8-a` and 76.97 ms at the worst, against a drain of about 1.5 ms. The
//! drain runs on the frame's submit path (the submit worker's job in that run,
//! the detile thread under `VICTORY_DETILE_EARLY`), so those are milliseconds
//! in which the frame's command buffers are not committed.
//!
//! Two rules live here, both plain std so their tests run anywhere:
//!
//! * [`Slot`] is one frame's allowance: opened on the first drain of a frame,
//!   spent when its deadline passes. A drain that finds it spent leaves the
//!   rest of its changes in the ready list, so they are the next frame's work.
//!   Nothing of a change is ever half: a change is made and installed whole,
//!   or it waits as it came, and `texture` only ever shows an installed one.
//! * [`Worst`] is the window's longest drain and its split ([`Parts`]), which
//!   is what the 5 s line prints beside `drain_max_ms`: `make` is Metal
//!   textures allocated, `upload` the detile of the bytes, `take` the handle
//!   state, `copy` the GPU copies a remake's kept levels go through.

use std::time::{Duration, Instant};

/// Where a drain's time goes, in microseconds. The rest of `drain_max_ms` is
/// the install under the handle state and the drain's tail after the fill.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Parts {
    /// The take: the ready list's dedup, under the handle state.
    pub take: u64,
    /// The textures made (`external_texture_chain`), one per change that did
    /// not fill the texture the handle showed.
    pub make: u64,
    /// The upload batch: every level of every texture of the drain detiled into
    /// staging and queued as a copy.
    pub upload: u64,
    /// The GPU copies of the levels a remade texture keeps from the one shown.
    pub copy: u64,
}

impl Parts {
    /// The parts as the line prints them, in milliseconds: the format is the
    /// one the run reads, so it is pinned here rather than in the line.
    pub fn ms(&self) -> String {
        format!(
            "[take {:.2} make {:.2} upload {:.2} copy {:.2}]",
            self.take as f64 / 1e3,
            self.make as f64 / 1e3,
            self.upload as f64 / 1e3,
            self.copy as f64 / 1e3
        )
    }
}

/// A window of drains: how many ran, and the longest one's time, its changes,
/// its bytes and its [`Parts`]. The longest keeps the numbers, so that
/// `drain_max_ms` and the split beside it are one drain and not a mix of two.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Worst {
    pub drains: u64,
    /// The longest drain's time, nanoseconds.
    pub ns: u64,
    /// The changes it took, the texels it detiled, and its split.
    pub jobs: u64,
    pub bytes: u64,
    pub parts: Parts,
}

impl Worst {
    /// Notes one drain of `ns`, `jobs` changes and `bytes` texels: counted, and
    /// kept when it is the window's longest.
    pub fn note(&mut self, ns: u64, jobs: u64, bytes: u64, parts: Parts) {
        self.drains += 1;
        if ns > self.ns {
            (self.ns, self.jobs, self.bytes, self.parts) = (ns, jobs, bytes, parts);
        }
    }

    /// The window so far, and a new one started: what the line reads.
    pub fn take(&mut self) -> Worst {
        std::mem::take(self)
    }

    /// The longest drain's time, milliseconds, as `drain_max_ms`.
    pub fn max_ms(&self) -> f64 {
        self.ns as f64 / 1e6
    }

    /// The texels it detiled, MiB, as `drain_max_mib`.
    pub fn max_mib(&self) -> f64 {
        self.bytes as f64 / 1048576.0
    }
}

/// One frame's allowance for the drain's work: the frame it was opened for and
/// the deadline it was opened with. Held across the drains of a frame, so that
/// two drains in one frame are one frame's work and not two budgets'.
#[derive(Clone, Copy, Debug)]
pub struct Slot {
    frame: u64,
    until: Instant,
    /// Whether there is a bound at all: `per_frame` 0 is the drain unbudgeted,
    /// the way it ran before (a run's A/B against the old drain).
    bounded: bool,
}

impl Slot {
    /// The allowance for `frame`, opened at `now` when this is a frame it has
    /// not seen; `per_frame` 0 leaves the drain unbudgeted.
    pub fn open(&mut self, frame: u64, now: Instant, per_frame: Duration) -> &mut Self {
        if self.frame != frame {
            self.frame = frame;
            self.until = now + per_frame;
            self.bounded = !per_frame.is_zero();
        }
        self
    }

    /// Whether the frame's allowance is gone at `now`: the drain leaves the
    /// rest of its changes for the next frame.
    pub fn spent(&self, now: Instant) -> bool {
        self.bounded && now >= self.until
    }
}

/// The allowance of `frame`, opening it in `slot` when this is a frame it has
/// not seen; `None` when there is no bound (`per_frame` 0) and the drain may
/// take every change it has.
pub fn allowance(slot: &mut Option<Slot>, frame: u64, now: Instant, per_frame: Duration) -> Option<Slot> {
    if per_frame.is_zero() {
        return None;
    }
    // A slot starts on no frame, so the frame a run's first drain is in opens it
    // and is bounded as any other: the run's first drain was the one drain the
    // bound never reached.
    let fresh = Slot { frame: frame.wrapping_sub(1), until: now, bounded: false };
    Some(*slot.get_or_insert(fresh).open(frame, now, per_frame))
}

/// Whether a drain stops before its next change: the bytes of a burst a drain
/// may make ([`crate::metal::larp_textures::DRAIN_BYTES`]), or this frame's
/// allowance. What it stops at stays in the ready list, so it is the frame
/// after's work and no change is dropped.
pub fn stops(bytes: u64, limit: u64, allowance: Option<Slot>, now: Instant) -> bool {
    bytes >= limit || allowance.is_some_and(|a| a.spent(now))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_keeps_the_longest_drains_time_and_its_own_split() {
        let mut w = Worst::default();
        w.note(1_500_000, 3, 1024, Parts { take: 10, make: 200, upload: 900, copy: 0 });
        w.note(76_970_000, 186, 58 << 20, Parts { take: 40, make: 31_000, upload: 40_000, copy: 100 });
        // A short drain after it changes nothing: the split printed is the
        // longest drain's, and its own count is not mixed into it.
        w.note(900_000, 1, 0, Parts { take: 1, make: 0, upload: 0, copy: 0 });
        assert_eq!(w.drains, 3, "every drain is counted");
        assert_eq!(w.jobs, 186, "the longest drain's changes");
        assert_eq!(w.bytes, 58 << 20, "and its texels");
        assert_eq!((w.max_ms() * 100.0).round() / 100.0, 76.97, "as the line prints it");
        assert_eq!((w.max_mib() * 100.0).round() / 100.0, 58.0);
        assert_eq!(
            w.parts.ms(),
            "[take 0.04 make 31.00 upload 40.00 copy 0.10]",
            "the split is the longest drain's, in milliseconds"
        );
    }

    #[test]
    fn a_window_taken_starts_again_at_nothing() {
        let mut w = Worst::default();
        w.note(5_000_000, 2, 100, Parts { make: 5_000, ..Parts::default() });
        let window = w.take();
        assert_eq!(window.drains, 1);
        assert_eq!(window.max_ms(), 5.0);
        // What the next window reads has none of it.
        assert_eq!(w, Worst::default());
        assert_eq!(w.max_ms(), 0.0);
        assert_eq!(w.parts.ms(), "[take 0.00 make 0.00 upload 0.00 copy 0.00]");
    }

    #[test]
    fn a_frames_allowance_is_spent_at_its_deadline_and_reopened_by_the_next_frame() {
        let start = Instant::now();
        let mut slot = Some(Slot { frame: 7, until: start + ms(3), bounded: true });
        assert!(!slot.as_ref().unwrap().spent(start), "the frame starts with time to spend");
        assert!(!slot.as_ref().unwrap().spent(start + Duration::from_micros(2_999)), "up to the deadline, not past it");
        assert!(slot.as_ref().unwrap().spent(start + ms(3)), "at the deadline the frame's work is done");
        // The frame's next drain sees the same deadline, not a new one.
        let again = allowance(&mut slot, 7, start + ms(4), ms(3)).expect("an allowance");
        assert_eq!(again.until, start + ms(3), "the frame's next drain sees the same deadline");
        assert!(again.spent(start + ms(4)));
        // A new frame opens a new one.
        let next = allowance(&mut slot, 8, start + ms(4), ms(3)).expect("an allowance");
        assert_eq!(next.until, start + ms(7));
        assert!(!next.spent(start + ms(6)));
    }

    #[test]
    fn a_runs_first_drain_is_bounded_like_any_other_frame() {
        let start = Instant::now();
        let mut slot = None;
        let first = allowance(&mut slot, 1, start, ms(4)).expect("an allowance");
        assert_eq!(first.until, start + ms(4), "the first frame opens its own deadline");
        assert!(!first.spent(start + ms(3)), "and has the time it was given");
        assert!(first.spent(start + ms(4)));
    }

    #[test]
    fn no_budget_is_the_drain_unbounded_and_the_line_reads_it_so() {
        let start = Instant::now();
        // No allowance is ever opened under a zero budget, which is why the
        // slot the drain holds stays unbounded (`bounded` false).
        let mut slot = Some(Slot { frame: 0, until: start, bounded: false });
        assert!(allowance(&mut slot, 1, start, Duration::ZERO).is_none(), "no allowance to stop at");
        // Hours later it still is not stopped: this is the old drain, every
        // change, with no allowance opened for it.
        assert!(allowance(&mut slot, 1, start + Duration::from_secs(3600), Duration::ZERO).is_none());
        assert!(!slot.as_ref().unwrap().spent(start + Duration::from_secs(3600)));
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn a_drain_stops_at_the_byte_bound_or_at_its_frames_allowance_and_at_neither_when_unbounded() {
        let start = Instant::now();
        let allowance = Some(Slot { frame: 3, until: start + ms(3), bounded: true });
        // Before the deadline and under the byte bound: it goes on.
        assert!(!stops(1 << 20, 256 << 20, allowance, start));
        assert!(stops(1 << 20, 256 << 20, allowance, start + ms(3)), "the frame's time is gone");
        // The burst's byte bound still stops it, allowance or none.
        assert!(stops(256 << 20, 256 << 20, allowance, start));
        assert!(stops(256 << 20, 256 << 20, None, start));
        assert!(!stops(1 << 20, 256 << 20, None, start + Duration::from_secs(3600)), "no bound, no stop");
    }
}
