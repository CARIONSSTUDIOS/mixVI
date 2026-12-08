//! Translate the known console cache-line clearing loops before the title starts.
//! A CLZERO clears the 64-byte line containing RAX, even if RAX is unaligned.
//!
//! Compilers build two loops around it (from macbox-gdk 42d0a52, GPL-3.0-or-later):
//!
//! ```text
//! Pattern 1 (12 bytes):            Pattern 2 (15 bytes):
//!   top: clzero                      top: mov rax, a
//!        add rax, 0x40                     add a, 0x40
//!        cmp rax, limit                    clzero
//!        jb  top                           cmp a, limit
//!                                          jb  top
//! ```
//!
//! The title's first form is the six loops of its memory-clearing routines; the
//! second is the copy-step form four more of them use (`a` any register but
//! RAX, the limit any register but RAX).
use victory_pe::{ImageInfo, layout::section_flags::MEM_EXECUTE};
use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::Memory::{MEM_RELEASE, PAGE_EXECUTE_READ, VirtualFree, VirtualProtect};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

const LOOP_BYTES: usize = 12;
const LOOP2_BYTES: usize = 15;
const CODE_PER_LOOP: usize = 8192;

/// Which of the two loops a site holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoopKind {
    /// `clzero; add rax, 0x40; cmp rax, limit; jb top`
    Direct { compare: [u8; 3] },
    /// `mov rax, a; add a, 0x40; clzero; cmp a, limit; jb top`
    CopyStep { mov_rax: [u8; 3], add_a: [u8; 4], compare: [u8; 3] },
}

impl LoopKind {
    fn len(self) -> usize {
        match self {
            LoopKind::Direct { .. } => LOOP_BYTES,
            LoopKind::CopyStep { .. } => LOOP2_BYTES,
        }
    }
}

fn limit_compare(code: &[u8; LOOP_BYTES]) -> Option<[u8; 3]> {
    let &[0x0f, 0x01, 0xfc, 0x48, 0x83, 0xc0, 0x40, rex @ (0x48 | 0x4c), 0x39, m, 0x72, 0xf4] = code else {
        return None;
    };
    (m & 0xc7 == 0xc0 && !(m == 0xc0 && rex == 0x48)).then_some([rex, 0x39, m])
}

/// Decodes the copy-step loop (`mov rax, a; add a, 0x40; clzero; cmp a, limit;
/// jb top`), requiring the counter `a` to be stored, added and compared in one
/// register, and that register and the limit neither of them RAX.
fn copy_step_loop(code: &[u8; LOOP2_BYTES]) -> Option<LoopKind> {
    let &[
        mov_rex @ (0x48 | 0x4c), 0x89, load,
        add_rex @ (0x48 | 0x49), 0x83, add, 0x40,
        0x0f, 0x01, 0xfc,
        cmp_rex @ 0x48..=0x4f, 0x39, cmp_modrm,
        0x72, 0xf1,
    ] = code
    else {
        return None;
    };
    if load & 0xc7 != 0xc0 || add & 0xf8 != 0xc0 || cmp_modrm >> 6 != 3 {
        return None;
    }
    let a = ((load >> 3) & 7) | ((mov_rex & 4) << 1);
    let add_reg = (add & 7) | ((add_rex & 1) << 3);
    let cmp_rm = (cmp_modrm & 7) | ((cmp_rex & 1) << 3);
    let cmp_reg = ((cmp_modrm >> 3) & 7) | ((cmp_rex & 4) << 1);
    if a == 0 || cmp_reg == 0 || a != add_reg || a != cmp_rm {
        return None;
    }
    Some(LoopKind::CopyStep {
        mov_rax: [mov_rex, 0x89, load],
        add_a: [add_rex, 0x83, add, 0x40],
        compare: [cmp_rex, 0x39, cmp_modrm],
    })
}

