//! `VICTORY_METAL_TEXTURE_VIEWED_MIPS=1` (nothing without it): a sampled copy
//! holds only the mips its views can sample, from the moment it is made.
//!
//! Run h6's census at the bank: about 14,500 copies held 4.0 of the cache's
//! 5.8 GiB in mips finer than any of their views names. The title streams a
//! texture's mips in from the coarse end and writes a view from the finest
//! mip it has loaded (most detailed mip 3, later 2, ...), so the finer ones
//! are memory no shader can reach. `VICTORY_METAL_TEXTURE_MIP_SWAP=1` gave
//! them back afterwards, a copy taken out and made again at a time; here a
//! copy never has them.
//!
//! Made: the slot being resolved passes its view's most detailed mip down to
//! the copy's making ([`with_view`], [`first_for_make`]), and the Metal
//! texture is created that much smaller (`make_with_mip_policy`: base size
//! shifted, fewer levels), so both the allocation and the cap's count shrink.
//! A copy made by anything else than a slot (a copy's source or destination,
//! a GPU compression's) has no view to go by and is made whole, as today.
//!
//! Brought up: when a view later names a finer mip than the copy holds, the
//! slot keeps the copy it has (the view is cut to its mips, as a low-detail
//! copy's always was) and the copy is queued ([`want`]). [`step`], once per
//! submission before the frame's uploads, makes the larger copy beside the
//! old one and hands it to the frame's uploads; when the GPU has run them it
//! puts the new copy in the old one's place in the cache and has every slot
//! that names the old one resolved again from its own record, without the
//! stand-in between (`descriptor::metal::requeue_texture`). The old copy goes
//! when no slot holds it. No frame draws a stand-in or a half-uploaded copy.
//!
//! What is not done: the old copy's levels are not copied GPU-side into the
//! new one. A step adds one finer mip, which is four times all the coarser
//! ones together, so the copy would save a quarter of the upload at most,
//! and it would need the old copy's upload state (page and subresource
//! hashes, the write watch's marks taken since) carried over exactly; a
//! mistake there is a stale mip nothing notices. The new copy is uploaded as
//! any new copy is.

use std::cell::Cell;
use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use super::{MetalTexture, TEXTURES, TexKey, gputrace, make_with_mip_policy, retire_remade, tex_key, unreserve};
use crate::resource::ResourceDesc;

/// New copies a step may start, and their bytes together: each is a detile
/// and an upload in that frame.
const BUILDS_PER_STEP: usize = 16;
const BUILD_BYTES_PER_STEP: u64 = 64 << 20;
/// Frames a new copy may wait for its first upload before it is given up.
const BUILD_FRAMES: u64 = 120;
/// Frames the old copy's slots have to be resolved again before those left
/// are stripped to their stand-in (a slot whose record is no longer mapped).
const MOVE_FRAMES: u64 = 2;
/// Frames after a recording made a copy whole before the old copy's slots
/// are told: the new one's content is put there by that recording's own
/// list (title memory uploaded, or the old copy's levels copied), and a slot
/// that named it before the list ran would show it empty.
const TOLD_FRAMES: u64 = 2;

pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("VICTORY_METAL_TEXTURE_VIEWED_MIPS");
        if on {
            tracing::info!(
                "VICTORY_METAL_TEXTURE_VIEWED_MIPS=1: a copy is made from the finest mip its view names and brought up in place when a view names a finer one (with VICTORY_METAL_TEXTURE_MIP_SWAP's sweep)"
            );
        }
        on
    })
}

thread_local! {
    /// The most detailed mip of the view whose slot this thread resolves
    /// (`u32::MAX`: no slot, the copy is asked for by something else).
    static VIEW: Cell<u32> = const { Cell::new(u32::MAX) };
    /// The mip [`step`] makes a copy from, and whether a draw sampled the
    /// copy it replaces.
    static FORCED: Cell<Option<(u32, bool)>> = const { Cell::new(None) };
}

