//! mac: which console addresses hold a cached copy of a title texture, in
//! address order (`crate::metal::texture`'s `BY_MEMORY`).
//!
//! An aliasing barrier names a memory range and the copies the previous owner's
//! picture lives in must be dropped ([`crate::metal::texture`]'s
//! `drop_copies_overlapping`). The copies used to be looked for by walking every
//! address the cache files, for every barrier; a frame's barriers are counted in
//! the thousands (`docs/macos.md`), and the walk holds the texture map's write
//! lock, which every lookup takes too.
//!
//! A copy begins at the address it is filed under and runs for its console
//! layout's bytes, so the copies a range can overlap are the ones filed between
//! that range's start minus the widest copy any address here has covered and its
//! end ([`CopyIndex::reach`]). [`CopyIndex::widest`] tracks that bound as a
//! high-water mark: a wide copy going away leaves a wider window to look at, not
//! a copy missed. Only the addresses in the window are visited, and
//! [`CopyIndex::overlapping`] is what the barrier drops — the same set the walk
//! of everything found, which the tests hold it to.
//!
//! Plain std, so its rules' tests run anywhere.

use std::collections::BTreeMap;
use std::ops::Range;

/// Copies keyed by the console address they were made at.
pub(crate) struct CopyIndex<K> {
    by_address: BTreeMap<usize, Vec<K>>,
    /// The widest span a copy filed here has covered.
    widest: usize,
}

impl<K: Copy + PartialEq> CopyIndex<K> {
    pub(crate) fn new() -> Self {
        Self { by_address: BTreeMap::new(), widest: 0 }
    }

    /// Files `key` at `address`, whose copy covers `span` bytes from there. A
    /// key already filed is left as it is.
    pub(crate) fn insert(&mut self, address: usize, span: usize, key: K) {
        // Never lowered, and written before the key is filed: a reader that
        // finds the key has the bound that reaches it.
        self.widest = self.widest.max(span);
        let keys = self.by_address.entry(address).or_default();
        if !keys.contains(&key) {
            keys.push(key);
        }
    }

    /// The keys filed at `address`.
    pub(crate) fn at(&self, address: usize) -> Option<&Vec<K>> {
        self.by_address.get(&address)
    }

    /// Takes the keys filed at `address` that `take` says to, dropping the
    /// address once nothing is left there.
    pub(crate) fn take_at(&mut self, address: usize, mut take: impl FnMut(&K) -> bool) -> Vec<K> {
        let Some(keys) = self.by_address.get_mut(&address) else {
            return Vec::new();
        };
        let mut taken = Vec::new();
        keys.retain(|k| {
            if take(k) {
                taken.push(*k);
                false
            } else {
                true
            }
        });
        if keys.is_empty() {
            self.by_address.remove(&address);
        }
        taken
    }

    /// The keys whose copies overlap `start .. start + size`, `extent` giving a
    /// key's `(memory, end, target)` — `None` for a key the texture map no
    /// longer holds. Only the addresses in [`Self::reach`] are visited.
    pub(crate) fn overlapping(
        &self,
        start: usize,
        size: usize,
        mut extent: impl FnMut(&K) -> Option<(usize, usize, bool)>,
    ) -> Vec<K> {
        let mut over = Vec::new();
        for (_, keys) in self.by_address.range(self.reach(start, size)) {
            for k in keys {
                let Some((memory, end, target)) = extent(k) else { continue };
                if !target && crate::alias_blame::overlaps(start, size, (memory, end)) {
                    over.push(*k);
                }
            }
        }
        over
    }

    /// Whether any key is filed where a copy could reach
    /// `start .. start + size`: asked before taking the texture map's write
    /// lock, which is not needed when nothing is.
    pub(crate) fn any_near(&self, start: usize, size: usize) -> bool {
        self.by_address.range(self.reach(start, size)).any(|(_, keys)| !keys.is_empty())
    }

