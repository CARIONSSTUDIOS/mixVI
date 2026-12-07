//! `VICTORY_HAIR_WIDTH_SCALE` (`super::width_scale`): the three literals the
//! strand hair's vertex program composes its ribbon width out of, and the
//! `0.01` that is not one of them.
//!
//! The words are the console's own instructions, in the order
//! `hairstrand.vs.txt` has them. What is checked is which dwords a translation
//! rewrites and to what: `k` times the value, both clamps moved with the
//! scale, so a scaled program's width is `k` times what it was.

use super::width_scale::apply;

/// 1/256: the record's half float as a fraction of the segment length.
const SEED: u32 = 0x3b80_0000;
/// 1e-6: the floor of the rendered width.
const FLOOR: u32 = 0x3586_37bd;
/// 0.01: the cap of the rendered width - and the floor of a segment length,
/// which is the other instruction that carries it.
const CAP: u32 = 0x3c23_d70a;

/// VOP2 `op vdst, src0, vsrc1` with a literal in `src0` (its word dword 1).
const fn vop2_lit(op: u16, vdst: u8, vsrc1: u8, literal: u32) -> [u32; 2] {
    [
        (op as u32) << 25 | (vdst as u32) << 17 | (vsrc1 as u32) << 9 | 255,
        literal,
    ]
}

const S_ENDPGM: u32 = 0xBF81_0000;

/// The vertex program's width path, plus the two instructions that carry the
/// same literals and are not the width's: the segment length's floor
/// (`0x0388`, a maximum of `0.01`) and a minimum of `1e-6`.
fn program() -> Vec<u32> {
    let mut words = vec![
        0xBF80_0000, // s_nop 0
    ];
    words.extend(vop2_lit(0x007, 8, 8, SEED)); // 0x0350 v_mul_legacy_f32 v8, lit(1/256), v8
    words.extend(vop2_lit(0x010, 8, 8, FLOOR)); // 0x0500 v_max_f32 v8, lit(1e-6), v8
    words.extend(vop2_lit(0x00f, 8, 8, CAP)); // 0x0510 v_min_f32 v8, lit(0.01), v8
    words.extend(vop2_lit(0x010, 7, 7, CAP)); // 0x0388 v_max_f32 v7, lit(0.01), v7
    words.extend(vop2_lit(0x00f, 8, 8, FLOOR)); // v_min_f32 v8, lit(1e-6), v8
    words.push(S_ENDPGM);
    words
}

fn bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

fn words(bytes: &[u8]) -> Vec<u32> {
    bytes
        .chunks(4)
        .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

/// The three width literals are scaled, and the two look-alikes are not.
#[test]
fn the_widths_three_literals_are_scaled_and_nothing_else_is() {
    let mut code = bytes(&program());
    assert_eq!(apply(&mut code, 4.0), 3, "three width literals");
    let got = words(&code);
    let scaled = |literal: u32| (f32::from_bits(literal) * 4.0).to_bits();
    // In order: the seed, the floor, the cap, then the segment length's floor
    // and the minimum of the floor, both untouched.
    assert_eq!(
        got[1..3],
        vop2_lit(0x007, 8, 8, scaled(SEED)),
        "the seed's 1/256"
    );
    assert_eq!(
        got[3..5],
        vop2_lit(0x010, 8, 8, scaled(FLOOR)),
        "the floor of the width"
    );
    assert_eq!(got[5..7], vop2_lit(0x00f, 8, 8, scaled(CAP)), "the cap");
    assert_eq!(got[7..9], vop2_lit(0x010, 7, 7, CAP), "the segment's floor");
    assert_eq!(got[9..11], vop2_lit(0x00f, 8, 8, FLOOR), "a min of the floor");
}

/// The literals are what they are read as: 1/256, `1e-6` and `0.01`, the three
/// constants `hairstrand.vs.txt` prints.
#[test]
fn the_literals_are_the_console_s() {
    assert_eq!(f32::from_bits(SEED), 1.0 / 256.0);
    assert_eq!(f32::from_bits(FLOOR), 1e-6);
    assert_eq!(f32::from_bits(CAP), 0.01);
}

/// A scale of one rewrites the same values, so the switch at `1` is the
/// program as it is; a scale that is not a positive number does nothing.
#[test]
fn a_scale_of_one_changes_nothing_and_a_bad_one_changes_nothing() {
    let original = bytes(&program());
    let mut one = original.clone();
    assert_eq!(apply(&mut one, 1.0), 3);
    assert_eq!(one, original, "k = 1 is the console's own program");
    for k in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        let mut code = original.clone();
        assert_eq!(apply(&mut code, k), 0, "k = {k}");
        assert_eq!(code, original, "k = {k}");
    }
}

/// A program without the width path is left alone: the rewrite names an
/// instruction and a literal together, not a number.
#[test]
fn a_program_without_the_width_path_is_untouched() {
    let other = bytes(&[
        0xBF80_0000,                        // s_nop 0
        vop2_lit(0x008, 8, 8, CAP)[0],      // v_mul_f32 v8, lit(0.01), v8
        CAP,
        S_ENDPGM,
    ]);
    let mut code = other.clone();
    assert_eq!(apply(&mut code, 8.0), 0);
    assert_eq!(code, other);
}
