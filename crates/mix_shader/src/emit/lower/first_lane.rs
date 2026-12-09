//! Mac ([`Mac::first_lane_exact`], `emit::Options::first_lane_exact`): a
//! first-lane read under a narrowed `EXEC`.
//!
//! `v_readfirstlane_b32` answers the lowest lane of the console's `EXEC` at
//! its site. The emitter lowers it to `dx.op.waveReadLaneFirst.i32`, which
//! answers the lowest lane the host's wave has live there — lane 0 of a wave
//! the whole thread group reaches. Where the console narrowed `EXEC` without
//! a branch, structurisation models the narrowing as a select guard and every
//! host lane still reaches the read, so the two disagree and the program
//! reads another lane's dword.
//!
//! The console's `EXEC` at the site is exactly the guard: `guards[b][i]` is
//! `Some` only where the narrowing makes the console's set narrower than the
//! lanes that arrive (`structure`). With the setting, such a read ballots
//! that mask, takes its first set bit (`Fbits`) and reads that lane
//! (`waveReadLaneAt`) — the same three steps the `lockstep` lowering takes,
//! which is why this is only reached where `lockstep` does not answer. A read
//! without a guard keeps the single `waveReadLaneFirst`, which is exact and
//! cheaper.
//!
//! The ballot is taken at the read's site, as the `lockstep` lowering takes
//! it, and guarded there by the same thing that makes the read exact: a
//! site whose `EXEC` is narrower than the lanes that arrive. A narrowing the
//! structuriser keeps as a branch leaves the host lanes narrowed too, and
//! its sites have no guard (`ballot`, "a ballot is taken in the block that
//! writes the mask, never inside a structurised branch": `exec_ballot` is
//! for masks read as numbers).
//!
//! The read is only exact where a host wave is one console wave of 32 lanes
//! in the console's lane order, which is what the module's `WaveSize(32)`
//! says; a program without it is left as it was. So is a site whose `EXEC`
//! value has no mask (a mask from a carry, say): the translation falls back
//! and counts it ([`take_first_lane_left`]), so that the setting can never
//! make a program untranslatable.

use super::*;

thread_local! {
    /// First-lane reads whose site narrows `EXEC` that `first_lane` left as
    /// they were, since [`take_first_lane_left`]: their `EXEC` has no mask
    /// the emitter can answer, so no ballot can be taken for them.
    static LEFT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// The count since the last call, and zeroes it. A program lowered more than
/// once (a retry) counts its sites each time: only "none" or "some" is meant.
pub(crate) fn take_first_lane_left() -> u32 {
    LEFT.with(|n| n.replace(0))
}

impl Lower<'_> {
    /// The value `inst`'s first-lane read answers: the value of the first
    /// lane of the console's `EXEC` at its site. `None` — the read as it was
    /// — where the switch is off, the site has no guard, the module's waves
    /// are not one console wave of 32 lanes, or that `EXEC` has no mask the
    /// emitter can answer (counted).
    pub(super) fn first_lane_of_exec(&mut self, inst: &Inst) -> Result<Option<V>, Why> {
        if self.exec_guard.is_none()
            || !self.x.mac.first_lane_exact
            || self.x.native.wave64
            || self.s.wave_size != Some(32)
        {
            return Ok(None);
        }
        let c = self.cur;
        let Some(exec) = inst.read(Reg::S(EXEC)) else {
            return Ok(None);
        };
        let Some(&mask) = self.x.st.masks.get(&exec) else {
            LEFT.with(|n| n.set(n.get() + 1));
            return Ok(None);
        };
        let active = match self.boolean(mask, c) {
            Ok(active) => active,
            Err(_) => {
                LEFT.with(|n| n.set(n.get() + 1));
                return Ok(None);
            }
        };
        let a = self.src(inst, 0)?;
        let i32t = self.s.t.i32;
        let four = self.s.m.named_struct("dx.types.fouri32", vec![i32t; 4]);
        let ballot = self.s.op(c, "waveActiveBallot", Attr::NoUnwind, four, 116, &[active]);
        let bits = self.s.m.extract(c, ballot, 0);
        // The first set bit from the low end (DXIL `Fbits`); no lane at all
        // reads lane 0, as the locked-step lowering does.
        let first = self.unary_bits(c, 32, bits);
        let zero = self.s.m.i32(0);
        let empty = self.s.m.cmp(c, pred::EQ, bits, zero);
        let lane = self.s.m.select(c, empty, zero, first);
        self.s.flags |= flags::WAVE_OPS;
        Ok(Some(self.read_lane(a, lane)))
    }
}
