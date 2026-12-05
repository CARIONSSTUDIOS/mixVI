//! mac: the pipeline work a small Mac limits, and what it keeps
//! (`VICTORY_METAL_PIPELINE_WORKERS`; `VICTORY_METAL_ARCHIVE_SHARDS` and
//! `VICTORY_METAL_IR_CACHE_ENTRIES` in `tools/macos/metal-bridge.sh`).
//!
//! Pipelines are made by workers ([`super::make`]): on a large Mac two thirds
//! of the processors, 2 to 12, plus the two that make screen passes and nothing
//! else ([`super::screen`]). On this fork's M3 Pro (18 GB) that is up to ten
//! compiles at once, over a title that already commits more than the device's
//! whole 13.3 GiB working set, and the driver then fails command buffers with
//! `kIOGPUCommandBufferCallbackErrorOutOfMemory` — the first run of
//! `victory-mac-runs/jd-1` went from 27 fps to 0.1 fps that way, with
//! `wrapped_mib` 9.5 GiB growing to 11.7 GiB.
//!
//! How much each compile takes was measured on this Mac (M3 Pro, macOS 27.2.1,
//! first run's 81 shaders): the compile runs in macOS's shared
//! `MTLCompilerService`, which went from 32 MB idle to 294 MB with twelve
//! compiles in flight (about 20 MB each) for a synthetic ~900-line kernel, and
//! far more for the title's biggest programs; our own footprint grew 0.7 MiB per
//! compile in flight. Held state is smaller than it looks: a converted program
//! (its `MTLLibrary` and the converter's reflection, which is what the IR cache
//! keeps) is 0.2 MiB on average, the archive shard is mapped rather than read
//! (0.03 MiB for the 127 KiB `pipelines.metallib`), and the whole cache of that
//! run is 3.4 MB on disk. So the limits here are the ones worth having on a
//! small Mac — fewer compiles at once, fewer archives open, a bound on converted
//! programs kept — but the memory pressure this run died of was the wrapped
//! title memory (11.7 GiB, against the device's 13.3 GiB working set), not the
//! pipelines.
//!
//! A Mac under 32 GB of physical memory counts as small: every switch below
//! defaults on there and only there, and each has its own variable.
//!
//! shortcut: the worker number and the 32 GB line are guesses; a small Mac that
//! still stalls wants `VICTORY_METAL_PIPELINE_WORKERS=1`.

use std::sync::OnceLock;

/// A Mac under this much physical memory is a small one: the switches default
/// on there, and leave the backend as it was above it.
const SMALL_MAC: u64 = 32 << 30;

/// Compiles at once on a small Mac: two make everything, one makes screen
/// passes.
const SMALL_LIMIT: usize = 3;

/// Screen-pass workers a large Mac gets ([`super::screen`]).
const SCREEN: usize = 2;

/// The most compile workers any Mac gets (what the Metal path had).
const MOST: usize = 12;

/// How many pipelines are compiled at once: `workers` make everything else and
/// `screen` only screen passes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Limits {
    pub(crate) workers: usize,
    pub(crate) screen: usize,
}

/// The compiles this run makes at once, said once in the log.
pub(crate) fn limits() -> Limits {
    static LIMITS: OnceLock<Limits> = OnceLock::new();
    *LIMITS.get_or_init(|| {
        let small = is_small();
        let limits = parse(
            std::env::var("VICTORY_METAL_PIPELINE_WORKERS").ok().as_deref(),
            small,
            std::thread::available_parallelism().map_or(4, |n| n.get()),
        );
        tracing::info!(
            workers = limits.workers,
            screen_workers = limits.screen,
            small_mac = small,
            "pipelines: compiles at once (VICTORY_METAL_PIPELINE_WORKERS)"
        );
        limits
    })
}

/// Whether this is a small Mac: the Mac's installed memory, read once. Unknown
/// counts as large, so the backend keeps what it had.
fn is_small() -> bool {
    static SMALL: OnceLock<bool> = OnceLock::new();
    *SMALL.get_or_init(|| physical_memory().is_some_and(|physical| physical < SMALL_MAC))
}

