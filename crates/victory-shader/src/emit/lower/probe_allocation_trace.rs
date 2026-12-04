//! Checkpoints for primary probe allocation and the virtual grid update.

use super::{Inst, Lower, Reg, V};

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

    fn probe_allocation_value(&mut self, site: usize, reg: Reg, written: bool) -> Option<V> {
        let op = self.x.p.blocks.iter().flat_map(|block| &block.insts)
            .find(|op| op.machine.offset == site)?;
        let value = if written { op.write(reg) } else { op.read(reg) }?;
        self.i32_of(value).ok()
    }
}
