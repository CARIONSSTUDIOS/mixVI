//! mac: `VICTORY_METAL_TEXTURE_VERIFY=<n>`: does a copy hold what title
//! memory holds now? Off unless set; nothing here runs then.
//!
//! A copy is brought up to date only where the write watch says its memory
//! changed (`crate::watch`), or, for memory the watch does not track, where a
//! sampled checksum moved. A write neither of them sees leaves the copy with
//! the old texels for good, a 64 KiB page at a time: in a tiled texture a
//! page is a square of blocks. This asks without either: every `n` frames,
//! for a few of the copies heap slots name (in turn, bounded in count and in
//! bytes), it reads the copy's memory again, whole, hashes every byte of it
//! and compares with what the copy recorded when it last staged that memory:
//!
//! - a 64 KiB page against the page hash the copy keeps ([`RefreshState`]'s
//!   `page_hashes`: what the page held when the copy last looked at it; a
//!   page that differed then was uploaded), and where the copy keeps none (a
//!   page two subresources share, the mip tail's), against what this found
//!   there at its own first look;
//! - a subresource against the hash of the bytes it was last uploaded whole
//!   from (`hashes`), where its pages do not decide already; one with no
//!   upload at all that the title has data for is reported too.
//!
//! A difference is no fault by itself: the title may have just written, with
//! the copy's next check still to come. So the watch is asked about the page
//! after the bytes were read (a write the guards see marks its page before it
//! lands), and a difference is only reported once it has stood for
//! [`CONFIRM_FRAMES`] frames with the copy's record unchanged: `missed` if
//! the watch calls the page clean (the write was never told), `stuck` if it
//! calls it changed and no check took it, `unuploaded` for a subresource never
//! uploaded. One line per copy, and counts in the frame summary
//! ([`counts`]).
//!
//! `VICTORY_METAL_TEXTURE_VERIFY_REPAIR=1` then uploads what differs, through
//! the copy's own path as if the watch had reported every page of it
//! ([`MetalTexture::detile_dirty_inner`]): the switch doubles as a fix to
//! try. `=all` uploads every copy looked at again, whole, differing or not:
//! if that alone mends a picture no difference was reported for, the copy's
//! record was right and what the GPU holds was not.
//!
//! shortcut: the GPU's texels are not read back; what is compared is title
//! memory against the copy's record of what it staged.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use super::{MetalTexture, REPORTED_TRACKING, Staging, StagingBatch, Stream, UploadCmd, VIEWED, hash_bytes, sampled_sum};

/// Frames a difference must stand, the copy's record unchanged, before it is
/// reported: longer than a streamed read takes to tell its pages
/// (`victory_hle`'s page windows tell when the decode is done) and than the
/// 16 frames a copy that was marked for nothing waits between checks.
const CONFIRM_FRAMES: u64 = 30;
/// Pages and subresources a line names; the counts say how many there are.
const SHOWN: usize = 16;
/// Differences of one copy remembered as reported (not logged again).
const REPORTED: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Repair {
    Off,
    Differing,
    All,
}

struct Config {
    every: u64,
    copies: usize,
    bytes: usize,
    repair: Repair,
}

fn number(name: &str) -> Option<u64> {
    std::env::var(name).ok()?.trim().parse().ok()
}

fn config() -> Option<&'static Config> {
    static CONFIG: OnceLock<Option<Config>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let every = number("VICTORY_METAL_TEXTURE_VERIFY").filter(|&n| n != 0)?;
            let repair = match std::env::var("VICTORY_METAL_TEXTURE_VERIFY_REPAIR").as_deref() {
                Ok("all") => Repair::All,
                Ok(v) if v != "0" => Repair::Differing,
                _ => Repair::Off,
            };
            let copies = number("VICTORY_METAL_TEXTURE_VERIFY_COPIES").filter(|&n| n != 0).unwrap_or(16) as usize;
            let mib = number("VICTORY_METAL_TEXTURE_VERIFY_MB").filter(|&n| n != 0).unwrap_or(16) as usize;
            tracing::info!(
                every,
                copies,
                mib,
                repair = match repair {
                    Repair::Off => "off",
                    Repair::Differing => "differing",
                    Repair::All => "all",
                },
                confirm_frames = CONFIRM_FRAMES,
                "VICTORY_METAL_TEXTURE_VERIFY: viewed texture copies are compared with title memory, without the write watch"
            );
            Some(Config { every, copies, bytes: mib << 20, repair })
        })
        .as_ref()
}

