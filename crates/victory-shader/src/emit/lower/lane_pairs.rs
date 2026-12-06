//! From larp (GIMZZY build): the lowering's part of lane pairs
//! (`super::super::lane_pairs`), two console lanes to a host thread.

use super::{Lower, MaskData, Why};
use crate::emit::bitcode::Attr;
use crate::emit::shader::flags;
use crate::structure::Bool;
use super::V;

thread_local! {
    /// See [`with_lane_pairs`].
    pub(super) static LANE_PAIRS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// From larp (GIMZZY build): runs `f` with console wave64 compute programs
/// lowered as for a host of 64-lane waves and then rewritten so that every
/// host thread carries console lanes `n` and `n + 32`
/// ([`super::shader::Shader::pair_lanes`]): a host wave of 32 then is a whole
/// console wave. For the program as the console runs it (every branch on a
/// lane mask taken by the wave, [`crate::structure::structure_wide`]); other
/// programs are refused by the rewrite. The caller lowers with
/// `host_wave32` off, so no halves.
pub(in crate::emit) fn with_lane_pairs<R>(f: impl FnOnce() -> R) -> R {
    let was = LANE_PAIRS.replace(true);
    let r = f();
    LANE_PAIRS.set(was);
    r
}

impl Lower<'_> {
    /// From larp (GIMZZY build): the console's decision of the branch closing
    /// IR block `b`, which the wave takes together
    /// ([`crate::structure::Structured::wide`]): `when` is the lane's own bit,
    /// and the branch is taken when some lane's `when` holds (`execnz`,
    /// `vccnz`, SCC of a mask operation set) or when every lane's does
    /// (`execz`, `vccz`, that SCC clear),
    /// [`crate::structure::Structured::wave_any`]. Only where the host's waves
    /// are the console's (no halves): the lanes that are elsewhere have no bit
    /// set, as on the console, so "some lane" needs no one but the lanes here,
    /// and "every lane's bit is clear" is true of the others anyway.
    pub(super) fn wave_wide(&mut self, b: usize, when: Bool) -> Result<V, Why> {
        let any = self
            .x
            .st
            .wave_any
            .get(b)
            .copied()
            .flatten()
            .ok_or("a wave-wide branch on a scalar condition")?;
        if self.halves || !self.console_lanes || self.mask_data != MaskData::Console {
            return Err("a wave-wide branch where the host's waves are not the console's");
        }
        let c = self.cur;
        let mine = self.boolean(when, c)?;
        let i1t = self.s.t.i1;
        self.s.flags |= flags::WAVE_OPS;
        let (name, code) = if any { ("waveAnyTrue", 113) } else { ("waveAllTrue", 114) };
        Ok(self.s.op(c, name, Attr::NoUnwind, i1t, code, &[mine]))
    }

}
