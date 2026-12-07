//! mac: which wrap lookups found nothing, by the path that asked and by the
//! title page they hit.
//!
//! The frame line carries how many lookups found no wrap since the run began
//! (`crate::dropstat`, `crate::metal::memory`'s `counts`), and that number says
//! nothing about where they were. One failed vertex slot is a mesh drawn at
//! the origin (`crate::slot_miss`), one failed descriptor slot is a binding a
//! shader reads zeros from, and the same unwrapped page pays again every frame
//! anything looks it up. show-ow2's 940,093 was read as evidence of missing
//! geometry with no way to say whether any of it was a draw's own buffer.
//!
//! `VICTORY_METAL_WRAP_MISS_LOG=1` (off by default) makes the port count the
//! window's lookups, split what found nothing by the path that asked
//! ([`Site`]) and by the 64 KiB page it asked after, and print that on its own
//! line after the frame summary. Off, a lookup pays one branch on a switch the
//! run did not ask for and nothing else.
//!
//! Plain std, so its tests run everywhere.

#![cfg_attr(not(windows), allow(dead_code))]

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::OnceLock;

/// The title's page a wrap covers at its smallest (`crate::metal::memory`'s
/// `wrap_page_holding`): the unit the histogram counts in.
const PAGE: u64 = 64 << 10;

/// Pages the histogram keeps. A run whose lookups miss all over the address
/// space keeps a line's worth, not a map of it: the pages with the most misses
/// are the ones a fix is about.
const PAGES: usize = 1024;

/// Which path asked, for the misses a path knows to be its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Site {
    /// A draw's own vertex or index buffer slot (`crate::slot_miss`): a miss
    /// here draws the mesh at the origin, or drops the draw.
    Slot,
    /// A root SRV/UAV read through a heap pair
    /// (`crate::metal::memory::translate_root_view`).
    RootView,
}

impl Site {
    fn name(self) -> &'static str {
        match self {
            Site::Slot => "a draw's own buffer slot",
            Site::RootView => "a root view",
        }
    }
}

/// The window so far.
struct Tally {
    lookups: u64,
    unset: u64,
    missing: u64,
    slots: u64,
    roots: u64,
    pages: BTreeMap<u64, u64>,
}

impl Tally {
    const fn new() -> Self {
        Tally {
            lookups: 0,
            unset: 0,
            missing: 0,
            slots: 0,
            roots: 0,
            pages: BTreeMap::new(),
        }
    }

    fn found_nothing(&mut self, va: u64, site: Option<Site>) {
        if va == 0 {
            self.unset += 1;
            return;
        }
        self.missing += 1;
        match site {
            Some(Site::Slot) => self.slots += 1,
            Some(Site::RootView) => self.roots += 1,
            None => {}
        }
        let page = va & !(PAGE - 1);
        if let Some(n) = self.pages.get_mut(&page) {
            *n += 1;
        } else if self.pages.len() < PAGES {
            self.pages.insert(page, 1);
        }
    }
}

static TALLY: Mutex<Tally> = Mutex::new(Tally::new());

fn tally() -> std::sync::MutexGuard<'static, Tally> {
    TALLY.lock().unwrap_or_else(|e| e.into_inner())
}

thread_local! {
    /// The path a lookup is being made for, while it makes it ([`for_a_slot`]).
    static ASKED_BY: std::cell::Cell<Option<Site>> = const { std::cell::Cell::new(None) };
}

/// Whether the window's wrap misses are counted and printed
/// (`VICTORY_METAL_WRAP_MISS_LOG=1`, off by default), read once.
pub(crate) fn on() -> bool {
    #[cfg(test)]
    if tests::MISS_LOG_HERE.with(std::cell::Cell::get) {
        return true;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = on_rule(std::env::var("VICTORY_METAL_WRAP_MISS_LOG").ok().as_deref());
        if on {
            tracing::info!(
                "VICTORY_METAL_WRAP_MISS_LOG=1: every wrap lookup is counted for the window, what \
                 found nothing is split by the path that asked and by the 64 KiB title page it \
                 hit, and the pages hit most are named on their own line after the frame summary"
            );
        }
        on
    })
}

/// `VICTORY_METAL_WRAP_MISS_LOG`'s rule: on for `1`.
fn on_rule(value: Option<&str>) -> bool {
    value.map(str::trim) == Some("1")
}

/// Runs `f` with every lookup it makes counted as a draw's own buffer slot
/// (`crate::metal::memory::translate_slot`), and does nothing when the switch
/// is off.
pub(crate) fn for_a_slot<R>(f: impl FnOnce() -> R) -> R {
    if !on() {
        return f();
    }
    struct Back(Option<Site>);
    impl Drop for Back {
        fn drop(&mut self) {
            ASKED_BY.with(|s| s.set(self.0));
        }
    }
    let _back = Back(ASKED_BY.with(|s| s.replace(Some(Site::Slot))));
    f()
}

/// One lookup of a title address, found or not.
pub(crate) fn looked_up() {
    if !on() {
        return;
    }
    tally().lookups += 1;
}

/// One lookup that found no wrap over `va`, from the path it was made in
/// ([`for_a_slot`]).
pub(crate) fn found_nothing(va: u64) {
    if !on() {
        return;
    }
    let site = ASKED_BY.with(std::cell::Cell::get);
    tally().found_nothing(va, site);
}

/// One lookup that found no wrap over `va`, asked by `site`.
pub(crate) fn found_nothing_at(va: u64, site: Site) {
    if !on() {
        return;
    }
    tally().found_nothing(va, Some(site));
}

