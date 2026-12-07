//! mac: `VICTORY_GHOST_FIX`, the narrowing of `VICTORY_METAL_KEEP_STALE`
//! (`crate::descriptor::metal`), in plain std so its tests run everywhere.
//!
//! A Metal descriptor heap's slot has a picture only once the texture its
//! record names has been made. Where a draw's sync may not make one
//! (`VICTORY_METAL_TEXTURE_CULL`, a refused copy at the cache's cap, an
//! uncreated render target), the slot would read as the 1x1 stand-in over
//! zeros — and a camera cut needs many textures at once, so the title's own
//! records name pictures that arrive after the submissions already sampling
//! the slot. `VICTORY_METAL_KEEP_STALE=1` keeps the picture the slot showed
//! instead, which is right where it is the *same* texture, late.
//!
//! It is wrong where the slot has been rebound to a different texture: the
//! shader then samples another resource's live contents, which D3D12's null
//! view would have read as zeros. A temporal resolve reading its history
//! through such a slot blends toward an image that is not its history — the
//! previous shot's light after a camera cut, a just-vacated character's light
//! in a corridor — and, the slot reading the wrong picture every frame, it
//! never rejects it: the ghost trails of defect 13 in `neon-review-wave3`.
//! `VICTORY_GHOST_FIX=1` (off by default) keeps the same-memory case the
//! switch was written for and drops only the rebound one.
//!
//! Both rules below are the whole of it; the heap supplies the facts.
//!
//! `VICTORY_STANDIN_BY_PROGRAM=1` also counts, per program, the reads that
//! named a slot holding a kept picture, split into `same` (the picture is of
//! the memory the slot's record now names, which is the case keep-stale was
//! written for) and `other` (a different texture's): [`Tally`], printed by
//! [`by_program_line`] on its own line. One run then says whether a program
//! reads another texture's picture at all.

/// Whether a heap slot may keep the picture it showed while the view it now
/// names is not made yet.
///
/// - `had_tex`: the slot shows a texture at all.
/// - `shows_a_texture`: its entry holds a view that is not the stand-in it
///   would fall back to (a slot already reading zeros has no picture).
/// - `prev_null` / `null_view`: the stand-in the previous view wanted and the
///   one this view wants. Equal means the same Metal texture type and format
///   kind, which a typed access must find or the GPU faults.
/// - `foreign`: the picture is another console memory's than the one the view
///   now names, and `VICTORY_GHOST_FIX` asks for the narrowing.
pub(crate) fn keeps_last_picture(
    had_tex: bool,
    shows_a_texture: bool,
    prev_null: u64,
    null_view: u64,
    foreign: bool,
) -> bool {
    had_tex && null_view != 0 && prev_null == null_view && shows_a_texture && !foreign
}

/// Whether the picture a slot shows belongs to another console memory than the
/// one its view names: the `same`/`other` test the narrowing and the frame
/// line's by-program count both use.
///
/// `names` is the memory the view names (`0` when it names none, which says
/// nothing) and `shows` the console memory of the picture the slot holds.
pub(crate) fn other_texture(names: usize, shows: Option<usize>) -> bool {
    names != 0 && shows.is_some_and(|memory| memory != names)
}

/// Whether the picture is dropped rather than kept ([`keeps_last_picture`]'s
/// `foreign`): `narrows` is `VICTORY_GHOST_FIX`.
pub(crate) fn foreign(narrows: bool, names: usize, shows: Option<usize>) -> bool {
    narrows && other_texture(names, shows)
}

/// Whether `VICTORY_GHOST_FIX` is on: `1` only, so that a run says so.
pub(crate) fn ghost_fix() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_GHOST_FIX"))
}

/// Programs [`Tally`] keeps at once, as the stand-in line does: past it a
/// program new to the tally is dropped, so a scene in which every draw has its
/// own program cannot grow the line.
pub(crate) const KEPT: usize = 24;

/// Programs and how many of their reads named a slot holding a kept picture,
/// of the memory the slot's record now names (`same`) or of another texture's
/// (`other`).
#[derive(Debug, Default)]
pub(crate) struct Tally {
    /// `(program, same, other)`, in no order: [`Tally::ranked`] sorts.
    counts: Vec<(u64, u64, u64)>,
    /// Reads of a program that arrived past the kept count.
    dropped: u64,
    /// The most programs kept.
    kept: usize,
}

impl Tally {
    fn new(kept: usize) -> Self {
        Self { kept, ..Self::default() }
    }

