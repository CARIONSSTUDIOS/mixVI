//! mac: D3D12's rule for reading another resource's texels, so that
//! `crate::alias_blame` can tell a view's own storage from another resource's —
//! defect 16's family (a sailboat painting and a wall clock showing the outdoor
//! sky).
//!
//! `metal::texture::TexKey` names an address, a shape and the size of a texel,
//! not a format, so a sampled view can be served the render target's Metal
//! texture found at its address (`texture_of`'s plain lookup, its target-key
//! fallback, `cached`). Two very different things look like that, and only one
//! is a fault:
//!
//! - **the console's own pairing.** A title R9G9B9E5 texture is stored as Metal
//!   `R32UINT`, because Apple GPUs cannot give `RGB9E5Float` a shader write
//!   (`make_with_mip_policy`), and its sampled views are then made in
//!   `RGB9E5Float` over that storage (`format::rgb9e5_storage`,
//!   `descriptor::metal`). In the log this is `view_format=67 shown_format=53`,
//!   and it is intended: `resource::written_twin`'s own note says the title
//!   writes its reflections history through an `R32_UINT` texture and reads it
//!   back through `R9G9B9E5` views of the same memory, which no copy bridges.
//! - **another resource's texels.** The memory was reused, or two resources
//!   share it and the view names the one that was never written. What the view
//!   shows is then what the target last held — the sky on a clock face.
//!
//! D3D12's own line between them is the **typed family**: a view may read the
//! texels of the format it names, or of another member of that format's family
//! — the same bits per texel, the same texels per block, the same channels —
//! which is why `R32_TYPELESS` may be read as float/uint/sint and
//! `R8G8B8A8_TYPELESS` as unorm/srgb/uint, while `R9G9B9E5_SHAREDEXP` is
//! nobody's family at all. [`legal_reinterpretation`] is that rule.
//!
//! It **classifies**, and does not gate a lookup: refusing the R9G9B9E5 view of
//! an `R32_UINT` target would take away exactly the reads `written_twin`'s note
//! describes, and what the denoiser and the tiled lighting read would never be
//! written again (the black objects of that note). So the collision counter
//! counts a view served another resource's texels only where the formats are
//! not this pairing, and a *pair of counters* on the 5 s line says which of the
//! two a window's views were: `views_shown_a_target` (another resource's) and
//! `views_shared_storage` (the console's own).

#![cfg_attr(not(windows), allow(dead_code))]

/// Whether a view of console format `view` may read a resource of console
/// format `shown` in place of a texture of its own: the same format — the port
/// stores a title R9G9B9E5 as `R32UINT` and views it back, `format::rgb9e5_storage`
/// — or another of its typed family, the reinterpretation D3D12 makes of memory
/// the title placed: the same bits per texel, the same texels per block, and the
/// same channels.
pub(crate) fn legal_reinterpretation(view: u32, shown: u32) -> bool {
    // The console's two-plane depth formats stand for the 32-bit family's
    // (`resource::pc_format`), so the sizes are read as the resource's.
    let view = crate::resource::pc_format(view);
    let shown = crate::resource::pc_format(shown);
    if view == shown {
        return true;
    }
    match (crate::resource::element(view), crate::resource::element(shown)) {
        (Some(a), Some(b)) if a == b => match (family(view), family(shown)) {
            (Some(f), Some(g)) => f == g,
            _ => false,
        },
        _ => false,
    }
}

