//! The interface types of a lowering: what it is given and what it made.
//!
//! Beside `lower.rs` rather than in it: the file is at the asset policy's
//! 512 KiB limit.

use super::*;

#[cfg(test)]
pub(crate) struct TypedBufferCalls {
    /// Blocks with `bufferLoad.f32` and `bufferLoad.i32` calls.
    pub loads: [Vec<usize>; 2],
    /// Blocks with `bufferStore.f32` and `bufferStore.i32` calls.
    pub stores: [Vec<usize>; 2],
}

/// What the DXIL of a program holds, counted before it is written out.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Shape {
    pub blocks: usize,
    pub instructions: usize,
    pub branches: usize,
    /// Instructions per block, in the module's block order.
    pub sizes: Vec<usize>,
    /// The blocks of the `atomicBinOp` calls (0 is the entry).
    pub atomics: Vec<usize>,
    /// `rawBufferLoad` calls.
    pub loads: usize,
}

pub(crate) struct Lowered {
    pub dxil: Vec<u8>,
    /// Bit n: immediate sampler n is a comparison sampler.
    pub cmp_samplers: u64,
    pub root_cbvs: Vec<u8>,
    pub root_srvs: Vec<u8>,
    pub root_uavs: Vec<u8>,
    pub root_srv_bytes: Vec<(u8, u32)>,
    /// Reads title memory at computed addresses (the page table).
    pub memory: bool,
    /// Writes there (the written-pages bitmap).
    pub memory_writes: bool,
    /// Reads buffer views' addresses or texture views' sizes from
    /// descriptors (the view addresses).
    pub view_addresses: bool,
    /// Takes descriptors from the resource heap itself (root type 5, not
    /// a table), and whether as unordered access views.
    pub heap: bool,
    pub heap_writes: bool,
    /// Marks the pages it writes through buffer views (`emit`, "Write
    /// marks"), or reads, or takes 64-bit atomics' locks: binds the bitmap.
    pub view_marks: bool,
    /// Mac (prep115): the read marks left to the host
    /// (`HostShader::host_reads`).
    pub host_reads: Vec<Vec<u32>>,
    pub user_data: Vec<UserData>,
    pub samplers: Vec<[u32; 4]>,
    /// Heap handles made with a non-uniform index.
    #[cfg(test)]
    pub nonuniform_handles: u32,
    /// Heap handles written.
    #[cfg(test)]
    pub heap_handles: u32,
    /// Whether the program uses wave operations.
    #[cfg(test)]
    pub wave_ops: bool,
    /// Whether it declares rasterizer-ordered views.
    #[cfg(test)]
    pub rovs: bool,
    /// Whether it forces the early depth-stencil test (`mac`).
    #[cfg(test)]
    pub early_depth: bool,
    /// Written helper-lane tests, texel loads and 32-bit exchanges (`mac`,
    /// "Lock writers").
    #[cfg(test)]
    pub lock_calls: [usize; 3],
    /// Written f32-to-f16 conversions and f32 multiply-adds (`host16`).
    #[cfg(test)]
    pub f16_calls: [usize; 2],
    /// Written quad reads and quad swaps (`quad_swap`).
    #[cfg(test)]
    pub quad_calls: [usize; 2],
    /// Written block indices of `dx.op.waveActiveBallot` calls.
    #[cfg(test)]
    pub wave_ballot_blocks: Vec<usize>,
    /// Written first-lane reads: the host's `waveReadLaneFirst`, and the
    /// lane reads (`waveReadLaneAt`) of the console's own EXEC
    /// (`Options::first_lane_exact`).
    #[cfg(test)]
    pub first_lane_reads: [usize; 2],
    /// Written typed-buffer calls, for structural tests of the dynamic path.
    #[cfg(test)]
    pub typed_buffer_calls: TypedBufferCalls,
    /// What the written module holds, for structural tests.
    #[cfg(test)]
    pub shape: Shape,
    /// Barriers added for narrow host waves ([`split_wave_barriers`]).
    #[cfg(test)]
    pub split_barriers: usize,
    /// Group barriers written, of every kind (`dx.op.barrier` calls, fences
    /// included).
    #[cfg(test)]
    pub barriers: usize,
    /// The `dx.op.barrier` calls that sync every thread of the group (mode 1
    /// and up), which only the program's own `s_barrier` asks for: the
    /// paired lowering's own `dx.op.barrier(8)` is a group-shared memory
    /// fence, not a sync.
    #[cfg(test)]
    pub group_barriers: usize,
    /// Whether the module declares the thread-group shared memory (a
    /// lowering that hands values between host waves stages them there).
    #[cfg(test)]
    pub shared: bool,
    /// Exchanges across the halves (`exchange`), and those of them that
    /// hand over lane values.
    #[cfg(test)]
    pub exchanges: u32,
    #[cfg(test)]
    pub lane_exchanges: u32,
    /// Whether the Mac port's hand-over across the halves was made
    /// (`halves`, [`Lower::exchange_halves`]).
    #[cfg(test)]
    pub port_exchange: bool,
    /// The `WaveSize` the program declares.
    #[cfg(test)]
    pub wave_size: Option<u32>,
    /// Whether the module declares `dx.op.waveGetLaneIndex`.
    #[cfg(test)]
    pub uses_lane_index: bool,
    /// Whether the module contains the 32-lane half mask (`!31`).
    #[cfg(test)]
    pub has_half_wave_mask: bool,
    /// The first dword of each written raw buffer store where the
    /// translation made it from constants alone
    /// ([`Module::constant_call_args`](super::bitcode::Module)).
    #[cfg(test)]
    pub stored_constants: Vec<Option<u32>>,
    /// Whether the module sets DXIL `ForceEarlyDepthStencil`.
    #[cfg(test)]
    pub early_depth_stencil: bool,
    /// Blocks of the written raw buffer loads, and of those that read the
    /// title-memory page table, one entry per load.
    #[cfg(test)]
    pub raw_loads: [Vec<usize>; 2],
    /// Mac: the written raw buffer loads' offset (where a constant) and
    /// mask of the dwords each reads.
    #[cfg(test)]
    pub raw_load_args: Vec<(Option<u32>, Option<u32>)>,
}

