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
//! So this module is the field and the line that names what asked for it:
//! [`requested`] where a pipeline is made, `RasterState::conservative` for the
//! strand hair's draws (the `cons=` of a window's `strand_state=`), and
//! [`note_pipeline`] once per pipeline that asks, with its stages' programs, so
//! a run says which passes asked and not only the one the probe watches. Light
//! binning and voxelization ask on the console too, and a hole in either is a
//! different bug with the same cause.

use std::sync::atomic::{AtomicU64, Ordering};

/// `D3D12_CONSERVATIVE_RASTERIZATION_MODE_ON`: the SDK's 1, which is the value
/// a stream's rasterizer subobject carries at +40 when the title asks.
pub(crate) const ON: i32 = 1;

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
}
