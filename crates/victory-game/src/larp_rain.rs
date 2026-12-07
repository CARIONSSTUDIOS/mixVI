//! From larp (GIMZZY build, GPL-3.0-or-later) `larp-game/src/hooks.rs`
//! `RainHeightRange`; mac: where the title keeps the rain collision volume's
//! height range, which larp's fix copies with the view it belongs to
//! (`apps/victory` `larp_rain_hooks`). The table holds the title's own
//! instructions, so it is written outside the repository
//! (`tools/macos/larp-rain-table.py`) and compiled in when
//! `VICTORY_LARP_RAIN_TABLE` names it at build time.

use crate::larp_mips::{CallSite, Function};

/// The rain collision volume's height range, read by the height map's
/// build after the next tick may have rewritten it: where the layer copies
/// it and the two reads it points at the copy.
#[derive(Debug, Clone, Copy)]
pub struct RainHeightRange {
    /// `pass_rain_collision_render_prepare_q(phase) -> byte`, the phase's
    /// vt+0x88, run for every phase at the update/render sync: copies the
    /// phase's view (+32) to the copy its depth draws use (+1984).
    pub prepare: Function,
    /// The two calls of `pass_rain_collision_phase_get()` in
    /// `pass_weathering_heightmap_build`, each followed by one load from
    /// what it returns: the top (`[rax+range_at]`), then the bottom
    /// (`[rax+range_at+4]`).
    pub reads: [CallSite; 2],
    /// In the phase object: the top, then the bottom (two floats, world
    /// heights), written only by the phase's update.
    pub range_at: usize,
}

/// larp's table is for one build: Grand Theft Auto VI 1.0.2.1.
const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

#[cfg(victory_larp_rain_table)]
static RAIN: Option<RainHeightRange> = Some(include!(env!("VICTORY_LARP_RAIN_TABLE")));
#[cfg(not(victory_larp_rain_table))]
static RAIN: Option<RainHeightRange> = None;

/// The rain table for the build with this BLAKE3, if built in.
pub fn rain_height_range(blake3_hex: &str) -> Option<&'static RainHeightRange> {
    RAIN.as_ref().filter(|_| blake3_hex.eq_ignore_ascii_case(BUILD))
}
