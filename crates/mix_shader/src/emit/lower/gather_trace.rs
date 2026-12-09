//! Lighting and temporal diagnostics for the native Metal compute trace.

use super::super::GatherStoreTrace;
use super::{Bin, Fields, Inst, Lower, Operand, Reg, V, Val, pred};

impl Lower<'_> {
    pub(super) fn trace_gather_store(&mut self, trace: GatherStoreTrace, inst: &Inst, [x, y]: [V; 2], rgb: [V; 3]) {
        use GatherStoreTrace::{First, Second};
        let origin = match trace {
            First(origin) | Second(origin) => origin,
            GatherStoreTrace::SpatialFilter(origin) => {
                let origin = origin.map(|n| n & !1);
                if let Some(selected) = self.gather_trace_pixels(origin, [x, y], 16) {
                    let [r, g, b] = rgb.map(|v| self.as_int(v));
                    self.trace_shadow_checkpoint_words(inst, [x, y, r, g, b], Some(selected));
                }
                return;
            }
            GatherStoreTrace::Inject => {
                self.trace_injection_store(inst, [x, y], rgb);
                return;
            }
            GatherStoreTrace::InjectTiles(_) | GatherStoreTrace::RayMiss
            | GatherStoreTrace::RayMissTaps(_) | GatherStoreTrace::ProbeRequests
            | GatherStoreTrace::ProbeGridUpdate | GatherStoreTrace::ProbeGeometry
            | GatherStoreTrace::ProbeMaterial(_) | GatherStoreTrace::PrimaryTraversal(_)
            | GatherStoreTrace::PrimaryAuxiliary(_) | GatherStoreTrace::PrimaryWinding(_)
            | GatherStoreTrace::ReflectionBudget(_) | GatherStoreTrace::TemporalHistory(_)
            | GatherStoreTrace::TaaHistory(_) => return,
        };
        let [r, g, b] = rgb.map(|v| self.as_int(v));
        let Some(selected) = self.gather_trace_pixels(origin, [x, y], 32) else { return };
        self.trace_shadow_checkpoint_words(inst, [x, y, r, g, b], Some(selected));
        if matches!(trace, Second(_)) && inst.machine.offset == 0x2bcc {
            self.trace_gather_lighting_inputs([x, y], selected);
        }
    }

    pub(super) fn trace_spatial_filter_taps(&mut self, origin: [u32; 2], inst: &Inst, block: usize, index: usize) {
        let site = inst.machine.offset;
        if !matches!(site, 0x0684 | 0x0704 | 0x0a0c | 0x0c48 | 0x0f94 | 0x0fac | 0x1000 | 0x1068) {
            return;
        }
        let program = self.x.p;
        let at = |site| program.blocks.iter().flat_map(|block| &block.insts).find(|inst| inst.machine.offset == site);
        let read = |site, reg| at(site)?.read(Reg::V(reg));
        let write = |site, reg| at(site)?.write(Reg::V(reg));
        let (Some(x), Some(y)) = (write(0x0118, 0), write(0x0124, 1)) else { return };
        let (Ok(x), Ok(y)) = (self.i32_of(x), self.i32_of(y)) else { return };
        let Some(selected) = self.gather_trace_pixels(origin.map(|n| n / 2), [x, y], 8) else { return };
        let Ok(guard) = self.guard(block, index) else { return };
        let active = Some(guard.map_or(selected, |guard| self.s.m.bin(self.cur, Bin::And, selected, guard)));

        let (tag, fields) = match site {
            0x0684 => (0, [read(site, 9), read(site, 10), write(site, 40)]),
            0x0704 => (0, [write(site, 32), read(0x0700, 31), at(0x0700).and_then(|compare| compare.read(Reg::S(59)))]),
            // Tap coordinates from the image address operands. The color
            // records have the same site and a distinct tag in the same lane.
            0x0a0c => (0, [read(site, 9), read(site, 10), read(0x0a50, 34)]),
            0x0c48 => (0, [read(site, 41), read(site, 42), write(site, 47)]),
            0x0f94 => (0, [read(0x0e04, 41), read(0x0e04, 42), write(site, 43)]),
            0x0fac => (1, [write(site, 44), write(site, 45), write(site, 46)]),
            0x1000 => (2, [read(site, 43), write(site, 34), read(site, 34)]),
            0x1068 => (3, [read(site, 34), read(0x1080, 38), read(0x107c, 37)]),
            _ => return,
        };
        if let [Some(a), Some(b), Some(c)] = fields.map(|value| self.i32_of(value?).ok()) {
            let tag = self.s.m.i32(tag);
            self.trace_shadow_words(site, tag, [x, y, a, b, c], active);
        }
        let other = match site {
            0x0a0c => [36, 37, 38].map(|reg| write(site, reg)),
            0x1068 => [read(0x1084, 36), read(site, 34), read(0x1064, 13)],
            _ => return,
        };
        if let [Some(a), Some(b), Some(c)] = other.map(|value| self.i32_of(value?).ok()) {
            let tag = self.s.m.i32(1);
            self.trace_shadow_words(site, tag, [x, y, a, b, c], active);
        }
    }

    pub(super) fn trace_reflection_budget(&mut self, origin: [u32; 2], inst: &Inst, block: usize, index: usize) {
        let site = inst.machine.offset;
        let (reg, assigned) = match site {
            0x03c8 => (Reg::V(4), true),
            0x0990 => (Reg::V(12), false),
            0x09a8 => (Reg::S(7), true),
            0x09d0 | 0x09e8 | 0x0a00 => (Reg::V(20), true),
            0x0a4c => (Reg::V(20), false),
            0x0b4c => (Reg::V(1), false),
            0x0ba8 => (Reg::V(4), false),
            _ => return,
        };
        let value = if assigned { inst.write(reg) } else { inst.read(reg) };
        let program = self.x.p;
        let at = |site| program.blocks.iter().flat_map(|block| &block.insts).find(|inst| inst.machine.offset == site);
        let x = at(0x0194).and_then(|a| a.write(Reg::V(2)));
        let y = at(0x0198).and_then(|a| a.write(Reg::V(3)));
        let words = [x, y, value].map(|value| self.i32_of(value?).ok());
        let [Some(x), Some(y), Some(value)] = words else { return };
        let Some(selected) = self.gather_trace_pixels(origin.map(|n| n / 2), [x, y], 16) else { return };
        let Ok(guard) = self.guard(block, index) else { return };
        let active = Some(guard.map_or(selected, |guard| self.s.m.bin(self.cur, Bin::And, selected, guard)));
        let zero = self.s.m.i32(0);
        self.trace_shadow_checkpoint_words(inst, [x, y, value, zero, zero], active);
    }

    pub(super) fn trace_temporal_history(&mut self, origin: [u32; 2], inst: &Inst, block: usize, index: usize) {
        let site = inst.machine.offset;
        let read = |reg| inst.read(Reg::V(reg));
        let write = |reg| inst.write(Reg::V(reg));
        let program = self.x.p;
        let at = |site| program.blocks.iter().flat_map(|block| &block.insts).find(|inst| inst.machine.offset == site);
        let read_at = |site, reg| at(site)?.read(Reg::V(reg));
        let write_at = |site, reg| at(site)?.write(Reg::V(reg));
        let fields = match site {
            // Current radiance load and its address.
            0x034c => [read(14), read(13), None],
            0x0390 => [read(15), read(16), None],
            // Reprojected address and its signed validity coordinates.
            0x1834 => [read(19), read(20), read_at(0x183c, 29)],
            0x1894 => [write(29), read(19), read(20)],
            0x18dc => [write(23), read(19), read(20)],
            0x19a4 => [write(25), read_at(0x199c, 0), read_at(0x1994, 23)],
            0x19b4 => [write(32), read(25), read_at(0x19bc, 28)],
            0x19d0 => [write(33), write(34), write(35)],
            // Record the eligibility before the branch changes EXEC.
            0x1b50 => [read_at(0x1b54, 32), write_at(0x1b4c, 1), None],
            // A setting can bypass blending even with eligible history.
            0x1b90 => [inst.write(Reg::S(4)), None, None],
            0x1c84 => [write(7), read(21), write_at(0x1c3c, 1)],
            0x1d70 => [write_at(0x1d6c, 15), write(13), write_at(0x1d68, 14)],
            0x1e28 => [write_at(0x1e20, 10), write_at(0x1e24, 11), write(12)],
            0x1ee4 => [read(10), read(11), read(13)],
            _ => return,
        };
        let x = write_at(0x0114, 2);
        let y = write_at(0x011c, 3);
        let [Some(x), Some(y)] = [x, y].map(|value| self.i32_of(value?).ok()) else { return };
        let Some(selected) = self.gather_trace_pixels(origin.map(|n| n & !1), [x, y], 16) else { return };
        let Ok(guard) = self.guard(block, index) else { return };
        let active = Some(guard.map_or(selected, |guard| self.s.m.bin(self.cur, Bin::And, selected, guard)));
        let zero = self.s.m.i32(0);
        let [a, b, c] = fields.map(|value| self.i32_of(value?).ok());
        let (b, c) = match site {
            0x1b90 => (Some(zero), Some(zero)),
            0x034c | 0x0390 | 0x1b50 => (b, Some(zero)),
            _ => (b, c),
        };
        if let (Some(a), Some(b), Some(c)) = (a, b, c) {
            self.trace_shadow_words(site, zero, [x, y, a, b, c], active);
        }

        let details = match site {
            0x034c | 0x0390 => [15, 16, 17].map(write),
            0x1834 => [25, 26, 27].map(write),
            0x19b4 => [read_at(0x19ac, 1), read_at(0x19ac, 33), read_at(0x1974, 29)],
            _ => return,
        };
        if let [Some(a), Some(b), Some(c)] = details.map(|value| self.i32_of(value?).ok()) {
            let tag = self.s.m.i32(1);
            self.trace_shadow_words(site, tag, [x, y, a, b, c], active);
        }
    }

    pub(super) fn trace_taa_history(&mut self, origin: [u32; 2], inst: &Inst, block: usize, index: usize) {
        let site = inst.machine.offset;
        let read = |reg| inst.read(Reg::V(reg));
        let write = |reg| inst.write(Reg::V(reg));
        let program = self.x.p;
        let at = |site| program.blocks.iter().flat_map(|block| &block.insts).find(|inst| inst.machine.offset == site);
        let write_at = |site, reg| at(site)?.write(Reg::V(reg));
        let mut color = None;
        let [a, b, c] = match site {
            0x0914 => [write_at(0x0910, 70), write(71), None],
            0x0bac => [write_at(0x0ba0, 1), write(16), None],
            0x0d50 | 0x0d70 | 0x0d90 | 0x0db0 | 0x0dd0 => {
                let [u, v] = match site {
                    0x0d50 => [38, 37],
                    0x0d70 => [36, 47],
                    0x0d90 => [38, 47],
                    0x0db0 => [46, 47],
                    _ => [38, 48],
                };
                color = Some([30, 31, 32].map(write));
                [read(u), read(v), write(33)]
            }
            0x0e10 => {
                color = Some([write_at(0x0e04, 30), write_at(0x0e08, 31), write_at(0x0e0c, 32)]);
                [write(33), read(43), read(34)]
            }
            0x1358 => [read(42), read(43), write(47)],
            0x1628 => [write(11), read(7), read(0)],
            0x16e0 => {
                color = Some([write_at(0x16c8, 20), write_at(0x16b0, 23), write_at(0x16c0, 21)]);
                [write(7), read(38), write_at(0x16d0, 7)]
            }
            0x16f4 => [write_at(0x16ec, 20), write_at(0x16f0, 23), write(21)],
            0x1b74 => {
                color = Some([7, 8, 9].map(read));
                [read(10), None, None]
            }
            _ => return,
        };
        let coords = [write_at(0x00a0, 2), write_at(0x0044, 3)];
        let [Some(x), Some(y)] = coords.map(|value| self.i32_of(value?).ok()) else { return };
        let [ox, oy] = origin.map(|v| self.s.m.i32(v));
        let width = self.s.m.i32(96);
        let height = self.s.m.i32(128);
        let dx = self.s.m.bin(self.cur, Bin::Sub, x, ox);
        let dy = self.s.m.bin(self.cur, Bin::Sub, y, oy);
        let in_x = self.s.m.cmp(self.cur, pred::IULT, dx, width);
        let in_y = self.s.m.cmp(self.cur, pred::IULT, dy, height);
        let inside = self.s.m.bin(self.cur, Bin::And, in_x, in_y);
        let Ok(guard) = self.guard(block, index) else { return };
        let active = Some(guard.map_or(inside, |guard| self.s.m.bin(self.cur, Bin::And, inside, guard)));
        let zero = self.s.m.i32(0);
        let [a, b, c] = [a, b, c].map(|value| value.map_or(Some(zero), |value| self.i32_of(value).ok()));
        if let [Some(a), Some(b), Some(c)] = [a, b, c] {
            self.trace_shadow_words(site, zero, [x, y, a, b, c], active);
        }
        if let Some(words) = color
            && let [Some(r), Some(g), Some(b)] = words.map(|value| self.i32_of(value?).ok())
        {
            let tag = self.s.m.i32(1);
            self.trace_shadow_words(site, tag, [x, y, r, g, b], active);
        }
        if site == 0x16e0 {
            let bounded = [write_at(0x16cc, 41), write_at(0x16d4, 40), write_at(0x16c4, 39)];
            if let [Some(a), Some(b), Some(c)] = bounded.map(|value| self.i32_of(value?).ok()) {
                let tag = self.s.m.i32(2);
                self.trace_shadow_words(site, tag, [x, y, a, b, c], active);
            }
        }
    }

    fn gather_trace_pixels(&mut self, origin: [u32; 2], [x, y]: [V; 2], width: u32) -> Option<V> {
        let [ox, oy] = origin.map(|v| self.s.m.i32(v));
        let limit = self.s.m.i32(width);
        let c = self.cur;
        let dx = self.s.m.bin(c, Bin::Sub, x, ox);
        let dy = self.s.m.bin(c, Bin::Sub, y, oy);
        let in_x = self.s.m.cmp(c, pred::IULT, dx, limit);
        let in_y = self.s.m.cmp(c, pred::IULT, dy, limit);
        let inside = self.s.m.bin(c, Bin::And, in_x, in_y);
        // Candidate loops can emit several records per pixel. Keep those
        // records in the smaller patch and leave room for the output trace.
        if width < 32 {
            return Some(inside);
        }
        let Val::I32(group) = self.compute_id("groupId.i32", 94, 0) else { return None };
        let zero = self.s.m.i32(0);
        let first = self.s.m.cmp(c, pred::EQ, group, zero);
        Some(self.s.m.bin(c, Bin::Or, inside, first))
    }

    fn trace_gather_lighting_inputs(&mut self, [x, y]: [V; 2], selected: V) {
        // These values dominate the packed store. Read their SSA values here
        // so the coordinates and light samples come from the same active lane.
        let checkpoints = [
            (0x2b18, [(0x2b18, 21), (0x2b1c, 39), (0x2b20, 40)]), // accumulated light
            (0x2b1c, [(0x2b18, 16), (0x2b1c, 17), (0x2b20, 18)]), // material factors
            (0x2b2c, [(0x2b2c, 3), (0x2b30, 12), (0x2b34, 13)]), // weighted light
            (0x2b3c, [(0x2b3c, 15), (0x2b48, 16), (0x2b54, 17)]), // scaled light before packing
        ];
        let tag = self.s.m.i32(u32::MAX);
        for (site, operands) in checkpoints {
            let words = operands.map(|(offset, reg)| {
                let value = self.x.p.blocks.iter().flat_map(|block| &block.insts)
                    .find(|inst| inst.machine.offset == offset)?.read(Reg::V(reg))?;
                self.i32_of(value).ok()
            });
            if let [Some(r), Some(g), Some(b)] = words {
                self.trace_shadow_words(site, tag, [x, y, r, g, b], Some(selected));
            }
        }
    }

    fn gather_trace_lane(&mut self, origin: [u32; 2], b: usize, i: usize) -> Option<([V; 2], V)> {
        self.gather_trace_lane_in(origin, b, i, 32)
    }

    fn gather_trace_lane_in(&mut self, origin: [u32; 2], b: usize, i: usize, width: u32) -> Option<([V; 2], V)> {
        let store = self.x.p.blocks.iter().flat_map(|block| &block.insts)
            .find(|inst| inst.machine.offset == 0x2bcc)?;
        // The final store keeps the scene coordinates assigned before these branches.
        let [x, y] = [store.read(Reg::V(0))?, store.read(Reg::V(1))?];
        let (x, y) = (self.i32_of(x).ok()?, self.i32_of(y).ok()?);
        let selected = self.gather_trace_pixels(origin, [x, y], width)?;
        let guard = self.guard(b, i).ok()?;
        let active = guard.map_or(selected, |guard| self.s.m.bin(self.cur, Bin::And, selected, guard));
        Some(([x, y], active))
    }

    pub(super) fn trace_gather_base(&mut self, origin: [u32; 2], inst: &Inst, b: usize, i: usize) {
        let offset = inst.machine.offset;
        let Some(([x, y], active)) = self.gather_trace_lane(origin, b, i) else { return };
        let program = self.x.p;
        let find = |offset| program.blocks[b].insts.iter().find(|inst| inst.machine.offset == offset);
        let sites = [offset - 8, offset - 4, offset];
        let inputs = match offset {
            0x2578 => [39, 40, 41],
            0x26c8 => [21, 39, 40],
            0x2948 => [22, 20, 19],
            _ => return,
        };
        let Some(scale) = find(sites[0]).and_then(|op| op.read(Reg::S(2)))
            .and_then(|value| self.i32_of(value).ok()) else { return };
        for (site, regs, after) in [(sites[0], inputs, false), (sites[2], [21, 39, 40], true)] {
            let words = std::array::from_fn(|channel| {
                let op = find(sites[channel])?;
                let reg = Reg::V(regs[channel]);
                let value = if after { op.write(reg) } else { op.read(reg) }?;
                self.i32_of(value).ok()
            });
            if let [Some(r), Some(g), Some(b)] = words {
                self.trace_shadow_words(site, scale, [x, y, r, g, b], Some(active));
            }
        }
    }

    pub(super) fn trace_gather_contribution(&mut self, origin: [u32; 2], inst: &Inst, b: usize, i: usize) {
        let offset = inst.machine.offset;
        let program = self.x.p;
        let find = |offset| program.blocks.iter().flat_map(|block| &block.insts)
            .find(|inst| inst.machine.offset == offset);
        let Some(([x, y], active)) = self.gather_trace_lane(origin, b, i) else { return };
        if offset == 0x2a48 {
            let sample = [41, 42, 43].map(|reg| self.i32_of(inst.write(Reg::V(reg))?).ok());
            if let [Some(r), Some(g), Some(b)] = sample {
                self.trace_shadow_checkpoint_words(inst, [x, y, r, g, b], Some(active));
            }
            return;
        }

        let (term, weight) = if offset == 0x29ac {
            ([Reg::S(16), Reg::S(17), Reg::S(18)], Reg::V(22))
        } else {
            ([Reg::V(19), Reg::V(22), Reg::V(3)], Reg::V(20))
        };
        let sites = [offset - 8, offset - 4, offset];
        let rgb = [Reg::V(21), Reg::V(39), Reg::V(40)];
        let first = find(sites[0]);
        let Some(weight) = first.and_then(|inst| inst.read(weight)).and_then(|value| self.i32_of(value).ok()) else { return };
        let tag = self.s.m.i32(u32::MAX);
        for (site, regs, after, tag) in [(sites[0], rgb, false, tag), (sites[1], term, false, weight), (sites[2], rgb, true, tag)] {
            let words = std::array::from_fn(|channel| {
                let inst = find(sites[channel])?;
                let value = if after { inst.write(regs[channel]) } else { inst.read(regs[channel]) }?;
                self.i32_of(value).ok()
            });
            if let [Some(r), Some(g), Some(b)] = words {
                self.trace_shadow_words(site, tag, [x, y, r, g, b], Some(active));
            }
        }
    }

    pub(super) fn trace_gather_probe(&mut self, origin: [u32; 2], inst: &Inst, b: usize, i: usize) {
        let Some(([x, y], active)) = self.gather_trace_lane(origin, b, i) else { return };
        let offset = inst.machine.offset;
        if offset == 0x26a0 {
            let program = self.x.p;
            let operands = [(0x2698, 21), (0x269c, 39), (0x26a0, 40)];
            let words = operands.map(|(offset, reg)| {
                let value = program.blocks[b].insts.iter().find(|op| op.machine.offset == offset)?
                    .read(Reg::V(reg))?;
                self.i32_of(value).ok()
            });
            if let [Some(r), Some(g), Some(b)] = words {
                self.trace_shadow_checkpoint_words(inst, [x, y, r, g, b], Some(active));
            }
            // Preserve each basis value from its first use, before the
            // projection reuses its registers for the accumulated RGB.
            let basis = [
                [(0x25b4, 47), (0x25cc, 44), (0x25d4, 21)],
                [(0x25f8, 39), (0x2618, 42), (0x263c, 45)],
                [(0x2630, 41), (0x265c, 40), (0x2680, 43)],
            ];
            let tag = self.s.m.i32(u32::MAX);
            for (group, operands) in basis.into_iter().enumerate() {
                let words = operands.map(|(offset, reg)| {
                    let value = program.blocks[b].insts.iter().find(|op| op.machine.offset == offset)?
                        .read(Reg::V(reg))?;
                    self.i32_of(value).ok()
                });
                if let [Some(a), Some(b), Some(c)] = words {
                    self.trace_shadow_words(offset + 1 + group, tag, [x, y, a, b, c], Some(active));
                }
            }
            return;
        }

        self.trace_gather_record(inst, [x, y], active, 33);
    }

    fn trace_gather_record(&mut self, inst: &Inst, [x, y]: [V; 2], active: V, index_reg: u8) {
        let Some(index) = inst.read(Reg::V(index_reg)).and_then(|value| self.i32_of(value).ok()) else { return };
        let offset = inst.machine.offset;
        let Fields::Buffer { data: Some(Operand::Vector { reg, dwords }), .. } = inst.fields else { return };
        let zero = self.s.m.i32(0);
        let mut words = [zero; 4];
        for (r, slot) in (reg..).zip(words.iter_mut()).take(usize::from(dwords)) {
            let Some(word) = inst.write(Reg::V(r)).and_then(|value| self.i32_of(value).ok()) else { return };
            *slot = word;
        }
        let [a, b, c, d] = words;
        self.trace_shadow_words(offset, index, [x, y, a, b, c], Some(active));
        if dwords == 4 {
            self.trace_shadow_words(offset | 0x8000_0000, index, [x, y, d, zero, zero], Some(active));
        }
    }

    pub(super) fn trace_gather_selection(&mut self, origin: [u32; 2], inst: &Inst, b: usize, i: usize) {
        let Some(([x, y], active)) = self.gather_trace_lane_in(origin, b, i, 16) else { return };
        let site = inst.machine.offset;
        match site {
            0x12c4 | 0x167c | 0x19f4 => {
                let index = match site { 0x12c4 => 47, 0x167c => 48, _ => 43 };
                self.trace_gather_record(inst, [x, y], active, index);
                return;
            }
            _ => {}
        }

        // Each candidate may update either of two winners. Log the comparison
        // operands as well as the before, candidate, and after indices.
        let (winner, candidate, scores) = match site {
            0x145c => (33, 47, Some((0x1454, [48, 38]))),
            0x154c => (34, 47, Some((0x1540, [49, 50]))),
            0x1814 => (33, 48, Some((0x180c, [49, 38]))),
            0x1904 => (34, 48, Some((0x18f8, [50, 51]))),
            0x1b8c => (33, 43, Some((0x1b84, [44, 38]))),
            0x1c7c => (34, 43, Some((0x1c70, [45, 46]))),
            0x1f0c => (33, 34, None),
            _ => return,
        };
        let indices = [inst.read(Reg::V(winner)), inst.read(Reg::V(candidate)), inst.write(Reg::V(winner))]
            .map(|value| self.i32_of(value?).ok());
        let [Some(old), Some(next), Some(chosen)] = indices else { return };
        self.trace_shadow_checkpoint_words(inst, [x, y, old, next, chosen], Some(active));

        let Some((comparison, regs)) = scores else { return };
        let Some(compare) = self.x.p.blocks[b].insts.iter().find(|inst| inst.machine.offset == comparison) else { return };
        let [Some(a), Some(b)] = regs.map(|reg| self.i32_of(compare.read(Reg::V(reg))?).ok()) else { return };
        self.trace_shadow_words(comparison, next, [x, y, a, b, chosen], Some(active));
    }
}
