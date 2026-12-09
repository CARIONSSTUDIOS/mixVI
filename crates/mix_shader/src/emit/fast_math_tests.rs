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
    let other = if constant == Some(1) { a } else { b };
    if k == if max { 0 } else { SIGN } {
        let o = f32::from_bits(other);
        let past = if max { o >= f32::MIN_POSITIVE } else { o <= -f32::MIN_POSITIVE };
        return Some(if past { other } else { k });
    }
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

/// [`legacy_mul`](super::lower::denormal) as it writes it, with every
/// shortcut: `constant` and `int` as [`legacy_mul_known`]'s, and the
/// known-no-zero fact ([`Lower::known_no_zero`]) of an operand that is a
/// constant whose exponent bits are not all zeros — its own test and the
/// `or` are left out, and with both of them the plain product is the answer.
fn legacy_mul_short(h: Host, a: u32, b: u32, constant: Option<usize>, int: bool) -> u32 {
    if let Some(r) = legacy_mul_known(h, a, b, constant, int) {
        return r;
    }
    let no_zero = |c: usize| constant == Some(c) && (if c == 1 { b } else { a }) & EXP != 0;
    let product = h.mul(a, b);
    let zero = |x: u32| x & EXP == 0;
    match (no_zero(0), no_zero(1)) {
        (true, true) => product,
        (true, false) => {
            if zero(b) {
                0
            } else {
                product
            }
        }
        (false, true) => {
            if zero(a) {
                0
            } else {
                product
            }
        }
        (false, false) => {
            if zero(a) || zero(b) {
                0
            } else {
                product
            }
        }
    }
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
    if f.is_nan() || f < 0.0 {
        0
    } else if f > 1.0 {
        0x3F80_0000
    } else {
        x
    }
}

/// `Lower::max_min_flushed`: of operands the host finds equal, their bits
/// and-ed (max) or or-ed (min); else the host's result, an operand's own
/// bits (Apple GPUs return them unflushed).
fn max_min_flushed(h: Host, max: bool, a: u32, b: u32) -> u32 {
    let (x, y) = (h.input(a), h.input(b));
    match (is_nan(a), is_nan(b)) {
        (true, _) => b,
        (false, true) => a,
        _ if x == y => if max { a & b } else { a | b },
        _ => if (x > y) == max { a } else { b },
    }
}

#[test]
fn a_minimum_or_maximum_without_denormals_gives_the_same_bits() {
    let operands: Vec<u32> = edges().into_iter().filter(|x| x & EXP != 0 || x & MAGNITUDE == 0).collect();
    for h in HOSTS {
        for max in [false, true] {
            for &a in &operands {
                for &b in &operands {
                    let (got, want) = (max_min_flushed(h, max, a, b), max_min(h, max, a, b));
                    assert!(got == want || is_nan(got) && is_nan(want), "{h:?} max={max} {a:#x} {b:#x}");
                }
            }
        }
    }
}

