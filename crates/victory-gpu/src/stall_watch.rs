//! mac: where a thread is when the frame counter stops
//! (`VICTORY_METAL_STALL_DIAGNOSTICS=1`, off by default).
//!
//! The stall diagnostic in [`crate::metal::queue`] says what the submit worker
//! and the GPU were doing eight seconds into a stall. In the four crashes of
//! the wave series that carried it (`wave6-a`, `wave4-a`, `overlap/a`,
//! `overlap/a2`) the answer was "nothing": everything committed had finished,
//! nothing was owed, no queue was blocked and no present was outstanding - and
//! in three of the four the submit worker was asleep with an empty queue. What
//! that line cannot say is where the *title's* frame thread is, which is the
//! thread that stopped, and ours logs nothing at all while it is inside one of
//! our calls. A stall therefore reads as silence.
//!
//! This module keeps one beacon per thread: the [`Site`] it entered and when.
//! A [`Mark`] sets it and restores the outer one when it drops, so the phases
//! of `execute()`, the two waits a frame can sleep in and the title's memory
//! wrap nest as they run. The diagnostics thread prints, once for each thread,
//! the sites that thread has been in for [`LIMIT`], which names the phase or
//! the lock a stall happened in from one run, with nothing logged anywhere
//! unless the frame counter has already stopped.
//!
//! What "stuck now" cannot say is where a frame's own time goes, which is the
//! question a build that misses 30 fps has: a thread that spends 8 ms in a site
//! every frame is never stuck in it. So a [`Mark`] also adds its lifetime to
//! the counters of its site ([`Counters`]), split by the kind of thread it ran
//! on (the title's, or the submit worker's), and [`report`] prints the window's
//! totals every 5 s ([`line`]) under the same `VICTORY_PERF_STATS=1` that
//! carries `crate::pass_stats`. A site that a thread enters inside another
//! (`pump` in `execute`) says which one on the line, so nobody adds the rows up
//! twice. With the switch off a mark costs one load of a `OnceLock` and nothing
//! else.
//!
//! The rules are plain std, so their tests run everywhere.
#![cfg_attr(not(windows), allow(dead_code))]

use std::cell::{Cell, RefCell};
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::time::{Duration, Instant};

/// How long a thread may sit in one site before the stall log names it.
pub(crate) const LIMIT: Duration = Duration::from_secs(2);

/// A place on the frame path a thread can be found in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Site {
    /// Not in one: a thread between calls, of ours or of the title's.
    Idle,
    /// `queue::execute`, from `complete()` to the end of `pump`.
    Execute,
    /// Paying the GPU work that has finished.
    Complete,
    /// Copying back the pages shaders wrote through the page table.
    DrainBitmap,
    /// Bringing the descriptor heaps up to date with the title's bytes. Holds
    /// `memory::BUILDING` for read.
    SyncHeaps,
    /// The frame's uploads, and the [`crate::metal::queue`] `UPLOAD_LOCK`
    /// taken for them.
    UploadViewed,
    /// Inside `upload_viewed`, waiting for that lock.
    UploadLock,
    /// Waiting for the queue's own state lock.
    State,
    /// Running the held work the queue can run now.
    Pump,
    /// A present, from the caller's enqueue to the submit worker's hand-off.
    Present,
    /// At the present cap, waiting for one of the two outstanding presents.
    PresentCap,
    /// In `flush_submits`, waiting for the submit worker to reach its `Sync`.
    Flush,
    /// Inside the title's wrap of its own memory, which takes
    /// `memory::BUILDING` for write.
    Wrap,
    /// Inside the title's unwrap of its own memory, which takes
    /// `memory::BUILDING` for write.
    Unwrap,
    /// A frame's detile of a `Refresh` job: it reads the title's pages, makes
    /// the staging memory for the copies and takes the texture map and larp's
    /// handle state. Whoever runs it holds `queue::UPLOAD_LOCK` across it --
    /// the submit worker, which also names the job the stall diagnostic
    /// reports as phase "uploads", or the detile thread
    /// (`VICTORY_DETILE_EARLY=1`).
    Detile,
    /// The submit worker's `Refresh` job waiting for the copies the detile
    /// thread is making (`VICTORY_DETILE_EARLY=1`). It is the one wait of the
    /// worker's that no work of ours on the same thread bounds, so a stall here
    /// is the detile thread's, not the worker's.
    DetileWait,
    /// A command buffer being encoded and committed on the submit worker
    /// (`m.submit` / `m.submit_words`). On the native side the whole encode
    /// runs under one `submit_lock`, so this also names a worker waiting for
    /// it.
    Encode,
    /// The submit worker's bookkeeping of what a commit owes: the completion
    /// order, the serials and the queue state it pumps after.
    Commit,
    /// The title's resolution of a memory address to a texture, which is a
    /// slot rebuilt from the texture map and larp's handle state: the site a
    /// recording thread waits in when one of those is held by the worker.
    Resolve,
}

