//! mac: which held write already reaches the memory a wait reads, by page
//! rather than by scanning every submission the GPU has not paid yet.
//!
//! The pump decides whether a held list may run by asking, per wait, whether a
//! batch already submitted to Metal's FIFO queue writes that memory
//! (`metal::queue`'s `pending_leaves_check`). It answered that by walking every
//! pending entry's every write, newest first: O(entries x writes) per wait.
//!
//! That was affordable when it was asked once a frame. It is asked once per
//! wait of every held queue's head on every pump, and `c8-a` has **90.9 pumps a
//! frame** (`site time: ... pump<pump=3.92/90.9`): at the shape the GPU's lag
//! implies a search costs 0.5-7 us natively, which is one to three milliseconds
//! of the pump's 3.9. The answer only depends on the pages the wait reads, so
//! it is kept here by page: a search is one map lookup and the few writes that
//! page holds, newest first.
//!
//! The order is the scan's own: entries are pushed newest last, and within an
//! entry the writes in the order the list recorded them, so the greatest `seq`
//! that reaches the wait is the one the scan returned.
//!
//! Plain std, so its rule's tests run anywhere.
#![cfg_attr(not(windows), allow(dead_code))]

use crate::queue::Written;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

/// The page a write is filed under, so a wait's few bytes find it without
/// walking the queue.
const PAGE: u64 = 4096;

/// One write a submission owes: what it leaves, where, and how much of it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Slot {
    /// The pending entry that owes it.
    pub id: u64,
    /// Its place in the order the queue holds its writes: a greater `seq` is
    /// newer, which is the one the scan found.
    pub seq: u64,
    pub at: u64,
    pub bytes: u64,
    pub what: Written,
}

impl Slot {
    /// The wait's rule (`crate::hold::ValueWait::reads`), byte for byte.
    fn reaches(&self, address: u64, len: u64) -> bool {
        self.at < address.saturating_add(len) && address < self.at.saturating_add(self.bytes)
    }
}

/// Every write the GPU has been handed and not paid, by the page it touches.
#[derive(Default)]
pub(crate) struct Index {
    pages: HashMap<u64, Vec<Slot>>,
    /// The last `seq` handed out.
    seq: u64,
}

/// Searches made, and writes looked at between them, since the last
/// [`take_counted`]: what the scan this replaces walked in full.
static SEARCHES: AtomicU64 = AtomicU64::new(0);
static EXAMINED: AtomicU64 = AtomicU64::new(0);

/// The searches made and the writes they looked at since the last call.
pub(crate) fn take_counted() -> (u64, u64) {
    (SEARCHES.swap(0, Ordering::Relaxed), EXAMINED.swap(0, Ordering::Relaxed))
}

/// The pages `at`, `bytes` of it, touch: one unless it straddles a boundary.
fn pages_of(at: u64, bytes: u64) -> (u64, u64) {
    let last = at.saturating_add(bytes.max(1).saturating_sub(1));
    (at / PAGE, last / PAGE)
}

impl Index {
    /// Files `writes`, owed by entry `id`, as newer than everything before it.
    pub(crate) fn push(&mut self, id: u64, writes: &[(u64, Written, usize)]) {
        for &(at, what, bytes) in writes {
            self.seq += 1;
            let bytes = bytes as u64;
            let slot = Slot { id, seq: self.seq, at, bytes, what };
            let (first, last) = pages_of(at, bytes);
            for page in first..=last {
                self.pages.entry(page).or_default().push(slot);
            }
        }
    }

    /// Forgets entry `id`'s writes: its slot from each page, and the page
    /// itself once it holds nothing, so the index does not grow with the run.
    pub(crate) fn forget(&mut self, id: u64, writes: &[(u64, Written, usize)]) {
        for &(at, _, bytes) in writes {
            let (first, last) = pages_of(at, bytes as u64);
            for page in first..=last {
                if let Some(slots) = self.pages.get_mut(&page) {
                    slots.retain(|slot| slot.id != id);
                    if slots.is_empty() {
                        self.pages.remove(&page);
                    }
                }
            }
        }
    }

