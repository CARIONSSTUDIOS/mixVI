//! mac: `VICTORY_VISHAIR_PROBE=1` reads the lock words of the emulated 64-bit
//! image atomics back out of the Metal path and says, every window, how many
//! were left taken and how many lanes ever gave one up; `VICTORY_VISHAIR_FIX=1`
//! runs the hair's visibility pass (`CS_VisHair`) in a compute encoder of its
//! own, so nothing that follows it in the command buffer can overlap the writes
//! it makes into its output texture.
//!
//! Why (`~/MIXVI-runs/vishair`): the strand draws are issued with millions of
//! instances and the strand buffers hold data, so the buzzed hair is lost after
//! the draw - in `CS_VisHair_969c6f85`'s output (`u10`, 1066x600, an
//! `RG32Uint` texture at `metal::format`'s `RG32_UINT`) or in whatever reads it.
//! That pass makes exactly one 64-bit image atomic, a `umax`, emulated under a
//! lock word (`victory_shader::emit`, "Atomic locks"), and the run evidence for
//! "no lane ever gave up a lock" does not exist on this path: the give-up count
//! is read by the D3D12 relay host only (`host::shadow::take_gave_up`,
//! `host::free_locks`), and no run has used it. Meanwhile every texture of the
//! port is `MTLHazardTrackingModeUntracked` (`tools/macos/metal-bridge.sh`) and
//! compute encoders default to `MTLDispatchTypeConcurrent`, so a pass's output
//! is ordered against what follows it by the barriers and fences the command
//! stream carries, not by Metal.
//!
//! So this is two things a run can use, and nothing else:
//!
//! - **`VICTORY_VISHAIR_PROBE=1`**: one line a window, the words at
//!   [`ATOMIC_LOCKS_AT`] and [`ATOMIC_LOCKS_GAVE_UP_AT`] of the bitmap buffer
//!   the Metal path binds at `u1` (`metal::pages::view_writes`), read from the
//!   CPU side of that shared buffer: `taken` lock words at the window's tick,
//!   and `gave_up` lanes in the window and since the run began. A lane past its
//!   bound goes on without the lock, so its update can be lost; a word left
//!   taken never frees again on this path, which would make every later atomic
//!   on it give up. `islands` is the other switch's count.
//! - **`VICTORY_VISHAIR_FIX=1`**: a compute boundary (the bridge ends the
//!   encoder and the next one waits on the submission's fence,
//!   `metal-bridge.sh`'s `compute_boundary`) before and after the hair's
//!   visibility pass. Its output is then complete before anything after it can
//!   run, whatever the title did or did not barrier. Cost: two encoder
//!   boundaries a dispatch of that program - the pass runs ~90 times a frame
//!   (`VICTORY_GPU_PASS_STATS` counted `CS_VisHair calls=89.7`), so this is an
//!   A/B switch and not a default.
//!
//! The rules are plain std, so their tests run everywhere.

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use victory_shader::emit::{ATOMIC_LOCKS, ATOMIC_LOCKS_AT, ATOMIC_LOCKS_GAVE_UP_AT};
#[cfg(any(windows, test))]
use victory_shader::emit::VIEW_WRITES_BYTES;

/// Lock words left taken and lanes that gave one up, as the buffer holds them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Locks {
    /// Lock words not zero at the read: a lane holds one, or one was left.
    pub(crate) taken: u32,
    /// Lanes that waited out their bound and went on without a lock, since
    /// the run began (the word only ever grows).
    pub(crate) gave_up: u32,
}

/// What the lock words of `words` - the dwords of the bitmap buffer the shaders
/// take at `u1`, [`VIEW_WRITES_BYTES`] of them - say. The pages and the read
/// marks before the lock words, and the give-up count after them, are not
/// counted as taken.
pub(crate) fn count_words(words: &[u32]) -> Locks {
    let first = (ATOMIC_LOCKS_AT / 4) as usize;
    let end = (first + ATOMIC_LOCKS as usize).min(words.len());
    let taken = words.get(first..end).map_or(0, |w| w.iter().filter(|&&x| x != 0).count() as u32);
    let gave_up = words.get((ATOMIC_LOCKS_GAVE_UP_AT / 4) as usize).copied().unwrap_or(0);
    Locks { taken, gave_up }
}

/// Whether the hair's visibility pass is `hash`: the program
/// [`crate::hair_probe::is_vis`] names, kept in one place.
pub(crate) fn is_vis(hash: &str) -> bool {
    crate::hair_probe::is_vis(hash)
}

/// Whether a dispatch of `hash` runs in an encoder of its own, given whether the
/// switch is on.
pub(crate) fn alone_with(on: bool, hash: &str) -> bool {
    on && is_vis(hash)
}

/// Whether a dispatch of `hash` runs in an encoder of its own
/// (`VICTORY_VISHAIR_FIX=1`, off by default).
pub(crate) fn alone(hash: &str) -> bool {
    alone_with(fix(), hash)
}

