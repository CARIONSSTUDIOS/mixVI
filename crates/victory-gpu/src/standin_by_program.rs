//! mac: the frame line's counts by program — which programs' draws named a
//! descriptor slot that still held a 1x1 stand-in after the make the draw's
//! own recording did (`VICTORY_STANDIN_BY_PROGRAM=1`), and how many draws each
//! program ran at all (`VICTORY_DRAWS_BY_PROGRAM=1`); both off by default.
//!
//! `slots_stood_in_sampled_stuck` on the frame line
//! ([`crate::descriptor::metal::sampled_stand_in_stats`]) counts content a
//! frame went on sampling as missing: a draw named a root-table slot holding
//! a stand-in, and the make its recording caused did not repair it. The
//! number is large in a fast run (13.5 M in a 5 s window of `wave8-a`,
//! 22.5 fps) and says nothing about *what* is missing, so no run has been able
//! to tell a slot no shader reads from a character's hair drawn black. This
//! attributes the same count to the program that named the slot: one run then
//! names the programs the count is made of, and a run of the same scene at
//! another rate says whether the same programs are in it.
//!
//! Why it is worth asking: nothing on the Metal path decides anything from
//! elapsed time (`metal/` and `descriptor/` take `Instant::now()` for their
//! stats only), so a rate cannot change what the port chooses — only how soon
//! the title's streamed bytes arrive relative to the frame that first mirrors
//! a slot naming them. A slot whose copy brought nothing under its own
//! record's key is never asked again unless the title rewrites the record
//! (`crate::descriptor::metal`'s `write_view_in_stripe`), so a slot first
//! mirrored too early stands in for the rest of the run; that is the only
//! texture-side mechanism left in the hair's file after coarse levels (0.05%
//! of views, hair4) and sample-before-upload (hand-outs are uploaded before
//! the frame's draws, hair5) were ruled out.
//!
//! The hash is a program's own (the title's hex name for it), so a program the
//! port already names (`crate::list::metal_probe`) reads against this line.
//! The rules are plain std, so their tests run everywhere.

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::Mutex;
use std::sync::OnceLock;

/// Programs the tally keeps at once. Past it a program new to the tally is
/// dropped, so that a scene in which every draw has its own program cannot
/// grow the window line: the ones already counted are the ones nearest the top
/// and a dropped one is still added to the line's `dropped`.
pub(crate) const KEPT: usize = 24;

/// Whether the tally is on (`VICTORY_STANDIN_BY_PROGRAM=1`).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("VICTORY_STANDIN_BY_PROGRAM");
        if on {
            tracing::info!(
                "VICTORY_STANDIN_BY_PROGRAM=1: the frame line names the programs whose draws named a \
                 slot still holding a stand-in after the draw's make"
            );
        }
        on
    })
}

/// Programs and how many of their draws named a stand-in the draw's own make
/// did not repair.
#[derive(Debug, Default)]
pub(crate) struct Tally {
    /// `(program, count)`, in no order: [`Tally::ranked`] sorts.
    counts: Vec<(u64, u64)>,
    /// Draws of a program that arrived past the kept count.
    dropped: u64,
    /// The most programs kept.
    kept: usize,
}

impl Tally {
    fn new(kept: usize) -> Self {
        Self { kept, ..Self::default() }
    }

    /// One draw of `program` named a stand-in its make did not repair.
    fn note(&mut self, program: u64) {
        if let Some((_, n)) = self.counts.iter_mut().find(|(p, _)| *p == program) {
            *n += 1;
        } else if self.counts.len() < self.kept {
            self.counts.push((program, 1));
        } else {
            self.dropped += 1;
        }
    }

    /// The most `n` programs of this window, by count and then by hash so that
    /// one run's line is the same line twice, with how many draws a program
    /// dropped for want of room had. Takes them, so the next call is the next
    /// window's, as the frame line's other counts are.
    fn ranked(&mut self, n: usize) -> (Vec<(u64, u64)>, u64) {
        let mut counts = std::mem::take(&mut self.counts);
        let dropped = std::mem::take(&mut self.dropped);
        counts.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        counts.truncate(n);
        (counts, dropped)
    }
}

static TALLY: Mutex<Option<Tally>> = Mutex::new(None);
/// The window's draws by program ([`note_draw`]).
static DRAWS: Mutex<Option<Tally>> = Mutex::new(None);

/// A draw of the program the title names `program` named a slot holding a
/// stand-in that its own make did not repair. A no-op unless [`on`].
pub(crate) fn note(program: &str) {
    note_in(&TALLY, on(), program);
}

/// The top `n` programs since the last call, and how many draws a program
/// dropped for want of room had. Empty (and nothing dropped) until something
/// is noted, so a window with none reads `-`.
pub(crate) fn take(n: usize) -> (Vec<(u64, u64)>, u64) {
    take_in(&TALLY, n)
}

/// Whether the draws of the window are counted by program
/// (`VICTORY_DRAWS_BY_PROGRAM=1`).
pub(crate) fn draws_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("VICTORY_DRAWS_BY_PROGRAM");
        if on {
            tracing::info!(
                "VICTORY_DRAWS_BY_PROGRAM=1: the frame line counts the window's draws by the program \
                 that ran, largest first"
            );
        }
        on
    })
}

