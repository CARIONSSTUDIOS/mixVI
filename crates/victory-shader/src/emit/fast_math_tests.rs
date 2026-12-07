//! The float shortcuts (`lower::fast_math`, `Options::fast_math`, after
//! notmytempo's `FAST_MATH`). A model of the lowering's minimum, maximum
//! and legacy multiply, with the host's choices left open, gives the same
//! bits with and without each shortcut over edge values; the translation
//! tests show where the shortcuts act and that elsewhere the translation is
//! the one without the switch, byte for byte.
//!
//! Each rule of the module is also checked on its own against the console's
//! instruction over every constant it fires on — the exponent field of each
//! a minimum, a maximum, a legacy multiply and the flush decide on — so a
//! verdict on a rule does not rest on the rules around it.

use super::lower::{self, Mac};
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{gfx10, io, ir, resource, structure};

// ---- the model ----

const EXP: u32 = 0x7F80_0000;
const SIGN: u32 = 0x8000_0000;
const MAGNITUDE: u32 = 0x7FFF_FFFF;

/// What the host may do where the lowering leaves it a choice: which of two
/// zeros (or two NaNs) its minimum or maximum gives, and whether it reads
/// denormals as zeros and flushes denormal results.
#[derive(Clone, Copy, Debug)]
struct Host {
    first_of_equal: bool,
    ftz: bool,
}

const HOSTS: [Host; 4] = [
    Host { first_of_equal: true, ftz: false },
    Host { first_of_equal: false, ftz: false },
    Host { first_of_equal: true, ftz: true },
    Host { first_of_equal: false, ftz: true },
];

fn is_nan(x: u32) -> bool {
    x & MAGNITUDE > EXP
}

fn ftz(x: u32) -> u32 {
    if x & EXP == 0 { x & SIGN } else { x }
}

impl Host {
    fn input(self, x: u32) -> f32 {
        f32::from_bits(if self.ftz { ftz(x) } else { x })
    }

    /// DXIL's FMax / FMin: the number where one operand is a NaN, the
    /// larger (smaller); of equal ones (two zeros) either.
    fn max_min(self, max: bool, a: u32, b: u32) -> u32 {
        let (x, y) = (self.input(a), self.input(b));
        let (a, b) = (x.to_bits(), y.to_bits());
        match (is_nan(a), is_nan(b)) {
            (true, true) => {
                if self.first_of_equal { a } else { b }
            }
            (true, false) => b,
            (false, true) => a,
            _ if x == y => {
                if self.first_of_equal { a } else { b }
            }
            _ => {
                if (x > y) == max { a } else { b }
            }
        }
    }

    fn mul(self, a: u32, b: u32) -> u32 {
        let r = (self.input(a) * self.input(b)).to_bits();
        if self.ftz { ftz(r) } else { r }
    }
}

/// `Lower::max_min` as it is without the switch.
fn max_min(h: Host, max: bool, a: u32, b: u32) -> u32 {
    let (a, b) = (ftz(a), ftz(b));
    let r = h.max_min(max, a, b);
    // Both operands are zeros when their or holds nothing but sign bits,
    // which the lowering finds by shifting it left past them.
    if (a | b) << 1 == 0 {
        if max { a & b } else { a | b }
    } else {
        r
    }
}

/// `Lower::med3` as it writes it: the three operands flushed, then
/// `max(min(a,b), min(max(a,b), c))`, and the smallest of them where one is
/// a NaN.
fn med3(h: Host, a: u32, b: u32, c: u32) -> u32 {
    let (lo, hi) = (max_min(h, false, a, b), max_min(h, true, a, b));
    let median = max_min(h, true, lo, max_min(h, false, hi, c));
    let least = max_min(h, false, lo, c);
    if [a, b, c].iter().any(|&x| is_nan(ftz(x))) {
        least
    } else {
        median
    }
}

