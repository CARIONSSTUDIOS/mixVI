//! mac: where a frame's dirty textures are detiled, and which thread pays for
//! it (`VICTORY_METAL_ASYNC_UPLOAD`, and `VICTORY_DETILE_EARLY`, whose default
//! is the detile thread).
//!
//! `execute()` runs `upload_viewed()` before it submits any of a frame's
//! segments ([`crate::metal::queue`]), and that call detiles every dirty
//! viewed texture right there (`crate::metal::texture::refresh_viewed`). The
//! GPU has drained by then, so the wait is the GPU's idle time: 2.2 ms a frame
//! of 41.3, and 11.96 ms on the slow frames (2.1 of them a run, worst 180 ms),
//! where it is the same 10 ms the GPU sat idle (wave3-profile/analysis.md §3).
//!
//! `VICTORY_METAL_ASYNC_UPLOAD=1` moves that detile, and the submission of the
//! command buffer carrying its copies, to the thread that already commits
//! every buffer (`victory metal submit`). The render thread only enqueues a
//! `Refresh` job where it used to enqueue the `Uploads` job, so what the
//! title's thread does for the frame's full refresh is one push -- unless a
//! mid-frame partial upload on another thread is waiting for `UPLOAD_LOCK`
//! while the worker detiles, which pays what that call paid before.
//!
//! **Why the order holds.** Every command buffer of a frame, uploads and
//! draws alike, is committed by that one worker from one FIFO, and Metal's
//! queue runs the buffers serially in the order they were committed. The
//! render thread enqueues the `Refresh` where `execute()` enqueues `Uploads`
//! today -- before it pushes the frame's segments and pumps them
//! (`crate::metal::queue::execute`) -- so the `Refresh` sits ahead of that
//! frame's batches in the FIFO. The worker detiles and commits the uploads
//! while it holds that job, before it pops anything else, so a batch enqueued
//! after the `Refresh` cannot be committed before the copies its draws read.
//! The job takes a submission token like a batch -- and the enqueue holds
//! `memory::BUILDING` as the batches' does -- so a deferred unmap still waits
//! for the copy to have run.
//!
//! **`VICTORY_DETILE_EARLY` (the detile thread, on by default).** The order
//! above is the whole reason a batch waits for the detile: Metal runs buffers
//! in commit order, so a batch committed after the copies' buffer cannot
//! execute before them, and nothing else about a batch is owed the detile's
//! result -- a segment is encoded from words `pump` already cut, and no draw
//! resolves a texture until the GPU runs it. What the CPU wait does buy is that
//! the copies' buffer is committed only once its staging bytes exist. This
//! keeps the FIFO place and moves that wait off the frame: the detile is made
//! on a thread of its own (`crate::metal::queue`'s detile thread), started the
//! moment the `Refresh` job is enqueued, so it runs while the submit worker is
//! still committing what it has -- the frame before's tail, which is where the
//! GPU goes idle -- and the worker's `Refresh` job only commits copies that are
//! already made. The wait that is left, the field `detile_wait_ms` on the 5 s
//! line, is what the worker spent on them.
//!
//! **Why it is the default.** `w:detile` on the site line is the worker's
//! whole `Refresh` job -- 3.2 ms a frame in `c8-a`, 12.4 ms in its slowest
//! window -- and the detiling of bytes is 0.12 ms of it: with
//! `VICTORY_TEXCACHE_STATS=1` the same replay detiles 0.08 MiB a frame
//! (`cache-a`: 1,071 MiB over 13,449 frames, 1,577 ms of CPU, 1.47 ms a MiB).
//! Nothing is detiled twice for nothing either: `up_cnt=[0, 1.4, 0]` a frame,
//! no untracked poll ever finding a change, because the write watch and the
//! per-page hashes already skip what the title did not rewrite. The rest of
//! the job is the walk over the viewed textures, the page checks taken for
//! them and larp's fill of its handles (110-440 drains a 5 s window, 1.5 ms
//! each, 45.96 ms at worst in `c8-a`) -- CPU work that has to happen before
//! the frame's draws, and must not happen between the frame's batches on the
//! one thread that commits them. `VICTORY_DETILE_EARLY=0` puts it back on that
//! thread, which is what the switch meant before this became the default; with
//! `VICTORY_METAL_ASYNC_UPLOAD=0` as well the detile is the render thread's
//! again.
//!
//! The rules are plain std, so their tests run everywhere.
#![cfg_attr(not(windows), allow(dead_code))]

use std::ffi::OsStr;
use std::sync::OnceLock;

const ASYNC_UPLOAD: &str = "VICTORY_METAL_ASYNC_UPLOAD";
const EARLY: &str = "VICTORY_DETILE_EARLY";

