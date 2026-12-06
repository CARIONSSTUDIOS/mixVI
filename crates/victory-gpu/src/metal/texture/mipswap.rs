//! mac: which mips of a copy its views can reach, counted for the frame
//! summary, and `VICTORY_METAL_TEXTURE_MIP_SWAP=1`: the room of mips no view
//! reaches goes to low-detail copies whose views ask for more than they hold.
//!
//! A shader-resource view names its most detailed mip, and nothing sampled
//! through it reads a finer one. A title that streams textures keeps views
//! from mip 3, say, while only the smaller mips are in memory (the larger
//! ones' addresses hold another texture, `Layout::bytes_from`), and writes a
//! view from mip 0 once they arrived. A copy records the finest mip any view
//! of it named since it was made ([`MetalTexture`]'s `min_viewed_mip`), and
//! its uploads already leave finer mips alone; but the Metal texture is made
//! with the whole chain, so those mips take their room under the cache's cap
//! for nothing (three quarters of a chain is its mip 0). Meanwhile a copy
//! made at the cap keeps only its smaller mips, and is made whole only when
//! the cap has room.
//!
//! So, per copy with `v` its finest viewed mip and `first` the mip it starts
//! at: `first < v` is spare room (mips `first..v`), `first > v` is detail
//! wanted (mips `v..first`), `first == v` is all any view can show, whether
//! or not the copy counts as low-detail. [`census`] counts them at each frame
//! summary, switch or not.
//!
//! With the switch, [`sweep`] replaces the cache's own upgrade of low-detail
//! copies. A copy with detail wanted is made again from mip `v` on (not from
//! mip 0, unless a view names it) while the cap has room, the most recently
//! used first. Only when one does not fit are copies with spare room made
//! again from their mip `v` on: unused ones first, then the least recently
//! used, a few a sweep, and only ones whose `v` has not moved for
//! [`TRIM_AGE`] frames. A copy is made again as the cache's upgrade always
//! did it: taken out of the cache, its slots emptied, and the next draw that
//! names one makes it, here at the mip a hint for its key says ([`hint`]).
//! When a view later names a mip finer than a trimmed copy holds, the copy
//! has detail wanted again and goes first, and its key is not trimmed again
//! for [`HOLD_FRAMES`]: no loop of trims and upgrades.
//!
//! shortcut: `v` is the finest mip named since the copy was made, not by the
//! views alive now, so room freed by a title that went back to coarser views
//! is not seen. A copy shows its stand-in between being taken out and made
//! again, as with the cache's own upgrades.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use super::{MetalTexture, TEXTURES, TexKey, copy_bytes_from, copy_cap, forget_copies_batch, grave_copy_bytes, tex_key, total_copy_bytes};
use crate::resource::ResourceDesc;

/// Frames between sweeps: a view that asks for more waits this long at most.
const SWEEP_EVERY: u64 = 4;
/// Frames a copy's finest viewed mip must have stood before its finer mips
/// are given up: a title writes a texture's views one after the other, and
/// the one from mip 0 may come last. (300 until run h6, which stood at 13
/// frames a second: 23 s before the first trim of anything just made.)
const TRIM_AGE: u64 = 120;
/// Frames a key whose trimmed copy was asked for more is not trimmed again.
const HOLD_FRAMES: u64 = 7200;
/// Frames before a copy taken out for more detail is taken out for it again.
const AGAIN_FRAMES: u64 = 240;
/// Copies made again for detail wanted in one sweep, as the cache's own.
const UPGRADES_PER_SWEEP: usize = 8;
/// Copies trimmed in one sweep, and the bytes they may give up together:
/// each is a detile again.
const TRIMS_PER_SWEEP: usize = 16;
const TRIM_BYTES_PER_SWEEP: u64 = 64 << 20;
/// The least a trim must give back to be worth a copy made again.
const MIN_SPARE: u64 = 64 << 10;

pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        // `VICTORY_METAL_TEXTURE_VIEWED_MIPS=1` needs this sweep in place of
        // the cache's own upgrade, which would make every copy it made
        // smaller whole again.
        let on = crate::switch::on("VICTORY_METAL_TEXTURE_MIP_SWAP") || super::viewedmips::on();
        if on {
            tracing::info!(
                trim_age = TRIM_AGE,
                hold_frames = HOLD_FRAMES,
                "VICTORY_METAL_TEXTURE_MIP_SWAP=1: copies are made from the finest mip their views name; mips no view names give their room to copies that want detail"
            );
        }
        on
    })
}

