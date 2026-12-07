//! mac: a heap sync's makes, one a record
//! (`VICTORY_HEAP_MAKES_ONCE`, on by default;
//! `crate::mac_switches::heap_makes_once`).
//!
//! A make is what a slot is given for the record it names: the view's entry,
//! its address words, its stride, and the resolve of the view itself. It
//! depends on the record, not on the slot, so every slot of a batch that
//! names the same record can be given the same make — and the title copies
//! tables of records into its heaps, so a batch of a few hundred slots often
//! names far fewer records. A [`Batch`] makes each distinct key once, in the
//! order its slots come, and hands the same make to the rest.
//!
//! The key is the record's own two words, `generation << 32 | i`: a record
//! that changed is another key, so a batch never serves a slot a make its
//! record did not ask for, and a batch's makes are dropped when it ends
//! (`Batch::clear`), so the next batch makes them again — a make is never
//! carried from one sync to another.
//!
//! Plain std, so that its tests and its bench run on any host.

#![cfg_attr(not(windows), allow(dead_code))]

/// The makes of one batch: each distinct key made once, its make kept for
/// every slot of the batch that names it.
pub(crate) struct Batch<V> {
    /// Open addressing over the batch's keys: the key of a make, `0` where
    /// nothing is made, and the place in `made` it is.
    keys: Vec<u64>,
    ids: Vec<u32>,
    /// The table's places that hold a key, so that clearing walks those and
    /// not the table.
    used: Vec<u32>,
    /// The makes, in the order they were made; `ids` index this.
    made: Vec<V>,
    /// Whether a key's make is shared with the batch's other slots that name
    /// it (off: each slot makes its own, as a sync did before).
    share: bool,
}

/// The least table the batch keeps (a power of two).
const LEAST: usize = 64;

impl<V> Batch<V> {
    /// An empty batch, sharing a key's make with the slots that name it
    /// (`share`: `VICTORY_HEAP_MAKES_ONCE`).
    pub(crate) fn new(share: bool) -> Self {
        Batch { keys: vec![0; LEAST], ids: vec![0; LEAST], used: Vec::new(), made: Vec::new(), share }
    }

    /// Whether a key's make is shared with the slots that name it.
    #[cfg(test)]
    pub(crate) fn shares(&self) -> bool {
        self.share
    }

    /// The place of `key` in the table, whether or not it holds it.
    #[inline]
    fn place(&self, key: u64) -> usize {
        // A multiplicative hash of the whole key: the low bits of a record's
        // key are its view index and its high bits the generation, and
        // batches name runs of neighbouring indices (`ipc78`'s `slots`'s
        // reason for hashing rather than taking the low bits).
        let mixed = key.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        (mixed >> (64 - self.keys.len().trailing_zeros())) as usize
    }

    /// The make of `key` if this batch has made it.
    #[inline]
    pub(crate) fn slot(&self, key: u64) -> Option<usize> {
        if !self.share || key == 0 {
            return None;
        }
        let mask = self.keys.len() - 1;
        let mut at = self.place(key);
        loop {
            let held = self.keys[at];
            if held == key {
                return Some(self.ids[at] as usize);
            }
            if held == 0 {
                return None;
            }
            at = (at + 1) & mask;
        }
    }

    /// `value` made for `key`, as the batch's next make; the make's number,
    /// which [`Batch::get`] gives back.
    pub(crate) fn insert(&mut self, key: u64, value: V) -> usize {
        debug_assert_ne!(key, 0, "a make's key is never 0");
        let id = self.made.len();
        self.made.push(value);
        if !self.share || key == 0 {
            return id;
        }
        // Half full at most, so a lookup stops at an empty place quickly.
        if (self.used.len() + 1) * 2 > self.keys.len() {
            self.grow();
        }
        let mask = self.keys.len() - 1;
        let mut at = self.place(key);
        loop {
            let held = self.keys[at];
            if held == 0 {
                self.keys[at] = key;
                self.ids[at] = id as u32;
                self.used.push(at as u32);
                return id;
            }
            if held == key {
                // Only a batch that does not share makes a key twice, and
                // then its table is not read (`slot` says no): the last make
                // is the one a lookup would find.
                self.ids[at] = id as u32;
                return id;
            }
            at = (at + 1) & mask;
        }
    }

