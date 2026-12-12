//! mac: the handles of larp's streamed-texture layer (`MIX_LARP_MIPS`),
//! ported from larp's `larp-gpu/src/mips.rs` (GPL-3.0-or-later, GIMZZY build)
//! as plain bookkeeping, with no GPU calls: the Metal side (per-change
//! textures, uploads, copies of kept levels) takes the events this module
//! returns.
//!
//! A handle stands where the title kept the address of a range of its
//! memory for a texture's streamed levels. Its level set changes only
//! through a change (the hand-out's, or one [`set_levels`] opens); each read
//! of a change gets a buffer of its own ([`read_into`]), and a buffer is
//! complete when every one of its bytes has landed ([`landed`]): a byte two
//! requests bring counts once. A change is complete when it was
//! [`issued`] and all its buffers are complete, and the changes of a handle
//! complete in the order they were opened.
//!
//! **Handles.** Bit 62 ([`HANDLE`]), a generation of 16 bits and an index of
//! 24 bits (bits 24-39 and 0-23). A handle used after its release names no
//! record ([`Error::Stale`]); generation 0 names none ever.

use std::collections::{BTreeMap, VecDeque};

/// The bit every handle has.
pub const HANDLE: u64 = 1 << 62;
const INDEX_BITS: u32 = 24;
const GENERATION_BITS: u32 = 16;
/// The bits of a handle a view's record carries.
const RECORD_MASK: u64 = (1 << (INDEX_BITS + GENERATION_BITS)) - 1;

/// Whether `value` has a handle's bit (an address the title computes never
/// has bit 62).
pub fn is_handle(value: u64) -> bool {
    value & HANDLE != 0
}

fn handle_of(index: u32, generation: u16) -> u64 {
    HANDLE | u64::from(generation) << INDEX_BITS | u64::from(index)
}

fn parts(value: u64) -> Option<(u32, u16)> {
    if !is_handle(value) || value & !(HANDLE | RECORD_MASK) != 0 {
        return None;
    }
    Some(((value & ((1 << INDEX_BITS) - 1)) as u32, (value >> INDEX_BITS) as u16))
}

/// Whether a read of a level set with no change open to read into opens one
/// (`MIX_HAIR_FIX=1`, off by default).
///
/// A read the title makes after the change it belongs to has completed used to
/// land nowhere: `read_for` handed the title a null destination, the change was
/// never issued by those reads, and the range kept the coarser level set it
/// had. The port asks nothing of the title with this: it opens the change the
/// reads need, as its own `tex_mip_commit_levels_q` does for the branches that
/// do open one.
pub fn fix() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("MIX_HAIR_FIX"))
}

/// Changes opened for reads that had none ([`Mips::read_into_set`]).
static OPENED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Since the last call: the changes [`Mips::read_into_set`] opened for reads.
pub fn take_reads_opened() -> u64 {
    OPENED.swap(0, std::sync::atomic::Ordering::Relaxed)
}

/// What a handle stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A level set read whole into a range of its own: the levels from
    /// `first` on, laid out from offset 0.
    Whole,
    /// A texture's in-place memory: every level at its place in the full
    /// layout, of which the levels from `first` on are resident.
    InPlace,
}

/// A range the title asks for (larp's `Range`).
#[derive(Clone, Copy, Debug)]
pub struct Range {
    pub kind: Kind,
    /// The title's texinfo (its address: a name for the diagnostics).
    pub texinfo: usize,
    /// The class's key (the class table entry's first qword).
    pub class: u64,
    /// The console description of the class's full texture.
    pub desc: [u32; 14],
    /// The first level the range holds once its reads have landed.
    pub first: u32,
    /// The bytes the title asked its allocator for.
    pub size: u64,
    /// The title's CPU reads this texture's finest level.
    pub cpu_read: bool,
    /// A whole range laid out as the description shifted to start at
    /// `first` (the title's cube view of a whole range).
    pub shifted: bool,
    /// What names its content but its first level, if known.
    pub content: Option<Content>,
}

impl Default for Range {
    fn default() -> Range {
        Range {
            kind: Kind::InPlace,
            texinfo: 0,
            class: 0,
            desc: [0; 14],
            first: 0,
            size: 0,
            cpu_read: false,
            shifted: false,
            content: None,
        }
    }
}

/// A mip texture's content but its first level: the hash of its mip file's
/// path and the texinfo's index in that file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Content {
    pub path: u32,
    pub index: u32,
}

/// Immutable identity of a file-backed texture across residency handles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TextureIdentity {
    content: Content,
    texinfo: std::num::NonZeroUsize,
    class: u64,
}