    /// One read of `program` named a kept picture, `other` when it is another
    /// texture's.
    fn note(&mut self, program: u64, other: bool) {
        if let Some(at) = self.counts.iter().position(|(p, _, _)| *p == program) {
            if other {
                self.counts[at].2 += 1;
            } else {
                self.counts[at].1 += 1;
            }
        } else if self.counts.len() < self.kept {
            self.counts.push(if other { (program, 0, 1) } else { (program, 1, 0) });
        } else {
            self.dropped += 1;
        }
    }

    /// The most `n` programs of this window, by reads and then by hash so that
    /// one run's line is the same line twice, with how many reads a program
    /// dropped for want of room had. Takes them, so the next call is the next
    /// window's.
    fn ranked(&mut self, n: usize) -> (Vec<(u64, u64, u64)>, u64) {
        let mut counts = std::mem::take(&mut self.counts);
        let dropped = std::mem::take(&mut self.dropped);
        counts.sort_unstable_by(|a, b| (b.1 + b.2).cmp(&(a.1 + a.2)).then(a.0.cmp(&b.0)));
        counts.truncate(n);
        (counts, dropped)
    }
}

static TALLY: std::sync::Mutex<Option<Tally>> = std::sync::Mutex::new(None);

/// Whether the count is on: the frame line's by-program switch
/// (`VICTORY_STANDIN_BY_PROGRAM=1`), which this line is a second of.
pub(crate) fn count_on() -> bool {
    crate::standin_by_program::on()
}

/// A read of the program the title names `program` named a slot holding a
/// picture the bind kept (`VICTORY_METAL_KEEP_STALE`), `other` when that
/// picture is another texture's. A no-op unless [`count_on`].
pub(crate) fn note(program: &str, other: bool) {
    if !count_on() {
        return;
    }
    let Ok(program) = u64::from_str_radix(program, 16) else { return };
    TALLY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(|| Tally::new(KEPT))
        .note(program, other);
}

/// [`Tally::ranked`] of the window's count, for the frame line: `program:same/other`
/// from the most reads, or `-`, and the reads a program dropped for want of
/// room.
pub(crate) struct ByProgram(Vec<(u64, u64, u64)>, u64);

impl std::fmt::Debug for ByProgram {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0.is_empty() && self.1 == 0 {
            return f.write_str("-");
        }
        for (i, (program, same, other)) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str(" ")?;
            }
            write!(f, "{program:016x}:{same}/{other}")?;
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

