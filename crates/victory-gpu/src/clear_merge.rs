//! mac: `VICTORY_METAL_MERGE_CLEARS=1` (off by default): the clears of one
//! segment's render targets, which the port already defers to just before the
//! pass that needs them, go into **one** render pass instead of one each.
//!
//! A deferred title clears its targets one call per target
//! (`ClearRenderTargetView` per view), and `list::metal`'s `flush_pending_clears`
//! turns each pending clear into its own `Stream::pass` + `EndPass` — so a
//! five-target G-buffer clear is five render encoders, five `updateFence` /
//! `waitForFence` pairs, five tile setups and five stores of one attachment
//! each, where Metal would run one pass with five colour attachments and one
//! store of five. The frame's render encoders are the count the bridge's
//! `stats/frame` line prints (`enc(r=167)` in `gpupass-a`, for 229 compute and
//! 55 blit encoders beside them, and `encodecpu`'s fit prices one encoder
//! boundary at ~19.6 µs of CPU plus its fence pair on the GPU).
//!
//! **Why it is exact.** Every clear this module merges is an attachment with
//! `load = Clear` and no draw in the pass, so what it writes is the clear
//! colour and nothing else. Two such clears of the same size, level, slice
//! count and layer count do not observe each other: neither reads, neither
//! writes the other's memory, and Metal applies each attachment's own
//! `clearColor`. The one thing a merged pass cannot express is *order*, and
//! nothing can observe the order of clears of distinct attachments — the
//! flush already ran them back to back with no command between them.
//!
//! A clear is left alone when it is not that shape: a depth or stencil target
//! (its own attachment, and the port clears depth with a `dval` and a
//! stencil side), a single layer of a texture whose first slice is not 0 or
//! whose view could not be made (the caller then emits one pass per slice),
//! or a clear whose size or level differs from the run's. A depth clear never
//! merges: `MTLRenderPassDescriptor` has one depth attachment.
//!
//! The rules are plain std and take numbers, so their tests run everywhere.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

const NAME: &str = "VICTORY_METAL_MERGE_CLEARS";

/// The switch one timing run sets: the line is printed under it too, so an
/// A/B reads both sides the same way.
const PERF: &str = "VICTORY_PERF_STATS";

/// A render pass has at most this many colour attachments.
pub(crate) const COLOR_ATTACHMENTS: usize = 8;

/// Whether the merge is on, read once.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on(NAME);
        if on {
            tracing::info!(
                "{NAME}=1: the clears a segment defers go into one render pass of up to \
                 {COLOR_ATTACHMENTS} colour attachments instead of one pass each; the \
                 reciprocal frame line counts the passes left out and the attachments merged"
            );
        }
        on
    })
}

/// Passes left out since the last report.
static PASSES: AtomicU64 = AtomicU64::new(0);
/// Colour attachments that went into a merged pass since the last report.
static MERGED: AtomicU64 = AtomicU64::new(0);

pub(crate) fn note_merged(passes_removed: u64, attachments: u64) {
    PASSES.fetch_add(passes_removed, Ordering::Relaxed);
    MERGED.fetch_add(attachments, Ordering::Relaxed);
}

/// The counts since the last call, and cleared: (passes left out, attachments merged).
pub(crate) fn counts() -> (u64, u64) {
    (
        PASSES.swap(0, Ordering::Relaxed),
        MERGED.swap(0, Ordering::Relaxed),
    )
}

/// A line with what the rule left out since the last one, for the frame
/// line's cadence. Printed under `VICTORY_PERF_STATS` as well as under the
/// switch, so an A/B reads both sides the same way.
pub(crate) fn report(frame: u64) {
    if !on() && !crate::switch::on(PERF) {
        return;
    }
    let (passes, attachments) = counts();
    if !on() && passes == 0 && attachments == 0 {
        return;
    }
    tracing::info!(
        frame,
        passes,
        attachments,
        on = on(),
        "{NAME}: render passes left out by merging a segment's clears, and the colour \
         attachments that went into a merged pass"
    );
}