/// Runs `f` (the lookup that may make a slot's copy) knowing the slot's view
/// starts at title mip `level`.
pub(crate) fn with_view<R>(level: u32, f: impl FnOnce() -> R) -> R {
    if !on() {
        return f();
    }
    let before = VIEW.with(|c| c.replace(level));
    let r = f();
    VIEW.with(|c| c.set(before));
    r
}

/// For a copy being made: the mip [`step`] wants it made from (and nothing
/// else will do), else the mip the slot's view starts at, if a slot asks.
pub(super) fn first_for_make() -> (Option<(u32, bool)>, Option<u32>) {
    if !on() {
        return (None, None);
    }
    let forced = FORCED.with(|c| c.get());
    let view = VIEW.with(|c| c.get());
    (forced, (forced.is_none() && view != u32::MAX).then_some(view))
}

/// Copies made since the start by the title mip they start at (0, 1, 2, 3
/// and coarser), and those of the first that no view was known for.
static MADE: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
/// Copies brought up in place, bytes they added, nanoseconds spent making
/// and switching them (their uploads are the frame's own), slots that had to
/// take the stand-in, larger copies the cap had no room for (asked again by
/// the sweep), new copies given up, and copies cut down in place.
static RAISED: AtomicU64 = AtomicU64::new(0);
static RAISED_BYTES: AtomicU64 = AtomicU64::new(0);
static SPENT_NS: AtomicU64 = AtomicU64::new(0);
static BLINKED: AtomicU64 = AtomicU64::new(0);
static NO_ROOM: AtomicU64 = AtomicU64::new(0);
static GIVEN_UP: AtomicU64 = AtomicU64::new(0);
static CUT: AtomicU64 = AtomicU64::new(0);
/// New copies given up because no upload of theirs came about.
static NO_UPLOAD: AtomicU64 = AtomicU64::new(0);
/// GPU work on copies: copies made whole though a view named a coarser mip
/// (their key had been a GPU operation's end), copies made whole before a
/// GPU operation was recorded, those of them whose content the GPU carried
/// over, GPU operations that named a level the copy did not hold, and copies
/// that could not be made whole (no room, or GPU-written under a view).
static GPU_STICKY: AtomicU64 = AtomicU64::new(0);
static GPU_WHOLE: AtomicU64 = AtomicU64::new(0);
static GPU_CARRIED: AtomicU64 = AtomicU64::new(0);
static GPU_LACKING: AtomicU64 = AtomicU64::new(0);
static GPU_REFUSED: AtomicU64 = AtomicU64::new(0);

/// A sampled copy was made from title mip `first`; `known`: a view said so.
pub(super) fn made(first: u32, known: bool) {
    if !on() {
        return;
    }
    MADE[first.min(3) as usize].fetch_add(1, Ordering::Relaxed);
    if !known {
        MADE[4].fetch_add(1, Ordering::Relaxed);
    }
}

/// For the frame summary's `tex_viewed_made`: copies made since the start
/// that start at title mip 0, 1, 2, 3 or coarser, and how many of the first
/// were made whole because no view was known when they were made.
pub(crate) fn made_counts() -> [u64; 5] {
    std::array::from_fn(|i| MADE[i].load(Ordering::Relaxed))
}

/// For the frame summary's `tex_viewed_raise`, since the start: copies
/// brought up in place, MiB they added, milliseconds spent on them outside
/// the uploads, slots that took the stand-in after all, larger copies the
/// cap had no room for when asked, new copies given up before the switch
/// (the old copy had left the cache or the GPU had written it meanwhile),
/// copies cut down in place, copies in the works now, and new copies given
/// up because they saw no upload, and those of the first brought up at once
/// when the view was written ([`raise_now`]).
pub(crate) fn raise_counts() -> [u64; 10] {
    let now = {
        let st = STATE.lock().unwrap_or_else(|e| e.into_inner());
        (st.queue.len() + st.builds.len() + st.moving.len()) as u64
    };
    [
        RAISED.load(Ordering::Relaxed),
        RAISED_BYTES.load(Ordering::Relaxed) >> 20,
        SPENT_NS.load(Ordering::Relaxed) / 1_000_000,
        BLINKED.load(Ordering::Relaxed),
        NO_ROOM.load(Ordering::Relaxed),
        GIVEN_UP.load(Ordering::Relaxed),
        CUT.load(Ordering::Relaxed),
        now,
        NO_UPLOAD.load(Ordering::Relaxed),
        RAISED_NOW.load(Ordering::Relaxed),
    ]
}

