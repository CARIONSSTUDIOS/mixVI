//! Checkpoints for primary probe allocation and the virtual grid update.

use super::{Bin, Inst, Lower, Reg, V, pred};
use crate::emit::ProbeMaterialTrace;

impl Lower<'_> {
    pub(super) fn trace_probe_requests(&mut self, inst: &Inst, b: usize, i: usize) {
        use Reg::{S, V};
        let site = inst.machine.offset;
        if site != 0x056c {
            return;
        }
        // Request index, packed request, source cell, wave prefix, wave base and lane.
        let fields = [
            (site, V(1), false), (site, V(6), false), (0x053c, V(0), false),
            (0x0558, V(2), false), (0x0558, S(6), false), (0x02b0, V(9), true),
        ];
        let [Some(index), Some(word), Some(cell), Some(prefix), Some(base), Some(lane)] =
            fields.map(|(site, reg, written)| self.probe_allocation_value(site, reg, written))
        else { return };
        let Ok(guard) = self.guard(b, i) else { return };
        self.trace_shadow_words(site, index, [word, cell, prefix, base, lane], guard);
    }

    pub(super) fn trace_probe_grid_update(&mut self, inst: &Inst, b: usize, i: usize) {
        use Reg::{S, V};
        let site = inst.machine.offset;
        let fields = match site {
            // The registered request, request count and accepted work limit.
            0x0094 => [
                Some((0x0074, V(0), false)), Some((0x0074, V(6), true)),
                Some((0x0038, V(4), true)), Some((0x0094, S(30), false)), None,
            ],
            // The previous grid cell actually consulted for this request.
            0x0484 => [Some((site, V(5), false)), Some((site, V(24), true)), None, None, None],
            // The companion allocation list and its prefix allocation operands.
            0x0d2c => [
                Some((site, V(16), false)), Some((site, V(4), false)),
                Some((0x0d18, V(6), false)), Some((0x0d18, S(21), false)), None,
            ],
            // The virtual-table word assembled from the retained ID, new slot and flags.
            0x0e98 => [
                Some((site, V(4), false)), Some((site, V(11), false)),
                Some((0x0e7c, V(31), false)), Some((0x0e7c, V(9), false)),
                Some((0x0e7c, V(6), false)),
            ],
            // Requests outside the update limit clear the indexed cell.
            0x0eb8 => [Some((site, V(4), false)), Some((site, V(5), false)), None, None, None],
            _ => return,
        };
        let Some(thread) = self.probe_allocation_value(0x0024, V(34), true) else { return };
        let zero = self.s.m.i32(0);
        let [Some(a), Some(b_word), Some(c), Some(d), Some(e)] = fields.map(|field| {
            field.map_or(Some(zero), |(site, reg, written)| self.probe_allocation_value(site, reg, written))
        }) else { return };
        let Ok(guard) = self.guard(b, i) else { return };
        self.trace_shadow_words(site, thread, [a, b_word, c, d, e], guard);
    }

    pub(super) fn trace_probe_geometry(&mut self, inst: &Inst, b: usize, i: usize) {
        use Reg::{S, V};
        let site = inst.machine.offset;
        if !matches!(site, 0x01f4 | 0x0224) {
            return;
        }
        // Active item, destination grid cell and word, count, packed ID and cutoff.
        let fields = [
            (0x0078, V(0), false), (site, V(0), false), (site, V(1), false),
            (0x0098, V(2), true), (0x00a0, V(3), true), (0x018c, S(0), true),
        ];
        let [Some(item), Some(cell), Some(word), Some(count), Some(packed_id), Some(cutoff)] =
            fields.map(|(site, reg, written)| self.probe_allocation_value(site, reg, written))
        else { return };
        let Ok(guard) = self.guard(b, i) else { return };
        self.trace_shadow_words(site, item, [cell, word, count, packed_id, cutoff], guard);
    }

    pub(super) fn trace_probe_material(&mut self, material: ProbeMaterialTrace, inst: &Inst, b: usize, i: usize) {
        use Reg::{S, V};
        let (gate, mode_read, id_min, count_add, probe) = match material {
            ProbeMaterialTrace::Standard => (0x34b0, 0x34bc, 0x3524, 0x3544, V(23)),
            ProbeMaterialTrace::Dirt => (0x39c8, 0x39d4, 0x3a3c, 0x3a5c, V(23)),
            ProbeMaterialTrace::TwoLayer => (0x49a0, 0x49ac, 0x4a14, 0x4a34, V(8)),
            ProbeMaterialTrace::StandardHits => return self.trace_probe_material_hits(inst, b, i),
        };
        let site = inst.machine.offset;
        if site != 0x00d0 && site != gate && site != id_min && site != count_add {
            return;
        }
        let field = |lower: &mut Self, at, reg, written| lower.probe_allocation_value(at, reg, written);
        let Some(thread) = field(self, 0x0034, V(7), true) else { return };
        let Ok(guard) = self.guard(b, i) else { return };
        let zero = self.s.m.i32(0);
        if site == 0x00d0 {
            // The bin position and packed ray can be matched to the native list.
            let [Some(position), Some(word), Some(bin), Some(mode)] = [
                field(self, site, V(0), false), field(self, site, V(1), true),
                field(self, 0x00c0, V(2), false), field(self, 0x00b8, S(7), false),
            ] else { return };
            let stride = self.s.m.i32(32);
            let early = self.s.m.cmp(self.cur, pred::IULT, thread, stride);
            let selected = guard.map_or(early, |g| self.s.m.bin(self.cur, Bin::And, g, early));
            self.trace_shadow_words(site, thread, [position, word, bin, mode, zero], Some(selected));
            return;
        }
        let words = if site == gate {
            let [Some(candidate), Some(mode)] = [
                field(self, site, V(12), false), field(self, mode_read, S(7), false),
            ] else { return };
            [candidate, mode, zero, zero, zero]
        } else {
            let [Some(probe), Some(operand)] = [
                field(self, site, probe, false), field(self, site, V(1), false),
            ] else { return };
            [probe, operand, zero, zero, zero]
        };
        self.trace_shadow_words(site, thread, words, guard);
    }

    fn trace_probe_material_hits(&mut self, inst: &Inst, b: usize, i: usize) {
        use Reg::{S, V};
        let site = inst.machine.offset;
        // Trace each operand near its use to avoid extending its lifetime
        // across the material shader's register-intensive shading work.
        let (first, second) = match site {
            0x0994 => ((site, V(3), false), Some((site, V(2), true))),
            0x1ad0 => ((site, V(8), false), Some((site, V(8), true))),
            0x2710 => ((site, V(8), false), Some((site, V(17), true))),
            0x28d0 => ((site, V(9), false), None),
            0x3374 | 0x338c => ((site, V(0), false), Some((site, V(23), true))),
            0x34b0 => ((site, V(12), false), Some((0x34bc, S(7), false))),
            _ => return,
        };
        let field = |lower: &mut Self, (at, reg, written)| lower.probe_allocation_value(at, reg, written);
        let Some(thread) = self.probe_allocation_value(0x0034, V(7), true) else { return };
        let Some(first) = field(self, first) else { return };
        let zero = self.s.m.i32(0);
        let Some(second) = second.map_or(Some(zero), |register| field(self, register)) else { return };
        let Ok(guard) = self.guard(b, i) else { return };
        self.trace_shadow_words(site, thread, [first, second, zero, zero, zero], guard);
    }

    fn probe_allocation_value(&mut self, site: usize, reg: Reg, written: bool) -> Option<V> {
        let op = self.x.p.blocks.iter().flat_map(|block| &block.insts)
            .find(|op| op.machine.offset == site)?;
        let value = if written { op.write(reg) } else { op.read(reg) }?;
        self.i32_of(value).ok()
    }
}