/// Who detiles and uploads the frame's viewed textures, as the switches say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// The render thread detiles and enqueues the uploads itself, as it always
    /// has.
    Inline,
    /// The render thread enqueues a `Refresh` job; the submit worker detiles
    /// it and commits the uploads that produced before it pops anything else.
    Worker,
    /// The render thread enqueues the `Refresh` job in the same place and
    /// starts the detile on a thread of its own; the worker commits the copies
    /// that thread made, waiting for them only as long as they are not ready.
    Early,
}

/// Who detiles and uploads the frame's viewed textures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Route {
    /// Nothing became viewed and nothing is pending: this submission has no
    /// uploads at all.
    Nothing,
    /// The render thread detiles and enqueues the uploads itself, as it always
    /// has.
    Inline,
    /// The render thread enqueues a `Refresh` job; the submit worker detiles
    /// it and commits the uploads that produced before it pops anything else.
    Worker,
    /// The same `Refresh` job, for copies a thread of its own is making
    /// ([`Mode::Early`]).
    Early,
}

/// Which way `upload_viewed` takes: `full` for the frame's one full refresh
/// (a new frame), `pending` when something partial is waiting for this
/// submission (an untried texture, a material poll, a viewed-mip copy or a
/// larp handle's change), `mode` as [`mode`] returned.
///
/// Only the full refresh leaves the render thread. The partial ones are made by
/// a mid-frame `sync_heaps` precisely so that *this* submission's lists find
/// them (see `upload_viewed`'s comment on `refresh_untried`), they are rare,
/// and they are not the measured cost: leaving them inline keeps that path
/// exactly as it was.
pub(crate) fn route(full: bool, pending: bool, mode: Mode) -> Route {
    match (full, pending, mode) {
        (true, _, Mode::Early) => Route::Early,
        (true, _, Mode::Worker) => Route::Worker,
        (true, _, Mode::Inline) => Route::Inline,
        (false, true, _) => Route::Inline,
        (false, false, _) => Route::Nothing,
    }
}

/// Which switch is on, read once.
pub(crate) fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let async_upload = crate::switch::on(ASYNC_UPLOAD);
        let mode = mode_of(early_on(std::env::var_os(EARLY).as_deref(), async_upload), async_upload);
        match mode {
            Mode::Early => tracing::info!(
                "{EARLY}: the frame's dirty textures are detiled on a thread of their own, started where the \\
                 Refresh job is enqueued and committed by the submit worker in queue order before the frame's \\
                 batches, instead of by the worker between its own commits (=0 puts them back on the worker)"
            ),
            Mode::Worker => tracing::info!(
                "{ASYNC_UPLOAD}=1: the frame's dirty textures are detiled and committed as uploads on the submit \\
                 worker, in queue order, instead of on the render thread before the frame's first submission"
            ),
            Mode::Inline => {}
        }
        mode
    })
}

/// Whether the frame's detile leaves the submit worker (`EARLY`), given the
/// switch's value and whether the async route is on at all.
///
/// Unset is the default and it leaves the worker: what that job spends its
/// 3.2 ms a frame on is not the detiling of bytes (0.08 MiB a frame, 0.12 ms
/// of it) but the walk over the viewed textures, the page checks taken for
/// them and larp's fill of its handles, and none of that may sit between the
/// frame's batches on the one thread that commits them. `0` puts it back on
/// that thread, as it was before this became the default. Without the async
/// route the detile never reaches the worker to be placed anywhere else, so
/// there is nothing to move and the render thread keeps it.
fn early_on(early: Option<&OsStr>, async_upload: bool) -> bool {
    match early {
        Some(value) => value != "0",
        None => async_upload,
    }
}

/// [`mode`] of the two switches already read. The early one wins when both are
/// set: it is the same order with less of the detile on the paths that matter.
fn mode_of(early: bool, async_upload: bool) -> Mode {
    match (early, async_upload) {
        (true, _) => Mode::Early,
        (false, true) => Mode::Worker,
        (false, false) => Mode::Inline,
    }
}

/// What the front of the detile thread's results means for the frame whose
/// `Refresh` job the submit worker is on. The thread is handed frames in the
/// order their jobs were enqueued and hands them back in the same order, so the
/// front is either this frame's, one that is already past, or one that is not
/// yet -- and each of those has exactly one thing the worker may do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Front {
    /// Nothing is made yet: wait for it.
    Nothing,
    /// This frame's copies, ready to commit.
    Its,
    /// A later frame's: this one's was never asked for, so the worker makes it.
    Later,
    /// An earlier frame's, whose job will never come back for it: drop it.
    Older,
}