struct Build {
    old: Arc<MetalTexture>,
    new: Arc<MetalTexture>,
    /// The frame it was made in, then the submissions its upload is among
    /// (0 until the upload was seen done on the CPU).
    frame: u64,
    token: u64,
}

#[derive(Default)]
struct State {
    /// Copies to be made again in place, and whether fewer mips may be the
    /// result (a trim; else only more).
    queue: VecDeque<(Arc<MetalTexture>, bool)>,
    /// The copies queued or being replaced, by address: none twice.
    busy: Option<HashSet<usize>>,
    builds: Vec<Build>,
    /// Replaced copies some slot still holds, since which frame, and whether
    /// their slots were told to be resolved again.
    moving: Vec<(Arc<MetalTexture>, u64, bool)>,
    /// Keys whose copy a GPU operation read or wrote: made whole from then
    /// on, whatever mip a view names.
    gpu_keys: Option<HashSet<TexKey>>,
}

static STATE: Mutex<State> =
    Mutex::new(State { queue: VecDeque::new(), busy: None, builds: Vec::new(), moving: Vec::new(), gpu_keys: None });
/// Whether [`step`] has anything to look at.
static WORK: AtomicBool = AtomicBool::new(false);

/// A view names a finer mip than `t` holds: `t` is brought up in place.
pub(super) fn want(t: &Arc<MetalTexture>) {
    queue(t, false);
}

/// Queues `t` to be made again in place from the finest mip its views name;
/// `trim`: also when that is coarser than what it holds.
pub(super) fn queue(t: &Arc<MetalTexture>, trim: bool) {
    if !on() || t.target || t.made_desc.is_none() {
        return;
    }
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if st.busy.get_or_insert_with(HashSet::new).insert(Arc::as_ptr(t) as usize) {
        st.queue.push_back((t.clone(), trim));
        WORK.store(true, Ordering::Release);
    }
}

/// Whether `t` is queued to be replaced, being replaced, or a replacement
/// not switched in yet (for the trace).
pub(super) fn in_works(t: &MetalTexture) -> bool {
    if !on() || !WORK.load(Ordering::Acquire) {
        return false;
    }
    let p = t as *const MetalTexture as usize;
    let st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    st.busy.as_ref().is_some_and(|b| b.contains(&p)) || st.builds.iter().any(|b| Arc::as_ptr(&b.new) as usize == p)
}

/// Copies replaced at once by [`raise_now`].
static RAISED_NOW: AtomicU64 = AtomicU64::new(0);

