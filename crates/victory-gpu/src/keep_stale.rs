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
/// one its view now names (`VICTORY_GHOST_FIX`).
///
/// `names` is the memory the view names (`0` when it names none, which says
/// nothing) and `shows` the console memory of the picture the slot holds.
pub(crate) fn foreign(ghost_fix: bool, names: usize, shows: Option<usize>) -> bool {
    ghost_fix && names != 0 && shows.is_some_and(|memory| memory != names)
}

/// Whether `VICTORY_GHOST_FIX` is on: `1` only, so that a run says so.
pub(crate) fn ghost_fix() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_GHOST_FIX"))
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
}
