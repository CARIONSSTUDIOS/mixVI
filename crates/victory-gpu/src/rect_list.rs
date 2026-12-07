//! mac: the rectangle lists the title draws through `TRIANGLE` pipelines
//! (`VICTORY_RECT_LIST_FIX`).
//!
//! The title draws a `TRIANGLE` pipeline with
//! `IASetPrimitiveTopology(RECTANGLE_LIST)` (D3D12.X): three corners a
//! rectangle, the fourth corner and its two triangles made by the geometry
//! emulation. The port only knew that path for a pipeline the title made with
//! `D3D12_PRIMITIVE_TOPOLOGY_TYPE_RECTANGLE`, so every other rectangle list
//! was dropped and counted (`crate::dropstat`, `Why::Rects`).
//!
//! The rule: a pipeline with an input layout keeps its per-vertex elements
//! whatever topology it was made with, so the draw expands its rectangles from
//! the vertices it names (`crate::primitive::expand_rects`).
//!
//! Both are correctness, so they are on unless `VICTORY_RECT_LIST_FIX` reads
//! `0`; the switch exists to bring the old drop back for an A/B. The draws the
//! fix gives back are counted per frame under `VICTORY_DRAW_DROP_STATS=1`
//! (`crate::dropstat::note_rect_list_draw`).
//!
//! Plain std, so its tests run everywhere.

use std::sync::OnceLock;

/// Whether the fix is on: `VICTORY_RECT_LIST_FIX` unset, or anything but `0`.
pub(crate) fn fix() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on_unless_off("VICTORY_RECT_LIST_FIX"))
}

/// Whether a pipeline keeps its input layout's per-vertex elements for
/// rectangle expansion: it has an input layout, and either the title made the
/// pipeline a rectangle list or [`fix`] expands any pipeline a
/// `RECTANGLE_LIST` draw names.
pub(crate) fn inputs_kept(has_inputs: bool, rectangle_list: bool, fix: bool) -> bool {
    has_inputs && (rectangle_list || fix)
}


#[cfg(test)]
mod tests {
    use super::*;

    /// A `TRIANGLE` pipeline the title draws with `RECTANGLE_LIST` keeps its
    /// input layout's per-vertex elements, so the draw expands its rectangles
    /// instead of dropping; `VICTORY_RECT_LIST_FIX=0` puts the old rule back.
    #[test]
    fn a_triangle_pipeline_with_inputs_keeps_its_rectangle_elements() {
        assert!(inputs_kept(true, false, true), "the fix expands it");
        assert!(!inputs_kept(true, false, false), "the old rule dropped it");
        assert!(inputs_kept(true, true, false), "a rectangle list as the title made it");
        assert!(inputs_kept(true, true, true));
        assert!(!inputs_kept(false, true, true), "no input layout: the geometry shader's corner");
    }
}
