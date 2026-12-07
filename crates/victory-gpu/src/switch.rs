//! The `VICTORY_*` on/off switches (`VICTORY_D3D12_DEBUG=1` and its siblings).

use std::ffi::OsStr;

/// Whether a switch's value turns it on: it is set, and is not `0`.
///
/// A switch used to be on whenever its variable existed, so `VICTORY_D3D12_WARP=0` (typed to switch it off, or left
/// over from comparing two runs) still selected the software adapter. Any other value keeps the old meaning.
pub(crate) fn value_is_on(value: Option<&OsStr>) -> bool {
    value.is_some_and(|v| v != "0")
}

/// Whether the environment variable `name` switches something on.
pub(crate) fn on(name: &str) -> bool {
    value_is_on(std::env::var_os(name).as_deref())
}

/// Whether a switch's value leaves something on: on when the variable is unset or is anything but `0`, and off
/// only when it reads `0`.
///
/// For a rule that is correctness rather than an experiment: a run compares it by switching it *off*, and a run
/// that says nothing about it keeps it.
pub(crate) fn value_is_on_by_default(value: Option<&OsStr>) -> bool {
    !matches!(value, Some(v) if v == "0")
}

/// Whether the environment variable `name` leaves something on ([`value_is_on_by_default`]).
pub(crate) fn on_unless_off(name: &str) -> bool {
    value_is_on_by_default(std::env::var_os(name).as_deref())
}

#[cfg(test)]
mod tests {
    use super::{value_is_on, value_is_on_by_default};
    use std::ffi::OsStr;

    #[test]
    fn unset_is_off() {
        assert!(!value_is_on(None));
    }

    #[test]
    fn zero_is_off() {
        assert!(!value_is_on(Some(OsStr::new("0"))));
    }

    #[test]
    fn one_is_on() {
        assert!(value_is_on(Some(OsStr::new("1"))));
    }

    #[test]
    fn other_values_keep_their_old_meaning() {
        // Documented as `=1`; anything else that was on before stays on: only `0` is new.
        for value in ["", "true", "yes", "2", "00", " 0", "0 "] {
            assert!(value_is_on(Some(OsStr::new(value))), "{value:?}");
        }
    }

    /// A rule that is correctness is on when the run says nothing about it, and a run turns it off only by spelling
    /// `0` — the same one value every other switch reads as off.
    #[test]
    fn unset_is_on_for_a_rule_that_is_on_by_default() {
        assert!(value_is_on_by_default(None));
        assert!(!value_is_on_by_default(Some(OsStr::new("0"))));
        assert!(value_is_on_by_default(Some(OsStr::new("1"))));
        for value in ["", "true", "yes", "00", " 0", "0 "] {
            assert!(value_is_on_by_default(Some(OsStr::new(value))), "{value:?}");
        }
    }
}
