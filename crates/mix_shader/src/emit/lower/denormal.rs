//! The console's legacy float multiply (`v_mul_legacy_f32`, and the
//! `v_mac_legacy_f32` and `v_mad_legacy_f32` built on it), whose denormal
//! operands count as zeros. In a file of its own so that `lower.rs` stays
//! under the asset policy's file size limit.

use super::Lower;
use crate::emit::bitcode::{Bin, V, pred};
use crate::structure::Map;

impl Lower<'_> {
    /// `0 × anything = 0`, as in D3D9. As on RDNA2, a denormal operand counts
    /// as zero, so the test is on the exponent bits rather than a float
    /// compare (whose result would depend on the host's denormal mode).
    pub(super) fn legacy_mul(&mut self, a: V, b: V) -> V {
        if let Some(r) = self.legacy_mul_known(a, b) {
            return r;
        }
        let c = self.cur;
        let m = self.s.m.bin(c, Bin::Mul, a, b);
        // An operand whose exponent bits are not all zeros is no zero and no
        // denormal, so it cannot be the one the rule fires on: its own test,
        // and the `or` that would have combined the two, are left out
        // (`fast_math`, "Values known flushed"). With both, no test is left
        // and the answer is the product.
        //
        // The two answers cannot be combined bitwise: `and` of two exponent
        // fields is clear for fields that share no bit (`1.0 × 2.0`), and
        // `or` of them set for either, so each operand is asked and the two
        // answers are `or`ed.
        let z = match (self.known_no_zero(a), self.known_no_zero(b)) {
            (true, true) => return m,
            (true, false) => self.exponent_zero(b),
            (false, true) => self.exponent_zero(a),
            (false, false) if a == b => self.exponent_zero(a),
            (false, false) => {
                let az = self.exponent_zero(a);
                let bz = self.exponent_zero(b);
                self.s.m.bin(c, Bin::Or, az, bz)
            }
        };
        let zero = self.s.m.f32(0);
        self.s.m.select(c, z, zero, m)
    }

    /// Whether `v`'s exponent field is all zeros — a denormal or a zero —
    /// as an `i1`, for [`Self::legacy_mul`]'s flush. Made once per block
    /// and value: a program multiplies one value by many in a row (a
    /// transform's rows, a normalizer), and the test is the same each time.
    fn exponent_zero(&mut self, v: V) -> V {
        let key = (self.cur, v);
        if let Some(&z) = self.tested.get(&key) {
            return z;
        }
        let c = self.cur;
        let z = if self.daz(&[v]) {
            // A host that reads denormals as zeros answers with one compare
            // ([`Self::daz`], Apple GPUs): a denormal is its zero, so a zero
            // compare is the exponent test (and NaN, which is no zero, is no
            // flush, as the ordered compare says).
            let zero = self.s.m.f32(0);
            self.s.m.cmp(c, pred::OEQ, v, zero)
        } else {
            let exp = self.s.m.i32(0x7F80_0000);
            let bits = self.as_int(v);
            let e = self.s.m.bin(c, Bin::And, bits, exp);
            let izero = self.s.m.i32(0);
            self.s.m.cmp(c, pred::EQ, e, izero)
        };
        self.tested.insert(key, z);
        z
    }
}

/// Per DXIL block, the values [`Lower::exponent_zero`] found to hold no
/// exponent bit, by value: one test answers for every multiply of them in
/// the block.
pub(super) type Tested = Map<(usize, V), V>;
