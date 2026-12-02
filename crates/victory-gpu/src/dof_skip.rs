//! mac: `VICTORY_DOF_SKIP=1` leaves out the title's depth-of-field compute
//! programs. Pack records name each pass with its `CS_*` identifier; the outer
//! `DepthOfField:` family label is not present in runtime containers. This
//! keeps the workaround narrow and off unless explicitly requested.

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

const PROGRAMS: &[&str] = &[
    "CS_TileClassificationDownsample8x8_3a39267b",
    "CS_DOF2TileClassificationDownsample8x8_3a39267b",
    "CS_TileClassificationDownsample3x3_202d41a7",
    "CS_TileClassificationNeighborhood3x3_f310e022",
    "CS_TileClassificationNeighborhood3x3WithLookingGlassMask_f310e022",
    "CS_TileClassificationNeighborhoodBoundary_38d976c4",
    "CS_TileClassificationNeighborhoodBoundaryWithLookingGlassMask_38d976c4",
    "CS_PrefilterColor_ff3b9f16",
    "CS_PrefilterBoundaryColor_2f0c1193",
    "CS_PrefilterColorFullRes_ff3b9f16",
    "CS_PrefilterBoundaryColorFullRes_2f0c1193",
    "CS_SkipPrefilterColor_396b0e7d",
    "CS_MainBlur_446b3af2",
    "CS_SimpleMainBlur_84889d4c",
    "CS_Composite_19260497",
    "CS_SkipComposite_a818a0ae",
    "CS_ResetIndirectArgsBuffer_6615455a",
];

/// Whether the explicit depth-of-field bypass was requested.
pub(crate) fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("VICTORY_DOF_SKIP")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on" | "true"));
        if on {
            tracing::info!("VICTORY_DOF_SKIP=1: title depth-of-field compute pipelines are left out");
        }
        on
    })
}

/// Whether a shader container belongs to the game's depth-of-field passes.
pub(crate) fn program(container: &[u8]) -> Option<&'static str> {
    PROGRAMS.iter().copied().find(|program| {
        let marker = program.as_bytes();
        container.windows(marker.len()).any(|window| window == marker)
    })
}

/// Logs each named shader selected by the bypass once.
pub(crate) fn note_program(stage: &str, hash: &str, program: &str) {
    static SEEN: Mutex<Option<HashSet<String>>> = Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|error| error.into_inner());
    if seen.get_or_insert_with(HashSet::new).insert(hash.to_owned()) {
        tracing::info!(stage, hash, program, "VICTORY_DOF_SKIP: depth-of-field shader will not get a host pipeline");
    }
}
