//! The title's `monitorx`/`mwaitx` waits, given ordinary instructions.
//!
//! Console CPUs are Zen 2 and have `monitorx` (`0f 01 fa`, arm a monitored
//! address) and `mwaitx` (`0f 01 fb`, wait on it). Rosetta has neither, so
//! every pass of the two loops that use them is an illegal-instruction
//! exception: the crash handler emulates `monitorx` as nothing and `mwaitx`
//! as a yield, about 13 us each, 596 a second in a measured 300 s run --
//! every exception the title took once its clear loops and `insertq` were
//! translated.
//!
//! Neither instruction leaves an architectural result of its own: no
//! register, no flag, no memory. And in this title neither waits: the two
//! `mwaitx`s follow `xor eax, eax` with the time-limit bit set in `ECX`, so
//! their deadline is zero and they return at once, and both loops already
//! hand the CPU over on every pass (`Sleep(0)` in the loop at `+0x4fb0bd0`,
//! `Sleep(1)` in the second wait's own spin, through the import table). So
//! the three bytes of each site become, in place:
//!
//! ```text
//! monitorx: 48 87 c0  xchg rax, rax  nothing: no flags, no memory
//! mwaitx:   f3 90 90  pause; nop     the spin hint an expired wait is
//! ```
//!
//! The same length as what they replace, so a site needs no code beside the
//! image and no jump, and the bytes after it do not move.
use victory_pe::{ImageInfo, layout::section_flags::MEM_EXECUTE};

/// What Rosetta traps on and what it becomes, by its bytes.
const REPLACEMENTS: [([u8; 3], [u8; 3]); 2] = [
    ([0x0f, 0x01, 0xfa], [0x48, 0x87, 0xc0]),
    ([0x0f, 0x01, 0xfb], [0xf3, 0x90, 0x90]),
];

/// The three bytes that replace the wait instruction `original`, or `None`
/// for any other instruction.
fn replacement(original: [u8; 3]) -> Option<[u8; 3]> {
    REPLACEMENTS
        .iter()
        .find(|(wait, _)| *wait == original)
        .map(|&(_, makes)| makes)
}

/// Replaces the wait at each of `addresses`; how many were.
fn patch(addresses: impl Iterator<Item = usize>) -> usize {
    addresses
        .filter(|&at| {
            // SAFETY: the caller says the three bytes at `at` are in a
            // mapped executable section, and read before they are changed.
            let original = unsafe { (at as *const [u8; 3]).read() };
            replacement(original)
                .is_some_and(|bytes| crate::patch_code(at as u64, 0, &original, &bytes))
        })
        .count()
}

/// Translates the waits at each of `sites` (RVAs) in the image at `base`;
/// how many were.
pub fn translate_waits(base: usize, info: &ImageInfo, sites: &[u32]) -> usize {
    let checked = sites.iter().copied().filter(|&rva| {
        info.sections.iter().any(|s| {
            s.characteristics & MEM_EXECUTE != 0
                && rva
                    .checked_sub(s.rva)
                    .is_some_and(|offset| offset as u64 + 3 <= u64::from(s.virtual_size.min(s.file_size)))
        })
    });
    patch(checked.map(|rva| base + rva as usize))
}

#[cfg(test)]
mod tests {
    use super::*;

    // A probe per wait: the wait where the title has it, between loading
    // three registers from the state it is given and storing them back, so
    // that everything the instruction must leave alone -- three registers,
    // the flags (`xor` clears the ones it knows and `stc` sets one) and
    // memory -- is there to be checked after it runs.
    core::arch::global_asm!(
        ".p2align 4",
        ".globl wait_probe_monitorx",
        "wait_probe_monitorx:",
        "mov r11, rdx",
        "mov rax, [rcx]",
        "mov r10, [rcx + 8]",
        "mov r9, [rcx + 16]",
        "xor r8d, r8d",
        "stc",
        ".globl wait_at_monitorx",
        "wait_at_monitorx:",
        ".byte 0x0f, 0x01, 0xfa",
        "mov [r11], rax",
        "mov [r11 + 8], r10",
        "mov [r11 + 16], r9",
        "pushfq",
        "pop qword ptr [r11 + 24]",
        "ret",
        ".p2align 4",
        ".globl wait_probe_mwaitx",
        "wait_probe_mwaitx:",
        "mov r11, rdx",
        "mov rax, [rcx]",
        "mov r10, [rcx + 8]",
        "mov r9, [rcx + 16]",
        "xor r8d, r8d",
        "stc",
        ".globl wait_at_mwaitx",
        "wait_at_mwaitx:",
        ".byte 0x0f, 0x01, 0xfb",
        "mov [r11], rax",
        "mov [r11 + 8], r10",
        "mov [r11 + 16], r9",
        "pushfq",
        "pop qword ptr [r11 + 24]",
        "ret",
    );

