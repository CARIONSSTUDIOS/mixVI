//! Paired wave64 lowering (`Options::paired_waves`, `lower::paired`): a
//! console wave of 64 lanes runs in one 32-lane host wave, each host thread
//! executing console lanes `n` and `n + 32`.
//!
//! Every program here reads across the console wave's two 32-lane halves, so
//! with the halves' own settings off (`halves_local`, `halves_shared_lds`,
//! `halves_exchange`, `halves_walk`, `halves_whole_wave`) the translation
//! refuses it, naming the read: those settings either approximate half of the
//! wave alone or stage values between host waves through LDS and barriers.
//! With `paired_waves` the same programs translate with no threadgroup barrier
//! and no shared memory at all — the 64 lanes of a console wave are in one
//! host wave, so a ballot, a lane read, a reduction or an intra-wave LDS
//! access is the console's without anything crossing between host waves.
//!
//! The translation tests run on any host. No GPU test: the values are the
//! console's by construction (lane `n` and lane `n + 32` are the same host
//! thread's two console lanes), and the Windows runs that would check them
//! need the title's programs.

use super::halves_local_tests::{
    PROLOGUE, S_ENDPGM, V16_IS_32_TIMES_V0, native, shared_lds, sop1, store, v, vop1, vop2, vop3,
    k,
};
use super::whole_wave_tests::{in_an_if, whole_wave_value_read_after};
use super::{Options, PairedWaves, PairedWavesOutcome, take_paired_waves};

const EXEC: u8 = 126;
/// `s_mov_b64 s[2:3], exec` and back.
const SAVE: u32 = sop1(2, 0x04, EXEC);
const RESTORE: u32 = sop1(EXEC, 0x04, 2);
/// `v_cmpx_lt_u32 exec, 29, v0`: the lanes inside are those from 30 on.
const INSIDE: u32 = 0x7DA2_009D;
/// `s_cbranch_execz` over `n` words.
const fn execz(n: u32) -> u32 {
    0xBF88_0000 | n
}
const S_WAITCNT_LGKM: u32 = 0xBF8C_C07F;
/// `s_barrier`.
const S_BARRIER: u32 = 0xBF8A_0000;
const V_READLANE_B32: u16 = 0x360;
const V_ADD_NC_U32: u8 = 0x25;
const DPP: u16 = 0xFA;

/// The second word of a DPP instruction: `vsrc0` fetched as `ctrl` says,
/// every row and bank written.
const fn dpp16(vsrc0: u8, ctrl: u16) -> u32 {
    0xFF00_0000 | (ctrl as u32) << 8 | vsrc0 as u32
}

/// `s_or_saveexec_b64 s[18:19], -1` and `v_cndmask_b32 v1, 0, v0, s[18:19]`:
/// EXEC made every lane, and `v1` the thread id of each of the 64 lanes.
const WIDE_THREAD_ID: [u32; 3] = [
    sop1(18, 0x25, 193),
    // v_cndmask_b32 v1, 0, v0, s[18:19]
    0xD501_0002,
    0x004A_0080,
];

/// `s_mov_b64 exec, s[18:19]` back.
const NARROW_BACK: u32 = sop1(EXEC, 0x04, 18);

/// [`body`] run by the lanes under an `s_cbranch_execz` skip inside a
/// narrowed EXEC (those from 30 on), the whole wave's code opening EXEC for
/// itself, its `s12` stored after the `if` — the shape of the title's ray
/// binning, where the value a wave's code leaves is read after the branch.
fn inside_an_if(body: &[u32]) -> Vec<u32> {
    let mut w = PROLOGUE.to_vec();
    w.extend([V16_IS_32_TIMES_V0, SAVE, INSIDE, execz(body.len() as u32 - 1)]);
    w.extend(body);
    w.extend([RESTORE, vop1(4, 0x01, 12)]); // v4 = s12
    w.extend(store(4, 0));
    w.push(S_ENDPGM);
    w
}

/// A lane read across the halves: lane 40's thread id (40 on the console),
/// which is in the upper half of the console wave.
fn a_lane_read() -> Vec<u32> {
    let mut body = WIDE_THREAD_ID.to_vec();
    body.extend(vop3(12, V_READLANE_B32, v(1), k(40), 0)); // v_readlane_b32 s12, v1, 40
    body.push(NARROW_BACK);
    inside_an_if(&body)
}

