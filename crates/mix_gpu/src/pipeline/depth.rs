//! How deep the pipeline queue may be before a frame stops waiting for it
//! (`MIX_PIPELINE_WAIT_QUEUE`).
//!
//! A frame's wait ([`super::make`]) buys the pipelines the workers finish while
//! it lasts, and nothing else: the draws it waits for are made at the workers'
//! rate. So a wait over a deep queue is spent for a pipeline that cannot
//! arrive in it.
//!
//! On this fork's Mac (M5 Pro, 24 GB, `MIX_GPU=metal`, 2 compile workers
//! and 1 for screen passes) the two rates the logs hold are 55 a second and
//! 10.5 a second:
//!
//! - `c10-ow` started 3,378 pipelines at the title's creation and drained them
//!   in the 62 s after its load began (55 a second), with 122 queued when its
//!   frames stalled: a 500 ms wait brings 27 of them.
//! - coldstart's `m-warm` (a colder cache) made 10.5 a second with 3,014
//!   queued: a 500 ms wait brings 5, so the draw it waited for came back a
//!   frame later in 1 case in 460, and every frame of that stretch paid half a
//!   second for it (528 to 704 ms frames against 33 ms ones).
//!
//! Neither is a wait worth its cost, and the tight 25 ms a graphics pipeline
//! gets once the title plays ([`super::make::graphics_budget`]) brings under a
//! pipeline at either rate. What a wait does pay for is a pipeline a worker has
//! already taken: that one is done within its compile, and the wait ends when
//! it is made.
//!
//! So with the switch set, a draw or dispatch whose pipeline no worker has
//! taken is dropped at once while more than `n` pipelines are queued, exactly
//! as it is dropped today once the budget is spent. Unset, nothing changes.
//!
//! `MIX_PIPELINE_WAIT_FRAME_MS` bounds the other side of the same account: the
//! whole wait one frame may spend, whatever the queue ([`frame_budget`]). The
//! budget is spent in the order the frame meets its missing pipelines, so the
//! first cold one takes all of it; the n27 runs have frames that waited 502 ms
//! of their 819.6 ms and 725.5 ms of their 865.3 ms for one pipeline
//! (`pipeline_wait_frame_ms` against `metal present intervals`' `max_ms`). The
//! compile it waited for is 100 ms to 2.4 s, so the wait brought nothing that
//! dropping the draw would not have brought a frame later.
//!
//! shortcut: `n` and the rates are measurements of this Mac's two runs; a Mac
//! that drains faster wants a larger `n`, and `n = 0` waits only for a pipeline
//! a worker is making. A cap below the tight 25 ms a graphics pipeline gets
//! drops every draw whose pipeline is not made yet, and the surfaces fill in
//! over the next frames instead.

use std::sync::OnceLock;
use std::time::Duration;

/// The pipeline queue as one frame's wait sees it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Depth {
    /// Pipelines queued and not made (`super::make::waiting`).
    pub(crate) queued: u64,
    /// A worker is making the pipeline this wait is for.
    pub(crate) taken: bool,
    /// [`wait_queue`].
    pub(crate) shallow: Option<u64>,
}

impl Depth {
    /// A queue off the frame's way: drained, and the switch off.
    #[cfg(test)]
    pub(crate) fn drained() -> Depth {
        Depth {
            queued: 0,
            taken: false,
            shallow: None,
        }
    }
}

/// The wait a frame may spend on one pipeline: `long`, the budget it had
/// before this switch, unless `depth` says the queue is too deep for the wait
/// to bring it.
pub(crate) fn budget(long: Duration, depth: Depth) -> Duration {
    match depth.shallow {
        Some(shallow) if !depth.taken && depth.queued > shallow => Duration::ZERO,
        _ => long,
    }
}

/// The whole wait a frame may spend on host pipelines: `long`, the budget it
/// has, or `cap` when one is set and smaller (`MIX_PIPELINE_WAIT_FRAME_MS`).
///
/// The budget is per frame over all threads, and it is spent in the order the
/// frame meets its missing pipelines, so without a cap the *first* one takes
/// all of it: a cold compile of a compute program is 100 ms to 2.4 s on this
/// host (the `shader translated ... cached=false ms=` lines of the n27 runs),
/// so that draw never arrives within the half second and every later draw of
/// the frame is dropped without a wait anyway. A cap says how much of the
/// frame a wait may cost, in place of the half second.
pub(crate) fn frame_budget(long: Duration, cap: Option<Duration>) -> Duration {
    match cap {
        Some(cap) => long.min(cap),
        None => long,
    }
}

/// The cap [`frame_budget`] takes (`MIX_PIPELINE_WAIT_FRAME_MS`). Unset: no
/// cap, the budget as it was.
pub(crate) fn wait_frame() -> Option<Duration> {
    static CAP: OnceLock<Option<u64>> = OnceLock::new();
    (*CAP.get_or_init(|| {
        let ms = parse(std::env::var("MIX_PIPELINE_WAIT_FRAME_MS").ok().as_deref());
        if let Some(ms) = ms {
            tracing::info!(
                ms,
                "MIX_PIPELINE_WAIT_FRAME_MS: a frame spends at most this many milliseconds \
                 waiting for host pipelines, screen passes aside (they keep their wait to the \
                 next present), and drops a draw or dispatch past it as it does once the budget \
                 is spent"
            );
        }
        ms
    }))
    .map(Duration::from_millis)
}

