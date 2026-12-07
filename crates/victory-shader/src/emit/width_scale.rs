//! mac (`VICTORY_HAIR_WIDTH_SCALE=<k>`): the strand hair's vertex program's
//! ribbon width multiplied by `k`.
//!
//! `VS_HairStrandGeometry` (`1df91ec81a678fd0`, its text in
//! `~/MIXVI-runs/vishair/hairstrand.vs.txt`) composes the width it offsets a
//! ribbon by out of a half float the draw's third root constant carries in its
//! high half (`0x0084`, `0x02b4`) and three literals, and nothing else:
//!
//! | offset | instruction | literal | what |
//! | --- | --- | --- | --- |
//! | `0x0350` | `v_mul_legacy_f32 v8, lit(0x3b800000), v8` | 1/256 | the draw's half float as a fraction |
//! | `0x0500` | `v_max_f32 v8, lit(0x358637bd), v8` | 1e-6 | the floor |
//! | `0x0510` | `v_min_f32 v8, lit(0x3c23d70a), v8` | 0.01 | the cap |
//!
//! So the rendered width is `min(0.01, max(1e-6, seed * (1/256) * length))`,
//! and rewriting those three literals to `k/256`, `k * 1e-6` and `k * 0.01`
//! is `k` times the rendered width - after the clamp, and without a single
//! instruction added, since the constants are all the console's own code
//! holds. Rounding is the literals' only error: `k/256` is exact for a power
//! of two, and `k * 0.01` and `k * 1e-6` are within an f32 ulp of it.
//!
//! The other `0.01` on this program (`0x0388`, `v_max_f32 v7, lit(...), v7`)
//! floors a segment length, not the width, and is left alone: the pair of
//! mnemonic and literal is what names a site, so a maximum of the floor and a
//! minimum of the cap are the width's, and a maximum of the cap is not.
//!
//! Which program this applies to is the caller's: the host sets
//! [`Options::strand_width_scale`](super::Options) for the one program it
//! names (the strand hair's vertex program, `crate::hair_probe`) and the
//! shader cache keys on the option.

use crate::gfx10::{Fields, Operand};

/// 1/256: the scale from the record's half float to a fraction of the length.
const SEED: u32 = 0x3b80_0000;
/// 1e-6: the floor of the rendered width.
const FLOOR: u32 = 0x3586_37bd;
/// 0.01: the cap of the rendered width.
const CAP: u32 = 0x3c23_d70a;

/// The literal that `name` scales by `k`, as the bits to write in its place:
/// `None` for an instruction that holds no width literal.
fn scaled(name: &str, literal: u32, k: f32) -> Option<u32> {
    let old = match (name, literal) {
        ("v_mul_legacy_f32", SEED) | ("v_max_f32", FLOOR) | ("v_min_f32", CAP) => {
            f32::from_bits(literal)
        }
        _ => return None,
    };
    Some((old * k).to_bits())
}

/// Rewrites the width literals of `code` as `k` times what they were, and
/// says how many it rewrote (0 for a program with none of them, and for a
/// `k` that is not a positive number).
pub(crate) fn apply(code: &mut [u8], k: f32) -> usize {
    if !k.is_finite() || k <= 0.0 {
        return 0;
    }
    let Ok(instructions) = crate::gfx10::decode(code) else {
        return 0;
    };
    let mut rewrote = 0;
    for inst in &instructions {
        let Some(name) = inst.name() else { continue };
        // The operands of a literal source do not depend on the wave size.
        let Fields::Valu(v) = &inst.fields(false) else {
            continue;
        };
        // Every literal operand of the instruction; a VOP2's is its second
        // word, which is also the only word of it past the first that is not
        // an operand field.
        for operand in &v.src {
            let Operand::Literal(literal) = *operand else {
                continue;
            };
            let Some(new) = scaled(name, literal, k) else {
                continue;
            };
            let Some(word) = inst.words.iter().skip(1).position(|&w| w == literal) else {
                continue;
            };
            let at = inst.offset + 4 * (word + 1);
            let Some(bytes) = code.get_mut(at..at + 4) else {
                continue;
            };
            bytes.copy_from_slice(&new.to_le_bytes());
            rewrote += 1;
        }
    }
    rewrote
}