/// `VICTORY_METAL_TEXTURE_RETRY_FAILED=1`: a subresource whose staging memory
/// could not be had is tried again at the next check. Without it the copy
/// counts as tried, its pages as taken, and nothing looks again until the
/// title writes the memory once more: for a texture streamed in once, never.
pub(super) fn retry_failed() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("VICTORY_METAL_TEXTURE_RETRY_FAILED");
        if on {
            tracing::info!("VICTORY_METAL_TEXTURE_RETRY_FAILED=1: texture uploads that found no staging memory are tried again at the next check");
        }
        on
    })
}

/// `VICTORY_METAL_TEXTURE_VIEWED_MIP_FIX=1`: two ways a mip can keep old or
/// no texels once a view names it, closed (`detile_dirty_inner`'s skip of
/// mips no view names, and [`MetalTexture::viewed_since_plan`]).
pub(super) fn viewed_mip_fix() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("VICTORY_METAL_TEXTURE_VIEWED_MIP_FIX");
        if on {
            tracing::info!("VICTORY_METAL_TEXTURE_VIEWED_MIP_FIX=1: mips a view names later are staged whole, and a view written during the first upload queues its mips");
        }
        on
    })
}

static CHECKED: AtomicU64 = AtomicU64::new(0);
static SUSPECTS: AtomicU64 = AtomicU64::new(0);
static RESOLVED: AtomicU64 = AtomicU64::new(0);
static MISSED: AtomicU64 = AtomicU64::new(0);
static STUCK: AtomicU64 = AtomicU64::new(0);
static UNUPLOADED: AtomicU64 = AtomicU64::new(0);
static REPAIRED: AtomicU64 = AtomicU64::new(0);
static STAGING_FAILS: AtomicU64 = AtomicU64::new(0);
static DETILE_FAILS: AtomicU64 = AtomicU64::new(0);

/// For the frame summary's `tex_verify`, all since the start: copies looked
/// at, differences first seen, differences gone by the next look (the copy's
/// own check took them: no fault), and of those that stood, pages or
/// subresources `missed`, `stuck` and `unuploaded`; copies uploaded again by
/// the repair.
pub(crate) fn counts() -> [u64; 7] {
    [&CHECKED, &SUSPECTS, &RESOLVED, &MISSED, &STUCK, &UNUPLOADED, &REPAIRED].map(|c| c.load(Ordering::Relaxed))
}

/// For the frame summary's `tex_upload_fails`, since the start: subresource
/// uploads dropped because no staging memory could be had, and because the
/// layout could not be detiled. Counted whether or not anything is verified.
pub(crate) fn upload_fails() -> [u64; 2] {
    [STAGING_FAILS.load(Ordering::Relaxed), DETILE_FAILS.load(Ordering::Relaxed)]
}

/// An upload of a subresource (or of rows of one) was dropped.
pub(super) fn failed(staging: bool) {
    (if staging { &STAGING_FAILS } else { &DETILE_FAILS }).fetch_add(1, Ordering::Relaxed);
}

/// The frame each copy last staged an upload in, by its address: kept only
/// while verifying, for the lines' `since_upload`. Apart from [`STATE`]: a
/// repair stages uploads while that is held.
static UPLOADED: Mutex<Option<HashMap<usize, u64>>> = Mutex::new(None);