/// Whether `x` is below `y` in the console's order of them (neither a NaN):
/// the numbers as they are, -0 below +0.
fn below(x: u32, y: u32) -> bool {
    let (p, q) = (f32::from_bits(x), f32::from_bits(y));
    if p == q { x >> 31 > y >> 31 } else { p < q }
}

/// RDNA2's `v_med3_f32`: the middle of three with -0 below +0, and the
/// smallest of them where a NaN is among them.
fn med3_want(a: u32, b: u32, c: u32) -> u32 {
    let v = [ftz(a), ftz(b), ftz(c)];
    let mut rest: Vec<u32> = v.iter().copied().filter(|&x| !is_nan(x)).collect();
    if rest.len() < 3 {
        return match rest.len() {
            0 => 0x7FC0_0000,
            _ => {
                rest.sort_by(|x, y| match (below(*x, *y), below(*y, *x)) {
                    (true, _) => std::cmp::Ordering::Less,
                    (_, true) => std::cmp::Ordering::Greater,
                    _ => std::cmp::Ordering::Equal,
                });
                rest[0]
            }
        };
    }
    rest.sort_by(|x, y| match (below(*x, *y), below(*y, *x)) {
        (true, _) => std::cmp::Ordering::Less,
        (_, true) => std::cmp::Ordering::Greater,
        _ => std::cmp::Ordering::Equal,
    });
    rest[1]
}

/// `Lower::legacy_mul` as it is without the switch.
fn legacy_mul(h: Host, a: u32, b: u32) -> u32 {
    if a & EXP == 0 || b & EXP == 0 { 0 } else { h.mul(a, b) }
}

/// `Lower::max_min_known` where it applies (`constant`: which operand is a
/// known constant, 0 or 1), the way it writes the result.
fn max_min_known(h: Host, max: bool, a: u32, b: u32, constant: Option<usize>) -> Option<u32> {
    if constant.is_none() {
        return (a == b).then(|| {
            let f = ftz(a);
            h.max_min(max, f, f)
        });
    }
    let k = if constant == Some(1) { b } else { a };
    if k & EXP == 0 {
        return None;
    }
    let size = k & MAGNITUDE;
    let beats = (0x0080_0000..=EXP).contains(&size) && (k >> 31 == 0) == max;
    let other = if constant == Some(1) { a } else { b };
    let other = if beats { other } else { ftz(other) };
    Some(if constant == Some(1) { h.max_min(max, other, k) } else { h.max_min(max, k, other) })
}

/// `Lower::legacy_mul_known` where it applies: `constant` as above, `int`
/// whether the other operand is a value converted from an integer.
fn legacy_mul_known(h: Host, a: u32, b: u32, constant: Option<usize>, int: bool) -> Option<u32> {
    let k = constant.map(|c| if c == 1 { b } else { a });
    if k.is_some_and(|k| k & EXP == 0) {
        return Some(0);
    }
    let positive_normal = k.is_some_and(|k| (0x0080_0000..EXP).contains(&k));
    (a == b && constant.is_none() || positive_normal && int).then(|| h.mul(a, b))
}

/// Floats at the edges of the console's float mode: zeros, denormals,
/// the smallest normals, ordinary numbers, the largest, infinities, NaNs.
fn edges() -> Vec<u32> {
    let mut v = vec![
        0x0000_0000, 0x0000_0001, 0x0000_1234, 0x007F_FFFF, 0x0080_0000, 0x0080_0001,
        0x3F00_0000, 0x3F80_0000, 0x4000_0000, 0x3DCC_CCCD, 0x4B80_0000, 0x7F7F_FFFF,
        0x7F80_0000, 0x7FC0_0000, 0x7F80_0001, 0x7FFF_FFFF, 0x1F80_0000, 0x5F80_0000,
    ];
    let negative: Vec<u32> = v.iter().map(|x| x | SIGN).collect();
    v.extend(negative);
    v
}

