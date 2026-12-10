//! mac: commit a frame's work in pieces as it is encoded, so the GPU starts on
//! the first part of a frame while the rest of it is still being encoded
//! (`MIX_METAL_EARLY_COMMIT=1`, off by default).
//!
//! A command buffer is cut today only by the stream caps ([`crate::metal::queue`]'s
//! `submit_batch`: 16 segments or 20k words for the first chunk of a frame, 48 or
//! 56k after it) and by the submit worker merging what is already queued into one
//! buffer up to 56k words. The first buffer of a frame therefore holds a large
//! part of the frame's encode before it is committed, and the GPU, which is idle
//! 31 ms of a 60 ms frame with 92% of that idle because the next commit arrived
//! after it drained, cannot start on any of it.
//!
//! `MIX_METAL_EARLY_COMMIT=1` cuts at the encoded work instead: a buffer is
//! committed once it holds [`Cut::segs`] encoded segments or [`Cut::us`]
//! microseconds of encode, whichever comes first
//! (`MIX_METAL_EARLY_COMMIT_SEGS`, `_US`). Nothing else changes: the buffers
//! are committed in the same order on the same queue, and each one pays what it
//! owes, as smaller buffers already do at today's cut points.
//!
//! Both places that decide the cut need the same answer, and one of them (the
//! caller, which cuts the stream before anything is encoded) can only estimate
//! the encode time: [`note_encoded`] keeps the rate the submit worker measures,
//! and [`estimate_us`] turns words into microseconds with it.
//!
//! The rules are plain std, so their tests run everywhere.
#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// A cut at encoded work: commit once a buffer holds `segs` encoded segments or
/// `us` microseconds of encode, whichever comes first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cut {
    pub(crate) segs: usize,
    pub(crate) us: u64,
    /// [`Self::head_segs`]: the segments the first buffer of a burst may hold,
    /// or 0 for the burst's head to be cut like its body.
    pub(crate) first_segs: usize,
}

impl Cut {
    /// Whether a buffer holding `segs` encoded segments, with `us` of encode
    /// spent on them (or expected to be), is full and should be committed.
    pub(crate) fn full(self, segs: usize, us: u64) -> bool {
        segs >= self.segs || us >= self.us
    }

    /// What the burst's first buffer may hold (`MIX_METAL_EARLY_COMMIT_FIRST_SEGS`),
    /// or `None` for it to be cut like the rest (`MIX_METAL_EARLY_COMMIT_SEGS`).
    ///
    /// A frame reaches the GPU in one burst per `ExecuteCommandLists`, and the
    /// GPU cannot start on a burst until its first buffer is encoded and
    /// committed. Cutting that first buffer smaller commits the head of the
    /// burst sooner, which is the only part of the burst the GPU is waiting for;
    /// the rest of the burst still cuts at `segs`.
    pub(crate) fn head_segs(self) -> Option<usize> {
        (self.first_segs > 0).then(|| self.first_segs.min(self.segs))
    }
}

/// The cut in force, or `None` unless `MIX_METAL_EARLY_COMMIT=1`.
pub(crate) fn cut() -> Option<Cut> {
    static CUT: OnceLock<Option<Cut>> = OnceLock::new();
    *CUT.get_or_init(|| {
        if !crate::switch::on("MIX_METAL_EARLY_COMMIT") {
            return None;
        }
        let cut = Cut {
            segs: setting("MIX_METAL_EARLY_COMMIT_SEGS", 4) as usize,
            us: setting("MIX_METAL_EARLY_COMMIT_US", 800),
            first_segs: setting("MIX_METAL_EARLY_COMMIT_FIRST_SEGS", 0) as usize,
        };
        tracing::info!(
            segs = cut.segs,
            us = cut.us,
            first_segs = cut.first_segs,
            "MIX_METAL_EARLY_COMMIT=1: a command buffer is committed once it holds this many encoded segments or this many microseconds of encode, whichever comes first"
        );
        if let Some(head) = cut.head_segs() {
            tracing::info!(
                head,
                segs = cut.segs,
                "MIX_METAL_EARLY_COMMIT_FIRST_SEGS: the first buffer of each ExecuteCommandLists burst commits on this many segments, so the GPU starts on the burst sooner"
            );
        }
        Some(cut)
    })
}

