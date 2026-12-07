//! mac: which wrap changed under a recorded command segment, so a segment
//! resolves its title addresses again only when one of its own went
//! (`crate::metal::memory`'s `UNMAP_EPOCH` / `REMOVED_RING` and `GROW_EPOCH` /
//! `GROW_RING`, and `crate::metal::queue`'s pump asking [`valid`]).
//!
//! From macbox-gdk 60c3ac4 (GPL-3.0-or-later; (c) 0xjohnny, Mykola Shuliak):
//! `UNMAP_EPOCH` with a ring of the `wrap_id`s removed, `GROW_EPOCH` with the
//! addresses wraps arrived at.
//! A segment used to keep one `MOVE_EPOCH` and re-resolve every address it
//! named after *any* wrap or span anywhere was unmapped, or any wrap landed
//! next to a touched one, which open-world streaming does every frame. Now a
//! removal is recorded with the `wrap_id` it took and an arrival with the
//! address it landed at, and a segment that named neither keeps the addresses
//! it resolved.
//!
//! Plain std, so its rules' tests run anywhere.

use std::collections::HashSet;
use std::sync::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// Changes a ring keeps. A segment recorded further back than the ring reaches
/// resolves again: the ring can no longer say whether what it named changed.
const RING_LEN: usize = 8192;

/// One change per epoch, by `epoch & (RING_LEN - 1)`: a `wrap_id` removed, or
/// the address a wrap arrived at. `epoch` is inside the entry so a slot another
/// change has since overwritten is not mistaken for one of ours.
struct Ring {
    epoch: u64,
    entries: [(u64, u64); RING_LEN],
}

static REMOVED: RwLock<Ring> = RwLock::new(Ring {
    epoch: 1,
    entries: [(0, 0); RING_LEN],
});
static GROWN: RwLock<Ring> = RwLock::new(Ring {
    epoch: 1,
    entries: [(0, 0); RING_LEN],
});

/// Wrap and span retirements, and new wraps landing next to a touched one.
/// Neither moves a segment's addresses by itself: the rings say which did.
static UNMAP_EPOCH: AtomicU64 = AtomicU64::new(1);
static GROW_EPOCH: AtomicU64 = AtomicU64::new(1);
/// Retirements and arrivals since the last frame summary, for the frame's cuts
/// line (`metal::queue::report_cuts`' `moves=`).
static UNMAP_NOTES: AtomicU64 = AtomicU64::new(0);
static GROW_NOTES: AtomicU64 = AtomicU64::new(0);

/// Whether a segment is checked against the wraps it named (`valid_fine`)
/// rather than against every change (`valid_whole`). On unless
/// `VICTORY_METAL_FINE_EPOCHS=0`, which is there for an A/B: it is what the one
/// `MOVE_EPOCH` did.
pub(crate) fn fine_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on_unless_off("VICTORY_METAL_FINE_EPOCHS");
        if !on {
            tracing::info!(
                "VICTORY_METAL_FINE_EPOCHS=0: any unmapped or adjacent wrap re-resolves every recorded segment"
            );
        }
        on
    })
}

/// The check a run is using, for the frame's cuts line.
pub(crate) fn mode() -> &'static str {
    if fine_on() { "per-wrap" } else { "whole" }
}

/// Current `(unmap_epoch, grow_epoch)`: what a recording captures before its
/// first command and what [`valid`] compares it against at submission.
pub(crate) fn epochs() -> (u64, u64) {
    (
        UNMAP_EPOCH.load(Ordering::Acquire),
        GROW_EPOCH.load(Ordering::Acquire),
    )
}

/// [`UNMAP_NOTES`] and [`GROW_NOTES`], cleared when read.
pub(crate) fn take_notes() -> (u64, u64) {
    (
        UNMAP_NOTES.swap(0, Ordering::Relaxed),
        GROW_NOTES.swap(0, Ordering::Relaxed),
    )
}

/// Notes wraps or spans removed, by the `wrap_id` of each.
pub(crate) fn note_removed(wrap_ids: &[u64]) {
    if wrap_ids.is_empty() {
        return;
    }
    if fine_on() {
        record_removed(wrap_ids);
    } else {
        // Off: one bump, as `MOVE_EPOCH` cost, and every segment recorded
        // before it resolves every address again.
        UNMAP_NOTES.fetch_add(wrap_ids.len() as u64, Ordering::Relaxed);
        UNMAP_EPOCH.fetch_add(1, Ordering::AcqRel);
    }
}

