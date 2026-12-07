//! mac: what the Metal list dropped instead of drawing or dispatching, and
//! why, and what title memory it could not be given.
//!
//! The D3D12 path counts its drops in `crate::draw` (`note_drop`,
//! `note_why`) and reports them from `crate::host`'s frame line. No Metal
//! draw reaches that code: under `VICTORY_GPU=metal` a draw or dispatch
//! whose pipeline is not made, or whose vertex or index buffer no wrap
//! covers, returns from the list without a word, so a class of meshes that
//! goes missing for minutes leaves nothing on the frame line to find it by.
//! This counts those drops per reason ([`Why`]), names the pipeline of the
//! first few in a log line, and carries the wrap lookups that found no wrap
//! (`crate::metal::memory::counts`), which is what a draw lost this way
//! saw.
//!
//! One class of missing mesh is not a drop at all, so no drop count sees it: a
//! graphics draw whose vertex slot names title memory that no wrap holds is
//! bound to `crate::metal::pages::zeros` and drawn anyway (`crate::list::metal`,
//! `bind_draw_rects`), which reads every vertex at the origin. The draw is
//! there, the geometry is one point, and the mesh is gone with nothing said.
//! [`note_zero_vertex_buffer`] counts those and names the pipeline of the
//! first few, under `VICTORY_DRAW_DROP_STATS=1` (off by default): c6-a and
//! c6-b had nothing on the frame line to say what a diner shot was drawn
//! without.
//!
//! One class of drop is gone the other way round: the title draws `TRIANGLE`
//! pipelines with `IASetPrimitiveTopology(RECTANGLE_LIST)`, and the port used
//! to drop every one of those draws (`Why::Rects`). `VICTORY_RECT_LIST_FIX`
//! draws them; [`note_rect_list_draw`] counts them per frame under the same
//! switch, so a run says how many the fix gave back rather than leaving them
//! out of the frame line altogether.
//!
//! Counting costs one atomic add per dropped draw and the naming one lock in
//! [`SAMPLE`] drops, since a run may drop thousands a frame.
//!
//! Plain std, so its tests run everywhere.

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Why the list dropped a draw or dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum Why {
    /// Its pipeline has no Metal pipeline: still being made, its shader
    /// skipped (`VICTORY_SKIP_PIPELINES`), or Metal refused it.
    Pipeline,
    /// A vertex or index address has no wrap over it, so the buffer the GPU
    /// would read from cannot be named: the title's memory there could not be
    /// given to Metal (a refused lazy chunk, `crate::metal::memory`).
    Place,
    /// Its pipeline has no primitive for its topology, or the draw names no
    /// index buffer.
    Primitive,
    /// A rectangle list whose pipeline has no geometry program.
    Rects,
    /// Its state or arguments could not be given to the Metal pipeline.
    Bind,
}

impl Why {
    /// Every reason, in the order the line reports them.
    const ALL: [Why; 5] = [Why::Pipeline, Why::Place, Why::Primitive, Why::Rects, Why::Bind];

    fn name(self) -> &'static str {
        match self {
            Why::Pipeline => "no Metal pipeline",
            Why::Place => "no wrap over the buffer",
            Why::Primitive => "no primitive",
            Why::Rects => "rectangle list without a geometry program",
            Why::Bind => "would not bind",
        }
    }
}

/// Drops by reason, since the last line.
static COUNT: [AtomicU64; Why::ALL.len()] = [const { AtomicU64::new(0) }; Why::ALL.len()];

/// One drop in this many is looked at for a pipeline to name; the first
/// [`NAMED`] of a reason always are.
const SAMPLE: u64 = 64;
/// Log lines naming the pipeline of a drop, per reason.
const NAMED: u8 = 2;

/// How many of each reason have been named already.
static NAMED_SO_FAR: Mutex<[u8; Why::ALL.len()]> = Mutex::new([0; Why::ALL.len()]);

/// Counts a draw or dispatch the list dropped for `why`, and names the
/// pipeline `key` gives for the first few of that reason.
pub(crate) fn note(why: Why, key: impl FnOnce() -> String) {
    let seen = COUNT[why as usize].fetch_add(1, Relaxed);
    if seen >= u64::from(NAMED) && !seen.is_multiple_of(SAMPLE) {
        return;
    }
    let mut named = NAMED_SO_FAR.lock().unwrap_or_else(|e| e.into_inner());
    let named = &mut named[why as usize];
    if *named < NAMED {
        *named += 1;
        tracing::info!(
            why = why.name(),
            pipeline = %key(),
            "metal list: a draw or dispatch dropped"
        );
    }
}

