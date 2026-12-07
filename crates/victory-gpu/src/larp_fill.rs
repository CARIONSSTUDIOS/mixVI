//! mac: the order larp's streamed-texture fill takes its locks in. Plain std,
//! so its rule's test runs anywhere: `crate::metal` is Windows only, and the
//! cycle this fixes was found in a run, not on a host.
//!
//! A fill is one `drain` of larp's completed changes
//! ([`crate::metal::larp_textures::drain`]): it reads the port's handle state,
//! makes and uploads a Metal texture for each change, and records the results
//! back in the handle state. Two locks meet there:
//!
//! * the port's handle state (`larp_textures::STATE`), one mutex;
//! * the memory table's build lock (`metal::memory::BUILDING`), which the
//!   fill's own memory work takes for write and a slot sync takes for read.
//!
//! The fill's memory work is `StagingChunk::acquire`
//! (`metal::texture`): a chunk the pool has is free, one Metal cannot pool is
//! a `VirtualAlloc` + `memory::wrap`, and `memory::wrap` takes
//! `BUILDING.write()`. A slot sync
//! (`descriptor::metal::sync_changed_serial`) holds `BUILDING.read()` and a
//! slot stripe while it resolves each slot's texture through
//! `metal::texture::texture_of`, which takes the handle state. So holding the
//! handle state across the fill's memory work is a cycle:
//!
//! ```text
//! fill:   STATE -> BUILDING.write      (StagingChunk::acquire -> memory::wrap)
//! sync:   BUILDING.read -> STATE       (sync_changed_serial -> texture_of)
//! ```
//!
//! One fill on one thread and one slot sync on another, and both stop: the
//! fill waits for a `BUILDING.write` the sync holds for read, and the sync
//! waits for the state the fill holds. That is the `c6-a` freeze, named by
//! `VICTORY_METAL_STALL_DIAGNOSTICS=1` at frame 2876: the submit worker in
//! `site="detile"` holding the state, two recording threads in
//! `site="resolve"` waiting for it while holding `BUILDING.read`, a title
//! thread in `site="unwrap"` behind them for `BUILDING.write`, and the
//! title's own 30 s frame watchdog killing the game.
//!
//! A third lock joins them at the drain's line, because the 5 s line asks the
//! port's allocator (larp's pager, `crate::larp_pager`) for its own counters,
//! and that allocator holds its state while it hands pages back to the memory
//! table (`free_map` -> `decommit` -> `metal_memory_unmapping_physical` ->
//! `memory::unwrap_deferred` -> `BUILDING.write`). A drain that printed its
//! line under the handle state closed a second cycle, the `c7-a` freeze at
//! frame 5677:
//!
//! ```text
//! drain:  STATE -> pager STATE        (install -> report -> larp_pager::line)
//! pager:  pager STATE -> BUILDING.write  (free_map -> decommit -> unwrap_deferred)
//! sync:   BUILDING.read -> STATE      (sync_changed_serial -> texture_of)
//! ```
//!
//! [`fill`] is that rule as code: `take` runs under the state, `make` runs
//! with no lock held, `install` runs under the state again, and `after` runs
//! with no lock held either, for what the drain does with what the fill made
//! (its line, which reaches the pager). The tests below run the paths against
//! each other and hold the fill to it.

use std::sync::Mutex;

