//! mac: a slot whose copy was asked for and brought nothing, because the
//! title's texture had no memory yet, waits here for that memory and is woken
//! the moment it exists (`VICTORY_METAL_STANDIN_FIX=1`, off by default).
//!
//! The failure is recorded where a draw's own recording mirrors the slots it
//! names ([`crate::descriptor::metal`], `entry`, `StandIn::MakeFailed`), and
//! nothing else ever asks again: the slot keeps its own record key, so
//! `needs_mirror` stays false and a static prop's descriptor, written once at
//! load, stands in for the rest of the run (runs c6-a/b: 70% of the stand-ins a
//! draw sampled were still standing in after their own make).
//!
//! The first form of the fix marked such a slot to be made again on the next
//! sync covering its page, and that cost run iso4-a 54,909 slot rebuilds a
//! frame against 2,052: a marked slot looks changed to every sync forever, and
//! the title's own threads waited on the page locks. The second form asked a
//! bounded number of them again on a timer, and it never asked anything: the
//! call sat behind the heap-direct gate (`HostShader::heap`, root type 5), and
//! no program of this title takes a descriptor from the heap itself (`0` reads
//! at `RootType::ResourceHeap` in all 19,097 cached containers), so
//! `standin_retries` was `(0, 0, 0, 0)` in every window of three runs.
//!
//! And the queue was filled by the wrong family: the switch noted a slot exactly
//! when its record named *no* texture (that is what `texture_memory` says), a
//! record nothing can ever make a copy from, while the family it means in its
//! own comment — a named texture whose memory has not been placed yet — was
//! left out. Every make that failed in every window of runs c6-a/b and
//! c7-a/warm was the former (`make_failed_why=(N, 0)`).
//!
//! So the ask is gated by the one thing that says the copy can be made now (the
//! record names a texture and that texture's memory is placed,
//! [`memory_placed`]), not by time: a slot is woken when its memory arrives, and
//! not before. The wake is the one `StandIn::TargetWaiting` already uses — mark
//! the slot and let the mirror make it (`MetalHeap::wake_stand_ins`) — so the
//! ask is productive. A slot that brings nothing [`MAX_WAKES`] times is left
//! alone, so nothing loops.
//!
//! The rules are plain std, so their tests run everywhere.
#![cfg_attr(not(windows), allow(dead_code))]

use std::collections::{HashMap, HashSet, VecDeque};

/// Slots a frame wakes (`VICTORY_METAL_STANDIN_WAKE_PER_FRAME`, 1,024): each one
/// is a slot rebuild, and a frame that wakes more spends it on the mirror. A
/// woken slot is only one whose memory has arrived, so this bounds a burst (a
/// level's textures landing together) rather than a queue of hopeless asks; the
/// ones left over are still ready the next frame.
pub(crate) fn per_frame() -> usize {
    per_frame_of(std::env::var("VICTORY_METAL_STANDIN_WAKE_PER_FRAME").ok().as_deref())
}

/// [`per_frame`] of a value already read: 1 or more (`0` or junk: the default).
fn per_frame_of(value: Option<&str>) -> usize {
    match value.and_then(|v| v.trim().parse::<usize>().ok()) {
        Some(0) | None => 1024,
        Some(n) => n,
    }
}

/// Slots one heap remembers at once (4,096): a heap whose failing slots number
/// more than this keeps the stand-in on the rest, as it did before the fix.
pub(crate) const MAX: usize = 4096;

/// Times one slot is woken (3): a record that names a texture and still brings
/// no copy after three of them can never bring one (a format the host has none
/// of, a memory the title never places), and going on would cost a slot
/// rebuild a frame for good.
pub(crate) const MAX_WAKES: u8 = 3;

/// Whether the memory a failed copy wanted is there now: `memory` is the
/// console memory the slot's record names (`None` when its resource object is
/// gone). A record that names no texture at all can never have a copy made, and
/// one whose address is still zero has not been placed yet — both keep waiting.
pub(crate) fn memory_placed(memory: Option<usize>) -> bool {
    matches!(memory, Some(at) if at != 0)
}

/// The slots of one heap whose copy is asked for again once their view's
/// texture has memory, in the order they were first noticed.
#[derive(Debug, Default)]
pub(crate) struct Pending {
    /// `(slot, the resource its view names)`, oldest first.
    queue: VecDeque<(u32, usize)>,
    /// The slots in `queue`, so a slot is never held twice.
    queued: HashSet<u32>,
    /// How many times each slot was woken without getting its picture
    /// ([`MAX_WAKES`]).
    wakes: HashMap<u32, u8>,
    /// The most slots remembered at once.
    max: usize,
}

impl Pending {
    pub(crate) fn new(max: usize) -> Self {
        Self { max, ..Self::default() }
    }

    /// Notes `slot`'s view of `resource` as one whose copy brought nothing for
    /// want of that texture's memory, once. `false` when the heap already holds
    /// its `max` slots and this one is left out; `true` where the slot has
    /// already been woken [`MAX_WAKES`] times and is left alone.
    pub(crate) fn note(&mut self, slot: u32, resource: usize) -> bool {
        if self.queued.contains(&slot) || self.wakes.get(&slot).copied().unwrap_or(0) >= MAX_WAKES {
            return true;
        }
        if self.queue.len() >= self.max {
            return false;
        }
        self.queued.insert(slot);
        self.queue.push_back((slot, resource));
        true
    }

