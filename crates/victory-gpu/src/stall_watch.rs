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
//! The rules are plain std, so their tests run everywhere.
#![cfg_attr(not(windows), allow(dead_code))]

use std::cell::RefCell;
use std::sync::Mutex;
use std::sync::OnceLock;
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
    /// The submit worker's detile of a `Refresh` job: it reads the title's
    /// pages, makes the staging memory for the copies and takes the texture
    /// map and larp's handle state. The worker holds `queue::UPLOAD_LOCK`
    /// across it, so this is the one site that names the job the stall
    /// diagnostic reports as phase "uploads".
    Detile,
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
            Self::Encode => "encode",
            Self::Commit => "commit",
            Self::Resolve => "resolve",
        }
    }
}

/// Whether `VICTORY_METAL_STALL_DIAGNOSTICS=1`, the switch the stall line and
/// this module share: neither does anything without it.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_METAL_STALL_DIAGNOSTICS"))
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
    if let Some((_, stack)) = SLOTS.lock().unwrap_or_else(|e| e.into_inner()).get_mut(index) {
        stack.enter(site, now);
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
        if let Some(index) = self.index
            && let Some((_, stack)) = SLOTS.lock().unwrap_or_else(|e| e.into_inner()).get_mut(index)
        {
            stack.leave();
        }
    }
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
    use super::{Site, Stack, held_out};
    use std::time::{Duration, Instant};

    const TWO_SECONDS: Duration = Duration::from_secs(2);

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
    fn every_site_has_its_own_name() {
        let sites = [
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
            Site::Encode,
            Site::Commit,
            Site::Resolve,
        ];
        let mut names: Vec<&str> = sites.iter().map(|site| site.name()).collect();
        let count = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), count);
    }
}