impl Range {
    pub(crate) fn texture_identity(self) -> Option<TextureIdentity> {
        Some(TextureIdentity {
            content: self.content?,
            texinfo: std::num::NonZeroUsize::new(self.texinfo)?,
            class: self.class,
        })
    }
}

/// Why a call did not apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Not a handle's shape, or never handed out.
    Unknown,
    /// Released.
    Stale,
    /// No change is open to read into.
    NoChange,
}

/// What the Metal side does next, in the order returned.
#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    /// Every byte of a buffer has landed: its bytes are the range's from
    /// `offset`, for the change `change` of `handle`. The bytes are handed
    /// over and the buffer is gone.
    Landed { handle: u64, change: u64, offset: u64, bytes: Vec<u8>, failed: bool },
    /// A change is complete: the handle shows its levels from `first` on.
    Complete { handle: u64, change: u64, first: u32 },
}

struct Change {
    id: u64,
    first: u32,
    open: u32,
    issued: bool,
}

struct Record {
    range: Range,
    shown: Option<u32>,
    changes: VecDeque<Change>,
    next_change: u64,
}

struct Buffer {
    handle: u64,
    change: u64,
    offset: u64,
    bytes: Box<[u8]>,
    /// Disjoint landed pieces, start to end; those that meet are joined.
    landed: BTreeMap<usize, usize>,
    covered: usize,
    failed: bool,
    /// Its handle was released: the bytes are kept until every byte has
    /// landed (a storage request may still be writing them), then dropped.
    orphan: bool,
}

struct Slot {
    generation: u16,
    record: Option<Record>,
}

/// The handles and their buffers.
#[derive(Default)]
pub struct Mips {
    slots: Vec<Slot>,
    free: VecDeque<u32>,
    /// By the address of their bytes.
    buffers: BTreeMap<usize, Buffer>,
}

impl Mips {
    fn record(&mut self, handle: u64) -> Result<&mut Record, Error> {
        let (index, generation) = parts(handle).ok_or(Error::Unknown)?;
        let slot = self.slots.get_mut(index as usize).ok_or(Error::Unknown)?;
        if generation == 0 {
            return Err(Error::Unknown);
        }
        if slot.generation != generation {
            return Err(Error::Stale);
        }
        slot.record.as_mut().ok_or(Error::Stale)
    }

    /// A handle for `range`, with its first change open until [`issued`].
    pub fn hand_out(&mut self, range: Range) -> u64 {
        let record = Record {
            range,
            shown: None,
            changes: VecDeque::from([Change { id: 0, first: range.first, open: 0, issued: false }]),
            next_change: 1,
        };
        let index = match self.free.pop_front() {
            Some(index) => index,
            None => {
                self.slots.push(Slot { generation: 0, record: None });
                (self.slots.len() - 1) as u32
            }
        };
        let slot = &mut self.slots[index as usize];
        slot.generation = slot.generation.wrapping_add(1).max(1);
        slot.record = Some(record);
        handle_of(index, slot.generation)
    }

    /// Opens a change of `handle` to the levels from `first` on.
    pub fn set_levels(&mut self, handle: u64, first: u32) -> Result<(), Error> {
        let r = self.record(handle)?;
        let id = r.next_change;
        r.next_change += 1;
        r.changes.push_back(Change { id, first, open: 0, issued: false });
        Ok(())
    }