/// Whether `VICTORY_VISHAIR_FIX` is on, read once.
pub(crate) fn fix() -> bool {
    static FIX: OnceLock<bool> = OnceLock::new();
    *FIX.get_or_init(|| {
        let on = crate::switch::on("VICTORY_VISHAIR_FIX");
        if on {
            tracing::info!(
                "VICTORY_VISHAIR_FIX=1: the hair's visibility pass runs between two compute \
                 boundaries, so its output is complete before anything after it can run"
            );
        }
        on
    })
}

/// Whether `VICTORY_VISHAIR_PROBE` is on, read once.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("VICTORY_VISHAIR_PROBE");
        if on {
            tracing::info!(
                "VICTORY_VISHAIR_PROBE=1: each window line reads back the lock words of the \
                 emulated 64-bit image atomics and the lanes that gave one up"
            );
        }
        on
    })
}

/// Boundaries the fix placed, for the window's line.
static ISLANDS: AtomicU64 = AtomicU64::new(0);

/// One pass the fix ran in an encoder of its own (its output is fenced from
/// what follows it).
pub(crate) fn note_island() {
    ISLANDS.fetch_add(1, Ordering::Relaxed);
}

/// The give-up total the last line reported, so a line can say what the window
/// added: the word is never cleared on this path.
static LAST_GAVE_UP: Mutex<u32> = Mutex::new(0);

/// One window's lock line (`VICTORY_VISHAIR_PROBE`), beside the frame summary.
#[cfg(windows)]
pub(crate) fn report(frame: u64) {
    if !on() && !fix() {
        return;
    }
    let islands = ISLANDS.swap(0, Ordering::Relaxed);
    let Some(at) = crate::metal::pages::view_writes_cpu() else { return };
    let dwords = VIEW_WRITES_BYTES as usize / 4;
    // SAFETY: `view_writes_cpu` hands the CPU side of a shared buffer of ours of
    // at least `VIEW_WRITES_BYTES`, live for the process. The GPU may be writing
    // it as this reads it - a probe can see a word mid-change, which is what it
    // is counting, and a torn read only makes the count a moment's.
    let words = unsafe { std::slice::from_raw_parts(at.cast::<u32>(), dwords) };
    let locks = count_words(words);
    let before = {
        let mut last = LAST_GAVE_UP.lock().unwrap_or_else(|e| e.into_inner());
        let before = *last;
        *last = locks.gave_up;
        before
    };
    tracing::info!(
        frame,
        taken = locks.taken,
        gave_up = locks.gave_up,
        window_gave_up = locks.gave_up.saturating_sub(before),
        islands,
        "hair locks held taken in the bitmap buffer, lanes that gave up waiting for one in the \
         window and since the run began, and passes the fix isolated"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bitmap buffer of the size the host makes, all zero.
    fn bitmap() -> Vec<u32> {
        vec![0; VIEW_WRITES_BYTES as usize / 4]
    }

    #[test]
    fn a_quiet_buffer_holds_no_locks_and_no_give_ups() {
        assert_eq!(count_words(&bitmap()), Locks::default());
    }

    #[test]
    fn the_words_before_and_after_the_locks_are_not_locks() {
        let mut words = bitmap();
        // The written pages and the read marks: before the lock words.
        words[0] = u32::MAX;
        words[((ATOMIC_LOCKS_AT / 4) - 1) as usize] = u32::MAX;
        // The give-up count: after them.
        words[(ATOMIC_LOCKS_GAVE_UP_AT / 4) as usize] = 3;
        let locks = count_words(&words);
        assert_eq!(locks.taken, 0, "a mark or a count is not a lock held");
        assert_eq!(locks.gave_up, 3, "and the count is read where it lies");
    }

    #[test]
    fn every_taken_word_of_the_lock_table_is_counted() {
        let mut words = bitmap();
        let first = (ATOMIC_LOCKS_AT / 4) as usize;
        words[first] = 1;
        words[first + 1] = 1;
        words[first + ATOMIC_LOCKS as usize - 1] = 1;
        assert_eq!(count_words(&words).taken, 3);
        // Past the table is the count again, not a lock.
        words[first + ATOMIC_LOCKS as usize] = 7;
        assert_eq!(count_words(&words), Locks { taken: 3, gave_up: 7 });
    }

    #[test]
    fn a_short_buffer_says_nothing_rather_than_panicking() {
        assert_eq!(count_words(&[]), Locks::default());
        assert_eq!(count_words(&[0; 4]), Locks::default());
    }

    #[test]
    fn only_the_visibility_pass_is_isolated_and_only_with_the_switch() {
        // The title's program, `CS_VisHair_969c6f85`.
        assert!(alone_with(true, "b6df66af105d8b2d"), "the hair's visibility pass");
        assert!(!alone_with(false, "b6df66af105d8b2d"), "off without the switch");
        // The hair's draw and any other program keep the encoder they are in.
        assert!(
            !alone_with(true, "2d0cace65bc05bb2"),
            "the hair's pixel program draws, it does not resolve"
        );
        assert!(!alone_with(true, "1df91ec81a678fd0"), "the hair's vertex program");
        assert!(!alone_with(true, "-"), "an unnamed program");
    }
}