    /// The make of `key`, making it with `make` if this batch has not made
    /// it yet; the make's number.
    #[inline]
    pub(crate) fn id(&mut self, key: u64, make: impl FnOnce() -> V) -> usize {
        match self.slot(key) {
            Some(id) => id,
            None => self.insert(key, make()),
        }
    }

    /// The make numbered `id` ([`Batch::insert`], [`Batch::id`]).
    #[inline]
    pub(crate) fn get(&self, id: usize) -> &V {
        &self.made[id]
    }

    /// Puts `value` in the place of the make numbered `id`, which a batch
    /// takes before the make can be made (a slot's record is pinned once the
    /// strip's records are known) and fills once it is; the make it replaces
    /// is given back.
    pub(crate) fn fill(&mut self, id: usize, value: V) -> V {
        std::mem::replace(&mut self.made[id], value)
    }

    /// The makes this batch has made.
    pub(crate) fn len(&self) -> usize {
        self.made.len()
    }

    /// Drops what the batch made and empties it, keeping its room: the make
    /// of a key is never carried to the batch after.
    pub(crate) fn clear(&mut self) {
        for &at in &self.used {
            self.keys[at as usize] = 0;
        }
        self.used.clear();
        self.made.clear();
    }

    /// Doubles the table and puts its keys back in it.
    fn grow(&mut self) {
        let size = self.keys.len() * 2;
        let keys = std::mem::replace(&mut self.keys, vec![0; size]);
        let ids = std::mem::replace(&mut self.ids, vec![0; size]);
        self.used.clear();
        let mask = size - 1;
        for (at, &key) in keys.iter().enumerate() {
            if key == 0 {
                continue;
            }
            let mut to = self.place(key);
            while self.keys[to] != 0 {
                to = (to + 1) & mask;
            }
            self.keys[to] = key;
            self.ids[to] = ids[at];
            self.used.push(to as u32);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_made_once_and_its_make_given_to_every_slot_that_names_it() {
        let mut batch: Batch<u32> = Batch::new(true);
        assert!(batch.shares());
        let key = 3u64 << 32 | 7;
        let first = batch.id(key, || 1);
        let again = batch.id(key, || panic!("a shared key is made once"));
        let third = batch.id(key, || panic!("a shared key is made once"));
        assert_eq!((first, again, third), (0, 0, 0));
        assert_eq!(batch.len(), 1, "one make for three slots");
        assert_eq!(*batch.get(first), 1);
        // Another key is another make, in the order its slots came.
        let other = batch.id(4u64 << 32 | 7, || 2);
        assert_eq!(other, 1);
        assert_eq!((*batch.get(other), batch.len()), (2, 2));
        // A key the batch has not made is not a make.
        assert_eq!(batch.slot(9u64 << 32 | 9), None);
        assert_eq!(Batch::<u32>::new(true).slot(key), None, "an empty batch");
    }

    /// A record that changed is another key: an index with another
    /// generation, and the same generation over another index.
    #[test]
    fn a_changed_record_is_another_key_and_another_make() {
        let mut batch: Batch<&'static str> = Batch::new(true);
        let made = batch.id(3u64 << 32 | 7, || "the first record");
        assert_eq!(*batch.get(made), "the first record");
        let generation = batch.id(4u64 << 32 | 7, || "another generation");
        let view = batch.id(3u64 << 32 | 8, || "another view");
        assert_ne!(generation, made);
        assert_ne!(view, made);
        assert_ne!(view, generation);
        assert_eq!(batch.len(), 3);
        assert_eq!((*batch.get(generation), *batch.get(view)), ("another generation", "another view"));
    }

    /// A batch takes a make's place before it can make it (a sync pins the
    /// record's view only once its strip's records are known) and fills it
    /// after: every slot that named the key reads the make that fills it, and
    /// the place is the one it took.
    #[test]
    fn a_make_taken_before_it_is_made_is_filled_after() {
        let mut batch: Batch<&'static str> = Batch::new(true);
        let key = 3u64 << 32 | 7;
        let before = batch.len();
        let id = batch.id(key, || "taken");
        assert_eq!(batch.len(), before + 1, "the place is one make");
        let again = batch.id(key, || panic!("a shared key is made once"));
        assert_eq!(again, id, "a slot that names it again takes the same place");
        assert_eq!(batch.fill(id, "made"), "taken", "the make it replaces is given back");
        assert_eq!(*batch.get(id), "made");
        assert_eq!((batch.len(), batch.slot(key)), (before + 1, Some(id)), "nothing was made by the fill");
        // Without sharing every slot takes its own place, and fills that one.
        let mut each: Batch<&'static str> = Batch::new(false);
        let a = each.id(key, || "taken");
        let b = each.id(key, || "taken");
        each.fill(a, "made a");
        each.fill(b, "made b");
        assert_eq!((*each.get(a), *each.get(b)), ("made a", "made b"));
    }

    /// The batch after never has the batch before's makes, however many
    /// times the memo is used: a make is one batch's.
    #[test]
    fn a_make_is_never_carried_to_the_batch_after() {
        let mut batch: Batch<u32> = Batch::new(true);
        let key = 3u64 << 32 | 7;
        for round in 1..=8u32 {
            batch.clear();
            assert_eq!(batch.slot(key), None, "round {round}: nothing is made yet");
            assert_eq!(batch.len(), 0);
            let id = batch.id(key, || round);
            assert_eq!(*batch.get(id), round, "round {round}: this batch's make");
            assert_eq!(batch.len(), 1);
            assert_eq!(batch.slot(key), Some(id));
        }
    }

    /// Every slot of a mixed batch gets the make of its own key, however the
    /// keys repeat, whatever the table does as it grows.
    #[test]
    fn every_slot_gets_the_make_of_its_own_key() {
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        for round in 0..40 {
            // Runs of neighbouring indices, as a title's tables are, with a
            // distinct count from a handful to every slot.
            let mut batch: Batch<u64> = Batch::new(true);
            let slots = 1 + (next() % 900) as usize;
            let pool = 1 + (next() % slots as u64) as u32;
            let keys: Vec<u64> = (0..slots)
                .map(|_| {
                    let view: u32 = 1 + (next() % u64::from(pool)) as u32;
                    let generation: u32 = 1 + (next() % 3) as u32;
                    u64::from(generation) << 32 | u64::from(view)
                })
                .collect();
            let mut ids = Vec::with_capacity(slots);
            let mut made = 0usize;
            for &key in &keys {
                let id = batch.id(key, || {
                    made += 1;
                    key
                });
                ids.push(id);
            }
            assert_eq!(batch.len(), made, "round {round}: every make counted once");
            for (slot, (&key, &id)) in keys.iter().zip(&ids).enumerate() {
                assert_eq!(*batch.get(id), key, "round {round}: slot {slot} took another record's make");
                assert_eq!(batch.slot(key), Some(id), "round {round}: slot {slot}");
            }
            // The distinct keys are the makes there are.
            let mut uniq = keys.clone();
            uniq.sort_unstable();
            uniq.dedup();
            assert_eq!(uniq.len(), batch.len(), "round {round}: {uniq:?}");
            assert!(batch.len() >= 1 && batch.len() <= slots);
        }
    }

    /// With sharing off every slot makes its own, as a sync did before, and
    /// its slot still gets its own make.
    #[test]
    fn without_sharing_every_slot_makes_its_own() {
        let mut batch: Batch<u32> = Batch::new(false);
        assert!(!batch.shares());
        let key = 3u64 << 32 | 7;
        let a = batch.id(key, || 1);
        let b = batch.id(key, || 2);
        assert_ne!(a, b);
        assert_eq!((*batch.get(a), *batch.get(b)), (1, 2));
        assert_eq!((batch.len(), batch.slot(key)), (2, None), "no key is looked up");
        batch.clear();
        assert_eq!(batch.len(), 0);
    }

    /// Every key in the table is found again after the table has grown, and
    /// a key that is not in it is not found.
    #[test]
    fn the_table_grows_without_losing_a_key() {
        let mut batch: Batch<u64> = Batch::new(true);
        // Runs of neighbouring indices, as a title's tables are.
        let keys: Vec<u64> = (0..5000u64).map(|k| (1 + k / 64) << 32 | (k % 64)).collect();
        for (n, &key) in keys.iter().enumerate() {
            let id = batch.id(key, || n as u64);
            assert_eq!(id, n, "a distinct key is a new make");
        }
        assert_eq!(batch.len(), keys.len());
        assert!(batch.keys.len() > 2 * keys.len(), "the table grew: {} places", batch.keys.len());
        for (n, &key) in keys.iter().enumerate() {
            assert_eq!(batch.slot(key), Some(n));
            assert_eq!(*batch.get(n), n as u64);
        }
        for key in [0u64, 1, 5, 2u64 << 32 | 64, 80u64 << 32] {
            assert_eq!(batch.slot(key), None, "key {key} was never made");
        }
        batch.clear();
        assert_eq!((batch.slot(keys[0]), batch.len()), (None, 0));
        assert_eq!(batch.keys.len(), 16384, "the room stays for the next batch");
    }
}
#[cfg(test)]
mod bench {
    use super::*;
    use std::hint::black_box;
    use std::time::{Duration, Instant};

    /// What a make of a record is kept as, near enough to `metal.rs`'s
    /// `Made`: the entry, the words, the stride and what the view asks of
    /// the slot.
    #[derive(Clone, Copy, Default)]
    struct Made {
        words: [u64; 15],
    }

    /// The record stores a slot has, as the heap's tables hold them: its
    /// entry, its record key, its null view, its wrap, its address words and
    /// its stride.
    const VIEW_TAG: u32 = 0x1_0000;
    /// The changed slots a taking (the game: ~350-600, `c8-a`'s `heap reports`
    /// 75-83k told a frame in 18-19 takings).
    const SLOTS: usize = 512;
    /// The heap's slots (`c8-a`: `count=1245184`).
    const HEAP: usize = 1_245_184;
    /// Takings timed for each ratio.
    const TAKINGS: usize = 2000;

    /// The make of a record walked a batch assumes, in nanoseconds: one
    /// `entry()` (`crate::metal::texture`'s cache lookups, `t.view`, the
    /// address words and the stride) plus one pin (`test/split_tests.rs`'s
    /// 0.48 us a slot under Wine on D3DMetal, 0.85 alone). It is a
    /// measurement from an earlier run, not this bench's: `descriptor::metal`
    /// is a Windows module and cannot be built here.
    const MAKES_NS: [f64; 3] = [480.0, 650.0, 850.0];

    /// A benchmark, not a test: run it alone, in release:
    /// `cargo test --release -p victory-gpu --lib heap_sync_makes -- --ignored --nocapture`.
    #[test]
    #[ignore = "a benchmark: run alone, in release"]
    fn heap_sync_makes() {
        // The heap's tables, one place a slot (scattered over it, as the
        // title's slots are), and the records of the changed slots.
        let mut entries = vec![[0u64; 3]; HEAP];
        let mut keys = vec![0u64; HEAP];
        let mut nulls = vec![0u64; HEAP];
        let mut wraps = vec![0u64; HEAP];
        let mut addresses = vec![[0u32; 4]; HEAP];
        let mut strides = vec![0u32; HEAP];
        let mut records = vec![[0u32; 4]; SLOTS];
        // 64 runs of 8 slots a page apart: what the title's tables are.
        let places: Vec<usize> = (0..SLOTS).map(|slot| (slot / 8) * 4096 + slot % 8).collect();
        let mut changed: Vec<(u32, u64)> = Vec::with_capacity(SLOTS);
        let mut batch: Batch<Made> = Batch::new(true);
        println!(
            "heap sync makes: {} changed slots a taking, {} takings, a heap of {} slots\n\
             before: a make a slot ({:.0}-{:.0} ns, measured under Wine); after: a make a record",
            SLOTS, TAKINGS, HEAP, MAKES_NS[0], MAKES_NS[2]
        );
        println!(
            "{:>7} {:>7} {:>11} {:>11} {:>11} {:>11} | {:>9} {:>9} {:>9} {:>9}",
            "distinct/slot", "makes", "classify ns", "probe ns", "write ns", "after ns/slot", "before", "after", "saved", "saved"
        );
        println!(
            "{:>7} {:>7} {:>11} {:>11} {:>11} {:>11} | {:>9} {:>9} {:>9} {:>9}",
            "", "a batch", "a slot", "a slot", "a slot", "a slot", "ns/make", "ns/make", "ns/slot", "ms/frame"
        );
        // The ratios a batch may name: from every slot its own record to a
        // few records between them.
        for distinct in [SLOTS, 256, 128, 64, 32, 10, 1] {
            for (slot, &place) in places.iter().enumerate() {
                let view = 1 + (slot % distinct) as u32;
                let generation = 1 + (slot % 2) as u32;
                records[slot] = [VIEW_TAG, view, generation, 0];
                black_box(place);
            }
            let mut classify = Duration::ZERO;
            let mut probe = Duration::ZERO;
            let mut write = Duration::ZERO;
            let mut makes = 0usize;
            for _ in 0..TAKINGS {
                changed.clear();
                batch.clear();
                // Every slot's record is new to it, as a taking's changed
                // slots are: their key is not the one their make was from.
                for &place in &places {
                    keys[place] = 0;
                }
                let started = Instant::now();
                for (slot, &place) in places.iter().enumerate() {
                    let [tag, i, generation, _] = records[slot];
                    let key = u64::from(generation) << 32 | u64::from(i);
                    let held = keys[place];
                    if tag == VIEW_TAG && key != 0 && held == key {
                        continue;
                    }
                    changed.push((place as u32, key));
                }
                classify += started.elapsed();
                let started = Instant::now();
                for &(_, key) in &changed {
                    batch.id(key, || Made { words: [key; 15] });
                }
                probe += started.elapsed();
                makes += batch.len();
                let started = Instant::now();
                for &(place, key) in &changed {
                    let id = batch.slot(key).expect("made above");
                    let made = *batch.get(id);
                    let at = place as usize;
                    entries[at] = [made.words[0], key, made.words[2]];
                    keys[at] = key;
                    nulls[at] = made.words[3];
                    wraps[at] = made.words[4];
                    addresses[at] = [made.words[5] as u32, made.words[6] as u32, 0, 0];
                    strides[at] = made.words[7] as u32;
                }
                write += started.elapsed();
                black_box(&entries[places[0]]);
            }
            let per = |d: Duration| d.as_secs_f64() * 1e9 / (TAKINGS * SLOTS) as f64;
            let (classify, probe, write) = (per(classify), per(probe), per(write));
            let makes = makes as f64 / TAKINGS as f64;
            let after_host = classify + probe + write;
            let before_host = classify + write;
            for makes_ns in MAKES_NS {
                let before = before_host + makes_ns;
                let after = after_host + makes_ns * makes / SLOTS as f64;
                // 19 takings a frame (`site time: ... sync_heaps<execute=.../18.70`).
                let frame = (before - after) * SLOTS as f64 * 19.0 / 1e6;
                println!(
                    "{:>7.2} {:>7.0} {:>11.1} {:>11.1} {:>11.1} {:>11.1} | {:>9.1} {:>9.1} {:>9.1} {:>9.2}",
                    makes / SLOTS as f64,
                    makes,
                    classify,
                    probe,
                    write,
                    after_host,
                    before,
                    after,
                    before - after,
                    frame
                );
            }
        }
    }
}
