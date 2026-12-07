//! mac: which 16 bits the strand hair's width path reads.
//!
//! `VS_HairStrandGeometry` (`1df91ec81a678fd0`, its text in
//! `~/MIXVI-runs/vishair/hairstrand.vs.txt`) composes the ribbon width out of
//! two half floats, and each instruction on that path picks its half in one
//! of three ways:
//!
//! | at | text | how the half is chosen |
//! | --- | --- | --- |
//! | `0x0084` | `s_lshr_b32 s9, s12, 16` | a scalar shift: the high half of the draw's third root constant |
//! | `0x02b4` | `v_cvt_f32_f16 v8, s9` | a plain `VOP1`, no `op_sel`, no SDWA: the low half of `s9`, which is what the shift left there |
//! | `0x02ec` | `v_cvt_f32_f16 v2, v2` | a plain `VOP1` on the record's own dword: its low half (the strand's thickness) |
//! | `0x01bc` | `v_cvt_f32_u32 v4, v5 src0_sel:WORD_0` | SDWA's word select, spelled out |
//!
//! The console reads the *low* half in the plain forms and SDWA
//! `WORD_0`/`WORD_1` in the spelled-out ones, so a port that read the other
//! half - or that dropped a select - would scale every ribbon by a factor of
//! two or of nothing at all. These tests pin what a translation does on the
//! host: the two spellings of "the low half" are one module, `WORD_1` is
//! another (the select is honoured, not dropped), and each form decodes with
//! the select the console's own code carries.
//!
//! What they cannot say is the number a half works out to: DXIL runs only on
//! the host's GPU (`f16_host_tests`' `gpu` module is that measurement).

use super::lower::{self, Mac};
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{gfx10, io, ir, resource, structure};

const S_ENDPGM: u32 = 0xBF81_0000;

/// `buffer_store_dword v0, off, s[8:11], 0`.
const STORE_V0: [u32; 2] = [0x38 << 26 | 0x1C << 18, 0x80 << 24 | 2 << 16];

const fn v(n: u8) -> u16 {
    256 + n as u16
}

const fn s(n: u8) -> u16 {
    n as u16
}

/// An inline integer constant 0..=64.
const fn int(n: u8) -> u16 {
    128 + n as u16
}

/// `s_mov_b32 s<sdst>, <src0>`.
const fn s_mov_b32(sdst: u8, src0: u8) -> u32 {
    0xBE80_0000 | (sdst as u32) << 16 | 0x03 << 8 | src0 as u32
}

/// `s_load_dwordx4 s[dst:dst+3], s[base:base+1], 0`.
const fn s_load_dwordx4(dst: u8, base: u8) -> [u32; 2] {
    [
        0x3D << 26 | 0x02 << 18 | (dst as u32) << 6 | (base as u32 >> 1),
        125 << 25,
    ]
}

/// VOP1 `op vdst, src0`.
const fn vop1(op: u16, vdst: u8, src0: u16) -> u32 {
    0x7E00_0000 | (vdst as u32) << 17 | (op as u32) << 9 | (src0 as u32 & 0x1FF)
}

/// SOP2 `op sdst, ssrc0, ssrc1` (`ssrc1` an SGPR or an inline constant).
const fn sop2(op: u16, sdst: u8, src0: u8, src1: u16) -> u32 {
    0x8000_0000
        | (op as u32) << 23
        | (sdst as u32) << 16
        | (src1 as u32 & 0xFF) << 8
        | (src0 as u32 & 0xFF)
}

/// `s_lshr_b32 s<sdst>, s<src0>, <n>`.
const fn shr(sdst: u8, src0: u8, n: u8) -> u32 {
    sop2(0x020, sdst, src0, int(n))
}

/// The VOP1 `word` with SDWA's word select (4 `WORD_0`, 5 `WORD_1`) and a
/// dword destination - how the console spells `src0_sel:WORD_n`.
const fn sdwa(word: u32, src0: u8, sel: u8) -> [u32; 2] {
    [
        word & !0x1FF | 0xF9,
        src0 as u32 | 6 << 8 | (sel as u32) << 16,
    ]
}

