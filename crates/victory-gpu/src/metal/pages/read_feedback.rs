//! Shader feedback for computed reads of wrapped title memory. A page the
//! shader names gains a read-only entry for its existing owner. Regular
//! resource bindings still decide which pages are writable.

use super::{Ours, OWNER_ID, PAGE_SHIFT, READ_WINDOW, TOP, WINDOW, owners};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use victory_shader::emit::METAL_READ_FEEDBACK_START;

const READ_OFFSET: usize = METAL_READ_FEEDBACK_START as usize / 8;
const READ_BYTES: usize = (TOP >> PAGE_SHIFT) as usize / 8;
pub(super) const BITMAP_BYTES: usize = (READ_OFFSET + READ_BYTES).next_multiple_of(1 << 16);
const _: () = assert!(super::BITMAP_BYTES <= READ_OFFSET);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Off,
    All,
    Bvh,
    Traversal,
}

fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        if !super::super::on() {
            return Mode::Off;
        }
        match std::env::var_os("VICTORY_METAL_RECOVER_READ_PAGES").as_deref() {
            Some(value) if value == "bvh" => {
                tracing::info!("Metal read page feedback is limited to BVH node loads");
                Mode::Bvh
            }
            Some(value) if value == "traversal" => {
                tracing::info!("Metal read page feedback covers BVH nodes and screen-probe traversal loads");
                Mode::Traversal
            }
            value if crate::switch::value_is_on(value) => Mode::All,
            _ => Mode::Off,
        }
    })
}

pub(crate) fn on() -> bool {
    mode() != Mode::Off
}

pub(crate) fn bvh_only() -> bool {
    matches!(mode(), Mode::Bvh | Mode::Traversal)
}

pub(crate) fn traversal() -> bool {
    mode() == Mode::Traversal
}

/// These variants load instance and root metadata through ordinary GPU
/// addresses alongside the hardware BVH node operation.
pub(crate) fn screen_probe_traversal(hash: &str) -> bool {
    matches!(
        hash,
        "0f9382de73901605" | "ca91c1392fd098a4" | "f76abe011ea678b3" | "d5f6125b52723fc9"
        | "3adb6fc86da11a5b" | "306e8053bb5c7b83" | "9ac4b1d124bf5473" | "f22a76fcb967ee59"
    )
}

/// Drain once per title frame. A GPU mark racing a slot's swap is either
/// taken here or stays set until the next frame.
pub(super) fn drain(buffer: &Ours) {
    static LAST_FRAME: AtomicU64 = AtomicU64::new(0);
    let frame = crate::frame::current();
    if LAST_FRAME.fetch_max(frame, Ordering::AcqRel) >= frame {
        return;
    }
    let (added, kept, missed) = read_marks(buffer, frame);
    if frame % 120 == 0 {
        tracing::info!(frame, added, kept, missed, live = owners().read_windows.len(),
            "metal shader read page feedback");
    }
    if frame % 16 == 0 {
        expire(frame);
    }
}

fn read_marks(buffer: &Ours, frame: u64) -> (usize, usize, usize) {
    // SAFETY: the opt-in bitmap includes the aligned read section; the GPU
    // uses 32-bit atomic OR, and this slice covers the same 32-bit words.
    let words = unsafe {
        std::slice::from_raw_parts(buffer.at.add(READ_OFFSET).cast::<AtomicU32>(), READ_BYTES / 4)
    };
    let (mut added, mut kept, mut missed) = (0, 0, 0);
    for (index, word) in words.iter().enumerate() {
        if word.load(Ordering::Relaxed) == 0 {
            continue;
        }
        let mut bits = word.swap(0, Ordering::AcqRel);
        while bits != 0 {
            let page = (index as u64 * 32) + u64::from(bits.trailing_zeros());
            bits &= bits - 1;
            match restore(page << PAGE_SHIFT, frame) {
                Some(true) => added += 1,
                Some(false) => kept += 1,
                None => missed += 1,
            }
        }
    }
    (added, kept, missed)
}

/// Reuse the title allocation and the ordinary residency and remap logic.
/// Recheck the page owner after the memory lookup in case it changed.
fn restore(address: u64, frame: u64) -> Option<bool> {
    if address < WINDOW {
        return None;
    }
    let id = super::super::memory::touch_shader_page(address)?;
    let mut o = owners();
    let entry = o.entry(address >> PAGE_SHIFT, false)?;
    if o.owner(entry) & OWNER_ID != u64::from(id + 1) {
        return None;
    }
    if o.covered(entry) {
        return Some(false);
    }
    if o.read_windows.insert(entry, frame).is_some() {
        return Some(false);
    }
    o.blocks[entry / super::BLOCK - 1].owner[entry % super::BLOCK] |= READ_WINDOW;
    o.update_name(entry);
    Some(true)
}

fn expire(frame: u64) {
    const IDLE_FRAMES: u64 = 120;
    let mut o = owners();
    let expired: Vec<_> = o.read_windows.iter()
        .filter_map(|(&entry, &last)| (frame.saturating_sub(last) >= IDLE_FRAMES).then_some(entry))
        .collect();
    for entry in expired {
        o.read_windows.remove(&entry);
        o.blocks[entry / super::BLOCK - 1].owner[entry % super::BLOCK] &= !READ_WINDOW;
        o.update_name(entry);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};

    #[test]
    fn feedback_exposes_only_the_requested_page_and_only_for_reads() {
        let _held = super::super::pages_held();
        let Some(buffer) = Ours::new(BITMAP_BYTES) else {
            println!("SKIPPED read-only page feedback: no Metal bridge");
            return;
        };
        // SAFETY: new memory, released by this test.
        let base = unsafe { VirtualAlloc(std::ptr::null(), 2 * WINDOW as usize, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) } as u64;
        assert!((WINDOW..TOP - WINDOW).contains(&base));
        super::super::super::memory::wrap(base as usize, 2 * WINDOW as usize);
        let page = (base >> PAGE_SHIFT) as usize;
        // SAFETY: the aligned word for a page within the read feedback range.
        let word = unsafe { &*buffer.at.add(READ_OFFSET).cast::<AtomicU32>().add(page / 32) };
        word.fetch_or(1 << (page % 32), Ordering::Release);
        assert_eq!(read_marks(&buffer, 10), (1, 0, 0));
        let mut o = owners();
        let entry = o.entry(page as u64, false).unwrap();
        let neighbor = o.entry(page as u64 + 1, false).unwrap();
        assert!(matches!(o.gpu_name(entry), Some((_, va, true)) if va == base));
        assert!(o.named(entry).is_none());
        assert!(o.gpu_name(neighbor).is_none());
        drop(o);
        expire(130);
        assert!(owners().gpu_name(entry).is_none());
        super::super::super::memory::unwrap(base as usize, 2 * WINDOW as usize);
        // SAFETY: ours, with the bridge wrap released.
        unsafe { VirtualFree(base as *mut _, 0, MEM_RELEASE) };
    }
}
