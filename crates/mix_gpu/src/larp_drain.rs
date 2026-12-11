//! mac: how much of a frame larp's texture drain may spend, and where its time
//! went.
//!
//! A drain ([`crate::metal::larp_textures::drain`]) makes and uploads the
//! Metal textures of the changes the title's streamed textures completed since
//! the last one. Its cost is per change and per byte --- a texture made, the
//! change's levels detiled into staging (about 1.5 ms a MiB under Rosetta) ---
//! and a scene's stream-in completes hundreds of changes between two frames.
//! One drain paid all of them: `drain_max_ms` is 11.08 ms at the median window
//! of `c8-a` and 76.97 ms at the worst, against a drain of about 1.5 ms. The
//! drain runs on the frame's submit path (the submit worker's job in that run,
//! the detile thread under `MIX_DETILE_EARLY`), so those are milliseconds
//! in which the frame's command buffers are not committed.
//!
//! Two rules live here, both plain std so their tests run anywhere:
//!
//! * [`Slot`] is one frame's allowance: opened on the first drain of a frame,
//!   spent when its deadline passes. A drain that finds it spent leaves the
//!   rest of its changes in the ready list, so they are the next frame's work.
//!   Nothing of a change is ever shown half: a change whose levels do not fit
//!   the frame's bytes ([`room`]) is uploaded a piece at a time ([`pieces`],
//!   [`take_pieces`]), and the handle shows its texture only when the last
//!   piece is in.
//! * [`Worst`] is the window's longest drain and its split ([`Parts`]), which
//!   is what the 5 s line prints beside `drain_max_ms`: `make` is Metal
//!   textures allocated, `upload` the detile of the bytes, `take` the handle
//!   state, `copy` the GPU copies a remake's kept levels go through.
//!
//! The time allowance bounds how many changes a drain starts; the byte room
//! bounds what it detiles. The time alone did not bound a drain: it is tested
//! between changes, and one drain made its 243 changes in 2.46 ms and then
//! uploaded every one of their levels in one batch of 58.21 ms (`n18-last`,
//! `drain_max_ms` 65.27 against a 4 ms budget). That batch is what the room
//! bounds.

use std::time::{Duration, Instant};

/// Buffer acquisition during the stage that plans a streamed upload, measured in microseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StagingAcquisitions {
    pub micros: u64,
    pub pooled: u64,
    pub fresh: u64,
    pub wrapped: u64,
    pub failed: u64,
    /// Requests larger than the standard pooled chunk.
    pub oversized: u64,
}

impl StagingAcquisitions {
    pub const EMPTY: Self = Self { micros: 0, pooled: 0, fresh: 0, wrapped: 0, failed: 0, oversized: 0 };
}

/// Where a drain's time goes, in microseconds. The rest of `drain_max_ms` is
/// the install under the handle state and the drain's tail after the fill.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Parts {
    /// The take: the ready list's dedup, under the handle state.
    pub take: u64,
    /// The textures made (`external_texture_chain`), one per change that did
    /// not fill the texture the handle showed.
    pub make: u64,
    /// The upload batch: every level of every texture of the drain detiled into
    /// staging and queued as a copy.
    pub upload: u64,
    /// Planning upload pieces and acquiring their staging under diagnostics.
    pub stage: u64,
    pub staging_acquisitions: StagingAcquisitions,
    /// Wall time waiting for the detilers to finish under diagnostics.
    pub detile: u64,
    /// The GPU copies of the levels a remade texture keeps from the one shown.
    pub copy: u64,
}

impl Parts {
    /// The parts as the line prints them, in milliseconds: the format is the
    /// one the run reads, so it is pinned here rather than in the line.
    pub fn ms(&self) -> String {
        format!(
            "[take {:.2} make {:.2} upload {:.2} copy {:.2}]",
            self.take as f64 / 1e3,
            self.make as f64 / 1e3,
            self.upload as f64 / 1e3,
            self.copy as f64 / 1e3
        )
    }
}

/// A window of drains: how many ran, and the longest one's time, its changes,
/// its bytes and its [`Parts`]. The longest keeps the numbers, so that
/// `drain_max_ms` and the split beside it are one drain and not a mix of two.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Worst {
    pub drains: u64,
    /// The longest drain's time, nanoseconds.
    pub ns: u64,
    /// The changes it took, the texels it detiled, and its split.
    pub jobs: u64,
    pub bytes: u64,
    pub parts: Parts,
    /// Independent peak, since the slowest overall drain may be dominated by another phase.
    pub stage_peak: u64,
    pub stage_peak_acquisitions: StagingAcquisitions,
    pub detile_peak: u64,
}

impl Worst {
    /// Notes one drain of `ns`, `jobs` changes and `bytes` texels: counted, and
    /// kept when it is the window's longest.
    pub fn note(&mut self, ns: u64, jobs: u64, bytes: u64, parts: Parts) {
        self.drains += 1;
        if parts.stage > self.stage_peak {
            self.stage_peak = parts.stage;
            self.stage_peak_acquisitions = parts.staging_acquisitions;
        }
        self.detile_peak = self.detile_peak.max(parts.detile);
        if ns > self.ns {
            (self.ns, self.jobs, self.bytes, self.parts) = (ns, jobs, bytes, parts);
        }
    }

    /// The window so far, and a new one started: what the line reads.
    pub fn take(&mut self) -> Worst {
        std::mem::take(self)
    }

    /// The longest drain's time, milliseconds, as `drain_max_ms`.
    pub fn max_ms(&self) -> f64 {
        self.ns as f64 / 1e6
    }

    /// The texels it detiled, MiB, as `drain_max_mib`.
    pub fn max_mib(&self) -> f64 {
        self.bytes as f64 / 1048576.0
    }
}