/// The window's line, and the window starts again; empty when nothing was
/// counted. Its misses are given per frame beside the total, since the frame
/// line's own totals are since the run began and reading one as the other is
/// what this line exists to stop.
pub(crate) fn report(frames: f64) -> String {
    let mut t = tally();
    if t.missing == 0 && t.unset == 0 {
        *t = Tally::new();
        return String::new();
    }
    let mut pages: Vec<(u64, u64)> = t.pages.iter().map(|(&at, &n)| (at, n)).collect();
    pages.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let most: Vec<String> = pages.iter().take(5).map(|(at, n)| format!("{at:#x} {n}")).collect();
    let worst = if most.is_empty() { "none".to_string() } else { most.join(", ") };
    let more = if pages.len() > most.len() {
        format!(" ({} pages in all)", pages.len())
    } else {
        String::new()
    };
    let line = format!(
        "; wrap misses: {} lookups, {} found nothing ({:.0} a frame), {} of them an address of 0, \
         {} {}, {} {}; pages hit most: {}{}",
        t.lookups,
        t.missing,
        t.missing as f64 / frames.max(1.0),
        t.unset,
        t.slots,
        Site::Slot.name(),
        t.roots,
        Site::RootView.name(),
        worst, more
    );
    *t = Tally::new();
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// The switch is on for this thread's counting ([`MissLogHere`]).
        pub(crate) static MISS_LOG_HERE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// Turns the switch on for one test, and back off when it ends.
    struct MissLogHere;

    impl MissLogHere {
        fn new() -> Self {
            MISS_LOG_HERE.with(|on| on.set(true));
            let mut t = tally();
            *t = Tally::new();
            MissLogHere
        }
    }

    impl Drop for MissLogHere {
        fn drop(&mut self) {
            MISS_LOG_HERE.with(|on| on.set(false));
        }
    }

    /// The counters are the process's, so one test touches them at a time.
    fn alone() -> (MissLogHere, std::sync::MutexGuard<'static, ()>) {
        static LOCK: Mutex<()> = Mutex::new(());
        let held = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        (MissLogHere::new(), held)
    }

    /// A window with nothing counted is no line at all.
    #[test]
    fn a_quiet_window_has_no_line() {
        let (_on, _alone) = alone();
        assert_eq!(report(1.0), "");
    }

    /// The misses are split by the path that asked and by the page they hit,
    /// the worst page first, and the miss count is a rate as well as a total.
    #[test]
    fn misses_are_split_by_path_and_by_page() {
        let (_on, _alone) = alone();
        for _ in 0..40 {
            looked_up();
        }
        found_nothing(0x7f00_0000_1000);
        found_nothing(0x7f00_0000_1800);
        for_a_slot(|| {
            found_nothing(0x7f00_0000_1f00);
            found_nothing(0x7f00_0000_1f00);
        });
        found_nothing_at(0x7f00_2000_0000, Site::RootView);
        found_nothing(0);
        let line = report(4.0);
        assert!(line.contains("40 lookups"), "{line}");
        assert!(line.contains("5 found nothing (1 a frame)"), "{line}");
        assert!(line.contains("1 of them an address of 0"), "{line}");
        assert!(line.contains("2 a draw's own buffer slot"), "{line}");
        assert!(line.contains("1 a root view"), "{line}");
        assert!(
            line.contains("pages hit most: 0x7f0000000000 4, 0x7f0020000000 1"),
            "{line}"
        );
        assert_eq!(report(4.0), "", "the line took the window");
    }

    /// A lookup of an address of 0 is an unset slot, not a page: it is counted
    /// apart and never enters the histogram.
    #[test]
    fn an_address_of_zero_is_counted_apart_and_is_no_page() {
        let (_on, _alone) = alone();
        looked_up();
        looked_up();
        found_nothing(0);
        for_a_slot(|| found_nothing(0));
        let line = report(1.0);
        assert!(line.contains("0 found nothing"), "an address of 0 is no page: {line}");
        assert!(line.contains("2 of them an address of 0"), "{line}");
        assert!(line.contains("pages hit most: none"), "{line}");
    }

    /// The histogram keeps a line's worth of pages, not the address space: a
    /// run that misses everywhere names its worst pages and no more.
    #[test]
    fn the_histogram_keeps_a_line_not_the_address_space() {
        let (_on, _alone) = alone();
        for i in 0..(PAGES as u64 + 100) {
            found_nothing(0x1000_0000 + i * PAGE);
        }
        assert_eq!(tally().pages.len(), PAGES, "capped");
        let line = report(1.0);
        assert!(line.contains(&format!("({PAGES} pages in all)")), "{line}");
    }

    /// With the switch off a lookup is counted for nothing at all: the run did
    /// not ask for the line, so it must not pay a lock for it.
    #[test]
    fn the_switch_off_counts_nothing() {
        let (_on, _alone) = alone();
        drop(_on);
        looked_up();
        found_nothing(0x7f00_0000_1000);
        for_a_slot(|| found_nothing(0x7f00_0000_1000));
        assert_eq!(report(1.0), "", "nothing was counted");
    }

    /// The switch is on for `1` only.
    #[test]
    fn the_switch_is_on_for_one_only() {
        assert!(on_rule(Some("1")));
        assert!(on_rule(Some(" 1 ")));
        for off in [None, Some("0"), Some("on"), Some("")] {
            assert!(!on_rule(off), "{off:?}");
        }
    }
}
