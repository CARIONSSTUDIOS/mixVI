//! mac: what a draw's index or vertex range is missing, named so a frame that
//! draws a hole says which range went unbound (`MIX_METAL_GEOMETRY_PROBE=1`,
//! off by default).
//!
//! `crate::slot_miss` and `crate::dropstat` already answer one half of this: a
//! vertex slot whose address no wrap holds at all, counted as a draw over
//! zeros. Run n27's prison loses a cinderblock wall with neither of those ever
//! firing and with no residency eviction anywhere in the run (`evicted_mib=0`,
//! `residency_candidates=0`, `wraps_unnamed=0` in `n27-prison-best`), and every
//! existing counter is the same in the six runs that keep it. What they cannot
//! see is the other half: a range a wrap holds whose pages no page table names.
//! A translated vertex program fetches its own memory
//! (`crate::list::metal`'s `vertex_buffers`: "Translated vertex programs fetch
//! from memory themselves"), so a mesh is read at addresses a shader computes,
//! and the page tables are what make those addresses read the title's bytes
//! (`crate::metal::pages`). Nothing counts a geometry range that is wrapped but
//! unnamed; the sweep's own numbers say how much was taken out, not which draw
//! wanted it.
//!
//! So this probe asks, at the bind, three questions about the range the title
//! just named: is there a wrap over all of it (`crate::metal::memory`'s
//! `first_gap`), and are its first and last pages in a page table
//! (`crate::metal::pages::any_covered`). [`reach`] is what the three answers
//! mean, and it is the rule this module exists for: plain std, so its tests run
//! on any host, as `crate::slot_miss`'s do.
//!
//! A miss is named once, at most [`CAP`] a window, each address once a window
//! ([`Namer`]): a burst of a thousand draws over the same hole says nothing
//! more than the first one, and the next window names again if it is still
//! missing. The frame line carries the totals (`geometry_unnamed`,
//! `geometry_no_wrap`), so a run pins the frame the count climbs on and then
//! reads the addresses that frame named.

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// Addresses one window may name: enough to see a mesh's several ranges, few
/// enough that a broken frame does not bury the log.
pub(crate) const CAP: usize = 4;

/// Frames a window lasts. The frame line's own window is 5 s
/// (`crate::metal::Metal`'s summary); this one is in frames so the calls cost
/// nothing to make, and at a 24-fps ruin of a frame it is still a fifth of a
/// second.
pub(crate) const WINDOW_FRAMES: u64 = 32;

/// Missed ranges named since the run began.
static NAMED: AtomicU64 = AtomicU64::new(0);
/// Ranges a wrap holds whose first or last page no page table names.
static UNNAMED: AtomicU64 = AtomicU64::new(0);
/// Ranges no wrap holds at all (the half `crate::slot_miss` and
/// `crate::dropstat` already count, here so one line has both).
static NO_WRAP: AtomicU64 = AtomicU64::new(0);

/// What a draw's index or vertex range is missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reach {
    /// A wrap holds it and both its ends' pages are named: the fetch reads the
    /// title's bytes.
    Named,
    /// A wrap holds it and a page of it is not named: a translated program
    /// computing an address there reads missing.
    Unnamed,
    /// No wrap holds the address.
    NoWrap,
}

/// The rule: `wrapped` is whether a wrap holds the whole range
/// (`crate::metal::memory::first_gap` found no gap), `first_named` and
/// `last_named` whether a page table names its first and its last page
/// (`crate::metal::pages::any_covered`). Both ends are asked because a range
/// that crosses a named window into an aged-out one still reads missing at the
/// far end, and a mesh is read from both.
pub(crate) fn reach(wrapped: bool, first_named: bool, last_named: bool) -> Reach {
    if !wrapped {
        Reach::NoWrap
    } else if first_named && last_named {
        Reach::Named
    } else {
        Reach::Unnamed
    }
}

/// Whether the probe runs (`MIX_METAL_GEOMETRY_PROBE=1`, off by default), read
/// once. Off, no bind is looked at: the two page-bitmap reads and the walk of
/// the wrap table it costs are not spent on a run that is not asking.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("MIX_METAL_GEOMETRY_PROBE");
        if on {
            tracing::info!(
                "MIX_METAL_GEOMETRY_PROBE=1: every index and vertex range a draw binds is looked at, and one \
                 whose pages a page table does not name is counted on the frame line (`geometry_unnamed`) and \
                 named with its program, at most {CAP} a window"
            );
        }
        on
    })
}

/// [`Reach`]s counted, and named, since the run began: `(unnamed, no_wrap,
/// named_lines)`.
pub(crate) fn counts() -> (u64, u64, u64) {
    (UNNAMED.load(Ordering::Relaxed), NO_WRAP.load(Ordering::Relaxed), NAMED.load(Ordering::Relaxed))
}

/// Which addresses a window still has to give: at most `cap` a window, each
/// address once a window, so a run's log names the range that went missing
/// rather than the draws that named it.
#[derive(Debug)]
pub(crate) struct Namer {
    cap: usize,
    window: u64,
    /// The window the names below belong to.
    at: u64,
    named: Vec<u64>,
}

