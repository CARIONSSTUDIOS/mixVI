//! mac: `VICTORY_METAL_SPLIT_LAZY_WRAPS`, how a refused lazy wrap is cut, in
//! plain std so its tests run everywhere.
//!
//! A lazily wrapped chunk of title memory is one `newBufferWithBytesNoCopy`
//! over the range (`crate::metal::memory::wrap_lazy_chunk`). A chunk that
//! spans a hole, or over pages of mixed protection, has no no-copy buffer, and
//! the whole chunk went unwrapped: nothing the GPU names there resolved, which
//! is a draw that finds no wrap and, for the UI's quads, a rectangle list that
//! is not drawn (the collaborator's issue #95; our own
//! `drew N rectangle lists a frame that used to drop` count).
//!
//! So a refused chunk is cut in half, down to the console's 64 KiB GPU page,
//! and each half is wrapped on its own: two wraps over the parts that can be
//! mapped beat none. A chunk too small to halve down to a page (under 128 KiB)
//! is refused as before.
//!
//! On by default: a refusal loses the draw, while the split costs one extra
//! wrap and one extra residency registration over memory the title already
//! owns. `VICTORY_METAL_SPLIT_LAZY_WRAPS=0` keeps the old behaviour, one wrap
//! per chunk, for a run to compare against.
//!
//! Splitting also makes a zero-size (whole-allocation) release take every wrap
//! in the reservation rather than the one starting at the address
//! (`crate::metal::memory::release_spans_reservation`): a half left standing
//! over a page the title has freed is a page the next sync reads.

// The callers are the Windows build's; the native build runs the tests.
#![cfg_attr(not(windows), allow(dead_code))]

use std::ffi::OsStr;
use std::sync::OnceLock;

/// The console's GPU page: the granularity a refused chunk is cut to, so both
/// halves stay mappable.
pub(crate) const PAGE: usize = 64 << 10;

/// Whether a refused lazy wrap is cut in half ([`half`]) or given up on.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = split_on(std::env::var_os("VICTORY_METAL_SPLIT_LAZY_WRAPS").as_deref());
        tracing::info!(
            on,
            "VICTORY_METAL_SPLIT_LAZY_WRAPS: a lazy wrap the no-copy buffer refuses is cut in half at a 64 KiB page \
             and each half wrapped on its own (0: the whole chunk is refused)"
        );
        on
    })
}

/// [`on`]'s rule: on unless the switch reads `0`. Correctness rather than an
/// experiment — a refused chunk loses the draws over it — so a run that says
/// nothing about it keeps the split.
pub(crate) fn split_on(value: Option<&OsStr>) -> bool {
    !matches!(value, Some(value) if value == "0")
}

/// The size of the first half of a refused chunk of `len` bytes: half of it,
/// down to a whole [`PAGE`], or 0 where it cannot be halved down to one (the
/// chunk is refused).
pub(crate) fn half(len: usize) -> usize {
    (len / 2) / PAGE * PAGE
}

#[cfg(test)]
mod tests {
    use super::{PAGE, half, split_on};
    use std::ffi::OsStr;

    #[test]
    fn a_refused_chunk_is_split_unless_the_switch_says_zero() {
        assert!(split_on(None), "a run that says nothing keeps the split");
        assert!(split_on(Some(OsStr::new("1"))));
        assert!(!split_on(Some(OsStr::new("0"))), "the old behaviour, for a run to compare against");
    }

    #[test]
    fn a_refused_chunk_halves_at_a_whole_page() {
        // The 4 MiB wrap the collaborator's UI draws refused (issue #95): two
        // 2 MiB halves.
        assert_eq!(half(4 << 20), 2 << 20);
        // Anything else halves down to a page, so both halves stay mappable.
        assert_eq!(half((2 << 20) + 0x1234), 1 << 20);
        assert_eq!(half(3 * PAGE), PAGE);
        assert_eq!(half(3 * PAGE) % PAGE, 0, "the first half is a whole page");
        assert_eq!(half(2 * PAGE), PAGE);
        // Under two pages there is no half down to a page: the chunk is
        // refused, as it was before the split.
        assert_eq!(half(2 * PAGE - 1), 0);
        assert_eq!(half(PAGE), 0);
        assert_eq!(half(0), 0);
    }
}