/// Notes a new wrap that landed immediately next to a touched one, at `at`.
pub(crate) fn note_grown(at: usize) {
    if fine_on() {
        record_grown(at);
    } else {
        GROW_NOTES.fetch_add(1, Ordering::Relaxed);
        GROW_EPOCH.fetch_add(1, Ordering::AcqRel);
    }
}

fn record_removed(wrap_ids: &[u64]) {
    UNMAP_NOTES.fetch_add(wrap_ids.len() as u64, Ordering::Relaxed);
    let mut ring = REMOVED.write().unwrap_or_else(|e| e.into_inner());
    for &wid in wrap_ids {
        let epoch = ring.epoch.wrapping_add(1);
        ring.epoch = epoch;
        ring.entries[(epoch as usize) & (RING_LEN - 1)] = (epoch, wid);
    }
    // Published after the entries, so a reader that sees the new epoch sees
    // what came with it.
    UNMAP_EPOCH.store(ring.epoch, Ordering::Release);
}

fn record_grown(at: usize) {
    GROW_NOTES.fetch_add(1, Ordering::Relaxed);
    let mut ring = GROWN.write().unwrap_or_else(|e| e.into_inner());
    let epoch = ring.epoch.wrapping_add(1);
    ring.epoch = epoch;
    ring.entries[(epoch as usize) & (RING_LEN - 1)] = (epoch, at as u64);
    GROW_EPOCH.store(epoch, Ordering::Release);
}

/// Whether every wrap `pins` names is still in place as of
/// `(unmap_epoch, grow_epoch)`, so a segment submitted now may use the
/// addresses it recorded instead of resolving them again.
///
/// `wrap_ids` are the wraps and spans its places came from, `short_root_ends`
/// the addresses where a root view of it stopped at an unmapped gap: only a
/// wrap arriving exactly there can extend such a view. `had_miss` is a
/// recording that missed or crossed a gap, which can only be answered by
/// resolving again.
pub(crate) fn valid(
    had_miss: bool,
    wrap_ids: &HashSet<u64>,
    short_root_ends: &HashSet<usize>,
    unmap_epoch: u64,
    grow_epoch: u64,
) -> bool {
    if fine_on() {
        valid_fine(had_miss, wrap_ids, short_root_ends, unmap_epoch, grow_epoch)
    } else {
        valid_whole(had_miss, unmap_epoch, grow_epoch)
    }
}

/// The per-wrap check: only a change to something this segment named.
fn valid_fine(
    had_miss: bool,
    wrap_ids: &HashSet<u64>,
    short_root_ends: &HashSet<usize>,
    unmap_epoch: u64,
    grow_epoch: u64,
) -> bool {
    if unmap_epoch == 0 || had_miss {
        return false;
    }
    if !short_root_ends.is_empty() && GROW_EPOCH.load(Ordering::Acquire) != grow_epoch {
        let cur = GROW_EPOCH.load(Ordering::Acquire);
        if cur.saturating_sub(grow_epoch) > RING_LEN as u64 {
            return false;
        }
        let ring = GROWN.read().unwrap_or_else(|e| e.into_inner());
        if ring.epoch.saturating_sub(grow_epoch) > RING_LEN as u64 {
            return false;
        }
        for e in (grow_epoch + 1)..=ring.epoch {
            let (ep, at) = ring.entries[(e as usize) & (RING_LEN - 1)];
            if ep != e || short_root_ends.contains(&(at as usize)) {
                return false;
            }
        }
    }
    let cur = UNMAP_EPOCH.load(Ordering::Acquire);
    if cur == unmap_epoch {
        return true;
    }
    if cur.saturating_sub(unmap_epoch) > RING_LEN as u64 {
        return false;
    }
    let ring = REMOVED.read().unwrap_or_else(|e| e.into_inner());
    if ring.epoch.saturating_sub(unmap_epoch) > RING_LEN as u64 {
        return false;
    }
    for e in (unmap_epoch + 1)..=ring.epoch {
        let (ep, wid) = ring.entries[(e as usize) & (RING_LEN - 1)];
        if ep != e || wrap_ids.contains(&wid) {
            return false;
        }
    }
    true
}