/// The slot being resolved names title mip `level`, finer than `t` holds:
/// the larger copy, now in `t`'s place in the cache, for this slot. Its
/// first upload comes with the next submission's, as any new copy's does,
/// so the view never shows fewer mips than it names: a shader that loads
/// texels by coordinate or asks the view's size (a composition, a
/// compression: run once, their result kept) would read outside the smaller
/// level and keep what it read. Until run h11 the slot kept the old copy for
/// the frames [`step`] took. The other slots that name `t` named no finer
/// mip than it holds; they keep it until a later step moves them.
/// None: `t` holds the mip, or cannot be replaced (GPU-written; no room:
/// then [`want`] asks [`step`], as before).
pub(crate) fn raise_now(t: &Arc<MetalTexture>, level: u32) -> Option<Arc<MetalTexture>> {
    if !on() || t.target || t.first_mip == 0 || level >= t.first_mip || t.gpu_written.load(Ordering::Relaxed) {
        return None;
    }
    let desc = t.made_desc?;
    let key = tex_key(t.memory, &desc, false)?;
    let viewed = t.min_viewed_mip.load(Ordering::Acquire);
    let first = level.min(u32::from(viewed));
    FORCED.with(|c| c.set(Some((first, t.needed.load(Ordering::Relaxed)))));
    let made = make_with_mip_policy(t.memory, &desc, t.usage, false, false);
    FORCED.with(|c| c.set(None));
    let Some(made) = made else {
        NO_ROOM.fetch_add(1, Ordering::Relaxed);
        gputrace::ev(t, "raise-refused", format_args!("no room for a copy from mip {first} when a view named mip {level}"));
        return None;
    };
    if made.first_mip > level {
        unreserve(&made);
        return None;
    }
    let new = Arc::new(made);
    {
        let mut map = TEXTURES.write().unwrap_or_else(|e| e.into_inner());
        let now = map.as_ref().and_then(|m| m.get(&key)).cloned();
        match now {
            Some(now) if Arc::ptr_eq(&now, t) && !t.gpu_written.load(Ordering::Acquire) => {
                map.as_mut()?.insert(key, new.clone());
                unreserve(t);
            }
            // Another thread was first, or the GPU wrote it meanwhile.
            other => {
                unreserve(&new);
                return other.filter(|o| !Arc::ptr_eq(o, t) && o.first_mip <= level);
            }
        }
    }
    new.min_viewed_mip.store(viewed, Ordering::Release);
    new.needed.store(t.needed.load(Ordering::Relaxed), Ordering::Relaxed);
    RAISED.fetch_add(1, Ordering::Relaxed);
    RAISED_NOW.fetch_add(1, Ordering::Relaxed);
    RAISED_BYTES.fetch_add(new.est_bytes.saturating_sub(t.est_bytes), Ordering::Relaxed);
    gputrace::ev(&new, "raise-now", format_args!("a view named mip {level}: took the place of obj={:#x} (first_mip {})", t.handle, t.first_mip));
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    st.moving.push((t.clone(), crate::frame::current(), false));
    WORK.store(true, Ordering::Release);
    Some(new)
}

/// Whether [`uploads`] may have something to do in this submission.
pub(crate) fn has_work() -> bool {
    on() && WORK.load(Ordering::Acquire)
}

/// Whether `t` is the copy the cache holds for its key (true for what is
/// not made from a description): for the slot audit.
pub(crate) fn is_current(t: &Arc<MetalTexture>) -> bool {
    t.made_desc.is_none() || current(t)
}

/// Whether `t` is the copy the cache holds for its key.
fn current(t: &Arc<MetalTexture>) -> bool {
    let Some(key) = t.made_desc.as_ref().and_then(|d| tex_key(t.memory, d, false)) else { return false };
    let map = TEXTURES.read().unwrap_or_else(|e| e.into_inner());
    map.as_ref().and_then(|m| m.get(&key)).is_some_and(|now| Arc::ptr_eq(now, t))
}