/// [`Front`] of a result queue whose front is `made` (`None` when it is empty),
/// for the frame `frame`.
pub(crate) fn front(made: Option<u64>, frame: u64) -> Front {
    match made {
        None => Front::Nothing,
        Some(made) if made == frame => Front::Its,
        Some(made) if made > frame => Front::Later,
        Some(_) => Front::Older,
    }
}

#[cfg(test)]
mod tests {
    use super::{Front, Mode, Route, early_on, front, mode_of, route};
    use std::ffi::OsStr;

    /// The route the launcher runs (`VICTORY_METAL_ASYNC_UPLOAD=1`) puts the
    /// frame's detile on the detile thread without being told to, and `0` is
    /// the worker it was on before that became the default.
    #[test]
    fn the_detile_leaves_the_submit_worker_unless_it_is_told_not_to() {
        // Unset, with the async route on: the detile thread.
        assert!(early_on(None, true));
        assert_eq!(mode_of(early_on(None, true), true), Mode::Early);
        // Unset, without it: the render thread has the detile already, so there
        // is nothing for the worker to place.
        assert!(!early_on(None, false));
        assert_eq!(mode_of(early_on(None, false), false), Mode::Inline);
        // `0`: the submit worker again, as before this was the default.
        assert!(!early_on(Some(OsStr::new("0")), true));
        assert_eq!(mode_of(early_on(Some(OsStr::new("0")), true), true), Mode::Worker);
        // `0` on both: the render thread.
        assert_eq!(mode_of(early_on(Some(OsStr::new("0")), false), false), Mode::Inline);
        // Any other value keeps the meaning the switch always had: on.
        for value in ["", "1", "true", "yes", "2"] {
            assert!(early_on(Some(OsStr::new(value)), true), "{value:?}");
            assert_eq!(mode_of(early_on(Some(OsStr::new(value)), true), true), Mode::Early, "{value:?}");
        }
    }

    #[test]
    fn the_full_refresh_leaves_the_render_thread_only_under_a_switch() {
        assert_eq!(route(true, false, Mode::Inline), Route::Inline);
        assert_eq!(route(true, false, Mode::Worker), Route::Worker);
        assert_eq!(route(true, false, Mode::Early), Route::Early);
        // Untried textures waiting make no difference: the full refresh takes
        // them all, wherever it runs.
        assert_eq!(route(true, true, Mode::Inline), Route::Inline);
        assert_eq!(route(true, true, Mode::Worker), Route::Worker);
        assert_eq!(route(true, true, Mode::Early), Route::Early);
    }

    #[test]
    fn a_mid_frame_partial_upload_stays_on_the_render_thread() {
        // It exists so that this submission's own lists find it: same
        // thread, before this submission's batches, whatever the switch.
        for mode in [Mode::Inline, Mode::Worker, Mode::Early] {
            assert_eq!(route(false, true, mode), Route::Inline, "{mode:?}");
        }
    }

    #[test]
    fn nothing_pending_uploads_nothing() {
        for mode in [Mode::Inline, Mode::Worker, Mode::Early] {
            assert_eq!(route(false, false, mode), Route::Nothing, "{mode:?}");
        }
    }

    #[test]
    fn the_early_switch_wins_when_both_are_set() {
        assert_eq!(mode_of(false, false), Mode::Inline);
        assert_eq!(mode_of(false, true), Mode::Worker);
        assert_eq!(mode_of(true, false), Mode::Early);
        assert_eq!(mode_of(true, true), Mode::Early);
    }

    #[test]
    fn the_result_queue_only_ever_offers_this_frames_copies() {
        // The frame the worker is on, with that frame's result at the front:
        // the one case it may commit.
        assert_eq!(front(Some(41), 41), Front::Its);
        // An empty queue is a wait, never a "nothing to do".
        assert_eq!(front(None, 41), Front::Nothing);
        // A frame the thread has run past, whose job was never enqueued: the
        // worker makes the copies itself rather than waiting for ever.
        assert_eq!(front(Some(42), 41), Front::Later);
        assert_eq!(front(Some(100), 41), Front::Later);
        // A frame the worker is already past, whose copies nobody will commit:
        // they are dropped and the next one looked at, not committed.
        assert_eq!(front(Some(40), 41), Front::Older);
    }

    #[test]
    fn the_worker_walks_the_results_in_the_order_they_were_asked_for() {
        // Three frames handed over in order (7, 8, 9) and taken by their own
        // jobs in the same order: the front is that frame's every time, and the
        // queue behind it is never mistaken for it.
        let mut made: Vec<u64> = vec![7, 8, 9];
        for frame in [7u64, 8, 9] {
            assert_eq!(front(made.first().copied(), frame), Front::Its, "frame {frame}");
            made.remove(0);
        }
        assert_eq!(front(made.first().copied(), 9), Front::Nothing, "drained");
    }
}
