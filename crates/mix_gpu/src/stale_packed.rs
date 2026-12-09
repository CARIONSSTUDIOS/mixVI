//! mac: `MIX_STALE_PACKED` (off by default): the bytes of title memory a
//! copy claims when a range changes hands are the ones it holds, not its whole
//! layout.
//!
//! A title that streams textures describes every mip of a texture and has
//! memory only for the mips that arrived: the small ones share a mip tail at
//! the texture's start ([`mix_formats::texture::Layout::bytes_from`]) and
//! the title puts the next texture right behind them. `c10-ow`'s
//! `resident_mib` of 6,952 is mostly those, packed a few KiB apart.
//!
//! A copy made from the tail holds those bytes and nothing else, but
//! [`crate::metal::texture::drop_copies_overlapping`] tested its whole layout:
//! a neighbour placed 4 KiB behind the tail (the title's streamer does that on
//! every load) dropped the copy, which then showed a stand-in until a draw made
//! it again — a surface that goes dark after a load, the shape of our open
//! defect. With the switch on, a copy claims `bytes_from(first_mip)` bytes
//! (its mips, from the tail down), so a neighbour's range only drops it where
//! it really overwrote the bytes the copy read.
//!
//! What it does not change: a copy of the whole chain (`first_mip` 0 and
//! nothing uploaded yet) still claims its whole layout, and a texture whose
//! chain follows its slices (multi-slice, 3D, multisample) still claims it
//! whole, since `bytes_from` answers the layout's size for those.
//!
//! Logged: `stale packed:` when the rule first spares a copy — the frame line
//! has no field left for it (`crate::metal`'s summary is at the macro's
//! recursion limit already). A run compares the same shots with the switch off.
//!
//! Plain std, so its rules' tests run everywhere.

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use mix_formats::texture::Layout;

/// Whether `MIX_STALE_PACKED=1` is enabled.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("MIX_STALE_PACKED");
        if on {
            tracing::info!(
                "MIX_STALE_PACKED=1: a copy claims the title bytes it holds, not its whole layout, so a packed neighbour's range does not drop it"
            );
        }
        on
    })
}

/// Copies this spared from being dropped for a neighbour's range.
static KEPT: AtomicU64 = AtomicU64::new(0);
static SAID: AtomicBool = AtomicBool::new(false);

/// Records `n` copies spared: their range did not reach the bytes they hold.
pub(crate) fn note_kept(n: u64) {
    if n == 0 || !on() {
        return;
    }
    KEPT.fetch_add(n, Relaxed);
    if !SAID.swap(true, Relaxed) {
        tracing::info!("stale packed: the first copy a packed neighbour's range would have dropped is kept");
    }
}

/// The bytes of title memory a copy holds: those from the tail down to title
/// level `first_mip` (`loaded_from` is the finest title level a handle's chain
/// has uploaded, when that is what a copy holds). `layout.size` for a copy of
/// the whole chain, and for a layout whose slices each hold their own chain.
pub(crate) fn held(layout: &Layout, first_mip: u32, loaded_from: u32) -> u64 {
    layout.bytes_from(first_mip.max(loaded_from))
}

/// Whether a copy at `memory` holding `held` bytes of `layout` read any byte of
/// the range `start .. start + size` that changed hands.
///
/// `narrow` is [`on`], passed in so the rule can be tested both ways: without
/// it a copy claims its whole layout ([`drop_copies_overlapping`]'s rule
/// before this switch).
///
/// [`drop_copies_overlapping`]: crate::metal::texture::drop_copies_overlapping
pub(crate) fn claims(
    narrow: bool,
    start: usize,
    size: usize,
    memory: usize,
    layout: Option<&Layout>,
    first_mip: u32,
    loaded_from: u32,
) -> bool {
    let Some(layout) = layout else {
        // A copy of unknown layout is taken to cover nothing here.
        return false;
    };
    let bytes = if narrow {
        held(layout, first_mip, loaded_from)
    } else {
        layout.size
    };
    crate::alias_blame::overlaps(start, size, (memory, memory.saturating_add(bytes as usize)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mix_formats::texture::{Desc, Dimension, Swizzle};

    /// 512x512 BC1, 8 mips, one slice, 4 KiB tiled: the shape of `01_sv.log`
    /// L27683, whose whole span is 172 KiB and whose mip-3 tail is 4 KiB.
    fn packed() -> Layout {
        let desc = Desc {
            dimension: Dimension::Tex2d,
            width: 512,
            height: 512,
            depth: 1,
            mips: 8,
            element_bytes: 8,
            block: 4,
            samples: 1,
            swizzle: Swizzle::SW_4KB_S,
        };
        Layout::new(&desc).expect("a valid BC1 layout")
    }

    #[test]
    fn a_tail_copy_holds_kibibytes_where_its_layout_is_hundreds() {
        let layout = packed();
        let tail = held(&layout, 3, 0);
        assert!(
            (4096..8192).contains(&tail),
            "a mip-3 tail is one 4 KiB block or two ({tail} bytes)"
        );
        assert!(
            layout.size >= 128 << 10,
            "the whole chain is 172 KiB ({})",
            layout.size
        );
        assert_eq!(held(&layout, 0, 0), layout.size, "a whole copy holds it all");
        assert_eq!(
            held(&layout, 0, 4),
            held(&layout, 4, 0),
            "a handle's chain holds from the finest level it uploaded"
        );
    }

    #[test]
    fn a_packed_neighbour_drops_the_copy_without_the_rule_and_not_with_it() {
        let layout = packed();
        let base = 0xb_2b83_6000usize;
        let neighbour = 0x1000;
        // The title places the next texture right behind the mip tail, as its
        // streamer does (`Layout::bytes_from`, upstream's so1..so8 burst).
        let placed = |narrow: bool| {
            claims(narrow, base + neighbour, 0x1000, base, Some(&layout), 3, 0)
        };
        assert!(
            placed(false),
            "without the rule the whole 172 KiB span reaches the neighbour: the copy goes"
        );
        assert!(
            !placed(true),
            "with it the 4 KiB tail does not: the copy stays"
        );
        // A neighbour over the tail itself still drops it, both ways: that is a
        // real overwrite of the bytes the copy read.
        assert!(claims(true, base, 0x1000, base, Some(&layout), 3, 0));
        assert!(claims(false, base, 0x1000, base, Some(&layout), 3, 0));
        // And a copy of the whole chain is claimed whole however it is read.
        assert!(claims(true, base + neighbour, 0x1000, base, Some(&layout), 0, 0));
        assert!(claims(false, base + neighbour, 0x1000, base, Some(&layout), 0, 0));
        // A range behind the whole layout reaches neither.
        assert!(!claims(false, base + (300 << 10), 0x1000, base, Some(&layout), 3, 0));
        // A copy of unknown layout claims nothing, as before.
        assert!(!claims(true, base, 0x1000, base, None, 3, 0));
    }

    #[test]
    fn the_switch_is_off_by_default() {
        assert!(!on());
    }
}
