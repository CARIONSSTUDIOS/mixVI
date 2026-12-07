//! mac: `VICTORY_METAL_DEAD_STORES=1` (off by default): an attachment's store
//! is left out when nothing reads what it stored before the target's contents
//! are thrown away, and a load is left out when the pass does not read the
//! plane it loads.
//!
//! **Why it is free traffic.** The port gives every render pass's attachment
//! `store = Store` and, unless a deferred clear merged into it, `load = Load`
//! (`list::metal`'s `attachment_from` starts them at 0/0 and only a pending
//! clear sets the load to Clear). The guest's own words are not consulted:
//! the console title's load/store choices never reach the stream. On the tile
//! GPU every stored attachment of every pass is written out of the tile to
//! system memory and every loaded one is read back in, so a pass whose target
//! is cleared again before anything looks at it pays for a full-screen write
//! that nothing ever reads. `gpupasses`' report found this and could not act
//! on it: on the D3D12 side a texture reaches the command stream only as a
//! descriptor-heap address inside the argument bytes, so a forward scan of the
//! words could never prove that nothing sampled a target between two passes.
//!
//! **What makes it provable now.** The port resolves those descriptors itself
//! when it records a draw (`Recording::arguments_into`): each slot the program
//! reads is chased through its heap to a `MetalTexture`, and both a resource
//! and every view of it carry the same `MetalTexture::memory`. So a pass can
//! name the memories its bindings resolve to, and an attachment names one too
//! — the two are comparable, and this module is the rule that compares them.
//! A binding the port cannot resolve at record time (a descriptor the shader
//! indexes itself, `Read::Unbounded`; a program that takes the heap directly)
//! makes the pass read anything, and a command whose texture operands the
//! rule does not model ends the analysis where it stands ([`seen`]).
//!
//! **The rule, over one segment** (a list's commands between two waits, the
//! unit the port already submits as one Metal command buffer). For an
//! attachment of pass `i`, the store is dead when the next command that names
//! that texture *range* either passes it with a load action that throws the
//! contents away (`Clear` or `Don't care`) or reads it. Reads come first: a
//! later pass that *loads* the plane reads what the store wrote, so the store
//! stays. So does everything when the segment ends first — the next segment's
//! first use is not visible from here — and everything after a command the
//! rule cannot see through.
//!
//! **The range, not the texture.** A clear throws away the subresource it
//! clears, so two attachments have to name one memory *and* one mip level *and*
//! one run of array slices before one can throw the other's store away
//! ([`same_range`]). Another mip or another slice says nothing about this one.
//!
//! **Depth and stencil keep their stores.** The twin sync and the stencil
//! mirrors reach those planes through copies this rule does not follow
//! (`Bound::depth`), so only the `untouched` half applies to them.
//!
//! The rules are plain std and take numbers and words, so their tests run
//! everywhere.
#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

const NAME: &str = "VICTORY_METAL_DEAD_STORES";

/// The switch one timing run sets: the line is printed under it too, so an
/// A/B reads both sides the same way.
const PERF: &str = "VICTORY_PERF_STATS";

/// Load actions as the stream encodes them (`Stream::pass`, and the bridge's
/// `loads[3]`): 0 load, 1 clear, 2 don't care.
pub(crate) const LOAD: u8 = 0;
pub(crate) const DONT_CARE: u8 = 2;

/// Store actions as the stream encodes them (the bridge's `stores[2]`):
/// 0 store, 1 don't care.
pub(crate) const STORE: u8 = 0;
pub(crate) const NO_STORE: u8 = 1;

/// Whether the rule is on, read once.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on(NAME);
        if on {
            tracing::info!(
                "{NAME}=1: an attachment's store is left out when nothing reads it before the \
                 target's contents are cleared or overwritten, and a load when the pass does not \
                 read the plane it loads; the frame line counts what went"
            );
        }
        on
    })
}