/// Whether what a frame lost and what a fix gave it back is counted
/// (`VICTORY_DRAW_DROP_STATS=1`, off by default): one branch on the binding of
/// a vertex slot the title named and one on a rectangle list's bind, and
/// nothing when the switch is off.
pub(crate) fn stats_on() -> bool {
    #[cfg(test)]
    if tests::DRAW_DROP_STATS_HERE.with(std::cell::Cell::get) {
        return true;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = stats_on_rule(std::env::var("VICTORY_DRAW_DROP_STATS").ok().as_deref());
        if on {
            tracing::info!(
                "VICTORY_DRAW_DROP_STATS=1: a draw the list drew over a vertex buffer of zeros (no wrap held its title memory, so every vertex is the origin), and a rectangle list `VICTORY_RECT_LIST_FIX` draws where it used to drop one, are counted per frame and named by their pipeline"
            );
        }
        on
    })
}

/// `VICTORY_DRAW_DROP_STATS`'s rule: on only for `1`.
fn stats_on_rule(value: Option<&str>) -> bool {
    value.map(str::trim) == Some("1")
}

/// Draws the list drew over a vertex buffer of zeros, since the last line.
static ZEROED: AtomicU64 = AtomicU64::new(0);

/// How many of those have been named already ([`NAMED`]).
static ZEROED_NAMED: Mutex<u64> = Mutex::new(0);

/// Counts a draw whose vertex buffer was zeros, and names the pipeline `key`
/// gives for the first few, the same way a drop is named.
pub(crate) fn note_zero_vertex_buffer(key: impl FnOnce() -> String) {
    if !stats_on() {
        return;
    }
    let seen = ZEROED.fetch_add(1, Relaxed);
    if seen >= u64::from(NAMED) && !seen.is_multiple_of(SAMPLE) {
        return;
    }
    let mut named = ZEROED_NAMED.lock().unwrap_or_else(|e| e.into_inner());
    if *named < u64::from(NAMED) {
        *named += 1;
        tracing::info!(
            pipeline = %key(),
            "metal list: a draw drew over a vertex buffer of zeros"
        );
    }
}

/// Rectangle lists `VICTORY_RECT_LIST_FIX` draws where the port used to drop
/// them, since the last line.
static RECT_LISTS: AtomicU64 = AtomicU64::new(0);

/// How many of those have been named already ([`NAMED`]).
static RECT_LISTS_NAMED: Mutex<u64> = Mutex::new(0);

/// Counts a rectangle list drawn where the port used to drop it (a `TRIANGLE`
/// pipeline the title draws with `IASetPrimitiveTopology(RECTANGLE_LIST)`,
/// `VICTORY_RECT_LIST_FIX`), and names the pipeline `key` gives for the first
/// few, the same way a drop is named.
pub(crate) fn note_rect_list_draw(key: impl FnOnce() -> String) {
    if !stats_on() {
        return;
    }
    let seen = RECT_LISTS.fetch_add(1, Relaxed);
    if seen >= u64::from(NAMED) && !seen.is_multiple_of(SAMPLE) {
        return;
    }
    let mut named = RECT_LISTS_NAMED.lock().unwrap_or_else(|e| e.into_inner());
    if *named < u64::from(NAMED) {
        *named += 1;
        tracing::info!(
            pipeline = %key(),
            "metal list: a rectangle list drawn where the port used to drop it"
        );
    }
}