impl Namer {
    pub(crate) const fn new(cap: usize, window: u64) -> Self {
        Self { cap, window, at: u64::MAX, named: Vec::new() }
    }

    /// Whether `address` is worth naming at `frame`: the window's names are
    /// spent, or it was already named in this one, says no.
    pub(crate) fn due(&mut self, frame: u64, address: u64) -> bool {
        let at = frame / self.window.max(1);
        if at != self.at {
            self.at = at;
            self.named.clear();
        }
        if self.named.len() >= self.cap || self.named.contains(&address) {
            return false;
        }
        self.named.push(address);
        true
    }
}

static NAMER: Mutex<Option<Namer>> = Mutex::new(None);

/// [`reach`] for the range of `bytes` at `address` now, and [`note`] of it: the
/// two questions the caller cannot ask without the Metal backend (`first_gap`
/// over the wrap table, `any_covered` over the page tables). The caller asks
/// [`on`] first and builds `program` only then, so a run that is not probing
/// spends nothing.
#[cfg(windows)]
pub(crate) fn probe(address: u64, bytes: u64, program: String) {
    let bytes = bytes.max(1);
    if crate::metal::memory::first_gap(address, bytes).is_some() {
        note(address, bytes, Reach::NoWrap, &program);
        return;
    }
    let last = address.saturating_add(bytes - 1);
    let reach = reach(true, crate::metal::pages::any_covered(address, 1), crate::metal::pages::any_covered(last, 1));
    note(address, bytes, reach, &program);
}

/// Counts `reach` for the range at `address` (`bytes` long) that the draw of
/// `program` just bound, and names it when it is a miss this window still has
/// room for. `program` is the draw's program hash, empty where the port has
/// none.
pub(crate) fn note(address: u64, bytes: u64, reach: Reach, program: &str) {
    match reach {
        Reach::Named => return,
        Reach::Unnamed => UNNAMED.fetch_add(1, Ordering::Relaxed),
        Reach::NoWrap => NO_WRAP.fetch_add(1, Ordering::Relaxed),
    };
    let frame = crate::frame::current();
    let due = {
        let mut namer = NAMER.lock().unwrap_or_else(|e| e.into_inner());
        namer.get_or_insert_with(|| Namer::new(CAP, WINDOW_FRAMES)).due(frame, address)
    };
    if !due {
        return;
    }
    NAMED.fetch_add(1, Ordering::Relaxed);
    let at = format_args!("{address:#x}");
    match reach {
        Reach::Unnamed => tracing::info!(
            frame,
            address = at,
            bytes,
            program,
            "metal geometry probe: a bound range no page table names"
        ),
        _ => tracing::info!(
            frame,
            address = at,
            bytes,
            program,
            "metal geometry probe: a bound range no wrap holds"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A range a wrap holds with both ends named is what every draw should
    /// bind; the probe counts nothing for it.
    #[test]
    fn a_range_a_wrap_holds_and_a_table_names_is_whole() {
        assert_eq!(reach(true, true, true), Reach::Named);
    }

    /// The case no existing counter can see: the wrap is there, so `translate`
    /// and `crate::dropstat` are both satisfied, and the page table is not, so
    /// a translated vertex program reads missing.
    #[test]
    fn a_range_a_wrap_holds_and_a_table_does_not_name_is_unnamed() {
        assert_eq!(reach(true, false, true), Reach::Unnamed);
        assert_eq!(reach(true, true, false), Reach::Unnamed);
        assert_eq!(reach(true, false, false), Reach::Unnamed);
    }

    /// No wrap at all is the half `crate::slot_miss` already answers, counted
    /// apart so a frame line says which of the two a hole is.
    #[test]
    fn a_range_no_wrap_holds_has_no_wrap() {
        assert_eq!(reach(false, true, true), Reach::NoWrap);
        assert_eq!(reach(false, false, false), Reach::NoWrap);
    }

    /// The namer spends its window: four addresses, no more, and the same
    /// address is not named twice inside it.
    #[test]
    fn a_window_names_its_addresses_once_up_to_its_cap() {
        let mut namer = Namer::new(2, 10);
        assert!(namer.due(0, 0x1000));
        assert!(!namer.due(1, 0x1000), "an address is named once a window");
        assert!(namer.due(2, 0x2000));
        assert!(!namer.due(3, 0x3000), "the window's names are spent");
        assert!(!namer.due(9, 0x1000));
    }

    /// The next window has names again, and the addresses of the last one are
    /// free to be named: a hole that stays missing says so again.
    #[test]
    fn the_next_window_names_again() {
        let mut namer = Namer::new(1, 10);
        assert!(namer.due(0, 0x1000));
        assert!(!namer.due(5, 0x2000));
        assert!(namer.due(10, 0x1000), "a hole still there is named again");
        assert!(!namer.due(11, 0x2000));
        assert!(namer.due(20, 0x2000));
    }
}