/// Stores left out since the last report.
static STORES: AtomicU64 = AtomicU64::new(0);
/// Bytes of the textures whose stores or loads were left out, since the last
/// report (whole textures, so an upper bound).
static BYTES: AtomicU64 = AtomicU64::new(0);
/// Loads left out since the last report.
static LOADS: AtomicU64 = AtomicU64::new(0);
/// Attachments the rule looked at since the last report.
static ATTACHMENTS: AtomicU64 = AtomicU64::new(0);
/// Commands the rule could not see through since the last report.
static OPAQUE: AtomicU64 = AtomicU64::new(0);

fn note(dropped: &Dropped, opaque: u64) {
    BYTES.fetch_add(dropped.bytes, Ordering::Relaxed);
    STORES.fetch_add(dropped.stores, Ordering::Relaxed);
    LOADS.fetch_add(dropped.loads, Ordering::Relaxed);
    ATTACHMENTS.fetch_add(dropped.attachments, Ordering::Relaxed);
    OPAQUE.fetch_add(opaque, Ordering::Relaxed);
}

/// What the rule dropped since the last call, and cleared: (attachments
/// looked at, stores, loads, commands it could not see through, bytes of the
/// textures whose actions it left out).
pub(crate) fn counts() -> (u64, u64, u64, u64, u64) {
    (
        ATTACHMENTS.swap(0, Ordering::Relaxed),
        STORES.swap(0, Ordering::Relaxed),
        LOADS.swap(0, Ordering::Relaxed),
        OPAQUE.swap(0, Ordering::Relaxed),
        BYTES.swap(0, Ordering::Relaxed),
    )
}

/// A line with what the rule dropped since the last one, for the frame line's
/// cadence. Printed under `VICTORY_PERF_STATS` as well as under the switch,
/// so an A/B reads both sides the same way.
pub(crate) fn report(frame: u64) {
    if !on() && !crate::switch::on(PERF) {
        return;
    }
    let (attachments, stores, loads, opaque, bytes) = counts();
    if !on() && attachments == 0 && stores == 0 && loads == 0 && opaque == 0 && bytes == 0 {
        return;
    }
    tracing::info!(
        frame,
        attachments,
        stores,
        loads,
        opaque,
        est_mib = bytes as f64 / (1024.0 * 1024.0),
        on = on(),
        "{NAME}: attachment stores and loads left out as dead, the attachments the rule looked \
         at, the commands it could not see through, and the estimated traffic those stores and \
         loads would have carried (whole textures, so an upper bound)"
    );
}

/// The word of a `Kind::Pass` command holding colour attachment `i`'s actions
/// (`Stream::pass`'s `o[5 * i + 2]`, one operand word past the header).
pub(crate) fn color_actions(pass_at: usize, i: usize) -> usize {
    pass_at + 3 + 5 * i
}

/// The word holding the depth attachment's actions (`o[42]`).
pub(crate) fn depth_actions(pass_at: usize) -> usize {
    pass_at + 43
}

/// The word holding the stencil attachment's actions (`o[46]`).
pub(crate) fn stencil_actions(pass_at: usize) -> usize {
    pass_at + 47
}

