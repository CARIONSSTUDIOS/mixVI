//! Native Metal checkpoints for the screen-probe ray-miss resolve.

use super::{Inst, Lower, Reg, V};

impl Lower<'_> {
    pub(super) fn trace_ray_miss(&mut self, inst: &Inst, b: usize, i: usize) {
        let site = inst.machine.offset;
        if !matches!(site, 0x1760 | 0x1e90 | 0x1ee4 | 0x6a44 | 0x81b8 | 0x81e8) {
            return;
        }
        // The packed mapping is expanded to the destination ray index before
        // any of the traced paths diverge.
        let Some(ray) = self.x.p.blocks.iter().flat_map(|block| &block.insts)
            .find(|op| op.machine.offset == 0x0104)
            .and_then(|op| op.write(Reg::V(0)))
            .and_then(|value| self.i32_of(value).ok()) else { return };
        let Some(words) = self.ray_miss_words(inst, b) else { return };
        let Ok(guard) = self.guard(b, i) else { return };
        self.trace_shadow_words(site, ray, words, guard);
    }

    fn ray_miss_words(&mut self, inst: &Inst, b: usize) -> Option<[V; 5]> {
        let zero = self.s.m.i32(0);
        if inst.machine.offset == 0x1ee4 {
            let test = self.x.p.blocks[b].insts.iter().find(|op| op.machine.offset == 0x1ee0)?;
            let flag = self.i32_of(test.read(Reg::V(18))?).ok()?;
            let weight = self.i32_of(inst.write(Reg::V(18))?).ok()?;
            return Some([weight, flag, zero, zero, zero]);
        }
        let reads = match inst.machine.offset {
            // Weighted RGB and distance before the primary probe normalization.
            0x1760 => [
                (0x1760, Reg::V(37)), (0x1768, Reg::V(6)), (0x176c, Reg::V(5)),
                (0x1770, Reg::V(4)), (0x1774, Reg::V(3)),
            ],
            // The second lookup runs when the primary weight is zero.
            0x1e90 => [
                (0x1e90, Reg::V(34)), (0x1e98, Reg::V(6)), (0x1e9c, Reg::V(5)),
                (0x1ea0, Reg::V(4)), (0x1ea4, Reg::V(3)),
            ],
            // Environment RGB, its scale and its blend weight.
            0x6a44 => [
                (0x6a4c, Reg::V(41)), (0x6a54, Reg::V(40)), (0x6a44, Reg::V(13)),
                (0x6a44, Reg::V(15)), (0x6a64, Reg::V(18)),
            ],
            // Multipliers from the optional material path and its incoming red.
            0x81b8 => [
                (0x81b8, Reg::V(7)), (0x81bc, Reg::V(8)), (0x81c0, Reg::V(9)),
                (0x81b8, Reg::V(6)), (0x81a8, Reg::V(13)),
            ],
            // RGB, common scale and distance before the packed output stores.
            0x81e8 => [
                (0x81e8, Reg::V(6)), (0x81ec, Reg::V(5)), (0x81f0, Reg::V(4)),
                (0x81e8, Reg::S(4)), (0x8298, Reg::V(3)),
            ],
            _ => return None,
        };
        let values = reads.map(|(site, reg)| {
            let op = self.x.p.blocks[b].insts.iter().find(|op| op.machine.offset == site)?;
            self.i32_of(op.read(reg)?).ok()
        });
        let [Some(a), Some(b), Some(c), Some(d), Some(e)] = values else { return None };
        Some([a, b, c, d, e])
    }
}