    /// A buffer for a read of the range from `offset`, for the handle's last
    /// change, where the level set the read is for starts at `first`: one is
    /// opened for those levels when there is none open to read into (the
    /// newest was `issued` already), under `MIX_HAIR_FIX=1` ([`fix`]).
    ///
    /// The title reads a whole range grown to a finer level set into the range
    /// it already has (`tex_mip_commit_levels_q`, whole to whole) without
    /// opening a change for it. Its hand-out's change is complete and popped
    /// by then, so the read had no destination and landed nowhere: the range
    /// kept showing its coarser level set, and a hair card alpha-tested
    /// against it was drawn from an averaged level — bald where it stood
    /// close (7 December, `views_coarse`).
    pub fn read_into_set(&mut self, handle: u64, offset: u64, len: usize, first: u32) -> Result<*mut u8, Error> {
        if fix() && self.open_for_reads(handle, first)? {
            OPENED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        self.read_into(handle, offset, len)
    }

    /// Opens a change of `handle` to the levels from `first` on unless the
    /// newest one is still open to be read; whether it opened one.
    fn open_for_reads(&mut self, handle: u64, first: u32) -> Result<bool, Error> {
        let r = self.record(handle)?;
        if r.changes.back().is_some_and(|c| !c.issued) {
            return Ok(false);
        }
        let id = r.next_change;
        r.next_change += 1;
        r.changes.push_back(Change { id, first, open: 0, issued: false });
        Ok(true)
    }

    /// A buffer of `len` zeroed bytes for a read of the range from `offset`,
    /// for the handle's last change: where the read's destination goes.
    pub fn read_into(&mut self, handle: u64, offset: u64, len: usize) -> Result<*mut u8, Error> {
        let r = self.record(handle)?;
        let change = r.changes.back_mut().ok_or(Error::NoChange)?;
        change.open += 1;
        let id = change.id;
        let mut bytes = vec![0u8; len.max(1)].into_boxed_slice();
        let at = bytes.as_mut_ptr();
        self.buffers.insert(
            at as usize,
            Buffer { handle, change: id, offset, bytes, landed: BTreeMap::new(), covered: 0, failed: false, orphan: false },
        );
        Ok(at)
    }

    /// The buffer that holds `[at, at + len)`, if any: the start of its bytes.
    pub fn buffer_of(&self, at: usize, len: usize) -> Option<usize> {
        let (&start, b) = self.buffers.range(..=at).next_back()?;
        (at + len <= start + b.bytes.len()).then_some(start)
    }

    /// `[at, at + len)` of a buffer has landed (`ok`: its request
    /// succeeded). Returns what follows: the buffer's bytes when all have
    /// landed, then any change that is complete with it.
    pub fn landed(&mut self, at: usize, len: usize, ok: bool) -> Vec<Event> {
        let Some(start) = self.buffer_of(at, len) else {
            return Vec::new();
        };
        let b = self.buffers.get_mut(&start).expect("found");
        b.failed |= !ok;
        let (mut from, mut to) = (at - start, at - start + len);
        // Join every piece that meets [from, to).
        let meeting: Vec<(usize, usize)> = b
            .landed
            .range(..=to)
            .filter(|&(&s, &e)| e >= from && s <= to)
            .map(|(&s, &e)| (s, e))
            .collect();
        for (s, e) in meeting {
            b.landed.remove(&s);
            b.covered -= e - s;
            from = from.min(s);
            to = to.max(e);
        }
        b.landed.insert(from, to);
        b.covered += to - from;
        if b.covered < b.bytes.len() {
            return Vec::new();
        }
        let b = self.buffers.remove(&start).expect("found");
        if b.orphan {
            return Vec::new();
        }
        let mut events = vec![Event::Landed {
            handle: b.handle,
            change: b.change,
            offset: b.offset,
            bytes: b.bytes.into_vec(),
            failed: b.failed,
        }];
        if let Ok(r) = self.record(b.handle)
            && let Some(c) = r.changes.iter_mut().find(|c| c.id == b.change)
        {
            c.open -= 1;
        }
        events.extend(self.complete(b.handle));
        events
    }

    /// The change being read is issued: no more reads will be made for it.
    pub fn issued(&mut self, handle: u64) -> Result<Vec<Event>, Error> {
        let r = self.record(handle)?;
        if let Some(c) = r.changes.back_mut() {
            c.issued = true;
        }
        Ok(self.complete(handle))
    }

    /// The handle's changes that are complete, oldest first, each only
    /// after the one before it.
    fn complete(&mut self, handle: u64) -> Vec<Event> {
        let Ok(r) = self.record(handle) else {
            return Vec::new();
        };
        let mut events = Vec::new();
        while let Some(c) = r.changes.front() {
            if !(c.issued && c.open == 0) {
                break;
            }
            let c = r.changes.pop_front().expect("front");
            r.shown = Some(c.first);
            events.push(Event::Complete { handle, change: c.id, first: c.first });
        }
        events
    }

    /// Whether reads of the handle are still to land.
    pub fn reads_pending(&mut self, handle: u64) -> bool {
        self.record(handle).is_ok_and(|r| r.changes.iter().any(|c| c.open > 0))
    }

    /// The first level the handle shows, once a change is complete.
    pub fn shown(&mut self, handle: u64) -> Option<u32> {
        self.record(handle).ok().and_then(|r| r.shown)
    }

    /// The range the handle was handed out for.
    pub fn range(&mut self, handle: u64) -> Option<Range> {
        self.record(handle).ok().map(|r| r.range)
    }

    /// The handle goes; its buffers' bytes are dropped once they have
    /// landed, as a storage request may still be writing them.
    pub fn release(&mut self, handle: u64) -> Result<(), Error> {
        let (index, _) = parts(handle).ok_or(Error::Unknown)?;
        self.record(handle)?;
        self.slots[index as usize].record = None;
        self.free.push_back(index);
        for b in self.buffers.values_mut().filter(|b| b.handle == handle) {
            b.orphan = true;
        }
        Ok(())
    }

    /// Buffers not yet complete.
    pub fn open_buffers(&self) -> usize {
        self.buffers.len()
    }
}

/// The levels a change of a handle adds to its texture: `[from, to)`, the
/// levels from the change's `first` up to the finest level `loaded_from` the
/// texture holds yet (a chain's own length where it holds none). None where
/// the change brings no level finer than those: the title's range keeps what
/// it had.
///
/// This is what lets a handle's texture be made once and be filled in place:
/// the levels of a chain arrive coarsest first, so each change contributes the
/// part of the range from its first up to the level the one before it brought,
/// and no level is uploaded twice.
pub fn levels_to_upload(first: u32, loaded_from: u32) -> Option<(u32, u32)> {
    (first < loaded_from).then_some((first, loaded_from))
}

/// The finest title level a handle's texture is allocated from when a change
/// brings the levels from `first` on: the levels it brings, and while `cap`
/// bytes allow, levels finer than them (headroom) so a later change that
/// brings a finer level fills this texture instead of making another one.
/// `level_bytes` is the bytes of one title level (every slice).
///
/// `cap` is the most the texture may hold. Level sizes fall by four per level,
/// so one level of headroom costs about four times the levels under it: `cap`
/// 0 asks for none, and only a cap that covers the whole chain allocates it.
/// Stops at the first finer level that does not fit, so a level deeper than
/// `first` is never allocated without the ones between.
pub fn chain_floor(first: u32, mips: u32, cap: u64, level_bytes: impl Fn(u32) -> u64) -> u32 {
    if mips == 0 {
        return 0;
    }
    let mut from = first.min(mips - 1);
    let mut bytes: u64 = (from..mips).map(&level_bytes).sum();
    while from > 0 {
        let finer = level_bytes(from - 1);
        if bytes.saturating_add(finer) > cap {
            break;
        }
        bytes += finer;
        from -= 1;
    }
    from
}

/// The texture's own levels for the title levels `[from, to)` a change adds,
/// in a texture whose level 0 is title level `first_mip`.
pub fn own_levels(from: u32, to: u32, first_mip: u32) -> (u32, u32) {
    (from.saturating_sub(first_mip), to.saturating_sub(first_mip))
}

/// The levels `[start, start + count)` of a copy that a view of title levels
/// `[level, level + levels)` shows, where the copy's level 0 is title level
/// `first_mip` and it holds nothing finer than title level `loaded_from`.
///
/// A view of levels the copy holds none of starts at the finest one it does
/// (so LOD 0 reads texels rather than none): the tail of a low-detail copy
/// (`first_mip`), or the levels that have arrived into a handle's
/// whole-chain texture (`loaded_from`, whose level 0 is title level 0).
pub fn view_levels(level: u32, levels: u32, first_mip: u32, loaded_from: u32, mips: u32) -> (u32, u32) {
    if (first_mip == 0 && loaded_from == 0) || mips == 0 {
        return (level, levels.max(1));
    }
    let start = level
        .saturating_sub(first_mip)
        .max(first_mip.max(loaded_from).saturating_sub(first_mip))
        .min(mips - 1);
    let end = level
        .saturating_add(levels.max(1))
        .saturating_sub(first_mip)
        .max(start + 1)
        .min(mips);
    (start, end - start)
}

/// The most changes one refresh takes off the ready list when the burst fix
/// is on (`MIX_LARP_BURST_FIX`): a scene's stream-in completes a whole
/// texture set between two refreshes (15,641 handles inside one 5 s report in
/// `c5-warm`, 41,053 in `c5-a`), and every one of those is a Metal texture
/// made and a level set detiled inside one hold of the layer's own lock.
pub const BURST_CHANGES: usize = 1024;

/// A completed change waiting for its refresh: the handle, and the first
/// title level it brings (the `Change` above is the open one).
pub type Completed = (u64, u32);

/// The last completed change of each handle, in the order the handles last
/// completed, and how many changes an earlier one of the same handle
/// superseded.
///
/// One pass from the end of the list: a handle completed twice keeps its last
/// change, in the place that completion had. The scan this replaces asked
/// `position` and then `remove`d for every change, which is quadratic in the
/// ready list -- 122M comparisons for the 15,641 changes of a scene's burst,
/// under the lock every view of a handle takes.
pub fn latest_changes(ready: &[Completed]) -> (Vec<Completed>, u64) {
    let mut seen: std::collections::HashSet<u64> = std::collections::HashSet::with_capacity(ready.len());
    let mut latest: Vec<Completed> = Vec::with_capacity(ready.len());
    let mut superseded = 0u64;
    for &(handle, first) in ready.iter().rev() {
        if seen.insert(handle) {
            latest.push((handle, first));
        } else {
            superseded += 1;
        }
    }
    latest.reverse();
    (latest, superseded)
}

/// The changes one refresh takes (`BURST_CHANGES`) and the ones that wait for
/// the next, both in completion order.
pub fn take_changes(mut latest: Vec<Completed>, most: usize) -> (Vec<Completed>, Vec<Completed>) {
    if latest.len() <= most {
        return (latest, Vec::new());
    }
    let rest = latest.split_off(most);
    (latest, rest)
}

/// The handle a releasing texture named, if it named a **loaded** one: the
/// texture's memory field (`memory`), else its resource object's address
/// (`address`, 0 when the field already named the handle).
///
/// A loaded handle is handed out for one texture placed whole in title memory,
/// so that texture's `tex_release` is the end of it: either field may hold the
/// handle (the title keeps the field, and the handle it was placed at is the
/// resource object's address when the field went back to the title's own
/// memory), so both are asked, the field first. `loaded` says which handles are
/// loaded ones: a streamed handle's release is the title's mip drop path, and a
/// releasing texture never names one of its streamed ranges.
///
/// Pure, so the rule has a test without a device.
pub fn named_loaded_handle(memory: u64, address: u64, loaded: impl Fn(u64) -> bool) -> Option<u64> {
    [memory, address].into_iter().find(|handle| *handle != 0 && loaded(*handle))
}

#[cfg(test)]
mod bursts {
    use super::*;

