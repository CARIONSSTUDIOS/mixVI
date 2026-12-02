//! Resolve the textures the deferred character shaders name through the heap.

use super::{Recording, Root, This};
use crate::descriptor::View;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) fn character_material(hash: &str) -> Option<&'static str> {
    match hash {
        "6695d7f5e3f6d351" => Some("head"),
        "398971d1222d8f95" => Some("skin"),
        _ => None,
    }
}

pub(super) struct CharacterTextures {
    pub(super) buffer: u64,
    pub(super) offset: u32,
    pub(super) indices: [u32; 9],
}

impl Recording {
    pub(super) fn character_textures(&self) -> Option<CharacterTextures> {
        // The second dword of b500 is a byte offset into the material index
        // buffer t36. The two deferred shaders load nine indices from it.
        let offset = match self.roots[0].get(4) {
            Some(Root::Constants(values)) => values.get(1).copied().unwrap_or(0),
            _ => 0,
        };
        let &Root::Table(table) = self.roots[0].first()? else { return None };
        let view = crate::descriptor::view(table.checked_add(688 * 4)?)?;
        let (buffer, len) = crate::descriptor::host::buffer_range(&view)?;
        let mut bytes = [0; 36];
        if u64::from(offset) + bytes.len() as u64 > len {
            return None;
        }
        let address = buffer.checked_add(u64::from(offset))?;
        if !crate::host::read_into(address as *const u8, &mut bytes) {
            return None;
        }
        let indices = std::array::from_fn(|i| {
            u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().expect("one texture index"))
        });
        Some(CharacterTextures { buffer, offset, indices })
    }

    pub(super) fn prepare_character_textures(&mut self, hash: &str) {
        let Some(kind) = character_material(hash) else { return };
        static ON: OnceLock<bool> = OnceLock::new();
        if !*ON.get_or_init(|| crate::switch::on("VICTORY_METAL_CHARACTER_SOURCES")) {
            return;
        }
        let Some((start, end, step, heap)) = self.heap_spans[0] else { return };
        let Some(mut material) = self.character_textures() else { return };
        material.indices.sort_unstable();

        let mut slots = [(0, 0); 9];
        let mut count = 0;
        let mut region = (0, false);
        for index in material.indices {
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
        static LOGGED: AtomicU64 = AtomicU64::new(0);
        if LOGGED.fetch_add(1, Ordering::Relaxed) < 20 {
            tracing::info!(frame = crate::frame::current(), kind, ready, count,
                material_buffer = material.buffer, material_offset = material.offset,
                "metal character textures prepared for the draw");
        }
    }
}