#[test]
fn a_minimum_or_maximum_on_a_host_reading_denormals_as_zeros_gives_the_same_bits() {
    for h in HOSTS.into_iter().filter(|h| h.ftz) {
        for max in [false, true] {
            for &a in &edges() {
                for &b in &edges() {
                    let (got, want) = (ftz(max_min_flushed(h, max, a, b)), max_min(h, max, a, b));
                    assert!(got == want || is_nan(got) && is_nan(want), "{h:?} max={max} {a:#x} {b:#x}");
                }
            }
        }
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

/// A legacy multiply whose known operand holds no zero and no denormal is
/// the console's multiply: the other operand's test alone decides, and where
/// both hold none the product is the answer (`0 × inf` and `0 × NaN` are +0
/// because the *other* operand is the zero, and a zero constant of either
/// sign took the +0 branch of [`legacy_mul_known`]). Every constant the rule
/// can fire on, in either operand's place, on all four hosts — the constant
/// being no zero is read off its exponent bits, as the lowering reads it.
#[test]
fn a_legacy_multiply_with_an_operand_that_holds_no_zero_is_the_console_multiply() {
    let ints = from_ints();
    let mut operands = edges();
    operands.extend(&ints);
    let constants = rule_constants();
    let mut cases = 0;
    for h in HOSTS {
        for &x in &operands {
            let int = ints.contains(&x);
            for &k in &constants {
                for constant in [0, 1] {
                    let (a, b) = if constant == 1 { (x, k) } else { (k, x) };
                    let got = legacy_mul_short(h, a, b, Some(constant), int);
                    assert_eq!(
                        got,
                        legacy_mul(h, a, b),
                        "{h:?} {a:#x} * {b:#x}, constant {constant} int {int}"
                    );
                    cases += 1;
                }
            }
        }
    }
    assert!(cases > 500_000, "{cases}");
}

/// The `-0`/`+0` fix-up a minimum or maximum with an operand that holds no
/// zero leaves out is the identity: the fix-up answers only where both
/// flushed operands are zeros, and a value whose exponent bits are not all
/// zeros is no zero on any input.
#[test]
fn the_fix_up_an_operand_that_holds_no_zero_leaves_out_is_the_identity() {
    let mut cases = 0;
    for h in HOSTS {
        for max in [false, true] {
            for &a in &edges() {
                for &b in &edges() {
                    if a & EXP == 0 && b & EXP == 0 {
                        continue;
                    }
                    let skipped = h.max_min(max, ftz(a), ftz(b));
                    assert_eq!(skipped, max_min(h, max, a, b), "{h:?} max={max} {a:#x} {b:#x}");
                    cases += 1;
                }
            }
        }
    }
    assert!(cases > 2_000, "{cases}");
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
/// A host that reads denormals as zeros (`Mac::fast_flush`, `Lower::daz`).
fn flush() -> Mac {
    Mac { fast_flush: true, ..Mac::default() }
}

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

/// The instructions a body's translation writes.
fn cost(body: &[u32]) -> usize {
    lowered(body, Mac::default()).shape.instructions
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

/// Each known operand costs fewer instructions than the same instruction
/// without it, and a rule that must not fire costs more than one that may:
/// the shortcuts are where [`lowered`]'s own decisions put them.
#[test]
fn a_known_operand_costs_fewer_instructions() {
    let pairs: [(&str, Vec<u32>, &str, Vec<u32>); 10] = [
        // One operand twice: one flush, no fix-up. Both operands are registers:
        // with a known constant among them `max_min_known`'s zero rule decides
        // the two-value case with one compare, which makes it cheaper than the
        // one-value case and is a rule this pair is not about.
        (
            "max of one value twice",
            vec![vop2(V_MAX_F32, 0, vg(1), 1)],
            "max of two values",
            vec![vop2(V_MAX_F32, 0, vg(1), 2)],
        ),
        // A constant that is no zero: no fix-up. One that beats every
        // denormal: no flush of the other either.
        (
            "max with 1.0",
            vec![vop2(V_MAX_F32, 0, ONE, 1)],
            "max with v2",
            vec![vop2(V_MAX_F32, 0, vg(2), 1)],
        ),
        (
            "min with -1.0",
            vec![vop2(V_MIN_F32, 0, MINUS_ONE, 1)],
            "min with v2",
            vec![vop2(V_MIN_F32, 0, vg(2), 1)],
        ),
        (
            "min with 1.0",
            vec![vop2(V_MIN_F32, 0, ONE, 1)],
            "min with v2",
            vec![vop2(V_MIN_F32, 0, vg(2), 1)],
        ),
        // A legacy square: one exponent test, no or.
        (
            "legacy square",
            vec![vop2(V_MUL_LEGACY_F32, 0, vg(1), 1)],
            "legacy of two values",
            vec![vop2(V_MUL_LEGACY_F32, 0, vg(2), 1)],
        ),
        // A legacy multiply by a constant whose exponent bits are 0: +0.
        (
            "legacy by 0",
            vec![vop2(V_MUL_LEGACY_F32, 0, ZERO, 1)],
            "legacy square",
            vec![vop2(V_MUL_LEGACY_F32, 0, vg(1), 1)],
        ),
        // A positive normal constant times a converted integer: no test.
        // Both sides convert, so the conversion is not what tells them apart.
        (
            "0.5 by a converted u32",
            vec![CVT_V2_V1, vop2(V_MUL_LEGACY_F32, 0, HALF, 2)],
            "v3 by a converted u32",
            vec![CVT_V2_V1, vop2(V_MUL_LEGACY_F32, 0, vg(3), 2)],
        ),
        // A legacy multiply by a constant whose exponent bits are not all
        // zeros: that operand's own test, and the `or`, are left out.
        (
            "legacy by 0.5",
            vec![vop2(V_MUL_LEGACY_F32, 0, HALF, 1)],
            "legacy by v2",
            vec![vop2(V_MUL_LEGACY_F32, 0, vg(2), 1)],
        ),
        // A value the program's own instructions made no denormal is not
        // flushed again: two maxima in a row, and a maximum then a clamp.
        // The same three values, one maximum after the other: `v_max3_f32`'s
        // first result is no denormal, so its second step flushes nothing.
        (
            "min of max with 0 and 1",
            vec![vop2(V_MAX_F32, 0, ZERO, 1), vop2(V_MIN_F32, 0, ONE, 0)],
            "min of max with v2 and v3",
            vec![vop2(V_MAX_F32, 0, vg(2), 1), vop2(V_MIN_F32, 0, vg(3), 0)],
        ),
        // A maximum with a constant that beats every denormal holds no zero
        // either, so the maximum of it and another value needs no fix-up.
        (
            "max of a max with 1.0 and v3",
            vec![vop2(V_MAX_F32, 0, ONE, 1), vop2(V_MAX_F32, 0, vg(3), 0)],
            "max of a max with v2 and v3",
            vec![vop2(V_MAX_F32, 0, vg(2), 1), vop2(V_MAX_F32, 0, vg(3), 0)],
        ),
    ];
    for (fewer, a, more, b) in pairs {
        let (x, y) = (cost(&a), cost(&b));
        assert!(x < y, "{fewer} ({x}) is not fewer than {more} ({y})");
    }
    // What the two rules are worth, exactly. A legacy multiply by a constant
    // that is no zero leaves out that constant's `and` and `icmp`, and with
    // one test left no `or`: 6 fewer than the same multiply by a value the
    // block has not tested.
    let (by_value, by_half) = (
        cost(&[vop2(V_MUL_LEGACY_F32, 0, vg(2), 1)]),
        cost(&[vop2(V_MUL_LEGACY_F32, 0, HALF, 1)]),
    );
    assert_eq!(by_value - by_half, 6, "{by_value} {by_half}");
    // A maximum with an operand that holds no zero leaves out the `-0`/`+0`
    // fix-up: 8 fewer than one over two values nothing is known of (five
    // instructions and three bitcasts).
    let (unknown, no_zero) = (
        cost(&[vop2(V_MAX_F32, 0, vg(2), 1), vop2(V_MAX_F32, 0, vg(3), 0)]),
        cost(&[vop2(V_MAX_F32, 0, ONE, 1), vop2(V_MAX_F32, 0, vg(3), 0)]),
    );
    assert_eq!(unknown - no_zero, 30, "{unknown} {no_zero}");
    // The same three values, one maximum after the other, cost what
    // `v_max3_f32` costs: its first result is no denormal, so its second
    // step flushes nothing (a flush of it would be six more).
    let chain = [vop2(V_MAX_F32, 0, vg(1), 2), vop2(V_MAX_F32, 0, vg(0), 3)];
    assert_eq!(cost(&V_MAX3_V1_V2_V3), cost(&chain));
}

/// The rules fire where they may and nowhere else: a minimum with a positive
/// constant keeps the flush a maximum with it leaves out, a negative constant
/// times a converted integer is not the plain product, and a positive one
/// times a value that is not converted from an integer is not either.
#[test]
fn a_rule_that_must_not_fire_costs_what_it_did() {
    let pairs: [(&str, Vec<u32>, &str, Vec<u32>); 4] = [
        (
            "min with 1.0",
            vec![vop2(V_MIN_F32, 0, ONE, 1)],
            "max with 1.0",
            vec![vop2(V_MAX_F32, 0, ONE, 1)],
        ),
        (
            "-1.0 by a converted u32",
            vec![CVT_V2_V1, vop2(V_MUL_LEGACY_F32, 0, MINUS_ONE, 2)],
            "0.5 by a converted u32",
            vec![CVT_V2_V1, vop2(V_MUL_LEGACY_F32, 0, HALF, 2)],
        ),
        // A constant that is no zero is no zero constant: it still tests the
        // other operand, so it costs more than the +0 that `0 × anything` is.
        (
            "legacy by 0.5",
            vec![vop2(V_MUL_LEGACY_F32, 0, HALF, 1)],
            "legacy by 0",
            vec![vop2(V_MUL_LEGACY_F32, 0, ZERO, 1)],
        ),
        // Only a constant that beats every denormal holds no zero: a minimum
        // with 1.0 keeps its fix-up where a maximum with it leaves it out.
        (
            "max of a min with 1.0 and v3",
            vec![vop2(V_MIN_F32, 0, ONE, 1), vop2(V_MAX_F32, 0, vg(3), 0)],
            "max of a max with 1.0 and v3",
            vec![vop2(V_MAX_F32, 0, ONE, 1), vop2(V_MAX_F32, 0, vg(3), 0)],
        ),
    ];
    for (more, a, fewer, b) in pairs {
        let (x, y) = (cost(&a), cost(&b));
        assert!(x > y, "{more} ({x}) does not cost more than {fewer} ({y})");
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

/// The two reasons a value is no denormal that the program does not say
/// itself cost fewer instructions than the same instruction over a value
/// nothing is known of: a converted integer, and a constant (whose flush is
/// the constant, and `1.0` as a minimum beats every denormal).
#[test]
fn a_known_flushed_value_is_not_flushed() {
    let pairs: [(&str, Vec<u32>, Vec<u32>); 2] = [
        (
            "max of a converted u32",
            vec![CVT_V2_V1, vop2(V_MAX_F32, 0, vg(1), 2)],
            vec![vop2(V_MAX_F32, 0, vg(2), 1)],
        ),
        (
            "min of a max with 1.0",
            vec![vop2(V_MAX_F32, 0, vg(3), 1), vop2(V_MIN_F32, 0, ONE, 0)],
            vec![vop2(V_MAX_F32, 0, vg(3), 1), vop2(V_MIN_F32, 0, vg(2), 0)],
        ),
    ];
    for (what, known, unknown) in pairs {
        let (x, y) = (cost(&known), cost(&unknown));
        assert!(x < y, "{what}: {x} is not fewer than {y}");
    }
    // Nothing known: the host's own reading of denormals (`Lower::daz`).
    let body = [vop2(V_MAX_F32, 0, vg(2), 1)];
    assert!(lowered(&body, flush()).shape.instructions < lowered(&body, Mac::default()).shape.instructions);
}