/// What makes two colour clears expressible in one render pass: the pass's
/// target size, the array length (Metal's `renderTargetArrayLength`), and the
/// mip level the attachment names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Shape {
    pub(crate) size: (u32, u32),
    pub(crate) layers: u32,
    pub(crate) level: u16,
}

/// One pending clear, as the rule needs to see it: what it targets and
/// whether the port could express it as a single colour attachment.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ClearShape {
    /// A depth or stencil target: a pass has one of each, so it never merges.
    pub(crate) depth: bool,
    /// A 3D texture: `emit_clear` clears it one depth plane at a time.
    pub(crate) three_d: bool,
    pub(crate) size: (u32, u32),
    pub(crate) slice_count: u32,
    /// The first array slice the clear names.
    pub(crate) slice: u16,
    pub(crate) level: u16,
}

/// The shape this clear can share a pass in, or `None` when it must stand
/// alone.
pub(crate) fn shape_of(c: &ClearShape) -> Option<Shape> {
    if c.depth || c.three_d || c.slice_count == 0 {
        return None;
    }
    // Several layers whose first slice is not 0: `emit_clear` clears them one
    // slice at a time unless it can make a view over the run, so they are left
    // out of the merge rather than given a shape the run does not have.
    if c.slice_count > 1 && c.slice != 0 {
        return None;
    }
    Some(Shape { size: c.size, layers: c.slice_count, level: c.level })
}

/// A clear that may join a pass: the shape it shares, and the texture it
/// names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(crate) shape: Shape,
    /// The attachment's texture. One pass cannot name a texture twice, so two
    /// clears of one texture (two slices of an array, cleared one call each)
    /// never share a pass.
    pub(crate) texture: u64,
}

/// How many clears starting at `i` share one pass.
///
/// `entries[j]` is `Some` for a pending clear that may be merged at all (a
/// colour clear the caller can express as a plain attachment) and `None` for
/// one it must emit on its own; a `None` ends the run. Every clear in a run
/// has the same [`Shape`] and a texture no other clear in it names. The run is
/// capped at [`COLOR_ATTACHMENTS`], and it always covers at least `i`.
pub(crate) fn run(entries: &[Option<Entry>], i: usize) -> usize {
    let Some(first) = entries.get(i).copied().flatten() else {
        return 1;
    };
    let mut n = 1;
    while n < COLOR_ATTACHMENTS {
        match entries.get(i + n).copied().flatten() {
            Some(e) if e.shape == first.shape && !entries[i..i + n].iter().flatten().any(|p| p.texture == e.texture) => n += 1,
            _ => break,
        }
    }
    n
}

