//! mac: shaders translated ahead of the pipeline workers, and the pipelines
//! started early put in the order an earlier run first drew with them
//! (`VICTORY_PIPELINE_FIRST_USE_ORDER=1`, off by default, and
//! `VICTORY_TRANSLATE_WORKERS=<n>`, on by default at [`default_for`]).
//!
//! A pipeline worker ([`super::make`]) translates a pipeline's shaders and
//! then has Metal compile them. How many there are is set by what the
//! compiles cost in memory ([`super::small`]): two, and one for screen
//! passes, on a Mac under 32 GB. The translation is ours, though, and takes
//! processor time and little else, and with a shader cache that has none of
//! a run's translations it is nearly all of the work: an M5 with 24 GB and
//! ten processors spent 558 s translating the opening's 3,512 shaders on
//! those workers (compute programs 463 s of it, 0.39 s each on average and
//! 92 s the longest), while what Metal had to do came from its archives. The
//! same shaders read from the cache take 1.1 s together.
//!
//! The translators here take the queued pipelines in the workers' order
//! (those a draw waits for first) and only translate their shaders; a
//! worker that comes to a shader a translator is at waits for it, as two
//! workers do, and one that finds it translated goes on to Metal at once.
//! So the compiles at once stay what [`super::small`] allows.
//!
//! They are on by default, because leaving the translation to the workers
//! makes the frame rate the pipeline rate: in the cold run of `c7-warm` the
//! title thread spent its whole 500 ms per-frame budget
//! ([`super::make`]) for 75 s at 2 fps, frames 1656 to 1841, while the two
//! workers made 19 pipelines a second between translations, and 1,360 draws
//! were dropped at their first use for a pipeline not made yet. The pool
//! takes the translation off the two workers, so that they go from one
//! shader to Metal without a pause, and it runs on the processors they leave
//! (15 of this Mac's 18; eight is what it starts).
//!
//! The order: pipelines an earlier run drew with are started when the title
//! creates them ([`super::make::early`]), in the order it creates them,
//! which is not the order it draws with them. The early list is saved in
//! the order of first use (this run's first), so with the switch the ones
//! started early are made in that order, and what the opening draws first is
//! there first when nothing is in the caches.
//!
//! shortcut: nothing here looks at how busy the title's own threads are; the
//! translators sit on the efficiency cores with them ([`BY_DEFAULT`]).

use std::sync::OnceLock;

/// The most translators a run gets.
const MOST: usize = 16;

/// The most translators a run starts by itself ([`default_for`]). They ask
/// for the class of the efficiency cores, where the title's own background
/// threads are too, and the workers they feed are two or three: eight keeps
/// them fed without asking for every one of those cores.
const BY_DEFAULT: usize = 8;

/// Translators beside the pipeline workers (`VICTORY_TRANSLATE_WORKERS`):
/// those [`default_for`] gives unless the switch says otherwise, and none if
/// it says `0` (every shader is then translated by the worker that makes its
/// pipeline, as it was).
pub(crate) fn translators() -> usize {
    static N: OnceLock<usize> = OnceLock::new();
    *N.get_or_init(|| {
        let n = chosen(
            std::env::var("VICTORY_TRANSLATE_WORKERS").ok().as_deref(),
            std::thread::available_parallelism().map_or(0, |n| n.get()),
            super::small::limits(),
        );
        tracing::info!(
            translators = n,
            "shaders are translated ahead of the pipeline workers \
             (VICTORY_TRANSLATE_WORKERS; 0: by the workers themselves, as before)"
        );
        n
    })
}

/// The translators a run starts: as many as the switch names, else those the
/// processors and the pipeline workers allow.
fn chosen(value: Option<&str>, cores: usize, pipelines: super::small::Limits) -> usize {
    if value.is_some() {
        return parse(value);
    }
    default_for(cores, pipelines)
}

/// The translators a run starts when the switch says nothing: the processors
/// the pipeline workers leave, at most [`BY_DEFAULT`]. The workers are few
/// because of what Metal's compiles cost in memory ([`super::small`]), and on
/// a shader cache that has none of a run's translations their time goes on our
/// translator instead of on Metal, so what a frame waits for is behind it.
fn default_for(cores: usize, pipelines: super::small::Limits) -> usize {
    cores
        .saturating_sub(pipelines.workers + pipelines.screen)
        .min(BY_DEFAULT)
}

/// The translators a switch value stands for: none if it is unset or not a
/// number, [`MOST`] at most.
fn parse(value: Option<&str>) -> usize {
    value
        .and_then(|v| v.trim().parse::<usize>().ok())
        .map_or(0, |n| n.min(MOST))
}

/// Whether pipelines started early are made in the order an earlier run
/// first drew with them (`VICTORY_PIPELINE_FIRST_USE_ORDER`).
pub(crate) fn first_use_order() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("VICTORY_PIPELINE_FIRST_USE_ORDER");
        if on {
            tracing::info!(
                "VICTORY_PIPELINE_FIRST_USE_ORDER: pipelines started early are made in an earlier run's order of first use"
            );
        }
        on
    })
}

