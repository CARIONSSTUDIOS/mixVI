//! mac: a dispatch that writes through a slot holding the port's stand-in
//! writes into a dummy nothing reads, and how often any program does it
//! (`uav_standins` and `uav_view_refusals` on the frame line);
//! `VICTORY_UAV_STANDIN_FIX=1` leaves such a dispatch out where nothing it
//! stores could have landed anyway.
//!
//! A stand-in in a slot is not always content missing. A raw or structured
//! buffer view is given one by design ([`crate::descriptor::metal`]'s
//! `buffer_view`): its stand-in is the *texture buffer* half of the
//! descriptor, while `entry.gpu` is the title's own address, so the shader's
//! byte-addressed loads and stores (`buffer_load_dword`,
//! `buffer_store_dwordx3`) reach the real memory. A **typed** buffer view
//! whose texture buffer could not be made gets the same dummy with no
//! address behind it, and a shader's formatted access
//! (`buffer_store_format_xyzw`) is lowered through that texture buffer
//! (`victory_shader`'s `props` kind 10): its stores go into 64 KiB of zeros
//! of ours, and the pass that reads the buffer next — the trace and resolve
//! passes here — reads the title's real buffer, untouched by this dispatch.
//! Reads through it are zeros (a wrong picture); writes are silence (a
//! stale buffer), which is why this is counted apart from the
//! sampled-stand-in counts: those count pictures, and a stand-in there is at
//! least visible.
//!
//! The doors to that state, all in `descriptor/metal.rs`'s `buffer_view` and
//! `typed_view`, are listed in `~/MIXVI-runs/uavstandin/report.md` §1. The
//! one this question found live on `CS_ScreenProbes_ActivateRays`
//! (`39f0e9aeb156a61c`, `crate::ray_probe`): its five UAVs are a real typed
//! view in most windows and the dummy in a few, which the ray probe prints as
//! `standin=yes` (not `-by-design`) on `u43`–`u46`/`u50`.
//!
//! Nothing here changes a picture with the switch off. The count is always
//! on: it is one atomic add per stand-in UAV a stage names, and a run that
//! shows `uav_standins=0` everywhere says the door is closed for every
//! program, not just this one. Plain std, so its rules' tests run everywhere.

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// Programs the line keeps at once, past it a new program is dropped into
/// `dropped` rather than growing the window's line.
pub(crate) const KEPT: usize = 8;

/// Whether a read of `kind` at a slot the heap describes as `stands_in` and
/// `buffer_by_design` is a write that lands in the port's dummy.
///
/// Only an unordered view can write, and only the stand-in that is **not** by
/// design is a dummy with nothing behind it: a raw or structured buffer
/// view's stand-in is the texture buffer alone, and its data is read and
/// written at the title's own address.
pub(crate) fn loses_writes(
    kind: victory_shader::native::ResourceType,
    stands_in: bool,
    buffer_by_design: bool,
) -> bool {
    kind == victory_shader::native::ResourceType::Uav && stands_in && !buffer_by_design
}

/// Stand-in UAV slots named since the last window line.
static COUNT: AtomicU64 = AtomicU64::new(0);

/// Which programs named them (`(program, count)`), and how many namings a
/// program the tally had no room for was, so that a scene in which every
/// dispatch has its own program cannot grow the window's line.
static PROGRAMS: Mutex<(Vec<(u64, u64)>, u64)> = Mutex::new((Vec::new(), 0));

/// One stand-in UAV of the program the title names `program` (`u43`–`u50` and
/// every other program's, so the count is the whole run's and not this
/// pass's). Always counted: one atomic add on an event that is rare by
/// construction.
pub(crate) fn note(program: &str) {
    let Ok(program) = u64::from_str_radix(program, 16) else { return };
    COUNT.fetch_add(1, Ordering::Relaxed);
    let mut programs = PROGRAMS.lock().unwrap_or_else(|e| e.into_inner());
    let room = programs.0.len() < KEPT;
    match programs.0.iter_mut().find(|(p, _)| *p == program) {
        Some((_, n)) => *n += 1,
        None if room => programs.0.push((program, 1)),
        None => programs.1 += 1,
    }
}

/// The window's count and the programs it is made of, largest first: what the
/// frame line prints as `uav_standins=N uav_standins_by_program=program:N,…`.
/// Takes them, so the next call is the next window's, and `dropped` when the
/// window named more programs than [`KEPT`].
pub(crate) fn take() -> (u64, Line) {
    let count = COUNT.swap(0, Ordering::Relaxed);
    let (mut programs, dropped) = std::mem::take(&mut *PROGRAMS.lock().unwrap_or_else(|e| e.into_inner()));
    programs.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    (count, Line(programs, dropped))
}

/// [`take`]'s programs, printed `-` when a window named none.
pub(crate) struct Line(Vec<(u64, u64)>, u64);

impl std::fmt::Debug for Line {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0.is_empty() {
            return f.write_str("-");
        }
        for (i, (program, n)) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str(",")?;
            }
            write!(f, "{program:016x}:{n}")?;
        }
        if self.1 > 0 {
            write!(f, ",+:{}", self.1)?;
        }
        Ok(())
    }
}

/// Why a typed **unordered** buffer view could not be made, in
/// `descriptor/metal.rs`'s `typed_view` codes: a format or size no texel
/// reader takes, a block-compressed record, an offset unordered views cannot
/// align, a range no wrap holds (yet), a view Metal refused. The first two,
/// the alignment and the refusal are structural — a slot with one stays the
/// dummy for as long as its record is — where `no_memory` is the race a later
/// frame repairs. What the next run reads to say which door is open
/// (`uav_view_refusals` on the frame line).
pub(crate) const REFUSALS: [&str; 5] = ["format", "block", "unaligned", "no_memory", "refused"];

