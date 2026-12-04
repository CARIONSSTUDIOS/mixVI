//! Per-pixel diagnostics for the deferred handset material.
use super::*;
use crate::emit::PhoneEmissiveProbe;

#[derive(Default)]
pub(super) struct Capture {
    rgb: [Option<V>; 3],
    gain: Option<V>,
    before_facing: [Option<V>; 3],
}

impl Lower<'_> {
    pub(super) fn probe_phone_inputs(&mut self, inst: &Inst) {
        let name = inst.name();
        let phone_probe = self.x.mac.phone_emissive_probe;
        if self.s.pixel && phone_probe != PhoneEmissiveProbe::Off {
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

    pub(super) fn phone_probe_export(&self, target: Target) -> Result<Option<[V; 4]>, Why> {
        if !self.s.pixel || self.x.mac.phone_emissive_probe == PhoneEmissiveProbe::Off
            || target != Target::Color(5)
        {
            return Ok(None);
        }
        let [Some(red), Some(green), Some(blue)] = self.phone_emissive_capture.rgb else {
            return Err("handset probe color was not lowered");
        };
        let gain = self.phone_emissive_capture.gain.ok_or("handset gain site was not lowered")?;
        Ok(Some([red, green, blue, gain]))
    }
}