/// What `v_cvt_f32_u32` / `v_cvt_f32_i32` give.
fn from_ints() -> Vec<u32> {
    let mut v: Vec<u32> = [0u32, 1, 2, 3, 255, 65_535, 65_536, 16_777_217, 0x7FFF_FFFF, u32::MAX]
        .iter()
        .map(|&n| (n as f32).to_bits())
        .collect();
    v.extend([0i32, -1, -2, -255, i32::MIN].iter().map(|&n| (n as f32).to_bits()));
    v
}

/// Every constant one of the shortcuts fires on, as bits: an exponent field
/// (all 256: zeros and denormals, the smallest normals, every magnitude, the
/// largest finites, the infinities and the NaNs) with both signs and the
/// mantissa at its ends and its middle. The rules decide on the exponent
/// field and the sign alone, so this is each of them once per class, and it
/// is what the sweeps below read.
fn rule_constants() -> Vec<u32> {
    let mut v = Vec::with_capacity(2048);
    for e in 0..256u32 {
        for m in [0u32, 1, 0x0040_0000, 0x007F_FFFF] {
            let k = e << 23 | m;
            v.push(k);
            v.push(k | SIGN);
        }
    }
    v
}

/// Every value whose exponent field is 0, every 8191st of them, both signs:
/// the constants the flush of a constant rules on, sampled through the whole
/// denormal range rather than at its edges.
fn zero_exponent_constants() -> Vec<u32> {
    let mut v = Vec::new();
    for m in (0..1u32 << 23).step_by(8191) {
        v.push(m);
        v.push(m | SIGN);
    }
    v
}

/// What the lowering may know of a float value it made: nothing, that it is
/// a constant (of these bits), or that it came from an integer
/// ([`Known`](super::lower::fast_math) in `lower/fast_math.rs`).
#[derive(Clone, Copy, Debug)]
enum Knowledge {
    None,
    Const(u32),
    FromInt,
}

/// `Lower::ftz_known`: the flush left out where a value is known, as bits.
fn ftz_known(k: Knowledge, x: u32) -> Option<u32> {
    match k {
        Knowledge::None => None,
        Knowledge::FromInt => Some(x),
        Knowledge::Const(bits) if bits & EXP != 0 => Some(bits),
        Knowledge::Const(bits) => Some(bits & SIGN),
    }
}

/// DXIL's `saturate` (`dx.op.unary.f32` 7), as the console's clamp modifier
/// means it: [0, 1], a NaN to 0.
fn saturate(x: u32) -> u32 {
    let f = f32::from_bits(x);
    if f.is_nan() {
        0
    } else if f < 0.0 {
        0
    } else if f > 1.0 {
        0x3F80_0000
    } else {
        x
    }
}

#[test]
fn a_minimum_or_maximum_with_a_known_operand_gives_the_same_bits() {
    let mut cases = 0;
    for h in HOSTS {
        for max in [false, true] {
            for &a in &edges() {
                if let Some(r) = max_min_known(h, max, a, a, None) {
                    assert_eq!(r, max_min(h, max, a, a), "{h:?} max={max} {a:#x} twice");
                    cases += 1;
                }
                for &b in &edges() {
                    for constant in [0, 1] {
                        if let Some(r) = max_min_known(h, max, a, b, Some(constant)) {
                            let want = max_min(h, max, a, b);
                            assert_eq!(r, want, "{h:?} max={max} {a:#x} {b:#x} constant {constant}");
                            cases += 1;
                        }
                    }
                }
            }
        }
    }
    assert!(cases > 4000, "{cases}");
}

/// RDNA2's `v_max_f32`/`v_min_f32`: of the flushed operands the larger (the
/// smaller), the number where the other is a NaN, and -0 below +0.
fn max_min_want(max: bool, a: u32, b: u32) -> u32 {
    let (a, b) = (ftz(a), ftz(b));
    match (is_nan(a), is_nan(b)) {
        (true, _) => b,
        (_, true) => a,
        _ if (a | b) << 1 == 0 => {
            if max { a & b } else { a | b }
        }
        _ => {
            if below(a, b) != max { a } else { b }
        }
    }
}