impl Site {
    /// The name the stall line prints.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Execute => "execute",
            Self::Complete => "complete",
            Self::DrainBitmap => "drain_bitmap",
            Self::SyncHeaps => "sync_heaps",
            Self::UploadViewed => "upload_viewed",
            Self::UploadLock => "upload_lock",
            Self::State => "state",
            Self::Pump => "pump",
            Self::Present => "present",
            Self::PresentCap => "present_cap",
            Self::Flush => "flush",
            Self::Wrap => "wrap",
            Self::Unwrap => "unwrap",
            Self::Detile => "detile",
            Self::DetileWait => "detile_wait",
            Self::Encode => "encode",
            Self::Commit => "commit",
            Self::Resolve => "resolve",
        }
    }
}

/// Every site, so that whoever holds a lock can keep its site in an atomic
/// ([`hold`]) and the report can still name it. One place, so that the sites'
/// names and their places cannot drift apart.
const SITES: [Site; 19] = [
    Site::Idle,
    Site::Execute,
    Site::Complete,
    Site::DrainBitmap,
    Site::SyncHeaps,
    Site::UploadViewed,
    Site::UploadLock,
    Site::State,
    Site::Pump,
    Site::Present,
    Site::PresentCap,
    Site::Flush,
    Site::Wrap,
    Site::Unwrap,
    Site::Detile,
    Site::DetileWait,
    Site::Encode,
    Site::Commit,
    Site::Resolve,
];

impl Site {
    /// The site at `index` in [`SITES`], or [`Site::Idle`] past its end.
    fn at(index: u8) -> Self {
        SITES.get(usize::from(index)).copied().unwrap_or(Self::Idle)
    }

    /// This site's place in [`SITES`].
    fn index(self) -> u8 {
        SITES.iter().position(|&site| site == self).map_or(0, |place| place as u8)
    }
}

/// The kind of thread a [`Mark`] ran on: the title's own, or the submit
/// worker's. Most sites are one or the other by construction (`wrap`,
/// `unwrap` and `execute` on the title, `encode`, `commit` and `detile` on the
/// worker); the ones they share are the waits, and whose wait it was is the
/// question a frame that misses its budget turns on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A thread that is not the submit worker: the title's frame thread, or
    /// one of its workers threading through a wrap or a resolve.
    Title,
    /// The submit worker, which encodes and commits the frame's command
    /// buffers ([`note_worker`]).
    Worker,
}

impl Kind {
    /// How many there are: one per row of the counters.
    const COUNT: usize = 2;

    /// The kind at `index` in the counters.
    fn at(index: usize) -> Self {
        if index == Kind::Worker.index() { Self::Worker } else { Self::Title }
    }

    /// This kind's row in the counters.
    fn index(self) -> usize {
        self as usize
    }
}

thread_local! {
    /// Whether this thread is the submit worker ([`note_worker`]).
    static WORKER: Cell<bool> = const { Cell::new(false) };
}

/// Records that the calling thread is the submit worker, the one that encodes
/// and commits the frame's command buffers: `metal::queue` calls this where it
/// publishes its thread's id. A thread is one kind for its whole life.
pub(crate) fn note_worker() {
    WORKER.with(|worker| worker.set(true));
}

/// The kind of thread this is.
fn kind() -> Kind {
    if WORKER.with(|worker| worker.get()) { Kind::Worker } else { Kind::Title }
}