/// A wave sum: the sum of the thread ids of the wave's 64 lanes (2,016 on the
/// console), as the console compiler expands it — within quads, rows of 16 and
/// the two rows of a half by DPP and `v_permlanex16_b32`, then one lane of
/// each half added.
fn a_wave_sum() -> Vec<u32> {
    let mut body = WIDE_THREAD_ID.to_vec();
    // quad_perm:[1,0,3,2], quad_perm:[2,3,0,1], row_xmask:4, row_xmask:8
    for ctrl in [0x00B1u16, 0x004E, 0x0164, 0x0168] {
        body.push(vop2(1, V_ADD_NC_U32, DPP, 1)); // v_add_nc_u32 v1, v1, v1 (DPP)
        body.push(dpp16(1, ctrl));
    }
    body.extend(vop3(2, 0x378, v(1), k(0), k(0))); // v_permlanex16_b32 v2, v1, 0, 0
    body.push(vop2(1, V_ADD_NC_U32, v(2), 1)); // v_add_nc_u32 v1, v2, v1
    body.extend(vop3(12, V_READLANE_B32, v(1), k(0), 0)); // v_readlane_b32 s12, v1, 0
    body.extend(vop3(13, V_READLANE_B32, v(1), k(32), 0)); // v_readlane_b32 s13, v1, 32
    body.push(vop2(12, V_ADD_NC_U32, 12, 13)); // v_add_nc_u32 s12, s13, s12
    body.push(NARROW_BACK);
    inside_an_if(&body)
}

/// LDS shared by the group behind the program's own `s_barrier`, and beside
/// it a lane read across the halves: the lanes from 30 on run the wave's code
/// under an `s_cbranch_execz` skip and read lane 40's thread id (the upper
/// half's), then every lane writes its lane number at `4 * tid`, the barrier
/// orders the writes, and every lane reads its slot back.
fn lds_and_a_lane_read() -> Vec<u32> {
    let body: Vec<u32> = WIDE_THREAD_ID
        .iter()
        .copied()
        .chain(vop3(12, V_READLANE_B32, v(1), k(40), 0)) // v_readlane_b32 s12, v1, 40
        .chain([NARROW_BACK])
        .collect();
    let mut w = PROLOGUE.to_vec();
    w.extend([V16_IS_32_TIMES_V0, SAVE, INSIDE, execz(body.len() as u32 - 1)]);
    w.extend(body);
    w.push(RESTORE);
    // The group's own LDS, ordered by its own barrier.
    w.extend([
        0x3404_0082, // v_lshlrev_b32 v2, 2, v0
        0xD765_0001,
        0x0001_00C1, // v_mbcnt_lo_u32_b32 v1, -1, 0
        0xD834_0000,
        0x0000_0102, // ds_write_b32 v2, v1
        S_WAITCNT_LGKM,
        S_BARRIER,
        0xD8D8_0000,
        0x0300_0002, // ds_read_b32 v3, v2
        S_WAITCNT_LGKM,
    ]);
    w.extend(store(3, 0));
    w.push(vop1(5, 0x01, 12)); // v_mov_b32 v5, s12
    w.extend(store(5, 4));
    w.push(S_ENDPGM);
    w
}

/// `words` translated for a host of 32-lane waves with `paired_waves` as
/// given and the halves' own settings off.
fn run(words: &[u32], threads: u32, lds_bytes: u32, paired: bool) -> Result<super::HostShader, String> {
    let n = native(words, threads, lds_bytes);
    let bytes = crate::dxbc::build(&[]);
    let c = crate::dxbc::Container::parse(&bytes).expect("container");
    let p = crate::ir::build(&n.code, n.wave64, n.vgprs).expect("ir::build");
    let st = crate::structure::structure(&p).expect("structure");
    let res =
        crate::resource::track(&p, &n.layout, n.stage, Some(&st)).expect("resource::track");
    let io = crate::io::raise(&p, &n).expect("io::raise");
    let _ = take_paired_waves();
    super::emit_with(
        &c,
        &n,
        &p,
        &st,
        &io,
        &res,
        Options {
            host_wave32: true,
            narrow_waves: true,
            paired_waves: paired,
            ..Default::default()
        },
    )
    .map_err(|e| e.to_string())
}

/// The host threads a group of `threads` console threads runs in: 32 a
/// console wave, one console wave a host wave.
fn host_threads(threads: u32) -> u32 {
    threads.div_ceil(64) * 32
}

/// [`run`] with the switch on: the shader, and what the switch reported
/// (`None` where it had nothing to do).
fn paired(
    words: &[u32],
    threads: u32,
    lds_bytes: u32,
) -> (super::HostShader, Option<PairedWaves>) {
    let _ = take_paired_waves();
    let shader = run(words, threads, lds_bytes, true).expect("paired_waves translates it");
    (shader, take_paired_waves())
}

/// [`paired`] where the switch applies: what it reported.
fn reported(words: &[u32], threads: u32, lds_bytes: u32) -> PairedWaves {
    paired(words, threads, lds_bytes)
        .1
        .expect("the switch reported this program")
}

