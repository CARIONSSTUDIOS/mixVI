//! Resolve the textures selected material shaders name through the heap.

use super::{Recording, Root, This};
use crate::descriptor::View;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy)]
pub(super) struct MaterialLayout {
    pub(super) kind: &'static str,
    table_offset: u64,
    pub(super) words: &'static [u8],
}

const ALPHA_TABLE: u64 = 672;
const DEFERRED_TABLE: u64 = 688;
const NINE_WORDS: &[u8] = &[0, 1, 2, 3, 4, 5, 6, 7, 8];
const SEVEN_WORDS: &[u8] = &[0, 1, 2, 3, 4, 5, 6];

pub(super) fn material_layout(hash: &str) -> Option<MaterialLayout> {
    let (kind, table_offset, words): (_, _, &[u8]) = match hash {
        "6695d7f5e3f6d351" => ("head", DEFERRED_TABLE, NINE_WORDS),
        "398971d1222d8f95" => ("skin", DEFERRED_TABLE, NINE_WORDS),
        "9106dcae9c22bb51" => ("eye", DEFERRED_TABLE, SEVEN_WORDS),
        "a402e650d0acbc92" => ("standard", DEFERRED_TABLE, SEVEN_WORDS),
        "dcd05f8eed112e8f" => ("cutout", DEFERRED_TABLE, SEVEN_WORDS),
        "818a9a0ec6a53abb" => ("multi-uv", DEFERRED_TABLE, &[2]),
        "1b76b94a7050f184" => ("sheen", DEFERRED_TABLE, &[2]),
        "c720c39d47924869" => ("alpha-transmission", ALPHA_TABLE, &[0, 1, 4, 5, 6, 7, 8]),
        "d16aa6328e7f5025" => ("alpha-prepass", ALPHA_TABLE, &[0, 1, 4, 5, 6, 8]),
        _ => return None,
    };
    Some(MaterialLayout { kind, table_offset, words })
}

pub(super) struct MaterialTextures {
    pub(super) buffer: u64,
    pub(super) offset: u32,
    pub(super) indices: [u32; 9],
}

impl Recording {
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
        let mut bytes = [0; 36];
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
        let mut indices = [0; 9];
        for (index, &word) in indices.iter_mut().zip(layout.words) {
            let at = usize::from(word) * 4;
            *index = u32::from_le_bytes(bytes[at..at + 4].try_into().expect("one texture index"));
        }
        Some(MaterialTextures { buffer, offset, indices })
    }

    pub(super) fn prepare_material_textures(&mut self, hash: &str) {
        let Some(layout) = material_layout(hash) else { return };
        static CHARACTER: OnceLock<bool> = OnceLock::new();
        static ALPHA: OnceLock<bool> = OnceLock::new();
        let (setting, name) = if layout.table_offset == ALPHA_TABLE {
            (&ALPHA, "VICTORY_METAL_ALPHA_SOURCES")
        } else {
            (&CHARACTER, "VICTORY_METAL_CHARACTER_SOURCES")
        };
        if !*setting.get_or_init(|| crate::switch::on(name)) {
            return;
        }
        let Some((start, end, step, heap)) = self.heap_spans[0] else { return };
        let Some(mut material) = self.material_textures(layout) else { return };
        let indices = &mut material.indices[..layout.words.len()];
        indices.sort_unstable();

        let mut slots = [(0, 0); 9];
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
                self.current.keep.push(texture);
                ready += 1;
            }
        }
        static LOGGED_CHARACTER: AtomicU64 = AtomicU64::new(0);
        static LOGGED_ALPHA: AtomicU64 = AtomicU64::new(0);
        let logged = if layout.table_offset == ALPHA_TABLE { &LOGGED_ALPHA } else { &LOGGED_CHARACTER };
        if logged.fetch_add(1, Ordering::Relaxed) < 20 {
            tracing::info!(frame = crate::frame::current(), kind = layout.kind, ready, count,
                material_buffer = material.buffer, material_offset = material.offset, setting = name,
                "metal material textures prepared for the draw");
        }
    }
}
