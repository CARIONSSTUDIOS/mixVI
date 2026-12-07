//! mac: the conservative rasterization the title's rasterizer state asks for,
//! which Metal has not.
//!
//! The console's rasterizer state is a whole PC `D3D12_RASTERIZER_DESC`
//! (`pipeline::host::GraphicsState::read`, subobject 10, 44 bytes of data),
//! and its last field is `ConservativeRaster`: a triangle covers every pixel
//! it touches, not only the pixels whose centre is inside it. The port reads
//! the field with the rest of the struct and then drops it - `Raster` has no
//! place for it, and Metal has no rasterizer state that would take it.
//!
//! That is load-bearing for geometry thinner than a pixel. A strand of hair is
//! a ribbon a fraction of a pixel wide at 1066x600, so under fill rules it
//! covers almost no pixel centre and the visibility buffer
//! `PS_HairStrandVBuffer` writes stays nearly empty - which is exactly what the
//! runs measured (2k to 5k nonzero texels where the hair should have tens of
//! thousands). The title was told the machine has conservative rasterization
//! tier 3 (`device::OPTIONS`, index 8), so it may well have asked for it.
//!
//! So this module is three things, and nothing else:
//!
//! - the field itself, read where a pipeline is made ([`requested`]), and
//!   printed for the strand hair's draws (`RasterState::conservative`, the
//!   `cons=` of a window's `strand_state=`);
//! - a line naming every pipeline that asked for it, with its stages'
//!   programs, once each and at most [`SAID`] of them ([`said`]) - so a run
//!   says which passes asked, not only the one the probe watches. Light
//!   binning and voxelization ask on the console too, and a hole in either is a
//!   different bug with the same cause;
//! - the approximation a run can ask for instead of an emulation
//!   (`VICTORY_CONSERVATIVE_EMULATE=1`, off by default): the same draw a second
//!   time with its triangles as their edges only ([`second_pass`],
//!   `MTLTriangleFillModeLines`). An edge line rasterizes every pixel the
//!   triangle's edges cross, so fill plus lines covers about what conservative
//!   rasterization covers. It is not the same picture - an edge is a pixel wide
//!   whatever the ribbon is, and the two passes overlap along the edges - but
//!   the pixel program writes the same key per fragment either way, and the
//!   depth test, the write and the viewport are the ones the draw already had.
//!
//! Off by default, because the second draw is a picture of what the console
//! covered and a visibility key is written once per texel anyway: a run that
//! sets the switch is asking a question, not choosing a renderer.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// `D3D12_CONSERVATIVE_RASTERIZATION_MODE_ON`: the SDK's 1, which is the value
/// a stream's rasterizer subobject carries at +40 when the title asks.
pub(crate) const ON: i32 = 1;

/// `MTLTriangleFillModeLines`: a triangle drawn as its edges, one pixel wide.
pub(crate) const FILL_LINES: u64 = 1;

/// Whether a rasterizer state's conservative mode asks for it: the title's own
/// word, where `Raster` keeps it. Any other value - the PC's 0, the console's
/// unused encodings, and the 0 a stream that does not set the subobject leaves
/// - is not a request, so an absent field reads as off and not as "unknown".
pub(crate) fn requested(mode: i32) -> bool {
    mode == ON
}

/// Asker pipelines logged with their own line: 64, and the next one says the
/// log stops here. A title that asks for conservative raster on everything it
/// draws would otherwise bury the run's log in it, and the count itself is
/// what tells the two cases apart.
pub(crate) const SAID: u64 = 64;

/// What the `n`th pipeline that asks gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Said {
    /// Its own line, with its stages' programs.
    Pipeline,
    /// The one line that says no more of them are logged.
    Last,
    /// Nothing.
    Quiet,
}

/// The line the `n`th asker gets: the first [`SAID`] get their own, the next
/// says the log stops, and the rest are quiet. Counted over the run, so a
/// window that makes none of them still leaves the run's log with the ones it
/// did.
pub(crate) fn said(n: u64) -> Said {
    match n {
        1..=SAID => Said::Pipeline,
        n if n == SAID + 1 => Said::Last,
        _ => Said::Quiet,
    }
}

/// Pipelines that asked, over the run.
static ASKED: AtomicU64 = AtomicU64::new(0);

