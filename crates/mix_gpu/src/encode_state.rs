//! mac: three repeats a frame's Metal encode used to pay for, from
//! macbox-gdk `8dd23d1`.
//!
//! 1. **Render state the open pass's encoder already holds.** A viewport,
//!    scissor or vertex-buffer bind to the value it already has changes
//!    nothing on Metal, so re-sending it is a message that cannot have an
//!    effect. `8dd23d1` stopped sending them from the bridge
//!    (`cur_vp`/`cur_sc`/`cur_vb_*`); [`PassState`] stops recording the
//!    words too, which also takes them out of the walk at submission. It is
//!    per pass: a pass opens a new encoder, and a new encoder holds no
//!    state, so the first set of a pass is always encoded.
//! 2. **A barrier that cannot order an indirect command's arguments.** The
//!    indirect clamp's look-ahead batches the dispatches that read clamped
//!    arguments, and it stops at every `K_BARRIER`. A barrier that names
//!    textures only orders no buffer, so it cannot be the barrier that made
//!    an argument buffer's bytes visible: it is recorded with a flag
//!    (`K_BARRIER_NO_IND`) the look-ahead may cross, and it is still
//!    encoded, in the same place, exactly as before. [`BarrierSides`] is
//!    that decision.
//! 3. **A dispatch whose arguments are already in the title's buffer.** A
//!    single-record, uncounted indirect compute dispatch has nothing for the
//!    clamp to bound, so it can read the title's buffer directly instead of
//!    a copy the clamp batch makes for it. `8dd23d1` does that behind
//!    `MACBOX_METAL_DIRECT_INDIRECT_COMPUTE`; [`indirect_path`] is when, and
//!    it keeps the barrier the clamped path emitted before reading the
//!    arguments.
//!
//! The rules hold no GPU object, so their tests run everywhere
//! (`crate::metal` does not: it is Windows-only).

#![cfg_attr(not(windows), allow(dead_code))]

/// The most vertex-buffer slots a pipeline's input layout can name.
const SLOTS: usize = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct VertexBinding {
    pub slot: u32,
    pub handle: u64,
    pub offset: u64,
    pub stride: u32,
    /// Title address and byte length to resolve again when the command list runs.
    pub title_range: Option<(u64, u64)>,
}

/// Render state the open pass's encoder already holds.
#[derive(Default)]
pub(crate) struct PassState {
    /// A viewport set's operands as last encoded: count, then 3 words each.
    viewports: Vec<u64>,
    /// A scissor set's operands as last encoded: count, then 2 words each.
    scissors: Vec<u64>,
    /// Per slot, the binding and its relocation source.
    vertex: [Option<VertexBinding>; SLOTS],
}

impl PassState {
    /// Whether this viewport set is one the encoder does not hold yet (and
    /// remembers it as what it will hold).
    pub(crate) fn viewports(&mut self, operands: &[u64]) -> bool {
        if self.viewports == operands {
            return false;
        }
        self.viewports.clear();
        self.viewports.extend_from_slice(operands);
        true
    }

    /// Whether this scissor set is one the encoder does not hold yet.
    pub(crate) fn scissors(&mut self, operands: &[u64]) -> bool {
        if self.scissors == operands {
            return false;
        }
        self.scissors.clear();
        self.scissors.extend_from_slice(operands);
        true
    }

    /// Whether this slot's bind is one the encoder does not hold yet.
    pub(crate) fn bind(&mut self, binding: VertexBinding) -> bool {
        let Some(memo) = self.vertex.get_mut(binding.slot as usize) else {
            // A slot past the ones the stream tracks: always bind it.
            return true;
        };
        if *memo == Some(binding) {
            return false;
        }
        *memo = Some(binding);
        true
    }

    /// A slot the stream no longer controls what the encoder holds for: the
    /// bridge binds its own scratch there for the expanded rectangle list, so
    /// the next bind of it is encoded.
    pub(crate) fn moved(&mut self, slot: u32) {
        if let Some(memo) = usize::try_from(slot).ok().and_then(|s| self.vertex.get_mut(s)) {
            *memo = None;
        }
    }

