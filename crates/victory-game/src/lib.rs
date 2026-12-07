//! Everything specific to Grand Theft Auto VI: its container formats, build
//! identities, and the hooks we place in its code (located by per-build
//! offsets or byte-pattern signatures). What may and may not be stored here
//! is defined in docs/asset-policy.md.

pub mod cityhash;
pub mod larp_mips;
pub mod larp_pager;
pub mod larp_rain;
pub mod pipelines;
pub mod prompts;
pub mod sgd5;
pub mod shaderpack;

/// A specific build of the Grand Theft Auto VI executable we know how to run.
#[derive(Debug, Clone, Copy)]
pub struct KnownBuild {
    /// Our own label, e.g. "1.0.0 retail".
    pub label: &'static str,
    /// BLAKE3 of the original executable, hex.
    pub blake3: &'static str,
    /// RPF9 archive the title needs during startup, relative to its executable.
    pub startup_archive: &'static str,
    /// Compiler loops that clear 64-byte cache lines with CLZERO.
    pub clear_line_loops: &'static [u32],
    /// SSE4a `insertq` sites (register operands, immediate fields).
    pub insertq_sites: &'static [u32],
    /// `monitorx` and `mwaitx` sites: the waits on a shared word, two loops
    /// of two sites each.
    pub wait_sites: &'static [u32],
    /// Checked offsets for the button prompts' hook (`VICTORY_KEY_PROMPTS`,
    /// `prompts::hook`).
    pub key_prompts: prompts::HookOffsets,
    /// Turns off the title's hang watchdog (`VICTORY_NO_HANG_WATCHDOG=1`):
    /// once a second it crashes the title on purpose if a registered
    /// thread's heartbeat is older than its limit, or the main thread has
    /// not finished a frame for 30 checks, which a world load streamed from
    /// slow storage and the first world frames outlast (#135).
    pub hang_watchdog: &'static [CodePatch],
}

/// Bytes to replace at an RVA of the mapped image, applied only where the
/// original bytes are found there.
#[derive(Debug, Clone, Copy)]
pub struct CodePatch {
    pub rva: u32,
    pub original: &'static [u8],
    pub replacement: &'static [u8],
}

/// Executables identified from a local package.
pub const KNOWN_BUILDS: &[KnownBuild] = &[KnownBuild {
    label: "Series 1.0.2.1",
    blake3: "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93",
    startup_archive: "appdata0.rpf",
    // The six `clzero; add rax, 0x40; cmp rax, limit; jb` loops of its
    // clearing routines (0x4e8aa70 to 0x4e8ab38), then the four copy-step ones
    // at 0x4e8ab4c to 0x4e8abbc: `mov rax, a; add a, 0x40; clzero; cmp a, b;
    // jb`, which the loader tells apart by their bytes. One more `clzero` at
    // 0x4c81c97 is not a loop and is left to the handler (from macbox-gdk
    // 42d0a52: the title's whole `.text` scanned for both forms, 10 loops).
    clear_line_loops: &[
        0x4e8aa70, 0x4e8aa90, 0x4e8aab0, 0x4e8aad0, 0x4e8aaf0, 0x4e8ab2d,
        0x4e8ab4c, 0x4e8ab6b, 0x4e8ab8a, 0x4e8abad,
    ],
    insertq_sites: &[
        0x27c8f2, 0x27e9f1, 0x2e7ff1, 0x7f1ac9, 0x7f1b29, 0x7f1b38, 0x7f1b44, 0xf75fb3, 0xf762b7, 0xf765b5,
        0xf768b0, 0x269dcb2, 0x32bc150, 0x43d440e, 0x43d491b, 0x455bac7, 0x5084782, 0x546d4a2, 0x55b1811,
    ],
    // `monitorx` at 0x4fb0bd7 and 0x4fb0d21, `mwaitx` at 0x4fb0c00 and
    // 0x4fb0d52: the arm and the wait of the two loops, which the loader
    // tells apart by their bytes.
    wait_sites: &[0x4fb0bd7, 0x4fb0c00, 0x4fb0d21, 0x4fb0d52],
    // Where the UI runtime keeps the pointer it asks, through, for the address
    // of every movie it loads, and the function that assigns C text to a UI
    // runtime string. Read out of this build: the pointer is a `.text`
    // function at +0x1a30040, with other function pointers either side, and
    // +0xebba60 is a `(dst, src)` string copy (docs/plans/key-prompts.md).
    key_prompts: prompts::HookOffsets {
        movie_address_builder: prompts::PointerOffset(0x062f_3388),
        string_assign: prompts::CodeOffset(0x00eb_ba60),
    },
    // Each jump to the crash path made a two-byte NOP: after the heartbeat
    // comparison, and where each of the loop's two forms counts down its
    // 30 checks without a finished frame.
    hang_watchdog: &[
        CodePatch {
            rva: 0x2215bdc,
            original: &[0x73, 0x2e],
            replacement: &[0x66, 0x90],
        },
        CodePatch {
            rva: 0x2215c70,
            original: &[0x74, 0x04],
            replacement: &[0x66, 0x90],
        },
        CodePatch {
            rva: 0x2215d84,
            original: &[0x74, 0x04],
            replacement: &[0x66, 0x90],
        },
    ],
}];

/// Looks up a build by the BLAKE3 hash of its executable.
pub fn identify(blake3_hex: &str) -> Option<&'static KnownBuild> {
    KNOWN_BUILDS
        .iter()
        .find(|b| b.blake3.eq_ignore_ascii_case(blake3_hex))
}