/// The lowering's minimum and maximum are the hardware's over the edge
/// values, with either host's choice of two equal ones.
#[test]
fn a_minimum_or_maximum_is_the_hardware_minimum_or_maximum() {
    let mut cases = 0;
    for h in HOSTS {
        for max in [false, true] {
            for &a in &edges() {
                for &b in &edges() {
                    let (got, want) = (max_min(h, max, a, b), max_min_want(max, a, b));
                    if is_nan(want) {
                        assert!(is_nan(got), "{h:?} max={max} {a:#x} {b:#x}: {got:#x}");
                    } else {
                        assert_eq!(got, want, "{h:?} max={max} {a:#x} {b:#x}");
                    }
                    cases += 1;
                }
            }
        }
    }
    assert!(cases > 10_000, "{cases}");
}

/// The lowering's median is the hardware's over the edge values: zeros of
/// either sign, denormals, infinities, quiet and signalling NaNs, and equal
/// operands.
#[test]
fn a_median_of_three_is_the_hardware_median() {
    let mut cases = 0;
    for h in HOSTS {
        for &a in &edges() {
            for &b in &edges() {
                for &c in &edges() {
                    let (got, want) = (med3(h, a, b, c), med3_want(a, b, c));
                    if is_nan(want) {
                        // All three NaNs: the payload is the host's choice.
                        assert!(is_nan(got), "{h:?} {a:#x} {b:#x} {c:#x}: {got:#x}");
                    } else {
                        assert_eq!(got, want, "{h:?} {a:#x} {b:#x} {c:#x}");
                    }
                    cases += 1;
                }
            }
        }
    }
    assert!(cases > 100_000, "{cases}");
}

/// The shift that finds two zeros finds the same ones as the mask of both
/// magnitudes: nothing but sign bits is nothing left after one shift.
#[test]
fn the_zeros_of_a_minimum_or_maximum_are_found_by_one_shift() {
    for &a in &edges() {
        for &b in &edges() {
            assert_eq!(
                (a | b) << 1 == 0,
                (a | b) & MAGNITUDE == 0,
                "{a:#x} {b:#x}"
            );
        }
    }
}

/// Each way a known operand makes part of a minimum or maximum unnecessary,
/// against the hardware's instruction over every value a rule fires on: the
/// same value twice (one flush, no fix-up), a constant that is no zero after
/// the flush (no fix-up), and a constant that beats every denormal (no flush
/// of the other operand either). `v_max_f32`/`v_min_f32` of the flushed
/// operands is what the console computes, so the shortcut must give its bits.
#[test]
fn a_minimum_or_maximum_with_a_known_operand_is_the_hardware_minimum_or_maximum() {
    let constants = rule_constants();
    let mut cases = 0;
    for h in HOSTS {
        for max in [false, true] {
            for &a in &edges() {
                let got = max_min_known(h, max, a, a, None).expect("a value twice fires");
                assert_eq!(got, max_min_want(max, a, a), "{h:?} max={max} {a:#x} twice");
                cases += 1;
                for &k in &constants {
                    for constant in [0, 1] {
                        let (x, y) = if constant == 1 { (a, k) } else { (k, a) };
                        let Some(got) = max_min_known(h, max, x, y, Some(constant)) else {
                            continue;
                        };
                        let want = max_min_want(max, x, y);
                        if is_nan(want) {
                            assert!(is_nan(got), "{h:?} max={max} {x:#x} {y:#x}: {got:#x}");
                        } else {
                            assert_eq!(got, want, "{h:?} max={max} {x:#x} {y:#x} k={k:#x}");
                        }
                        cases += 1;
                    }
                }
            }
        }
    }
    assert!(cases > 500_000, "{cases}");
}

