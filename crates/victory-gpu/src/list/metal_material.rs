//! Resolve the resources selected character shaders name through the heap.

use super::{Recording, Root, This};
use crate::descriptor::View;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy)]
pub(super) struct MaterialLayout {
    pub(super) kind: &'static str,
    table_offset: u64,
    pub(super) words: &'static [u8],
    additional_character: bool,
}

const ALPHA_TABLE: u64 = 672;
const DEFERRED_TABLE: u64 = 688;
const MAX_MATERIAL_WORDS: usize = 12;
const TWELVE_WORDS: &[u8] = &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
const NINE_WORDS: &[u8] = &[0, 1, 2, 3, 4, 5, 6, 7, 8];
const SEVEN_WORDS: &[u8] = &[0, 1, 2, 3, 4, 5, 6];

pub(super) fn material_layout(hash: &str) -> Option<MaterialLayout> {
    let (kind, table_offset, words, additional_character): (_, _, &[u8], _) = match hash {
        "6695d7f5e3f6d351" => ("head", DEFERRED_TABLE, NINE_WORDS, false),
        "398971d1222d8f95" => ("skin", DEFERRED_TABLE, NINE_WORDS, false),
        "9106dcae9c22bb51" => ("eye", DEFERRED_TABLE, SEVEN_WORDS, false),
        "a402e650d0acbc92" => ("standard", DEFERRED_TABLE, SEVEN_WORDS, false),
        "dcd05f8eed112e8f" => ("cutout", DEFERRED_TABLE, SEVEN_WORDS, false),
        "818a9a0ec6a53abb" => ("multi-uv", DEFERRED_TABLE, &[2], false),
        "1b76b94a7050f184" => ("sheen", DEFERRED_TABLE, &[2], false),
        "c720c39d47924869" => ("alpha-transmission", ALPHA_TABLE, &[0, 1, 4, 5, 6, 7, 8], false),
        "d16aa6328e7f5025" => ("alpha-prepass", ALPHA_TABLE, &[0, 1, 4, 5, 6, 8], false),
        // These variants use the same table and byte-offset root constant.
        "fc1cab9b70dd327a" | "a223e485dd8247a3" | "46395a33fdf2a3fa" =>
            ("standard-variant", DEFERRED_TABLE, SEVEN_WORDS, true),
        "7fe75645c406cac6" => ("eye-decal", DEFERRED_TABLE, SEVEN_WORDS, true),
        "b15ba4896d650511" | "a825f7c6be0de95c" => ("head-packed", DEFERRED_TABLE, NINE_WORDS, true),
        "93667197d3d05e1c" | "9716fb5c196992bd" => ("skin-packed", DEFERRED_TABLE, TWELVE_WORDS, true),
        "a0f0a3c97bd2074d" | "9452ffb5434e4e15" | "b36c288fccc767b0"
        | "55cf1a9737f7672f" | "94d281151ca58b4f" | "62f761fb777fc811" =>
            ("multi-uv-variant", DEFERRED_TABLE, &[2], true),
        _ => return None,
    };
    Some(MaterialLayout { kind, table_offset, words, additional_character })
}

pub(super) struct MaterialTextures {
    pub(super) buffer: u64,
    pub(super) offset: u32,
    pub(super) indices: [u32; MAX_MATERIAL_WORDS],
}

pub(super) struct PackedClothingViews {
    pub(super) vertex: u64,
    pub(super) indices: u64,
    pub(super) index_bytes: u64,
}

impl Recording {
    pub(super) fn packed_clothing_views(
        &self,
        pipeline: &crate::pipeline::metal::MetalPipeline,
    ) -> Option<PackedClothingViews> {
        if !pipeline.mesh || !pipeline.stages.iter().any(|(shader, stage)| {
            *stage == victory_shader::emit::root::Visibility::Mesh
                && matches!(shader.hash.as_str(), "093c64546c55554e" | "41b1fbed3ee9b8ff")
        }) {
            return None;
        }
        let Root::View(vertex) = *self.roots[0].get(3)? else { return None };
        let Root::Table(table) = *self.roots[0].get(1)? else { return None };
        let view = crate::descriptor::view(table.checked_add(24 * 4)?)?;
        let (indices, index_bytes) = crate::descriptor::host::buffer_range(&view)?;
        Some(PackedClothingViews { vertex, indices, index_bytes })
    }