    /// The ready list a scene's stream-in leaves: `n` handles, each completed
    /// once, in the order they completed.
    fn a_burst(n: u64) -> Vec<Completed> {
        (0..n).map(|i| (HANDLE | i, 0)).collect()
    }

    /// A handle completed twice keeps its last change only.
    #[test]
    fn a_handle_completed_twice_keeps_its_last_change_where_it_completed() {
        let ready = vec![(1, 0), (2, 0), (1, 4), (3, 0), (2, 7)];
        let (latest, superseded) = latest_changes(&ready);
        assert_eq!(latest, vec![(1, 4), (3, 0), (2, 7)], "last change of each, at its last place");
        assert_eq!(superseded, 2);
        let (taken, rest) = take_changes(latest, 2);
        assert_eq!(taken, vec![(1, 4), (3, 0)], "the bound takes from the front");
        assert_eq!(rest, vec![(2, 7)], "the rest waits for the next refresh");
    }

    /// The burst the two frozen runs had, the pass a refresh runs under the
    /// lock on it: 40,000 completed changes, which the scan this replaces made
    /// quadratic (840M comparisons) and one hold of the lock of.
    #[test]
    fn a_scenes_burst_of_changes_is_one_pass_and_a_bounded_take() {
        let ready = a_burst(40_000);
        let started = std::time::Instant::now();
        let (latest, superseded) = latest_changes(&ready);
        let (taken, rest) = take_changes(latest, BURST_CHANGES);
        let took = started.elapsed();
        assert_eq!(superseded, 0, "no handle completed twice");
        assert_eq!(taken.len(), BURST_CHANGES, "one refresh takes the bound");
        assert_eq!(rest.len(), 40_000 - BURST_CHANGES, "the rest waits");
        assert!(took < std::time::Duration::from_millis(100), "the pass took {took:?} over 40,000 changes");
        // The backlog works off a bound at a time, in order.
        let mut rest = rest;
        let mut refreshes = 1;
        while !rest.is_empty() {
            let (_, next) = take_changes(rest, BURST_CHANGES);
            rest = next;
            refreshes += 1;
        }
        assert_eq!(refreshes, 40, "40,000 changes at 1,024 a refresh");
    }
}

#[cfg(test)]
mod levels {
    use super::*;

