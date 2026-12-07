//! mac: a slot whose copy was asked for and brought nothing, because the
//! title's texture had no memory yet, is asked again at a bounded rate
//! (`VICTORY_METAL_STANDIN_FIX=1`, off by default).
//!
//! Asking on every sync was the first form of that fix, and it cost the frame:
//! the slot was stored under `FORGOTTEN_KEY`
//! ([`crate::descriptor::metal`], `write_view_in_stripe`), so it looked changed
//! to every sync covering its page and was rebuilt there — 54,909 times a
//! frame against 2,052 with the fix off (run iso4-a/b, 200 s, window 60:190),
//! 92% of all slot rebuilds. Each rebuild takes `BUILDING.read()` and a stripe
//! lock and writes the descriptor pages the title's own threads write, and the
//! frame grew 23 ms while nothing of ours was timed any slower: the title's
//! threads were the ones waiting (GPU idle 8 -> 29 ms a frame).
//!
//! So a failed make is remembered here instead, per heap: the slot keeps its
//! own record key (nothing re-mirrors it), and [`Pending`] hands back a bounded
//! number of slots a frame, one per resource per frame and no resource more
//! often than [`frames`] frames apart.
//!
//! The rules are plain std, so their tests run everywhere.
#![cfg_attr(not(windows), allow(dead_code))]

use std::collections::{HashMap, HashSet, VecDeque};

/// Frames between two retries of one resource (`VICTORY_METAL_STANDIN_RETRY_FRAMES`,
/// 60 = two seconds at 30 fps): the memory a copy waits for arrives with a
/// streaming texture's first pages, and a slot a frame samples twice a second
/// later is content shown, where the alternative is its stand-in for good.
pub(crate) fn frames() -> u64 {
    frames_of(std::env::var("VICTORY_METAL_STANDIN_RETRY_FRAMES").ok().as_deref())
}

/// [`frames`] of a value already read: 1 or more (`0` or junk: the default).
fn frames_of(value: Option<&str>) -> u64 {
    match value.and_then(|v| v.trim().parse::<u64>().ok()) {
        Some(0) | None => 60,
        Some(n) => n,
    }
}

/// Slots a frame asks again (`VICTORY_METAL_STANDIN_RETRY_PER_FRAME`, 32):
/// each one is a slot rebuild, and a rebuild is what this costs.
pub(crate) fn per_frame() -> usize {
    per_frame_of(std::env::var("VICTORY_METAL_STANDIN_RETRY_PER_FRAME").ok().as_deref())
}

/// [`per_frame`] of a value already read: 1 or more (`0` or junk: the default).
fn per_frame_of(value: Option<&str>) -> usize {
    match value.and_then(|v| v.trim().parse::<usize>().ok()) {
        Some(0) | None => 32,
        Some(n) => n,
    }
}

/// Slots one heap remembers at once (4,096): a heap whose failing slots number
/// more than this keeps the stand-in on the rest, as it did before the fix.
pub(crate) const MAX: usize = 4096;

/// Whether a resource last asked on frame `last` may be asked again at `frame`
/// (`None`: never asked).
pub(crate) fn due(frame: u64, last: Option<u64>, frames: u64) -> bool {
    match last {
        None => true,
        Some(last) => frame.wrapping_sub(last) >= frames,
    }
}

/// The slots of one heap whose copy is to be asked for again, in the order
/// they were first noticed.
#[derive(Debug, Default)]
pub(crate) struct Pending {
    /// `(slot, the resource its view names)`, oldest first.
    queue: VecDeque<(u32, usize)>,
    /// The slots in `queue`, so a slot is never held twice.
    queued: HashSet<u32>,
    /// The frame each resource was last asked on (shared by its slots: a
    /// resource's copy is one copy, so asking it twice in a frame is one ask).
    asked: HashMap<usize, u64>,
    /// The most slots remembered at once.
    max: usize,
}

impl Pending {
    pub(crate) fn new(max: usize) -> Self {
        Self { max, ..Self::default() }
    }

    /// Notes `slot`'s view of `resource` for a retry, once. `false` when the
    /// heap already holds its `max` slots and this one is left out.
    pub(crate) fn note(&mut self, slot: u32, resource: usize) -> bool {
        if self.queued.contains(&slot) {
            return true;
        }
        if self.queue.len() >= self.max {
            return false;
        }
        self.queued.insert(slot);
        self.queue.push_back((slot, resource));
        true
    }

    /// Holds `slot` again after an ask that did not bring its picture: it is
    /// asked again once `frames` frames have passed since its resource's ask.
    pub(crate) fn keep(&mut self, slot: u32, resource: usize) {
        if self.queued.contains(&slot) {
            return;
        }
        // A slot held again past the queue's end is dropped, not queued over
        // its cap: the ones already held are the ones closer to their ask.
        if self.queue.len() >= self.max {
            return;
        }
        self.queued.insert(slot);
        self.queue.push_back((slot, resource));
    }