/// A 64-lane ballot (`s_bcnt1_i32_b64` of the wave's EXEC) and a first-lane
/// read of a value the wave's code wrote, read after the branch: one host
/// wave per console wave answers both, so the translation has no threadgroup
/// barrier and no shared memory.
#[test]
fn a_64_lane_ballot_pairs_up_without_barriers() {
    assert!(run(&in_an_if(), 128, 0, false).is_err(), "the halves alone refuse it");
    let (shader, waves) = paired(&in_an_if(), 128, 0);
    let waves = waves.expect("the switch reported this program");
    assert_eq!(waves.waves, PairedWavesOutcome::Paired(host_threads(128)));
    assert_eq!(waves.barriers, 0, "no threadgroup barrier");
    assert!(!waves.shared, "no shared memory");
    assert!(!shader.dxil.is_empty());
}

/// A lane read across the halves: lane 40's thread id, read by every lane.
#[test]
fn a_lane_read_across_the_halves_pairs_up() {
    assert!(run(&a_lane_read(), 128, 0, false).is_err(), "the halves alone refuse it");
    let waves = reported(&a_lane_read(), 128, 0);
    assert_eq!(waves.waves, PairedWavesOutcome::Paired(host_threads(128)));
    assert_eq!(waves.barriers, 0);
    assert!(!waves.shared);
}

/// A 64-lane wave sum: DPP across quads and rows, then one lane of each half
/// added. Half-local lowering answers each half's total, not the wave's.
#[test]
fn a_wave_sum_pairs_up() {
    assert!(run(&a_wave_sum(), 128, 0, false).is_err(), "the halves alone refuse it");
    let waves = reported(&a_wave_sum(), 128, 0);
    assert_eq!(waves.waves, PairedWavesOutcome::Paired(host_threads(128)));
    assert_eq!(waves.barriers, 0);
    assert!(!waves.shared);
}

/// The group's own LDS behind its own `s_barrier`: paired lowering keeps the
/// program's barrier — it orders waves of the group against each other — and
/// adds none of its own.
#[test]
fn lds_with_the_programs_own_barrier_keeps_that_barrier_only() {
    let words = lds_and_a_lane_read();
    assert!(run(&words, 128, 512, false).is_err(), "the halves alone refuse it");
    let waves = reported(&words, 128, 512);
    assert_eq!(waves.waves, PairedWavesOutcome::Paired(host_threads(128)));
    assert_eq!(
        waves.group_barriers, 1,
        "the program's own s_barrier, and nothing more"
    );
    assert!(waves.shared, "the program's own LDS stays");
    assert_eq!(
        waves.barriers, 3,
        "and two group-shared memory fences around the LDS write, which no thread waits at"
    );
}

/// A group of 100 threads is not a whole number of console waves: the host
/// runs two 32-thread waves (128 console threads) and the padded lanes start
/// with EXEC off, so the extra lanes write nothing.
#[test]
fn a_group_that_is_not_a_multiple_of_64_pads_to_whole_host_waves() {
    assert!(run(&a_lane_read(), 100, 0, false).is_err(), "the halves alone refuse it");
    let waves = reported(&a_lane_read(), 100, 0);
    assert_eq!(waves.waves, PairedWavesOutcome::Paired(host_threads(100)));
    assert_eq!(host_threads(100), 64, "two console waves, two host waves");
    assert_eq!(waves.barriers, 0);
    assert!(!waves.shared);
}

/// A program the halves already lower exactly is left exactly as it was: the
/// switch takes precedence over the halves' approximations, not over a
/// lowering that needs nothing from it.
#[test]
fn a_program_that_already_translates_is_left_alone() {
    let words = shared_lds();
    let before = run(&words, 128, 512, false).expect("strict lowering");
    let after = run(&words, 128, 512, false).expect("again");
    assert_eq!(before.dxil, after.dxil);
    let (on, waves) = paired(&words, 128, 512);
    assert_eq!(waves, None, "nothing to report: it did not need pairing");
    assert_eq!(on.dxil, before.dxil, "the same shader");
}

/// A group of more console threads than one wave: every console wave of the
/// group pairs on its own, so a 512-thread group runs 256 host threads.
#[test]
fn every_console_wave_of_the_group_pairs_up() {
    let waves = reported(&a_lane_read(), 512, 0);
    assert_eq!(waves.waves, PairedWavesOutcome::Paired(host_threads(512)));
    assert_eq!(host_threads(512), 256);
    assert_eq!(waves.barriers, 0);
}

/// The first-lane read of a value written inside the wave's code
/// (`whole_wave_value_read_after`) pairs up too: the read is of a lane of the
/// same host wave.
#[test]
fn a_first_lane_read_of_a_paired_wave_pairs_up() {
    assert!(run(&whole_wave_value_read_after(), 128, 0, false).is_err());
    let waves = reported(&whole_wave_value_read_after(), 128, 0);
    assert_eq!(waves.waves, PairedWavesOutcome::Paired(host_threads(128)));
    assert_eq!(waves.barriers, 0);
    assert!(!waves.shared);
}