    /// The newest write that reaches `address`, `bytes` of it read: what the
    /// scan of every entry found, from the pages that can hold it.
    pub(crate) fn reaching(&self, address: u64, bytes: u8) -> Option<Slot> {
        let (found, looked_at) = self.search(address, bytes);
        SEARCHES.fetch_add(1, Ordering::Relaxed);
        EXAMINED.fetch_add(looked_at, Ordering::Relaxed);
        found
    }

    /// [`Index::reaching`] and how many writes it looked at: the shape the
    /// counters report, kept apart so a test can read it without the window's
    /// counters, which every thread shares.
    fn search(&self, address: u64, bytes: u8) -> (Option<Slot>, u64) {
        let len = u64::from(bytes.max(1));
        let (first, last) = pages_of(address, len);
        let mut found: Option<Slot> = None;
        let mut seen = 0u64;
        for page in first..=last {
            let Some(slots) = self.pages.get(&page) else { continue };
            for slot in slots.iter().rev() {
                seen += 1;
                if slot.reaches(address, len) {
                    // Newer than anything older on this page, so the page is
                    // settled; the other page of a straddling read may be newer.
                    if found.is_none_or(|best| slot.seq > best.seq) {
                        found = Some(*slot);
                    }
                    break;
                }
            }
        }
        (found, seen)
    }
}

#[cfg(test)]
mod tests {
    use super::{Index, PAGE, Slot};
    use crate::queue::Written;
    use std::collections::VecDeque;

    /// A pending entry as the queue holds it: its id and its writes.
    type Entry = (u64, Vec<(u64, Written, usize)>);

    /// The scan this replaces, kept as the answer's own statement: the queue's
    /// writes newest first, the first that reaches the wait.
    fn scan(entries: &VecDeque<Entry>, address: u64, bytes: u8) -> Option<Slot> {
        let mut all: Vec<Slot> = Vec::new();
        let mut seq = 0u64;
        for (id, writes) in entries {
            for &(at, what, n) in writes {
                seq += 1;
                all.push(Slot { id: *id, seq, at, bytes: n as u64, what });
            }
        }
        let len = u64::from(bytes.max(1));
        all.iter().rev().find(|slot| slot.reaches(address, len)).copied()
    }

    fn wait(address: u64, bytes: u8) -> (u64, u8) {
        (address, bytes)
    }

    /// What a search answered, in a form both ways of answering it can be
    /// held to: the entry, where, how many bytes, and what it leaves. `seq` is
    /// left out on purpose -- it numbers the index's own pushes, which is not
    /// something the answer is about.
    fn answer(slot: Option<Slot>) -> Option<(u64, u64, u64, u8, u64)> {
        slot.map(|s| {
            let what = match s.what {
                Written::Value(v) => (0, v),
                Written::GpuTimestamp => (1, 0),
                Written::SystemTimestamp => (2, 0),
            };
            (s.id, s.at, s.bytes, what.0, what.1)
        })
    }

    #[test]
    fn the_index_answers_what_the_scan_of_every_entry_answered() {
        // A small deterministic shuffle: entries of one to four writes, some
        // on shared pages, some on page boundaries, dropped and added between
        // queries.
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut entries: VecDeque<Entry> = VecDeque::new();
        let mut index = Index::default();
        let mut id = 0u64;
        let base = 0x7f00_0000u64;
        for round in 0..2000u32 {
            // Add an entry.
            id += 1;
            let count = 1 + (next() % 4) as usize;
            let mut writes = Vec::new();
            for _ in 0..count {
                let pick = next() % 12;
                let at = base + pick * 0x1000 + (next() % 8) * 4;
                let bytes = if next() % 5 == 0 { 8 } else { 4 };
                let what = match next() % 3 {
                    0 => Written::Value(next()),
                    1 => Written::GpuTimestamp,
                    _ => Written::SystemTimestamp,
                };
                writes.push((at, what, bytes));
            }
            index.push(id, &writes);
            entries.push_back((id, writes));
            // Sometimes drop the oldest, as a paid submission does.
            if next() % 4 == 0 && !entries.is_empty() {
                let (old, writes) = entries.pop_front().unwrap();
                index.forget(old, &writes);
            }
            // Ask a few waits: written, unwritten, and on a page boundary.
            for _ in 0..3 {
                let (address, bytes) = match next() % 3 {
                    0 => wait(base + (next() % 12) * 0x1000 + 4, 8),
                    1 => wait(base + (next() % 12) * 0x1000 + 0x1000 - 4, 8),
                    _ => wait(base + (next() % 40) * 0x1000 + 8, 4),
                };
                let mine = answer(index.reaching(address, bytes));
                let theirs = answer(scan(&entries, address, bytes));
                assert_eq!(mine, theirs, "round {round}, wait {address:#x}/{bytes}");
            }
        }
        // The what the answer carries is the write's own.
        let slot = index.reaching(base + 4, 8).expect("a write on the first page");
        assert!(matches!(slot.what, Written::Value(_) | Written::GpuTimestamp | Written::SystemTimestamp));
    }