/// Each way a known operand decides a legacy multiply, against the console's
/// `v_mul_legacy_f32`: a constant whose exponent bits are 0 makes it +0, and
/// a square or a positive normal constant times a converted integer is the
/// plain product. ([`legacy_mul`] is the console's rule; the product's own
/// denormal result is the host's, and no shortcut here touches it.)
#[test]
fn a_legacy_multiply_with_a_known_operand_is_the_console_multiply() {
    let ints = from_ints();
    let constants = rule_constants();
    let mut operands = edges();
    operands.extend(&ints);
    let mut cases = 0;
    for h in HOSTS {
        for &a in &operands {
            if let Some(r) = legacy_mul_known(h, a, a, None, false) {
                assert_eq!(r, legacy_mul(h, a, a), "{h:?} {a:#x} squared");
                cases += 1;
            }
            for &k in &constants {
                for constant in [0, 1] {
                    let (x, y) = if constant == 1 { (a, k) } else { (k, a) };
                    let int = ints.contains(&a);
                    if let Some(r) = legacy_mul_known(h, x, y, Some(constant), int) {
                        assert_eq!(
                            r,
                            legacy_mul(h, x, y),
                            "{h:?} {x:#x} * {y:#x} constant {constant} int {int}"
                        );
                        cases += 1;
                    }
                }
            }
        }
    }
    assert!(cases > 50_000, "{cases}");
}

/// The legacy zero rule changes nothing about a square: the product of a
/// zero or a denormal with itself is already the +0 the rule gives, in
/// either denormal mode (a denormal's square is at most 2^-252, below the
/// 2^-150 a host that keeps denormals rounds at), so the test the rule wants
/// is never the one that decides it.
#[test]
fn a_square_needs_no_legacy_test() {
    let mut operands = edges();
    operands.extend(zero_exponent_constants());
    for h in HOSTS {
        for &x in &operands {
            if x & EXP == 0 {
                assert_eq!(h.mul(x, x), 0, "{h:?} {x:#x} squared");
            }
        }
    }
}

/// The flush the lowering leaves out where a value is known is the flush of
/// its bits: a constant is its own flush where its exponent field is not 0
/// and the zero of its sign where it is, and a value converted from an
/// integer is no denormal. Every constant a rule fires on, and the whole
/// zero-exponent range sampled, is checked against the flush itself.
#[test]
fn the_flush_of_a_known_value_is_the_flush_of_its_bits() {
    let mut cases = 0;
    for &k in rule_constants().iter().chain(&zero_exponent_constants()) {
        assert_eq!(ftz_known(Knowledge::Const(k), k), Some(ftz(k)), "{k:#x}");
        cases += 1;
    }
    for &x in &edges() {
        assert_eq!(ftz_known(Knowledge::Const(x), x), Some(ftz(x)), "{x:#x}");
        cases += 1;
    }
    for &x in &from_ints() {
        assert_eq!(
            ftz_known(Knowledge::FromInt, x),
            Some(ftz(x)),
            "{x:#x} is not its own flush"
        );
        assert!(!denormal(x), "{x:#x} from an integer is a denormal");
        cases += 1;
    }
    assert_eq!(ftz_known(Knowledge::None, 0x0000_1234), None);
    assert!(cases > 3000, "{cases}");
}

/// A clamped value that is no denormal is no denormal: `saturate` gives the
/// value, 0 or 1 (and -0 for -0).
#[test]
fn a_clamped_value_that_is_no_denormal_is_no_denormal() {
    let mut operands = edges();
    operands.extend(from_ints());
    for &x in &operands {
        if !denormal(x) {
            let r = saturate(x);
            assert!(!denormal(r), "{x:#x} clamped: {r:#x}");
        }
    }
}

