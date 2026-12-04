//! Native Metal checkpoints for the screen-probe ray-miss resolve.

use super::{Bin, Inst, Lower, Reg, V, pred};

impl Lower<'_> {
    pub(super) fn trace_ray_miss(&mut self, inst: &Inst, b: usize, i: usize, residue: Option<u32>) {
        let site = inst.machine.offset;
        let tap = residue.and_then(|_| match site {
            0x1538 | 0x1554 | 0x15a4 | 0x1648 | 0x16ec | 0x1730 => Some((0x11f0, Reg::S(66))),
            0x1c9c | 0x1cb8 | 0x1ce8 | 0x1d74 | 0x1e1c | 0x1e60 => Some((0x1960, Reg::S(61))),
            _ => None,
        });
        let id_source = residue.is_some() && matches!(site, 0x02fc | 0x03e4 | 0x0ddc);
        if tap.is_none() && !id_source && !matches!(site, 0x1760 | 0x1e90 | 0x1ee4 | 0x6a44 | 0x81b8 | 0x81e8) {
            return;
        }
        // The packed mapping is expanded to the destination ray index before
        // any of the traced paths diverge.
        let Some(ray) = self.x.p.blocks.iter().flat_map(|block| &block.insts)
            .find(|op| op.machine.offset == 0x0104)
            .and_then(|op| op.write(Reg::V(0)))
            .and_then(|value| self.i32_of(value).ok()) else { return };
        let Ok(guard) = self.guard(b, i) else { return };
        let guard = if let Some(residue) = residue {
            let mask = self.s.m.i32(31);
            let residue = self.s.m.i32(residue);
            let class = self.s.m.bin(self.cur, Bin::And, ray, mask);
            let selected = self.s.m.cmp(self.cur, pred::EQ, class, residue);
            Some(guard.map_or(selected, |g| self.s.m.bin(self.cur, Bin::And, selected, g)))
        } else {
            guard
        };
        if let Some((tap_site, tap_register)) = tap {
            let Some(tap) = self.ray_miss_value(tap_site, tap_register, false) else { return };
            let Some(words) = self.ray_miss_tap_words(site) else { return };
            // Three low bits identify the tap in one of the eight-entry loops.
            let three = self.s.m.i32(3);
            let base = self.s.m.bin(self.cur, Bin::Shl, ray, three);
            let tag = self.s.m.bin(self.cur, Bin::Or, base, tap);
            self.trace_shadow_words(site, tag, words, guard);
        } else if let Some(words) = self.ray_miss_words(inst, b) {
            self.trace_shadow_words(site, ray, words, guard);
        }
    }

    fn ray_miss_value(&mut self, site: usize, reg: Reg, written: bool) -> Option<V> {
        let op = self.x.p.blocks.iter().flat_map(|block| &block.insts)
            .find(|op| op.machine.offset == site)?;
        let value = if written { op.write(reg) } else { op.read(reg) }?;
        self.i32_of(value).ok()
    }

    fn ray_miss_tap_words(&mut self, site: usize) -> Option<[V; 5]> {
        use Reg::{S, V};
        if site == 0x1d74 {
            let floor = self.s.m.i32(0);
            return Some([
                self.ray_miss_value(0x1d6c, V(50), false)?, floor,
                self.ray_miss_value(site, V(57), false)?,
                self.ray_miss_value(site, V(56), false)?,
                self.ray_miss_value(site, V(47), true)?,
            ]);
        }
        // A true third field reads the result of a checkpoint instruction.
        let fields = match site {
            // Gather coordinates, lookup address and its packed grid word.
            0x1538 => [
                (site, V(53), false), (site, V(54), false), (0x12a4, V(51), false),
                (0x12a4, V(51), true), (0x164c, V(22), false),
            ],
            0x1c9c => [
                (site, V(49), false), (site, V(50), false), (0x1a14, V(47), false),
                (0x1a14, V(47), true), (0x1d78, V(22), false),
            ],
            // Sampled RGB, bindless descriptor address within the table and scale.
            0x1554 => [
                (site, V(57), true), (site, V(58), true), (site, V(59), true),
                (0x1548, S(6), false), (0x1628, S(65), false),
            ],
            0x1cb8 => [
                (site, V(53), true), (site, V(54), true), (site, V(55), true),
                (0x1cac, S(6), false), (0x1d64, S(60), false),
            ],
            // Four gathered depths in comparison order and the reference depth.
            0x15a4 => [
                (site, V(56), false), (0x15ac, V(55), false), (0x15b4, V(54), false),
                (0x15bc, V(53), false), (site, V(61), false),
            ],
            0x1ce8 => [
                (site, V(52), false), (0x1cf0, V(51), false), (0x1cf8, V(50), false),
                (0x1d00, V(49), false), (site, V(58), false),
            ],
            // Interpolated visibility, its floor, selected visibility, cosine and product.
            0x1648 => [
                (0x1640, V(54), false), (0x1640, V(41), false), (site, V(61), false),
                (site, V(60), false), (site, V(51), true),
            ],
            // Weight after probe-ID filtering, its remapped value and the ID operands.
            0x16ec => [
                (site, V(52), false), (site, V(60), true), (0x16a8, V(52), false),
                (0x16a8, V(22), false), (0x16ac, V(25), false),
            ],
            0x1e1c => [
                (site, V(48), false), (site, V(56), true), (0x1dd8, V(48), false),
                (0x1dd8, V(22), false), (0x1ddc, V(25), false),
            ],
            // The two factors accumulated into the weight sum and the scaled RGB.
            0x1730 => [
                (site, V(51), false), (site, V(60), false), (0x1740, V(53), false),
                (0x173c, V(54), false), (0x1738, V(55), false),
            ],
            0x1e60 => [
                (site, V(47), false), (site, V(56), false), (0x1e70, V(49), false),
                (0x1e6c, V(50), false), (0x1e68, V(51), false),
            ],
            _ => return None,
        };
        let [Some(a), Some(b), Some(c), Some(d), Some(e)] =
            fields.map(|(site, reg, written)| self.ray_miss_value(site, reg, written))
        else { return None };
        Some([a, b, c, d, e])
    }

    fn ray_miss_words(&mut self, inst: &Inst, b: usize) -> Option<[V; 5]> {
        let zero = self.s.m.i32(0);
        if matches!(inst.machine.offset, 0x02fc | 0x03e4 | 0x0ddc) {
            use Reg::V;
            let site = inst.machine.offset;
            let read = |s: &mut Self, reg| s.ray_miss_value(site, V(reg), false);
            let write = |s: &mut Self, reg| s.ray_miss_value(site, V(reg), true);
            return Some(match site {
                // Screen coordinates and the two normalized object-ID bytes.
                0x02fc => [read(self, 12)?, read(self, 13)?, write(self, 15)?, write(self, 16)?, zero],
                // The screen object ID, the material index and its packed metadata.
                0x03e4 => [
                    self.ray_miss_value(0x03c4, V(5), false)?,
                    read(self, 3)?, write(self, 4)?,
                    self.ray_miss_value(0x03c4, V(3), true)?, zero,
                ],
                _ => [read(self, 22)?, read(self, 3)?, write(self, 25)?, zero, zero],
            });
        }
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