    /// What a change adds to a handle's whole-chain texture: the levels from
    /// its first up to the finest one the texture holds.
    #[test]
    fn a_change_adds_the_levels_its_texture_lacks() {
        // The first change of a handle brings the coarsest levels only.
        assert_eq!(levels_to_upload(3, 6), Some((3, 6)), "its first change brings its own");
        // A change that brings one level finer.
        assert_eq!(levels_to_upload(2, 3), Some((2, 3)));
        // The finest change: level 0.
        assert_eq!(levels_to_upload(0, 1), Some((0, 1)));
        // A change that brings nothing finer than the texture holds.
        assert_eq!(levels_to_upload(2, 2), None);
        assert_eq!(levels_to_upload(4, 2), None);
    }

    /// The levels of a chain are each uploaded once, in the order the title
    /// streams them (coarsest first), and the texture ends up holding all.
    #[test]
    fn every_level_of_a_chain_is_added_once() {
        let mut loaded = 6;
        let mut added = Vec::new();
        for first in [3, 2, 0] {
            if let Some((from, to)) = levels_to_upload(first, loaded) {
                added.extend(from..to);
                loaded = loaded.min(first);
            }
        }
        assert_eq!(added, vec![3, 4, 5, 2, 0, 1], "each level once, none twice");
        assert_eq!(loaded, 0, "the whole chain is in the one texture");
    }