    /// The addresses a copy that reaches `start .. start + size` can be filed
    /// under: from as far back as the widest copy filed here reaches, to the
    /// end of the range.
    fn reach(&self, start: usize, size: usize) -> Range<usize> {
        start.saturating_sub(self.widest)..start.saturating_add(size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// A copy is identified by its console address and a shape number: what the
    /// tests file, and what they hold the index against.
    type Copy = (u64, u32);

    /// What the texture cache did before this: every address, every copy, for
    /// every barrier.
    fn every_copy_overlapping(
        by_address: &BTreeMap<usize, Vec<Copy>>,
        start: usize,
        size: usize,
        extent: impl Fn(&Copy) -> Option<(usize, usize, bool)>,
    ) -> Vec<Copy> {
        let mut over = Vec::new();
        for keys in by_address.values() {
            for k in keys {
                let Some((memory, end, target)) = extent(k) else { continue };
                if !target && crate::alias_blame::overlaps(start, size, (memory, end)) {
                    over.push(*k);
                }
            }
        }
        over
    }

    /// The index and the walk of every address find the same copies: random
    /// ranges, copies that begin before the range and run into it, targets
    /// (left alone), and keys the texture map no longer holds.
    #[test]
    fn a_barriers_range_finds_the_same_copies_as_walking_every_address() {
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut next = move || {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            state >> 34
        };
        const PAGE: usize = 0x1_0000;
        let mut index: CopyIndex<Copy> = CopyIndex::new();
        let mut by_address: BTreeMap<usize, Vec<Copy>> = BTreeMap::new();
        // What the texture map holds: a copy's span in memory, and whether it is
        // a target. A copy missing here has left the map.
        let mut spans: HashMap<Copy, (usize, usize, bool)> = HashMap::new();
        for shape in 0..400u32 {
            let address = 0x10_0000 + (next() % 0x200) as usize * PAGE;
            let span = (next() % 0x40) as usize * PAGE;
            let key = (address as u64, shape);
            index.insert(address, span, key);
            by_address.entry(address).or_default().push(key);
            if next() % 23 != 0 {
                spans.insert(key, (address, address + span, next() % 7 == 0));
            }
        }
        let extent = |k: &Copy| spans.get(k).copied();
        for _ in 0..400 {
            let start = 0x10_0000 + (next() % 0x200) as usize * PAGE;
            let size = (next() % 0x40) as usize * PAGE;
            let mut walked = every_copy_overlapping(&by_address, start, size, extent);
            let mut reached = index.overlapping(start, size, extent);
            walked.sort_unstable();
            reached.sort_unstable();
            assert_eq!(walked, reached, "range {start:#x}..{:#x}", start + size);
            // The cheap question, and the window it asks about: nothing filed
            // where the barrier would look is nothing to evict.
            let near = by_address
                .range(start.saturating_sub(index.widest)..start.saturating_add(size))
                .any(|(_, keys)| !keys.is_empty());
            assert_eq!(index.any_near(start, size), near);
        }
    }

    /// A copy that begins before a barrier's range and runs into it is found:
    /// the window reaches back by the widest copy filed, not from the range's
    /// own start.
    #[test]
    fn a_copy_beginning_before_a_range_is_found_when_it_reaches_into_it() {
        let address = 0x20_0000usize;
        let span = 0x4_0000usize;
        let key: Copy = (address as u64, 0);
        let world = HashMap::from([(key, (address, address + span, false))]);
        let extent = |k: &Copy| world.get(k).copied();
        let mut index: CopyIndex<Copy> = CopyIndex::new();
        index.insert(address, span, key);
        // The barrier names a 64 KiB range 64 KiB into the copy's 256 KiB.
        let (start, size) = (address + 0x1_0000, 0x1_0000);
        assert_eq!(index.overlapping(start, size, extent), vec![key]);
        assert!(index.any_near(start, size));
        // A window that began at the range would not see it: the back-bound is
        // what finds it, so this fails if `widest` stops being tracked.
        let mut narrow: CopyIndex<Copy> = CopyIndex::new();
        narrow.insert(address, 0, key);
        assert!(narrow.overlapping(start, size, extent).is_empty());
    }

    /// A key taken out of the index is gone from the address, and the address
    /// with it once nothing is left there.
    #[test]
    fn taking_a_key_drops_an_address_that_empties() {
        let mut index: CopyIndex<Copy> = CopyIndex::new();
        index.insert(0x1000, 0x100, (0x1000, 0));
        index.insert(0x1000, 0x80, (0x1000, 1));
        assert_eq!(index.take_at(0x1000, |k| k.1 == 0), vec![(0x1000, 0)]);
        assert_eq!(index.at(0x1000).map(|keys| keys.len()), Some(1));
        assert_eq!(index.take_at(0x1000, |_| true), vec![(0x1000, 1)]);
        assert!(index.at(0x1000).is_none());
        assert!(!index.any_near(0x1000, 0x100));
    }
}