    #[test]
    fn a_read_that_straddles_a_page_is_found_from_either_page() {
        let mut index = Index::default();
        // Eight bytes starting four before the boundary: both pages.
        index.push(1, &[(PAGE - 4, Written::Value(7), 8)]);
        for address in [PAGE - 4, PAGE - 1, PAGE] {
            assert_eq!(index.reaching(address, 4).map(|s| s.id), Some(1), "{address:#x}");
        }
        assert!(index.reaching(PAGE * 2, 4).is_none(), "a page nothing writes");
    }

    #[test]
    fn the_newer_write_is_the_one_the_scan_returned() {
        let mut index = Index::default();
        let first = [(PAGE + 8, Written::Value(1), 8)];
        let second = [(PAGE + 8, Written::Value(2), 8)];
        index.push(1, &first);
        index.push(2, &second);
        let newer = index.reaching(PAGE + 8, 8).expect("written twice");
        assert_eq!(newer.id, 2);
        assert!(matches!(newer.what, Written::Value(2)));
        // And once its entry is paid, the older one is the answer again.
        index.forget(2, &second);
        let older = index.reaching(PAGE + 8, 8).expect("the older one left");
        assert_eq!(older.id, 1);
        assert!(matches!(older.what, Written::Value(1)));
        index.forget(1, &first);
        assert!(index.reaching(PAGE + 8, 8).is_none(), "nothing left on the page");
        assert!(index.pages.is_empty(), "and the page went with it");
    }

    #[test]
    fn a_search_looks_at_the_page_where_the_scan_walked_the_whole_queue() {
        let mut index = Index::default();
        // The shape the GPU's lag implies: 40 entries of 100 writes each.
        let mut id = 0;
        for _ in 0..40 {
            id += 1;
            let writes: Vec<(u64, Written, usize)> =
                (0..100u64).map(|i| (0x1000 * i + 8, Written::Value(i), 8)).collect();
            index.push(id, &writes);
        }
        // The scan this replaces walked all 4,000 writes to answer this, and
        // two milli/microseconds of a pump went on each of 91 of them a frame.
        let (none, looked_at) = index.search(0x4000 * 4096 + 8, 8);
        assert!(none.is_none());
        assert_eq!(looked_at, 0, "no page holds a write, so nothing is compared");
        // A written address compares the page's writes, and the newest settles it.
        let (some, looked_at) = index.search(0x1000 * 20 + 8, 8);
        assert!(some.is_some());
        assert_eq!(looked_at, 1);
        // The scan answers the same, having walked the whole queue to do it.
        let flat: Vec<Entry> = (1..=40)
            .map(|id| {
                let writes = (0..100u64).map(|i| (0x1000 * i + 8, Written::Value(i), 8)).collect();
                (id, writes)
            })
            .collect();
        let mut queue = VecDeque::new();
        for entry in flat {
            queue.push_back(entry);
        }
        assert!(scan(&queue, 0x4000 * 4096 + 8, 8).is_none(), "the same no answer");
        assert_eq!(
            answer(scan(&queue, 0x1000 * 20 + 8, 8)),
            answer(index.reaching(0x1000 * 20 + 8, 8)),
            "the same write"
        );
    }
}
