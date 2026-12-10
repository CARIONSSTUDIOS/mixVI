//! mac: where a present's memory maintenance runs (`MIX_RAMLINE_BESIDE=1`).
//!
//! Our present already runs on `mix metal submit`, with the maintenance the
//! D3D12 path does on the presenting thread in front of it
//! (`crate::metal::queue`'s `note_present_on_submit`: the textures remade for the
//! frame, the deferred page-table frees, the residency sweeps and the grave).
//! Under `MIX_RAMLINE_BESIDE=1` that work moves to a thread of its own, so
//! the present only signals it and goes on to the swap chain.
//!
//! The rule here is plain std, so its rules' tests run anywhere
//! (`cargo test -p mix_gpu --lib`): one slot between the present and the
//! thread, in the order the presents came. A present that finds a run going and
//! one already waiting is skipped — the maintenance counts frames and time, so
//! a missed present costs a sweep's lateness, not correctness — and never run
//! on the thread that presented.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::OnceLock;

/// The thread's name, in a log, a stack sample and the tests.
pub(crate) const THREAD: &str = "mix-ramline";

/// What became of one present's maintenance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Handed {
    /// It is waiting for the thread, or the thread is running it now.
    Queued,
    /// A run was going and one was already waiting: this present's is dropped.
    Skipped,
    /// There is no thread for it (one could not be made): the caller runs it.
    Ours,
}

/// The one slot in front of [`THREAD`]; `None` when no thread could be made.
static WORKER: OnceLock<Option<SyncSender<u64>>> = OnceLock::new();
/// Runs the thread finished, and presents it skipped: cumulative since the
/// process began, which is what the frame line prints and the tests read.
static RUNS: AtomicU64 = AtomicU64::new(0);
static SKIPPED: AtomicU64 = AtomicU64::new(0);

/// Hands present `frame`'s maintenance to [`THREAD`], which runs it as `work`.
///
/// The first call makes the thread; the work it runs is the one that first call
/// gave, since a run is the same work every frame.
pub(crate) fn hand(frame: u64, work: fn(u64)) -> Handed {
    let Some(worker) = worker(work) else {
        return Handed::Ours;
    };
    if worker.try_send(frame).is_ok() {
        return Handed::Queued;
    }
    let skipped = SKIPPED.fetch_add(1, Ordering::Relaxed) + 1;
    if skipped.is_power_of_two() {
        tracing::info!(
            skipped,
            "ram line beside: the last run is still going; this one skipped (MIX_RAMLINE_BESIDE=1)"
        );
    }
    Handed::Skipped
}

/// The thread, started on first use, running `work` for every frame handed over.
fn worker(work: fn(u64)) -> Option<&'static SyncSender<u64>> {
    WORKER
        .get_or_init(|| {
            let (tx, rx): (SyncSender<u64>, Receiver<u64>) = sync_channel(1);
            let spawned = std::thread::Builder::new().name(THREAD.into()).spawn(move || {
                mix_core::thread_qos::mark(mix_core::thread_qos::Role::Background);
                while let Ok(frame) = rx.recv() {
                    work(frame);
                    RUNS.fetch_add(1, Ordering::Relaxed);
                }
            });
            match spawned {
                Ok(_) => Some(tx),
                Err(e) => {
                    tracing::warn!(
                        error = %e,
                        "ram line beside: no thread for the present's maintenance; it stays in the present (MIX_RAMLINE_BESIDE=1)"
                    );
                    None
                }
            }
        })
        .as_ref()
}

/// Runs [`THREAD`] finished, and presents it skipped, since the run began: what
/// the frame line reports, and what tells a run of the switch whether presents
/// are being dropped.
pub(crate) fn counts() -> (u64, u64) {
    (RUNS.load(Ordering::Relaxed), SKIPPED.load(Ordering::Relaxed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Mutex, PoisonError};
    use std::time::{Duration, Instant};

    /// Each run, by frame and by the name of the thread that ran it.
    static RAN: Mutex<Vec<(u64, Option<String>)>> = Mutex::new(Vec::new());
    /// The frame whose run parks until [`RELEASED`], so the test can fill the
    /// slot in front of the thread with a run it controls.
    static HELD_FRAME: AtomicU64 = AtomicU64::new(0);
    static RELEASED: AtomicBool = AtomicBool::new(false);

    /// The work the thread runs: says where it ran, and holds [`HELD_FRAME`].
    fn work(frame: u64) {
        let on = std::thread::current().name().map(str::to_owned);
        RAN.lock().unwrap_or_else(PoisonError::into_inner).push((frame, on));
        // Bounded, so a build that ran the work on the presenter's thread fails
        // this test instead of waiting for a release it never gets.
        let until = Instant::now() + Duration::from_secs(2);
        if HELD_FRAME.load(Ordering::Relaxed) == frame {
            while !RELEASED.load(Ordering::Relaxed) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    fn wait_for(frames: &[u64]) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let ran = RAN.lock().unwrap_or_else(PoisonError::into_inner).clone();
            if ran.iter().map(|(frame, _)| *frame).eq(frames.iter().copied()) {
                return;
            }
            assert!(Instant::now() < deadline, "the thread ran {ran:?}, not {frames:?}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// (`MIX_RAMLINE_BESIDE=1`) A present hands its maintenance to
    /// `mix-ramline` and it runs there, never on the thread that presented;
    /// a present while a run is going is queued, the next one is skipped, and
    /// the present after the run is handed over again.
    #[test]
    fn a_present_hands_its_maintenance_to_a_thread_of_its_own() {
        HELD_FRAME.store(1, Ordering::Relaxed);
        RELEASED.store(false, Ordering::Relaxed);
        let (runs, skipped) = counts();
        let presenter = std::thread::current().name().map(str::to_owned);

        // The thread takes it and parks in the run.
        assert_eq!(hand(1, work), Handed::Queued);
        wait_for(&[1]);
        assert!(RAN.lock().unwrap_or_else(PoisonError::into_inner)[0].1.as_deref() == Some(THREAD));

        // One run going: the next present waits its turn, the one after is
        // dropped rather than run here.
        assert_eq!(hand(2, work), Handed::Queued, "one slot in front of the thread");
        assert_eq!(hand(3, work), Handed::Skipped, "a second present while a run is going is skipped");
        assert_eq!(counts().1, skipped + 1, "the skipped present is counted, not run");

        // Let the run go: both run on the thread, and neither on the presenter's.
        RELEASED.store(true, Ordering::Relaxed);
        wait_for(&[1, 2]);
        assert_eq!(counts().0, runs + 2, "one run for each present handed over");
        let ran = RAN.lock().unwrap_or_else(PoisonError::into_inner).clone();
        for (frame, on) in ran {
            assert_eq!(on.as_deref(), Some(THREAD), "frame {frame} ran on the ramline thread");
        }
        assert_ne!(presenter.as_deref(), Some(THREAD));

        // And the present after that is handed over again: a skipped present
        // does not stop the next one.
        assert_eq!(hand(4, work), Handed::Queued);
        wait_for(&[1, 2, 4]);
        assert_eq!(counts().0, runs + 3);
    }
}