/// One attachment of one pass, as the rule needs to see it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Bound {
    /// The title memory this attachment names: `MetalTexture::memory`, which
    /// every view of one resource shares (a packed-colour or layered view is
    /// another Metal texture over the same memory), and which an aliased
    /// resource shares with what it aliases — the conservative direction,
    /// since two names for one memory are then one texture here.
    pub(crate) memory: usize,
    /// The word of the stream holding this attachment's actions.
    pub(crate) actions: usize,
    pub(crate) load: u8,
    pub(crate) store: u8,
    /// A depth or stencil plane. The rule never drops its store on liveness
    /// grounds: every command that copies a depth plane (`Kind::SyncDepth`, the
    /// twin sync and the stencil mirrors) is one this rule does not follow
    /// into, and the port's own twin machinery copies the plane at submission
    /// too (`Segment::twin_uses`). The one thing it does drop is a plane a
    /// clear-only pass never writes, which needs no other command to prove.
    pub(crate) depth: bool,
    /// The subresource this attachment is bound as: its mip level, its first
    /// array slice and how many slices the pass renders into. A clear only
    /// throws away the *subresource* it clears, so a store is only dead when a
    /// later pass names the same range — another mip or another slice of one
    /// texture says nothing about this one.
    pub(crate) level: u16,
    pub(crate) slice: u16,
    pub(crate) slices: u32,
    /// The texture's whole estimated footprint (`MetalTexture::est_bytes`), so
    /// the line can say roughly how much traffic the rule left out. An upper
    /// bound for one attachment: a mipped or layered texture's footprint is
    /// every level and slice.
    pub(crate) bytes: u64,
    /// The pass writes nothing at all to this plane: a clear-only pass that
    /// clears the other plane of a combined depth-stencil texture. Loading this
    /// plane and storing it back is an identity on its memory — a clear-only
    /// pass draws nothing, so nothing in the tile reads what the load brought
    /// in — and both go whatever the rest of the segment does. Under
    /// `D3D12_CLEAR_FLAG_DEPTH` alone the stencil values stay in memory exactly
    /// as they were, which is what the guest asked for.
    pub(crate) untouched: bool,
}

/// One command of a segment, as the rule needs to see it: the render pass it
/// opens (with its attachments) or the dispatch it runs, and the textures its
/// bindings resolve to.
#[derive(Clone, Debug, Default)]
pub(crate) struct Step {
    /// The word the command starts at, so a command between two steps that
    /// the rule cannot see through can be placed in order.
    pub(crate) at: usize,
    /// The memories its bindings resolved to (`Recording::arguments_into`).
    pub(crate) reads: Vec<usize>,
    /// A binding it could not resolve at record time (a descriptor the shader
    /// indexes itself, or a program taking the heap directly), so it may read
    /// any texture at all.
    pub(crate) reads_anything: bool,
    /// Its attachments, when it is a render pass.
    pub(crate) attachments: Vec<Bound>,
}

/// What a store's target goes through after the store: the answer that keeps
/// it, or the one that kills it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fate {
    /// A later command reads what the store wrote.
    Read,
    /// A later pass binds the same plane with a load action that throws the
    /// stored contents away (a clear or a don't-care load).
    ThrownAway,
    /// Nothing else names it: the segment ends with the store still in use.
    SegmentEnd,
}

/// Whether two bounds are the same texture range: one memory, one mip level,
/// one run of array slices.
pub(crate) fn same_range(a: &Bound, b: &Bound) -> bool {
    a.memory == b.memory && a.level == b.level && a.slice == b.slice && a.slices == b.slices
}

/// What the store of `stored` (an attachment of pass `from`) goes through next.
pub(crate) fn fate(steps: &[Step], from: usize, stored: &Bound) -> Fate {
    for step in &steps[from + 1..] {
        if step.reads_anything || step.reads.contains(&stored.memory) {
            return Fate::Read;
        }
        // A later pass naming this range: one that loads it reads what was
        // stored, any other load action throws it away. Two attachments of one
        // pass naming one range (a depth plane and a stencil plane of one
        // subresource) are one range, and loading either keeps the store.
        let named = step.attachments.iter().filter(|b| same_range(b, stored));
        let mut any = false;
        let mut loads = false;
        for b in named {
            any = true;
            loads |= b.load == LOAD && !b.untouched;
        }
        if any {
            return if loads { Fate::Read } else { Fate::ThrownAway };
        }
        // The same texture at another mip or another slice says nothing about
        // this one: keep looking.
    }
    Fate::SegmentEnd
}

/// What the rule decided for one segment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Dropped {
    /// The attachments the rule looked at.
    pub(crate) attachments: u64,
    pub(crate) stores: u64,
    pub(crate) loads: u64,
    /// The bytes of the textures whose actions were left out, as
    /// [`Bound::bytes`] gives them.
    pub(crate) bytes: u64,
    /// `(actions word, new actions word)` for each attachment to rewrite.
    pub(crate) patches: Vec<(usize, u64)>,
}