/// The loop that `code` spells at its start, if it is one of the two.
fn loop_kind(code: &[u8]) -> Option<LoopKind> {
    let direct: [u8; LOOP_BYTES] = code.get(..LOOP_BYTES)?.try_into().ok()?;
    if let Some(compare) = limit_compare(&direct) { return Some(LoopKind::Direct { compare }); }
    let copy: [u8; LOOP2_BYTES] = code.get(..LOOP2_BYTES)?.try_into().ok()?;
    copy_step_loop(&copy)
}

/// RAX advances by 64 each pass. Choose its byte displacement once. Each
/// path then clears the entire aligned line with ordinary stores, using
/// only RAX for addressing. No temporary register or stack space is needed.
fn emit_alignment(code: &mut Vec<u8>, bit: u8, low: u8, kind: LoopKind, start: u64, resume: u64) -> Option<()> {
    if bit != 0 {
        code.extend([0xa8, bit, 0x0f, 0x85]); // test al, bit; jnz upper half
        let displacement = code.len();
        code.extend([0; 4]);
        emit_alignment(code, bit / 2, low, kind, start, resume)?;
        let offset = i32::try_from(code.len() - (displacement + 4)).ok()?;
        code[displacement..displacement + 4].copy_from_slice(&offset.to_le_bytes());
        return emit_alignment(code, bit / 2, low | bit, kind, start, resume);
    }
    let top = code.len();
    match kind {
        LoopKind::Direct { compare } => {
            for offset in (0i8..64).step_by(8) {
                // mov qword ptr [rax + displacement], 0
                code.extend([0x48, 0xc7, 0x40, (offset - low as i8) as u8, 0, 0, 0, 0]);
            }
            code.extend([0x48, 0x83, 0xc0, 0x40]); // add rax, 64
            code.extend(compare);
        }
        LoopKind::CopyStep { mov_rax, add_a, compare } => {
            code.extend(mov_rax); // mov rax, a: the line to clear
            code.extend(add_a); // add a, 64: the next one
            for offset in (0i8..64).step_by(8) {
                // mov qword ptr [rax + displacement], 0
                code.extend([0x48, 0xc7, 0x40, (offset - low as i8) as u8, 0, 0, 0, 0]);
            }
            code.extend(compare); // cmp a, limit
        }
    }
    let back = i8::try_from(top as isize - (code.len() + 2) as isize).ok()?;
    code.extend([0x72, back as u8]); // jb top
    code.extend(crate::masked::jump(start + code.len() as u64, 5, resume)?);
    Some(())
}

pub fn translate_clear_loops(base: usize, info: &ImageInfo, sites: &[u32]) -> usize {
    let mut checked = Vec::new();
    for &rva in sites {
        let room = info.sections.iter().filter(|s| s.characteristics & MEM_EXECUTE != 0)
            .find_map(|s| {
                let offset = rva.checked_sub(s.rva)? as u64;
                let len = u64::from(s.virtual_size.min(s.file_size));
                (offset < len).then(|| (len - offset).min(LOOP2_BYTES as u64) as usize)
            });
        let Some(room) = room else { continue };
        // SAFETY: `room` bytes from `rva` lie in the mapped executable section,
        // which the loader supplies before any title thread runs.
        let code = unsafe { std::slice::from_raw_parts((base + rva as usize) as *const u8, room) };
        if let Some(kind) = loop_kind(code) { checked.push((rva, kind)); }
    }
    // SAFETY: the loader supplies its own mapped image before any title thread runs.
    unsafe { install(base, info.size_of_image as usize, &checked) }
}