/// The flush's whole partition: how many clears each render pass takes, in
/// order, covering every clear exactly once. The encoder walks this, so a
/// test over it is a test over the passes a segment actually records.
pub(crate) fn runs(entries: &[Option<Entry>]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < entries.len() {
        let n = run(entries, i);
        out.push(n);
        i += n;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Shape = Shape { size: (1920, 1080), layers: 1, level: 0 };

    /// A plain full-resolution colour clear: the shape a G-buffer clear has.
    const PLAIN: ClearShape = ClearShape {
        depth: false,
        three_d: false,
        size: (1920, 1080),
        slice_count: 1,
        slice: 0,
        level: 0,
    };

    /// `n` clears of one shape, each naming a different texture.
    fn distinct(n: usize) -> Vec<Option<Entry>> {
        (0..n).map(|i| Some(Entry { shape: A, texture: 100 + i as u64 })).collect()
    }

    #[test]
    fn a_colour_clear_of_one_layer_is_mergeable() {
        assert_eq!(shape_of(&PLAIN), Some(A));
        // A single slice of an array texture at mip 1 is still one attachment.
        assert_eq!(shape_of(&ClearShape { slice: 5, level: 2, ..PLAIN }), Some(Shape { level: 2, ..A }));
    }

    #[test]
    fn a_depth_or_3d_clear_stands_alone() {
        assert_eq!(shape_of(&ClearShape { depth: true, ..PLAIN }), None, "a pass has one depth attachment");
        assert_eq!(shape_of(&ClearShape { three_d: true, ..PLAIN }), None, "a 3D clear is one plane a pass");
    }

    #[test]
    fn a_layer_run_merges_only_from_slice_zero() {
        let six = ClearShape { slice_count: 6, ..PLAIN };
        assert_eq!(shape_of(&six), Some(Shape { layers: 6, ..A }));
        assert_eq!(shape_of(&ClearShape { slice: 2, ..six }), None, "the run starts elsewhere");
    }

    #[test]
    fn a_clear_of_no_layer_is_left_alone() {
        assert_eq!(shape_of(&ClearShape { slice_count: 0, ..PLAIN }), None);
    }

    #[test]
    fn a_run_of_one_shape_merges_up_to_eight() {
        let clears = distinct(10);
        assert_eq!(run(&clears, 0), COLOR_ATTACHMENTS);
        assert_eq!(run(&clears, 8), 2, "the tail keeps what is left");
        assert_eq!(run(&clears, 2), 8);
    }

    #[test]
    fn a_different_size_level_or_layer_count_ends_the_run() {
        for odd in [Shape { size: (1280, 720), ..A }, Shape { level: 1, ..A }, Shape { layers: 6, ..A }] {
            let mut clears = distinct(4);
            clears[2] = Some(Entry { shape: odd, texture: 500 });
            assert_eq!(run(&clears, 0), 2, "{odd:?} does not join the two before it");
            assert_eq!(run(&clears, 2), 1, "and it runs alone");
        }
    }

    #[test]
    fn a_clear_that_must_stand_alone_ends_the_run_and_keeps_its_slot() {
        let mut clears = distinct(4);
        clears[1] = None;
        assert_eq!(run(&clears, 0), 1);
        assert_eq!(run(&clears, 1), 1, "a clear that cannot merge is still one pass");
        assert_eq!(run(&clears, 2), 2);
    }

    #[test]
    fn the_same_texture_twice_in_one_run_is_never_bound_twice() {
        // Two slices of one array cleared one call each: the same texture.
        let clears = vec![
            Some(Entry { shape: A, texture: 7 }),
            Some(Entry { shape: A, texture: 7 }),
            Some(Entry { shape: A, texture: 8 }),
        ];
        assert_eq!(run(&clears, 0), 1, "the second names the first's texture");
        assert_eq!(runs(&clears), vec![1, 2], "so they go in separate passes");
    }

    #[test]
    fn the_end_of_the_list_and_an_empty_one() {
        assert_eq!(run(&[], 0), 1);
        assert_eq!(run(&distinct(1), 0), 1);
        assert_eq!(run(&distinct(1), 5), 1, "past the end is one pass, not a panic");
    }

    #[test]
    fn the_partition_covers_every_clear_once() {
        // Five of one shape, one that must stand alone, two of another shape.
        let b = Shape { size: (512, 512), layers: 6, level: 0 };
        let mut clears = distinct(8);
        clears[5] = None;
        clears[6] = Some(Entry { shape: b, texture: 600 });
        clears[7] = Some(Entry { shape: b, texture: 601 });
        assert_eq!(runs(&clears), vec![5, 1, 2]);
        assert_eq!(runs(&clears).iter().sum::<usize>(), clears.len());

        // Eleven of one shape is eight and then three: a pass holds eight.
        assert_eq!(runs(&distinct(11)), vec![8, 3]);

        assert!(runs(&[]).is_empty());

        // A run of clears that must all stand alone is one pass each.
        let alone = [None, None, None];
        assert_eq!(runs(&alone), vec![1, 1, 1]);
    }

    #[test]
    fn a_full_run_reports_the_passes_it_left_out() {
        let clears = distinct(5);
        let n = run(&clears, 0);
        note_merged((n - 1) as u64, n as u64);
        let (passes, attachments) = counts();
        assert_eq!(passes, 4, "five clears, one pass");
        assert_eq!(attachments, 5);
        assert_eq!(counts(), (0, 0), "a report reads the counts once");
    }
}