/// The check one `MOVE_EPOCH` made: any change anywhere, re-resolve
/// (`VICTORY_METAL_FINE_EPOCHS=0`).
fn valid_whole(had_miss: bool, unmap_epoch: u64, grow_epoch: u64) -> bool {
    if unmap_epoch == 0 || had_miss {
        return false;
    }
    UNMAP_EPOCH.load(Ordering::Acquire) == unmap_epoch
        && GROW_EPOCH.load(Ordering::Acquire) == grow_epoch
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Serializes these: they read the process-wide rings, and what a ring says
    /// is only meaningful against what the test itself recorded.
    fn rings() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn names(wrap_ids: &[u64]) -> HashSet<u64> {
        wrap_ids.iter().copied().collect()
    }

    #[test]
    fn a_change_to_one_wrap_leaves_a_segment_that_names_another_valid() {
        let _held = rings();
        let (u0, g0) = epochs();
        // A segment whose places came from wrap B (202) only.
        let named = names(&[202]);
        let clips = HashSet::new();
        assert!(valid_fine(false, &named, &clips, u0, g0), "a segment that names B is valid at its own record");

        // Wrap A (101) goes, and a wrap arrives where A was.
        record_removed(&[101]);
        record_grown(0x7000_0000);
        assert!(
            valid_fine(false, &named, &clips, u0, g0),
            "a wrap the segment never named, going or arriving elsewhere, must not cost it a re-resolve"
        );
        // Which is the difference: the check a single `MOVE_EPOCH` made
        // re-resolves this segment for that same pair of changes.
        assert!(
            !valid_whole(false, u0, g0),
            "the whole-epoch check re-resolves a segment after any change anywhere"
        );
    }

    #[test]
    fn a_change_to_the_wrap_a_segment_names_invalidates_it() {
        let _held = rings();
        let (u0, g0) = epochs();
        let named = names(&[202]);
        // A root view of this segment stopped at an unmapped gap at
        // 0x4000_0000: a wrap arriving exactly there extends it.
        let clips: HashSet<usize> = [0x4000_0000].into_iter().collect();

        record_grown(0x8000_0000);
        assert!(
            valid_fine(false, &named, &clips, u0, g0),
            "a wrap arriving elsewhere leaves a clipped root view as it was"
        );
        record_grown(0x4000_0000);
        assert!(
            !valid_fine(false, &named, &clips, u0, g0),
            "a wrap arriving at the address a root view stopped at extends it: the segment resolves again"
        );

        // The same arrival leaves a segment with no clipped root view valid.
        let (u1, g1) = epochs();
        assert!(valid_fine(false, &named, &HashSet::new(), u1, g1));

        record_removed(&[999_001]);
        assert!(valid_fine(false, &named, &HashSet::new(), u1, g1), "another wrap's removal does not touch it");
        record_removed(&[202]);
        assert!(
            !valid_fine(false, &named, &HashSet::new(), u1, g1),
            "unmapping a wrap the segment resolved leaves its recorded address stale: it resolves again"
        );
    }

    #[test]
    fn a_ring_that_has_run_over_resolves_the_segment_again() {
        let _held = rings();
        let (u0, g0) = epochs();
        let named = names(&[202]);
        let clips: HashSet<usize> = [0x4000_0000].into_iter().collect();
        record_removed(&[202]);
        assert!(!valid_fine(false, &named, &clips, u0, g0), "its own wrap going is always invalid");

        // More removals than the ring holds: which wraps are gone is no longer
        // known, so a segment that named anything resolves again.
        let many: Vec<u64> = (0..RING_LEN as u64 + 1).map(|i| 1_000_000 + i).collect();
        record_removed(&many);
        assert!(
            !valid_fine(false, &named, &clips, u0, g0),
            "past the ring's length a stale answer cannot be ruled out: resolve again"
        );

        // The same for the grow ring, with a segment that recorded a clip.
        let (u1, g1) = epochs();
        for i in 0..RING_LEN + 1 {
            record_grown(0x9000_0000 + i * 0x10000);
        }
        assert!(
            !valid_fine(false, &names(&[202]), &clips, u1, g1),
            "past the grow ring's length a clipped root view resolves again"
        );
    }

    #[test]
    fn the_whole_epoch_check_resolves_after_any_change() {
        let _held = rings();
        let (u0, g0) = epochs();
        assert!(valid_whole(false, u0, g0), "a fresh segment is valid");
        assert!(!valid_whole(false, 0, g0), "a segment that recorded no command never skips resolution");
        assert!(!valid_whole(true, u0, g0), "a segment whose recording missed never skips resolution");

        record_removed(&[999_001]);
        assert!(
            !valid_whole(false, u0, g0),
            "the whole check resolves a segment again after any unmap, as the one MOVE_EPOCH did"
        );
        let (u1, g1) = epochs();
        record_grown(0x8000_0000);
        assert!(
            !valid_whole(false, u1, g1),
            "and after any adjacent wrap, whichever wraps it named"
        );
    }
}