/// Whether a command of `kind` can only read and write buffers, so that the
/// steps this rule was given are the whole of what a segment does to its
/// textures.
///
/// Anything else — a texture copy, a staging upload or download, a depth-twin
/// sync, a UAV clear — names a texture the rule was not given: it ends the
/// analysis there ([`per_step`]), because the port cannot say which memory a
/// handle named without a lookup this rule does not do. Unknown kinds are
/// ended too: a kind added later then loses this rule's saving until it is
/// modelled, rather than dropping a store something reads.
pub(crate) fn seen(kind: u16) -> bool {
    matches!(
        kind,
        // Dispatch, Barrier, Copy, Fill, Pass, EndPass, RenderPipeline,
        // Raster, Viewports, Scissors, BlendColor, StencilRef, Args, Draw,
        // DrawIndexed, DrawMesh, DrawGeometry, Indirect, VertexBuffers,
        // ExpandRectsIndirect, ProbeClampedMesh.
        1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | 11 | 12 | 13 | 14 | 15 | 16 | 19 | 21 | 22 | 26 | 27
        // SyncDepth: every recorder of it copies a depth/stencil plane into or
        // out of a twin or a mirror of one (`MetalTexture::record_twin_sync`,
        // `crate::stencil_probe`, `Recording::stencil_plane`), and the rule
        // never drops a depth/stencil store on liveness grounds (`Bound::depth`).
            | 23
    )
}

/// How many commands of a recorded stream the rule cannot see through.
pub(crate) fn unmodelled(words: &[u64]) -> u64 {
    let mut n = 0;
    let mut at = 0;
    while at < words.len() {
        let header = words[at];
        if !seen((header & 0xffff) as u16) {
            n += 1;
        }
        at += ((header >> 16) as usize).max(1);
    }
    n
}

/// The segment's steps in command order, with the commands the rule cannot
/// see through standing in for themselves.
pub(crate) fn per_step(steps: &[Step], words: &[u64]) -> Vec<Step> {
    let mut out: Vec<Step> = steps.to_vec();
    let mut at = 0;
    while at < words.len() {
        let header = words[at];
        let kind = (header & 0xffff) as u16;
        let len = (header >> 16) as usize;
        if !seen(kind) {
            out.push(Step { at, reads_anything: true, ..Step::default() });
        }
        at += len.max(1);
    }
    out.sort_by_key(|s| s.at);
    out
}

/// The whole rule: which action words of `steps` (a segment's commands, see
/// [`per_step`]) to rewrite, and how many stores and loads that drops.
pub(crate) fn dead(steps: &[Step]) -> Dropped {
    let mut out = Dropped::default();
    for (i, step) in steps.iter().enumerate() {
        for b in &step.attachments {
            // A slot no target names, or one whose memory the port has not
            // identified: nothing to say about it.
            if b.memory == 0 {
                continue;
            }
            out.attachments += 1;
            let (mut load, mut store) = (b.load, b.store);
            if b.untouched {
                if load == LOAD {
                    load = DONT_CARE;
                    out.loads += 1;
                }
                if store == STORE {
                    store = NO_STORE;
                    out.stores += 1;
                }
            } else if store == STORE && !b.depth && fate(steps, i, b) == Fate::ThrownAway {
                store = NO_STORE;
                out.stores += 1;
            }
            if (load, store) != (b.load, b.store) {
                let actions = u64::from(load) | u64::from(store) << 8;
                out.patches.push((b.actions, actions));
                out.bytes = out.bytes.saturating_add(b.bytes);
            }
        }
    }
    out
}

