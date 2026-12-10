//! mac: how one heap sync's changed slots are cut into buckets for a parallel
//! sync (`crate::descriptor::metal`'s `sync_changed_split`), in plain std so
//! its rules run anywhere.
//!
//! A world frame names 25,000 to 40,000 slots at least once, and a sync's
//! makes are per slot: the pass is cut into [`BUCKETS`] lists by the low bits
//! of a slot's `slot_locks` stripe, so no two lists share a stripe and each
//! runs on its own rayon task without contending. Below [`MIN_SLOTS`] a spawn
//! and its park/wake cost more than the sync, so the caller runs it itself.
//!
//! The buckets are a thread's own, kept between syncs ([`split`] hands them
//! out, [`recycle`] puts them back), and they are cleared at the start of every
//! call: a slot left in one from the last list would be synced again — a make
//! of a record the slot no longer names. While a split runs, this thread's
//! buckets are empty, so a sync started inside it (a make that syncs another
//! heap) is not handed the lists being filled.

use std::cell::RefCell;

/// A changed slot and the record it names (its key).
pub(crate) type Changed = (u32, u64);

/// Buckets a sync's slots are cut into: a power of two, so a slot's stripe
/// picks one with the stripe's low bits.
pub(crate) const BUCKETS: usize = 8;

/// Slots a sync must hold before cutting it up is worth the spawn.
pub(crate) const MIN_SLOTS: usize = 192;

/// The bucket a slot goes in: the low bits of its `slot_locks` stripe, so the
/// slots of one bucket contend on no stripe another bucket holds.
pub(crate) fn bucket(slot: u32) -> usize {
    (slot as usize >> 8) & (BUCKETS - 1)
}

thread_local! {
    /// This thread's buckets, kept between syncs: a heap sync runs every frame,
    /// and allocating eight lists for it every time is the allocator's time.
    static OWN: RefCell<[Vec<Changed>; BUCKETS]> = const { RefCell::new([const { Vec::new() }; BUCKETS]) };
}

/// This thread's buckets filled from `changed`, and the number of them that
/// hold anything: the caller runs that many tasks, its own list first on its
/// own thread (a spawn and a park for it is the round trip the split is meant
/// to save).
///
/// The buckets are cleared first, so nothing of the list this thread was given
/// last time is synced again.
pub(crate) fn split(changed: &[Changed]) -> ([Vec<Changed>; BUCKETS], usize) {
    OWN.with(|own| {
        let mut buckets = own.borrow_mut();
        for bucket in buckets.iter_mut() {
            bucket.clear();
        }
        for &item in changed {
            buckets[bucket(item.0)].push(item);
        }
        let held = buckets.iter().filter(|b| !b.is_empty()).count();
        (std::mem::take(&mut *buckets), held)
    })
}

/// Puts `buckets` back for the next sync on this thread to reuse ([`split`]).
pub(crate) fn recycle(buckets: [Vec<Changed>; BUCKETS]) {
    OWN.with(|own| *own.borrow_mut() = buckets);
}

#[cfg(test)]
mod tests {
    use super::{BUCKETS, MIN_SLOTS, bucket, recycle, split};

    #[test]
    fn a_slots_bucket_is_the_low_bits_of_its_stripe() {
        // A heap has one lock per 256-slot stripe (`descriptor::metal`'s
        // `SLOT_LOCKS`), so the slots of stripes 0 to 9 land in buckets 0 to 7
        // and back to 0.
        for stripe in 0..24u32 {
            assert_eq!(bucket(stripe << 8), stripe as usize & (BUCKETS - 1));
        }
        // Slots of one stripe share a bucket, whichever slot they are.
        assert_eq!(bucket(0), bucket(255));
        assert_eq!(bucket(1 << 8), bucket((1 << 8) + 200));
        assert_ne!(bucket(1 << 8), bucket(2 << 8));
    }

    #[test]
    fn a_list_is_cut_by_stripe_and_every_slot_lands_once() {
        let changed: Vec<(u32, u64)> = (0..MIN_SLOTS as u32).map(|i| (i * 33, i as u64)).collect();
        let (buckets, held) = split(&changed);
        let mut seen: Vec<(u32, u64)> = buckets.iter().flatten().copied().collect();
        seen.sort_unstable();
        let mut want = changed.clone();
        want.sort_unstable();
        assert_eq!(seen, want, "every slot once, in its bucket");
        assert!(held >= 2, "slots spread over stripes split");
        for (index, list) in buckets.iter().enumerate() {
            for &(slot, _) in list {
                assert_eq!(bucket(slot), index, "a slot in its own bucket");
            }
        }
        recycle(buckets);
    }

    #[test]
    fn the_next_list_does_not_carry_the_one_before() {
        let first: Vec<(u32, u64)> = (0..8u32).map(|i| (i << 8, i as u64)).collect();
        let (buckets, held) = split(&first);
        assert_eq!(held, 8, "eight stripes, eight buckets");
        recycle(buckets);
        // The next sync names one slot: its bucket holds it, and no bucket
        // holds a slot of the list before.
        let second = [(3u32 << 8, 99)];
        let (buckets, held) = split(&second);
        assert_eq!(held, 1);
        assert_eq!(buckets.iter().flatten().copied().collect::<Vec<_>>(), second.to_vec(), "nothing kept from the last list");
        recycle(buckets);
    }

    #[test]
    fn a_list_in_one_bucket_is_not_split() {
        // 256 slots of one stripe: the caller runs them itself.
        let changed: Vec<(u32, u64)> = (0..256u32).map(|i| (i, i as u64)).collect();
        let (buckets, held) = split(&changed);
        assert_eq!(held, 1);
        assert_eq!(buckets.iter().flatten().count(), 256);
        recycle(buckets);
    }
}