/// One frame's allowance for the drain's work: the frame it was opened for and
/// the deadline it was opened with. Held across the drains of a frame, so that
/// two drains in one frame are one frame's work and not two budgets'.
#[derive(Clone, Copy, Debug)]
pub struct Slot {
    frame: u64,
    until: Instant,
    /// Whether there is a bound at all: `per_frame` 0 is the drain unbudgeted,
    /// the way it ran before (a run's A/B against the old drain).
    bounded: bool,
}

impl Slot {
    /// The allowance for `frame`, opened at `now` when this is a frame it has
    /// not seen; `per_frame` 0 leaves the drain unbudgeted.
    pub fn open(&mut self, frame: u64, now: Instant, per_frame: Duration) -> &mut Self {
        if self.frame != frame {
            self.frame = frame;
            self.until = now + per_frame;
            self.bounded = !per_frame.is_zero();
        }
        self
    }

    /// Whether the frame's allowance is gone at `now`: the drain leaves the
    /// rest of its changes for the next frame.
    pub fn spent(&self, now: Instant) -> bool {
        self.bounded && now >= self.until
    }

    /// Whether this frame's existing allowance has expired before taking
    /// ready changes. A deadline from another frame must not limit the take.
    pub fn spent_for(&self, frame: u64, now: Instant) -> bool {
        self.frame == frame && self.spent(now)
    }
}

/// The allowance of `frame`, opening it in `slot` when this is a frame it has
/// not seen; `None` when there is no bound (`per_frame` 0) and the drain may
/// take every change it has.
pub fn allowance(slot: &mut Option<Slot>, frame: u64, now: Instant, per_frame: Duration) -> Option<Slot> {
    if per_frame.is_zero() {
        return None;
    }
    // A slot starts on no frame, so the frame a run's first drain is in opens it
    // and is bounded as any other: the run's first drain was the one drain the
    // bound never reached.
    let fresh = Slot { frame: frame.wrapping_sub(1), until: now, bounded: false };
    Some(*slot.get_or_insert(fresh).open(frame, now, per_frame))
}

/// Whether a drain stops before its next change: the bytes of a burst a drain
/// may make ([`crate::metal::larp_textures::DRAIN_BYTES`]), or this frame's
/// allowance. What it stops at stays in the ready list, so it is the frame
/// after's work and no change is dropped.
pub fn stops(bytes: u64, limit: u64, allowance: Option<Slot>, now: Instant) -> bool {
    bytes >= limit || allowance.is_some_and(|a| a.spent(now))
}

/// The bytes one drain of `per_frame` may detile and upload: 2 KiB a
/// microsecond, which is 7.8 MiB at the 4 ms the night's runs are read against.
///
/// The drain's cost is per byte --- the detile of a change's levels into
/// staging --- and that is the whole of its long tail: `n18-last`'s longest
/// drain detiled 128.36 MiB in 58.21 ms (`drain_parts_ms`), 0.45 ms a MiB, of a
/// 65.27 ms drain whose making was 2.46 ms. So many megabytes are what a frame
/// must not ask for, and the budget in bytes is what bounds them; the time
/// allowance ([`stops`]) still stops a machine slower than this rate.
/// `per_frame` 0 is no bound at all: the unbounded drain the switch turns back
/// on (`MIX_LARP_DRAIN_MS=0`).
pub fn room(per_frame: Duration) -> u64 {
    if per_frame.is_zero() {
        return u64::MAX;
    }
    (per_frame.as_micros() as u64).saturating_mul(2048)
}

/// The most bytes one piece of a change's upload is: a band of rows of one level
/// of one slice. A change bigger than a frame's [`room`] is uploaded a piece a
/// frame over the frames after it, and a piece is small enough that the frame it
/// lands in is not the one the drain is long.
pub const BAND_BYTES: u64 = 1 << 20;

/// The bytes one frame may detile, across **every** drain of it: opened by the
/// frame's first drain and spent by each drain of the frame after it.
///
/// The [`Slot`] was already the frame's --- one deadline, however many drains
/// the frame has --- but the bytes were one drain's ([`room`]), which was enough
/// while a frame had one drain. A frame has more: `queue::upload_viewed` routes
/// a mid-frame submission to `collect_uploads` when a change is pending, so
/// `c8-a`'s windows show 1.5-3.5 drains a frame and up to 7.4. What stopped the
/// second drain of a frame was the *time* allowance being spent, which leaves it
/// making one change. A drain handed over at the landing (`MIX_LARP_STREAM_AHEAD`,
/// `larp_textures::hand_over`) runs early in a frame, while that allowance is
/// fresh, so without this it would detile a room of its own: two rooms, about
/// 8 ms of detile a frame behind a budget that says 4.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Room {
    frame: u64,
    room: u64,
    spent: u64,
}

impl Room {
    /// A room opened for no frame yet: the first [`Room::open`] is a new one.
    pub const fn new() -> Self {
        Room { frame: u64::MAX, room: 0, spent: 0 }
    }

    /// The room of `frame`: `room` is what one frame may detile
    /// ([`room`], `u64::MAX` where there is no bound). A frame this has not
    /// seen starts again from nothing spent; a frame it has keeps what its
    /// drains left.
    pub fn open(&mut self, frame: u64, room: u64) -> &mut Self {
        if self.frame != frame {
            self.frame = frame;
            self.room = room;
            self.spent = 0;
        }
        self
    }

    /// The bytes this frame has left to detile.
    pub fn left(&self) -> u64 {
        self.room.saturating_sub(self.spent)
    }

    /// Charges the `bytes` a drain of this frame detiled.
    pub fn spend(&mut self, bytes: u64) {
        self.spent = self.spent.saturating_add(bytes);
    }
}