/// `t` staged an upload this frame.
pub(super) fn uploaded(t: &MetalTexture) {
    if config().is_none() {
        return;
    }
    let mut map = UPLOADED.lock().unwrap_or_else(|e| e.into_inner());
    let map = map.get_or_insert_with(HashMap::new);
    // Copies come and go by the thousand; what is left of dead ones only
    // costs memory, and a line's age is a hint, not evidence.
    if map.len() > 1 << 16 {
        map.clear();
    }
    map.insert(std::ptr::from_ref(t) as usize, crate::frame::current());
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum What {
    Page,
    Sub,
}

/// A page (its index in the texture's memory) or a subresource that did not
/// hold what the copy recorded (`expected`; 0: no upload recorded) when
/// looked at in frame `since` first.
#[derive(Clone, Copy)]
struct Suspect {
    what: What,
    index: u32,
    expected: u64,
    /// Against the copy's own record, not what this saw at its first look.
    recorded: bool,
    /// The watch held the page changed (or the sampled checksum had moved)
    /// after the bytes were read: the copy's next check is due to take it.
    dirty: bool,
    since: u64,
    /// What the page or subresource hashed to at this look, and at the
    /// first: different bytes each time are memory being written over and
    /// over, not one write left behind.
    fresh: u64,
    first_fresh: u64,
    /// Whether the watch held it changed at the first look too.
    first_dirty: bool,
}

struct Seen {
    /// Keeps the copy's allocation, so its address names no other copy.
    tex: Weak<MetalTexture>,
    /// Per page of the copy's range, what this found there at its first
    /// look (0: not yet): the reference for pages the copy keeps no hash of.
    pages: Vec<u64>,
    suspects: Vec<Suspect>,
    reported: Vec<(What, u32, u64)>,
}

#[derive(Default)]
struct State {
    seen: HashMap<usize, Seen>,
    /// Copies with a difference to look at again, and from which frame on.
    due: Vec<(u64, Weak<MetalTexture>)>,
    cursor: usize,
    passes: u64,
    scratch: Vec<u8>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// A copy the title feeds from its memory, uploaded at least once and named
/// by a live heap slot: what a draw can be showing.
fn eligible(t: &MetalTexture) -> bool {
    !t.target
        && t.layout.is_some()
        && !t.gpu_written.load(Ordering::Relaxed)
        && t.tried.load(Ordering::Relaxed)
        && t.live_slots.load(Ordering::Relaxed) > 0
        && t.tracked_state.load(Ordering::Relaxed) != 0
}

fn range_bytes(t: &MetalTexture) -> usize {
    let len = t.layout.as_ref().map_or(0, |l| l.size as usize);
    let (start, end) = t.track_range(len);
    end.saturating_sub(start)
}

/// Once a frame, after the frame's own upload check ([`super::refresh_viewed`])
/// and on its thread, so no check of a viewed copy runs beside this: looks at
/// the next few copies and records into `stream` what a repair uploads; the
/// staging memory to keep until the GPU has run it.
pub(crate) fn run(frame: u64, stream: &mut Stream) -> Option<Staging> {
    let cfg = config()?;
    if !frame.is_multiple_of(cfg.every) {
        return None;
    }
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let state = guard.get_or_insert_with(State::default);
    let mut picks: Vec<Arc<MetalTexture>> = Vec::new();
    let mut bytes = 0usize;
    // First the copies whose difference has stood long enough to be judged.
    let mut i = 0;
    while i < state.due.len() && picks.len() < cfg.copies {
        if state.due[i].0 > frame {
            i += 1;
            continue;
        }
        let (_, weak) = state.due.swap_remove(i);
        if let Some(t) = weak.upgrade()
            && eligible(&t)
            && !picks.iter().any(|p| Arc::ptr_eq(p, &t))
        {
            bytes += range_bytes(&t);
            picks.push(t);
        }
    }
    {
        let viewed = VIEWED.read().unwrap_or_else(|e| e.into_inner());
        let n = viewed.len();
        let mut looked = 0;
        while looked < n && picks.len() < cfg.copies && (picks.is_empty() || bytes < cfg.bytes) {
            let t = &viewed[state.cursor % n];
            state.cursor = state.cursor.wrapping_add(1);
            looked += 1;
            if eligible(t) && !picks.iter().any(|p| Arc::ptr_eq(p, t)) {
                bytes += range_bytes(t);
                picks.push(t.clone());
            }
        }
    }
    let mut cmds = Vec::new();
    let mut batch = StagingBatch::default();
    let mut scratch = std::mem::take(&mut state.scratch);
    for t in &picks {
        check(cfg, state, t, frame, &mut scratch, &mut cmds, &mut batch);
    }
    state.scratch = scratch;
    state.passes += 1;
    if state.passes.is_multiple_of(256) {
        state.seen.retain(|_, s| s.tex.strong_count() != 0);
        state.due.retain(|(_, t)| t.strong_count() != 0);
    }
    drop(guard);
    for c in cmds {
        stream.upload(c.buf, c.offset, c.row, c.image, c.tex, c.mip, c.slice, c.origin, c.size);
    }
    batch.finish()
}

fn check(
    cfg: &Config,
    state: &mut State,
    t: &Arc<MetalTexture>,
    frame: u64,
    scratch: &mut Vec<u8>,
    cmds: &mut Vec<UploadCmd>,
    batch: &mut StagingBatch,
) {
    let Some(layout) = t.layout.as_ref() else { return };
    // Not beside an upload of it (a copy's source refreshed from a list).
    if t.uploading.swap(true, Ordering::AcqRel) {
        return;
    }
    let page = crate::watch::PAGE;
    let (memory, len) = (t.memory, layout.size as usize);
    let (start, end) = t.track_range(len);
    let (p0, p1) = (start / page, end.div_ceil(page));
    // Whole pages, cut to the texture: what the copy's page hashes cover.
    let (from, to) = ((p0 * page).max(memory), (p1 * page).min(memory + len));
    if from >= to {
        t.uploading.store(false, Ordering::Release);
        return;
    }
    CHECKED.fetch_add(1, Ordering::Relaxed);
    scratch.clear();
    scratch.resize(to - from, 0);
    // As the copy's own reads: nothing mapped reads as zeros.
    crate::host::copy_mapped(scratch.as_mut_ptr(), from as *const u8, to - from, false);
    let tracking = t.tracked_state.load(Ordering::Acquire);
    let guarded = matches!(tracking, 1 | REPORTED_TRACKING);
    // After the read: a write the guards see marked its page before it
    // landed, so a page read with new bytes and called clean here was written
    // unseen (or is being told late, which the wait before a report covers).
    let mut sum_now = 0;
    let dirty: Vec<bool> = if guarded {
        let g = t.tracked.lock().unwrap_or_else(|e| e.into_inner());
        (p0..p1).map(|p| g.as_ref().is_some_and(|w| w.changed(p))).collect()
    } else {
        static SPARSE: OnceLock<bool> = OnceLock::new();
        let sparse = *SPARSE.get_or_init(|| crate::switch::on("VICTORY_METAL_SPARSE_TEXTURE_SUM"));
        sum_now = sampled_sum(start, end - start, sparse);
        vec![sum_now != t.sum.load(Ordering::Relaxed); p1 - p0]
    };
    let fresh: Vec<u64> = (p0..p1)
        .map(|p| {
            let (a, b) = ((p * page).max(memory), ((p + 1) * page).min(memory + len));
            hash_bytes(&scratch[a - from..b - from])
        })
        .collect();
    let seen = state.seen.entry(Arc::as_ptr(t) as usize).or_insert_with(|| Seen {
        tex: Arc::downgrade(t),
        pages: Vec::new(),
        suspects: Vec::new(),
        reported: Vec::new(),
    });
    if seen.pages.len() != p1 - p0 {
        seen.pages = vec![0; p1 - p0];
    }
    let first_page = memory / page;
    let mut found: Vec<Suspect> = Vec::new();
    let mut recorded_unmapped = 0usize;
    {
        let st = t.state.lock().unwrap_or_else(|e| e.into_inner());
        let page_hash = |p: usize| if guarded { st.page_hashes.get(p - first_page).copied().unwrap_or(0) } else { 0 };
        // Untracked memory keeps no page hashes and is uploaded whole when
        // its checksum moves: its subresources' hashes decide below.
        if guarded {
            for (i, p) in (p0..p1).enumerate() {
                let recorded = page_hash(p);
                let expected = if recorded != 0 { recorded } else { seen.pages[i] };
                if expected == 0 || expected == fresh[i] {
                    seen.pages[i] = fresh[i];
                    continue;
                }
                recorded_unmapped += usize::from(st.unmapped.contains(&p));
                found.push(Suspect {
                    what: What::Page,
                    index: (p - first_page) as u32,
                    expected,
                    recorded: recorded != 0,
                    dirty: dirty[i],
                    since: frame,
                    fresh: fresh[i],
                    first_fresh: fresh[i],
                    first_dirty: dirty[i],
                });
            }
        }
        let slices = if layout.desc.dimension == victory_formats::texture::Dimension::Tex3d { 1 } else { t.depth_or_layers };
        let mips = t.mips;
        let lmips = layout.mips.len() as u32;
        let first = t.first_mip.min(lmips.saturating_sub(1));
        let min_mip = {
            let v = t.min_viewed_mip.load(Ordering::Acquire);
            if v == u8::MAX || u32::from(v) >= lmips { 0 } else { u32::from(v) }
        };
        let pending = t.needs_mip_upload.load(Ordering::Acquire);
        for sub in 0..slices.saturating_mul(mips) as usize {
            let lmip = first + sub as u32 % mips.max(1);
            if lmip < min_mip || lmip >= lmips {
                continue;
            }
            let Some(&(a, b)) = t.spans.get(sub) else { continue };
            let (a, b) = (memory + a, memory + b);
            if a >= b || a < from || b > to {
                continue;
            }
            let recorded = st.hashes.get(sub).copied().unwrap_or(0);
            // 2: uploaded in part (rows, or from the SSD cache): no hash of
            // the whole to compare with; its pages decide.
            if recorded == 2 {
                continue;
            }
            let pages = a / page..b.div_ceil(page);
            // A span is rounded out to the layout's alignment and may hold a
            // neighbour's bytes: where every page has its own hash, they
            // decide alone.
            if recorded != 0 && pages.clone().all(|p| page_hash(p) != 0) {
                continue;
            }
            let now = hash_bytes(&scratch[a - from..b - from]);
            // Never uploaded with nothing but zeros to upload, or with the
            // upload of a newly viewed mip queued: as meant.
            if recorded == now || (recorded == 0 && (now == 1 || pending)) {
                continue;
            }
            let d = pages.clone().any(|p| dirty.get(p - p0).copied().unwrap_or(false));
            found.push(Suspect {
                what: What::Sub,
                index: sub as u32,
                expected: recorded,
                recorded: true,
                dirty: d,
                since: frame,
                fresh: now,
                first_fresh: now,
                first_dirty: d,
            });
        }
    }
    let same = |a: &Suspect, b: &Suspect| a.what == b.what && a.index == b.index && a.expected == b.expected;
    let prev = std::mem::take(&mut seen.suspects);
    let gone = prev.iter().filter(|q| !found.iter().any(|f| same(f, q))).count();
    RESOLVED.fetch_add(gone as u64, Ordering::Relaxed);
    let mut confirmed: Vec<Suspect> = Vec::new();
    let mut again = u64::MAX;
    for mut f in found {
        match prev.iter().find(|q| same(q, &f)) {
            Some(q) => {
                (f.since, f.first_fresh, f.first_dirty) = (q.since, q.first_fresh, q.first_dirty);
                if frame.saturating_sub(q.since) >= CONFIRM_FRAMES {
                    confirmed.push(f);
                } else {
                    again = again.min(q.since + CONFIRM_FRAMES);
                }
            }
            None => {
                SUSPECTS.fetch_add(1, Ordering::Relaxed);
                again = again.min(frame + CONFIRM_FRAMES);
            }
        }
        seen.suspects.push(f);
    }
    if again != u64::MAX {
        state.due.push((again, Arc::downgrade(t)));
    }
    let news: Vec<Suspect> = confirmed
        .iter()
        .filter(|f| !seen.reported.contains(&(f.what, f.index, f.expected)))
        .copied()
        .collect();
    let repair = match cfg.repair {
        Repair::Off => false,
        Repair::Differing => !confirmed.is_empty(),
        Repair::All => true,
    };
    if !news.is_empty() && seen.reported.len() < REPORTED {
        seen.reported.extend(news.iter().map(|f| (f.what, f.index, f.expected)));
        let unuploaded = news.iter().filter(|f| f.what == What::Sub && f.expected == 0).count();
        let stuck = news.iter().filter(|f| f.dirty && !(f.what == What::Sub && f.expected == 0)).count();
        let missed = news.len() - unuploaded - stuck;
        MISSED.fetch_add(missed as u64, Ordering::Relaxed);
        STUCK.fetch_add(stuck as u64, Ordering::Relaxed);
        UNUPLOADED.fetch_add(unuploaded as u64, Ordering::Relaxed);
        // `12` a page against the copy's record, `12~` against this
        // module's first look, `12!` one the watch holds changed.
        let list = |what: What| {
            let mut out = String::new();
            for f in news.iter().filter(|f| f.what == what).take(SHOWN) {
                if !out.is_empty() {
                    out.push(',');
                }
                out.push_str(&f.index.to_string());
                if !f.recorded {
                    out.push('~');
                }
                if f.dirty {
                    out.push('!');
                }
            }
            out
        };
        let since_upload = UPLOADED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .and_then(|m| m.get(&(Arc::as_ptr(t) as usize)).copied())
            .map_or(-1, |f| frame.saturating_sub(f) as i64);
        tracing::warn!(
            frame,
            memory = format_args!("{memory:#x}"),
            bytes = len,
            w = t.width,
            h = t.height,
            layers = t.depth_or_layers,
            mips = t.mips,
            first_mip = t.first_mip,
            low = t.first_mip != 0,
            format = t.format,
            console_format = t.console_format,
            watch = match tracking {
                1 => "guarded",
                REPORTED_TRACKING => "reported",
                _ => "untracked",
            },
            missed,
            stuck,
            unuploaded,
            pages = %list(What::Page),
            subs = %list(What::Sub),
            pages_differing = news.iter().filter(|f| f.what == What::Page).count(),
            clean_at_first = news.iter().filter(|f| !f.first_dirty).count(),
            moved = news.iter().filter(|f| f.fresh != f.first_fresh).count(),
            pages_checked = p1 - p0,
            recorded_unmapped,
            stood_frames = news.iter().map(|f| frame.saturating_sub(f.since)).max().unwrap_or(0),
            since_upload,
            since_check = frame.saturating_sub(t.checked.load(Ordering::Relaxed)) as i64,
            live_slots = t.live_slots.load(Ordering::Relaxed),
            sampled = t.needed.load(Ordering::Relaxed),
            min_viewed_mip = t.min_viewed_mip.load(Ordering::Relaxed),
            repair,
            "metal texture verify: a copy differs from title memory"
        );
    }
    if !repair {
        t.uploading.store(false, Ordering::Release);
        return;
    }
    // Its upload names it in this submission: a copy out of the GPU's reach
    // goes back first, as for the frame's own uploads.
    super::note_used(t);
    if cfg.repair == Repair::All {
        // Nothing recorded: every viewed subresource is staged again.
        let mut st = t.state.lock().unwrap_or_else(|e| e.into_inner());
        st.hashes.fill(0);
        st.page_hashes.fill(0);
    }
    let before = cmds.len();
    if guarded {
        // Every page of the range, as the watch gives them: those with
        // nothing mapped apart (they read as zeros).
        let (mut copy, mut zero) = (Vec::new(), Vec::new());
        for p in p0..p1 {
            let (a, b) = ((p * page).max(start), ((p + 1) * page).min(end));
            if a < b {
                (if crate::texture::committed(a as *const u8, b - a) { &mut copy } else { &mut zero }).push((a, b));
            }
        }
        t.detile_dirty_inner(Some(t), true, true, &copy, &zero, 0, cmds, batch);
    } else {
        // 1 says no sample was readable, which ends the upload early.
        t.detile_dirty_inner(Some(t), false, true, &[], &[], if sum_now == 1 { 0 } else { sum_now }, cmds, batch);
    }
    if cmds.len() != before {
        REPAIRED.fetch_add(1, Ordering::Relaxed);
    }
    // The copy holds what was read now (or its upload failed and counts in
    // `tex_upload_fails`): differences from here on are new ones.
    seen.pages.copy_from_slice(&fresh);
    seen.suspects.clear();
    seen.reported.clear();
}