/// The window's count for the frame line, at most `n` programs.
pub(crate) fn by_program_line(n: usize) -> ByProgram {
    let (top, dropped) = match TALLY.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        Some(tally) => tally.ranked(n),
        None => (Vec::new(), 0),
    };
    ByProgram(top, dropped)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rule behind the keep: a slot shows a texture of its own, and its
    /// previous view wanted the same stand-in (the same Metal type and format
    /// kind) as the one it cannot make.
    #[test]
    fn only_a_texture_of_the_same_type_as_the_missing_picture_is_kept() {
        assert!(keeps_last_picture(true, true, 7, 7, false), "same type and kind, a texture of its own");
        assert!(!keeps_last_picture(true, true, 7, 9, false), "the new view asks for another type or kind");
        assert!(!keeps_last_picture(true, false, 7, 7, false), "the slot already shows a stand-in");
        assert!(!keeps_last_picture(true, true, 0, 7, false), "no stand-in was recorded for the previous view");
        assert!(!keeps_last_picture(false, true, 7, 7, false), "a buffer view, whose address went");
        assert!(!keeps_last_picture(false, false, 7, 7, false), "a slot that showed nothing");
        assert!(!keeps_last_picture(true, true, 7, 0, false), "no stand-in for this view");
    }

    /// `VICTORY_GHOST_FIX`: a slot rebound to another texture takes the
    /// stand-in, so a shader never samples a picture its view does not name.
    #[test]
    fn a_rebound_slot_keeps_no_other_textures_picture_under_ghost_fix() {
        assert!(
            !keeps_last_picture(true, true, 7, 7, true),
            "another texture's picture, which this view does not name"
        );
        // Off, that same slot keeps the picture: the narrowing changes only
        // the rebound case.
        assert!(keeps_last_picture(true, true, 7, 7, false));
        // The narrowing cannot make a slot keep one it would not have kept.
        for had_tex in [false, true] {
            for shows in [false, true] {
                for (prev_null, null_view) in [(7, 7), (7, 9), (0, 7), (7, 0)] {
                    assert!(!keeps_last_picture(had_tex, shows, prev_null, null_view, true)
                        || keeps_last_picture(had_tex, shows, prev_null, null_view, false));
                }
            }
        }
    }

    /// `foreign` only when the picture is of another memory than the view
    /// names, and only when the switch asks for it.
    #[test]
    fn a_kept_picture_is_foreign_only_when_its_memory_differs() {
        assert!(foreign(true, 0x1000, Some(0x2000)), "another texture's memory");
        assert!(!foreign(true, 0x1000, Some(0x1000)), "the same texture, whose picture is late");
        assert!(!foreign(false, 0x1000, Some(0x2000)), "off, nothing is compared");
        assert!(!foreign(true, 0, Some(0x2000)), "a view that names no memory says nothing");
        assert!(!foreign(true, 0x1000, None), "a slot that shows no texture");
    }

    /// The `same`/`other` test the narrowing and the count share: another
    /// memory, and only where the view names one and the slot shows a picture.
    #[test]
    fn a_picture_is_another_textures_only_when_its_memory_differs() {
        assert!(other_texture(0x1000, Some(0x2000)), "another texture's memory");
        assert!(!other_texture(0x1000, Some(0x1000)), "the same texture, whose picture is late");
        assert!(!other_texture(0, Some(0x2000)), "a view that names no memory says nothing");
        assert!(!other_texture(0x1000, None), "a slot that shows no texture");
        // Whichever name a slot is asked about, `foreign` is that test and the
        // narrowing: the two cannot disagree.
        for names in [0usize, 0x1000] {
            for shows in [None, Some(0x1000), Some(0x2000)] {
                for narrows in [false, true] {
                    assert_eq!(
                        foreign(narrows, names, shows),
                        narrows && other_texture(names, shows),
                        "narrows={narrows} names={names:#x} shows={shows:x?}"
                    );
                }
            }
        }
    }

    /// The count splits a program's reads by what the kept picture is: the
    /// memory the slot's record names, or another texture's.
    #[test]
    fn the_count_keeps_same_and_other_apart() {
        let mut t = Tally::new(KEPT);
        t.note(0xa, false);
        t.note(0xa, true);
        t.note(0xa, true);
        t.note(0xb, false);
        let (top, dropped) = t.ranked(8);
        assert_eq!(top, vec![(0xa, 1, 2), (0xb, 1, 0)], "largest first, same and other apart");
        assert_eq!(dropped, 0);
        // A window's counts are its own.
        assert_eq!(t.ranked(8), (Vec::new(), 0));
    }

    /// Read counts rank a program, not one of the two halves, so a program
    /// that reads another texture twice is above one that read its own once.
    #[test]
    fn programs_rank_by_reads_whichever_kind_they_are() {
        let mut t = Tally::new(KEPT);
        t.note(0x10, false);
        t.note(0x20, true);
        t.note(0x20, true);
        let (top, _) = t.ranked(8);
        assert_eq!(top, vec![(0x20, 0, 2), (0x10, 1, 0)], "two reads beat one");
        // A tie is broken by hash, so one run reads the same line twice.
        let mut t = Tally::new(KEPT);
        t.note(0x20, true);
        t.note(0x10, false);
        assert_eq!(t.ranked(8).0, vec![(0x10, 1, 0), (0x20, 0, 1)]);
    }

    /// A program past the kept count is dropped, not lost: it is still added
    /// to the line's `dropped`.
    #[test]
    fn a_program_past_the_kept_count_is_only_counted() {
        let mut t = Tally::new(2);
        t.note(1, false);
        t.note(2, true);
        t.note(3, true);
        t.note(1, true);
        let (top, dropped) = t.ranked(8);
        assert_eq!(top, vec![(1, 1, 1), (2, 0, 1)], "a counted program still counts");
        assert_eq!(dropped, 1);
        assert_eq!(t.ranked(2).0.len(), 0, "one window's counts, not the run's");
    }

    /// The line: `program:same/other` from the most reads, `-` for a window
    /// that counted nothing, and `dropped` when a program was turned away.
    #[test]
    fn the_line_names_the_programs_or_says_none() {
        assert_eq!(format!("{:?}", ByProgram(Vec::new(), 0)), "-");
        assert_eq!(
            format!("{:?}", ByProgram(vec![(0xa, 3, 1), (0xb, 0, 2)], 0)),
            "000000000000000a:3/1 000000000000000b:0/2"
        );
        assert_eq!(format!("{:?}", ByProgram(vec![(0xa, 3, 1)], 7)), "000000000000000a:3/1 dropped:7");
        assert_eq!(format!("{:?}", ByProgram(Vec::new(), 7)), "dropped:7");
    }

    /// One run's count is off unless the frame line's by-program switch asks
    /// for it, so nothing is tallied by default.
    #[test]
    fn the_count_is_the_by_program_switch() {
        assert_eq!(count_on(), crate::standin_by_program::on());
        if !count_on() {
            note("000000000000000a", true);
            assert_eq!(format!("{:?}", by_program_line(4)), "-", "nothing tallied");
        }
    }
}