    /// In a requested geometry capture, map the span from graphics root 3
    /// to its nearby index view for these packed vertex programs.
    pub(super) fn name_packed_clothing_pages(&self, pipeline: &crate::pipeline::metal::MetalPipeline) {
        static ENABLED: OnceLock<bool> = OnceLock::new();
        if !pipeline.mesh
            || !*ENABLED.get_or_init(|| crate::switch::on("VICTORY_METAL_TRACE_PACKED_CLOTHING_PAGES"))
            || !super::probe::trace_clothing_geometry(crate::frame::current())
        {
            return;
        }
        let Some(PackedClothingViews { vertex, indices, index_bytes }) = self.packed_clothing_views(pipeline) else { return };

        let (end, readable) = crate::host::source_region(vertex as usize);
        let available = end.saturating_sub(vertex as usize) as u64;
        let mut position = [0; 4];
        if !readable || available < 4 || !crate::host::read_into(vertex as *const u8, &mut position) {
            return;
        }
        let position = u32::from_le_bytes(position);
        let extent = packed_clothing_extent(vertex, indices, index_bytes, position).filter(|&len| len <= available);
        static REPORTED: AtomicU64 = AtomicU64::new(0);
        let report = REPORTED.fetch_add(1, Ordering::Relaxed) < 32;
        let before = report.then(|| crate::metal::pages::probe_named_pages(vertex, 16));
        if let Some(len) = extent {
            crate::metal::pages::name_complete_holding(vertex, len);
        }
        if let Some(before) = before {
            let after = crate::metal::pages::probe_named_pages(vertex, 16);
            tracing::info!(frame = crate::frame::current(), vertex, indices, index_bytes, ?extent,
                position = format_args!("{position:#010x}"),
                before = format_args!("{before:#06x}"), after = format_args!("{after:#06x}"),
                "metal checked the requested packed clothing extent");
        }
    }

    pub(super) fn material_textures(&self, layout: MaterialLayout) -> Option<MaterialTextures> {
        // The second dword of b500 is a byte offset into the material index
        // buffer in graphics root table 0. The selected words become heap
        // indices in the shader's corresponding texture heap.
        let offset = match self.roots[0].get(4) {
            Some(Root::Constants(values)) => values.get(1).copied().unwrap_or(0),
            _ => 0,
        };
        let &Root::Table(table) = self.roots[0].first()? else { return None };
        let view = crate::descriptor::view(table.checked_add(layout.table_offset * 4)?)?;
        let (buffer, len) = crate::descriptor::host::buffer_range(&view)?;
        let mut bytes = [0; MAX_MATERIAL_WORDS * 4];
        let first = usize::from(layout.words[0]);
        let last = usize::from(*layout.words.last()?);
        let field = u64::from(offset) + first as u64 * 4;
        let read = &mut bytes[first * 4..(last + 1) * 4];
        if field + read.len() as u64 > len {
            return None;
        }
        let address = buffer.checked_add(field)?;
        if !crate::host::read_into(address as *const u8, read) {
            return None;
        }
        let mut indices = [0; MAX_MATERIAL_WORDS];
        for (index, &word) in indices.iter_mut().zip(layout.words) {
            let at = usize::from(word) * 4;
            *index = u32::from_le_bytes(bytes[at..at + 4].try_into().expect("one texture index"));
        }
        Some(MaterialTextures { buffer, offset, indices })
    }