/// mac: the pipeline just made asked for conservative rasterization: name it
/// once, with the programs its stages run, up to [`SAID`] of them.
///
/// `vs` is its vertex or mesh stage's program and `ps` its pixel stage's, as
/// the log names programs everywhere else (16 hex digits, `-` when the stage is
/// not there).
pub(crate) fn note_pipeline(vs: Option<&str>, ps: Option<&str>) {
    let n = ASKED.fetch_add(1, Ordering::Relaxed) + 1;
    match said(n) {
        Said::Pipeline => tracing::info!(
            n,
            vs = vs.unwrap_or("-"),
            ps = ps.unwrap_or("-"),
            "metal conservative rasterization: this pipeline asks for it, and its rasterizer \
             state has none - a thin triangle covers no pixel centre under fill rules"
        ),
        Said::Last => tracing::info!(
            asked = n,
            "metal conservative rasterization: {n} pipelines ask for it and no more than the \
             first {SAID} are logged; this is the last line about them"
        ),
        Said::Quiet => {}
    }
}

/// `VICTORY_CONSERVATIVE_EMULATE=1`, off by default: a draw whose pipeline
/// asked for conservative rasterization is drawn again with its triangles as
/// their edges only.
pub(crate) fn emulate() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("VICTORY_CONSERVATIVE_EMULATE");
        if on {
            tracing::info!(
                "VICTORY_CONSERVATIVE_EMULATE=1: a draw whose pipeline asks for conservative \
                 rasterization is drawn twice - filled, then as its triangles' edges \
                 (MTLTriangleFillModeLines) - which is about the pixels the console's \
                 conservative raster covered"
            );
        }
        on
    })
}

/// Whether a draw gets that second pass: the switch, the title's request, and
/// triangles to draw as edges. `triangles` is false for a point or line
/// topology, for a mesh pipeline (whose draw is a dispatch) and for a geometry
/// pipeline (whose triangles come from the converter's emulation), where the
/// fill mode is either meaningless or not the triangles the title drew.
pub(crate) fn second_pass(conservative: bool, triangles: bool, emulate: bool) -> bool {
    emulate && conservative && triangles
}

/// Draws the emulation ran, over the run and per window: a switch that reached
/// no draw reads `cons_emulated=0` beside a window that drew hair, which is the
/// difference between an arm that answered and an arm that never ran.
static EMULATED: AtomicU64 = AtomicU64::new(0);

/// mac: one draw encoded a second time for [`second_pass`].
pub(crate) fn note_emulated() {
    EMULATED.fetch_add(1, Ordering::Relaxed);
}

/// The draws the emulation ran since the last call, for the frame line.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn take_emulated() -> u64 {
    EMULATED.swap(0, Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_titles_word_is_the_only_request() {
        assert!(requested(ON), "the SDK's ON is a request");
        assert_eq!(ON, 1, "the value a stream's rasterizer subobject carries");
        for other in [0, 2, 3, -1, i32::MAX] {
            assert!(!requested(other), "{other}");
        }
    }

    #[test]
    fn a_quiet_pipeline_reads_as_no_request() {
        // A stream with no rasterizer subobject leaves the field at the
        // struct's zero, which is the PC's OFF: the same word as "asked for
        // nothing", never "asked for something the port has not read".
        assert!(!requested(i32::default()));
    }

    #[test]
    fn the_first_askers_are_named_and_the_log_says_when_it_stops() {
        assert_eq!(said(1), Said::Pipeline, "the first one");
        assert_eq!(said(SAID), Said::Pipeline, "the last one with its own line");
        assert_eq!(said(SAID + 1), Said::Last, "the one that says the log stops");
        assert_eq!(said(SAID + 2), Said::Quiet, "and nothing after it");
        assert_eq!(said(u64::MAX), Said::Quiet, "however many a run makes");
        // The lines are 64 plus the one that stops them, not one a pipeline.
        let own = (1..=SAID * 4).filter(|&n| said(n) == Said::Pipeline).count();
        assert_eq!(own as u64, SAID);
    }

    #[test]
    fn the_second_pass_is_the_switch_and_the_request_and_triangles() {
        assert!(second_pass(true, true, true), "asked, emulated, triangles");
        assert!(!second_pass(true, true, false), "off by default");
        assert!(!second_pass(false, true, true), "the title did not ask");
        assert!(!second_pass(true, false, true), "a point, line or mesh draw");
        assert_eq!(FILL_LINES, 1, "MTLTriangleFillModeLines is 1, not 0 (filled)");
    }

    #[test]
    fn a_window_counts_the_draws_the_emulation_ran_and_starts_again() {
        let _ = take_emulated();
        note_emulated();
        note_emulated();
        assert_eq!(take_emulated(), 2, "both of the window's draws");
        assert_eq!(take_emulated(), 0, "and the next window starts at none");
    }
}
