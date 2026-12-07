//! The exposure chain's producers, and the encoder boundaries that order them
//! on Metal (`VICTORY_METAL_HISTOGRAM_SYNC`, off by default). Mac. Plain std,
//! so its tests run everywhere.
//!
//! The title meters a frame in three compute dispatches of one list:
//!
//! 1. `214cae4f6e1ef745`, the histogram build (16x16 threads): a 256-bin
//!    luminance histogram, its bins in the group's shared memory, added to
//!    two buffers with `buffer_atomic_add` once the group's lanes have met
//!    at the title's own `s_barrier`;
//! 2. `e622b718b6d9b057`, the histogram reduce (256x1): the bins become a
//!    1x1 `RGBA32F` image, the frame's measured luma. `PS_CalculateExposure`
//!    (`00fae01469d3945d`, [`crate::exposure_rate::PROGRAM`]) meters it at
//!    dword offset 8 of its descriptor table and alongside it the previous
//!    exposure at offset 16;
//! 3. `92298455bb30ed0e`, the luminance reduce (16x16): the frame's least
//!    and most luminance as a 5x1 `RGBA32F` image, which the composite reads
//!    at dword offset 32 of its table as `input-exposure` and maps its tone
//!    curve between. A black and a white point from another frame stretch or
//!    crush the whole picture, which is why this one is here.
//!
//! Metal does not order the memory of two dispatches of one compute encoder by
//! itself, and the console's lockstep does. The histogram reduce reads the
//! build's two buffers, the luminance reduce reads an extrema image an earlier
//! dispatch of that encoder wrote (the probe names it `input-extrema`), and the
//! build reads the metered frame. So a compute encoder boundary goes before
//! each of the three ([`isolated`]), and the consumer of a producer's image
//! then reads what the frame produced. Leaving a producer out is what the
//! switch did before it named all three: the extrema pass got its boundary for
//! the histogram's sake, not for its own read, so the composite could draw a
//! frame with the previous frame's black and white points.
//!
//! The two TAA statistics programs (`71883e40620a567a`,
//! `CS_TemporalResolve2_Opaque_FrameStatistics`, and `e535cfd7baac93b8`,
//! `CS_TAA2_PrepareFrameStats`) are not in this chain: the probe's stage table
//! has the exposure pass reading `input-luma` and `input-history` and the
//! composite `input-scene`, `input-exposure` and `input-layer`, none of which
//! either program writes.

// The callers are the windows build's; the native build runs the tests.
#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::OnceLock;

/// A dispatch of the chain that the encoder must not run unordered.
pub(crate) struct Producer {
    /// The program, as `shader translated` lines print it.
    pub(crate) hash: &'static str,
    /// What it writes that a later pass reads.
    pub(crate) writes: &'static str,
}

/// The chain's producers, in the order the title dispatches them.
pub(crate) const PRODUCERS: [Producer; 3] = [
    Producer {
        hash: "214cae4f6e1ef745",
        writes: "the histogram's two buffers",
    },
    Producer {
        hash: "e622b718b6d9b057",
        writes: "the 1x1 average luma",
    },
    Producer {
        hash: "92298455bb30ed0e",
        writes: "the 5x1 luminance extrema",
    },
];

/// Whether a compute encoder boundary goes before `hash`: every producer of
/// the chain, and nothing else, and only with the switch on.
pub(crate) fn isolated(hash: &str, sync: bool) -> bool {
    sync && PRODUCERS.iter().any(|p| p.hash == hash)
}

/// Whether the switch is on: `VICTORY_METAL_HISTOGRAM_SYNC`, read once.
pub(crate) fn sync_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("VICTORY_METAL_HISTOGRAM_SYNC");
        if on {
            let writes: Vec<&str> = PRODUCERS.iter().map(|p| p.writes).collect();
            tracing::info!(
                writes = %writes.join(", "),
                "VICTORY_METAL_HISTOGRAM_SYNC=1: isolate the exposure chain's three producers on Metal"
            );
        }
        on
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_producer_is_isolated() {
        for p in &PRODUCERS {
            assert!(
                isolated(p.hash, true),
                "{} ({}) is not isolated",
                p.hash,
                p.writes
            );
        }
    }

    #[test]
    fn the_extrema_pass_is_isolated() {
        // The composite reads this one's 5x1 image as its tone curve's black
        // and white points; leaving it out drew a frame with another frame's
        // curve.
        assert!(isolated("92298455bb30ed0e", true));
    }

    #[test]
    fn nothing_runs_isolated_with_the_switch_off() {
        for p in &PRODUCERS {
            assert!(!isolated(p.hash, false));
        }
    }

    #[test]
    fn a_program_outside_the_chain_is_not_isolated() {
        // The exposure pass and the composite are draws, not dispatches of the
        // chain, and a TAA statistics program feeds the temporal resolve.
        for hash in [
            crate::exposure_rate::PROGRAM,
            "6318f669e4f17d65",
            "71883e40620a567a",
            "e535cfd7baac93b8",
            "",
        ] {
            assert!(!isolated(hash, true), "{hash}");
        }
    }

    #[test]
    fn the_chain_has_one_producer_an_image() {
        // A repeated hash would both double its boundary and hide a dropped
        // one.
        let mut hashes: Vec<&str> = PRODUCERS.iter().map(|p| p.hash).collect();
        hashes.sort_unstable();
        let before = hashes.len();
        hashes.dedup();
        assert_eq!(hashes.len(), before);
    }
}