/// The queue depth up to which a frame still spends a wait
/// (`MIX_PIPELINE_WAIT_QUEUE`). Unset: as it was, the budget whatever the
/// queue; a number: no wait at all while more than that many pipelines are
/// queued, but for one a worker is already making.
pub(crate) fn wait_queue() -> Option<u64> {
    static DEEPEST: OnceLock<Option<u64>> = OnceLock::new();
    *DEEPEST.get_or_init(|| {
        let n = parse(std::env::var("MIX_PIPELINE_WAIT_QUEUE").ok().as_deref());
        if let Some(n) = n {
            tracing::info!(
                queued = n,
                "MIX_PIPELINE_WAIT_QUEUE: past this many pipelines queued a draw or dispatch \
                 waits only for one a worker is already making"
            );
        }
        n
    })
}

/// The queue depth a switch value stands for: unset or not a number is none.
fn parse(value: Option<&str>) -> Option<u64> {
    value.and_then(|v| v.trim().parse::<u64>().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: Duration = Duration::from_millis(500);
    const TIGHT: Duration = Duration::from_millis(25);

    /// Past the switch's depth a frame holds no wait for a pipeline no worker
    /// has taken; a pipeline a worker is making, or a queue nearly drained,
    /// keeps the budget it had.
    #[test]
    fn a_deep_queue_waits_for_nothing() {
        let deep = Depth {
            queued: 2_400,
            taken: false,
            shallow: Some(8),
        };
        assert_eq!(budget(LONG, deep), Duration::ZERO, "a compute pipeline's long budget");
        assert_eq!(budget(TIGHT, deep), Duration::ZERO, "a graphics pipeline's gameplay budget");
        let making = Depth {
            queued: 2_400,
            taken: true,
            shallow: Some(8),
        };
        assert_eq!(
            budget(LONG, making),
            LONG,
            "a worker is making it: the wait ends when it is made"
        );
        assert_eq!(budget(TIGHT, making), TIGHT);
        let shallow = Depth {
            queued: 8,
            taken: false,
            shallow: Some(8),
        };
        assert_eq!(budget(LONG, shallow), LONG, "the queue is nearly drained");
        assert_eq!(budget(TIGHT, shallow), TIGHT, "and the gameplay budget is as it was");
        let past = Depth {
            queued: 9,
            taken: false,
            shallow: Some(8),
        };
        assert_eq!(budget(LONG, past), Duration::ZERO, "one past it is deep");
    }

    /// The strictest setting waits only for a pipeline a worker is making, and
    /// the switch off is the budget as it was whatever the queue.
    #[test]
    fn zero_waits_only_for_a_pipeline_a_worker_is_making() {
        let queued = |shallow, taken| Depth {
            queued: 9_999,
            taken,
            shallow,
        };
        assert_eq!(budget(LONG, queued(Some(0), false)), Duration::ZERO);
        assert_eq!(budget(LONG, queued(Some(0), true)), LONG);
        assert_eq!(budget(LONG, queued(None, false)), LONG, "off: as it was");
        assert_eq!(budget(TIGHT, queued(None, false)), TIGHT, "off: as it was");
        assert_eq!(budget(LONG, Depth::drained()), LONG, "off and drained: as it was");
        assert_eq!(budget(TIGHT, Depth::drained()), TIGHT, "off and drained: as it was");
    }

    /// The switch reads a queue depth, and no value read is the budget as it
    /// was.
    #[test]
    fn the_wait_queue_switch_reads_a_depth() {
        assert_eq!(parse(None), None);
        assert_eq!(parse(Some("")), None);
        assert_eq!(parse(Some("deep")), None);
        assert_eq!(parse(Some("-1")), None);
        assert_eq!(parse(Some(" 0 ")), Some(0));
        assert_eq!(parse(Some("8")), Some(8));
    }

    /// A cap bounds the whole wait a frame spends, whatever the kind of
    /// pipeline and however the budget was arrived at; no cap is the budget as
    /// it was, and a cap above it leaves it alone.
    #[test]
    fn a_cap_bounds_the_frames_whole_wait() {
        assert_eq!(frame_budget(LONG, None), LONG, "off: the budget as it was");
        assert_eq!(frame_budget(LONG, Some(TIGHT)), TIGHT, "a cap below the budget is the wait");
        assert_eq!(frame_budget(LONG, Some(Duration::from_millis(16))), Duration::from_millis(16));
        assert_eq!(frame_budget(TIGHT, Some(LONG)), TIGHT, "a cap above the budget leaves it");
        assert_eq!(frame_budget(LONG, Some(Duration::ZERO)), Duration::ZERO, "0 drops at once");
        assert_eq!(frame_budget(LONG, Some(LONG)), LONG);
    }
}