    #[test]
    fn a_views_levels_start_at_the_finest_level_a_handle_texture_holds() {
        // A handle's whole chain: levels 2.. added so far, 6 in the chain.
        assert_eq!(view_levels(0, 1, 0, 2, 6), (2, 1), "a view of level 0 reads level 2");
        assert_eq!(view_levels(0, 6, 0, 2, 6), (2, 4), "a view of the chain keeps its tail");
        assert_eq!(view_levels(3, 2, 0, 2, 6), (3, 2), "a level it holds is its own level");
        assert_eq!(view_levels(5, 3, 0, 2, 6), (5, 1), "and stops at the last");
        // Once level 0 arrives, every level is its own.
        assert_eq!(view_levels(0, 6, 0, 0, 6), (0, 6));
        assert_eq!(view_levels(2, 3, 0, 0, 6), (2, 3));
        // A low-detail copy (first_mip > 0) reads as it did: views shift onto
        // the tail it keeps, and never past it.
        assert_eq!(view_levels(0, 1, 2, 0, 2), (0, 1));
        assert_eq!(view_levels(1, 3, 2, 0, 2), (0, 2));
        assert_eq!(view_levels(2, 1, 2, 0, 2), (0, 1));
        assert_eq!(view_levels(3, 1, 2, 0, 2), (1, 1));
        assert_eq!(view_levels(0, 1, 0, 0, 0), (0, 1), "a texture with no levels");
    }

    /// A chain's level sizes: level 0 is 1 MiB, each finer level a quarter, 11
    /// levels (1.33 MiB in all).
    fn chain(level: u32) -> u64 {
        1 << 20 >> (2 * level)
    }

    /// No cap allocates exactly the levels the change brings: v1's whole-chain
    /// allocation is what cost 8.7 GiB, and almost no handle ever fills it.
    #[test]
    fn no_headroom_allocates_the_levels_the_change_brings() {
        for first in 0..8 {
            assert_eq!(chain_floor(first, 11, 0, chain), first, "first {first}");
        }
        // A cap smaller than the next finer level changes nothing.
        assert_eq!(chain_floor(3, 11, 1, chain), 3, "no room for level 2");
    }

    /// The cap buys headroom, and one level of headroom is the levels under it
    /// four times over: levels 3.. hold 21.3 KiB, level 2 adds 64 KiB.
    #[test]
    fn a_cap_buys_headroom_one_level_at_a_time() {
        assert_eq!(chain_floor(3, 11, 21_845, chain), 3, "exactly the levels it brings");
        assert_eq!(chain_floor(3, 11, 21_846, chain), 3, "one byte short of level 2");
        assert_eq!(chain_floor(3, 11, 87_381, chain), 2, "level 2 fits");
        assert_eq!(chain_floor(3, 11, 87_380, chain), 3, "and not one byte less");
        assert_eq!(chain_floor(3, 11, 349_525, chain), 1, "level 1 fits");
        assert_eq!(chain_floor(3, 11, 1_398_101, chain), 0, "the whole chain fits");
        assert_eq!(chain_floor(0, 11, 1_398_101, chain), 0, "level 0 is the finest");
    }

    /// It stops at the first finer level that does not fit, so a texture never
    /// holds a level without the ones between it and the levels loaded.
    #[test]
    fn it_stops_at_the_first_level_that_does_not_fit() {
        // Level 2 priced at 1 GiB: the walk stops there even though level 1
        // would fit under the cap on its own.
        let odd = |level: u32| if level == 2 { 1 << 30 } else { chain(level) };
        assert_eq!(chain_floor(3, 11, 512 << 10, odd), 3, "stopped before level 2");
    }

    /// A change's levels are the texture's own only less the level its 0 is.
    #[test]
    fn a_changes_levels_are_the_textures_own_less_its_first() {
        // The whole chain: the texture's level 0 is title level 0.
        assert_eq!(own_levels(3, 6, 0), (3, 6));
        // Allocated from level 2: title level 3 is the texture's level 1.
        assert_eq!(own_levels(3, 6, 2), (1, 4));
        assert_eq!(own_levels(2, 6, 2), (0, 4), "the change starts at its first");
    }

