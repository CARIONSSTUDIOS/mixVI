//! The BVH intersection's translation, on any host: a synthetic wave32
//! program running `image_bvh64_intersect_ray`, the module the lowering makes
//! of it, and what that module holds. The device runs of the same program
//! (on a Windows GPU or WARP) are `bvh_tests`.

use super::lower;
#[cfg(windows)]
use super::HostShader;
#[cfg(windows)]
use super::validator;
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{io, ir, resource, structure};

// ---- the program, and the module its lowering makes ----

/// SOP1 `s_mov_b32 sdst, src0`.
fn s_mov(sdst: u8, src0: u8) -> u32 {
    0xBE80_0000 | u32::from(sdst) << 16 | 0x03 << 8 | u32::from(src0)
}

/// SOP2 `op sdst, src0, src1`.
fn sop2(op: u32, sdst: u8, src0: u8, src1: u8) -> u32 {
    0x8000_0000 | op << 23 | u32::from(sdst) << 16 | u32::from(src1) << 8 | u32::from(src0)
}

const LITERAL: u8 = 255;

/// A synthetic wave32 program of 256 threads: lane n reads its ray from the
/// root SRV at s[0:1] (16 dwords at byte 64n: pointer, extent, origin,
/// direction, inverse direction, pointer high), intersects it with a
/// descriptor based at that SRV, and stores the four dwords to the raw UAV
/// at table entry 0 (s2), at byte 16n.
fn program(wide: bool) -> Vec<u32> {
    let global_load_x4 =
        |vdst: u32, offset: u32| [0x37 << 26 | 0x0E << 18 | 2 << 14 | offset, 1 | vdst << 24];
    let mut w = vec![
        s_mov(3, 0x80),
        // s_load_dwordx4 s[8:11], s[2:3], 0
        0x3D << 26 | 0x02 << 18 | 8 << 6 | 2 >> 1,
        125 << 25,
        // v_lshlrev_b32 v1, 6, v0
        0x1A << 25 | 1 << 17 | 256 << 9 | (128 + 6),
    ];
    for (k, v) in [2, 6, 10].into_iter().enumerate() {
        w.extend(global_load_x4(v, 16 * k as u32));
    }
    w.extend([
        sop2(0x21, 12, 0, 128 + 8),  // s_lshr_b64 s[12:13], s[0:1], 8
        sop2(0x10, 13, 13, LITERAL), // s_or_b32 s13, s13, 0x80000000
        0x8000_0000,
        s_mov(14, 193), // -1
        // Type 8, barycentrics, the page-size hint, no bound.
        s_mov(15, LITERAL),
        8 << 28 | 1 << 24 | 1 << 27 | 0x3FF,
    ]);
    // Result v[20:23], descriptor s[12:15].
    let rest = 20 << 8 | (12 >> 2) << 16;
    if wide {
        // NSA: pointer low, high, then the ray from v3.
        let regs = [2u32, 13, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        w.extend([0xF19C_9F07, rest | regs[0]]);
        for k in 0..3 {
            let reg = |j: usize| regs.get(1 + 4 * k + j).map_or(0, |r| r << (8 * j));
            w.push((0..4).map(reg).fold(0, |a, b| a | b));
        }
    } else {
        w.extend([0xF198_9F01, rest | 2]);
    }
    w.extend([
        // v_lshlrev_b32 v1, 4, v0
        0x1A << 25 | 1 << 17 | 256 << 9 | (128 + 4),
        // buffer_store_dwordx4 v[20:23], v1, s[8:11], 0 offen
        0x38 << 26 | 0x1E << 18 | 1 << 12,
        0x80 << 24 | (8 >> 2) << 16 | 20 << 8 | 1,
        0xBF81_0000, // s_endpgm
    ]);
    w
}

#[cfg(windows)]
pub(super) fn build(wide: bool, memory: bool) -> HostShader {
    build_with(wide, memory, Default::default())
}

/// [`build`] with the Mac line's settings `mac`.
#[cfg(windows)]
pub(super) fn build_with(wide: bool, memory: bool, mac: lower::Mac) -> HostShader {
    let lowered = lowered_with(wide, memory, mac);
    let shader = HostShader {
        stage: HwStage::Cs,
        dxil: lowered.dxil,
        user_data: lowered.user_data,
        samplers: lowered.samplers,
        static_samplers: Vec::new(),
        root_cbvs: lowered.root_cbvs,
        root_srvs: lowered.root_srvs,
        root_uavs: lowered.root_uavs,
        root_srv_bytes: lowered.root_srv_bytes,
        memory: lowered.memory,
        memory_writes: lowered.memory_writes,
        view_addresses: lowered.view_addresses,
        heap: lowered.heap,
        heap_writes: lowered.heap_writes,
        view_marks: lowered.view_marks,
        host_reads: Default::default(),
    };
    // The validator needs dxil.dll, which only the Windows side has.
    #[cfg(windows)]
    if let Ok(mut v) = validator::Validator::load(validator::Validator::default_path().as_deref())
    {
        v.validate(&mut shader.dxil.clone())
            .expect("DXIL validation failed");
    } else {
        eprintln!("no dxil.dll; validation skipped");
    }
    shader
}

/// [`build`]'s lowering itself, which also says what the module it wrote
/// holds ([`lower::Shape`]).
fn lowered_with(wide: bool, memory: bool, mac: lower::Mac) -> lower::Lowered {
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 32,
        layout: vec![
            RootParam {
                root: if memory {
                    RootType::Constants
                } else {
                    RootType::Descriptor
                },
                table_offset_dwords: 0,
                sgprs: 2,
                base_register: 0,
                user_data: 0,
                slot: 0,
            },
            RootParam {
                root: RootType::Table,
                table_offset_dwords: 0,
                sgprs: 1,
                base_register: 0,
                user_data: 2,
                slot: 1,
            },
        ],
        used: vec![
            UsedResource {
                kind: ResourceType::Srv,
                root: RootType::Descriptor,
                table_offset_dwords: 0,
                lower_bound: 0,
                stride: 0,
                dwords: 4,
                user_data: 0,
                slot: 0,
            },
            UsedResource {
                kind: ResourceType::Uav,
                root: RootType::Table,
                table_offset_dwords: 0,
                lower_bound: 0,
                stride: 0,
                dwords: 4,
                user_data: 2,
                slot: 1,
            },
        ],
        io: StageIo::Cs(ComputeIo {
            rsrc2: 3 << 1,
            threads: [256, 1, 1],
        }),
        code: program(wide).iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("track");
    assert_eq!(
        res.descriptors
            .iter()
            .any(|d| matches!(d.source, resource::Source::Built { .. })),
        !memory,
        "the BVH's base traced to the root SRV, or read from the operand"
    );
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
        atomic_locks: false,
        atomic_lock_rounds: false,
        atomic_umax: false,
        bias_as_gradients: false,
        host_wave32: false,
        narrow_waves: false,
        halves_local: Default::default(),
        mac,
        view_marks: false,
    })
    .expect("lower")
}