/// The model's shortcuts are not all of them: the constant cases do not
/// hold for operands the module notes leave out (so the rules are needed).
#[test]
fn the_rules_left_out_would_change_results() {
    let h = HOSTS[0];
    // A maximum with a negative constant still flushes the other operand.
    let (denormal, minus_one) = (0x0000_0001, 0xBF80_0000);
    assert_ne!(h.max_min(true, denormal, minus_one), max_min(h, true, denormal, minus_one));
    // A legacy multiply by a negative constant of a converted 0 is -0.
    assert_ne!(h.mul(minus_one, 0), legacy_mul(h, minus_one, 0));
    // An infinity times a converted 0 is a NaN, legacy +0.
    assert_ne!(h.mul(0x7F80_0000, 0), legacy_mul(h, 0x7F80_0000, 0));
    // A zero and the other zero: the fix-up decides.
    let host_first = Host { first_of_equal: true, ftz: false };
    assert_ne!(host_first.max_min(true, SIGN, 0), max_min(host_first, true, SIGN, 0));
}

// ---- translations ----

const S_ENDPGM: u32 = 0xBF81_0000;

/// VOP2 `op v<dst>, <src0>, v<src1>`.
const fn vop2(op: u32, dst: u32, src0: u32, src1: u32) -> u32 {
    op << 25 | dst << 17 | src1 << 9 | src0
}

const V_MUL_LEGACY_F32: u32 = 0x07;
const V_MIN_F32: u32 = 0x0F;
const V_MAX_F32: u32 = 0x10;
/// Source operands: VGPR n, the inline floats.
const fn vg(n: u32) -> u32 {
    256 + n
}
const ZERO: u32 = 128;
const HALF: u32 = 240;
const ONE: u32 = 242;
const MINUS_ONE: u32 = 243;
/// `v_cvt_f32_u32 v2, v1`.
const CVT_V2_V1: u32 = 0x7E04_0D01;
/// `v_max_f32 v0, v1, v1 clamp` (VOP3).
const MAX_V1_V1_CLAMP: [u32; 2] = [0xD510_8000, 0x101 | 0x101 << 9];

/// A one-thread compute program that copies four root constants (s0..s3)
/// into v1..v4, runs `body`, and stores v0 to a raw buffer, lowered with
/// `mac`.
fn lowered(body: &[u32], mac: Mac) -> lower::Lowered {
    let mut words = vec![0xBE85_0380, 0xF408_0202, 0xFA00_0000];
    words.extend((0..4u32).map(|i| 0x7E00_0200 | (i + 1) << 17 | i));
    words.extend_from_slice(body);
    words.extend_from_slice(&[0xE070_0000, 0x8002_0000, S_ENDPGM]);
    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let root = |root, user_data, slot, sgprs| RootParam {
        root,
        table_offset_dwords: 0,
        sgprs,
        base_register: 0,
        user_data,
        slot,
    };
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 256,
        layout: vec![root(RootType::Constants, 0, 0, 4), root(RootType::Table, 4, 1, 1)],
        used: vec![UsedResource {
            kind: ResourceType::Uav,
            root: RootType::Table,
            table_offset_dwords: 0,
            lower_bound: 0,
            stride: 0,
            dwords: 4,
            user_data: 4,
            slot: 1,
        }],
        io: StageIo::Cs(ComputeIo {
            rsrc2: 1 << 15 | 5 << 1,
            threads: [1, 1, 1],
        }),
        code,
    };
    let p = ir::build(&native.code, false, 256).unwrap();
    let st = structure::structure(&p).unwrap();
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).unwrap();
    let io = io::raise(&p, &native).unwrap();
    lower::lower(&lower::Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: vec![],
        outputs: vec![],
        prims: vec![],
        mesh_stride: 0,
        view_marks: false,
        atomic_locks: false,
        atomic_lock_rounds: false,
        atomic_umax: false,
        bias_as_gradients: false,
        narrow_waves: false,
        halves_local: Default::default(),
        mac,
        host_wave32: false,
    })
    .expect("lowers")
}

fn fast() -> Mac {
    Mac { fast_math: true, ..Mac::default() }
}

/// (instructions without the switch, with it, whether the DXIL differs).
fn compare(body: &[u32]) -> (usize, usize, bool) {
    let (off, on) = (lowered(body, Mac::default()), lowered(body, fast()));
    (off.shape.instructions, on.shape.instructions, off.dxil != on.dxil)
}