/// The copy that replaces `old`, made beside it and handed to this frame's
/// uploads. `Err(true)`: the cap has no room for it.
fn build(old: &Arc<MetalTexture>, trim: bool, frame: u64) -> Result<Build, bool> {
    let desc = old.made_desc.ok_or(false)?;
    let viewed = old.min_viewed_mip.load(Ordering::Acquire);
    // What the GPU wrote is not in title memory: such a copy is whole
    // already ([`whole_for_gpu`]) and is never made again from memory.
    if viewed == u8::MAX || old.gpu_written.load(Ordering::Relaxed) || old.uploading.load(Ordering::Relaxed) {
        return Err(false);
    }
    let first = u32::from(viewed).min(old.title_mips().saturating_sub(1));
    if first == old.first_mip || (first > old.first_mip && !trim) || !current(old) {
        return Err(false);
    }
    let sampled = old.needed.load(Ordering::Relaxed);
    FORCED.with(|c| c.set(Some((first, sampled))));
    let made = make_with_mip_policy(old.memory, &desc, old.usage, false, false);
    FORCED.with(|c| c.set(None));
    let made = made.ok_or(true)?;
    if made.first_mip != first {
        // Made another way than asked (a texture that is not a detiled
        // copy): it has seen no upload and can go at once.
        unreserve(&made);
        return Err(false);
    }
    let new = Arc::new(made);
    new.min_viewed_mip.store(viewed, Ordering::Release);
    new.needed.store(sampled, Ordering::Relaxed);
    // Its first upload is this submission's ([`uploads`]): no slot names it
    // yet, so neither the frame's check of viewed copies nor the list of
    // new ones (which that check empties) would come to it. Until run h8
    // it was left to that list, and every copy made in a frame's first
    // submission was given up 120 frames later without an upload.
    gputrace::ev(old, "raise-start", format_args!("a replacement from mip {first} is made beside it, new obj={:#x} trim={trim}", new.handle));
    Ok(Build { old: old.clone(), new, frame, token: 0 })
}

/// Puts `b.new` in `b.old`'s place and has the old copy's slots resolved
/// again. False: the cache no longer holds the old copy (freed, or made
/// again by another path), and the new one goes.
fn switch(b: &Build) -> bool {
    let Some(key) = b.old.made_desc.as_ref().and_then(|d| tex_key(b.old.memory, d, false)) else { return false };
    {
        let mut map = TEXTURES.write().unwrap_or_else(|e| e.into_inner());
        let Some(map) = map.as_mut() else { return false };
        // Gone, or a GPU operation was recorded into it while this was
        // made: the new one holds title memory only.
        let now = map.get(&key);
        if !now.is_some_and(|now| Arc::ptr_eq(now, &b.old)) || b.old.gpu_written.load(Ordering::Acquire) {
            gputrace::ev(&b.old, "raise-refused", format_args!(
                "replacement obj={:#x} dropped: in cache now obj={:#x}, old GPU-written={}",
                b.new.handle, now.map_or(0, |n| n.handle), b.old.gpu_written.load(Ordering::Acquire)));
            return false;
        }
        // The same key: its entry in the address index stands.
        map.insert(key, b.new.clone());
        unreserve(&b.old);
    }
    // Views written against the old copy while the new one was made.
    let viewed = b.old.min_viewed_mip.load(Ordering::Acquire);
    b.new.min_viewed_mip.fetch_min(viewed, Ordering::AcqRel);
    b.new.needed.fetch_or(b.old.needed.load(Ordering::Relaxed), Ordering::Relaxed);
    gputrace::ev(&b.new, "raise-switched", format_args!("took the place of obj={:#x} (first_mip {})", b.old.handle, b.old.first_mip));
    if b.new.est_bytes > b.old.est_bytes {
        RAISED.fetch_add(1, Ordering::Relaxed);
        RAISED_BYTES.fetch_add(b.new.est_bytes - b.old.est_bytes, Ordering::Relaxed);
    } else {
        CUT.fetch_add(1, Ordering::Relaxed);
    }
    true
}