/// The typed family of DXGI format `format`: the formats a view may read its
/// texels as, which are its typeless member's and its own (D3D12's format
/// families). `None` for a format this does not name, which pairs with itself
/// only.
fn family(format: u32) -> Option<u32> {
    Some(match format {
        // R32G32B32A32, R32G32B32 (96-bit: no Metal texture format), R16G16B16A16.
        1..=4 => 1,
        5..=8 => 2,
        9..=14 => 3,
        // R32G32.
        15..=18 => 4,
        // R32G8X24 and the depth/stencil views of one 32-bit depth texel.
        19..=22 => 5,
        // R10G10B10A2.
        23..=25 => 6,
        // R11G11B10: its own, as R9G9B9E5 below.
        26 => 7,
        // R8G8B8A8.
        27..=32 => 8,
        // R16G16.
        33..=38 => 9,
        // R32: typeless, D32_FLOAT, float, uint, sint — the family the denoiser's
        // history and a depth pass's float view of it share.
        39..=43 => 10,
        // R24G8 and its views.
        44..=47 => 11,
        // R8G8.
        48..=52 => 12,
        // R16.
        53..=59 => 13,
        // R8.
        60..=64 => 14,
        // A8, R1: one channel each, no typeless twin to view.
        65 => 15,
        66 => 16,
        // R9G9B9E5_SHAREDEXP: no typeless twin, so no other format is its view
        // — and its `R32UINT` storage is a view of its own, not a family.
        67 => 17,
        // The block families, each with its sRGB twin.
        70..=72 => 18,
        73..=75 => 19,
        76..=78 => 20,
        79..=81 => 21,
        82..=84 => 22,
        // B5G6R5, B5G5R5A1, B4G4R4A4: one layout each, none the other's.
        85 => 23,
        86 => 24,
        115 => 25,
        // B8G8R8A8 and its typeless/unordered members.
        87..=93 => 26,
        // BC6H, BC7.
        94..=96 => 27,
        97..=99 => 28,
        // The console's 10-bit float colour, its signed 10-bit colour, its
        // two 4-bit channels and its 24/8 colour: named one by one so that a
        // view of them pairs with itself only.
        116 => 29,
        117 => 30,
        189 => 31,
        190 => 32,
        191 => 33,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pair run c7-a logged 6,400 to 7,000 times a window is one resource's
    /// — a title R9G9B9E5 texture stored as `R32UINT` — and must not be counted
    /// as another resource's texels.
    #[test]
    fn the_ports_own_rgb9e5_storage_is_its_own_format() {
        assert!(
            legal_reinterpretation(67, 67),
            "R9G9B9E5 read from the R32UINT storage the port makes for it"
        );
        assert!(
            !legal_reinterpretation(67, 42),
            "an R9G9B9E5 view of a title R32_UINT resource's texels: another resource by name"
        );
    }

    /// A typeless resource's views are one family: that sharing is why the
    /// target-key fallback exists, and it stays.
    #[test]
    fn the_members_of_one_typeless_family_may_read_each_other() {
        assert!(legal_reinterpretation(42, 41), "R32_UINT of R32_FLOAT");
        assert!(legal_reinterpretation(43, 39), "R32_SINT of R32_TYPELESS");
        assert!(
            legal_reinterpretation(29, 28),
            "sRGB view of R8G8B8A8_UNORM"
        );
        assert!(
            legal_reinterpretation(30, 27),
            "R8G8B8A8_UINT of its typeless"
        );
        assert!(
            legal_reinterpretation(46, 45),
            "R24_UNORM_X8 of D24_UNORM_S8"
        );
        assert!(
            legal_reinterpretation(10, 9),
            "R16G16B16A16_FLOAT of typeless"
        );
        assert!(legal_reinterpretation(98, 97), "BC7_UNORM of BC7_TYPELESS");
    }

    /// Another family of the same texel size is another resource's texels: this
    /// is the class the counter keeps, and the sky in a clock's face's shape.
    #[test]
    fn another_family_of_the_same_size_is_another_resources() {
        assert!(
            !legal_reinterpretation(28, 41),
            "R8G8B8A8_UNORM of R32_FLOAT"
        );
        assert!(
            !legal_reinterpretation(28, 42),
            "R8G8B8A8_UNORM of R32_UINT"
        );
        assert!(
            !legal_reinterpretation(28, 24),
            "R8G8B8A8_UNORM of R10G10B10A2"
        );
        assert!(
            !legal_reinterpretation(24, 67),
            "R10G10B10A2 of R9G9B9E5"
        );
        assert!(!legal_reinterpretation(87, 28), "B8G8R8A8 of R8G8B8A8");
        assert!(!legal_reinterpretation(115, 86), "B4G4R4A4 of B5G5R5A1");
        assert!(!legal_reinterpretation(26, 24), "R11G11B10 of R10G10B10A2");
    }

    /// A texel of another size or block is not a reinterpretation at all. A
    /// lookup never sees one — `TexKey` carries `resource::element` — so these
    /// pairs are here for the rule to be the one D3D12 states.
    #[test]
    fn a_texel_of_another_size_or_block_is_another_resources() {
        assert!(!legal_reinterpretation(28, 11), "4 bytes as 8");
        assert!(
            !legal_reinterpretation(70, 28),
            "BC1's 8 bytes a block as 4 a texel"
        );
        assert!(
            !legal_reinterpretation(70, 73),
            "BC1 as BC2: 8 bytes, other block"
        );
        assert!(
            legal_reinterpretation(71, 70),
            "BC1's sRGB twin is its class, as Metal views it"
        );
    }

    /// A format the rule does not name pairs with itself only.
    #[test]
    fn an_unnamed_format_pairs_with_itself_only() {
        assert!(legal_reinterpretation(0, 0), "no format at all");
        assert!(!legal_reinterpretation(0, 28), "no format reads no texels");
        assert!(!legal_reinterpretation(28, 0), "and answers to none");
        assert!(
            legal_reinterpretation(120, 20),
            "the console's 16-bit depth plane stands for the 32-bit family's"
        );
    }
}
