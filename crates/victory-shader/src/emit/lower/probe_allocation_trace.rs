//! Checkpoints for primary probe allocation and the virtual grid update.

use super::{Bin, Inst, Lower, Reg, V, pred};
use crate::emit::ProbeMaterialTrace;

impl Lower<'_> {
    fn primary_probe_ray(&mut self, cell: u32, radius: u32) -> Option<(V, V, V, V)> {
        use Reg::{S, V};
        let [Some(x), Some(y), Some(width), Some(slot), Some(active_cell)] = [
            (0x019c, V(0)), (0x01b8, V(1)), (0x0088, S(61)),
            (0x0368, S(58)), (0x01d0, S(62)),
        ].map(|(site, reg)| self.probe_allocation_value(site, reg, true)) else { return None };
        let c = self.cur;
        let row = self.s.m.bin(c, Bin::Mul, y, width);
        let direction = self.s.m.bin(c, Bin::Add, row, x);
        let plane = self.s.m.bin(c, Bin::Mul, width, width);
        let first = self.s.m.bin(c, Bin::Mul, slot, plane);
        let index = self.s.m.bin(c, Bin::Add, first, direction);
        let cascade_mask = self.s.m.i32(!0x7fff);
        let cascade = self.s.m.bin(c, Bin::And, active_cell, cascade_mask);
        let expected = self.s.m.i32(cell & !0x7fff);
        let mut selected = self.s.m.cmp(c, pred::EQ, cascade, expected);
        // Include neighbors without crossing a grid edge or cascade.
        for shift in [0, 5, 10] {
            let axis = cell >> shift & 31;
            let low = axis.saturating_sub(radius);
            let high = (axis + radius).min(31);
            let shift = self.s.m.i32(shift);
            let coordinate = self.s.m.bin(c, Bin::LShr, active_cell, shift);
            let mask = self.s.m.i32(31);
            let coordinate = self.s.m.bin(c, Bin::And, coordinate, mask);
            let extent = self.s.m.i32(high - low + 1);
            let low = self.s.m.i32(low);
            let delta = self.s.m.bin(c, Bin::Sub, coordinate, low);
            let in_range = self.s.m.cmp(c, pred::IULT, delta, extent);
            selected = self.s.m.bin(c, Bin::And, selected, in_range);
        }
        Some((index, direction, active_cell, selected))
    }

    pub(super) fn trace_primary_probe_ray(&mut self, cell: u32, inst: &Inst, b: usize, i: usize, auxiliary: bool) {
        use Reg::{S, V};
        let site = inst.machine.offset;
        let trace_gate = if auxiliary {
            matches!(site, 0x1544 | 0x160c | 0x17cc | 0x17f8 | 0x19dc | 0x1a64 | 0x8cac)
        } else {
            matches!(site, 0x142c | 0x1488 | 0x1544 | 0x17cc | 0x17f8 | 0x1988 | 0x1a64
                | 0x400c | 0x4068 | 0x4124 | 0x43ac | 0x43d8 | 0x8cac)
        };
        if trace_gate {
            self.trace_primary_triangle_gate(cell, inst, b, i, auxiliary);
            return;
        }
        if !matches!(site, 0x074c | 0x8d00) {
            return;
        }
        let radius = if auxiliary { 2 } else { 1 };
        let Some((index, direction, active_cell, selected)) = self.primary_probe_ray(cell, radius) else { return };
        let selected = if auxiliary {
            self.sample_primary_probe_ray(cell, direction, active_cell, selected, 15)
        } else {
            selected
        };
        let Ok(guard) = self.guard(b, i) else { return };
        let selected = guard.map_or(selected, |g| self.s.m.bin(self.cur, Bin::And, selected, g));
        if site == 0x074c {
            let [Some(ox), Some(oy), Some(oz), Some(extent), Some(dx), Some(dy), Some(dz)] = [
                (0x0304, V(7)), (0x030c, V(8)), (0x0314, V(9)), (site, V(18)),
                (0x0598, V(5)), (0x05ac, V(6)), (0x0548, V(4)),
            ].map(|(site, reg)| self.probe_allocation_value(site, reg, true)) else { return };
            let zero = self.s.m.i32(0);
            let mut dimensions = [zero; 2];
            if matches!(self.x.mac.gather_store_trace, Some(crate::emit::GatherStoreTrace::PrimaryWinding(_))) {
                // Record the grid inputs from the loads that fed this ray.
                let fields = [
                    (0x0080, S(6)), (0x0080, S(7)),
                    (0x02d0, S(12)), (0x02d0, S(13)), (0x02d0, S(14)),
                    (0x02d0, S(15)), (0x02dc, S(26)),
                ];
                if let [Some(width), Some(depth), Some(x), Some(y), Some(z), Some(xy_scale), Some(z_scale)] =
                    fields.map(|(site, reg)| self.probe_allocation_value(site, reg, true))
                {
                    dimensions = [width, depth];
                    self.trace_shadow_words(site + 2, index, [x, y, z, xy_scale, z_scale], Some(selected));
                }
            }
            self.trace_shadow_words(site, index, [ox, oy, oz, extent, active_cell], Some(selected));
            let [width, depth] = dimensions;
            self.trace_shadow_words(site + 1, index, [dx, dy, dz, width, depth], Some(selected));
        } else {
            let [Some(first), Some(second), Some(third), Some(word)] = [
                (site, V(4)), (0x8d08, V(8)), (0x8d10, V(12)), (site, V(0)),
            ].map(|(site, reg)| self.probe_allocation_value(site, reg, false)) else { return };
            self.trace_shadow_words(site, index, [first, second, third, word, active_cell], Some(selected));
        }
    }

    pub(super) fn trace_primary_probe_node(
        &mut self, cell: u32, site: usize, [lo, hi, kind]: [V; 3], [r0, r1, r2, r3]: [V; 4], head: [V; 3],
    ) {
        let Some((index, selected)) = self.primary_probe_walk(cell, false) else { return };
        self.trace_shadow_words(site, index, [lo, hi, kind, r0, r1], Some(selected));
        let [h0, h1, extent] = head;
        self.trace_shadow_words(site + 1, index, [r2, r3, h0, h1, extent], Some(selected));
    }

    pub(super) fn primary_probe_walk(&mut self, cell: u32, auxiliary: bool) -> Option<(V, V)> {
        let (radius, neighbor_mask) = if auxiliary { (2, 15) } else { (1, 31) };
        let (index, direction, active_cell, selected) = self.primary_probe_ray(cell, radius)?;
        Some((index, self.sample_primary_probe_ray(cell, direction, active_cell, selected, neighbor_mask)))
    }

    fn sample_primary_probe_ray(&mut self, cell: u32, direction: V, active_cell: V, selected: V, neighbor_mask: u32) -> V {
        // Sample one walk in eight in the requested cell and one in 16 or
        // 32 in each neighbor, depending on how much state we capture.
        let three = self.s.m.i32(3);
        let c = self.cur;
        let center = self.s.m.i32(cell);
        let center = self.s.m.cmp(c, pred::EQ, active_cell, center);
        let seven = self.s.m.i32(7);
        let neighbor = self.s.m.i32(neighbor_mask);
        let mask = self.s.m.select(c, center, seven, neighbor);
        let residue = self.s.m.bin(c, Bin::And, direction, mask);
        let sample = self.s.m.cmp(c, pred::EQ, residue, three);
        self.s.m.bin(c, Bin::And, selected, sample)
    }

    pub(super) fn trace_primary_triangle_gate(&mut self, cell: u32, inst: &Inst, b: usize, i: usize, auxiliary: bool) {
        use Reg::V;
        let site = inst.machine.offset;
        let fields = match site {
            // Distance, extent, signed face test, instance flags, triangle type.
            0x142c => [(0x1424, 42, false), (0x1424, 20, false), (0x1408, 54, false), (0x13e8, 34, false), (0x13d0, 50, false)],
            0x400c => [(0x4004, 53, false), (0x4004, 36, false), (0x3fe8, 64, false), (0x3fc8, 38, false), (0x3fb0, 60, false)],
            // Triangle passed the range and face tests. Record whether it
            // needs a material lookup and the packed front-face code.
            0x1488 => [(0x148c, 56, false), (0x1484, 53, true), (0x1424, 42, false), (0x1488, 27, false), (0x1448, 34, false)],
            0x4068 => [(0x406c, 66, false), (0x4064, 63, true), (0x4004, 53, false), (0x4068, 34, false), (0x4028, 38, false)],
            // Material index and the flags consumed by the next checks.
            0x1544 => [(site, 57, false), (site, 55, true), (0x1424, 42, false), (0x1484, 53, true), (0x148c, 56, false)],
            0x4124 => [(site, 67, false), (site, 64, true), (0x4004, 53, false), (0x4064, 63, true), (0x406c, 66, false)],
            // Candidate distance, old and new auxiliary limits, and the face
            // code used when the material path chose the limit candidate.
            0x160c => [(0x1424, 42, false), (site, 24, false), (0x15f8, 55, true), (site, 55, true), (0x1484, 53, true)],
            // Material decision, candidate distance, prior distance, and the
            // previous and candidate geometry references being selected.
            0x17cc => [(site, 60, false), (0x1424, 42, false), (0x17e4, 20, false), (0x17d8, 21, false), (0x17d8, 27, false)],
            0x43ac => [(site, 70, false), (0x4004, 53, false), (0x43c4, 36, false), (0x43b8, 30, false), (0x43b8, 34, false)],
            // Chosen geometry, distance, companion triangle and the same
            // candidate reference and distance for the direct and material paths.
            0x17f8 => [(site, 21, true), (0x17ec, 20, true), (0x17f4, 22, true), (0x1488, 27, false), (0x1424, 42, false)],
            0x43d8 => [(site, 30, true), (0x43cc, 36, true), (0x43d4, 20, true), (0x4068, 34, false), (0x4004, 53, false)],
            // First walk's nearest distances and intermediate geometry
            // before reading the packed primitive ID.
            0x1988 => [(0x1974, 20, false), (0x195c, 23, false), (0x19ac, 21, false), (0x196c, 22, false), (0x1978, 11, true)],
            0x19dc => [(site, 20, false), (site, 23, false), (0x19a4, 24, false), (0x19bc, 44, false), (0x19ac, 21, false)],
            0x1a64 => [(site, 21, true), (0x1a60, 30, true), (0x19dc, 20, false), (0x19f8, 28, false), (0x19b4, 22, false)],
            // Inputs to the final triangle and validity packing.
            0x8cac => [(site, 21, false), (0x8c20, 20, false), (0x8bfc, 11, false), (0x8c04, 22, false), (0x8c30, 15, false)],
            _ => return,
        };
        let Some((index, selected)) = self.primary_probe_walk(cell, auxiliary) else { return };
        let [Some(a), Some(b_word), Some(c), Some(d), Some(e)] = fields.map(|(site, reg, written)| {
            self.probe_allocation_value(site, V(reg), written)
        }) else { return };
        let Ok(guard) = self.guard(b, i) else { return };
        let selected = guard.map_or(selected, |g| self.s.m.bin(self.cur, Bin::And, selected, g));
        self.trace_shadow_words(site, index, [a, b_word, c, d, e], Some(selected));
    }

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
