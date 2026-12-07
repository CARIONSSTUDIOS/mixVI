//! mac: a draw's buffer slot whose title address no wrap holds, and whether
//! the port has memory under it to read at all.
//!
//! `bind_draw_rects` binds `crate::metal::pages::zeros` for a vertex slot whose
//! address `translate` found no wrap over, and draws anyway: every vertex then
//! reads the origin and the mesh is one point (`crate::list::metal`, counted by
//! `crate::dropstat::note_zero_vertex_buffer`). The index path drops the draw
//! instead (`Why::Place`). Both are a miss of `translate`, which wraps a
//! lazily deferred commit and spans adjacent wraps on demand
//! (`crate::metal::memory`), so a miss is one of three things: the title freed
//! the memory, it was never committed, or the port's own wrap never happened
//! (Metal refused the no-copy buffer of a lazily deferred chunk, or the commit
//! came before the device was up). The last has memory to read, and on D3D12 a
//! valid GPU address always reads it.
//!
//! This is the rule that says which of the three a miss is, kept away from the
//! Metal backend so its tests run everywhere: the caller finds out whether the
//! memory is there only when the wrap is not, and `crate::metal::memory` does
//! the asking and the wrapping.
//!
//! The wrap is `VICTORY_VB_WRAP_RETRY`'s ([`retry_on`]), off by default: no run
//! has yet shown that a vertex slot with no wrap and memory under it happens at
//! all (`VICTORY_DRAW_DROP_STATS=1` counts the draws over zeros, and no run has
//! had it on). With the switch off a miss is read as before, a page is never
//! wrapped on a draw's behalf, and the lookups cost what they did.
//!
//! Plain std, so its tests run everywhere.

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::OnceLock;

/// What a buffer slot the title named needs when `translate` found no wrap
/// over its address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unheld {
    /// A wrap holds the address: bind it and read the title's own bytes.
    Bind,
    /// No wrap, and the title has memory committed there: wrap its page now
    /// and look the address up again.
    WrapPage,
    /// No wrap and no committed memory: there are no bytes to read, and the
    /// fetch reads zeros.
    Nothing,
}

/// The rule: `wrapped` is whether `translate` found a wrap over the address,
/// `retry` is [`retry_on`], and `committed` asks whether the title has memory
/// committed there. Asked only when the answer can differ - no wrap holds the
/// address and the switch is on - since a query of the address space costs
/// more than the wrap table's own lookup.
pub(crate) fn unheld(wrapped: bool, retry: bool, committed: impl FnOnce() -> bool) -> Unheld {
    if wrapped {
        return Unheld::Bind;
    }
    if retry && committed() {
        Unheld::WrapPage
    } else {
        Unheld::Nothing
    }
}

/// Whether a miss is repaired by wrapping the page the title has committed
/// under it (`VICTORY_VB_WRAP_RETRY=1`, off by default), read once.
///
/// One A/B: the draws over a vertex buffer of zeros are counted either way
/// (`VICTORY_DRAW_DROP_STATS=1`, `crate::dropstat`) and the pages wrapped on
/// demand are counted always (`crate::metal::memory`'s `counts`), so a run with
/// the switch off against one with it on says whether the wrap was there to
/// make and whether the mesh came back.
pub(crate) fn retry_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("VICTORY_VB_WRAP_RETRY");
        if on {
            tracing::info!(
                "VICTORY_VB_WRAP_RETRY=1: a draw's buffer slot with no wrap over its address is wrapped from the \
                 title's committed memory there and looked up again, instead of being read as zeros"
            );
        }
        on
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A wrap that holds the address is bound, and the title's memory is not
    /// queried to find that out.
    #[test]
    fn a_wrap_that_holds_the_address_is_bound_without_asking_the_title() {
        let mut asked = false;
        let got = unheld(true, true, || {
            asked = true;
            false
        });
        assert_eq!(got, Unheld::Bind);
        assert!(!asked, "the address space is not queried when a wrap holds the address");
    }

    /// The case the port used to read as zeros: no wrap, but the title's
    /// memory is there, so the page is wrapped and the bytes read. Before the
    /// port could wrap a page for a draw, this answer did not exist.
    #[test]
    fn a_slot_the_title_has_memory_under_is_wrapped_rather_than_read_as_zeros() {
        assert_eq!(unheld(false, true, || true), Unheld::WrapPage);
    }

    /// The switch off (the default) keeps the old answer for that same slot:
    /// zeros, and the title's memory is not queried at all.
    #[test]
    fn the_switch_off_reads_the_slot_as_zeros_without_asking_the_title() {
        let mut asked = false;
        let got = unheld(false, false, || {
            asked = true;
            true
        });
        assert_eq!(got, Unheld::Nothing);
        assert!(!asked, "a draw costs no query of the address space with the switch off");
    }

    /// No wrap and no committed memory: there is nothing to bind, and the
    /// caller's fallback (zeros for a vertex slot, a drop for an index) is
    /// all that is left.
    #[test]
    fn a_slot_with_no_memory_under_it_has_nothing_to_bind() {
        assert_eq!(unheld(false, true, || false), Unheld::Nothing);
    }
}