    /// `slot` has its picture: it is not asked again.
    pub(crate) fn done(&mut self, slot: u32) {
        self.queued.remove(&slot);
        self.queue.retain(|&(held, _)| held != slot);
    }

    /// The slots to ask again at `frame`: at most `per_frame` of them, at most
    /// one per resource, and none whose resource was asked less than `frames`
    /// frames ago. The ones passed over keep their place, behind the ones not
    /// looked at, so the front of the queue always moves. A slot handed out is
    /// out of the queue until [`Self::keep`] holds it again.
    pub(crate) fn take(&mut self, frame: u64, frames: u64, per_frame: usize) -> Vec<(u32, usize)> {
        let mut batch: Vec<(u32, usize)> = Vec::new();
        let mut passed: Vec<(u32, usize)> = Vec::new();
        let mut resources: HashSet<usize> = HashSet::new();
        let held = self.queue.len();
        for _ in 0..held {
            if batch.len() >= per_frame {
                break;
            }
            let Some((slot, resource)) = self.queue.pop_front() else { break };
            // Dropped by [`Self::done`] while it waited.
            if !self.queued.contains(&slot) {
                continue;
            }
            if !due(frame, self.asked.get(&resource).copied(), frames) || !resources.insert(resource) {
                passed.push((slot, resource));
                continue;
            }
            self.queued.remove(&slot);
            self.asked.insert(resource, frame);
            batch.push((slot, resource));
        }
        self.queue.extend(passed);
        if self.asked.len() > self.max {
            // One entry per resource asked: the map is bounded the same way the
            // queue is, and a cleared map only means every resource is due.
            self.asked.clear();
        }
        batch
    }

    /// How many slots it holds.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.queue.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resource_is_asked_again_only_frames_later() {
        assert_eq!(frames_of(Some("1")), 1);
        assert_eq!(frames_of(Some(" 240 ")), 240);
        assert_eq!(frames_of(Some("0")), 60, "0 retries every frame: the cost this removes");
        assert_eq!(frames_of(Some("x")), 60);
        assert_eq!(frames_of(None), 60);
        assert!(due(0, None, 60), "never asked");
        assert!(!due(59, Some(0), 60));
        assert!(due(60, Some(0), 60));
        assert!(due(1, Some(0), 1));
    }

    #[test]
    fn a_failed_make_is_asked_at_most_once_per_frames() {
        let mut p = Pending::new(MAX);
        assert!(p.note(7, 0x1000));
        let batch = p.take(0, 60, 32);
        assert_eq!(batch, vec![(7, 0x1000)]);
        p.keep(7, 0x1000);
        assert_eq!(p.len(), 1, "held again for a later frame");
        assert!(p.take(1, 60, 32).is_empty(), "asked on frame 0, not due on frame 1");
        assert!(p.take(59, 60, 32).is_empty());
        assert_eq!(p.take(60, 60, 32), vec![(7, 0x1000)], "due 60 frames later");
    }

    #[test]
    fn one_ask_per_resource_a_frame() {
        let mut p = Pending::new(MAX);
        assert!(p.note(1, 0x1000));
        assert!(p.note(2, 0x1000));
        assert!(p.note(3, 0x2000));
        let batch = p.take(0, 60, 32);
        assert_eq!(batch.len(), 2, "two resources: {batch:?}");
        assert!(batch.contains(&(1, 0x1000)) && batch.contains(&(3, 0x2000)));
        assert_eq!(p.len(), 1, "the other slot of the asked resource waits");
    }

    #[test]
    fn a_slot_is_held_once_and_the_queue_is_bounded() {
        let mut p = Pending::new(2);
        assert!(p.note(1, 0x1000));
        assert!(p.note(1, 0x1000), "the same slot twice is still one");
        assert_eq!(p.len(), 1);
        assert!(p.note(2, 0x2000));
        assert!(!p.note(3, 0x3000), "at its cap");
        assert_eq!(p.len(), 2);
        p.done(1);
        assert!(p.note(3, 0x3000), "a slot that got its picture makes room");
    }

    #[test]
    fn a_frame_asks_no_more_than_its_batch() {
        let mut p = Pending::new(MAX);
        for slot in 0..100 {
            p.note(slot, 0x1000 + slot as usize);
        }
        assert_eq!(p.take(0, 60, 32).len(), 32);
        assert_eq!(p.len(), 68);
        assert_eq!(p.take(1, 60, 32).len(), 32, "the ones passed over come after the rest");
        assert_eq!(p.len(), 36);
    }

    #[test]
    fn a_picture_ends_the_asking() {
        let mut p = Pending::new(MAX);
        p.note(4, 0x1000);
        let _ = p.take(0, 60, 32);
        p.done(4);
        assert!(p.is_empty());
        assert!(p.take(60, 60, 32).is_empty(), "nothing asks for a slot with its picture");
        assert!(p.note(4, 0x1000), "a later failure of the same slot is noted again");
    }
}