/// Once per submission, before the frame's uploads are collected and after
/// the heaps' sync (no slot lock is held): switches the copies whose uploads
/// the GPU has run, lets replaced copies go, and makes the next larger ones.
pub(crate) fn step(frame: u64) {
    if !on() || !WORK.load(Ordering::Acquire) {
        return;
    }
    let started = std::time::Instant::now();
    let (builds, queued, moving) = {
        let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
        (std::mem::take(&mut st.builds), std::mem::take(&mut st.queue), std::mem::take(&mut st.moving))
    };
    let (mut keep_builds, mut keep_moving, mut done) = (Vec::new(), Vec::new(), Vec::new());
    let mut switched = false;
    for mut b in builds {
        if !b.new.tried.load(Ordering::Acquire) {
            if frame.saturating_sub(b.frame) > BUILD_FRAMES {
                NO_UPLOAD.fetch_add(1, Ordering::Relaxed);
                done.push(Arc::as_ptr(&b.old) as usize);
                unreserve(&b.new);
                retire_remade(b.new);
            } else {
                keep_builds.push(b);
            }
            continue;
        }
        if b.token == 0 {
            // Its upload is among the submissions queued by now.
            b.token = crate::metal::queue::pending_token().max(1);
        }
        if !crate::metal::queue::token_finished(b.token) {
            keep_builds.push(b);
            continue;
        }
        done.push(Arc::as_ptr(&b.old) as usize);
        if switch(&b) {
            // Each slot that names the old copy is made again from its own
            // record, and finds the new one: no stand-in between.
            crate::descriptor::metal::requeue_texture(&b.old);
            switched = true;
            // A view may have named a finer mip still while this was made.
            if u32::from(b.new.min_viewed_mip.load(Ordering::Acquire)) < b.new.first_mip {
                queue(&b.new, false);
            }
            keep_moving.push((b.old, frame, true));
        } else {
            GIVEN_UP.fetch_add(1, Ordering::Relaxed);
            unreserve(&b.new);
            retire_remade(b.new);
        }
    }
    for (old, since, told) in moving {
        // One a recording replaced ([`whole_for_gpu`]): its slots are told
        // here, where no slot lock is held.
        if !told && frame < since + TOLD_FRAMES {
            keep_moving.push((old, since, false));
            continue;
        }
        if !told && old.live_slots.load(Ordering::Acquire) != 0 {
            crate::descriptor::metal::requeue_texture(&old);
            switched = true;
        }
        keep_moving.push((old, if told { since } else { frame }, true));
    }
    if switched {
        crate::descriptor::sync_forgotten_heaps();
    }
    for (old, since, told) in std::mem::take(&mut keep_moving) {
        if !told {
            keep_moving.push((old, since, told));
        } else if old.live_slots.load(Ordering::Acquire) == 0 {
            retire_remade(old);
        } else if frame.saturating_sub(since) >= MOVE_FRAMES {
            // A slot whose record could not be read again: its stand-in
            // until the title writes it, as for any copy taken out.
            BLINKED.fetch_add(old.live_slots.load(Ordering::Acquire) as u64, Ordering::Relaxed);
            crate::descriptor::metal::strip_texture_requeue(&old, true);
            retire_remade(old);
        } else {
            keep_moving.push((old, since, told));
        }
    }
    let mut later = VecDeque::new();
    let (mut started_n, mut bytes) = (0usize, 0u64);
    for (old, trim) in queued {
        if started_n >= BUILDS_PER_STEP || bytes >= BUILD_BYTES_PER_STEP {
            later.push_back((old, trim));
            continue;
        }
        match build(&old, trim, frame) {
            Ok(b) => {
                started_n += 1;
                bytes += b.new.est_bytes;
                keep_builds.push(b);
            }
            Err(no_room) => {
                // The sweep asks again while a view still wants it.
                NO_ROOM.fetch_add(u64::from(no_room), Ordering::Relaxed);
                done.push(Arc::as_ptr(&old) as usize);
            }
        }
    }
    {
        let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(busy) = st.busy.as_mut() {
            for p in done {
                busy.remove(&p);
            }
        }
        // What was queued while this ran comes after what waited.
        later.extend(std::mem::take(&mut st.queue));
        st.queue = later;
        st.builds.extend(keep_builds);
        st.moving.extend(keep_moving);
        if st.queue.is_empty() && st.builds.is_empty() && st.moving.is_empty() {
            WORK.store(false, Ordering::Release);
        }
    }
    SPENT_NS.fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
}