    unsafe extern "system" {
        fn wait_probe_monitorx(state: *const [u64; 3], out: *mut [u64; 4]);
        fn wait_probe_mwaitx(state: *const [u64; 3], out: *mut [u64; 4]);
        static wait_at_monitorx: u8;
        static wait_at_mwaitx: u8;
    }

    /// How a probe is called: the three words it puts in registers, and the
    /// four it leaves.
    type Probe = unsafe extern "system" fn(*const [u64; 3], *mut [u64; 4]);

    #[test]
    fn only_the_two_waits_are_replaced() {
        // `xchg rax, rax` for the arm, `pause; nop` for the wait.
        assert_eq!(replacement([0x0f, 0x01, 0xfa]), Some([0x48, 0x87, 0xc0]));
        assert_eq!(replacement([0x0f, 0x01, 0xfb]), Some([0xf3, 0x90, 0x90]));
        // clzero and rdpru; Intel's monitor and mwait; a wait behind another
        // opcode's bytes; and the three bytes read across two instructions.
        for other in [
            [0x0f, 0x01, 0xfc],
            [0x0f, 0x01, 0xfd],
            [0x0f, 0x01, 0xc8],
            [0x0f, 0x01, 0xc9],
            [0x0f, 0x00, 0xfa],
            [0x01, 0xfa, 0x48],
        ] {
            assert_eq!(replacement(other), None, "{other:02x?}");
        }
    }

    /// The flags `stc` after an `xor` leaves, as the probes set them.
    fn known_flags() -> u64 {
        let flags: u64;
        // SAFETY: two flag-setting instructions and a pop, none of which
        // touch memory.
        unsafe {
            std::arch::asm!("xor r8d, r8d", "stc", "pushfq", "pop {}", out(reg) flags);
        }
        flags
    }

    /// Both waits, patched where the title has them, change no register, no
    /// flag and no memory, and execution carries on after them. The
    /// reference is the instruction's own documented result -- a hint, with
    /// no wait to make and nothing written -- which is also what the crash
    /// handler emulates.
    #[test]
    fn translated_waits_change_nothing() {
        let sites: [(usize, Probe); 2] = [
            (&raw const wait_at_monitorx as usize, wait_probe_monitorx),
            (&raw const wait_at_mwaitx as usize, wait_probe_mwaitx),
        ];
        assert_eq!(patch(sites.iter().map(|&(at, _)| at)), 2, "both sites are waits");
        // Nothing is left to translate, so no site is patched twice.
        assert_eq!(patch(sites.iter().map(|&(at, _)| at)), 0);
        let mut cases = vec![
            [0, 0, 0],
            [u64::MAX, u64::MAX, u64::MAX],
            [u64::MAX, 0, u64::MAX],
            [0xffff_8000_0000_0000, 0x7fff_ffff_ffff_ffff, 0xdead_beef_dead_beef],
        ];
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        for _ in 0..64 {
            let mut next = || {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed
            };
            cases.push([next(), next(), next()]);
        }
        let canary = [0xa5u8; 64];
        let flags = known_flags();
        for &(_, probe) in &sites {
            for state in &cases {
                for first in [state[0], canary.as_ptr() as u64] {
                    let pointed = [first, state[1], state[2]];
                    let mut out = [0u64; 4];
                    // SAFETY: our own probe, taking the three words of the
                    // state and writing the four words of `out`. The first
                    // of them points at the canary in the second pass, so a
                    // replacement that read or wrote memory would show.
                    unsafe { probe(&pointed, &mut out) };
                    // What the instruction leaves: everything as it was.
                    let nothing = [pointed[0], pointed[1], pointed[2], flags];
                    assert_eq!(out, nothing, "{pointed:x?}");
                    assert_eq!(canary, [0xa5u8; 64]);
                }
            }
        }
    }
}
