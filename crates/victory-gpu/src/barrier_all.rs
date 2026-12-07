//! mac: the barrier localizer's switches, `VICTORY_BARRIER_*` (all off by
//! default): a picture that flashes dark and bright at random is a
//! read-before-write between two passes, and these ask for the barriers the
//! port otherwise leaves out to see whether the flashes go away.
//!
//! The port skips barriers for reasons it can name, and each of them is a claim
//! that the picture cannot see the difference:
//!
//! - **A read-only state transition.** The guest barrier only moves a resource
//!   between two states that both only read, so nothing is ordered
//!   (`list::metal::barrier`'s `pure_read`). [`no_ro_skip`] encodes it anyway.
//! - **Nothing wrote since the last barrier.** A barrier with only pipeline,
//!   root-argument and viewport commands between it and the one before it
//!   orders nothing, so the stream leaves it out
//!   (`Stream::barrier`, `VICTORY_TINY_DISPATCH_OPT`) and the bridge would skip
//!   it too (`compute_dirty`, `render_dirty`). [`no_dirty_skip`] keeps it.
//! - **The barrier-free region of an indirect batch.** The bridge batches the
//!   clamps of consecutive compute `ExecuteIndirect`s across the dispatches
//!   between them, on the rule that a dispatch that writes an argument buffer
//!   without a barrier in between is not something a correct title does
//!   (`tools/macos/metal-bridge.sh`, `VICTORY_BARRIER_NO_BATCH`).
//!
//! [`every_dispatch`] asks for all of them at once, and the bridge adds a full
//! memory barrier before every compute dispatch and between every render pass,
//! with serial dispatch instead of concurrent. One arm at a time narrows which
//! rule the hazard was hiding behind; they cost encoder time and change no
//! picture unless a rule is wrong.
//!
//! The bridge reads the same variables itself (`barrier_mode_get`), so a run's
//! stderr says which arms are on. Plain std, so the rules' tests run
//! everywhere.

// The callers are the Windows build's; the native build runs the tests.
#![cfg_attr(not(windows), allow(dead_code))]

use std::ffi::OsStr;
use std::sync::OnceLock;

/// The arms one set of values asks for: `VICTORY_BARRIER_EVERY_DISPATCH` turns
/// on every narrower switch as well.
fn arms(every: Option<&OsStr>, no_ro: Option<&OsStr>, no_dirty: Option<&OsStr>) -> (bool, bool, bool) {
    let every = crate::switch::value_is_on(every);
    (
        every,
        every || crate::switch::value_is_on(no_ro),
        every || crate::switch::value_is_on(no_dirty),
    )
}

/// What the environment asked for, read once.
fn modes() -> &'static (bool, bool, bool) {
    static MODES: OnceLock<(bool, bool, bool)> = OnceLock::new();
    MODES.get_or_init(|| {
        let get = |name: &str| std::env::var_os(name);
        let modes = arms(
            get("VICTORY_BARRIER_EVERY_DISPATCH").as_deref(),
            get("VICTORY_BARRIER_NO_RO_SKIP").as_deref(),
            get("VICTORY_BARRIER_NO_DIRTY_SKIP").as_deref(),
        );
        if modes.0 {
            tracing::info!(
                "VICTORY_BARRIER_EVERY_DISPATCH=1: no barrier is left out (read-only state transitions, \
                 barriers with only state commands before them and the indirect batch's barrier-free \
                 region), a full memory barrier is encoded before every compute dispatch and render \
                 pass, and dispatches are serial (the bridge says so too)"
            );
        } else if modes.1 || modes.2 {
            tracing::info!(
                no_ro_skip = modes.1,
                no_dirty_skip = modes.2,
                "VICTORY_BARRIER_NO_RO_SKIP/VICTORY_BARRIER_NO_DIRTY_SKIP: the barriers named are \
                 encoded instead of being left out"
            );
        }
        modes
    })
}

/// Whether every barrier the port would leave out is encoded, and a full one
/// before every compute dispatch and render pass: `VICTORY_BARRIER_EVERY_DISPATCH`.
pub(crate) fn every_dispatch() -> bool {
    modes().0
}

/// Whether a read-only state transition's barrier is encoded:
/// `VICTORY_BARRIER_NO_RO_SKIP`, or all of them.
pub(crate) fn no_ro_skip() -> bool {
    modes().1
}

/// Whether a barrier with only state commands before it is encoded:
/// `VICTORY_BARRIER_NO_DIRTY_SKIP`, or all of them.
pub(crate) fn no_dirty_skip() -> bool {
    modes().2
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    fn value(v: &str) -> Option<&OsStr> {
        Some(OsStr::new(v))
    }

    /// Unset is off, as for every switch.
    #[test]
    fn nothing_set_is_no_arm() {
        assert_eq!(arms(None, None, None), (false, false, false));
        assert_eq!(arms(value("0"), value("0"), value("0")), (false, false, false));
    }

    /// The wider switch wins: asking for every barrier asks for each kind.
    #[test]
    fn every_dispatch_covers_the_narrower_switches() {
        assert_eq!(arms(value("1"), None, None), (true, true, true));
    }

    /// A narrow switch alone asks for its own barrier only.
    #[test]
    fn a_narrow_switch_asks_for_its_own_kind() {
        assert_eq!(arms(None, value("1"), None), (false, true, false));
        assert_eq!(arms(None, None, value("1")), (false, false, true));
    }
}
