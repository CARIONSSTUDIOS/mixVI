//! larp's lane pairs (GIMZZY build, `Rule::LanePairs`): a wave64 compute
//! program lowered as the console runs it, every branch on a lane mask taken
//! by the whole wave (`structure::structure_wide`), then rewritten so that
//! each 32-lane host wave carries a whole console wave
//! (`bitcode::pairs`, `Shader::pair_lanes`).

use super::halves_local_tests::{PROLOGUE, S_ENDPGM, native, sop1, store};
use super::lower;
use crate::{gfx10, io, ir, resource, structure};

const EXEC: u8 = 126;
/// `s_mov_b64 s[2:3], exec` and `s_mov_b64 exec, s[2:3]`: save and restore.
const SAVE_EXEC: u32 = sop1(2, 0x04, EXEC);
const RESTORE_EXEC: u32 = sop1(EXEC, 0x04, 2);
/// `v_cmpx_lt_u32 exec, 5, v0`: lanes 6 and up.
const NARROW_EXEC: u32 = 0x7DA2_0085;
/// `v_mov_b32 v1, 1`, `v_mov_b32 v3, 0`.
const V1_IS_1: u32 = 0x7E02_0281;
const V3_IS_0: u32 = 0x7E06_0280;

/// `op` behind an `s_cbranch_execz` that the lanes `EXEC` keeps leave over,
/// with v2 stored.
fn in_a_branch(op: &[u32]) -> Vec<u32> {
    let mut w = PROLOGUE.to_vec();
    w.extend([V1_IS_1, V3_IS_0, SAVE_EXEC, NARROW_EXEC, 0xBF88_0000 | op.len() as u32]);
    w.extend_from_slice(op);
    w.extend([RESTORE_EXEC]);
    w.extend(store(2, 0));
    w.push(S_ENDPGM);
    w
}

/// `v_mbcnt_lo_u32_b32 v2, -1, 0` and `v_mbcnt_hi_u32_b32 v2, -1, v2`: the
/// lane's number in the console wave, which crosses the 32-lane halves.
const MBCNT: [u32; 4] = [0xD765_0002, 0x0001_00C1, 0xD766_0002, 0x0002_04C1];

fn words(op: &[u32]) -> Vec<u8> {
    op.iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// The program `words` (one group of `threads`) in the lane-pairs form.
fn paired(words: &[u32], threads: u32) -> Result<lower::Lowered, crate::ShaderError> {
    let native = native(words, threads, 0);
    let p = ir::build(&native.code, true, native.vgprs).expect("ir::build");
    let per_lane = structure::structure(&p).expect("structure");
    let wide = (0..p.blocks.len())
        .filter(|&b| per_lane.wave_any.get(b).copied().flatten().is_some())
        .collect();
    let st = structure::structure_wide(&p, &wide)?;
    let res = resource::track(&p, &native.layout, native.stage, Some(&st))?;
    let io = io::raise(&p, &native).expect("io::raise");
    lower::with_lane_pairs(|| {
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
            narrow_waves: false,
            halves_local: lower::HalvesLocal::default(),
            mac: Default::default(),
            host_wave32: false,
        })
    })
}

#[test]
fn the_lane_count_is_what_its_comment_says() {
    let mut code = MBCNT.to_vec();
    code.push(S_ENDPGM);
    let all = gfx10::decode(&words(&code))
        .expect("decodes")
        .iter()
        .map(|i| i.text(true))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(all.contains("v_mbcnt_lo_u32_b32 v2, -1, 0"), "{all}");
    assert!(all.contains("v_mbcnt_hi_u32_b32 v2, -1, v2"), "{all}");
}

/// The execz branch around the lane count is one the wave takes together:
/// the structurizer says how the console decides it.
#[test]
fn an_execz_branch_is_decided_by_every_lane() {
    let native = native(&in_a_branch(&MBCNT), 64, 0);
    let p = ir::build(&native.code, true, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    // `s_cbranch_execz`: taken when no lane's bit is set (every lane's
    // `when` holds)
    assert!(st.wave_any.contains(&Some(false)), "{:?}", st.wave_any);
}

/// A console wave in one host wave of 32 lanes: the lane count, read
/// across the halves, needs no exchange between host waves.
#[test]
fn a_lane_count_in_a_branch_pairs_into_32_lane_waves() {
    let l = paired(&in_a_branch(&MBCNT), 64).unwrap_or_else(|e| panic!("refused: {e}"));
    assert_eq!(l.wave_size, Some(32));
    assert!(l.wave_ops);
    assert_eq!(l.exchanges, 0);
}

/// Two console waves in a group: each is one host wave, which takes its
/// console wave's number from a counter in group memory.
#[test]
fn a_group_of_two_console_waves_pairs_too() {
    let mut w = PROLOGUE.to_vec();
    w.extend(MBCNT);
    w.extend(store(2, 0));
    w.push(S_ENDPGM);
    let l = paired(&w, 128).unwrap_or_else(|e| panic!("refused: {e}"));
    assert_eq!(l.wave_size, Some(32));
}

/// Group memory is the console wave's own: the pairing refuses it, and the
/// program keeps its other forms.
#[test]
fn group_memory_is_refused() {
    let mut w = PROLOGUE.to_vec();
    w.extend([V1_IS_1, V3_IS_0]);
    w.extend(MBCNT);
    w.extend(store(2, 0));
    w.push(S_ENDPGM);
    let native = native(&w, 64, 256);
    let p = ir::build(&native.code, true, native.vgprs).expect("ir::build");
    let st = structure::structure(&p).expect("structure");
    let res = resource::track(&p, &native.layout, native.stage, Some(&st)).expect("track");
    let io = io::raise(&p, &native).expect("io::raise");
    let r = lower::with_lane_pairs(|| {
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
            narrow_waves: false,
            halves_local: lower::HalvesLocal::default(),
            mac: Default::default(),
            host_wave32: false,
        })
    });
    assert!(r.is_err(), "group memory paired");
}