    /// A new render encoder: it holds nothing.
    pub(crate) fn clear(&mut self) {
        self.viewports.clear();
        self.scissors.clear();
        self.vertex = [None; SLOTS];
    }
}

/// What a title barrier names, to say whether the indirect clamp's
/// look-ahead may cross it (`K_BARRIER_NO_IND`).
#[derive(Clone, Copy)]
pub(crate) struct BarrierSides {
    /// The list says every resource changed hands (or names none).
    global: bool,
    /// Every resource it names so far is a texture and nothing else.
    all_textures: bool,
    /// It named at least one resource. A barrier that names none is not known
    /// to be about textures only, so it is not crossed: the port only records
    /// one for a resource it names, and this keeps the rule honest if that
    /// ever stops being true.
    any: bool,
}

impl BarrierSides {
    /// `count` barriers, `null` when the title passes none: a global barrier,
    /// or one that starts out naming only textures.
    pub(crate) fn new(count: u32, null: bool) -> Self {
        let global = count == 0 || null;
        Self { global, all_textures: !global, any: false }
    }

    /// The list names no resource, or says memory changed hands: the barrier
    /// is not one a look-ahead may cross.
    pub(crate) fn global(&mut self) {
        self.global = true;
        self.all_textures = false;
    }

    /// One resource the list names: `texture` when it is a texture and not a
    /// buffer (a resource that is both, or neither, is not texture-only).
    pub(crate) fn resource(&mut self, texture: bool) {
        self.any = true;
        if !texture {
            self.all_textures = false;
        }
    }

    /// Whether the barrier is a global one.
    pub(crate) fn is_global(&self) -> bool {
        self.global
    }

    /// Whether the barrier names textures only: it cannot make an indirect
    /// command's argument buffer visible, so the clamp look-ahead may batch
    /// across it.
    pub(crate) fn texture_only(&self) -> bool {
        !self.global && self.any && self.all_textures
    }
}

/// What the stream records for an indirect command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IndirectPath {
    /// Clamped on the GPU before it runs: the count-bounded and multi-record
    /// cases, where the clamp is what zeroes or bounds the records past the
    /// count.
    Clamped,
    /// Dispatched straight from the title's buffer, after a barrier when
    /// `barrier` says the arguments were written since the last one.
    Direct { barrier: bool },
}

/// Whether an indirect command's arguments are already what the GPU should
/// read: a compute dispatch (`kind` 2), one record, no count buffer, and a
/// buffer to read them from.
///
/// With one record and no count there is nothing for the clamp to bound or
/// to zero, so the record's own 12 bytes are the arguments, and the dispatch
/// can read the title's buffer instead of the copy the clamp batch makes.
pub(crate) fn direct_indirect_compute(kind: u64, records: u64, counted: bool, arguments: u64) -> bool {
    kind == 2 && records == 1 && !counted && arguments != 0
}

/// The path an indirect command takes, and whether a barrier comes first.
///
/// `writes_since` is whether a command that can write memory was recorded
/// since the last barrier: the clamped path emitted a barrier before it read
/// the arguments whenever that was true (anything could have written them,
/// an earlier dispatch in the encoder included), and the direct path owes
/// the same one. A copy between them is not an exception: it ends the
/// compute encoder, so the fence the next encoder waits on already orders
/// its writes, and the barrier is then a word the bridge skips.
///
/// Erring this way is the safe direction: a command the stream calls a write
/// and the bridge's compute encoder did not run leaves a barrier the bridge
/// skips (it has run nothing to order), while the opposite — the bridge
/// having run a write the stream did not see — cannot happen, since every
/// command that writes sets both.
pub(crate) fn indirect_path(kind: u64, records: u64, counted: bool, arguments: u64, writes_since: bool) -> IndirectPath {
    if direct_indirect_compute(kind, records, counted, arguments) {
        IndirectPath::Direct { barrier: writes_since }
    } else {
        IndirectPath::Clamped
    }
}