/// The positive number `name` sets, or `default` when it is unset or not one.
fn setting(name: &str, default: u64) -> u64 {
    limit(std::env::var(name).ok().as_deref(), default)
}

/// [`setting`] of a value already read.
fn limit(value: Option<&str>, default: u64) -> u64 {
    match value.and_then(|v| v.trim().parse::<u64>().ok()) {
        Some(0) | None => default,
        Some(n) => n,
    }
}

/// Encode cost of one word of stream, in 1/1024 ns, as the submit worker last
/// measured it: 0 until it has encoded something.
static RATE: AtomicU64 = AtomicU64::new(0);

/// Records that encoding `words` words took `ns` nanoseconds, so the caller's
/// cut can estimate what the rest of a stream will cost.
pub(crate) fn note_encoded(words: usize, ns: u64) {
    if words == 0 || ns == 0 || cut().is_none() {
        return;
    }
    let sample = (ns << 10) / words as u64;
    let _ = RATE.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |old| {
        // An eighth of the new sample, so one slow buffer does not set the cut
        // for the next ones.
        Some(if old == 0 { sample } else { old - old / 8 + sample / 8 })
    });
}

/// The encode time `words` words of stream are expected to take: the rate the
/// submit worker measured, or `fallback` while it has measured none.
pub(crate) fn estimate_us(words: usize, fallback: u64) -> u64 {
    let rate = RATE.load(Ordering::Relaxed);
    if rate == 0 {
        return fallback;
    }
    estimate(words as u64, rate)
}

/// [`estimate_us`] from a rate in 1/1024 ns.
fn estimate(words: u64, rate: u64) -> u64 {
    words.saturating_mul(rate) / 1024 / 1000
}

#[cfg(test)]
mod tests {
    use super::{Cut, estimate, limit};

    const FOUR_IN_800: Cut = Cut { segs: 4, us: 800, first_segs: 0 };

    #[test]
    fn the_head_is_cut_like_the_body_until_it_is_asked_for() {
        // Off: the burst's first buffer uses the same budget as its body, which
        // is what every run before the switch did.
        assert_eq!(FOUR_IN_800.head_segs(), None);
        // On: the head commits on its own budget, never above the body's.
        let head = Cut { segs: 16, us: 3_000, first_segs: 4 };
        assert_eq!(head.head_segs(), Some(4));
        // A head budget larger than the body's cannot undo the body's cut.
        let under = Cut { segs: 16, us: 3_000, first_segs: 64 };
        assert_eq!(under.head_segs(), Some(16));
    }

    #[test]
    fn a_buffer_under_both_budgets_keeps_encoding() {
        assert!(!FOUR_IN_800.full(0, 0));
        assert!(!FOUR_IN_800.full(3, 799));
    }

    #[test]
    fn segments_alone_commit_it() {
        assert!(FOUR_IN_800.full(4, 0));
        // Whichever comes first: the segments, long before the time.
        assert!(FOUR_IN_800.full(9, 1));
    }

    #[test]
    fn time_alone_commits_it() {
        // One huge segment: less than the segment budget, over the time.
        assert!(FOUR_IN_800.full(1, 800));
        assert!(FOUR_IN_800.full(1, 5_000));
    }

    #[test]
    fn estimate_follows_the_measured_rate() {
        // 10 us a word, in 1/1024 ns: 10_000 ns a word.
        let rate = 10_000 << 10;
        assert_eq!(estimate(0, rate), 0);
        assert_eq!(estimate(1, rate), 10);
        assert_eq!(estimate(1_000, rate), 10_000);
        // A rate measured slower than a microsecond a word truncates to 0.
        assert_eq!(estimate(1, 10 << 10), 0);
        // Nothing measured: no estimate, not a wrong one.
        assert_eq!(estimate(1_000, 0), 0);
    }

    #[test]
    fn an_unset_or_zero_budget_keeps_the_default() {
        assert_eq!(limit(None, 4), 4);
        assert_eq!(limit(Some(""), 4), 4);
        assert_eq!(limit(Some("0"), 4), 4);
        assert_eq!(limit(Some("not a number"), 4), 4);
        assert_eq!(limit(Some(" 12 "), 4), 12);
    }
}