/// The first upload of each copy [`step`] made and that has seen none, into
/// this submission's uploads; the staging memory to keep.
pub(crate) fn uploads(frame: u64, stream: &mut super::Stream) -> Vec<super::Staging> {
    if !on() || !WORK.load(Ordering::Acquire) {
        return Vec::new();
    }
    let todo: Vec<Arc<MetalTexture>> = {
        let st = STATE.lock().unwrap_or_else(|e| e.into_inner());
        st.builds.iter().filter(|b| !b.new.tried.load(Ordering::Acquire)).map(|b| b.new.clone()).collect()
    };
    super::refresh_list(todo, frame, stream)
}

fn key_of(t: &MetalTexture) -> Option<TexKey> {
    t.made_desc.as_ref().and_then(|d| tex_key(t.memory, d, false))
}

/// Whether a copy of `desc` at `memory` is made whole whatever its view
/// names: a GPU operation read or wrote the key's copy before.
pub(super) fn gpu_key(memory: usize, desc: &ResourceDesc) -> bool {
    let Some(key) = tex_key(memory, desc, false) else { return false };
    let st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let known = st.gpu_keys.as_ref().is_some_and(|k| k.contains(&key));
    if known {
        GPU_STICKY.fetch_add(1, Ordering::Relaxed);
    }
    known
}

/// A GPU operation (a copy's source or destination) is about to be recorded
/// on `t`: the whole copy to record it on, if `t`
/// holds fewer mips, and whether the GPU has to carry `t`'s content over
/// (what the GPU wrote into it; else title memory is uploaded as for any new
/// copy). None: `t` is whole, or stays as it is (counted).
///
/// The rule: what the GPU reads or writes by level is whole. A copy names
/// title levels, and one that starts at a coarser mip either drops the level
/// or, without `VICTORY_METAL_SCALED_MIP_COPIES`, takes another for it; and
/// what the GPU wrote cannot be had again from title memory, so a copy made
/// again for a finer view would lose it. Whole from before the first GPU
/// operation, neither can happen; the key stays whole when made again.
pub(crate) fn whole_for_gpu(t: &Arc<MetalTexture>) -> Option<(Arc<MetalTexture>, bool)> {
    if !on() || t.target {
        return None;
    }
    let key = key_of(t)?;
    gputrace::mark(t, "gpu-copy-end", format_args!("a GPU copy reads or writes it"));
    {
        let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
        let keys = st.gpu_keys.get_or_insert_with(HashSet::new);
        if keys.len() > 1 << 16 {
            keys.clear();
        }
        keys.insert(key);
    }
    if t.first_mip == 0 {
        return None;
    }
    let carry = t.gpu_written.load(Ordering::Acquire);
    let desc = t.made_desc?;
    FORCED.with(|c| c.set(Some((0, true))));
    let made = make_with_mip_policy(t.memory, &desc, t.usage, false, false);
    FORCED.with(|c| c.set(None));
    let Some(made) = made else {
        GPU_REFUSED.fetch_add(1, Ordering::Relaxed);
        return None;
    };
    if made.first_mip != 0 {
        unreserve(&made);
        GPU_REFUSED.fetch_add(1, Ordering::Relaxed);
        return None;
    }
    let new = Arc::new(made);
    {
        let mut map = TEXTURES.write().unwrap_or_else(|e| e.into_inner());
        let now = map.as_ref().and_then(|m| m.get(&key)).cloned();
        match now {
            Some(now) if Arc::ptr_eq(&now, t) => {
                map.as_mut()?.insert(key, new.clone());
                unreserve(t);
            }
            // Another thread was first.
            other => {
                unreserve(&new);
                return other.filter(|o| o.first_mip == 0).map(|o| (o, false));
            }
        }
    }
    new.min_viewed_mip.store(0, Ordering::Release);
    new.needed.store(t.needed.load(Ordering::Relaxed), Ordering::Relaxed);
    GPU_WHOLE.fetch_add(1, Ordering::Relaxed);
    GPU_CARRIED.fetch_add(u64::from(carry), Ordering::Relaxed);
    gputrace::ev(&new, "made-whole", format_args!("before a GPU copy, in place of obj={:#x} (first_mip {}), GPU carries content={carry}", t.handle, t.first_mip));
    // Its slots are moved over by a later step ([`TOLD_FRAMES`]).
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    st.moving.push((t.clone(), crate::frame::current(), false));
    WORK.store(true, Ordering::Release);
    Some((new, carry))
}

