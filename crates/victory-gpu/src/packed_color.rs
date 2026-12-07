//! mac: the storage a packed colour target needs so a shader can write it
//! (`VICTORY_METAL_WRITABLE_SUN_MASK`, on by default). Plain std, so its
//! tests run everywhere.
//!
//! Apple GPUs cannot give the packed 16-bit colour formats a shader write:
//! `MTLPixelFormatBGR5A1Unorm` can be sampled and attached, and a texture in
//! it cannot carry `MTLTextureUsageShaderWrite` (`metal::format::shader_writable`
//! leaves it out, and `metal::texture` then drops that bit from the texture's
//! usage). The title's sun mask is exactly one of those, at the render size,
//! and the `sun-cascade` programs bind it as a UAV — eighteen of them in one
//! frame, `slot=0` at table offset 496, which the post probe prints as
//! `metal packed UAV probe: bound texture lacks shader-write usage`.
//!
//! With the packed storage every one of those dispatches is dropped. The mask
//! then holds only what a draw last left in it: a binary, unshadowed value
//! (the capture `post-sun-mask-before-cascade` and `-after-cascade` of one
//! frame are bit-identical, 0 of 639,600 texels changed, and the texels
//! themselves are `0x0000` or `0xFFFF`). The direct sun term reaches surfaces
//! the cascades would have shaded — the sideways sun on an interior doorway, a
//! hallway open to the sky — and those surfaces land far above the tone curve's
//! white point and clip to flat white along the mask's hard edges.
//!
//! So a target in this format is stored as `RGBA8` and its views name the same
//! backing ([`crate::metal::texture::MetalTexture::packed_color_view`]), which
//! keeps the channel values a shader reads and writes unchanged; only the
//! footprint differs, so a copy to or from the packed footprint has to convert
//! and those copies report unsupported
//! (`List::unsupported_packed_color_copy`). `VICTORY_METAL_WRITABLE_SUN_MASK=0`
//! restores the packed storage, and every write to the mask with it.

#![cfg_attr(not(windows), allow(dead_code))]

/// The switch: on unless the run spells `0`.
pub(crate) const SWITCH: &str = "VICTORY_METAL_WRITABLE_SUN_MASK";

/// `DXGI_FORMAT_B5G5R5A1_UNORM`, the sun mask's format
/// (`metal::format`'s `BGR5A1_UNORM`).
pub(crate) const SUN_MASK: u32 = 86;

/// [`SWITCH`] for this run, read once.
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = on_from(std::env::var_os(SWITCH).as_deref());
        if on {
            tracing::info!(
                "{SWITCH} is on (the default): a packed B5G5R5A1 target is stored as RGBA8, \
                 the only storage a shader can write, so the sun mask's cascade writes land"
            );
        } else {
            tracing::info!(
                "{SWITCH}=0: a packed B5G5R5A1 target keeps its packed storage, and every shader \
                 write to it is dropped (the sun mask keeps the binary value a draw left in it)"
            );
        }
        on
    })
}

/// [`on`] on a switch's value: unset or anything but `0` is on.
fn on_from(value: Option<&std::ffi::OsStr>) -> bool {
    crate::switch::value_is_on_by_default(value)
}

/// Whether a target in console format `console` is stored expanded.
pub(crate) fn writable(console: u32, on: bool) -> bool {
    on && crate::resource::pc_format(console) == SUN_MASK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    /// The defect this rule is for: the sun mask cannot take a shader write in
    /// its packed storage, so with the packed storage every `sun-cascade`
    /// dispatch is dropped. Fails while the switch defaults to off.
    #[test]
    fn the_sun_mask_is_stored_so_a_shader_can_write_it() {
        assert!(on_from(None), "on when the run says nothing");
        assert!(
            writable(SUN_MASK, on()),
            "the sun mask's storage comes out expanded"
        );
    }

    #[test]
    fn the_packed_storage_is_one_value_away() {
        // `VICTORY_METAL_WRITABLE_SUN_MASK=0` for the A/B, and nothing else.
        for on in ["1", "", "true", "yes", "2"] {
            assert!(on_from(Some(OsStr::new(on))), "{on:?}");
        }
        assert!(!on_from(Some(OsStr::new("0"))));
        assert!(
            !writable(SUN_MASK, false),
            "an off switch keeps the packed storage"
        );
    }

    /// Nothing else changes storage: the rule is the mask's format alone.
    #[test]
    fn no_other_format_is_expanded() {
        for console in [
            0, 1, 10, 26, 27, 28, 29, 49, 84, 85, 87, 88, 90, 91, 92, 93, 115,
        ] {
            assert!(!writable(console, true), "{console}");
        }
    }
}
