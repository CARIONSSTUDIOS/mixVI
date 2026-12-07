//! mac: why a slot was left on a 1x1 stand-in, counted: the reasons behind
//! `slots_stood_in_why` (the slots a heap wrote without a picture) and
//! `stuck_why` (of the slots a draw named, the ones that still held a stand-in
//! after the make the draw's own recording did).
//!
//! `slots_stood_in_sampled_stuck` was one number for families with nothing in
//! common. A draw that names a record holding no texture at all reads zeros on
//! D3D12 too — a null descriptor is correct, and there is nothing to make — while
//! a draw that names a title texture whose copy could not be made reads zeros
//! where the title's picture belongs. Every window of runs c6-a/b, c7-a and
//! c7-warm had `make_failed_why=(N, 0)`: every make that brought nothing was of
//! the first kind, so 1,100-1,500 slots a frame were counted as content missing
//! with no way to see the harmful remainder.
//!
//! So each slot keeps the reason it stands in ([`crate::descriptor::metal`],
//! `MetalHeap::stand`), and two counts are broken up by it: what every write
//! without a picture left (`slots_stood_in_why`), and what a draw named and its
//! make did not repair (`stuck_why`). The names, in the order they print:
//! `not_cached`, `refused`, `target_waiting`, `target_depth`, `make_failed`
//! (a named texture whose memory was not there), `null` (a record naming no
//! texture: D3D12 reads zeros through it too, so it is not content missing) and
//! `wrap_gone`, then `other` for a slot that recorded no reason at all — a
//! placed view with no title texture at its address, or with no address.
//!
//! Both counts are always on, and a reason that did not happen is left off the
//! line (`stuck_why=null=169042 make_failed=17`), so a run says at a glance
//! which families it is made of.
//!
//! Under `VICTORY_METAL_KEEP_STALE` (on in the launcher) a slot in one of these
//! buckets may be showing the picture it showed before rather than the stand-in;
//! it still has not got the one its record names, so it is counted the same, and
//! the frame line's `slots_kept_stale` says how many kept a picture.
//!
//! The rules are plain std, so their tests run everywhere.
#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::atomic::{AtomicU64, Ordering};

/// Why a slot was left on a 1x1 stand-in: what stopped its picture being
/// made. Recorded per slot (so a draw that names it can be told why it is
/// still black) and counted ([`STOOD_IN_WHY`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StandIn {
    /// A sync that does not make copies (`sync_ranges`, the round before a
    /// submission) found no cached copy of the texture: only what a draw
    /// samples is made (`VICTORY_METAL_TEXTURE_CULL`), and no draw has named
    /// this slot yet.
    NotCached = 1,
    /// The copy was refused at the cache's cap, so it cannot be made now.
    Refused = 2,
    /// A view of a GPU target the title has not created: the slot waits for
    /// the target and wakes when it is created (`wake_target_memory`).
    TargetWaiting = 3,
    /// A view of a depth target as unordered: DSV creation never wakes it, so
    /// only an explicit root table makes it.
    TargetDepth = 4,
    /// The copy was asked for, the record names a title texture, and it still
    /// did not come: the memory has not been placed yet, which leaves the slot
    /// on the stand-in under its own record's key, so nothing asks again until
    /// the title rewrites the slot, or the memory arrives and a wake makes it
    /// where `VICTORY_METAL_STANDIN_FIX` is on (`standin_retry`, the way
    /// [`Self::TargetWaiting`] wakes on its target).
    MakeFailed = 5,
    /// The copy was asked for and the record names no texture at all (a null
    /// descriptor): there is nothing to copy, D3D12 reads zeros through that
    /// view too, and the slot stands in forever. Apart from
    /// [`Self::MakeFailed`] so the frame line can tell the harmless half of the
    /// stand-ins a draw named from the pictures that are missing.
    MakeNull = 6,
    /// The wrap instance the slot's view named went: its view is gone (a
    /// forgotten wrap) and nothing may read it.
    WrapGone = 7,
}