#[test]
fn the_test_programs_are_what_their_comments_say() {
    let text = |words: &[u32]| {
        let code: Vec<u8> = words.iter().chain(&[S_ENDPGM]).flat_map(|w| w.to_le_bytes()).collect();
        let insts = gfx10::decode(&code).expect("decodes");
        let n = insts.len() - 1;
        insts[..n].iter().map(|i| i.text(true)).collect::<Vec<_>>().join("\n")
    };
    assert_eq!(text(&[vop2(V_MUL_LEGACY_F32, 0, vg(1), 1)]), "v_mul_legacy_f32 v0, v1, v1");
    assert_eq!(text(&[vop2(V_MAX_F32, 0, ONE, 1)]), "v_max_f32 v0, 1.0, v1");
    assert_eq!(text(&[vop2(V_MIN_F32, 0, MINUS_ONE, 1)]), "v_min_f32 v0, -1.0, v1");
    assert_eq!(text(&[vop2(V_MUL_LEGACY_F32, 0, ZERO, 1)]), "v_mul_legacy_f32 v0, 0, v1");
    assert_eq!(text(&[CVT_V2_V1]), "v_cvt_f32_u32 v2, v1");
    assert_eq!(text(&[vop2(V_MUL_LEGACY_F32, 0, HALF, 2)]), "v_mul_legacy_f32 v0, 0.5, v2");
    assert_eq!(text(&MAX_V1_V1_CLAMP), "v_max_f32 v0, v1, v1 clamp");
}

#[test]
fn known_operands_take_fewer_instructions() {
    for (what, body) in [
        ("legacy square", vec![vop2(V_MUL_LEGACY_F32, 0, vg(1), 1)]),
        ("legacy by 0", vec![vop2(V_MUL_LEGACY_F32, 0, ZERO, 1)]),
        ("0.5 by a converted u32", vec![CVT_V2_V1, vop2(V_MUL_LEGACY_F32, 0, HALF, 2)]),
        ("max with 1.0", vec![vop2(V_MAX_F32, 0, ONE, 1)]),
        ("min with -1.0", vec![vop2(V_MIN_F32, 0, MINUS_ONE, 1)]),
        ("min with 1.0", vec![vop2(V_MIN_F32, 0, ONE, 1)]),
        ("saturate", MAX_V1_V1_CLAMP.to_vec()),
    ] {
        let (off, on, differs) = compare(&body);
        assert!(differs && on < off, "{what}: {off} -> {on}");
    }
    // A maximum with a positive constant also leaves the other operand's
    // flush out; a minimum with one keeps it.
    let (_, max_one, _) = compare(&[vop2(V_MAX_F32, 0, ONE, 1)]);
    let (_, min_one, _) = compare(&[vop2(V_MIN_F32, 0, ONE, 1)]);
    assert!(max_one < min_one, "{max_one} {min_one}");
}

#[test]
fn unknown_operands_translate_as_without_the_switch() {
    for (what, body) in [
        ("legacy", vec![vop2(V_MUL_LEGACY_F32, 0, vg(2), 1)]),
        ("max", vec![vop2(V_MAX_F32, 0, vg(2), 1)]),
        ("min", vec![vop2(V_MIN_F32, 0, vg(2), 1)]),
        // A negative constant times a converted integer: -0 for 0.
        ("-1.0 by a converted u32", vec![CVT_V2_V1, vop2(V_MUL_LEGACY_F32, 0, MINUS_ONE, 2)]),
        // A positive constant times what is not converted from an integer.
        ("0.5 by v1", vec![vop2(V_MUL_LEGACY_F32, 0, HALF, 1)]),
    ] {
        let (off, on, differs) = compare(&body);
        assert!(!differs && off == on, "{what}: {off} -> {on}");
    }
}

// ---- values known flushed (`Mac::fast_flush`) ----

fn denormal(x: u32) -> bool {
    x & EXP == 0 && x & MAGNITUDE != 0
}

