//! Per-pixel diagnostics for the deferred handset material.
use super::*;
use crate::emit::PhoneEmissiveProbe;

#[derive(Default)]
pub(super) struct Capture {
    rgb: [Option<V>; 3],
    gain: Option<V>,
    before_facing: [Option<V>; 3],
    late_first: [Option<V>; 3],
    instance_row: Option<V>,
}

impl Lower<'_> {
    pub(super) fn probe_phone_inputs(&mut self, inst: &Inst) {
        let phone_probe = self.x.mac.phone_emissive_probe;
        if self.s.pixel && phone_probe != PhoneEmissiveProbe::Off {
            let name = inst.name();
            match (phone_probe, inst.machine.offset, name) {
                (PhoneEmissiveProbe::Sample, 0x888, "image_sample") => {
                    // The three display texture channels before any material multipliers.
                    self.phone_emissive_capture.rgb = [47, 48, 49].map(|reg| {
                        inst.write(Reg::V(reg)).and_then(|value| self.float_of(value).ok())
                    });
                }
                (PhoneEmissiveProbe::VertexTint, 0x8a8, "v_mul_legacy_f32") => {
                    self.phone_emissive_capture.rgb[0] = inst.read(Reg::V(40)).and_then(|value| self.float_of(value).ok());
                }
                (PhoneEmissiveProbe::VertexTint, 0x8ac, "v_mul_legacy_f32") => {
                    self.phone_emissive_capture.rgb[1] = inst.read(Reg::V(43)).and_then(|value| self.float_of(value).ok());
                }
                (PhoneEmissiveProbe::VertexTint, 0x8b0, "v_mul_legacy_f32") => {
                    self.phone_emissive_capture.rgb[2] = inst.read(Reg::V(50)).and_then(|value| self.float_of(value).ok());
                }
                (PhoneEmissiveProbe::Facing, _, "v_mul_legacy_f32") => {
                    self.probe_phone_facing(inst);
                    if inst.machine.offset == 0x8e4 {
                        self.phone_emissive_capture.gain = inst.read(Reg::V(21)).and_then(|value| self.float_of(value).ok());
                    }
                }
                (mode, 0x1224, "v_fmac_f32") if mode.writes_base_color() => {
                    self.phone_emissive_capture.gain = inst.write(Reg::V(32)).and_then(|v| self.float_of(v).ok());
                }
                (PhoneEmissiveProbe::LateTerms | PhoneEmissiveProbe::LateTermsWholeTarget, _, "v_mul_legacy_f32") => {
                    self.probe_phone_late_terms(inst);
                }
                (PhoneEmissiveProbe::LateInputs, _, _) => self.probe_phone_late_inputs(inst, name),
                (_, 0x8e4, "v_mul_legacy_f32") => {
                    self.phone_emissive_capture.gain = inst.read(Reg::V(21)).and_then(|value| self.float_of(value).ok());
                }
                _ => {}
            }
        }
    }

    fn probe_phone_facing(&mut self, inst: &Inst) {
        // At these reads, no instruction has changed the emissive channels
        // since the optional view-angle attenuation at 0x910–0x918.
        let (channel, value, before) = match inst.machine.offset {
            0x8e8 => (0, inst.write(Reg::V(48)), true),
            0x8e4 => (1, inst.write(Reg::V(47)), true),
            0x8ec => (2, inst.write(Reg::V(43)), true),
            0xd58 => (0, inst.read(Reg::V(48)), false),
            0xd5c => (1, inst.read(Reg::V(47)), false),
            0xd30 => (2, inst.read(Reg::V(43)), false),
            _ => return,
        };
        let Some(value) = value.and_then(|word| self.float_of(word).ok()) else { return };
        if before {
            self.phone_emissive_capture.before_facing[channel] = Some(value);
        } else if let Some(before) = self.phone_emissive_capture.before_facing[channel] {
            let c = self.cur;
            let epsilon = self.s.m.f32(0.000001f32.to_bits());
            let one = self.s.m.f32(1f32.to_bits());
            let zero = self.s.m.f32(0);
            let valid = self.s.m.cmp(c, pred::OGT, before, epsilon);
            let denominator = self.s.m.select(c, valid, before, one);
            let ratio = self.s.m.bin(c, Bin::SDiv, value, denominator);
            self.phone_emissive_capture.rgb[channel] = Some(self.s.m.select(c, valid, ratio, zero));
        }
    }

    fn probe_phone_late_terms(&mut self, inst: &Inst) {
        let (channel, register, first) = match inst.machine.offset {
            0xd58 => (0, 32, true),
            0xd5c => (1, 31, true),
            0xd30 => (2, 30, true),
            0xe30 => (0, 44, false),
            0xe40 => (1, 45, false),
            0xe14 => (2, 46, false),
            _ => return,
        };
        let Some(term) = inst.read(Reg::V(register)).and_then(|v| self.float_of(v).ok()) else { return };
        if first {
            self.phone_emissive_capture.late_first[channel] = Some(term);
        } else if let Some(first) = self.phone_emissive_capture.late_first[channel] {
            self.phone_emissive_capture.rgb[channel] = Some(self.s.m.bin(self.cur, Bin::Mul, first, term));
        }
    }

    fn probe_phone_late_inputs(&mut self, inst: &Inst, name: &str) {
        // Split the per-instance intensity and the two red-channel terms.
        let (channel, value) = match (inst.machine.offset, name) {
            (0xd4, "buffer_load_dword") => {
                self.phone_emissive_capture.instance_row = inst.read(Reg::V(6)).and_then(|v| self.i32_of(v).ok());
                (0, inst.write(Reg::V(5)))
            }
            (0xd58, "v_mul_legacy_f32") => (1, inst.read(Reg::V(32))),
            (0xe30, "v_mul_legacy_f32") => (2, inst.read(Reg::V(44))),
            _ => return,
        };
        self.phone_emissive_capture.rgb[channel] = value.and_then(|v| self.float_of(v).ok());
    }

    fn encode_phone_term(&mut self, value: V) -> V {
        // Log scale keeps both a near-zero mask and pre-exposure HDR readable in RGBA8.
        let c = self.cur;
        let floor = self.s.m.f32((1.0f32 / 1_048_576.0).to_bits());
        let above = self.s.m.cmp(c, pred::OGT, value, floor);
        let positive = self.s.m.select(c, above, value, floor);
        let log = self.unary(23, positive);
        let bias = self.s.m.f32(20.0f32.to_bits());
        let scale = self.s.m.f32((1.0f32 / 36.0).to_bits());
        let shifted = self.s.m.bin(c, Bin::Add, log, bias);
        self.s.m.bin(c, Bin::Mul, shifted, scale)
    }

    fn phone_probe_patch(&mut self) -> Result<V, Why> {
        let c = self.cur;
        let mut inside = self.s.m.bool(true);
        // Match the 32 by 32 readback patch at the native 1066 by 600 resolution.
        for (axis, start) in [(0, 648.0f32), (1, 258.0f32)] {
            let position = self.phone_probe_position(axis)?;
            let begin = self.s.m.f32(start.to_bits());
            let end = self.s.m.f32((start + 32.0).to_bits());
            let at_or_after = self.s.m.cmp(c, pred::OGE, position, begin);
            let before = self.s.m.cmp(c, pred::OLT, position, end);
            let in_axis = self.s.m.bin(c, Bin::And, at_or_after, before);
            inside = self.s.m.bin(c, Bin::And, inside, in_axis);
        }
        Ok(inside)
    }

    fn phone_probe_position(&mut self, axis: u8) -> Result<V, Why> {
        let Val::I32(position) = self.input(Input::Position(axis)) else {
            return Err("handset probe needs the pixel position");
        };
        Ok(self.as_float(position))
    }

    fn phone_probe_instance_words(&mut self, gain: V, channels: &mut [V; 4]) -> Result<(), Why> {
        let row = self.phone_emissive_capture.instance_row.ok_or("handset instance row was not lowered")?;
        let c = self.cur;
        let x = self.phone_probe_position(0)?;
        let gain = self.as_int(gain);
        let [before_649, before_650, before_651, before_652] = [649.0f32, 650.0, 651.0, 652.0].map(|edge| {
            let edge = self.s.m.f32(edge.to_bits());
            self.s.m.cmp(c, pred::OLT, x, edge)
        });
        // The first four columns carry the exact instance index and gain bits.
        // Each column stores one 16-bit half as four nibbles, low to high.
        let word = self.s.m.select(c, before_650, row, gain);
        let low = self.s.m.select(c, before_650, before_649, before_651);
        let zero = self.s.m.i32(0);
        let sixteen = self.s.m.i32(16);
        let shift = self.s.m.select(c, low, zero, sixteen);
        let half = self.s.m.bin(c, Bin::LShr, word, shift);
        let mask = self.s.m.i32(15);
        let scale = self.s.m.f32((1.0f32 / 15.0).to_bits());
        for (channel, shift) in channels.iter_mut().zip([0, 4, 8, 12]) {
            let shift = self.s.m.i32(shift);
            let bits = self.s.m.bin(c, Bin::LShr, half, shift);
            let nibble = self.s.m.bin(c, Bin::And, bits, mask);
            let digit = self.s.m.cast(c, Cast::UiToFp, nibble, self.s.t.f32);
            let encoded = self.s.m.bin(c, Bin::Mul, digit, scale);
            *channel = self.s.m.select(c, before_652, encoded, *channel);
        }
        Ok(())
    }

    pub(super) fn phone_probe_export(&mut self, export: &Export) -> Result<Option<[V; 4]>, Why> {
        let mode = self.x.mac.phone_emissive_probe;
        let late = mode.writes_base_color();
        if !self.s.pixel || mode == PhoneEmissiveProbe::Off
            || export.target != Target::Color(if late { 0 } else { 5 })
        {
            return Ok(None);
        }
        let [Some(red), Some(green), Some(blue)] = self.phone_emissive_capture.rgb else {
            return Err("handset probe color was not lowered");
        };
        let gain = self.phone_emissive_capture.gain.ok_or("handset gain site was not lowered")?;
        if late {
            let [encoded_red, green, blue, luminance] = [red, green, blue, gain].map(|v| self.encode_phone_term(v));
            // Reserve low alpha for ordinary base-color data in the readback.
            let scale = self.s.m.f32(0.75f32.to_bits());
            let bias = self.s.m.f32(0.25f32.to_bits());
            let scaled = self.s.m.bin(self.cur, Bin::Mul, luminance, scale);
            let marked = self.s.m.bin(self.cur, Bin::Add, scaled, bias);
            if mode == PhoneEmissiveProbe::LateTermsWholeTarget {
                return Ok(Some([encoded_red, green, blue, marked]));
            }
            let inside = self.phone_probe_patch()?;
            let mut channels = [encoded_red, green, blue, marked];
            if mode == PhoneEmissiveProbe::LateInputs {
                self.phone_probe_instance_words(red, &mut channels)?;
            }
            for (channel, original) in channels.iter_mut().zip(export.values) {
                if let Some(original) = original {
                    let original = self.float_of(original)?;
                    *channel = self.s.m.select(self.cur, inside, *channel, original);
                }
            }
            return Ok(Some(channels));
        }
        Ok(Some([red, green, blue, gain]))
    }
}
