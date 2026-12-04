//! Trace screen-probe ray inputs and the radiance atlas.

use super::{Bin, Inst, Lower, Reg, V, Val, pred};

impl Lower<'_> {
    fn injection_sample(&mut self) -> Option<(V, V)> {
        let Val::I32(probe) = self.compute_id("groupId.i32", 94, 0) else { return None };
        let Val::I32(x) = self.compute_id("threadIdInGroup.i32", 95, 0) else { return None };
        let Val::I32(y) = self.compute_id("threadIdInGroup.i32", 95, 1) else { return None };
        let local = self.s.m.bin(self.cur, Bin::Or, x, y);
        let zero = self.s.m.i32(0);
        Some((probe, self.s.m.cmp(self.cur, pred::EQ, local, zero)))
    }

    fn injection_weight(&mut self, inst: &Inst, b: usize) -> Option<[V; 4]> {
        let weight = self.i32_of(inst.read(Reg::V(18))?).ok()?;
        // Read the accumulated values before the normalization overwrites them.
        let sum = [(0x2038, 17), (0x203c, 16), (0x2040, 15)].map(|(site, reg)| {
            let op = self.x.p.blocks[b].insts.iter().find(|op| op.machine.offset == site)?;
            self.i32_of(op.read(Reg::V(reg))?).ok()
        });
        let [Some(r), Some(g), Some(b)] = sum else { return None };
        Some([weight, r, g, b])
    }

    pub(super) fn trace_injection_input(&mut self, inst: &Inst, b: usize, i: usize) {
        enum Input { Ray { index: u8, result: u8 }, SharedCount, Weight, PackedRgb }
        let source = match inst.machine.offset {
            0x01c8 => Input::Ray { index: 14, result: 14 },
            0x05dc => Input::Ray { index: 25, result: 24 },
            0x061c => Input::Ray { index: 25, result: 19 },
            0x0794 | 0x07dc => Input::Ray { index: 26, result: 28 },
            0x1974 => Input::SharedCount,
            0x2030 => Input::Weight,
            0x2090 => Input::PackedRgb,
            _ => return,
        };
        let Some((probe, selected)) = self.injection_sample() else { return };
        let Ok(guard) = self.guard(b, i) else { return };
        let active = guard.map_or(selected, |g| self.s.m.bin(self.cur, Bin::And, selected, g));
        let zero = self.s.m.i32(0);
        let payload = match source {
            Input::Ray { index, result } => {
                let Some(index) = inst.read(Reg::V(index)).and_then(|value| self.i32_of(value).ok()) else { return };
                let Some(word) = inst.write(Reg::V(result)).and_then(|value| self.i32_of(value).ok()) else { return };
                [index, word, zero, zero, zero]
            }
            Input::SharedCount => {
                let Some(count) = inst.write(Reg::V(15)).and_then(|value| self.i32_of(value).ok()) else { return };
                [count, zero, zero, zero, zero]
            }
            Input::Weight => {
                let Some([weight, r, g, b]) = self.injection_weight(inst, b) else { return };
                [weight, r, g, b, zero]
            }
            Input::PackedRgb => {
                let rgb = [(0x2090, 11), (0x209c, 12), (0x20a8, 13)].map(|(site, reg)| {
                    let op = self.x.p.blocks[b].insts.iter().find(|op| op.machine.offset == site)?;
                    self.i32_of(op.read(Reg::V(reg))?).ok()
                });
                let [Some(r), Some(g), Some(b)] = rgb else { return };
                [r, g, b, zero, zero]
            }
        };
        self.trace_shadow_words(inst.machine.offset, probe, payload, Some(active));
    }

    pub(super) fn trace_injection_tile(&mut self, inst: &Inst, b: usize, i: usize, residue: u32) {
        let site = inst.machine.offset;
        if !matches!(site, 0x11dc | 0x11e4 | 0x1b08 | 0x2030) {
            return;
        }
        let Some(words) = self.injection_tile_words(inst, b) else { return };
        let Val::I32(probe) = self.compute_id("groupId.i32", 94, 0) else { return };
        let mask = self.s.m.i32(7);
        let residue = self.s.m.i32(residue);
        let class = self.s.m.bin(self.cur, Bin::And, probe, mask);
        let selected = self.s.m.cmp(self.cur, pred::EQ, class, residue);
        let Ok(guard) = self.guard(b, i) else { return };
        let active = guard.map_or(selected, |g| self.s.m.bin(self.cur, Bin::And, selected, g));
        self.trace_shadow_words(site, probe, words, Some(active));
    }

    fn injection_tile_words(&mut self, inst: &Inst, b: usize) -> Option<[V; 5]> {
        let zero = self.s.m.i32(0);
        let words = match inst.machine.offset {
            // Shared radiance is packed as RG and B/distance halves.
            0x11dc => {
                let [Some(address), Some(rg), Some(bd)] = [24, 23, 22]
                    .map(|reg| self.i32_of(inst.read(Reg::V(reg))?).ok()) else { return None };
                [address, rg, bd, zero, zero]
            }
            0x11e4 => {
                let [Some(address), Some(x), Some(y)] = [27, 21, 20]
                    .map(|reg| self.i32_of(inst.read(Reg::V(reg))?).ok()) else { return None };
                let store = self.x.p.blocks[b].insts.iter().find(|op| op.machine.offset == 0x11ec)?;
                let z = self.i32_of(store.read(Reg::V(18))?).ok()?;
                [address, x, y, z, zero]
            }
            // The consumer's world direction and uniform ray-loop bound.
            0x1b08 => {
                let [Some(x), Some(y), Some(z)] = [(0x1afc, 5), (0x1b04, 9), (0x1b08, 25)]
                    .map(|(site, reg)| {
                        let op = self.x.p.blocks[b].insts.iter().find(|op| op.machine.offset == site)?;
                        self.i32_of(op.write(Reg::V(reg))?).ok()
                    }) else { return None };
                let loop_start = self.x.p.blocks.iter().flat_map(|block| &block.insts)
                    .find(|op| op.machine.offset == 0x1a64)?;
                let limit = self.i32_of(loop_start.read(Reg::S(1))?).ok()?;
                [self.injection_tile_texel()?, x, y, z, limit]
            }
            0x2030 => {
                let [weight, r, g, b] = self.injection_weight(inst, b)?;
                [self.injection_tile_texel()?, weight, r, g, b]
            }
            _ => return None,
        };
        Some(words)
    }

    fn injection_tile_texel(&mut self) -> Option<V> {
        let Val::I32(x) = self.compute_id("threadIdInGroup.i32", 95, 0) else { return None };
        let Val::I32(y) = self.compute_id("threadIdInGroup.i32", 95, 1) else { return None };
        let three = self.s.m.i32(3);
        let row = self.s.m.bin(self.cur, Bin::Shl, y, three);
        Some(self.s.m.bin(self.cur, Bin::Or, x, row))
    }

    pub(super) fn trace_injection_store(&mut self, inst: &Inst, [x, y]: [V; 2], rgb: [V; 3]) {
        if !matches!(inst.machine.offset, 0x2120 | 0x213c) {
            return;
        }
        let Some((probe, active)) = self.injection_sample() else { return };
        let [r, g, b] = rgb.map(|word| self.as_int(word));
        self.trace_shadow_words(inst.machine.offset, probe, [x, y, r, g, b], Some(active));
    }
}