/// A lock of ours that a stall can be *in* without any site naming it: a
/// thread waiting for it sits in another thread's site, so the report says who
/// holds it and where that thread was when it took it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lock {
    /// larp's handle state (`metal::larp_textures::STATE`). A drain holds it
    /// while it makes and uploads the textures of the changes it took, and
    /// every view of a handle takes it (`texture`, `note_view`, `landed`). A
    /// recording thread that waits for it holds `memory::BUILDING` for read,
    /// which is the cycle `c6-a` froze in.
    LarpState,
    /// larp's allocator of streamed memory (`larp_pager::STATE`, and the
    /// pending pages beside it). It is held while the allocator hands pages
    /// back to the title, which wraps and unwraps them and so takes
    /// `memory::BUILDING` for write; the drain's 5 s line takes it, which is
    /// how the cycle `c7-a` froze in met the one above.
    LarpPager,
}

impl Lock {
    /// How many there are: one per row of the tables below, and one per lock
    /// in [`Lock::ALL`] (which does not compile if the two part).
    pub(crate) const COUNT: usize = 2;

    /// Every lock, for a report that names the holder of each.
    pub(crate) const ALL: [Self; Self::COUNT] = [Self::LarpState, Self::LarpPager];

    /// The name the stall line prints.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::LarpState => "larp_state",
            Self::LarpPager => "larp_pager",
        }
    }

}

/// Who holds each [`Lock`], 0 for nobody, the site that thread was in when it
/// took it, and when it did (milliseconds since [`epoch`]). Atomics rather
/// than a mutex: `hold` runs on every acquisition of a lock the diagnostic is
/// watching, and it must not itself become a wait.
static HELD_THREAD: [AtomicU32; Lock::COUNT] = [const { AtomicU32::new(0) }; Lock::COUNT];
static HELD_SITE: [AtomicU8; Lock::COUNT] = [const { AtomicU8::new(0) }; Lock::COUNT];
static HELD_AT: [AtomicU64; Lock::COUNT] = [const { AtomicU64::new(0) }; Lock::COUNT];

/// The clock the holders' ages are measured from.
fn epoch() -> Instant {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}

/// Records that this thread now holds `lock`, and the site it was in when it
/// took it, until the returned guard drops. Bind it to a name
/// (`let _held = …`), after the lock and before the work, so the record is
/// cleared before the lock is let go.
pub(crate) fn hold(lock: Lock) -> Hold {
    if !on() {
        return Hold { slot: None };
    }
    let index = lock as usize;
    let site = current_site();
    HELD_SITE[index].store(site.index(), Ordering::Relaxed);
    HELD_AT[index].store(epoch().elapsed().as_millis() as u64, Ordering::Relaxed);
    HELD_THREAD[index].store(thread_id(), Ordering::Release);
    Hold { slot: Some(index) }
}

/// What [`hold`] returns: the lock is nobody's when this drops.
pub(crate) struct Hold {
    /// The lock's row in the tables, or `None` when the switch is off.
    slot: Option<usize>,
}

impl Drop for Hold {
    fn drop(&mut self) {
        if let Some(index) = self.slot {
            HELD_THREAD[index].store(0, Ordering::Release);
        }
    }
}

/// Who holds `lock` now, the site that thread was in when it took it, and how
/// long ago that was: what the stall line prints, or `None` where nobody holds
/// it (the diagnostic thread never waits for one to report a stall).
pub(crate) fn holder(lock: Lock) -> Option<(u32, &'static str, Duration)> {
    let index = lock as usize;
    let thread = HELD_THREAD[index].load(Ordering::Acquire);
    if thread == 0 {
        return None;
    }
    let site = Site::at(HELD_SITE[index].load(Ordering::Relaxed));
    let taken = Duration::from_millis(HELD_AT[index].load(Ordering::Relaxed));
    Some((thread, site.name(), epoch().elapsed().saturating_sub(taken)))
}

/// The site this thread is in now, [`Site::Idle`] between calls of ours.
fn current_site() -> Site {
    let index = slot();
    let slots = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    slots.get(index).and_then(|(_, stack)| stack.current()).map_or(Site::Idle, |(site, _)| site)
}