/// The Mac's physical memory, as macOS reports it (`hw.memsize`, through
/// `crate::release_copies::host`, the same `sysctl(2)` the copies' log reads).
#[cfg(windows)]
fn physical_memory() -> Option<u64> {
    crate::release_copies::host::physical()
}

/// Off Windows the backend's own reading does not exist; the rules still build
/// (and their tests run), and no Mac is small.
#[cfg(not(windows))]
fn physical_memory() -> Option<u64> {
    None
}

/// The limits a switch value stands for: unset or unreadable is the default for
/// the Mac's memory, `0` no workers at all (pipelines are made on the title's
/// thread), and any other number that many compiles at once, split between the
/// two queues.
fn parse(value: Option<&str>, small: bool, cores: usize) -> Limits {
    if let Some(total) = value.and_then(|v| v.trim().parse::<usize>().ok()) {
        return split(total.min(MOST));
    }
    if small {
        return split(SMALL_LIMIT);
    }
    Limits {
        workers: (cores * 2 / 3).clamp(2, MOST),
        screen: SCREEN,
    }
}

/// `total` compiles at once, split between the queues: screen passes get a
/// quarter of them (one or two), everything else the rest.
fn split(total: usize) -> Limits {
    let screen = if total >= 4 {
        2
    } else if total >= 2 {
        1
    } else {
        0
    };
    Limits {
        workers: total.saturating_sub(screen),
        screen,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A large Mac gets what the Metal path had: two thirds of the processors
    /// (2 to 12) and the two screen-pass workers.
    #[test]
    fn a_large_mac_gets_the_workers_it_had() {
        assert_eq!(parse(None, false, 12), Limits { workers: 8, screen: 2 });
        assert_eq!(parse(None, false, 4), Limits { workers: 2, screen: 2 });
        assert_eq!(parse(None, false, 32), Limits { workers: 12, screen: 2 });
        assert_eq!(parse(Some(""), false, 12), Limits { workers: 8, screen: 2 });
        assert_eq!(parse(Some("  "), false, 12), Limits { workers: 8, screen: 2 });
        assert_eq!(parse(Some("many"), false, 12), Limits { workers: 8, screen: 2 });
    }

    /// A small Mac compiles three at a time: two for everything, one for screen
    /// passes.
    #[test]
    fn a_small_mac_compiles_three_at_a_time() {
        assert_eq!(parse(None, true, 12), Limits { workers: 2, screen: 1 });
        assert_eq!(parse(None, true, 8), Limits { workers: 2, screen: 1 });
    }

    /// The switch sets the total, however many processors the Mac has, and `0`
    /// leaves every pipeline to the title's thread.
    #[test]
    fn the_switch_sets_the_total() {
        assert_eq!(parse(Some("0"), false, 12), Limits { workers: 0, screen: 0 });
        assert_eq!(parse(Some("1"), false, 12), Limits { workers: 1, screen: 0 });
        assert_eq!(parse(Some("2"), false, 12), Limits { workers: 1, screen: 1 });
        assert_eq!(parse(Some("3"), false, 12), Limits { workers: 2, screen: 1 });
        assert_eq!(parse(Some("4"), false, 12), Limits { workers: 2, screen: 2 });
        assert_eq!(parse(Some("10"), true, 12), Limits { workers: 8, screen: 2 });
        assert_eq!(parse(Some("100"), false, 12), split(MOST));
    }

    /// Every split adds up to what was asked for, and leaves the queues with
    /// what they can use.
    #[test]
    fn a_split_adds_up() {
        for total in 0..=MOST {
            let l = split(total);
            assert_eq!(l.workers + l.screen, total);
            assert!(l.screen <= SCREEN);
        }
    }

    /// The line is at 32 GB, and the Mac it was written on is under it.
    #[test]
    fn the_small_mac_line_is_32_gb() {
        assert_eq!(SMALL_MAC, 32 << 30);
        const _: () = assert!(18 << 30 < SMALL_MAC);
        const _: () = assert!(!((32 << 30) < SMALL_MAC));
    }
}
