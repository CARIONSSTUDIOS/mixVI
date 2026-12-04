//! Page windows for the screen-probe top-level acceleration structures.

use super::{Recording, Root};
use crate::pipeline::metal::{MetalPipeline, PRIMARY_PROBE_WITH_FAR};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

const SCREEN_PROBE_TRACE: &str = "f22a76fcb967ee59";
pub(super) const SCREEN_PROBE_ROOTS: [u32; 3] = [8, 24, 48];

// Table 1 holds the near TLAS at dword 32 and the optional far TLAS at dword 48.
pub(super) fn primary_probe_roots(hash: &str) -> &'static [u32] {
    match hash {
        "aeb93e0888250bd3" => &[32],
        PRIMARY_PROBE_WITH_FAR => &[32, 48],
        _ => &[],
    }
}

pub(super) fn tree_size(header: &[u8; 52]) -> Option<u64> {
    let word = |at| u32::from_le_bytes(header[at..at + 4].try_into().expect("one header word"));
    if word(0) != 6 {
        return None;
    }
    let records = u64::from(word(4));
    let root = word(48);
    let root_offset = u64::from(root & !7) * 8;
    let root_bytes = match root & 7 {
        4 => 64,
        5 => 128,
        _ => return None,
    };
    if records == 0 || !(records - 1..=records).contains(&(root_offset / 64)) {
        return None;
    }
    Some(root_offset + root_bytes)
}

impl Recording {
    pub(super) fn name_screen_probe_trees(&self, pipeline: &MetalPipeline) {
        static ON: OnceLock<bool> = OnceLock::new();
        if !*ON.get_or_init(|| crate::switch::on("VICTORY_METAL_NAME_BVH_ROOT_PAGES"))
            || !pipeline.stages.first().is_some_and(|(shader, _)| shader.hash == SCREEN_PROBE_TRACE)
        {
            return;
        }
        let Some(Root::Table(table)) = self.roots[1].get(1) else { return };
        for offset in SCREEN_PROBE_ROOTS {
            let Some(view) = crate::descriptor::view(table + u64::from(offset) * 4) else { continue };
            let Some(address) = crate::descriptor::metal::bvh_view_address(&view) else { continue };
            let address = address & !0xff;
            if address == 0 {
                continue;
            }
            let mut header = [0; 52];
            if !crate::host::read_into(address as *const u8, &mut header) {
                continue;
            }
            let Some(bytes) = tree_size(&header) else { continue };
            let (region_end, readable) = crate::host::source_region(address as usize);
            if readable && address + bytes <= region_end as u64 {
                crate::metal::pages::name_complete_holding(address, bytes);
                static NAMED: AtomicU64 = AtomicU64::new(0);
                if NAMED.fetch_add(1, Ordering::Relaxed) < 8 {
                    tracing::info!(frame = crate::frame::current(), slot = 1, offset, address, bytes,
                        "metal named screen-probe BVH pages");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::tree_size;

    #[test]
    fn a_box_root_after_the_header_covers_its_entire_node() {
        let mut header = [0; 52];
        header[..4].copy_from_slice(&6u32.to_le_bytes());
        header[4..8].copy_from_slice(&1_206u32.to_le_bytes());
        header[48..52].copy_from_slice(&0x25b4u32.to_le_bytes());
        assert_eq!(tree_size(&header), Some(77_248));
        header[48..52].copy_from_slice(&0x25b5u32.to_le_bytes());
        assert_eq!(tree_size(&header), Some(77_312));
        header[4..8].copy_from_slice(&10u32.to_le_bytes());
        assert_eq!(tree_size(&header), None);
    }
}