/// One graphics draw of the program the title names `program`, its pixel
/// program where the pipeline has one: the number that says whether a program
/// draws at all, which no line of the frame's says today
/// (`VICTORY_DRAWS_BY_PROGRAM`).
pub(crate) fn note_draw(program: &str) {
    note_in(&DRAWS, draws_on(), program);
}

/// The window's draws by program, largest first, for the frame line.
pub(crate) fn draws_line(n: usize) -> ByProgram {
    let (top, dropped) = take_in(&DRAWS, n);
    ByProgram(top, dropped)
}

fn note_in(slot: &'static Mutex<Option<Tally>>, enabled: bool, program: &str) {
    if !enabled {
        return;
    }
    let Ok(program) = u64::from_str_radix(program, 16) else { return };
    slot.lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(|| Tally::new(KEPT))
        .note(program);
}

fn take_in(slot: &'static Mutex<Option<Tally>>, n: usize) -> (Vec<(u64, u64)>, u64) {
    match slot.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        Some(tally) => tally.ranked(n),
        None => (Vec::new(), 0),
    }
}

/// [`take`] for the frame line: `program:draws` from the largest, or `-`.
pub(crate) struct ByProgram(Vec<(u64, u64)>, u64);

impl std::fmt::Debug for ByProgram {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0.is_empty() && self.1 == 0 {
            return f.write_str("-");
        }
        for (i, (program, draws)) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str(" ")?;
            }
            write!(f, "{program:016x}:{draws}")?;
        }
        if self.1 > 0 {
            if !self.0.is_empty() {
                f.write_str(" ")?;
            }
            write!(f, "dropped:{}", self.1)?;
        }
        Ok(())
    }
}

/// The window's tally for the frame line, at most `n` programs.
pub(crate) fn by_program_line(n: usize) -> ByProgram {
    let (top, dropped) = take(n);
    ByProgram(top, dropped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_is_counted_once_per_note_and_ranked_by_count() {
        let mut t = Tally::new(KEPT);
        for _ in 0..3 {
            t.note(0xa);
        }
        t.note(0xb);
        let (top, dropped) = t.ranked(8);
        assert_eq!(top, vec![(0xa, 3), (0xb, 1)], "largest first");
        assert_eq!(dropped, 0);
    }

    #[test]
    fn a_tie_is_broken_by_hash_so_one_run_reads_the_same_line_twice() {
        let mut t = Tally::new(KEPT);
        t.note(0x20);
        t.note(0x10);
        let (top, _) = t.ranked(8);
        assert_eq!(top, vec![(0x10, 1), (0x20, 1)], "equal counts, lower hash first");
    }

    #[test]
    fn only_the_top_n_are_named() {
        let mut t = Tally::new(KEPT);
        for program in 0..5u64 {
            t.note(program);
        }
        let (top, _) = t.ranked(2);
        assert_eq!(top, vec![(0, 1), (1, 1)], "two of five");
    }

    #[test]
    fn a_program_past_the_kept_count_is_dropped_not_lost() {
        let mut t = Tally::new(2);
        t.note(1);
        t.note(2);
        t.note(3);
        t.note(3);
        t.note(1);
        let (top, dropped) = t.ranked(8);
        assert_eq!(top, vec![(1, 2), (2, 1)], "a counted program still counts");
        assert_eq!(dropped, 2, "the program new to a full tally is only counted");
    }

    #[test]
    fn a_window_takes_its_counts_and_the_next_one_starts_empty() {
        let mut t = Tally::new(KEPT);
        t.note(0xa);
        assert_eq!(t.ranked(4), (vec![(0xa, 1)], 0));
        assert_eq!(t.ranked(4), (Vec::new(), 0), "one window's counts, not the run's");
        t.note(0xa);
        assert_eq!(t.ranked(4), (vec![(0xa, 1)], 0));
    }

    #[test]
    fn the_two_tallies_are_apart() {
        static ONE: Mutex<Option<Tally>> = Mutex::new(None);
        static TWO: Mutex<Option<Tally>> = Mutex::new(None);
        note_in(&ONE, true, "a");
        note_in(&TWO, true, "b");
        note_in(&TWO, true, "b");
        assert_eq!(take_in(&ONE, 4), (vec![(0xa, 1)], 0), "a draw is not a stand-in");
        assert_eq!(take_in(&TWO, 4), (vec![(0xb, 2)], 0));
    }

    #[test]
    fn a_tally_with_its_switch_off_counts_nothing() {
        static OFF: Mutex<Option<Tally>> = Mutex::new(None);
        note_in(&OFF, false, "a");
        assert_eq!(take_in(&OFF, 4), (Vec::new(), 0));
    }

    #[test]
    fn the_line_names_the_programs_or_says_none() {
        assert_eq!(format!("{:?}", ByProgram(Vec::new(), 0)), "-");
        assert_eq!(
            format!("{:?}", ByProgram(vec![(0xa, 3), (0xb, 1)], 0)),
            "000000000000000a:3 000000000000000b:1"
        );
        assert_eq!(format!("{:?}", ByProgram(vec![(0xa, 3)], 7)), "000000000000000a:3 dropped:7");
        assert_eq!(format!("{:?}", ByProgram(Vec::new(), 7)), "dropped:7");
    }
}
