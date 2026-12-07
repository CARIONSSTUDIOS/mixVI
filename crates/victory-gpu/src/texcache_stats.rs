//! mac: what the texture copy cache did in a window
//! (`VICTORY_TEXCACHE_STATS=1`), which the frame line's other counters do
//! not say. Plain std, so its rules' tests run anywhere.
//!
//! `textures_mib`, `textures_low`, `textures_refused` and `taken_out` report
//! what the cache *holds*; these report what it *did*: the lookups that found
//! a copy and the ones that had to detile one, the copies made and freed, and
//! the title bytes the CPU detiled with the time that took. A run where the
//! cache is neither full nor refusing needs them, because then "the cache"
//! and "nothing" read the same: the 29 fps builds measured held ~31 MiB of
//! copies against a 6,144 MiB cap with no low-detail copy and no refusal, so
//! the cap they were run with says nothing about what the cache saved.
//!
//! Off by default, and with it off every counter below is left alone: the
//! frame line prints `copy_stats=None` and a frame pays one `OnceLock` load
//! per lookup, which `crate::metal::texture` already makes for far more.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// Whether the counters are kept (`VICTORY_TEXCACHE_STATS=1`). A test answers
/// this itself ([`test_on`]): the `OnceLock` would keep the first answer for
/// the whole process, as every switch here does.
pub(crate) fn on() -> bool {
    #[cfg(test)]
    match TEST_ON.load(Ordering::Relaxed) {
        1 => return true,
        2 => return false,
        _ => {}
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("VICTORY_TEXCACHE_STATS");
        if on {
            tracing::info!(
                "VICTORY_TEXCACHE_STATS=1: the frame line's copy_stats says what the copy cache did \
                 (lookups, misses, copies made, copies freed, bytes detiled, CPU time detiling)"
            );
        }
        on
    })
}

#[cfg(test)]
static TEST_ON: AtomicU64 = AtomicU64::new(0);

/// Makes [`on`] answer `on_off` in a test, or the switch again (`None`).
#[cfg(test)]
pub(crate) fn test_on(on_off: Option<bool>) {
    TEST_ON.store(on_off.map_or(0, |on| if on { 1 } else { 2 }), Ordering::Relaxed);
}

/// Lookups of a title texture's copy. A larp handle's texture is not one: it
/// never looks in the cache (`crate::metal::larp_textures`).
static LOOKUPS: AtomicU64 = AtomicU64::new(0);
/// Lookups that found no copy and went on to make one (or were refused).
static MISSES: AtomicU64 = AtomicU64::new(0);
static MADE: AtomicU64 = AtomicU64::new(0);
static MADE_BYTES: AtomicU64 = AtomicU64::new(0);
static EVICTED: AtomicU64 = AtomicU64::new(0);
static DETILE_BYTES: AtomicU64 = AtomicU64::new(0);
static DETILE_NS: AtomicU64 = AtomicU64::new(0);

/// A lookup of a copy starts.
pub(crate) fn lookup() {
    if on() {
        LOOKUPS.fetch_add(1, Ordering::Relaxed);
    }
}

/// The lookup found no copy and goes on to make one.
pub(crate) fn miss() {
    if on() {
        MISSES.fetch_add(1, Ordering::Relaxed);
    }
}

/// A copy was made, `bytes` of it.
pub(crate) fn made(bytes: u64) {
    if on() {
        MADE.fetch_add(1, Ordering::Relaxed);
        MADE_BYTES.fetch_add(bytes, Ordering::Relaxed);
    }
}

/// `n` copies left the cache: a sweep took them, or the title freed the
/// memory they were made from.
pub(crate) fn evicted(n: u64) {
    if on() && n != 0 {
        EVICTED.fetch_add(n, Ordering::Relaxed);
    }
}

/// Starts timing one texture's detile: `None` with the switch off, so the
/// frame pays nothing for a reading nobody asked for.
pub(crate) fn detile_start() -> Option<Instant> {
    on().then(Instant::now)
}

/// The detile of one texture took `started` and read `bytes` of title memory.
/// The time is that thread's, so a detile in parallel sums across its
/// workers: it is CPU time spent detiling, not wall time.
pub(crate) fn detiled(started: Option<Instant>, bytes: u64) {
    let Some(started) = started else { return };
    DETILE_NS.fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
    DETILE_BYTES.fetch_add(bytes, Ordering::Relaxed);
}

/// What the counters hold since the last call, and `None` with the switch
/// off. `[lookups, misses, copies made, made MiB, copies freed, detiled MiB,
/// detiling ms]`: the lookups that found their copy are `lookups - misses`.
pub(crate) fn take() -> Option<[u64; 7]> {
    if !on() {
        return None;
    }
    Some([
        LOOKUPS.swap(0, Ordering::Relaxed),
        MISSES.swap(0, Ordering::Relaxed),
        MADE.swap(0, Ordering::Relaxed),
        MADE_BYTES.swap(0, Ordering::Relaxed) >> 20,
        EVICTED.swap(0, Ordering::Relaxed),
        DETILE_BYTES.swap(0, Ordering::Relaxed) >> 20,
        DETILE_NS.swap(0, Ordering::Relaxed) / 1_000_000,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Off by default and silent then; on, each kind of event is counted once
    /// per call and a reading starts the window again. One test, because the
    /// switch it flips is the process's and two tests would count each other.
    #[test]
    fn what_the_copy_cache_did_is_counted_only_when_asked() {
        assert!(!on(), "VICTORY_TEXCACHE_STATS is off by default");
        lookup();
        miss();
        made(2 << 20);
        evicted(3);
        detiled(detile_start(), 2 << 20);
        assert_eq!(take(), None, "no counter is kept with the switch off");

        test_on(Some(true));
        lookup();
        lookup();
        miss();
        made(3 << 20);
        evicted(2);
        let started = detile_start().expect("timed with the switch on");
        std::thread::sleep(Duration::from_millis(5));
        detiled(Some(started), 3 << 20);
        // One of two lookups found its copy (one miss), one copy was made of
        // 3 MiB, two were freed, 3 MiB were detiled in the 5 ms slept.
        let counters = take().expect("the switch on reports");
        assert_eq!(&counters[..6], &[2, 1, 1, 3, 2, 3], "the window's counters");
        assert!((5..100).contains(&counters[6]), "detiling ms: {counters:?}");
        assert_eq!(take(), Some([0; 7]), "a reading starts the window again");

        // A detile nobody timed costs nothing and adds nothing.
        detiled(None, 1 << 20);
        assert_eq!(take(), Some([0; 7]), "an untimed detile adds nothing");

        // A run says `0` and it is off, whatever the default was.
        test_on(Some(false));
        assert!(!on());
        lookup();
        assert_eq!(take(), None, "and nothing is kept");

        test_on(None);
        assert!(!on(), "the default answers once a test lets go of it");
    }
}