    /// The slots whose view's texture memory is there now ([`memory_placed`]),
    /// at most `per_frame` of them, in the order they were noticed. A slot
    /// handed out leaves the queue; one whose make brings nothing is noted
    /// again, up to [`MAX_WAKES`]. The rest keep their place.
    pub(crate) fn ready(
        &mut self,
        mut placed: impl FnMut(usize) -> bool,
        per_frame: usize,
    ) -> Vec<(u32, usize)> {
        let mut woken: Vec<(u32, usize)> = Vec::new();
        let mut passed: Vec<(u32, usize)> = Vec::new();
        let held = self.queue.len();
        for _ in 0..held {
            if woken.len() >= per_frame {
                break;
            }
            let Some((slot, resource)) = self.queue.pop_front() else { break };
            // Dropped by a later note's cap while it waited.
            if !self.queued.contains(&slot) {
                continue;
            }
            if !placed(resource) {
                passed.push((slot, resource));
                continue;
            }
            self.queued.remove(&slot);
            *self.wakes.entry(slot).or_insert(0) += 1;
            woken.push((slot, resource));
        }
        self.queue.extend(passed);
        if self.wakes.len() > self.max {
            // Bounded like the queue: a cleared map only means a slot that was
            // given up on is given [`MAX_WAKES`] more goes, which is the
            // loop guard, not a rule about what can be made.
            self.wakes.clear();
        }
        woken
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

    /// A slot made while its view's texture had no memory is woken as soon as
    /// that memory exists, and not before — the `make_failed` family runs
    /// c6-a/b left on the 1x1 stand-in for good (`standin_retries=(0, 0, 0, 0)`
    /// in every window).
    #[test]
    fn a_slot_made_with_no_memory_is_woken_when_its_texture_memory_arrives() {
        let mut p = Pending::new(MAX);
        assert!(p.note(7, 0x1000));
        let mut placed = false;
        assert!(
            p.ready(|_| placed, 32).is_empty(),
            "no memory yet: the slot keeps its stand-in and is not asked"
        );
        assert_eq!(p.len(), 1, "and it is still waiting");
        placed = true;
        assert_eq!(
            p.ready(|_| placed, 32),
            vec![(7, 0x1000)],
            "the memory is placed: the slot is woken to be made again"
        );
        assert!(p.is_empty(), "and out of the queue: it is remade with the real texture");
        assert!(p.ready(|_| true, 32).is_empty(), "a slot is woken once");
    }

    /// Only a memory that is placed wakes a slot: a record that names no texture
    /// can never be made, and one whose address is still zero has not been
    /// placed yet.
    #[test]
    fn only_a_placed_memory_is_woken_for() {
        assert!(!memory_placed(None), "a record that names no texture can never be made");
        assert!(!memory_placed(Some(0)), "named, but not placed yet: it waits");
        assert!(memory_placed(Some(0x1000)), "placed: the copy can be made now");
    }

    /// A slot that brings nothing every time it is woken stops being woken
    /// (`MAX_WAKES`): a record that can never be made would otherwise cost a
    /// slot rebuild a frame for good.
    #[test]
    fn a_slot_that_is_never_made_stops_being_woken() {
        let mut p = Pending::new(MAX);
        let mut woken = 0;
        for _ in 0..10 {
            assert!(p.note(9, 0x1000));
            woken += p.ready(|_| true, 32).len();
        }
        assert_eq!(woken, usize::from(MAX_WAKES));
        assert!(p.is_empty(), "left on its stand-in, not queued again");
    }

    #[test]
    fn only_the_slots_whose_memory_arrived_are_woken() {
        let mut p = Pending::new(MAX);
        p.note(1, 0x1000);
        p.note(2, 0x2000);
        p.note(3, 0x3000);
        assert_eq!(p.ready(|resource| resource == 0x2000, 32), vec![(2, 0x2000)]);
        assert_eq!(p.len(), 2, "the rest keep waiting");
    }

    #[test]
    fn a_frame_wakes_no_more_than_its_batch() {
        let mut p = Pending::new(MAX);
        for slot in 0..100 {
            p.note(slot, 0x1000 + slot as usize);
        }
        assert_eq!(p.ready(|_| true, 32).len(), 32);
        assert_eq!(p.len(), 68);
        assert_eq!(p.ready(|_| true, 32).len(), 32, "the rest are still ready next frame");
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
        assert_eq!(p.ready(|r| r == 0x1000, 32), vec![(1, 0x1000)]);
        assert!(p.note(3, 0x3000), "a slot that got its picture makes room");
    }

    #[test]
    fn a_frame_wakes_a_thousand_slots_at_most() {
        assert_eq!(per_frame_of(Some("1")), 1);
        assert_eq!(per_frame_of(Some(" 240 ")), 240);
        assert_eq!(per_frame_of(Some("0")), 1024, "0 is the default");
        assert_eq!(per_frame_of(Some("x")), 1024);
        assert_eq!(per_frame_of(None), 1024);
    }
}