    pub(super) fn prepare_material_textures(&mut self, hash: &str) {
        let Some(layout) = material_layout(hash) else { return };
        static CHARACTER: OnceLock<bool> = OnceLock::new();
        static ADDITIONAL_CHARACTER: OnceLock<bool> = OnceLock::new();
        static ALPHA: OnceLock<bool> = OnceLock::new();
        let (setting, name) = if layout.table_offset == ALPHA_TABLE {
            (&ALPHA, "VICTORY_METAL_ALPHA_SOURCES")
        } else if layout.additional_character {
            (&ADDITIONAL_CHARACTER, "VICTORY_METAL_EXTENDED_CHARACTER_SOURCES")
        } else {
            (&CHARACTER, "VICTORY_METAL_CHARACTER_SOURCES")
        };
        if !*setting.get_or_init(|| crate::switch::on(name)) {
            return;
        }
        let Some((start, end, step, heap)) = self.heap_spans[0] else { return };
        let Some(mut material) = self.material_textures(layout) else { return };
        static POLL_HEAD: OnceLock<bool> = OnceLock::new();
        static POLL_HEAD_DETAIL: OnceLock<bool> = OnceLock::new();
        static POLL_CLOTHING: OnceLock<bool> = OnceLock::new();
        static POLL_BODY: OnceLock<bool> = OnceLock::new();
        let poll_primary = match layout.kind {
            "head" | "head-packed" => *POLL_HEAD.get_or_init(|| crate::switch::on("VICTORY_METAL_ACTIVE_HEAD_TEXTURES")),
            "multi-uv" | "multi-uv-variant" => *POLL_CLOTHING.get_or_init(|| crate::switch::on("VICTORY_METAL_ACTIVE_CLOTHING_TEXTURES")),
            _ => false,
        };
        let poll_body = matches!(layout.kind, "skin" | "skin-packed" | "standard" | "standard-variant" | "cutout")
            && *POLL_BODY.get_or_init(|| crate::switch::on("VICTORY_METAL_ACTIVE_BODY_TEXTURES"));
        let primary_index = material.indices[0];
        // These secondary head bindings can retain older texture blocks
        // after the primary mip chain already matches the title.
        let head_detail = (matches!(layout.kind, "head" | "head-packed")
            && *POLL_HEAD_DETAIL.get_or_init(|| crate::switch::on("VICTORY_METAL_ACTIVE_HEAD_DETAIL")))
            .then(|| [3, 4, 6, 7, 8].map(|word| material.indices[word]));
        let indices = &mut material.indices[..layout.words.len()];
        indices.sort_unstable();

        let mut slots = [(0, 0); MAX_MATERIAL_WORDS];
        let mut count = 0;
        let mut region = (0, false);
        for &index in indices.iter() {
            let Some(handle) = u64::from(index).checked_mul(step).and_then(|n| start.checked_add(n)) else {
                continue;
            };
            if handle >= end || (count > 0 && slots[count - 1].0 == index) {
                continue;
            }
            if handle as usize >= region.0 {
                region = crate::host::source_region(handle as usize);
            }
            if !region.1 || handle as usize + 12 > region.0 {
                continue;
            }
            let Some(view) = crate::descriptor::view(handle) else { continue };
            let is_texture = match &*view {
                View::Placed(false, resource, _) => resource[0] != 1,
                View::Shader(resource, _) => crate::resource::texture_memory(*resource as This).is_some(),
                _ => false,
            };
            if is_texture {
                slots[count] = (index, handle);
                count += 1;
            }
        }
        let slots = &mut slots[..count];
        heap.sync_indices(slots, true);
        let mut ready = 0;
        for &(index, _) in slots.iter() {
            if let Some(texture) = heap.tex_at(index) {
                crate::metal::texture::note_sampled(&texture);
                if poll_body || (poll_primary && index == primary_index)
                    || head_detail.is_some_and(|indices| indices.contains(&index))
                {
                    crate::metal::texture::poll_material(&texture);
                }
                self.current.keep.push(texture);
                ready += 1;
            }
        }
        static LOGGED_CHARACTER: AtomicU64 = AtomicU64::new(0);
        static LOGGED_ADDITIONAL: AtomicU64 = AtomicU64::new(0);
        static LOGGED_ALPHA: AtomicU64 = AtomicU64::new(0);
        let logged = if layout.table_offset == ALPHA_TABLE {
            &LOGGED_ALPHA
        } else if layout.additional_character {
            &LOGGED_ADDITIONAL
        } else {
            &LOGGED_CHARACTER
        };
        if logged.fetch_add(1, Ordering::Relaxed) < 20 {
            tracing::info!(frame = crate::frame::current(), kind = layout.kind, ready, count,
                material_buffer = material.buffer, material_offset = material.offset, setting = name,
                "metal material textures prepared for the draw");
        }
    }
}

fn packed_clothing_extent(vertex: u64, indices: u64, index_bytes: u64, position: u32) -> Option<u64> {
    let offset = indices.checked_sub(vertex)?;
    let total = offset.checked_add(index_bytes)?;
    let stride = (position >> 3) & 60;
    let first = u64::from((position >> 7) & 0x01ff_fffc);
    (vertex != 0 && index_bytes != 0 && stride >= 8 && first + 8 <= offset
        && total <= 4 << 20 && (vertex & 0xffff) + total > 1 << 16)
        .then_some(total)
}

#[cfg(test)]
mod tests {
    use super::packed_clothing_extent;

    #[test]
    fn identifies_a_packed_clothing_range_from_its_positions_and_indices() {
        let vertex = 0x2_0000;
        let position = (512 << 7) | (20 << 3);
        assert_eq!(packed_clothing_extent(vertex, vertex + 0x22_000, 0x3400, position), Some(0x25_400));
        assert_eq!(packed_clothing_extent(vertex, vertex + 128, 0x3_0000, position), None);
        assert_eq!(packed_clothing_extent(vertex, vertex + 0x22_000, 0, position), None);
        assert_eq!(packed_clothing_extent(vertex, vertex + 0x22_000, 0x3400, 0), None);
        assert_eq!(packed_clothing_extent(vertex, vertex - 128, 0x3_0000, position), None);
        assert_eq!(packed_clothing_extent(vertex, vertex + 0x40_0000, 0x3400, position), None);
    }
}