/// Runs one fill in four steps and returns what `make` produced.
///
/// `take` reads the handle state for what the changes need, `make` makes and
/// uploads their textures with **no lock held**, `install` records the
/// results back in the handle state, and `after` runs with no lock held.
/// Nothing but `take` and `install` may run under the state: `make`'s memory
/// work takes `metal::memory::BUILDING` for write, and a slot sync holds it
/// for read while it waits for the state; `after`'s work reaches the pager,
/// which holds its own state across that same write.
///
/// `hold` is called after each of the two locks and before the work, so the
/// stall report can name the thread holding the state (the module's own
/// `hold`), and nothing when it has no such report.
pub(crate) fn fill<S, T, M, H>(
    state: &Mutex<S>,
    hold: impl Fn() -> H,
    take: impl FnOnce(&mut S) -> T,
    make: impl FnOnce(&mut T) -> M,
    install: impl FnOnce(&mut S, &mut T, &mut M),
    after: impl FnOnce(&mut M),
) -> M {
    let mut taken = {
        let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
        let _held = hold();
        take(&mut state)
    };
    let mut made = make(&mut taken);
    {
        let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
        let _held = hold();
        install(&mut state, &mut taken, &mut made);
    }
    after(&mut made);
    made
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
    use std::sync::{Arc, Mutex, RwLock};
    use std::time::Duration;

    /// The three locks of a drain, a slot sync and the title's pager, as each
    /// of them takes them.
    struct Locks {
        state: Mutex<Vec<u32>>,
        building: RwLock<()>,
        /// larp's pager state (`crate::larp_pager::state`), which its line and
        /// its give-back both take.
        pager: Mutex<()>,
    }

    impl Locks {
        fn new() -> Self {
            Self { state: Mutex::new(Vec::new()), building: RwLock::new(()), pager: Mutex::new(()) }
        }
    }

    /// A thread the test does not join: the threads of a deadlocked pair never
    /// come back, and a `thread::scope` would wait for them instead of
    /// failing the test.
    fn detach(work: impl FnOnce() + Send + 'static) {
        std::thread::spawn(work);
    }

    /// What the fill's memory work does: a staging chunk Metal could not pool,
    /// which wraps the title's own allocation and so takes `BUILDING` for
    /// write (`metal::memory::wrap`).
    fn staging_chunk(locks: &Locks) {
        let _building = locks.building.write().unwrap_or_else(|e| e.into_inner());
    }

    /// Whether `done` says the threads finished inside `within`.
    fn finished(done: &Receiver<()>, within: Duration) -> bool {
        match done.recv_timeout(within) {
            Ok(()) => true,
            Err(RecvTimeoutError::Timeout) => false,
            Err(RecvTimeoutError::Disconnected) => true,
        }
    }

    #[test]
    fn a_fill_finishes_while_a_slot_sync_holds_the_build_lock_and_waits_for_the_state() {
        let locks = Arc::new(Locks::new());
        // The sync holds `BUILDING.read()` from here to the end of its work;
        // the fill holds the state only to take and to install, never across
        // its staging chunk.
        let (sync_ready_tx, sync_ready) = mpsc::channel();
        let (sync_go_tx, sync_go) = mpsc::channel::<()>();
        let (sync_done_tx, sync_done) = mpsc::channel::<()>();
        let (fill_done_tx, fill_done) = mpsc::channel::<()>();
        let (take_tx, taken) = mpsc::channel::<()>();
        let (take_go_tx, take_go) = mpsc::channel::<()>();
        let sync_locks = Arc::clone(&locks);
        detach(move || {
            let _building = sync_locks.building.read().unwrap_or_else(|e| e.into_inner());
            sync_ready_tx.send(()).expect("ready");
            // Asks for the state only once the fill is between its two holds,
            // so the fill is in `make` when the sync is in `texture_of`.
            let _ = sync_go.recv_timeout(Duration::from_secs(10));
            let _state = sync_locks.state.lock().unwrap_or_else(|e| e.into_inner());
            sync_done_tx.send(()).expect("done");
        });
        let fill_locks = Arc::clone(&locks);
        detach(move || {
            fill(
                &fill_locks.state,
                || (),
                |state| {
                    state.push(1);
                    take_tx.send(()).expect("taken");
                    // Held until the test has put the sync inside its read and
                    // in line for the state.
                    let _ = take_go.recv_timeout(Duration::from_secs(10));
                },
                |_taken| staging_chunk(&fill_locks),
                |_state, _taken, _made| {},
                |_made| {},
            );
            fill_done_tx.send(()).expect("done");
        });
        // The sync is inside its read; let the fill take the state, then let
        // the sync ask for it: from there the fill is in `make`.
        let _ = sync_ready.recv_timeout(Duration::from_secs(10));
        let _ = taken.recv_timeout(Duration::from_secs(10));
        let _ = sync_go_tx.send(());
        let _ = take_go_tx.send(());
        assert!(
            finished(&fill_done, Duration::from_secs(2)),
            "a fill held the handle state across its staging chunk again"
        );
        assert!(finished(&sync_done, Duration::from_secs(2)), "the slot sync never resolved its slot");
    }

    #[test]
    fn a_fill_that_holds_the_state_across_its_staging_chunk_never_finishes() {
        // The shape `drain` had before this rule: `with(|s| { ... make ... })`,
        // one hold of the state across the memory work. It is what froze c6-a,
        // and it is here so that the test above can be read as the fix and not
        // as a lock that happened to be free.
        let locks = Arc::new(Locks::new());
        let (sync_ready_tx, sync_ready) = mpsc::channel();
        let (sync_go_tx, sync_go) = mpsc::channel::<()>();
        let (sync_done_tx, sync_done) = mpsc::channel::<()>();
        let (fill_done_tx, fill_done) = mpsc::channel::<()>();
        let (take_tx, taken) = mpsc::channel::<()>();
        let (take_go_tx, take_go) = mpsc::channel::<()>();
        let sync_locks = Arc::clone(&locks);
        detach(move || {
            let _building = sync_locks.building.read().unwrap_or_else(|e| e.into_inner());
            sync_ready_tx.send(()).expect("ready");
            let _ = sync_go.recv_timeout(Duration::from_secs(10));
            let _state = sync_locks.state.lock().unwrap_or_else(|e| e.into_inner());
            sync_done_tx.send(()).expect("done");
        });
        let fill_locks = Arc::clone(&locks);
        detach(move || {
            // The old `drain`: the state held across the whole fill.
            {
                let mut state = fill_locks.state.lock().unwrap_or_else(|e| e.into_inner());
                state.push(1);
                take_tx.send(()).expect("taken");
                let _ = take_go.recv_timeout(Duration::from_secs(10));
                staging_chunk(&fill_locks);
            }
            fill_done_tx.send(()).expect("done");
        });
        let _ = sync_ready.recv_timeout(Duration::from_secs(10));
        let _ = taken.recv_timeout(Duration::from_secs(10));
        let _ = sync_go_tx.send(());
        let _ = take_go_tx.send(());
        assert!(
            !finished(&fill_done, Duration::from_millis(300)),
            "a fill holding the state across its staging chunk finished: the cycle is not what the test above breaks"
        );
        assert!(!finished(&sync_done, Duration::from_millis(0)), "the slot sync resolved a slot under a held state");
    }

    /// What the drain's line does under the state: the pager's own state
    /// (`crate::larp_pager::line`), which the pager holds while it gives the
    /// title's pages back.
    fn drain_line(locks: &Locks) {
        let _pager = locks.pager.lock().unwrap_or_else(|e| e.into_inner());
    }

    /// What the title's allocator does when it gives pages back: the pager's
    /// state, then the memory table's build lock for write (`free_map` ->
    /// `decommit` -> `metal_memory_unmapping_physical` -> `unwrap_deferred`).
    fn pager_gives_pages_back(locks: &Locks, holding: &Sender<()>) {
        let _pager = locks.pager.lock().unwrap_or_else(|e| e.into_inner());
        holding.send(()).expect("holding");
        let _building = locks.building.write().unwrap_or_else(|e| e.into_inner());
    }

    /// One drain, one pager giving pages back and one slot sync, handshaken
    /// into the interleaving `c7-a` froze in, with the line printed under the
    /// handle state (`under_the_state`, the order before this rule) or after it
    /// is released (the order [`fill`] keeps). Whether each finished.
    fn line_and_pager(under_the_state: bool) -> (Receiver<()>, Receiver<()>, Receiver<()>) {
        let locks = Arc::new(Locks::new());
        let (sync_ready_tx, sync_ready) = mpsc::channel();
        let (sync_go_tx, sync_go) = mpsc::channel::<()>();
        let (sync_done_tx, sync_done) = mpsc::channel::<()>();
        let (pager_go_tx, pager_go) = mpsc::channel::<()>();
        let (pager_held_tx, pager_held) = mpsc::channel::<()>();
        let (pager_done_tx, pager_done) = mpsc::channel::<()>();
        let (fill_done_tx, fill_done) = mpsc::channel::<()>();
        let (installing_tx, installing) = mpsc::channel::<()>();
        let (install_go_tx, install_go) = mpsc::channel::<()>();
        let sync_locks = Arc::clone(&locks);
        detach(move || {
            let _building = sync_locks.building.read().unwrap_or_else(|e| e.into_inner());
            sync_ready_tx.send(()).expect("ready");
            let _ = sync_go.recv_timeout(Duration::from_secs(10));
            let _state = sync_locks.state.lock().unwrap_or_else(|e| e.into_inner());
            sync_done_tx.send(()).expect("done");
        });
        let pager_locks = Arc::clone(&locks);
        detach(move || {
            let _ = pager_go.recv_timeout(Duration::from_secs(10));
            pager_gives_pages_back(&pager_locks, &pager_held_tx);
            pager_done_tx.send(()).expect("done");
        });
        let fill_locks = Arc::clone(&locks);
        detach(move || {
            fill(
                &fill_locks.state,
                || (),
                |state| state.push(1),
                |_taken| (),
                |_state, _taken, _made| {
                    installing_tx.send(()).expect("installing");
                    // Leaves `install` with the state still held, as the test
                    // needs: the sync asks for the state from here.
                    let _ = install_go.recv_timeout(Duration::from_secs(10));
                    if under_the_state {
                        drain_line(&fill_locks);
                    }
                },
                |_made| {
                    if !under_the_state {
                        drain_line(&fill_locks);
                    }
                },
            );
            fill_done_tx.send(()).expect("done");
        });
        // The sync holds the build lock for read; the pager takes its state and
        // asks for that same lock for write; the drain is in `install`, holding
        // the handle state when the sync asks for it.
        let _ = sync_ready.recv_timeout(Duration::from_secs(10));
        let _ = pager_go_tx.send(());
        let _ = pager_held.recv_timeout(Duration::from_secs(10));
        let _ = installing.recv_timeout(Duration::from_secs(10));
        let _ = sync_go_tx.send(());
        let _ = install_go_tx.send(());
        (fill_done, sync_done, pager_done)
    }

    #[test]
    fn a_drain_prints_its_line_while_a_pager_gives_pages_back_and_a_sync_waits_for_the_state() {
        // `c7-a`: the submit worker's drain took the handle state to print its
        // 5 s line, the title's pager held its own state giving pages back and
        // waited for `BUILDING.write`, and a recording thread held
        // `BUILDING.read` and waited for the handle state. The line runs with
        // the state released, so that cycle is not closed.
        let (fill_done, sync_done, pager_done) = line_and_pager(false);
        assert!(
            finished(&fill_done, Duration::from_secs(2)),
            "a drain printed its line under the handle state again"
        );
        assert!(finished(&sync_done, Duration::from_secs(2)), "the slot sync never resolved its slot");
        assert!(finished(&pager_done, Duration::from_secs(2)), "the pager never gave its pages back");
    }

    #[test]
    fn a_drain_that_prints_its_line_under_the_state_never_finishes() {
        // The line printed from `install`, as before this rule: the shape that
        // froze `c7-a` at frame 5677, here in 300 ms.
        let (fill_done, sync_done, pager_done) = line_and_pager(true);
        assert!(
            !finished(&fill_done, Duration::from_millis(300)),
            "a drain printing its line under the handle state finished: the cycle is not what the test above breaks"
        );
        assert!(!finished(&sync_done, Duration::from_millis(0)), "the slot sync resolved a slot under a held state");
        assert!(
            !finished(&pager_done, Duration::from_millis(0)),
            "the pager gave its pages back while the sync held the build lock for read"
        );
    }
}