/// Where an entry of place `place` goes in a queue of `len` entries kept in
/// the order of their places (`place_at`): after the last one of its place
/// or an earlier one, so entries without a place (`usize::MAX`) stay at the
/// end in the order they came.
pub(crate) fn slot(len: usize, place_at: impl Fn(usize) -> usize, place: usize) -> usize {
    let (mut low, mut high) = (0, len);
    while low < high {
        let mid = low + (high - low) / 2;
        if place_at(mid) <= place {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    low
}

#[cfg(windows)]
mod queue {
    use std::collections::VecDeque;
    use std::sync::{Arc, Condvar, Mutex, OnceLock};

    use super::super::make::Pending;

    /// Pipelines whose shaders are to be translated: those draws wait for,
    /// then those started early.
    static QUEUE: (Mutex<[VecDeque<Arc<Pending>>; 2]>, Condvar) = (
        Mutex::new([VecDeque::new(), VecDeque::new()]),
        Condvar::new(),
    );

    /// `p` was queued for the pipeline workers (`now`: a draw waits for it):
    /// its shaders are translated ahead of them, if there are translators.
    pub(crate) fn offer(p: &Arc<Pending>, now: bool) {
        let n = super::translators();
        if n == 0 {
            return;
        }
        static STARTED: OnceLock<()> = OnceLock::new();
        STARTED.get_or_init(|| {
            for i in 0..n {
                let spawned = std::thread::Builder::new()
                    .name(format!("victory-translate-{i}"))
                    .spawn(move || {
                        victory_core::thread_qos::mark(victory_core::thread_qos::Role::Shader);
                        work()
                    });
                if let Err(e) = spawned {
                    tracing::warn!(error = %e, "no shader translator");
                }
            }
        });
        let (lock, work) = &QUEUE;
        let mut queues = lock.lock().unwrap_or_else(|e| e.into_inner());
        super::super::make::put(&mut queues[usize::from(!now)], p.clone(), now);
        work.notify_one();
    }

    /// A translator: translates the shaders of queued pipelines, those draws
    /// wait for first.
    fn work() {
        // Below the title's threads, as the pipeline workers are.
        // SAFETY: a plain call on our own thread.
        unsafe {
            use windows::Win32::System::Threading::*;
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
        }
        let (lock, work) = &QUEUE;
        loop {
            let p = {
                let mut queues = lock.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if let Some(p) = queues.iter_mut().find_map(VecDeque::pop_front) {
                        break p;
                    }
                    queues = work.wait(queues).unwrap_or_else(|e| e.into_inner());
                }
            };
            p.translate();
        }
    }
}

#[cfg(windows)]
pub(crate) use queue::offer;

#[cfg(test)]
mod tests {
    use super::*;

    /// Unset, empty or unreadable is no translator; a number is that many,
    /// 16 at most.
    #[test]
    fn the_switch_sets_the_translators() {
        assert_eq!(parse(None), 0);
        assert_eq!(parse(Some("")), 0);
        assert_eq!(parse(Some("many")), 0);
        assert_eq!(parse(Some("0")), 0);
        assert_eq!(parse(Some(" 6 ")), 6);
        assert_eq!(parse(Some("100")), MOST);
    }

    /// The switch still decides when it is set, `0` included.
    #[test]
    fn the_switch_overrides_the_default() {
        let mac = super::super::small::Limits { workers: 2, screen: 1 };
        assert_eq!(chosen(Some("0"), 18, mac), 0, "off: the workers translate");
        assert_eq!(chosen(Some("3"), 18, mac), 3);
    }

    /// Unset, a run translates on the processors the pipeline workers leave:
    /// the two that make this Mac's pipelines do not translate as well.
    #[test]
    fn a_cold_run_translates_beside_the_pipeline_workers() {
        let small = super::super::small::Limits { workers: 2, screen: 1 };
        assert_eq!(default_for(18, small), BY_DEFAULT, "the 18-processor Mac of the runs");
        assert_eq!(default_for(6, small), 3, "a four-core Mac that is a small one");
        assert_eq!(default_for(3, small), 0, "no processor left over");
        assert_eq!(default_for(2, small), 0);
        assert_eq!(default_for(0, small), 0);
        let large = super::super::small::Limits { workers: 8, screen: 2 };
        assert_eq!(default_for(12, large), 2);
        assert_eq!(default_for(32, large), BY_DEFAULT, "never more than the cap");
        assert!(default_for(usize::MAX, small) == BY_DEFAULT);
    }

    /// An entry goes after the ones of its place or an earlier one, and one
    /// without a place to the end, whatever is queued.
    #[test]
    fn a_queue_stays_in_the_order_of_first_use() {
        let none = usize::MAX;
        let at = |places: &[usize], place| slot(places.len(), |i| places[i], place);
        assert_eq!(at(&[], 5), 0);
        assert_eq!(at(&[], none), 0);
        assert_eq!(at(&[2, 4, 9], 0), 0);
        assert_eq!(at(&[2, 4, 9], 4), 2, "after the one of its own place");
        assert_eq!(at(&[2, 4, 9], 5), 2);
        assert_eq!(at(&[2, 4, 9], 10), 3);
        assert_eq!(
            at(&[2, 4, none, none], 7),
            2,
            "before those without a place"
        );
        assert_eq!(at(&[2, 4, none, none], none), 4, "in the order they came");

        // Whatever order the title creates them in, they come out by place.
        let mut queue: Vec<usize> = Vec::new();
        for place in [7, none, 3, 9, 0, none, 3, 1] {
            let at = slot(queue.len(), |i| queue[i], place);
            queue.insert(at, place);
        }
        assert_eq!(queue, [0, 1, 3, 3, 7, 9, none, none]);
    }
}
