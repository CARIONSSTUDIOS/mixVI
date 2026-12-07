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
//! [`fill`] is that rule as code: `take` runs under the state, `make` runs
//! with no lock held, `install` runs under the state again. The tests below
//! run the two paths against each other and hold the fill to it.

use std::sync::Mutex;

/// Runs one fill in three steps and returns what `make` produced.
///
/// `take` reads the handle state for what the changes need, `make` makes and
/// uploads their textures with **no lock held**, `install` records the
/// results back in the handle state. Nothing but `take` and `install` may run
/// under the state: `make`'s memory work takes `metal::memory::BUILDING` for
/// write, and a slot sync holds it for read while it waits for the state.
pub(crate) fn fill<S, T, M>(
    state: &Mutex<S>,
    take: impl FnOnce(&mut S) -> T,
    make: impl FnOnce(&mut T) -> M,
    install: impl FnOnce(&mut S, &mut T, &mut M),
) -> M {
    let mut taken = {
        let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
        take(&mut state)
    };
    let mut made = make(&mut taken);
    {
        let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
        install(&mut state, &mut taken, &mut made);
    }
    made
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
    use std::sync::{Arc, Mutex, RwLock};
    use std::time::Duration;

    /// The two locks, as a fill and a slot sync take them.
    struct Locks {
        state: Mutex<Vec<u32>>,
        building: RwLock<()>,
    }

    impl Locks {
        fn new() -> Self {
            Self { state: Mutex::new(Vec::new()), building: RwLock::new(()) }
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
                |state| {
                    state.push(1);
                    take_tx.send(()).expect("taken");
                    // Held until the test has put the sync inside its read and
                    // in line for the state.
                    let _ = take_go.recv_timeout(Duration::from_secs(10));
                },
                |_taken| staging_chunk(&fill_locks),
                |_state, _taken, _made| {},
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
}