impl StandIn {
    /// The reason a slot recorded in its heap's per-slot byte (`byte` 0: none).
    pub(crate) fn of(byte: u8) -> Option<StandIn> {
        match byte {
            1 => Some(StandIn::NotCached),
            2 => Some(StandIn::Refused),
            3 => Some(StandIn::TargetWaiting),
            4 => Some(StandIn::TargetDepth),
            5 => Some(StandIn::MakeFailed),
            6 => Some(StandIn::MakeNull),
            7 => Some(StandIn::WrapGone),
            _ => None,
        }
    }

    /// The byte a heap keeps for this reason ([`Self::of`]'s inverse).
    pub(crate) fn byte(self) -> u8 {
        self as u8
    }
}

/// Every [`StandIn`] and its name in the frame line, in count order
/// (`STOOD_IN_WHY[reason - 1]`).
pub(crate) const STAND_IN_NAMES: [&str; 7] = [
    "not_cached",
    "refused",
    "target_waiting",
    "target_depth",
    "make_failed",
    "null",
    "wrap_gone",
];

/// Every reason a slot the frame sampled can still be standing in for, and past
/// them `other` for one that recorded none: the names of the frame line's
/// `stuck_why`.
pub(crate) const STUCK_NAMES: [&str; STAND_IN_NAMES.len() + 1] = [
    "not_cached",
    "refused",
    "target_waiting",
    "target_depth",
    "make_failed",
    "null",
    "wrap_gone",
    "other",
];

/// Slots written without their picture, by [`StandIn`].
static STOOD_IN_WHY: [AtomicU64; STAND_IN_NAMES.len()] = [const { AtomicU64::new(0) }; STAND_IN_NAMES.len()];

/// Slots a draw named that went on holding a stand-in after their make, by
/// [`STUCK_NAMES`].
static STUCK_WHY: [AtomicU64; STUCK_NAMES.len()] = [const { AtomicU64::new(0) }; STUCK_NAMES.len()];

/// Counts one slot written without its picture, with its reason.
pub(crate) fn note_stood_in(why: StandIn) {
    STOOD_IN_WHY[why as usize - 1].fetch_add(1, Ordering::Relaxed);
}

/// Counts one slot a draw named that still held a stand-in after its make, with
/// the reason the slot recorded (`None`: it recorded none, counted as `other`).
pub(crate) fn note_stuck(why: Option<StandIn>) {
    STUCK_WHY[bucket(why)].fetch_add(1, Ordering::Relaxed);
}

/// Which of [`STUCK_NAMES`] a stuck stand-in's reason is (`None`, a slot that
/// recorded none, is the last one, `other`).
fn bucket(why: Option<StandIn>) -> usize {
    why.map_or(STUCK_NAMES.len() - 1, |w| w as usize - 1)
}