/// Whether `VICTORY_METAL_STALL_DIAGNOSTICS=1`, the switch the stall line and
/// this module share, or `VICTORY_PERF_STATS=1`, which asks for the sites'
/// totals ([`report`]): the marks are kept for either.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_METAL_STALL_DIAGNOSTICS") || perf())
}

/// Whether `VICTORY_PERF_STATS=1`, the one switch a timing run sets
/// (`crate::pass_stats::on` reads it too): the site totals are printed every
/// 5 s beside the frame summary's other lines.
fn perf() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("VICTORY_PERF_STATS");
        if on {
            tracing::info!(
                "VICTORY_PERF_STATS=1: every site a thread is marked in is totalled per site and \
                 per kind of thread, and printed every 5 s as `site time: frames=N \
                 <site>=<ms a frame>/<marks a frame> covered=<ms of the listed rows>`; `w:` is \
                 the submit worker's own time and `<` names the site a row ran inside \
                 (`pump<execute`), whose row already counts it"
            );
        }
        on
    })
}

/// The sites one thread entered, outermost first: entering `Site::Pump` inside
/// `Site::Execute` leaves both, and leaving the pump restores the execute.
#[derive(Default)]
struct Stack(Vec<(Site, Instant)>);

impl Stack {
    /// Enters `site` at `now`.
    fn enter(&mut self, site: Site, now: Instant) {
        self.0.push((site, now));
    }

    /// Leaves the innermost site, restoring the one under it.
    fn leave(&mut self) {
        self.0.pop();
    }

    /// The innermost site, and when it was entered.
    fn current(&self) -> Option<(Site, Instant)> {
        self.0.last().copied()
    }
}

/// Every thread's stack, by the slot [`slot`] gave it, with the id the log's
/// other lines call `thread`.
static SLOTS: Mutex<Vec<(u32, Stack)>> = Mutex::new(Vec::new());

thread_local! {
    /// This thread's index in [`SLOTS`], taken on its first mark.
    static SLOT: RefCell<Option<usize>> = const { RefCell::new(None) };
}

