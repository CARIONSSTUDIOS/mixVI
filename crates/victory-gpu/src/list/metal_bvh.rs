//! Page windows for the screen-probe top-level acceleration structures.

use super::{Recording, Root};
use crate::pipeline::metal::{MetalPipeline, PRIMARY_PROBE_WITH_FAR};
use std::collections::{BTreeMap, BTreeSet};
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

/// Associate the sampled GPU page misses with the live CPU and Metal owners.
pub(super) fn inspect_primary_page_misses(sampled_frame: u64, bytes: &[u8]) {
    use crate::metal::pages::SampledBvhPage::{Published, Retained, Unchanged};
    use victory_shader::emit::{SHADOW_SAMPLE_HEADER_BYTES, SHADOW_SAMPLE_RECORD_BYTES};

    static MODE: OnceLock<(bool, bool)> = OnceLock::new();
    let (inspect, repair) = *MODE.get_or_init(|| {
        let diagnostics = cfg!(feature = "diagnostics");
        (diagnostics && crate::switch::on("VICTORY_METAL_TRACE_PRIMARY_PAGE_OWNERS"),
         diagnostics && crate::switch::on("VICTORY_METAL_REPAIR_SAMPLED_BVH_PAGES"))
    });
    if !inspect && !repair {
        return;
    }
    let record_bytes = SHADOW_SAMPLE_RECORD_BYTES as usize;
    let word = |data: &[u8], offset: usize| {
        u32::from_le_bytes(data[offset..offset + 4].try_into().expect("one trace word"))
    };
    let Some(records) = bytes.get(SHADOW_SAMPLE_HEADER_BYTES as usize..) else { return };
    let frame = crate::frame::current();
    let count = word(bytes, 0) as usize;
    let page_mask = !((1 << crate::metal::pages::PAGE_SHIFT) - 1);
    let mut pages = BTreeMap::<u64, (usize, BTreeSet<(u64, u32)>)>::new();
    for record in records.chunks_exact(record_bytes).take(count) {
        let kind = word(record, 20);
        if word(record, 4) != 0x10c8 || kind & 8 == 0 || kind & 7 > 1 {
            continue;
        }
        let address = u64::from(word(record, 12)) | u64::from(word(record, 16)) << 32;
        let (count, leaves) = pages.entry(address & page_mask).or_default();
        *count += 1;
        leaves.insert((address, kind & 7));
    }
    for (page, (misses, leaves)) in pages {
        let address = leaves.first().expect("a sampled leaf").0;
        let owner = crate::metal::pages::probe_page_owner(page);
        let buffer = crate::shadow::buffer_holding(address, 64);
        let (region_end, readable) = crate::host::source_region(address as usize);
        let mut sources = [0usize; 4];
        for (address, kind) in leaves {
            sources[triangle_source(address, kind) as usize] += 1;
        }
        let update = if repair && sources[TriangleSource::Valid as usize] != 0 {
            crate::metal::pages::repair_sampled_bvh_page(page)
        } else {
            Unchanged
        };
        tracing::info!(
            frame,
            sampled_frame,
            page = format_args!("{page:#x}"),
            address = format_args!("{address:#x}"),
            misses,
            named = owner.as_ref().is_some_and(|owner| owner.named),
            covered = owner.as_ref().is_some_and(|owner| owner.covered),
            expired = owner.as_ref().is_some_and(|owner| owner.expired),
            wrap_bytes = owner.as_ref().map_or(0, |owner| owner.wrap_bytes),
            wrap = ?owner.and_then(|owner| owner.wrap),
            ?buffer,
            readable,
            cpu_valid = sources[TriangleSource::Valid as usize],
            cpu_degenerate = sources[TriangleSource::Degenerate as usize],
            cpu_non_finite = sources[TriangleSource::NonFinite as usize],
            cpu_unreadable = sources[TriangleSource::Unreadable as usize],
            repair,
            published = update == Published,
            retained = update == Retained,
            region_end = format_args!("{region_end:#x}"),
            "metal primary BVH page owner after a shader miss"
        );
    }
}

enum TriangleSource {
    Valid,
    Degenerate,
    NonFinite,
    Unreadable,
}

/// Check the sampled leaf against CPU memory before publishing its page.
fn triangle_source(address: u64, kind: u32) -> TriangleSource {
    let mut bytes = [0; 48];
    if !address.is_multiple_of(64) || !crate::host::read_into(address as *const u8, &mut bytes) {
        return TriangleSource::Unreadable;
    }
    let indices = if kind == 0 { [0, 1, 2] } else { [1, 3, 2] };
    let [a, b, c]: [[f64; 3]; 3] = indices.map(|vertex| std::array::from_fn(|axis| {
        let offset = (vertex * 3 + axis) * 4;
        let bits = u32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("one vertex word"));
        f64::from(f32::from_bits(bits))
    }));
    if !a.into_iter().chain(b).chain(c).all(f64::is_finite) {
        return TriangleSource::NonFinite;
    }
    let u = std::array::from_fn::<_, 3, _>(|axis| b[axis] - a[axis]);
    let v = std::array::from_fn::<_, 3, _>(|axis| c[axis] - a[axis]);
    let nondegenerate = (0..3).any(|axis| {
        let i = (axis + 1) % 3;
        let j = (axis + 2) % 3;
        u[i] * v[j] != u[j] * v[i]
    });
    if nondegenerate { TriangleSource::Valid } else { TriangleSource::Degenerate }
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