/// What the module notes take as no denormal is none: the flush's result
/// (and the flush of it is itself), a minimum or maximum with or without the
/// shortcuts, a converted integer.
#[test]
fn values_taken_as_flushed_are_no_denormals() {
    for &x in &edges() {
        assert!(!denormal(ftz(x)) && ftz(ftz(x)) == ftz(x), "{x:#x}");
    }
    for &x in &from_ints() {
        assert!(!denormal(x), "{x:#x}");
    }
    for h in HOSTS {
        for max in [false, true] {
            for &a in &edges() {
                for &b in &edges() {
                    let r = max_min(h, max, a, b);
                    assert!(!denormal(r), "{h:?} max={max} {a:#x} {b:#x}: {r:#x}");
                    for constant in [None, Some(0), Some(1)] {
                        if let Some(r) = max_min_known(h, max, a, b, constant) {
                            assert!(!denormal(r), "{h:?} max={max} {a:#x} {b:#x} {constant:?}: {r:#x}");
                        }
                    }
                }
            }
        }
    }
}

const V_MAX3_V1_V2_V3: [u32; 2] = [0xD554_0000, 0x101 | 0x102 << 9 | 0x103 << 18];

fn flush() -> Mac {
    Mac { fast_flush: true, ..Mac::default() }
}

#[test]
fn the_flush_test_programs_are_what_their_comments_say() {
    let text = |words: &[u32]| {
        let code: Vec<u8> = words.iter().chain(&[S_ENDPGM]).flat_map(|w| w.to_le_bytes()).collect();
        let insts = gfx10::decode(&code).expect("decodes");
        let n = insts.len() - 1;
        insts[..n].iter().map(|i| i.text(true)).collect::<Vec<_>>().join("\n")
    };
    assert_eq!(text(&V_MAX3_V1_V2_V3), "v_max3_f32 v0, v1, v2, v3");
    assert_eq!(
        text(&[vop2(V_MAX_F32, 0, ZERO, 1), vop2(V_MIN_F32, 0, ONE, 0)]),
        "v_max_f32 v0, 0, v1\nv_min_f32 v0, 1.0, v0"
    );
}

/// A value the lowering knows to be no denormal is not flushed. What the
/// program's own instructions say about it (a minimum or maximum of flushed
/// operands gives one of them, a NaN or the fix-up's zero) needs no switch;
/// a value converted from an integer, and a constant, are the switch's
/// (`Mac::fast_flush`).
#[test]
fn values_known_flushed_are_not_flushed_again() {
    let both = Mac { fast_math: true, ..flush() };
    // `v_max3_f32` is two maxima: the first one's result is flushed in
    // neither translation, with or without a switch.
    let off = lowered(&V_MAX3_V1_V2_V3, Mac::default());
    for mac in [flush(), fast(), both] {
        assert_eq!(
            lowered(&V_MAX3_V1_V2_V3, mac).shape.instructions,
            off.shape.instructions
        );
    }
    // The switch's own: a converted integer, and a constant (the flush of
    // `0` or `1.0` is the constant).
    for (what, body) in [
        ("max of a converted u32", vec![CVT_V2_V1, vop2(V_MAX_F32, 0, vg(1), 2)]),
        ("min of a max with 0 and 1", vec![vop2(V_MAX_F32, 0, ZERO, 1), vop2(V_MIN_F32, 0, ONE, 0)]),
    ] {
        let off = lowered(&body, Mac::default());
        let on = lowered(&body, flush());
        assert!(
            on.shape.instructions < off.shape.instructions,
            "{what}: {} -> {}",
            off.shape.instructions,
            on.shape.instructions
        );
        assert!(lowered(&body, both).shape.instructions <= on.shape.instructions, "{what}");
    }
    // Nothing known: the translation without the switch.
    let body = [vop2(V_MAX_F32, 0, vg(2), 1)];
    assert_eq!(lowered(&body, flush()).dxil, lowered(&body, Mac::default()).dxil);
}