/// The thread this beacon belongs to, as Windows numbers it, or 0 where the
/// host has no such thing.
fn thread_id() -> u32 {
    #[cfg(windows)]
    {
        // SAFETY: a query of the calling thread's own id.
        unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// The calling thread's id as this module's lines print it, so a caller can
/// name its own thread in a line of its own (the submit worker does, so that
/// the sites above can be read against the job phase the queue reports).
pub(crate) fn thread() -> u32 {
    thread_id()
}

/// This thread's index in [`SLOTS`], made on first use.
fn slot() -> usize {
    SLOT.with(|slot| {
        let mut slot = slot.borrow_mut();
        *slot.get_or_insert_with(|| {
            let mut slots = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
            slots.push((thread_id(), Stack::default()));
            slots.len() - 1
        })
    })
}

/// Marks this thread as being at `site` until the returned guard drops, which
/// restores the site this thread was at before. Bind it to a name
/// (`let _at = …`), or it drops at once and marks nothing.
pub(crate) fn enter(site: Site) -> Mark {
    if !on() {
        return Mark { index: None };
    }
    let index = slot();
    let now = Instant::now();
    let outer = {
        let mut slots = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
        match slots.get_mut(index) {
            Some((_, stack)) => {
                let outer = stack.current().map_or(Site::Idle, |(site, _)| site);
                stack.enter(site, now);
                outer
            }
            None => Site::Idle,
        }
    };
    // A site a thread enters inside another: what its row says it is in.
    if outer != Site::Idle {
        COUNTERS.nested(site, outer);
    }
    Mark { index: Some(index) }
}

/// What [`enter`] returns: the thread leaves its site when this drops.
pub(crate) struct Mark {
    /// The thread's slot in [`SLOTS`], or `None` when the switch is off.
    index: Option<usize>,
}

impl Drop for Mark {
    fn drop(&mut self) {
        let Some(index) = self.index else { return };
        let now = Instant::now();
        let left = {
            let mut slots = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
            match slots.get_mut(index) {
                Some((_, stack)) => {
                    let left =
                        stack.current().map(|(site, since)| (site, now.saturating_duration_since(since)));
                    stack.leave();
                    left
                }
                None => None,
            }
        };
        // The mark's whole life, not the time its thread is still in it: what
        // a frame's own time is made of.
        if let Some((site, held)) = left
            && site != Site::Idle
        {
            COUNTERS.note(site, kind(), held);
        }
    }
}

/// A window's counters: for each site and each kind of thread the time the
/// marks in it came to and how many there were, and the site each nested one was
/// found inside. Atomics rather than a lock, and no allocation: a mark writes
/// here as it drops, on the frame path.
struct Counters {
    nanos: [[AtomicU64; SITES.len()]; Kind::COUNT],
    marks: [[AtomicU64; SITES.len()]; Kind::COUNT],
    inside: [AtomicU8; SITES.len()],
}

impl Counters {
    /// Nothing counted yet.
    const fn new() -> Self {
        Self {
            nanos: [const { [const { AtomicU64::new(0) }; SITES.len()] }; Kind::COUNT],
            marks: [const { [const { AtomicU64::new(0) }; SITES.len()] }; Kind::COUNT],
            inside: [const { AtomicU8::new(0) }; SITES.len()],
        }
    }

    /// One mark of `held` at `site` on a thread of `kind`: two atomics.
    fn note(&self, site: Site, kind: Kind, held: Duration) {
        let place = usize::from(site.index());
        self.nanos[kind.index()][place].fetch_add(held.as_nanos() as u64, Ordering::Relaxed);
        self.marks[kind.index()][place].fetch_add(1, Ordering::Relaxed);
    }

    /// `site` was entered while `parent` was running: that one's row is what
    /// counts its time.
    fn nested(&self, site: Site, parent: Site) {
        self.inside[usize::from(site.index())].store(parent.index(), Ordering::Relaxed);
    }

    /// The window as it stands, and this window over: what the 5 s line reads.
    fn take(&self) -> Totals {
        let mut totals = Totals::zeroed();
        for kind in 0..Kind::COUNT {
            for site in 0..SITES.len() {
                totals.nanos[kind][site] = self.nanos[kind][site].swap(0, Ordering::Relaxed);
                totals.marks[kind][site] = self.marks[kind][site].swap(0, Ordering::Relaxed);
            }
        }
        // Where a site nests is a fact about the code, not about this window:
        // kept, so a window that ran the site inside nothing still says it.
        for (place, inside) in totals.inside.iter_mut().enumerate() {
            *inside = self.inside[place].load(Ordering::Relaxed);
        }
        totals
    }
}

/// Every mark of the process writes these, one row per site and kind.
static COUNTERS: Counters = Counters::new();

/// A window's totals, as [`line`] reads them.
#[derive(Clone, PartialEq, Eq)]
struct Totals {
    nanos: [[u64; SITES.len()]; Kind::COUNT],
    marks: [[u64; SITES.len()]; Kind::COUNT],
    /// The site at each site's place, as [`Counters::inside`] left it, or
    /// [`Site::Idle`] where it has not been seen inside one.
    inside: [u8; SITES.len()],
}

impl Totals {
    /// Nothing counted.
    fn zeroed() -> Self {
        Self {
            nanos: [[0; SITES.len()]; Kind::COUNT],
            marks: [[0; SITES.len()]; Kind::COUNT],
            inside: [0; SITES.len()],
        }
    }

    /// The site `site` ran inside, where one saw it do so.
    fn parent(&self, site: Site) -> Option<Site> {
        match Site::at(self.inside[usize::from(site.index())]) {
            Site::Idle => None,
            parent => Some(parent),
        }
    }

    /// One row per site and kind the window ran, most time first: the marks of
    /// one site on one kind of thread are one row.
    fn rows(&self) -> Vec<Row> {
        let mut rows: Vec<Row> = Vec::new();
        for counters in 0..Kind::COUNT {
            let kind = Kind::at(counters);
            for site in SITES {
                let place = usize::from(site.index());
                let marks = self.marks[counters][place];
                if site == Site::Idle || marks == 0 {
                    continue;
                }
                rows.push(Row {
                    site,
                    kind,
                    nanos: self.nanos[counters][place],
                    marks,
                    inside: self.parent(site),
                });
            }
        }
        rows.sort_by(|a, b| {
            b.nanos.cmp(&a.nanos).then(b.marks.cmp(&a.marks)).then_with(|| a.label().cmp(&b.label()))
        });
        rows
    }
}

/// One site's time in a window on one kind of thread.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
    site: Site,
    kind: Kind,
    nanos: u64,
    marks: u64,
    /// The site this one ran inside, whose row already counts it.
    inside: Option<Site>,
}

impl Row {
    /// The row's name on the line: `w:` for the submit worker's own time, and
    /// `<parent` for a site that ran inside another.
    fn label(&self) -> String {
        let mut label = String::new();
        if self.kind == Kind::Worker {
            label.push_str("w:");
        }
        label.push_str(self.site.name());
        if let Some(inside) = self.inside {
            label.push('<');
            label.push_str(inside.name());
        }
        label
    }
}

/// Rows the site line lists.
const TOP: usize = 8;

/// The window's line: what each site cost a frame and how many marks of it a
/// frame had, most time first, and what the listed rows come to. `frames` is
/// what the window ran, so every number is per frame. A site nesting in another
/// keeps its own ms, which is also in that one's: `covered` therefore says where
/// the listed rows stop, not how much of the frame they account for.
fn line(totals: &Totals, frames: f64) -> String {
    let frames = frames.max(1.0);
    let rows = totals.rows();
    let listed = rows.len().min(TOP);
    let covered: u64 = rows.iter().take(listed).map(|row| row.nanos).sum();
    let per_frame = |nanos: u64| nanos as f64 / 1e6 / frames;
    let mut line = format!("site time: frames={}", frames.round() as u64);
    for row in rows.iter().take(listed) {
        line.push_str(&format!(
            "  {}={:.2}/{:.2}",
            row.label(),
            per_frame(row.nanos),
            row.marks as f64 / frames
        ));
    }
    line.push_str(&format!("  covered={:.2}", per_frame(covered)));
    line
}

/// Prints the window's site line and starts the counters over
/// (`VICTORY_PERF_STATS`): called from the Metal backend's 5 s frame summary,
/// beside the per-program GPU time.
pub(crate) fn report(frames: f64) {
    if !perf() {
        return;
    }
    let text = line(&COUNTERS.take(), frames);
    tracing::info!("{text}");
}

/// Every thread that has been in one site for at least `limit`, longest first,
/// as `(thread id, site name, how long)`: what the stall line prints.
pub(crate) fn stuck(limit: Duration) -> Vec<(u32, &'static str, Duration)> {
    stuck_at(Instant::now(), limit)
}

/// [`stuck`] against a clock the caller names, so the rule can be tested.
fn stuck_at(now: Instant, limit: Duration) -> Vec<(u32, &'static str, Duration)> {
    let slots = SLOTS.lock().unwrap_or_else(|e| e.into_inner());
    let mut found: Vec<(u32, &'static str, Duration)> = slots
        .iter()
        .filter_map(|&(id, ref stack)| {
            let (site, held) = held_out(stack.current(), now, limit)?;
            Some((id, site.name(), held))
        })
        .collect();
    found.sort_unstable_by_key(|&(_, _, held)| std::cmp::Reverse(held));
    found
}

/// How long `current` has been held at `now`, when that is at least `limit` and
/// it is not [`Site::Idle`]: the one rule this module has, so one test.
fn held_out(current: Option<(Site, Instant)>, now: Instant, limit: Duration) -> Option<(Site, Duration)> {
    let (site, since) = current?;
    if site == Site::Idle {
        return None;
    }
    let held = now.saturating_duration_since(since);
    (held >= limit).then_some((site, held))
}

#[cfg(test)]
mod tests {
    use super::{
        COUNTERS, Counters, Kind, Lock, SITES, Site, Stack, Totals, enter, held_out, hold, holder,
        line, on,
    };
    use std::time::{Duration, Instant};

    const TWO_SECONDS: Duration = Duration::from_secs(2);

    /// `count` marks at `site` on a `kind` thread, each of them `each` long.
    fn marks(counters: &Counters, site: Site, kind: Kind, count: u32, each: Duration) {
        for _ in 0..count {
            counters.note(site, kind, each);
        }
    }

    /// The row of a site on a kind of thread, as `Totals` keeps it.
    fn cell(totals: &Totals, site: Site, kind: Kind) -> (u64, u64) {
        let place = usize::from(site.index());
        (totals.nanos[kind.index()][place], totals.marks[kind.index()][place])
    }

    #[test]
    fn a_window_totals_each_site_and_kind_and_then_starts_over() {
        let counters = Counters::new();
        marks(&counters, Site::Encode, Kind::Worker, 2, Duration::from_millis(15));
        marks(&counters, Site::Pump, Kind::Title, 1, Duration::from_millis(5));
        marks(&counters, Site::Pump, Kind::Worker, 1, Duration::from_millis(3));
        let window = counters.take();
        assert_eq!(cell(&window, Site::Encode, Kind::Worker), (30_000_000, 2));
        assert_eq!(cell(&window, Site::Pump, Kind::Title), (5_000_000, 1));
        assert_eq!(cell(&window, Site::Pump, Kind::Worker), (3_000_000, 1));
        assert_eq!(cell(&window, Site::Complete, Kind::Title), (0, 0));
        // The line has read the window: the next one starts at nothing.
        let next = counters.take();
        assert!(next.nanos.iter().all(|kind| kind.iter().all(|&nanos| nanos == 0)));
        assert!(next.marks.iter().all(|kind| kind.iter().all(|&marks| marks == 0)));
    }

    #[test]
    fn the_line_is_ms_and_marks_a_frame_most_time_first() {
        let counters = Counters::new();
        counters.nested(Site::Complete, Site::Execute);
        marks(&counters, Site::Encode, Kind::Worker, 6, Duration::from_millis(5));
        marks(&counters, Site::Execute, Kind::Title, 3, Duration::from_millis(12));
        marks(&counters, Site::Complete, Kind::Title, 3, Duration::from_micros(500));
        assert_eq!(
            line(&counters.take(), 3.0),
            "site time: frames=3  execute=12.00/1.00  w:encode=10.00/2.00  \
             complete<execute=0.50/1.00  covered=22.50"
        );
    }

    #[test]
    fn one_site_on_two_kinds_of_thread_is_two_rows() {
        let counters = Counters::new();
        marks(&counters, Site::Pump, Kind::Title, 1, Duration::from_millis(7));
        marks(&counters, Site::Pump, Kind::Worker, 2, Duration::from_millis(4));
        assert_eq!(
            line(&counters.take(), 1.0),
            "site time: frames=1  w:pump=8.00/2.00  pump=7.00/1.00  covered=15.00"
        );
    }

    #[test]
    fn where_a_site_nests_outlives_the_window_it_was_seen_in() {
        let counters = Counters::new();
        counters.nested(Site::Pump, Site::Execute);
        marks(&counters, Site::Pump, Kind::Title, 1, Duration::from_millis(3));
        assert!(line(&counters.take(), 1.0).contains("pump<execute=3.00/1.00"));
        // Where a site nests is a fact about the code: a window that ran no
        // pump still says the one it runs in.
        assert_eq!(counters.take().parent(Site::Pump), Some(Site::Execute));
    }

    #[test]
    fn only_the_top_eight_rows_are_listed() {
        let counters = Counters::new();
        let sites = [
            Site::Execute,
            Site::Complete,
            Site::DrainBitmap,
            Site::SyncHeaps,
            Site::UploadViewed,
            Site::UploadLock,
            Site::State,
            Site::Pump,
            Site::Present,
            Site::PresentCap,
        ];
        for (place, site) in sites.iter().enumerate() {
            marks(&counters, *site, Kind::Title, 1, Duration::from_millis(10 - place as u64));
        }
        let listed = line(&counters.take(), 1.0);
        // Ten sites, the slowest eight listed, and `covered` is those eight:
        // 10+9+8+7+6+5+4+3.
        assert!(listed.ends_with("pump=3.00/1.00  covered=52.00"), "{listed}");
        assert!(!listed.contains("present"), "{listed}");
    }

    #[test]
    fn a_window_with_nothing_is_only_its_cover() {
        assert_eq!(line(&Totals::zeroed(), 0.0), "site time: frames=1  covered=0.00");
        assert_eq!(line(&Totals::zeroed(), 150.0), "site time: frames=150  covered=0.00");
    }

    #[test]
    fn a_mark_with_the_switch_off_totals_nothing() {
        // `enter` names no slot without either switch, so nothing reaches the
        // counters: the whole cost of a mark when off. Skipped in a run that
        // sets one of them.
        if on() {
            return;
        }
        drop(enter(Site::Pump));
        let totals = COUNTERS.take();
        assert!(totals.marks.iter().all(|kind| kind.iter().all(|&marks| marks == 0)));
    }

    #[test]
    fn a_site_under_the_limit_is_not_reported() {
        let at = Instant::now();
        let current = Some((Site::Pump, at));
        assert_eq!(held_out(current, at, TWO_SECONDS), None);
        assert_eq!(held_out(current, at + Duration::from_millis(1999), TWO_SECONDS), None);
    }

    #[test]
    fn a_site_at_or_over_the_limit_is_reported_with_its_age() {
        let at = Instant::now();
        let current = Some((Site::SyncHeaps, at));
        assert_eq!(
            held_out(current, at + TWO_SECONDS, TWO_SECONDS),
            Some((Site::SyncHeaps, TWO_SECONDS))
        );
        let later = at + Duration::from_secs(30);
        assert_eq!(held_out(current, later, TWO_SECONDS), Some((Site::SyncHeaps, Duration::from_secs(30))));
    }

    #[test]
    fn a_thread_between_calls_is_never_reported() {
        // The dump must not name the threads that are simply idle, or every
        // one of them would be reported on every stall.
        let at = Instant::now();
        assert_eq!(held_out(Some((Site::Idle, at)), at + Duration::from_secs(60), TWO_SECONDS), None);
        assert_eq!(held_out(None, at + Duration::from_secs(60), TWO_SECONDS), None);
    }

    #[test]
    fn leaving_a_site_restores_the_one_under_it() {
        // `execute` -> `pump` -> back to `execute`, and only then idle: the
        // stack is what makes a nested mark report the phase it is really in.
        let start = Instant::now();
        let mut stack = Stack::default();
        assert_eq!(stack.current(), None);
        stack.enter(Site::Execute, start);
        stack.enter(Site::Pump, start + Duration::from_millis(10));
        assert_eq!(stack.current(), Some((Site::Pump, start + Duration::from_millis(10))));
        stack.leave();
        assert_eq!(stack.current(), Some((Site::Execute, start)));
        stack.leave();
        assert_eq!(stack.current(), None);
    }

    #[test]
    fn every_site_has_its_own_name_and_its_own_place() {
        let mut names: Vec<&str> = SITES.iter().map(|site| site.name()).collect();
        let count = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), count);
        // A holder keeps its site as a place in `SITES`, so the places and the
        // sites have to be one to one.
        for (place, &site) in SITES.iter().enumerate() {
            assert_eq!(usize::from(site.index()), place);
            assert_eq!(Site::at(place as u8), site);
        }
        assert_eq!(Site::at(u8::MAX), Site::Idle);
    }

    #[test]
    fn every_lock_has_its_own_name_and_its_own_row() {
        // `hold` keeps a lock's owner at the lock's place in the tables, so the
        // places and the locks have to be one to one.
        for (row, &lock) in Lock::ALL.iter().enumerate() {
            assert_eq!(lock as usize, row);
        }
        let mut names: Vec<&str> = Lock::ALL.iter().map(|lock| lock.name()).collect();
        let count = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), count);
        assert_eq!(Lock::COUNT, Lock::ALL.len());
    }

    #[test]
    fn a_lock_nobody_holds_is_not_reported() {
        // The holder's thread id is the host's 0 without Windows (`thread_id`),
        // and 0 is "nobody", so this is the empty case only: the record itself
        // needs a Windows thread id to have one.
        assert_eq!(holder(Lock::LarpState), None);
        drop(hold(Lock::LarpState));
        assert_eq!(holder(Lock::LarpState), None);
    }
}