impl Default for Room {
    fn default() -> Self {
        Room::new()
    }
}

/// The buckets of [`Wait`]'s histogram: a change that waited 0..=32 frames is
/// counted where it waited, and one that waited longer than 32 is counted in
/// the last bucket.
const WAIT_BUCKETS: usize = 33;

/// How long the changes of a window waited between landing and their hand-over,
/// in frames: counted by the drain that takes a change, from the frame the
/// change completed in to the frame the drain is in.
///
/// This is the wait this port had no number for. The logs before it had
/// `waiting` --- the ready list at the moment the 5 s line printed, a backlog
/// count and not a latency --- and `drains`; nothing said how many frames a
/// change sat in the ready list. A change that lands just before a submission
/// of its own frame is taken within a fraction of a frame (`upload_viewed`
/// routes a mid-frame submission when one is pending); one that lands after the
/// frame's last submission waits for the next frame's refresh, which is a
/// refresh it did not need to wait for (`MIX_LARP_STREAM_AHEAD`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Wait {
    /// The changes this window counted.
    pub taken: u64,
    /// The longest one waited, frames.
    pub max: u32,
    /// How many changes waited 0..=32 frames, and how many waited more
    /// (the last bucket).
    buckets: [u32; WAIT_BUCKETS],
}

impl Default for Wait {
    fn default() -> Self {
        Wait::new()
    }
}

impl Wait {
    /// A window with nothing in it.
    pub const fn new() -> Self {
        Wait { taken: 0, max: 0, buckets: [0; WAIT_BUCKETS] }
    }

    /// Notes one change that waited `frames` frames for its hand-over.
    pub fn note(&mut self, frames: u32) {
        self.taken += 1;
        self.max = self.max.max(frames);
        let bucket = (frames as usize).min(WAIT_BUCKETS - 1);
        self.buckets[bucket] = self.buckets[bucket].saturating_add(1);
    }

    /// The wait of the middle change, frames: the lower median, so half the
    /// changes of the window waited this many frames or fewer. A median of 32
    /// is "32 frames or more" --- the last bucket --- and `max` says how much
    /// more.
    pub fn med(&self) -> u32 {
        if self.taken == 0 {
            return 0;
        }
        let middle = self.taken.div_ceil(2);
        let mut seen = 0u64;
        for (frames, &count) in self.buckets.iter().enumerate() {
            seen += u64::from(count);
            if seen >= middle {
                return frames as u32;
            }
        }
        WAIT_BUCKETS as u32 - 1
    }

    /// The window so far, and a new one started: what the line reads.
    pub fn take(&mut self) -> Wait {
        std::mem::take(self)
    }
}

/// Where one change's upload got to: the slice, the texture's own level and the
/// first row of it still to upload. [`At::default`] is nothing uploaded yet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct At {
    pub slice: u32,
    pub level: u32,
    pub row: u32,
}

/// One piece of a change's upload: rows `rows` of the texture's own level
/// `level` of `slice`, and the bytes it detiles and uploads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Piece {
    pub slice: u32,
    pub level: u32,
    pub rows: std::ops::Range<u32>,
    pub bytes: u64,
}

/// What the cut needs of one level of a change's texture: its rows (blocks of a
/// compressed format) and the bytes of one row, and whether its rows may be cut
/// at all. A 2D subresource of one depth slice can
/// ([`mix_formats::texture::Layout::detile_rows_band`]); a volume's cannot,
/// so it is one piece.
#[derive(Clone, Copy, Debug)]
pub struct Level {
    pub rows: u32,
    pub row_bytes: u64,
    pub one_slice: bool,
}

/// A change's upload as pieces, in order and without a gap: every row of every
/// level of every slice once, [`BAND_BYTES`] a piece where the level's rows may
/// be cut and the whole level where they may not. The cut is the same on every
/// frame, so an upload stopped at a row ([`At`]) resumes there.
pub fn pieces(levels: (u32, u32), slices: u32, level_of: impl Fn(u32) -> Level) -> Vec<Piece> {
    let mut out = Vec::new();
    for slice in 0..slices {
        for level in levels.0..levels.1 {
            let l = level_of(level);
            if l.rows == 0 || l.row_bytes == 0 {
                continue;
            }
            // Rows a piece holds: a band's worth where the level may be cut,
            // never none (a row bigger than a band is a piece of its own).
            let step = if l.one_slice { (BAND_BYTES / l.row_bytes).max(1) as u32 } else { l.rows };
            let mut row = 0;
            while row < l.rows {
                let end = row.saturating_add(step).min(l.rows);
                out.push(Piece { slice, level, rows: row..end, bytes: u64::from(end - row) * l.row_bytes });
                row = end;
            }
        }
    }
    out
}