/// The line's tail: the drops per frame by reason since the last one, and
/// what `counts` gave as (chunks Metal refused to wrap, ranges reaching past
/// their wrap, lookups outside every wrap, lookups of an address of 0, pages
/// wrapped on demand for a draw's buffer) - all zero: empty.
///
/// The drops are per frame because they are counted per line; the title
/// memory is since the run began, the way `crate::metal::memory` keeps it, and
/// the line says so, since a total read as a rate is a lead out of nothing
/// (show-ow2's 940,093 over its 240 s run was read as 319,000 per 5 s).
pub(crate) fn report(frames: f64, counts: (u64, u64, u64, u64, u64)) -> String {
    let per_frame: Vec<(Why, f64)> = Why::ALL
        .into_iter()
        .map(|why| (why, COUNT[why as usize].swap(0, Relaxed) as f64 / frames.max(1.0)))
        .filter(|(_, n)| *n != 0.0)
        .collect();
    let dropped: f64 = per_frame.iter().map(|(_, n)| n).sum();
    let zeroed = ZEROED.swap(0, Relaxed) as f64 / frames.max(1.0);
    let rects = RECT_LISTS.swap(0, Relaxed) as f64 / frames.max(1.0);
    let (refused, crossings, missings, at_zero, wrapped_now) = counts;
    if per_frame.is_empty() && zeroed == 0.0 && rects == 0.0 && refused == 0 && crossings == 0 && missings == 0 && at_zero == 0 && wrapped_now == 0 {
        return String::new();
    }
    let mut line = String::new();
    if !per_frame.is_empty() {
        let whys: Vec<String> = per_frame
            .iter()
            .map(|(why, n)| format!("{} {n:.0}", why.name()))
            .collect();
        line.push_str(&format!("; dropped {dropped:.0} draws and dispatches a frame: {}", whys.join(", ")));
    }
    if zeroed != 0.0 {
        line.push_str(&format!(
            "; drew {zeroed:.0} draws and dispatches a frame over a vertex buffer of zeros"
        ));
    }
    if rects != 0.0 {
        line.push_str(&format!(
            "; drew {rects:.0} rectangle lists a frame that used to drop"
        ));
    }
    if refused != 0 || crossings != 0 || missings != 0 || at_zero != 0 || wrapped_now != 0 {
        let misses_a_frame = missings as f64 / frames.max(1.0);
        line.push_str(&format!(
            "; title memory since the run began: {refused} chunks Metal would not wrap, {crossings} \
             ranges reaching past their wrap, {missings} lookups that found no wrap at all \
             ({misses_a_frame:.0} a frame), {at_zero} lookups of an address of 0 (an unset slot), \
             {wrapped_now} pages wrapped on demand for a draw's buffer"
        ));
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The counters are the process's, so one test touches them at a time.
    fn alone() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    thread_local! {
        /// `VICTORY_DRAW_DROP_STATS` is on for this thread's counting ([`DrawDropStatsHere`]).
        pub(crate) static DRAW_DROP_STATS_HERE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    pub(crate) struct DrawDropStatsHere;

    impl DrawDropStatsHere {
        pub(crate) fn new() -> Self {
            DRAW_DROP_STATS_HERE.with(|on| on.set(true));
            DrawDropStatsHere
        }
    }

    impl Drop for DrawDropStatsHere {
        fn drop(&mut self) {
            DRAW_DROP_STATS_HERE.with(|on| on.set(false));
        }
    }

    /// A report with nothing counted and nothing refused is no line at all.
    #[test]
    fn a_quiet_frame_has_no_line() {
        let _alone = alone();
        let _ = report(1.0, (0, 0, 0, 0, 0));
        assert_eq!(report(1.0, (0, 0, 0, 0, 0)), "");
    }

    /// Drops are counted by reason and reported per frame, the reasons that
    /// dropped left in and the others out, and the line takes the counts.
    #[test]
    fn drops_are_reported_per_frame_by_reason() {
        let _alone = alone();
        let _ = report(1.0, (0, 0, 0, 0, 0));
        note(Why::Pipeline, String::new);
        note(Why::Pipeline, String::new);
        note(Why::Place, String::new);
        let line = report(1.0, (0, 0, 0, 0, 0));
        assert!(line.contains("dropped 3 draws and dispatches a frame"), "{line}");
        assert!(line.contains("no Metal pipeline 2"), "{line}");
        assert!(line.contains("no wrap over the buffer 1"), "{line}");
        assert!(!line.contains("no primitive"), "a reason that dropped nothing is left out: {line}");
        assert_eq!(report(1.0, (0, 0, 0, 0, 0)), "", "the line took the counts");
    }

    /// What the wrap table could not give is on the line too, on its own: a
    /// draw lost to unwrapped title memory need not have been counted.
    #[test]
    fn refused_wraps_are_reported_without_drops() {
        let _alone = alone();
        let _ = report(1.0, (0, 0, 0, 0, 0));
        let line = report(1.0, (3, 11, 40, 0, 0));
        assert!(line.contains("3 chunks Metal would not wrap"), "{line}");
        assert!(line.contains("11 ranges reaching past their wrap"), "{line}");
        assert!(line.contains("40 lookups that found no wrap at all"), "{line}");
        assert!(!line.contains("dropped"), "{line}");
    }

    /// The title memory's numbers are since the run began and the line says so,
    /// with the misses as a rate beside them: show-ow2's 940,093 over 240 s was
    /// read as 319,000 per 5 s, and that misreading became a lead for the empty
    /// open world.
    #[test]
    fn title_memory_is_labelled_as_since_the_run_began_and_the_misses_as_a_rate() {
        let _alone = alone();
        let _ = report(1.0, (0, 0, 0, 0, 0));
        // 940,093 misses over the 5,164 frames of one run.
        let line = report(5164.0, (0, 0, 940_093, 0, 0));
        assert!(line.contains("title memory since the run began"), "{line}");
        assert!(line.contains("940093 lookups that found no wrap at all"), "{line}");
        assert!(line.contains("(182 a frame)"), "the rate is beside it: {line}");
        assert_eq!(report(1.0, (0, 0, 0, 0, 0)), "", "the line took the counts");
    }

    /// A lookup of an address of 0 is an unset slot, not title memory a wrap
    /// could hold, and it is reported apart from the misses.
    #[test]
    fn a_lookup_of_an_address_of_zero_is_counted_apart_from_the_misses() {
        let _alone = alone();
        let _ = report(1.0, (0, 0, 0, 0, 0));
        let line = report(1.0, (0, 0, 0, 12, 0));
        assert!(line.contains("0 lookups that found no wrap at all"), "{line}");
        assert!(line.contains("12 lookups of an address of 0 (an unset slot)"), "{line}");
        assert!(!line.contains("dropped"), "{line}");
    }

    /// A page wrapped on demand for a draw's buffer slot is its own count, and
    /// the only thing that puts the tail on the line.
    #[test]
    fn a_page_wrapped_on_demand_is_reported() {
        let _alone = alone();
        let _ = report(1.0, (0, 0, 0, 0, 0));
        let line = report(1.0, (0, 0, 0, 0, 7));
        assert!(line.contains("7 pages wrapped on demand for a draw's buffer"), "{line}");
        assert!(line.contains("0 chunks Metal would not wrap"), "the tail is on the line for it alone: {line}");
        assert!(!line.contains("dropped"), "{line}");
        assert_eq!(report(1.0, (0, 0, 0, 0, 0)), "", "the line took the count");
    }

    /// The naming stops after [`NAMED`] lines for a reason, however many
    /// drops there are: a run may drop thousands a frame.
    #[test]
    fn naming_stops_per_reason() {
        let _alone = alone();
        let _ = report(1.0, (0, 0, 0, 0, 0));
        *NAMED_SO_FAR.lock().unwrap_or_else(|e| e.into_inner()) = [0; Why::ALL.len()];
        for _ in 0..(SAMPLE * 4) {
            note(Why::Bind, String::new);
        }
        assert_eq!(
            NAMED_SO_FAR.lock().unwrap_or_else(|e| e.into_inner())[Why::Bind as usize],
            NAMED
        );
        let line = report(1.0, (0, 0, 0, 0, 0));
        assert!(line.contains(&format!("would not bind {}", SAMPLE * 4)), "{line}");
    }

    /// A draw over a vertex buffer of zeros is not a drop, and with the switch
    /// off nothing is counted at all: the count costs a branch on a switch no
    /// run that does not ask for it pays for.
    #[test]
    fn draws_over_zero_vertex_buffers_are_counted_only_under_the_switch() {
        let _alone = alone();
        assert!(!stats_on(), "off by default");
        let _ = report(1.0, (0, 0, 0, 0, 0));
        note_zero_vertex_buffer(|| "1b6ed0fe".into());
        assert_eq!(report(1.0, (0, 0, 0, 0, 0)), "", "the switch is off: nothing to say");
        let _on = DrawDropStatsHere::new();
        assert!(stats_on());
        note_zero_vertex_buffer(|| "1b6ed0fe".into());
        note_zero_vertex_buffer(|| "ac93e21c".into());
        note_zero_vertex_buffer(|| "39f0e9ae".into());
        let line = report(3.0, (0, 0, 0, 0, 0));
        assert!(line.contains("drew 1 draws and dispatches a frame over a vertex buffer of zeros"), "{line}");
        assert!(!line.contains("dropped"), "not a drop: {line}");
        assert_eq!(report(1.0, (0, 0, 0, 0, 0)), "", "the line took the count");
    }

    /// A rectangle list the fix draws where the port used to drop it is its
    /// own count on the line, and nothing is counted while the switch is off.
    #[test]
    fn rectangle_lists_the_fix_draws_are_counted_under_the_switch() {
        let _alone = alone();
        assert!(!stats_on(), "off by default");
        let _ = report(1.0, (0, 0, 0, 0, 0));
        note_rect_list_draw(|| "4b1c8f0a".into());
        assert_eq!(report(1.0, (0, 0, 0, 0, 0)), "", "the switch is off: nothing to say");
        let _on = DrawDropStatsHere::new();
        for _ in 0..3 {
            note_rect_list_draw(|| "4b1c8f0a".into());
        }
        let line = report(3.0, (0, 0, 0, 0, 0));
        assert!(line.contains("drew 1 rectangle lists a frame that used to drop"), "{line}");
        assert!(!line.contains("dropped"), "not a drop: {line}");
        assert_eq!(report(1.0, (0, 0, 0, 0, 0)), "", "the line took the count");
    }

    /// The switch is `1` and nothing else.
    #[test]
    fn the_switch_is_one_and_nothing_else() {
        assert!(stats_on_rule(Some("1")));
        assert!(stats_on_rule(Some(" 1 ")));
        assert!(!stats_on_rule(Some("0")));
        assert!(!stats_on_rule(Some("yes")));
        assert!(!stats_on_rule(None));
    }
}