    /// The bookkeeping a run makes: a handle's changes, a cap, and what each
    /// one allocates, uploads and (only when it must) remakes.
    #[test]
    fn a_capped_handle_grows_only_when_a_finer_level_arrives() {
        // (first, cap) -> (level the texture is made from, remake?)
        let walk = |cap: u64| {
            let mut floor: Option<u32> = None;
            let mut loaded = 6u32;
            let mut out = Vec::new();
            for first in [3u32, 2, 0] {
                let Some(from) = floor else {
                    let from = chain_floor(first, 6, cap, chain);
                    floor = Some(from);
                    loaded = first;
                    out.push((first, from, own_levels(first, 6, from), false));
                    continue;
                };
                if from <= first {
                    // Fills in place: the levels from its first up to loaded.
                    let levels = levels_to_upload(first, loaded)
                        .map(|(f, t)| own_levels(f, t, from));
                    loaded = loaded.min(first);
                    out.push((first, from, levels.unwrap_or((0, 0)), false));
                } else {
                    let from = chain_floor(first, 6, cap, chain);
                    floor = Some(from);
                    loaded = first;
                    out.push((first, from, own_levels(first, 6, from), true));
                }
            }
            out
        };
        // No cap: every change finer than the levels loaded remakes, and each
        // texture holds exactly what arrived.
        assert_eq!(
            walk(0),
            vec![(3, 3, (0, 3), false), (2, 2, (0, 4), true), (0, 0, (0, 6), true)]
        );
        // The whole chain: made once at level 0 and filled in place after.
        assert_eq!(
            walk(u64::MAX),
            vec![(3, 0, (3, 6), false), (2, 0, (2, 3), false), (0, 0, (0, 2), false)]
        );
    }