/// The pieces one drain of `room` bytes takes of a change: those from `at` on
/// while the room lasts. `first` says the change is the drain's first: it takes
/// its piece whatever the room left, so a change always moves and a burst cannot
/// stall. A change that is not the drain's first takes none where a piece does
/// not fit, and waits whole for the frame after.
pub fn take_pieces(pieces: &[Piece], at: At, room: u64, first: bool) -> std::ops::Range<usize> {
    let start = pieces
        .iter()
        .position(|p| (p.slice, p.level, p.rows.start) >= (at.slice, at.level, at.row))
        .unwrap_or(pieces.len());
    let mut bytes = 0u64;
    let mut end = start;
    while end < pieces.len() {
        let after = bytes.saturating_add(pieces[end].bytes);
        let forced = end == start && first;
        if !forced && after > room {
            break;
        }
        bytes = after;
        end += 1;
    }
    start..end
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_keeps_the_longest_drains_time_and_its_own_split() {
        let mut w = Worst::default();
        w.note(1_500_000, 3, 1024, Parts { take: 10, make: 200, upload: 900, ..Parts::default() });
        w.note(76_970_000, 186, 58 << 20, Parts { take: 40, make: 31_000, upload: 40_000, copy: 100, ..Parts::default() });
        // A short drain after it changes nothing: the split printed is the
        // longest drain's, and its own count is not mixed into it.
        w.note(900_000, 1, 0, Parts { take: 1, ..Parts::default() });
        assert_eq!(w.drains, 3, "every drain is counted");
        assert_eq!(w.jobs, 186, "the longest drain's changes");
        assert_eq!(w.bytes, 58 << 20, "and its texels");
        assert_eq!((w.max_ms() * 100.0).round() / 100.0, 76.97, "as the line prints it");
        assert_eq!((w.max_mib() * 100.0).round() / 100.0, 58.0);
        assert_eq!(
            w.parts.ms(),
            "[take 0.04 make 31.00 upload 40.00 copy 0.10]",
            "the split is the longest drain's, in milliseconds"
        );
    }

    #[test]
    fn a_window_taken_starts_again_at_nothing() {
        let mut w = Worst::default();
        w.note(5_000_000, 2, 100, Parts { make: 5_000, ..Parts::default() });
        let window = w.take();
        assert_eq!(window.drains, 1);
        assert_eq!(window.max_ms(), 5.0);
        // What the next window reads has none of it.
        assert_eq!(w, Worst::default());
        assert_eq!(w.max_ms(), 0.0);
        assert_eq!(w.parts.ms(), "[take 0.00 make 0.00 upload 0.00 copy 0.00]");
    }

    #[test]
    fn the_slowest_staging_and_detiling_phases_can_be_in_separate_drains() {
        let mut window = Worst::default();
        let acquisitions = StagingAcquisitions { micros: 29_000, fresh: 1, ..Default::default() };
        window.note(32_000_000, 1, 4096, Parts {
            stage: 30_000, staging_acquisitions: acquisitions, ..Default::default()
        });
        window.note(56_000_000, 120, 8 << 20, Parts { stage: 700, detile: 50_000, ..Default::default() });
        assert_eq!(window.jobs, 120);
        assert_eq!(window.parts.stage, 700);
        assert_eq!(window.stage_peak, 30_000);
        assert_eq!(window.stage_peak_acquisitions, acquisitions);
        assert_eq!(window.detile_peak, 50_000);
    }

    #[test]
    fn a_frames_allowance_is_spent_at_its_deadline_and_reopened_by_the_next_frame() {
        let start = Instant::now();
        let mut slot = Some(Slot { frame: 7, until: start + ms(3), bounded: true });
        assert!(!slot.as_ref().unwrap().spent(start), "the frame starts with time to spend");
        assert!(!slot.as_ref().unwrap().spent(start + Duration::from_micros(2_999)), "up to the deadline, not past it");
        assert!(slot.as_ref().unwrap().spent(start + ms(3)), "at the deadline the frame's work is done");
        // The frame's next drain sees the same deadline, not a new one.
        let again = allowance(&mut slot, 7, start + ms(4), ms(3)).expect("an allowance");
        assert_eq!(again.until, start + ms(3), "the frame's next drain sees the same deadline");
        assert!(again.spent_for(7, start + ms(4)));
        assert!(!again.spent_for(8, start + ms(4)), "an old deadline does not limit the next frame's take");
        // A new frame opens a new one.
        let next = allowance(&mut slot, 8, start + ms(4), ms(3)).expect("an allowance");
        assert_eq!(next.until, start + ms(7));
        assert!(!next.spent(start + ms(6)));
    }

    #[test]
    fn a_runs_first_drain_is_bounded_like_any_other_frame() {
        let start = Instant::now();
        let mut slot = None;
        let first = allowance(&mut slot, 1, start, ms(4)).expect("an allowance");
        assert_eq!(first.until, start + ms(4), "the first frame opens its own deadline");
        assert!(!first.spent(start + ms(3)), "and has the time it was given");
        assert!(first.spent(start + ms(4)));
    }

    #[test]
    fn no_budget_is_the_drain_unbounded_and_the_line_reads_it_so() {
        let start = Instant::now();
        // No allowance is ever opened under a zero budget, which is why the
        // slot the drain holds stays unbounded (`bounded` false).
        let mut slot = Some(Slot { frame: 0, until: start, bounded: false });
        assert!(allowance(&mut slot, 1, start, Duration::ZERO).is_none(), "no allowance to stop at");
        // Hours later it still is not stopped: this is the old drain, every
        // change, with no allowance opened for it.
        assert!(allowance(&mut slot, 1, start + Duration::from_secs(3600), Duration::ZERO).is_none());
        assert!(!slot.as_ref().unwrap().spent(start + Duration::from_secs(3600)));
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// A change of a 4096 x 4096 BC7 texture as the drain uploads it: level 0 is
    /// 1,024 block rows of 16 KiB (16 MiB), and every level after it a quarter
    /// of the one before, as a texture's levels are.
    fn a_4k_change() -> (Vec<Piece>, u64) {
        let blocks = |level: u32| (1024u32 >> level).max(1);
        let at = move |level: u32| Level { rows: blocks(level), row_bytes: u64::from(blocks(level)) * 16, one_slice: true };
        let pieces = pieces((0, 7), 1, at);
        let bytes = pieces.iter().map(|p| p.bytes).sum();
        (pieces, bytes)
    }

    #[test]
    fn a_changes_upload_is_cut_into_bands_that_cover_every_row_once() {
        let (pieces, bytes) = a_4k_change();
        // Level 0's 16 MiB in 1 MiB bands, then level 1's 4 MiB and the rest of
        // the chain, every byte of it once.
        assert_eq!(bytes, (16 << 20) + (4 << 20) + (1 << 20) + (256 << 10) + (64 << 10) + (16 << 10) + (4 << 10));
        assert!(pieces.iter().all(|p| p.bytes <= BAND_BYTES), "a piece is a band");
        for level in 0..7u32 {
            let rows: u32 = pieces.iter().filter(|p| p.level == level).map(|p| p.rows.len() as u32).sum();
            assert_eq!(rows, (1024u32 >> level).max(1), "level {level} is covered once, with no gap");
            // In order, and each band starts where the one before it ended.
            let mut at = 0;
            for p in pieces.iter().filter(|p| p.level == level) {
                assert_eq!(p.rows.start, at, "level {level} has no gap in it");
                at = p.rows.end;
            }
        }
    }

    /// The budget's own test, on the bytes the drain detiles: a change bigger
    /// than a frame's room is uploaded a piece at a time, and no drain takes more
    /// than its room. This is the rule `n18-last` broke: one drain detiled 128.36
    /// MiB (`drain_max_mib`) in 65.27 ms against a 4 ms budget, because the whole
    /// batch was uploaded at once and nothing asked it to stop.
    #[test]
    fn one_drain_takes_no_more_than_its_room_and_a_huge_change_takes_several() {
        let (pieces, total) = a_4k_change();
        let room = room(ms(4));
        assert_eq!(room, 4_000 * 2_048, "2 KiB a microsecond, so 7.8 MiB at 4 ms");
        assert!(room >= 7 << 20, "about 4 ms at the measured 0.45 ms a MiB");
        // The drains a change of this size takes: each takes its room's worth.
        let mut at = At::default();
        let mut frames = Vec::new();
        while !pieces.is_empty() {
            let taken = take_pieces(&pieces, at, room, true);
            if taken.is_empty() {
                break;
            }
            let bytes: u64 = pieces[taken.clone()].iter().map(|p| p.bytes).sum();
            let last = &pieces[taken.end - 1];
            at = At { slice: last.slice, level: last.level, row: last.rows.end };
            frames.push(bytes);
        }
        assert_eq!(frames.iter().sum::<u64>(), total, "every byte of the change went, once");
        assert_eq!(frames.len(), total.div_ceil(room) as usize, "the change takes its room's worth of frames");
        assert!(frames.len() > 1, "one drain uploaded the whole change: {frames:?}");
        for bytes in &frames {
            assert!(*bytes <= room, "a drain detiled {bytes} bytes of a {room} byte room");
        }
        // What the drain did before this rule: every piece of the change in one
        // drain, however big it is (`MIX_LARP_DRAIN_MS=0` still does, as the
        // A/B). That is the 128.36 MiB `n18-last` detiled in 58.21 ms against a
        // 4 ms budget, and it is what the assertions above are about.
        let unbounded: u64 = pieces.iter().map(|p| p.bytes).sum();
        assert!(unbounded > room, "the unbounded drain is over the room: {unbounded} bytes");
    }

    /// What the cut needs of one of a texture's own levels, as the upload reads
    /// it off a console layout (`metal::texture::upload_one`'s closure).
    fn of_layout(layout: &mix_formats::texture::Layout, first_mip: u32) -> impl Fn(u32) -> Level + '_ {
        move |own: u32| {
            let lmip = first_mip + own;
            match layout.mips.get(lmip as usize) {
                Some(info) => Level {
                    rows: info.height,
                    row_bytes: u64::from(info.width) * u64::from(layout.desc.element_bytes),
                    one_slice: layout.subresource_depth(lmip) == 1,
                },
                None => Level { rows: 0, row_bytes: 0, one_slice: true },
            }
        }
    }

    /// The cut against a real console layout and a real detile: a change of a
    /// 1024 x 1024 BC7 texture, uploaded a piece a frame, assembles to exactly
    /// the bytes the whole level detiles to --- row for row, on every level.
    /// Each piece writes its rows of the same linear image the upload writes
    /// into the texture (`Layout::detile_rows_band` at `rows.start * row`, the
    /// origin `metal::texture::upload_one` gives `stream.upload`), so a band
    /// that started at the wrong row, covered one twice or skipped one cannot
    /// pass, and neither can a drain that stopped before a piece.
    #[test]
    fn the_pieces_of_a_change_a_frame_at_a_time_detile_to_the_bytes_its_whole_level_detiles_to() {
        use mix_formats::texture::{Dimension, Swizzle, Texture, TextureDesc};
        let layout = Texture::new(&TextureDesc {
            dimension: Dimension::Tex2d,
            width: 2048,
            height: 2048,
            depth_or_array: 1,
            mips: 4,
            // BC7: 16 bytes a 4 x 4 block, so a level's rows are blocks and the
            // cut is in blocks, as the compressed formats the title streams are.
            format: 77,
            samples: 1,
            swizzle: Swizzle::SW_4KB_S,
        })
        .expect("a console layout")
        .planes[0]
            .layout
            .clone();
        assert_eq!((layout.desc.element_bytes, layout.desc.block), (16, 4), "BC7, cut in blocks of 4 rows");
        let element = layout.desc.element_bytes as usize;
        // Tiled bytes of its own pattern, the whole texture.
        let tiled: Vec<u8> = (0..layout.size as usize).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
        let levels = (0, 4);
        let pieces = pieces(levels, 1, of_layout(&layout, 0));
        // What each level detiles to, the whole level at once: what a drain that
        // uploaded it in one batch would have staged.
        let whole: Vec<(std::ops::Range<u32>, Vec<u8>)> = (levels.0..levels.1)
            .map(|level| {
                let info = &layout.mips[level as usize];
                let row = info.width as usize * element;
                let image = row * info.height as usize;
                let mut bytes = vec![0u8; image];
                layout.detile(&tiled, level, 0, &mut bytes, row, image).expect("detiled");
                (0..info.height, bytes)
            })
            .collect();
        // A frame's room of 1.5 MiB: the 4 MiB level 0 takes four bands of 128
        // block rows, a band to a frame, and the levels under it go a frame with
        // the last of them.
        let room_bytes = 1_572_864u64;
        assert!(whole[0].1.len() as u64 > room_bytes * 2, "the change is a few frames' rooms");
        // The drains, a piece at a time, into the linear image each level's rows
        // go to --- the image the upload copies from, row by row.
        let mut got: Vec<Vec<u8>> = whole.iter().map(|(_, bytes)| vec![0u8; bytes.len()]).collect();
        let mut at = At::default();
        let mut drains = 0;
        let mut detiled = 0u64;
        let mut went = 0usize;
        loop {
            let taken = take_pieces(&pieces, at, room_bytes, true);
            if taken.is_empty() {
                break;
            }
            drains += 1;
            assert!(drains < 100, "the cut does not reach the end of the change");
            went = taken.end;
            let mut bytes = 0u64;
            for piece in &pieces[taken.clone()] {
                let info = &layout.mips[piece.level as usize];
                let row = info.width as usize * element;
                let mut band = vec![0u8; piece.bytes as usize];
                layout
                    .detile_rows_band(&tiled, piece.level, 0, &mut band, row, piece.rows.clone())
                    .expect("detiled");
                let to = &mut got[piece.level as usize];
                let (from, upto) = (piece.rows.start as usize * row, piece.rows.end as usize * row);
                assert_eq!(upto - from, band.len(), "a band is whole rows");
                to[from..upto].copy_from_slice(&band);
                bytes += piece.bytes;
                at = At { slice: piece.slice, level: piece.level, row: piece.rows.end };
            }
            assert!(bytes <= room_bytes || taken.len() == 1, "drain {drains} detiled {bytes} bytes of a {room_bytes} byte room");
            detiled += bytes;
        }
        assert_eq!(went, pieces.len(), "the frames reached the end of the change");
        assert!(drains > 1, "one drain uploaded the whole change: {drains}");
        assert_eq!(detiled, pieces.iter().map(|p| p.bytes).sum::<u64>(), "every byte of the change went, once");
        for (level, ((_, expected), got)) in whole.iter().zip(&got).enumerate() {
            assert_eq!(
                got.len(),
                expected.len(),
                "level {level} is {} bytes one way and {} the other",
                expected.len(),
                got.len()
            );
            // Not the size: the bytes. A band out of place, twice, or missing
            // shows here.
            assert_eq!(got, expected, "level {level} of the change a piece a frame is not the level whole");
        }
    }

    #[test]
    fn a_drains_first_change_moves_even_where_the_room_is_gone() {
        let (pieces, _) = a_4k_change();
        // A change that is not the drain's first waits whole for the frame
        // after, but the drain's own first always makes its piece: a burst
        // cannot stall.
        assert!(take_pieces(&pieces, At::default(), 0, false).is_empty(), "a change that does not fit waits");
        let first = take_pieces(&pieces, At::default(), 0, true);
        assert_eq!(first.len(), 1, "the drain's first change takes one piece whatever the room");
        // A room of three bands takes three, and the rest waits.
        let three = take_pieces(&pieces, At::default(), 3 * BAND_BYTES, true);
        assert_eq!(three.len(), 3);
        assert_eq!(pieces[three.clone()].iter().map(|p| p.bytes).sum::<u64>(), 3 * BAND_BYTES);
        // The pieces after them are the next frame's, from where this one stopped.
        let last = &pieces[three.end - 1];
        let next = take_pieces(&pieces, At { slice: last.slice, level: last.level, row: last.rows.end }, BAND_BYTES, true);
        assert_eq!(next.start, three.end, "the frame after starts where this one stopped");
        assert_eq!(next.len(), 1);
    }

    /// A small change: a 1024 x 1024 BC7 texture's two levels, 1.25 MiB, so it
    /// fits in what a frame's room has left after an ordinary refresh.
    fn a_small_change() -> (Vec<Piece>, u64) {
        let blocks = |level: u32| (256u32 >> level).max(1);
        let at = move |level: u32| Level { rows: blocks(level), row_bytes: u64::from(blocks(level)) * 16, one_slice: true };
        let pieces = pieces((0, 2), 1, at);
        let bytes = pieces.iter().map(|p| p.bytes).sum();
        (pieces, bytes)
    }

    /// A change that lands between two refreshes is handed over in the frame it
    /// landed in, out of what that frame has left --- not out of a room of its
    /// own. The frame's one drain used to be the reason this never came up: a
    /// frame has 1.5-3.5 drains in `c8-a`'s windows, and a hand-over at the
    /// landing runs early in a frame, where the time allowance is still fresh.
    ///
    /// Fails on the drain that read [`room`] a drain (`left` returning `self.room`):
    /// every assertion about `left` here is the difference.
    #[test]
    fn a_change_that_lands_while_the_frame_has_room_is_handed_over_in_that_frame() {
        let budget = ms(4);
        let room = room(budget);
        let mut frame = Room::new();
        // The frame's refresh took one band of a change, and no more.
        frame.open(41, room).spend(BAND_BYTES);
        assert_eq!(frame.open(41, room).left(), room - BAND_BYTES, "a second drain of a frame opened a room of its own");
        // The change that lands after it takes the leftovers, and all of it
        // fits: it is whole before the next refresh.
        let (pieces, bytes) = a_small_change();
        assert!(bytes < frame.open(41, room).left(), "the change is what the frame had left");
        let taken = take_pieces(&pieces, At::default(), frame.open(41, room).left(), true);
        assert_eq!(taken, 0..pieces.len(), "a change that landed between two refreshes was not handed over in its own frame");
        frame.spend(bytes);
        // What the frame has left is its one room less both drains' bytes: the
        // hand-over did not open a second one.
        assert_eq!(frame.open(41, room).left(), room - BAND_BYTES - bytes, "the frame's own total");
        // The next frame is a whole room again, so the wait is one frame's, not for ever.
        assert_eq!(frame.open(42, room).left(), room);
    }

    /// A frame's bytes are the frame's: its refresh and every drain it hands
    /// over come out of one room, so no frame detiles two. This is the test the
    /// brief's "the frame's bytes never exceed the room" is read from, with the
    /// change a piece of the way in at the end of each frame and no byte going
    /// twice.
    #[test]
    fn no_frames_drains_detile_more_than_its_one_room() {
        let (pieces, total) = a_4k_change();
        let room = room(ms(4));
        // Each drain's first change takes a piece whatever the room, so a frame
        // of three drains may go a piece past its room --- and no further.
        let slack = 3 * BAND_BYTES;
        let mut frame = Room::new();
        let mut at = At::default();
        let mut frames = Vec::new();
        let mut reached = false;
        for number in 1..=8u64 {
            // The frame's refresh, then, in the same frame, two changes handed
            // over at their landings: three drains, one room.
            let mut bytes = 0u64;
            for _ in 0..3 {
                if reached {
                    break;
                }
                let taken = take_pieces(&pieces, at, frame.open(number, room).left(), true);
                if taken.is_empty() {
                    break;
                }
                let last = &pieces[taken.end - 1];
                at = At { slice: last.slice, level: last.level, row: last.rows.end };
                let took = pieces[taken.clone()].iter().map(|p| p.bytes).sum::<u64>();
                bytes += took;
                // The drain's bytes are the frame's the moment it detiled them.
                frame.spend(took);
                reached = taken.end == pieces.len();
            }
            frames.push(bytes);
            if reached {
                break;
            }
        }
        assert!(reached, "the frames did not reach the end of the change: {frames:?}");
        assert_eq!(frames.iter().sum::<u64>(), total, "every byte of the change went, once");
        for (number, bytes) in frames.iter().enumerate() {
            assert!(
                *bytes <= room + slack,
                "frame {} detiled {bytes} bytes of a {room} byte room plus a piece a drain",
                number + 1
            );
        }
        assert!(frames.len() > 1, "one frame paid for the whole change: {frames:?}");
    }

    /// The wait a change has for its hand-over, as the window keeps it: every
    /// change counted, the longest, and the middle one's --- the number the
    /// logs did not have (`waiting` is a backlog, not a latency).
    #[test]
    fn a_windows_waits_are_the_frames_its_changes_waited_and_the_median_of_them() {
        let mut window = Wait::default();
        assert_eq!((window.taken, window.max, window.med()), (0, 0, 0), "no change took, no wait");
        for frames in [0, 0, 1, 3] {
            window.note(frames);
        }
        assert_eq!(window.taken, 4);
        assert_eq!(window.max, 3, "the longest wait is the window's");
        assert_eq!(window.med(), 0, "the middle change of [0, 0, 1, 3] waited no frame");
        // A change that waits for the frame's next refresh, which is the case a
        // hand-over at the landing takes away: one frame, every one of them.
        let mut refresh = Wait::default();
        for _ in 0..10 {
            refresh.note(1);
        }
        assert_eq!((refresh.med(), refresh.max), (1, 1));
        // Past the last bucket the histogram counts it there and `max` says how
        // much more: 32 is "32 frames or more".
        let mut far = Wait::default();
        far.note(100);
        assert_eq!((far.med(), far.max), (32, 100));
        // What the line reads is this window, and the next starts at nothing.
        let taken = window.take();
        assert_eq!(taken.taken, 4, "the window that went is the one that had the changes");
        assert_eq!(window, Wait::default(), "a window taken is an empty one");
        assert_eq!(window.take().taken, 0);
    }

    /// Stream-ahead's content test, in the style of the change-a-piece-a-frame
    /// one above: a frame's refresh detiles part of one change, and **another**
    /// change lands after that refresh and is handed over in the same frame. The
    /// hand-over takes what the frame has left, not a room of its own, and each
    /// level of the second change assembles to exactly the bytes its whole level
    /// detiles to --- none of the first change's, no row twice, no row skipped.
    ///
    /// Fails on the drain that read [`room`] a drain: the second change would
    /// take a whole room of its own and the frame's total would be two.
    #[test]
    fn a_change_handed_over_at_its_landing_detiles_to_the_bytes_its_whole_level_detiles_to() {
        use mix_formats::texture::{Dimension, Swizzle, Texture, TextureDesc};
        let layout = Texture::new(&TextureDesc {
            dimension: Dimension::Tex2d,
            width: 2048,
            height: 2048,
            depth_or_array: 1,
            mips: 4,
            format: 77,
            samples: 1,
            swizzle: Swizzle::SW_4KB_S,
        })
        .expect("a console layout")
        .planes[0]
            .layout
            .clone();
        let element = layout.desc.element_bytes as usize;
        let levels = (0, 4);
        let pieces = pieces(levels, 1, of_layout(&layout, 0));
        // Two changes of one shape, each with bytes of its own, so a band of the
        // frame's refresh landing in the hand-over's image shows.
        let tiled = |step: usize| -> Vec<u8> { (0..layout.size as usize).map(|i| (i.wrapping_mul(step) >> 13) as u8).collect() };
        let refresh_bytes = tiled(2_654_435_761);
        let landed_bytes = tiled(1_103_515_245);
        // A room of three bands, so the frame's refresh takes one and its
        // hand-over the two that are left: the exact numbers the two drains are
        // read against.
        let room_bytes = 3 << 20;
        let mut frame = Room::new();
        // Frame 41's refresh: one band of the change that was already there.
        let half = 1 << 20;
        let refresh = take_pieces(&pieces, At::default(), half, true);
        let took = pieces[refresh.clone()].iter().map(|p| p.bytes).sum::<u64>();
        assert!(took <= half, "the refresh detiled {took} of {half} bytes");
        frame.open(41, room_bytes).spend(took);
        // The change that lands after it, a frame's leftovers to be handed over
        // with: a piece at a time, from where the frame's own drain stopped.
        let mut got: Vec<Vec<u8>> = (levels.0..levels.1)
            .map(|level| {
                let info = &layout.mips[level as usize];
                vec![0u8; info.width as usize * element * info.height as usize]
            })
            .collect();
        let mut at = At::default();
        let mut frames = Vec::new();
        let mut number = 41u64;
        let mut went = 0usize;
        loop {
            let taken = take_pieces(&pieces, at, frame.open(number, room_bytes).left(), true);
            if taken.is_empty() {
                break;
            }
            let mut bytes = 0u64;
            for piece in &pieces[taken.clone()] {
                let info = &layout.mips[piece.level as usize];
                let row = info.width as usize * element;
                let mut band = vec![0u8; piece.bytes as usize];
                layout
                    .detile_rows_band(&landed_bytes, piece.level, 0, &mut band, row, piece.rows.clone())
                    .expect("detiled");
                let from = piece.rows.start as usize * row;
                got[piece.level as usize][from..from + band.len()].copy_from_slice(&band);
                bytes += piece.bytes;
                at = At { slice: piece.slice, level: piece.level, row: piece.rows.end };
            }
            frame.spend(bytes);
            frames.push((number, bytes));
            went = taken.end;
            number += 1;
            assert!(frames.len() < 100, "the hand-over did not reach the end of the change");
        }
        let (landing_frame, landing_bytes) = frames[0];
        assert_eq!(landing_frame, 41, "a change that landed between two refreshes waited for the next one");
        // It took the frame's leftovers, and the frame's two drains are one room.
        assert_eq!(landing_bytes, room_bytes - took, "the hand-over took what the frame had left");
        assert_eq!(frames[0].1 + took, room_bytes, "frame 41 detiled its room between its two drains");
        assert_eq!(frames.iter().map(|(_, bytes)| bytes).sum::<u64>(), pieces.iter().map(|p| p.bytes).sum::<u64>(), "every byte of the change went, once");
        assert_eq!(went, pieces.len(), "the frames reached the end of the change");
        // The bytes, not the sizes: each level of the change the landing brought
        // is what its whole level detiles to.
        for (level, got) in got.iter().enumerate() {
            let info = &layout.mips[level];
            let row = info.width as usize * element;
            let image = row * info.height as usize;
            let mut whole = vec![0u8; image];
            layout.detile(&landed_bytes, level as u32, 0, &mut whole, row, image).expect("detiled");
            assert_eq!(got, &whole, "level {level} of a change handed over at its landing is not the level whole");
        }
        // The frame's refresh brought bytes of its own, and a level made from
        // those is not this one: the hand-over assembled the change that landed,
        // not the one the frame was already on.
        let info = &layout.mips[0];
        let row = info.width as usize * element;
        let image = row * info.height as usize;
        let mut refreshed = vec![0u8; image];
        layout.detile(&refresh_bytes, 0, 0, &mut refreshed, row, image).expect("detiled");
        assert_ne!(got[0], refreshed, "the hand-over's image is the frame's refresh instead of the change that landed");
    }

    #[test]
    fn a_volume_is_one_piece_and_no_budget_is_every_piece() {
        // A volume's row range is not one `detile_rows_band` makes, so its levels
        // go whole; and no budget at all is every piece, the old drain.
        let levels = |level: u32| Level { rows: 64, row_bytes: 1 << 20, one_slice: level == 0 };
        let all = pieces((0, 2), 1, levels);
        // Level 0's 64 MiB in 1 MiB bands, and the volume's level of the same
        // size as one piece.
        assert_eq!(all.len(), 64 + 1, "the banded level is 64 bands, the volume's level one piece");
        assert_eq!(all[64].bytes, 64 << 20, "the volume's level goes whole");
        assert_eq!(room(Duration::ZERO), u64::MAX, "no budget, no byte bound");
        assert_eq!(take_pieces(&all, At::default(), u64::MAX, true), 0..all.len());
    }

    #[test]
    fn a_drain_stops_at_the_byte_bound_or_at_its_frames_allowance_and_at_neither_when_unbounded() {
        let start = Instant::now();
        let allowance = Some(Slot { frame: 3, until: start + ms(3), bounded: true });
        // Before the deadline and under the byte bound: it goes on.
        assert!(!stops(1 << 20, 256 << 20, allowance, start));
        assert!(stops(1 << 20, 256 << 20, allowance, start + ms(3)), "the frame's time is gone");
        // The burst's byte bound still stops it, allowance or none.
        assert!(stops(256 << 20, 256 << 20, allowance, start));
        assert!(stops(256 << 20, 256 << 20, None, start));
        assert!(!stops(1 << 20, 256 << 20, None, start + Duration::from_secs(3600)), "no bound, no stop");
    }
}