/// The mip a copy of each key is made from next (0: the whole chain, under
/// the limit a low-detail copy has), and until which frame a key is not
/// trimmed. Never held while [`TEXTURES`] is asked for: a copy is made under
/// that lock and asks here.
#[derive(Default)]
struct Plans {
    first: HashMap<TexKey, u32>,
    hold: HashMap<TexKey, u64>,
    /// Until which frame a key's copy is not taken out for more detail
    /// again: one made again that still lacks it (its room went to another
    /// copy meanwhile) waits, instead of being made again every sweep.
    again: HashMap<TexKey, u64>,
}

static PLANS: Mutex<Option<Plans>> = Mutex::new(None);

static UPGRADED: AtomicU64 = AtomicU64::new(0);
static PROMOTED: AtomicU64 = AtomicU64::new(0);
static TRIMMED: AtomicU64 = AtomicU64::new(0);
static TRIMMED_BYTES: AtomicU64 = AtomicU64::new(0);
static MADE: AtomicU64 = AtomicU64::new(0);
static UNFIT: AtomicU64 = AtomicU64::new(0);

/// For the frame summary's `tex_mip_swap`, since the start: copies taken out
/// to be made again with detail wanted, those of them that had been trimmed
/// (a view asked for more after all), copies trimmed and the MiB they gave
/// up, copies made at a planned mip, and wanted upgrades the cap had no room
/// for when a sweep looked (counted every sweep they wait).
pub(crate) fn counts() -> [u64; 6] {
    [
        UPGRADED.load(Ordering::Relaxed),
        PROMOTED.load(Ordering::Relaxed),
        TRIMMED.load(Ordering::Relaxed),
        TRIMMED_BYTES.load(Ordering::Relaxed) >> 20,
        MADE.load(Ordering::Relaxed),
        UNFIT.load(Ordering::Relaxed),
    ]
}

/// The mip a copy of `desc` at `memory` is to be made from, if one is
/// planned (the switch is on and a sweep took its copy out for it).
pub(super) fn hint(memory: usize, desc: &ResourceDesc) -> Option<u32> {
    if !on() {
        return None;
    }
    let key = tex_key(memory, desc, false)?;
    PLANS.lock().unwrap_or_else(|e| e.into_inner()).as_ref()?.first.get(&key).copied()
}

/// A copy was made at its planned mip.
pub(super) fn made() {
    MADE.fetch_add(1, Ordering::Relaxed);
}

/// Nothing of the title's is at `memory` any more: what was planned for its
/// keys says nothing about the next texture there.
pub(super) fn forget_address(memory: usize) {
    if !on() {
        return;
    }
    let mut plans = PLANS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(p) = plans.as_mut() {
        p.first.retain(|k, _| k.address != memory as u64);
        p.hold.retain(|k, _| k.address != memory as u64);
        p.again.retain(|k, _| k.address != memory as u64);
    }
}

/// What a copy's views can reach of it: the finest mip any view named (none
/// yet: `None`), the bytes of the mips it holds that are finer, and the
/// bytes of the mips it lacks that a view named.
fn reach(t: &MetalTexture) -> Option<(Option<u32>, u64, u64)> {
    if t.target || t.linear_parent != 0 || t.samples > 1 {
        return None;
    }
    let layout = t.layout.as_ref()?;
    let total = t.title_mips();
    let v = t.min_viewed_mip.load(Ordering::Relaxed);
    if v == u8::MAX {
        return Some((None, 0, 0));
    }
    let v = u32::from(v).min(total.saturating_sub(1));
    let slices = if layout.desc.dimension == victory_formats::texture::Dimension::Tex3d { 1 } else { t.depth_or_layers };
    let bytes = |k: u32| copy_bytes_from(layout, k, slices, total);
    let (spare, wanted) = if v > t.first_mip {
        (bytes(t.first_mip).saturating_sub(bytes(v)), 0)
    } else if v < t.first_mip {
        (0, bytes(v).saturating_sub(bytes(t.first_mip)))
    } else {
        (0, 0)
    };
    Some((Some(v), spare, wanted))
}