/// The instructions' text, as the port decodes and prints them.
fn text(words: &[u32]) -> String {
    let code: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    gfx10::decode(&code)
        .expect("decodes")
        .iter()
        .map(|i| i.text(true))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A one-thread compute program: the root constants `s0..s3` in `v1..v4`,
/// `body` (its result in `v0`), `v0` stored through the view in the table at
/// `s4` (the layout is `f16_host_tests`', which is what a title's program
/// looks like to `lower`).
fn lowered(body: &[u32]) -> Vec<u8> {
    let mut words = vec![s_mov_b32(5, 0x80)];
    words.extend(s_load_dwordx4(8, 4));
    words.extend((0..4).map(|i| vop1(0x001, i + 1, s(i))));
    words.push(vop1(0x001, 0, int(0))); // v0 = 0
    words.extend_from_slice(body);
    words.extend(STORE_V0);
    words.push(S_ENDPGM);
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 16,
        layout: vec![
            RootParam {
                root: RootType::Constants,
                table_offset_dwords: 0,
                sgprs: 4,
                base_register: 0,
                user_data: 0,
                slot: 0,
            },
            RootParam {
                root: RootType::Table,
                table_offset_dwords: 0,
                sgprs: 1,
                base_register: 0,
                user_data: 4,
                slot: 1,
            },
        ],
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
            rsrc2: 5 << 1,
            threads: [1, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("track");
    let io = io::raise(&p, &native).expect("io::raise");
    lower::lower(&lower::Parts {
        native: &native,
        p: &p,
        st: &st,
        io: &io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
        view_marks: false,
        atomic_locks: false,
        atomic_lock_rounds: false,
        atomic_umax: false,
        bias_as_gradients: false,
        host_wave32: false,
        narrow_waves: false,
        halves_local: Default::default(),
        mac: Mac::default(),
    })
    .expect("lower")
    .dxil
}

/// The two ways the console writes "the low half of a VGPR" - a plain `VOP1`
/// and SDWA `WORD_0` - are one translation, so the half the record's own
/// thickness and every other plain conversion on this path read is the low
/// one and nothing about the encoding changes it.
#[test]
fn the_two_spellings_of_the_low_half_translate_the_same() {
    let plain = lowered(&[vop1(0x00B, 0, v(1))]); // v_cvt_f32_f16 v0, v1
    let word0 = lowered(&sdwa(vop1(0x00B, 0, 0), 1, 4)); // v_cvt_f32_f16 v0, v1 src0_sel:WORD_0
    assert_eq!(plain, word0, "the low half's two spellings differ");
}

/// SDWA's `WORD_1` is the other half, and the translation says so.
#[test]
fn the_high_half_is_a_different_translation() {
    let word0 = lowered(&sdwa(vop1(0x00B, 0, 0), 1, 4)); // src0_sel:WORD_0
    let word1 = lowered(&sdwa(vop1(0x00B, 0, 0), 1, 5)); // src0_sel:WORD_1
    assert_ne!(word0, word1, "the word select is dropped");
}

/// The width seed is an SGPR with no select of its own: the shift at `0x0084`
/// is the whole of it, and the program's conversion lowers.
#[test]
fn the_width_seed_carries_its_half_in_the_shift() {
    let decoded = text(&[shr(1, 0, 16), vop1(0x00B, 0, s(1)), S_ENDPGM]);
    assert!(
        decoded.contains("s_lshr_b32 s1, s0, 16\nv_cvt_f32_f16 v0, s1"),
        "{decoded}"
    );
    assert!(!decoded.contains("sel_hi"), "{decoded}");
    assert!(!decoded.contains("src0_sel"), "{decoded}");
    // And it translates: the same two instructions the vertex program has.
    lowered(&[shr(1, 0, 16), vop1(0x00B, 0, s(1))]);
}

/// The record's own half (`0x02ec`) is a plain `VOP1` on the loaded dword:
/// the low 16 bits, with nothing naming the other half.
#[test]
fn the_records_own_half_reads_as_a_plain_low_half() {
    let decoded = text(&[vop1(0x00B, 2, v(2)), S_ENDPGM]);
    assert!(decoded.contains("v_cvt_f32_f16 v2, v2"), "{decoded}");
    assert!(!decoded.contains("sel_hi"), "{decoded}");
    assert!(!decoded.contains("src0_sel"), "{decoded}");
}