/// The refusals since the last window line, by [`REFUSALS`]' index.
static REFUSED: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// A typed unordered view of a buffer that could not be made, by code.
pub(crate) fn note_refusal(why: usize) {
    if let Some(count) = REFUSED.get(why) {
        count.fetch_add(1, Ordering::Relaxed);
    }
}

/// The window's refusals for the frame line, `-` when nothing refused one.
pub(crate) fn refusals() -> Refusals {
    let mut counts = [0u64; 5];
    for (count, slot) in counts.iter_mut().zip(REFUSED.iter()) {
        *count = slot.swap(0, Ordering::Relaxed);
    }
    Refusals(counts)
}

/// [`refusals`] as the line prints it: `no_memory:3,unaligned:1` from the
/// largest, or `-`.
pub(crate) struct Refusals([u64; 5]);

impl std::fmt::Debug for Refusals {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let named: Vec<(&str, u64)> = REFUSALS
            .iter()
            .copied()
            .zip(self.0)
            .filter(|(_, n)| *n > 0)
            .collect();
        if named.is_empty() {
            return f.write_str("-");
        }
        let mut named = named;
        named.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        for (i, (why, n)) in named.iter().enumerate() {
            if i > 0 {
                f.write_str(",")?;
            }
            write!(f, "{why}:{n}")?;
        }
        Ok(())
    }
}

/// Whether a dispatch whose stage names a stand-in UAV is left out
/// (`VICTORY_UAV_STANDIN_FIX=1`): the consumer then reads the buffers the
/// last dispatch that did run left, which is the last good data, where
/// running would write into a dummy and change nothing at all.
///
/// This is the one case where leaving a dispatch out loses nothing: the slot
/// has no address either (`MetalHeap::address_at` is 0), so no store through
/// it — formatted or byte-addressed — could have landed. A slot that is a
/// dummy *with* its address is left to run and counted: its byte-addressed
/// stores do land, and dropping them would be a new hole in place of the old.
///
/// Off by default because leaving a dispatch out is not free for every
/// program: a pass that clears or seeds a buffer would leave the previous
/// frame's contents, where this one (the screen probes' ray activation)
/// rewrites its whole list every frame and the previous frame's list is a
/// valid one. Compute only: a draw's unordered slots are left to the count.
pub(crate) fn fix() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("VICTORY_UAV_STANDIN_FIX");
        if on {
            tracing::info!(
                "VICTORY_UAV_STANDIN_FIX=1: a compute dispatch that names a stand-in in an unordered \
                 slot is left out, so its stores cannot go into the port's dummy while the pass that \
                 reads the buffer reads the title's"
            );
        }
        on
    })
}

/// How many dispatches [`fix`] left out, for the bounded line that says so.
static LEFT_OUT: AtomicU64 = AtomicU64::new(0);

/// Whether there is a dispatch left out to report, and this one gets a line:
/// the first eight of a run, then every thousandth, so a run whose binds are
/// all missing says so once instead of once a frame.
pub(crate) fn next_left_out_line() -> bool {
    let n = LEFT_OUT.fetch_add(1, Ordering::Relaxed) + 1;
    n <= 8 || n.is_multiple_of(1000)
}

#[cfg(test)]
mod tests {
    use super::*;
    use victory_shader::native::ResourceType;

    #[test]
    fn only_an_unordered_slot_that_is_not_by_design_loses_its_writes() {
        assert!(loses_writes(ResourceType::Uav, true, false));
        // A raw or structured buffer's stand-in is its texture buffer alone.
        assert!(!loses_writes(ResourceType::Uav, true, true));
        // A slot with its view, and a readable slot (zeros are visible).
        assert!(!loses_writes(ResourceType::Uav, false, false));
        assert!(!loses_writes(ResourceType::Srv, true, false));
        assert!(!loses_writes(ResourceType::Cbv, true, false));
    }

    /// The tally is the process's, so everything that touches it is one test:
    /// two would race on the same statics.
    #[test]
    fn the_window_line_counts_the_programs_largest_first() {
        let _ = take();
        assert_eq!(format!("{:?}", take().1), "-", "a window that named none");
        note("not a hash");
        assert_eq!(take().0, 0, "a program the title names in no base sixteen");
        note("00000000000000aa");
        note("39f0e9aeb156a61c");
        note("39f0e9aeb156a61c");
        let (count, line) = take();
        assert_eq!(count, 3);
        assert_eq!(format!("{line:?}"), "39f0e9aeb156a61c:2,00000000000000aa:1");
        assert_eq!(take().0, 0, "taken, so the next window starts empty");
        for i in 0..(KEPT as u64 + 4) {
            note(&format!("{i:016x}"));
        }
        let (count, line) = take();
        assert_eq!(count, KEPT as u64 + 4, "every one is counted");
        assert_eq!(line.0.len(), KEPT, "the line keeps {KEPT}");
        assert_eq!(line.1, 4, "and says how many programs it had no room for");
    }

    /// The refusal counts are the process's too, so they are one test as well.
    #[test]
    fn the_refusals_say_which_door_a_writable_view_could_not_be_made_through() {
        let _ = refusals();
        assert_eq!(format!("{:?}", refusals()), "-", "a window that refused none");
        note_refusal(3);
        note_refusal(3);
        note_refusal(2);
        assert_eq!(format!("{:?}", refusals()), "no_memory:2,unaligned:1");
        note_refusal(7);
        assert_eq!(format!("{:?}", refusals()), "-", "a code that is no door counts nothing");
        assert_eq!(REFUSALS.len(), 5, "the codes `typed_view` answers with");
    }
}