/// For the frame summary, as the copies stand now.
#[derive(Default)]
pub(crate) struct Census {
    /// `tex_mip_spare`: copies holding mips finer than any view of theirs
    /// named, the MiB of those mips, and how many of the copies no live heap
    /// slot names.
    pub(crate) spare: [u64; 3],
    /// `tex_mip_wanted`: low-detail copies a view named a finer mip of than
    /// they hold, the MiB making them whole up to that mip takes, how many
    /// of them a live heap slot names, and how many were used (looked up,
    /// bound, or sampled by a draw seen to) in this frame or the one before.
    pub(crate) wanted: [u64; 4],
    /// `tex_low_whole`: low-detail copies that hold every mip a view of
    /// theirs named (nothing to gain from making them whole), and low-detail
    /// copies no described view named yet.
    pub(crate) low_whole: [u64; 2],
}

pub(crate) fn census() -> Census {
    let frame = crate::frame::current();
    let mut c = Census::default();
    let (mut spare, mut wanted) = (0u64, 0u64);
    let map = TEXTURES.read().unwrap_or_else(|e| e.into_inner());
    let Some(map) = map.as_ref() else { return c };
    for t in map.values() {
        let Some((v, s, w)) = reach(t) else { continue };
        let live = t.live_slots.load(Ordering::Relaxed) > 0;
        if s != 0 {
            c.spare[0] += 1;
            spare += s;
            c.spare[2] += u64::from(!live);
        } else if w != 0 {
            c.wanted[0] += 1;
            wanted += w;
            c.wanted[2] += u64::from(live);
            c.wanted[3] += u64::from(frame.saturating_sub(t.last_used.load(Ordering::Relaxed)) <= 1);
        } else if t.first_mip != 0 {
            c.low_whole[usize::from(v.is_none())] += 1;
        }
    }
    c.spare[1] = spare >> 20;
    c.wanted[1] = wanted >> 20;
    c
}

struct Cand {
    key: TexKey,
    t: Arc<MetalTexture>,
    v: u32,
    bytes: u64,
    last: u64,
    live: bool,
}