/// The node type a program tests is its node pointer's low three bits at run
/// time, so a program holds both tests; what the guard changes is which of
/// them runs. With it (`lower::Mac::bvh_branch_guard`,
/// `VICTORY_BVH_BRANCH_GUARD`) the box test is in a block reached only
/// through the branch on the box types and the triangle test in one reached
/// only through the branch on the triangle types (`bvh_lanes`), so a triangle
/// node runs no box test and a box node no triangle test. Without it, one
/// block holds both.
#[test]
fn the_node_type_guard_puts_the_two_tests_in_their_own_blocks() {
    let shape = |on: bool| {
        let mac = lower::Mac { bvh_branch_guard: on, ..Default::default() };
        lowered_with(false, true, mac).shape
    };
    let (off, on) = (shape(false), shape(true));
    // Two guarded regions: a block each for the two tests and one each for
    // the values they merge into.
    assert_eq!(on.blocks, off.blocks + 4, "{on:?} then {off:?}");
    assert_eq!(on.branches, off.branches + 2, "{on:?} then {off:?}");
    // The module holds the same instructions either way - the guard only says
    // which of them a lane runs (the two `select`s of `bvh_lanes` go, the phis
    // of the two merges come).
    assert_eq!(on.instructions, off.instructions, "{on:?} then {off:?}");
    // And the work really is in two blocks: instead of the one long block
    // that held both tests there are two, and neither is as long as it.
    let biggest = |s: &lower::Shape| s.sizes.iter().copied().max().unwrap_or(0);
    assert_eq!(biggest(&off), 683, "{off:?}");
    assert_eq!(biggest(&on), 450, "{on:?}");
    let long = |s: &lower::Shape| s.sizes.iter().filter(|&&n| n > 100).count();
    assert_eq!(long(&off), 1, "one block holds both tests: {off:?}");
    assert_eq!(long(&on), 2, "a block each: {on:?}");
}

/// With the switch off the module is the one the emitter wrote before the
/// guard: the two tests in one block, selected between by two `select`s. The
/// numbers are the ones this program's module was measured at before
/// `bvh_branch_guard` existed.
#[test]
fn without_the_node_type_guard_the_module_is_what_it_was() {
    let mac = lower::Mac { bvh_branch_guard: false, ..Default::default() };
    let shape = lowered_with(false, true, mac).shape;
    assert_eq!(
        (shape.blocks, shape.instructions, shape.branches),
        (15, 1113, 7),
        "{shape:?}"
    );
}