    /// A change at or past the last level, and a texture with no levels.
    #[test]
    fn its_bounds() {
        assert_eq!(chain_floor(11, 11, 0, chain), 10, "never past the last level");
        assert_eq!(chain_floor(9, 11, 0, chain), 9);
        assert_eq!(chain_floor(3, 0, 0, chain), 0, "no levels at all");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(first: u32) -> Range {
        Range { kind: Kind::InPlace, first, size: 4096, ..Range::default() }
    }

    #[test]
    fn handles_have_the_bit_and_a_released_one_is_stale() {
        let mut m = Mips::default();
        let a = m.hand_out(range(2));
        assert!(is_handle(a));
        assert!(!is_handle(0x1_2345_6000));
        m.release(a).expect("released");
        assert_eq!(m.set_levels(a, 1), Err(Error::Stale));
        let b = m.hand_out(range(0));
        assert_ne!(a, b, "the slot's generation moved on");
        assert_eq!(m.set_levels(0x1234, 1), Err(Error::Unknown));
    }

    /// A releasing texture names a loaded handle whatever field holds it, the
    /// field the title kept first, and names nothing where neither is one: the
    /// handle that goes with it is the one its memory was placed at.
    #[test]
    fn a_releasing_texture_names_the_loaded_handle_it_was_placed_at() {
        let loaded = |h: u64| h == 7 || h == 9;
        assert_eq!(named_loaded_handle(7, 0, loaded), Some(7), "the field the title's texture kept");
        assert_eq!(named_loaded_handle(7, 9, loaded), Some(7), "the field first");
        assert_eq!(
            named_loaded_handle(0x1_0000_0000, 9, loaded),
            Some(9),
            "the resource object's address, where the field went back to the title's memory"
        );
        assert_eq!(named_loaded_handle(0x1_0000_0000, 0x2_0000_0000, loaded), None, "a texture of no loaded handle's");
        assert_eq!(named_loaded_handle(0, 0, loaded), None, "no memory, no resource object");
    }

    /// A streamed handle is never one this path names: its release is the
    /// title's own mip drop, and a texture's release names the handle it was
    /// placed at, not the streamed ranges that texture never held.
    #[test]
    fn a_streamed_handle_is_not_one_a_releasing_texture_takes() {
        let mut m = Mips::default();
        let streamed = m.hand_out(range(3));
        assert!(is_handle(streamed), "it looks like a handle ...");
        let loaded = |_: u64| false;
        assert_eq!(named_loaded_handle(streamed, streamed, loaded), None, "... and is not a loaded one");
        // The loaded set the port keeps is what decides, so a streamed handle
        // that no loaded handle's set holds is named by nothing.
        let is_loaded = |h: u64| h == HANDLE | 0x2A;
        assert_eq!(named_loaded_handle(streamed, 0, is_loaded), None);
        assert_eq!(named_loaded_handle(HANDLE | 0x2A, 0, is_loaded), Some(HANDLE | 0x2A));
    }

    /// `MIX_HAIR_FIX=1`: a read made after the change it belongs to has
    /// completed opens one and the level set refines. Without it the read has
    /// no destination, lands nowhere, and the handle keeps its coarser set.
    #[test]
    fn a_read_after_its_change_completed_opens_the_change_that_refines_the_set() {
        // SAFETY: set before the switch is read; no other test reads it.
        unsafe { std::env::set_var("MIX_HAIR_FIX", "1") };
        assert!(fix());
        let mut m = Mips::default();
        let h = m.hand_out(range(4));
        // The hand-out's own change is open: the read goes into it, and
        // nothing is opened over it.
        let at = m.read_into_set(h, 0, 16, 4).expect("the hand-out's change") as usize;
        assert_eq!(take_reads_opened(), 0, "nothing opened over an open change");
        m.landed(at, 16, true);
        m.issued(h).expect("issued");
        assert_eq!(m.shown(h), Some(4));
        // The range grown to the levels from 1 on: its change is complete, so
        // the read opens the one it needs and those levels land.
        let at = m.read_into_set(h, 0, 16, 1).expect("the growth's change") as usize;
        assert_eq!(take_reads_opened(), 1);
        m.landed(at, 16, true);
        assert_eq!(m.issued(h).expect("issued"), vec![Event::Complete { handle: h, change: 1, first: 1 }]);
        assert_eq!(m.shown(h), Some(1), "the finer set is the one it shows now");
    }

    /// The plain [`Mips::read_into`] has no destination once the newest change
    /// is `issued`: what `read_for` handed the title before the switch, and
    /// what left a range on its coarser level set for a whole run.
    #[test]
    fn a_read_with_no_change_open_lands_nowhere() {
        let mut m = Mips::default();
        let h = m.hand_out(range(4));
        m.issued(h).expect("issued");
        assert_eq!(m.read_into(h, 0, 16), Err(Error::NoChange));
        assert_eq!(m.shown(h), Some(4), "the coarser set it was handed out for");
    }

    #[test]
    fn a_buffer_lands_once_every_byte_has_and_overlaps_count_once() {
        let mut m = Mips::default();
        let h = m.hand_out(range(1));
        let at = m.read_into(h, 64, 100).expect("buffer") as usize;
        // SAFETY: the buffer's own bytes, as a storage request writes them.
        unsafe { at.cast_mut_ptr().add(10).write(7) };
        assert!(m.landed(at, 40, true).is_empty());
        assert!(m.landed(at + 30, 40, true).is_empty(), "overlap counted once");
        assert!(m.landed(at, 70, true).is_empty(), "said twice counts once");
        let events = m.landed(at + 70, 30, true);
        let Event::Landed { offset, ref bytes, failed, .. } = events[0] else { panic!("landed first") };
        assert_eq!((offset, bytes.len(), bytes[10], failed), (64, 100, 7, false));
        assert_eq!(events.len(), 1, "not issued yet: no completion");
        assert_eq!(m.open_buffers(), 0);
        assert_eq!(m.issued(h).expect("issued"), vec![Event::Complete { handle: h, change: 0, first: 1 }]);
        assert_eq!(m.shown(h), Some(1));
    }

    #[test]
    fn changes_complete_in_order_even_when_a_later_one_lands_first() {
        let mut m = Mips::default();
        let h = m.hand_out(range(3));
        let first = m.read_into(h, 0, 16).expect("buffer") as usize;
        m.issued(h).expect("issued");
        m.set_levels(h, 1).expect("opened");
        let second = m.read_into(h, 16, 16).expect("buffer") as usize;
        m.issued(h).expect("issued");
        let events = m.landed(second, 16, true);
        assert_eq!(events.len(), 1, "the later change waits for the earlier");
        assert!(m.reads_pending(h));
        let events = m.landed(first, 16, true);
        let completes: Vec<_> = events.iter().filter(|e| matches!(e, Event::Complete { .. })).collect();
        assert_eq!(
            completes,
            vec![
                &Event::Complete { handle: h, change: 0, first: 3 },
                &Event::Complete { handle: h, change: 1, first: 1 }
            ]
        );
        assert_eq!(m.shown(h), Some(1));
        assert!(!m.reads_pending(h));
    }

    #[test]
    fn a_failed_request_is_said_and_a_released_handles_buffers_go() {
        let mut m = Mips::default();
        let h = m.hand_out(range(0));
        let at = m.read_into(h, 0, 8).expect("buffer") as usize;
        let events = m.landed(at, 8, false);
        assert!(matches!(events[0], Event::Landed { failed: true, .. }));
        let h2 = m.hand_out(range(0));
        let at2 = m.read_into(h2, 0, 8).expect("buffer") as usize;
        m.release(h2).expect("released");
        assert_eq!(m.open_buffers(), 1, "kept while a request may write it");
        assert!(m.landed(at2, 8, true).is_empty(), "its bytes are dropped, unsaid");
        assert_eq!(m.open_buffers(), 0);
    }

    trait Ptr {
        fn cast_mut_ptr(self) -> *mut u8;
    }
    impl Ptr for usize {
        fn cast_mut_ptr(self) -> *mut u8 {
            self as *mut u8
        }
    }
}