/// Once every [`SWEEP_EVERY`] frames, from the cache's sweep, in place of
/// its own upgrade of low-detail copies.
pub(super) fn sweep(frame: u64) {
    if !frame.is_multiple_of(SWEEP_EVERY) {
        return;
    }
    let cap = copy_cap();
    if cap == 0 {
        return;
    }
    let unseen = super::upgrade_unseen();
    let (mut wanted, mut spare): (Vec<Cand>, Vec<Cand>) = (Vec::new(), Vec::new());
    {
        let map = TEXTURES.read().unwrap_or_else(|e| e.into_inner());
        let Some(map) = map.as_ref() else { return };
        for (key, t) in map {
            let Some((Some(v), s, w)) = reach(t) else { continue };
            let live = t.live_slots.load(Ordering::Acquire) > 0;
            let last = t.last_used.load(Ordering::Acquire);
            // What the GPU wrote is not made again from title memory.
            if w != 0 && !t.gpu_written.load(Ordering::Relaxed) {
                // As the cache's own upgrade chooses: what a draw sampled
                // lately, and with `VICTORY_METAL_UPGRADE_UNSEEN=1` what live
                // slots name though no draw was seen to sample it.
                let sampled = t.needed.load(Ordering::Relaxed);
                if (sampled && frame.saturating_sub(last) < super::UPGRADE_AGE) || (!sampled && unseen && live) {
                    wanted.push(Cand { key: *key, t: t.clone(), v, bytes: w, last, live });
                }
            } else if s >= MIN_SPARE
                && t.mips > 1
                && t.tried.load(Ordering::Relaxed)
                && !t.gpu_written.load(Ordering::Relaxed)
                && !t.uploading.load(Ordering::Relaxed)
                && frame.saturating_sub(t.mip_viewed_frame.load(Ordering::Relaxed)) >= TRIM_AGE
            {
                spare.push(Cand { key: *key, t: t.clone(), v, bytes: s, last, live });
            }
        }
    }
    if wanted.is_empty() && spare.is_empty() {
        return;
    }
    // `VICTORY_METAL_TEXTURE_VIEWED_MIPS=1`: a copy slots name is made again
    // beside the old one and switched (`viewedmips`), not taken out.
    let in_place = super::viewedmips::on();
    let mut batch: Vec<Arc<MetalTexture>> = Vec::new();
    let (mut short, mut waiting, mut trimmed, mut freed) = (0u64, 0u64, 0usize, 0u64);
    let upgraded;
    {
        let mut guard = PLANS.lock().unwrap_or_else(|e| e.into_inner());
        let plans = guard.get_or_insert_with(Plans::default);
        // What a planned copy that failed to fit left behind names nothing now.
        if plans.first.len() > 1 << 16 {
            plans.first.clear();
        }
        plans.hold.retain(|_, until| *until > frame);
        plans.again.retain(|_, until| *until > frame);
        // A trimmed copy asked for more first (it was whole before the trim),
        // then what a draw sampled, then the most recently used.
        let ours = |c: &Cand| plans.first.get(&c.key).is_some_and(|&k| k == c.t.first_mip);
        wanted.sort_by_cached_key(|c| (!ours(c), !c.t.needed.load(Ordering::Relaxed), std::cmp::Reverse(c.last), c.bytes));
        let mine: Vec<bool> = wanted.iter().map(ours).collect();
        let total = total_copy_bytes();
        let mut room = cap.saturating_sub(total);
        // A copy no draw sampled is made under the spare room's limit.
        let mut room_unseen = (cap - cap / 8).saturating_sub(total);
        for (c, &mine) in wanted.iter().zip(&mine) {
            if plans.again.contains_key(&c.key) {
                continue;
            }
            let sampled = c.t.needed.load(Ordering::Relaxed);
            // Room for the whole new copy: the old one's bytes stay counted
            // until the GPU has let go of it.
            let whole = c.bytes.saturating_add(c.t.est_bytes);
            let fits = whole <= room && (sampled || whole <= room_unseen);
            if !fits || batch.len() >= UPGRADES_PER_SWEEP {
                // Room is asked for the next sweep's worth only, and for
                // what a live slot names.
                if !fits && c.live && (waiting as usize) < UPGRADES_PER_SWEEP {
                    short += whole;
                }
                waiting += u64::from(!fits);
                continue;
            }
            room -= whole;
            room_unseen = room_unseen.saturating_sub(whole);
            if in_place {
                super::viewedmips::queue(&c.t, false);
                continue;
            }
            plans.again.insert(c.key, frame + AGAIN_FRAMES);
            if mine {
                plans.hold.insert(c.key, frame + HOLD_FRAMES);
                PROMOTED.fetch_add(1, Ordering::Relaxed);
            }
            plans.first.insert(c.key, c.v);
            batch.push(c.t.clone());
        }
        upgraded = batch.len();
        UPGRADED.fetch_add(upgraded as u64, Ordering::Relaxed);
        super::LOW_UPGRADED.fetch_add(upgraded as u64, Ordering::Relaxed);
        UNFIT.fetch_add(waiting, Ordering::Relaxed);
        // Room for what did not fit, from mips nothing views: not while
        // earlier trims still wait in the graveyard for the GPU to let go of
        // them (their room counts as taken until then), or every sweep would
        // trim again for the same shortfall.
        //
        // Run h6 at the bank: trims began only when the first upgrade found
        // no room (the cache had taken a minute and a half to fill), and
        // then gave back 31 MiB in 15 s. Above three quarters of the cap the
        // unviewed mips go before an upgrade has to wait for them.
        short = short.max(total.saturating_sub(cap - cap / 4));
        if short != 0 && grave_copy_bytes() < short {
            spare.sort_by_key(|c| (c.live, c.last));
            for c in &spare {
                if trimmed >= TRIMS_PER_SWEEP || freed >= short || freed >= TRIM_BYTES_PER_SWEEP {
                    break;
                }
                if plans.hold.contains_key(&c.key) {
                    continue;
                }
                if in_place && c.live {
                    super::viewedmips::queue(&c.t, true);
                } else {
                    plans.first.insert(c.key, c.v);
                    batch.push(c.t.clone());
                }
                trimmed += 1;
                freed += c.bytes;
            }
            TRIMMED.fetch_add(trimmed as u64, Ordering::Relaxed);
            TRIMMED_BYTES.fetch_add(freed, Ordering::Relaxed);
        }
    }
    drop(wanted);
    drop(spare);
    if batch.is_empty() {
        return;
    }
    // After the plans' lock: taking copies out asks for `TEXTURES`.
    forget_copies_batch(&batch, false);
    tracing::debug!(
        frame,
        upgraded,
        trimmed,
        freed_mib = freed >> 20,
        short_mib = short >> 20,
        waiting,
        "metal textures: copies taken out to be made again at the mips their views name"
    );
}