unsafe fn install(base: usize, image_size: usize, sites: &[(u32, LoopKind)]) -> usize {
    if sites.is_empty() { return 0; }
    let Some(bytes) = sites.len().checked_mul(CODE_PER_LOOP) else { return 0 };
    let Ok(pool) = crate::tls::near_image(base, image_size, bytes) else { return 0 };
    let mut pending = Vec::new();
    for (index, &(rva, kind)) in sites.iter().enumerate() {
        let site = base + rva as usize;
        let len = kind.len();
        // SAFETY: the caller verified that the entire loop lies in the mapped image.
        let original = unsafe { std::slice::from_raw_parts(site as *const u8, len) }.to_vec();
        let start = pool as usize + index * CODE_PER_LOOP;
        let mut code = Vec::with_capacity(CODE_PER_LOOP);
        if let LoopKind::CopyStep { mov_rax, .. } = kind {
            // The path below picks its line from the low bits of RAX, so RAX
            // holds the counter's first value before the choice is made.
            code.extend(mov_rax);
        }
        if emit_alignment(&mut code, 32, 0, kind, start as u64, (site + len) as u64).is_none()
            || code.len() > CODE_PER_LOOP { continue; }
        let Some(branch) = crate::masked::jump(site as u64, len, start as u64) else { continue };
        // SAFETY: this slot is ours, writable, and has room for all the emitted instructions.
        unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), start as *mut u8, code.len()) };
        pending.push((rva, original, branch));
    }
    let mut protection = 0;
    // SAFETY: change and flush all new code before publishing a branch to it.
    let ready = !pending.is_empty() && unsafe {
        VirtualProtect(pool.cast(), bytes, PAGE_EXECUTE_READ, &mut protection) != 0
            && FlushInstructionCache(GetCurrentProcess(), pool.cast(), bytes) != 0
    };
    let patched = if ready { pending.iter().filter(|(rva, original, branch)|
        crate::patch_code(base as u64, *rva, original, branch)).count() } else { 0 };
    if patched == 0 {
        // SAFETY: no title instruction references this allocation.
        unsafe { VirtualFree(pool.cast(), 0, MEM_RELEASE) };
    }
    patched
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};

    #[test]
    fn only_complete_console_clear_loops_are_translated() {
        let original = [0x0f, 0x01, 0xfc, 0x48, 0x83, 0xc0, 0x40, 0x4c, 0x39, 0xd0, 0x72, 0xf4];
        assert_eq!(limit_compare(&original), Some([0x4c, 0x39, 0xd0]));
        for (i, byte) in [(2, 0xfb), (6, 32), (7, 0x40), (9, 0x10), (10, 0x76), (11, 0xf5)] {
            let mut wrong = original;
            wrong[i] = byte;
            assert_eq!(limit_compare(&wrong), None);
        }
        let mut same = original;
        same[7..10].copy_from_slice(&[0x48, 0x39, 0xc0]);
        assert_eq!(limit_compare(&same), None);
    }

    #[test]
    fn only_complete_copy_step_clear_loops_are_translated() {
        // Four of the title's clear routines step a counter and copy it into
        // RAX to clear with (0x4e8ab4c, 0x4e8ab6b, 0x4e8ab8a, 0x4e8abad).
        let original = [0x4c, 0x89, 0xd0, 0x49, 0x83, 0xc2, 0x40, 0x0f, 0x01, 0xfc, 0x4d, 0x39, 0xda, 0x72, 0xf1];
        assert_eq!(loop_kind(&original), Some(LoopKind::CopyStep {
            mov_rax: [0x4c, 0x89, 0xd0],
            add_a: [0x49, 0x83, 0xc2, 0x40],
            compare: [0x4d, 0x39, 0xda],
        }));
        // The counter in RAX, or the limit in RAX, is not this loop: RAX is
        // what the line is picked from.
        let mut counter_in_rax = original;
        counter_in_rax[..3].copy_from_slice(&[0x48, 0x89, 0xc0]);
        assert_eq!(loop_kind(&counter_in_rax), None);
        let mut limit_in_rax = original;
        limit_in_rax[10..13].copy_from_slice(&[0x4c, 0x39, 0xd0]);
        assert_eq!(loop_kind(&limit_in_rax), None);
        // A step of another size, another counter in `add`, a jump back that
        // is not to the top of this loop, and a memory compare: each breaks it.
        for (i, byte) in [(6, 0x20), (5, 0xc1), (14, 0xef), (12, 0x1a)] {
            let mut wrong = original;
            wrong[i] = byte;
            assert_eq!(loop_kind(&wrong), None);
        }
        // A prefix that is not `mov rax, a` at all.
        assert_eq!(loop_kind(&[0x90; 15]), None);
        // Short slices stop at the first form they cannot hold.
        assert_eq!(loop_kind(&original[..11]), None);
    }

    #[repr(align(64))]
    struct Lines([u8; 384]);

    /// Bytes a synthetic function ends with: the flags it leaves at R11 (the
    /// test's third argument) and, as its result, `result`.
    fn tail(result: &[u8]) -> Vec<u8> {
        let mut tail = vec![0x9c, 0x59, 0x49, 0x89, 0x0b]; // pushfq; pop rcx; mov [r11], rcx
        tail.extend(result);
        tail.push(0xc3); // ret
        tail
    }

    /// Runs `program`, whose clear loop starts at `rva`, once for every
    /// alignment and end-to-start distance of the loop's last pass, and
    /// returns what calling it left in RAX. `expected_last_line` says what
    /// RAX must hold.
    unsafe fn exercise(program: &[u8], rva: u32, lines: &mut Lines, expected_last_line: impl Fn(usize, usize) -> usize) -> usize {
        // SAFETY: our complete synthetic function is mapped before its first call.
        unsafe {
            let page = VirtualAlloc(std::ptr::null(), 4096, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!page.is_null());
            std::ptr::copy_nonoverlapping(program.as_ptr(), page.cast(), program.len());
            let mut old = 0;
            assert_ne!(VirtualProtect(page, 4096, PAGE_EXECUTE_READ, &mut old), 0);
            // The site's own bytes are what the rewrite checks before patching.
            let site = std::slice::from_raw_parts(page.cast::<u8>().add(rva as usize), LOOP2_BYTES);
            let kind = loop_kind(site).expect("the site is one of the two loops");
            assert_eq!(install(page as usize, 4096, &[(rva, kind)]), 1);
            let execute: extern "system" fn(usize, usize, &mut usize) -> usize = std::mem::transmute(page);
            let mut saw = 0;
            for low in 0..64 {
                for distance in [-1isize, 0, 1, 64, 65, 128, 129] {
                    lines.0.fill(0xa5);
                    let start = lines.0.as_ptr() as usize + 64 + low;
                    let limit = start.wrapping_add_signed(distance);
                    let count = (distance.max(1) as usize).div_ceil(64);
                    let end = start + count * 64;
                    let mut flags = 0;
                    assert_eq!(execute(start, limit, &mut flags), expected_last_line(start, count));
                    let expected_flags: usize;
                    std::arch::asm!("cmp {a}, {b}", "pushfq", "pop {f}", a=in(reg) end, b=in(reg) limit, f=lateout(reg) expected_flags);
                    assert_eq!(flags & 0x8d5, expected_flags & 0x8d5);
                    for (i, &byte) in lines.0.iter().enumerate() {
                        assert_eq!(byte, if (64..64+count*64).contains(&i) { 0 } else { 0xa5 }, "distance {distance} low {low}");
                    }
                    saw += 1;
                }
            }
            let branch = page.cast::<u8>().add(rva as usize);
            assert_eq!(std::slice::from_raw_parts(branch, kind.len())[0], 0xe9, "the site now jumps away from the loop");
            let displacement = branch.add(1).cast::<i32>().read_unaligned() as isize;
            let code = branch.add(5).wrapping_offset(displacement);
            assert_ne!(VirtualFree(page, 0, MEM_RELEASE), 0);
            assert_ne!(VirtualFree(code.cast(), 0, MEM_RELEASE), 0);
            saw
        }
    }

    #[test]
    fn translated_loops_preserve_every_byte_alignment_end_pointer_and_compare_flags() {
        let mut lines = Lines([0; 384]);
        for (rex, m, limit_mov) in [(0x4c, 0xd0, [0x49, 0x89, 0xd2]), (0x4c, 0xc8, [0x49, 0x89, 0xd1]),
                                    (0x4c, 0xc0, [0x49, 0x89, 0xd0]), (0x48, 0xd0, [0x48, 0x89, 0xd2])] {
            // Win64 arguments are the address, limit, and where to put the flags.
            // Keep that third argument in R11 before preparing the limit register.
            let mut program: Vec<u8> = vec![0x4d, 0x89, 0xc3, 0x48, 0x89, 0xc8];
            program.extend(limit_mov);
            let rva = program.len() as u32;
            program.extend([0x0f, 0x01, 0xfc, 0x48, 0x83, 0xc0, 0x40, rex, 0x39, m, 0x72, 0xf4]);
            // RAX is the end pointer the loop leaves, and stays the result.
            program.extend(tail(&[]));
            // SAFETY: the synthetic function and the pool it jumps to are ours.
            let runs = unsafe { exercise(&program, rva, &mut lines, |start, count| start + count * 64) };
            assert_eq!(runs, 448);
        }
    }

    #[test]
    fn translated_copy_step_loops_leave_the_counter_and_rax_as_the_original_does() {
        let mut lines = Lines([0; 384]);
        // (how the counter and the limit are set up, the loop whose site is
        // its own `mov rax, a`, and what makes a return `a` so the counter can
        // be checked too)
        for (setup, body, counter_result) in [
            // a = rsi, limit = rdi: two registers of the same half.
            (&[0x48, 0x89, 0xce, 0x48, 0x89, 0xd7][..], &[0x48, 0x89, 0xf0, 0x48, 0x83, 0xc6, 0x40, 0x0f, 0x01, 0xfc, 0x48, 0x39, 0xfe, 0x72, 0xf1][..], [0x48, 0x89, 0xf0]),
            // a = r9, limit = r12: both extended, `add` with its REX.B bit.
            (&[0x49, 0x89, 0xc9, 0x49, 0x89, 0xd4][..], &[0x4c, 0x89, 0xc8, 0x49, 0x83, 0xc1, 0x40, 0x0f, 0x01, 0xfc, 0x4d, 0x39, 0xe1, 0x72, 0xf1][..], [0x4c, 0x89, 0xc8]),
            // a = r8, limit = r9: the counter at the bottom of the extended eight.
            (&[0x49, 0x89, 0xc8, 0x49, 0x89, 0xd1][..], &[0x4c, 0x89, 0xc0, 0x49, 0x83, 0xc0, 0x40, 0x0f, 0x01, 0xfc, 0x4d, 0x39, 0xc8, 0x72, 0xf1][..], [0x4c, 0x89, 0xc0]),
            // a = rdx, limit = r10, `mov` without REX.B and `cmp` with REX.RW.
            (&[0x49, 0x89, 0xd2, 0x48, 0x89, 0xca][..], &[0x48, 0x89, 0xd0, 0x48, 0x83, 0xc2, 0x40, 0x0f, 0x01, 0xfc, 0x4c, 0x39, 0xd2, 0x72, 0xf1][..], [0x48, 0x89, 0xd0]),
        ] {
            let mut head: Vec<u8> = vec![0x4d, 0x89, 0xc3]; // mov r11, r8: where the flags go
            head.extend(setup);
            // The site is the copy-step loop's first instruction (`mov rax, a`):
            // `copy_step_loop` reads its 15 bytes from there, so the pointer is
            // taken before the loop is appended, not after.
            let rva = head.len() as u32;
            head.extend(body);
            // SAFETY: the synthetic function and the pool it jumps to are ours.
            unsafe {
                // Once for the line cleared, once for the counter the loop
                // leaves behind; the translated code has to leave both.
                let mut cleared = head.clone();
                cleared.extend(tail(&[]));
                let runs = exercise(&cleared, rva, &mut lines, |start, count| start + 64 * (count - 1));
                assert_eq!(runs, 448);
                let mut ended = head.clone();
                ended.extend(tail(&counter_result));
                let runs = exercise(&ended, rva, &mut lines, |start, count| start + 64 * count);
                assert_eq!(runs, 448);
            }
        }
    }
}