/// One line for each of the first copies a fault is seen on, by address.
fn say_once(t: &MetalTexture, wanted: u32, what: &'static str) {
    static SAID: Mutex<Option<HashSet<usize>>> = Mutex::new(None);
    {
        let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
        let said = said.get_or_insert_with(HashSet::new);
        if said.len() >= 256 || !said.insert(t.memory) {
            return;
        }
    }
    tracing::warn!(
        memory = format_args!("{:#x}", t.memory),
        w = t.width,
        h = t.height,
        layers = t.depth_or_layers,
        format = t.console_format,
        first_mip = t.first_mip,
        held_mips = t.mips,
        wanted_mip = wanted,
        viewed_mip = t.min_viewed_mip.load(Ordering::Relaxed),
        gpu_written = t.gpu_written.load(Ordering::Relaxed),
        live_slots = t.live_slots.load(Ordering::Relaxed),
        frame = crate::frame::current(),
        what,
        "metal viewed mips: a copy lacks a level that is named"
    );
}

/// A GPU operation named title mip `level` of `t`, which holds none finer
/// than its first (counted, and said once per address).
pub(crate) fn gpu_lacks(t: &MetalTexture, level: u32) {
    if !on() {
        return;
    }
    GPU_LACKING.fetch_add(1, Ordering::Relaxed);
    say_once(t, level, "a GPU copy");
}

/// For the frame summary's `tex_viewed_gpu`, since the start: copies made
/// whole because their key had been a GPU operation's end, copies made whole
/// before a GPU operation was recorded on them, those of them whose content
/// the GPU carried over, GPU operations that named a level their copy did
/// not hold, and copies that could not be made whole.
pub(crate) fn gpu_counts() -> [u64; 5] {
    [&GPU_STICKY, &GPU_WHOLE, &GPU_CARRIED, &GPU_LACKING, &GPU_REFUSED].map(|c| c.load(Ordering::Relaxed))
}

/// Frames a view may name a finer mip than its copy holds before the copy
/// is reported.
const LACKING_FRAMES: u64 = 120;

/// For the frame summary's `tex_viewed_lacking`, now: copies that live slots
/// name and whose views have named, for [`LACKING_FRAMES`] or longer, a
/// finer mip than they hold; those of them a draw sampled; and those of them
/// the GPU wrote (never brought up). Each is said once per address.
pub(crate) fn lacking() -> [u64; 3] {
    if !on() {
        return [0; 3];
    }
    let frame = crate::frame::current();
    let mut found: Vec<Arc<MetalTexture>> = Vec::new();
    let mut counts = [0u64; 3];
    {
        let map = TEXTURES.read().unwrap_or_else(|e| e.into_inner());
        let Some(map) = map.as_ref() else { return counts };
        for t in map.values() {
            let viewed = t.min_viewed_mip.load(Ordering::Relaxed);
            if t.target
                || viewed == u8::MAX
                || u32::from(viewed) >= t.first_mip
                || t.live_slots.load(Ordering::Relaxed) == 0
                || frame.saturating_sub(t.mip_viewed_frame.load(Ordering::Relaxed)) < LACKING_FRAMES
            {
                continue;
            }
            counts[0] += 1;
            counts[1] += u64::from(t.needed.load(Ordering::Relaxed));
            counts[2] += u64::from(t.gpu_written.load(Ordering::Relaxed));
            if found.len() < 16 {
                found.push(t.clone());
            }
        }
    }
    for t in found {
        say_once(&t, u32::from(t.min_viewed_mip.load(Ordering::Relaxed)), "a view, for 120 frames");
    }
    counts
}