pub(crate) struct Parts<'a> {
    pub native: &'a NativeProgram,
    pub p: &'a Program,
    pub st: &'a Structured,
    pub io: &'a Io,
    pub res: &'a Resources,
    pub inputs: Vec<SigElement>,
    pub outputs: Vec<SigElement>,
    pub prims: Vec<SigElement>,
    /// Mesh: what the group id arrives multiplied by.
    pub mesh_stride: u32,
    /// Writes through buffer views mark their pages (`emit`, "Write marks").
    pub view_marks: bool,
    /// 64-bit image atomics run under per-texel locks (`emit`, "Atomic
    /// locks").
    pub atomic_locks: bool,
    /// With `atomic_locks`, the lanes first try their locks in rounds
    /// ([`Options::atomic_lock_rounds`](super::Options)).
    pub atomic_lock_rounds: bool,
    /// With `atomic_lock_rounds`, a glc-clear 64-bit `umax` first reduces
    /// each texel's lanes of a wave to their maximum key
    /// ([`Options::atomic_umax`](super::Options)).
    pub atomic_umax: bool,
    /// Compute-stage biased samples run as gradient samples scaled by
    /// `2^bias` ([`Options::bias_as_gradients`](super::Options)).
    pub bias_as_gradients: bool,
    /// The host's waves have at most 32 lanes (`emit::Options::host_wave32`).
    pub host_wave32: bool,
    /// See [`Options::narrow_waves`](super::Options).
    pub narrow_waves: bool,
    /// What a program in halves does across them in place of a refusal
    /// ([`Options::halves_local`](super::Options)).
    pub halves_local: HalvesLocal,
    /// The Mac line's settings (`mac`).
    pub mac: Mac,
}