/// [`per_step`] and [`dead`] over one segment: what to rewrite in its stream,
/// counted. `words` is the segment's stream as recorded.
pub(crate) fn segment(steps: &[Step], words: &[u64]) -> (Dropped, u64) {
    let ordered = per_step(steps, words);
    let dropped = dead(&ordered);
    let opaque = unmodelled(words);
    note(&dropped, opaque);
    (dropped, opaque)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A clear load action (`Stream::pass`, the bridge's `loads[3]`).
    const CLEAR: u8 = 1;

    const A: usize = 0x1000;
    const B: usize = 0x2000;

    /// A pass of one colour attachment naming `memory`, with its load and
    /// store action as recorded, at word `at`.
    fn pass(at: usize, memory: usize, load: u8, store: u8) -> Step {
        Step {
            at,
            attachments: vec![Bound {
                memory,
                actions: memory,
                load,
                store,
                depth: false,
                level: 0,
                slice: 0,
                slices: 1,
                bytes: 8 << 20,
                untouched: false,
            }],
            ..Step::default()
        }
    }

    /// A pass of one depth attachment: the rule never drops its store.
    fn depth_pass(at: usize, memory: usize, load: u8, store: u8) -> Step {
        let mut step = pass(at, memory, load, store);
        step.attachments[0].depth = true;
        step
    }

    /// A command that reads `memory`.
    fn read(at: usize, memory: usize) -> Step {
        Step { at, reads: vec![memory], ..Step::default() }
    }

    /// A command that may read anything.
    fn anything(at: usize) -> Step {
        Step { at, reads_anything: true, ..Step::default() }
    }

    #[test]
    fn a_store_cleared_again_without_a_read_is_dead() {
        // A G-buffer target stored, then cleared: nothing looked at it.
        let steps = [pass(0, A, CLEAR, STORE), pass(10, A, CLEAR, STORE)];
        let dropped = dead(&steps);
        assert_eq!(dropped.stores, 1, "the first pass's store");
        assert_eq!(dropped.loads, 0, "the clears are already don't-care loads");
        assert_eq!(dropped.patches, vec![(A, u64::from(CLEAR) | u64::from(NO_STORE) << 8)]);
    }

    #[test]
    fn a_store_a_later_pass_loads_is_alive() {
        // Only a load says the target's contents are still needed.
        let steps = [pass(0, A, DONT_CARE, STORE), pass(10, A, LOAD, STORE)];
        let dropped = dead(&steps);
        assert_eq!(dropped.stores, 0, "the second pass loads what the first stored");
        assert_eq!(fate(&steps, 0, &steps[0].attachments[0]), Fate::Read);
        assert!(dropped.patches.is_empty());
    }

    #[test]
    fn a_store_anything_in_between_may_read_is_alive() {
        // A binding the record path could not resolve, or a command the rule
        // cannot see through: it may read the target, so the store stays.
        let steps = [pass(0, A, DONT_CARE, STORE), anything(5), pass(10, A, CLEAR, STORE)];
        assert_eq!(fate(&steps, 0, &steps[0].attachments[0]), Fate::Read);
        assert_eq!(dead(&steps).stores, 0);

        // A resolved read of the same memory does the same.
        let steps = [pass(0, A, DONT_CARE, STORE), read(5, A), pass(10, A, CLEAR, STORE)];
        assert_eq!(fate(&steps, 0, &steps[0].attachments[0]), Fate::Read);
        assert_eq!(dead(&steps).stores, 0);
    }

    #[test]
    fn a_store_the_segment_ends_on_is_alive() {
        // The next segment's first use is not visible from here.
        let steps = [pass(0, A, DONT_CARE, STORE)];
        assert_eq!(fate(&steps, 0, &steps[0].attachments[0]), Fate::SegmentEnd);
        assert_eq!(dead(&steps).stores, 0);

        // A pass of another texture does not end it either.
        let steps = [pass(0, A, DONT_CARE, STORE), pass(10, B, CLEAR, STORE)];
        assert_eq!(fate(&steps, 0, &steps[0].attachments[0]), Fate::SegmentEnd);
        assert_eq!(dead(&steps).stores, 0, "both stores end the segment");
    }

    #[test]
    fn a_clear_of_another_mip_or_slice_does_not_kill_the_store() {
        // A clear only throws away the subresource it clears: the same texture
        // at another mip, or another slice, says nothing about this one.
        let mut other_mip = pass(10, A, CLEAR, STORE);
        other_mip.attachments[0].level = 2;
        let mut other_slice = pass(20, A, CLEAR, STORE);
        other_slice.attachments[0].slice = 3;
        let steps = [pass(0, A, DONT_CARE, STORE), other_mip.clone(), other_slice];
        assert_eq!(fate(&steps, 0, &steps[0].attachments[0]), Fate::SegmentEnd);
        assert_eq!(dead(&steps).stores, 0);

        // The same range does throw it away.
        let mut same = other_mip;
        same.attachments[0].level = 0;
        same.at = 30;
        let steps = [pass(0, A, DONT_CARE, STORE), same];
        assert_eq!(fate(&steps, 0, &steps[0].attachments[0]), Fate::ThrownAway);
        assert_eq!(dead(&steps).stores, 1);
    }

    #[test]
    fn a_read_after_the_clear_does_not_save_the_store_before_it() {
        // The clear threw the contents away; the later read reads the clear.
        let steps = [pass(0, A, DONT_CARE, STORE), pass(10, A, CLEAR, STORE), read(20, A)];
        assert_eq!(fate(&steps, 0, &steps[0].attachments[0]), Fate::ThrownAway);
        assert_eq!(dead(&steps).stores, 1);
    }

    #[test]
    fn only_a_store_that_is_still_a_store_is_dropped() {
        // Already a don't-care store: nothing to rewrite, nothing to count.
        let steps = [pass(0, A, DONT_CARE, NO_STORE), pass(10, A, CLEAR, STORE)];
        let dropped = dead(&steps);
        assert_eq!((dropped.stores, dropped.loads), (0, 0));
        assert!(dropped.patches.is_empty());
    }

    #[test]
    fn a_depth_plane_keeps_its_store_whatever_follows() {
        // The twin sync and the stencil mirrors copy depth planes through
        // commands the rule does not follow, so it never drops a depth store
        // on liveness grounds.
        let steps = [depth_pass(0, A, DONT_CARE, STORE), depth_pass(10, A, CLEAR, STORE)];
        assert_eq!(fate(&steps, 0, &steps[0].attachments[0]), Fate::ThrownAway);
        assert_eq!(dead(&steps).stores, 0);
        assert!(dead(&steps).patches.is_empty());
    }

    #[test]
    fn a_plane_a_clear_only_pass_never_writes_loads_and_stores_nothing() {
        // A stencil-only clear of a combined depth-stencil texture: the depth
        // plane is bound with load = Load and store = Store, and the pass
        // writes neither. That one needs nothing else to prove.
        let untouched = Step {
            at: 0,
            attachments: vec![
                Bound { memory: A, actions: 1, load: LOAD, store: STORE, depth: true, level: 0, slice: 0, slices: 1, bytes: 0, untouched: true },
                Bound { memory: A, actions: 2, load: CLEAR, store: STORE, depth: true, level: 0, slice: 0, slices: 1, bytes: 0, untouched: false },
            ],
            ..Step::default()
        };
        let dropped = dead(&[untouched, pass(10, B, DONT_CARE, STORE)]);
        assert_eq!((dropped.loads, dropped.stores), (1, 1));
        assert_eq!(dropped.patches, vec![(1, u64::from(DONT_CARE) | u64::from(NO_STORE) << 8)]);
        assert_eq!(dropped.attachments, 3, "both of the clear's planes, and B's");
    }

    #[test]
    fn a_pass_overwritten_with_a_dont_care_load_drops_the_store_before_it() {
        // A pass stores, then the next binds the same plane and does not need
        // its contents back.
        let steps = [pass(0, A, LOAD, STORE), pass(10, A, DONT_CARE, STORE)];
        let dropped = dead(&steps);
        assert_eq!(dropped.stores, 1);
        assert_eq!(dropped.patches, vec![(A, u64::from(LOAD) | u64::from(NO_STORE) << 8)]);
        assert_eq!(dropped.loads, 0, "the first pass's load is not the rule's business");
    }

    #[test]
    fn the_action_words_are_where_the_stream_puts_them() {
        // One pass word, then the operands: five words per colour attachment,
        // the depth at 40 and the stencil at 44.
        assert_eq!(color_actions(0, 0), 3);
        assert_eq!(color_actions(0, 1), 8);
        assert_eq!(color_actions(100, 7), 138);
        assert_eq!(depth_actions(0), 43);
        assert_eq!(stencil_actions(0), 47);
    }

    #[test]
    fn a_stream_command_the_rule_cannot_see_through_ends_the_analysis() {
        for kind in [17u16, 18, 20, 24, 25, 99] {
            assert!(!seen(kind), "kind {kind} may name a texture the rule was not given");
        }
        // SyncDepth is followed by the rule's own choice never to drop a
        // depth/stencil store, so it cannot hide a colour attachment.
        assert!(seen(23), "a depth-plane copy names only depth planes");
        for kind in [1u16, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 19, 21, 22, 26, 27] {
            assert!(seen(kind), "kind {kind} reads and writes buffers only");
        }
    }

    /// The words of two render passes with `between`'s command between them:
    /// a pass is a header and its 52 operands, a copy is a header and one.
    fn words_with_between(between: Option<u16>) -> Vec<u64> {
        let mut words = vec![5u64 | 52 << 16];
        words.extend(std::iter::repeat_n(0u64, 51));
        if let Some(kind) = between {
            words.push(u64::from(kind) | 2 << 16);
            words.push(0);
        }
        words
    }

    #[test]
    fn a_copy_between_two_passes_keeps_the_first_ones_store() {
        let steps = [pass(0, A, DONT_CARE, STORE), pass(60, A, CLEAR, STORE)];
        let ordered = per_step(&steps, &words_with_between(Some(20)));
        assert_eq!(ordered.len(), 3, "the copy stands between the two passes");
        assert_eq!(fate(&ordered, 0, &ordered[0].attachments[0]), Fate::Read, "a copy may read the target");
        assert_eq!(dead(&ordered).stores, 0);
    }

    #[test]
    fn a_command_a_pass_stores_over_is_dropped_and_counted() {
        let steps = [pass(0, A, DONT_CARE, STORE), pass(10, A, CLEAR, STORE), pass(20, B, LOAD, STORE)];
        let words = words_with_between(None);
        // The counts are the process's, so only this test rates them
        // (`segment` is the same call with the note in it).
        let dropped = dead(&per_step(&steps, &words));
        assert_eq!(dropped.stores, 1, "A's first store: the second pass clears the plane");
        assert_eq!(unmodelled(&words), 0);
        note(&dropped, 0);
        let (attachments, stores, loads, opaque, bytes) = counts();
        assert_eq!((attachments, stores, loads, opaque), (3, 1, 0, 0));
        assert_eq!(bytes, 8 << 20, "the store it left out carried that texture");
        assert_eq!(counts(), (0, 0, 0, 0, 0), "a report reads the counts once");
    }

    #[test]
    fn a_segment_with_a_command_the_rule_does_not_follow_reports_it() {
        // A staging download (kind 18) between the two passes: the rule cannot
        // say which texture it named, so it stands in for itself and keeps
        // everything before it alive.
        let steps = [pass(0, A, DONT_CARE, STORE), pass(60, A, CLEAR, STORE)];
        let words = words_with_between(Some(18));
        let ordered = per_step(&steps, &words);
        assert_eq!(fate(&ordered, 0, &ordered[0].attachments[0]), Fate::Read);
        assert_eq!(dead(&ordered).stores, 0);
        assert_eq!(unmodelled(&words), 1, "and the line says so");
    }
}