/// A count of slots without a picture, broken up by reason, for the frame line:
/// the reasons seen in the window and their counts
/// (`not_cached=396000 target_waiting=2551`), or `-` when none. Nothing is
/// printed for a reason that did not happen.
pub(crate) struct WhyCounts([(&'static str, u64); STUCK_NAMES.len()]);

impl std::fmt::Debug for WhyCounts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut any = false;
        for &(name, n) in &self.0 {
            if n == 0 {
                continue;
            }
            if any {
                f.write_str(" ")?;
            }
            any = true;
            write!(f, "{name}={n}")?;
        }
        if any { Ok(()) } else { f.write_str("-") }
    }
}

/// `names` broken up by their counts since the last call, in `names`' order.
fn take(names: &[&'static str], counts: &[AtomicU64]) -> WhyCounts {
    let mut why = [("", 0u64); STUCK_NAMES.len()];
    for (i, name) in names.iter().enumerate() {
        why[i] = (name, counts[i].swap(0, Ordering::Relaxed));
    }
    WhyCounts(why)
}

/// Slots written without their picture since the last call, by [`StandIn`]
/// (`slots_stood_in_why` on the frame line).
pub(crate) fn stood_in_stats() -> WhyCounts {
    take(&STAND_IN_NAMES, &STOOD_IN_WHY)
}

/// Slots a draw named that still held a stand-in after their make since the
/// last call, by [`STUCK_NAMES`] (`stuck_why` on the frame line).
pub(crate) fn stuck_stats() -> WhyCounts {
    take(&STUCK_NAMES, &STUCK_WHY)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every reason a slot can hold a stand-in for survives the byte a heap
    /// keeps per slot and names its own bucket on the frame line: `null` (a
    /// record naming no texture at all) apart from `make_failed` (a named
    /// texture whose memory was not there), so what is left of
    /// `slots_stood_in_sampled_stuck` is the content a frame is missing.
    #[test]
    fn every_reason_round_trips_through_the_slot_byte_and_names_its_bucket() {
        assert_eq!(STAND_IN_NAMES.len(), STUCK_NAMES.len() - 1);
        for (i, name) in STAND_IN_NAMES.iter().enumerate() {
            let why = StandIn::of(i as u8 + 1).expect("a reason per name");
            assert_eq!(why as usize - 1, i, "{name}: the name is its discriminant");
            assert_eq!(why.byte(), i as u8 + 1, "{name}: the slot keeps it");
            assert_eq!(STUCK_NAMES[bucket(Some(why))], *name);
        }
        // A slot that recorded no reason is not one of them: a placed view with
        // no title texture at its address records none.
        assert_eq!(StandIn::of(0), None);
        assert_eq!(STUCK_NAMES[bucket(None)], "other");
        // The two halves of a failed make are told apart by the frame line.
        assert_eq!(STUCK_NAMES[bucket(Some(StandIn::MakeNull))], "null");
        assert_eq!(STUCK_NAMES[bucket(Some(StandIn::MakeFailed))], "make_failed");
    }

    /// The counters split the stand-ins a draw named (and the writes without a
    /// picture behind them) by the reason each slot recorded, and each line
    /// prints the reasons that happened. One test for the process's counters:
    /// they are the process's, and nothing else notes them.
    #[test]
    fn the_counters_split_the_stand_ins_by_reason() {
        let _ = (stood_in_stats(), stuck_stats());
        for why in [
            StandIn::MakeNull,
            StandIn::MakeNull,
            StandIn::MakeNull,
            StandIn::MakeFailed,
            StandIn::NotCached,
            StandIn::WrapGone,
            StandIn::Refused,
            StandIn::TargetWaiting,
            StandIn::TargetDepth,
            StandIn::MakeFailed,
        ] {
            note_stuck(Some(why));
        }
        note_stuck(None);
        note_stuck(None);
        assert_eq!(
            format!("{:?}", stuck_stats()),
            "not_cached=1 refused=1 target_waiting=1 target_depth=1 make_failed=2 null=3 wrap_gone=1 other=2"
        );
        // Drained: the next window starts at nothing, printed as `-`.
        assert_eq!(format!("{:?}", stuck_stats()), "-");
        // The other line, `slots_stood_in_why`, has the same shape and names no
        // `other`: a heap counts a write without a picture only with a reason.
        note_stood_in(StandIn::NotCached);
        note_stood_in(StandIn::NotCached);
        note_stood_in(StandIn::MakeNull);
        assert_eq!(format!("{:?}", stood_in_stats()), "not_cached=2 null=1");
        assert_eq!(format!("{:?}", stood_in_stats()), "-");
    }

    /// Numbers that did not happen are left off the breakdown, and an empty
    /// window prints `-`.
    #[test]
    fn the_breakdown_prints_only_what_happened() {
        assert_eq!(format!("{:?}", WhyCounts([("", 0); STUCK_NAMES.len()])), "-");
        let mut why = [("", 0u64); STUCK_NAMES.len()];
        why[1] = ("refused", 3);
        why[5] = ("null", 7);
        assert_eq!(format!("{:?}", WhyCounts(why)), "refused=3 null=7");
    }
}