/// A Metal wrap can span several guest resources. Check the actual buffer
/// view before translating, even if the adjacent bytes would be mapped.
pub(crate) fn indirect_address(base: u64, size: u64, offset: u64, bytes: u64) -> Option<u64> {
    if base == 0 || offset.checked_add(bytes)? > size {
        return None;
    }
    let first = base.checked_add(offset)?;
    first.checked_add(bytes)?;
    Some(first)
}

/// Operand 15 for indexed draws. Zero is the old, unguarded path. A
/// zero-length view needs its own encoding. Guest sizes fit in 32 bits.
pub(crate) fn index_limit(bytes: u32, wide: bool) -> u32 {
    1 + bytes / if wide { 4 } else { 2 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indirect_reads_stay_inside_the_guest_buffer() {
        assert_eq!(indirect_address(100, 24, 4, 20), Some(104));
        assert_eq!(indirect_address(100, 24, 5, 20), None);
        assert_eq!(indirect_address(100, 24, 21, 4), None);
        assert_eq!(indirect_address(0, 24, 4, 4), None);
        assert_eq!(indirect_address(1, u64::MAX, u64::MAX, 4), None);
        assert_eq!(indirect_address(u64::MAX - 3, 24, 0, 4), None);
    }

    #[test]
    fn index_limit_counts_only_whole_elements_and_reserves_zero() {
        assert_eq!(index_limit(0, false), 1);
        assert_eq!(index_limit(7, false), 4);
        assert_eq!(index_limit(7, true), 2);
        assert_eq!(index_limit(u32::MAX, false), 1 << 31);
    }

    fn open() -> PassState {
        PassState::default()
    }

    /// A viewport set's operands as `Stream::viewports` records them.
    fn vp(width: f32) -> Vec<u64> {
        let pair = |a: f32, b: f32| u64::from(a.to_bits()) | u64::from(b.to_bits()) << 32;
        let mut o = vec![1];
        o.extend([pair(0.0, 0.0), pair(width, 720.0), pair(0.0, 0.0)]);
        o
    }

    #[test]
    fn a_second_identical_viewport_set_is_not_encoded() {
        let mut p = open();
        assert!(p.viewports(&vp(1280.0)), "the first set of a pass");
        assert!(!p.viewports(&vp(1280.0)), "a set the encoder already holds");
        assert!(p.viewports(&vp(1279.0)), "a different width is a different set");
        assert!(p.viewports(&vp(1280.0)), "and back again is a change too");
    }

    #[test]
    fn a_second_identical_scissor_set_is_not_encoded() {
        let mut p = open();
        let sc = |w: u64| vec![1, w | 720 << 32];
        assert!(p.scissors(&sc(1280)));
        assert!(!p.scissors(&sc(1280)));
        assert!(p.scissors(&sc(640)));
        // Count matters, not just the words that follow it.
        assert!(p.scissors(&[1, 1280 | 720 << 32, 0]));
    }

    fn vertex(slot: u32, handle: u64, offset: u64, stride: u32) -> VertexBinding {
        VertexBinding { slot, handle, offset, stride, title_range: None }
    }

    #[test]
    fn an_unchanged_vertex_binding_is_not_bound_again() {
        let mut p = open();
        assert!(p.bind(vertex(0, 11, 64, 32)));
        assert!(!p.bind(vertex(0, 11, 64, 32)), "same buffer, offset and stride");
        assert!(p.bind(vertex(0, 11, 128, 32)), "a moved offset");
        assert!(p.bind(vertex(0, 11, 128, 64)), "a different stride");
        assert!(p.bind(vertex(0, 13, 128, 64)), "a different buffer");
        // Slots are independent.
        assert!(p.bind(vertex(1, 12, 0, 16)));
        assert!(!p.bind(vertex(1, 12, 0, 16)));
        assert!(!p.bind(vertex(0, 13, 128, 64)), "slot 0 still holds its bind");
    }

    #[test]
    fn a_slot_past_the_ones_tracked_is_always_bound() {
        let mut p = open();
        assert!(p.bind(vertex(20, 11, 0, 32)));
        assert!(p.bind(vertex(20, 11, 0, 32)), "nothing remembered, so nothing dropped");
    }

    #[test]
    fn a_new_pass_or_a_moved_slot_holds_nothing() {
        let mut p = open();
        assert!(p.viewports(&vp(1280.0)));
        assert!(p.scissors(&[1, 1280 | 720 << 32]));
        assert!(p.bind(vertex(3, 11, 0, 32)));
        p.moved(3);
        assert!(p.bind(vertex(3, 11, 0, 32)), "the bridge moved the slot's buffer");
        p.clear();
        assert!(p.viewports(&vp(1280.0)), "a new encoder holds no viewport");
        assert!(p.scissors(&[1, 1280 | 720 << 32]));
        assert!(p.bind(vertex(3, 11, 0, 32)));
    }

    #[test]
    fn a_barrier_that_names_textures_only_may_be_crossed() {
        let mut sides = BarrierSides::new(2, false);
        sides.resource(true);
        sides.resource(true);
        assert!(sides.texture_only());
        assert!(!sides.is_global());
        // One buffer and the look-ahead stops: it cannot make an indirect
        // command's arguments visible.
        sides.resource(false);
        assert!(!sides.texture_only());
    }

    #[test]
    fn a_barrier_that_is_global_is_never_crossed() {
        // The title passed no barrier at all: a global one.
        assert!(!BarrierSides::new(0, false).texture_only());
        assert!(BarrierSides::new(0, false).is_global());
        // A null list is the same thing.
        assert!(!BarrierSides::new(3, true).texture_only());
        // One that says memory changed hands, after textures.
        let mut sides = BarrierSides::new(3, false);
        sides.resource(true);
        sides.global();
        assert!(!sides.texture_only());
        assert!(sides.is_global());
    }

    #[test]
    fn a_barrier_naming_no_resource_is_not_texture_only() {
        // A list whose entries the port skipped names nothing, and nothing is
        // not "textures only": crossing it would be a guess.
        let mut sides = BarrierSides::new(2, false);
        assert!(!sides.texture_only());
        sides.resource(true);
        assert!(sides.texture_only());
    }

    #[test]
    fn a_single_uncounted_record_dispatch_goes_direct() {
        assert!(direct_indirect_compute(2, 1, false, 0x1000));
        // Counted: the count decides how many records run, so the clamp is
        // what zeroes the ones past it.
        assert!(!direct_indirect_compute(2, 1, true, 0x1000));
        // More than one record: each has to be clamped.
        assert!(!direct_indirect_compute(2, 2, false, 0x1000));
        // A draw or a mesh draw is a render command, not this one.
        assert!(!direct_indirect_compute(0, 1, false, 0x1000));
        assert!(!direct_indirect_compute(3, 1, false, 0x1000));
        // Nothing to read from.
        assert!(!direct_indirect_compute(2, 1, false, 0));
    }

    /// The barrier the clamped path emitted before it read the arguments is
    /// kept by the direct path: a dispatch earlier in the same encoder that
    /// wrote them is ordered against the read.
    #[test]
    fn a_direct_dispatch_keeps_the_barrier_its_arguments_need() {
        assert_eq!(indirect_path(2, 1, false, 0x1000, true), IndirectPath::Direct { barrier: true });
        // Nothing that can write since the last barrier: the encoder's own
        // fence ordering is all there is, as before.
        assert_eq!(indirect_path(2, 1, false, 0x1000, false), IndirectPath::Direct { barrier: false });
        // Everything else keeps the clamp.
        assert_eq!(indirect_path(2, 1, true, 0x1000, true), IndirectPath::Clamped);
        assert_eq!(indirect_path(2, 4, false, 0x1000, true), IndirectPath::Clamped);
    }
}
