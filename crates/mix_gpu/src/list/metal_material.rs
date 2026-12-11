//! Resolve the resources selected character shaders name through the heap.

use super::{Recording, Root, This};
use crate::descriptor::View;
use crate::metal::pages::{self, PAGE_SHIFT};
use std::collections::BTreeSet;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy)]
pub(super) struct MaterialLayout {
    pub(super) kind: &'static str,
    table_offset: u64,
    pub(super) words: &'static [u8],
    additional_character: bool,
}

impl MaterialLayout {
    pub(super) fn is_world(self) -> bool {
        matches!(self.kind, "world-standard" | "world-decal")
    }
}

const ALPHA_TABLE: u64 = 672;
const DEFERRED_TABLE: u64 = 688;
const FIGURE_CONSTANTS_DWORD: u64 = 56;
const FIGURE_TEXTURES_DWORD: u64 = 160;
const FIGURE_TEXTURE_MASK: u32 = (1 << 27) - 1;
const FIGURE_TEXTURE_BASE: &[u32] = &[0, 4, 8, 12];
const MAX_MATERIAL_WORDS: usize = 12;
const MAX_MATERIAL_TEXTURES: usize = 14;
const PACKED_VERTEX_HEADER_BYTES: usize = 64;
const PAGE_SIZE: u64 = 1 << PAGE_SHIFT;
const TWELVE_WORDS: &[u8] = &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
const NINE_WORDS: &[u8] = &[0, 1, 2, 3, 4, 5, 6, 7, 8];
const SEVEN_WORDS: &[u8] = &[0, 1, 2, 3, 4, 5, 6];

/// Pixel programs used by the opening character draws that can miss first use.
pub(crate) fn opening_character_shader(hash: &str) -> bool {
    // The skin bake writes an input to the later skin materials.
    hash == "c0a7fe77b1862e10"
        || material_layout(hash).is_some_and(|layout| {
            matches!(
                layout.kind,
                "head" | "head-packed" | "skin" | "skin-packed" | "eye" | "eye-decal"
            )
        })
}

pub(super) fn material_layout(hash: &str) -> Option<MaterialLayout> {
    let (kind, table_offset, words, additional_character): (_, _, &[u8], _) = match hash {
        // The deferred emissive layer reads these six indices relative to b500's byte offset.
        "909d7b7af414d9e0" => ("emissive-layer", DEFERRED_TABLE, &[0, 1, 3, 4, 5, 6], false),
        "43e24028d4a1faef" => ("world-standard", DEFERRED_TABLE, &[0, 1, 3, 4, 5], false),
        "57a27c5e2e1d62a9" => ("world-decal", DEFERRED_TABLE, &[0, 1, 2, 3, 4], false),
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
    pub(super) indices: [u32; MAX_MATERIAL_TEXTURES],
}

/// The extra texture-index locations verified for each figure pixel shader.
fn figure_texture_offsets(hash: &str) -> Option<&'static [u32]> {
    match hash {
        "818a9a0ec6a53abb" | "94d281151ca58b4f" => Some(&[2196]),
        "b36c288fccc767b0" => Some(&[3824]),
        "1b76b94a7050f184" => Some(&[1944, 1960, 1976, 1992, 2008, 2024, 2040, 2056, 2196]),
        _ => None,
    }
}

pub(super) struct PackedClothingViews {
    pub(super) vertex: u64,
    pub(super) indices: u64,
    pub(super) index_bytes: u64,
}

impl PackedClothingViews {
    /// The positions of this packed layout run from word 0's stream
    /// start to word 2's tangent-stream start. Capture the first page.
    pub(super) fn positions_on_root_page(&self) -> Option<(u64, u64)> {
        let mut header = [0; PACKED_VERTEX_HEADER_BYTES];
        if !crate::host::read_into(self.vertex as *const u8, &mut header[..12]) {
            return None;
        }
        let position = packed_clothing_word(&header, 0);
        let tangent = packed_clothing_word(&header, 2);
        let start = u64::from((position >> 7) & 0x01ff_fffc);
        let end = u64::from((tangent >> 7) & 0x01ff_fffc);
        let bytes = end.checked_sub(start)?;
        if position & 0x1ff != 0x42 || tangent & 0x1ff != 0x21
            || start < header.len() as u64 || bytes == 0 || bytes % 8 != 0
            || (self.vertex & (PAGE_SIZE - 1)) + end > PAGE_SIZE
        {
            return None;
        }
        Some((self.vertex.checked_add(start)?, bytes))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PackedClothingUvPages {
    Off,
    Requested,
    EveryDraw,
}

impl Recording {
    pub(super) fn packed_clothing_views(&self) -> Option<PackedClothingViews> {
        let Root::View(vertex) = *self.roots[0].get(3)? else { return None };
        let Root::Table(table) = *self.roots[0].get(1)? else { return None };
        let view = crate::descriptor::view(table.checked_add(24 * 4)?)?;
        let (indices, index_bytes) = crate::descriptor::host::buffer_range(&view)?;
        Some(PackedClothingViews { vertex, indices, index_bytes })
    }

    /// The packed mesh shader derives its UV and color addresses from a
    /// header at root 3. Naming the root and index views may skip the pages
    /// where those streams start. A capture can also map the whole extent.
    pub(super) fn name_packed_clothing_pages(&self, pipeline: &crate::pipeline::metal::MetalPipeline) {
        if !pipeline.mesh {
            return;
        }
        static TRACE: OnceLock<bool> = OnceLock::new();
        static UV_PAGES: OnceLock<PackedClothingUvPages> = OnceLock::new();
        let trace = *TRACE.get_or_init(|| crate::switch::on("MIX_METAL_TRACE_PACKED_CLOTHING_PAGES"));
        let uv_mode = *UV_PAGES.get_or_init(|| {
            let value = std::env::var_os("MIX_METAL_PACKED_CLOTHING_UV_PAGES");
            match value.as_deref() {
                Some(value) if value == "request" => PackedClothingUvPages::Requested,
                value if crate::switch::value_is_on(value) => PackedClothingUvPages::EveryDraw,
                _ => PackedClothingUvPages::Off,
            }
        });
        let capture = (trace || uv_mode != PackedClothingUvPages::Off)
            && super::probe::trace_clothing_geometry(crate::frame::current());
        let whole_extent = trace && capture;
        let uv_pages = match uv_mode {
            PackedClothingUvPages::Off => false,
            PackedClothingUvPages::Requested => capture,
            PackedClothingUvPages::EveryDraw => true,
        };
        if !whole_extent && !uv_pages {
            return;
        }
        let Some((mesh, _)) = pipeline.stages.iter().find(|(_, stage)|
            *stage == mix_shader::emit::root::Visibility::Mesh) else { return };
        let multi_uv = match mesh.hash.as_str() {
            "093c64546c55554e" => true,
            "41b1fbed3ee9b8ff" => false,
            _ => return,
        };
        let Some(PackedClothingViews { vertex, indices, index_bytes }) = self.packed_clothing_views() else { return };
        let uv_pages = uv_pages && multi_uv && (indices >> PAGE_SHIFT).saturating_sub(vertex >> PAGE_SHIFT) > 1;
        if !whole_extent && !uv_pages {
            return;
        }

        let (end, readable) = crate::host::source_region(vertex as usize);
        let available = end.saturating_sub(vertex as usize) as u64;
        let mut header = [0; PACKED_VERTEX_HEADER_BYTES];
        let header_len = if uv_pages { header.len() } else { 4 };
        if !readable || available < header_len as u64
            || !crate::host::read_into(vertex as *const u8, &mut header[..header_len])
        {
            return;
        }
        let position = packed_clothing_word(&header, 0);
        let extent = packed_clothing_extent(vertex, indices, index_bytes, position).filter(|&len| len <= available);
        let attributes = if uv_pages && extent.is_some() {
            packed_clothing_uv_pages(vertex, indices, &header)
        } else {
            0
        };
        static REPORTED: AtomicU64 = AtomicU64::new(0);
        let report = capture && REPORTED.fetch_add(1, Ordering::Relaxed) < 32;
        let before = report.then(|| pages::probe_named_pages(vertex, 16));
        if let Some(len) = extent.filter(|_| whole_extent) {
            pages::name_complete_holding(vertex, len);
        } else {
            let base = vertex & !(PAGE_SIZE - 1);
            let mut remaining = attributes;
            while remaining != 0 {
                let page = remaining.trailing_zeros();
                remaining &= remaining - 1;
                pages::name_holding(base + (u64::from(page) << PAGE_SHIFT), 1);
            }
        }
        if let Some(before) = before {
            let after = pages::probe_named_pages(vertex, 16);
            tracing::info!(frame = crate::frame::current(), vertex, indices, index_bytes, ?extent,
                position = format_args!("{position:#010x}"),
                attributes = format_args!("{attributes:#06x}"), whole_extent,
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
        let mut indices = [0; MAX_MATERIAL_TEXTURES];
        for (index, &word) in indices.iter_mut().zip(layout.words) {
            let at = usize::from(word) * 4;
            *index = u32::from_le_bytes(bytes[at..at + 4].try_into().expect("one texture index"));
        }
        Some(MaterialTextures { buffer, offset, indices })
    }

    /// The figure CBV's dword 7 locates its texture block in a second SRV.
    /// The pixel shader uses those heap indices as well as the b500 material.
    fn figure_texture_indices(&self, offsets: &[u32], indices: &mut [u32]) -> Option<usize> {
        let view = |slot, dword: u64| {
            let &Root::Table(table) = self.roots[0].get(slot)? else { return None };
            let handle = table.checked_add(dword * 4)?;
            let (end, readable) = crate::host::source_region(handle as usize);
            if !readable || handle.checked_add(12)? > end as u64 {
                return None;
            }
            crate::descriptor::view(handle)
        };
        let figure = view(1, FIGURE_CONSTANTS_DWORD)?;
        let View::Constant(address, size) = *figure else { return None };
        let mut base = [0; 4];
        if !read_material_bytes(address, u64::from(size), 7 * 4, &mut base) {
            return None;
        }
        let base = u32::from_le_bytes(base);
        let textures = view(0, FIGURE_TEXTURES_DWORD)?;
        if !matches!(*textures, View::Shader(..) | View::Placed(false, ..)) {
            return None;
        }
        let (address, size) = crate::descriptor::host::buffer_range(&textures)?;
        let mut added = 0;
        for section in [FIGURE_TEXTURE_BASE, offsets] {
            added += read_figure_texture_indices(address, size, base, section, &mut indices[added..]);
        }
        Some(added)
    }

    fn trace_phone_display_binding(&self, layout: MaterialLayout) {
        let Some(material) = self.material_textures(layout) else { return };
        let Some(word) = layout.words.iter().position(|&word| word == 6) else { return };
        let index = material.indices[word];
        let Some((_, _, _, heap)) = self.heap_spans[0] else { return };
        let texture = heap.tex_at(index);
        let resource = texture.as_ref().map(|texture| texture.resource_id);
        let frame = crate::frame::current();
        type Seen = (u64, BTreeSet<(u32, Option<u64>)>);
        static SEEN: Mutex<Seen> = Mutex::new((0, BTreeSet::new()));
        let mut seen = SEEN.lock().unwrap_or_else(|error| error.into_inner());
        if seen.0 != frame {
            seen.0 = frame;
            seen.1.clear();
        }
        if seen.1.insert((index, resource)) {
            let binding = texture.as_ref().map(|texture| {
                (texture.width, texture.height, texture.handle, texture.memory, texture.format)
            });
            tracing::info!(frame, index, ?resource, ?binding, material_offset = material.offset,
                "metal phone display material binding");
        }
    }

    pub(super) fn prepare_material_textures(&mut self, hash: &str) {
        let Some(layout) = material_layout(hash) else { return };
        if layout.kind == "emissive-layer" && crate::metal::texture::phone_display_trace_on() {
            self.trace_phone_display_binding(layout);
        }
        static CHARACTER: OnceLock<bool> = OnceLock::new();
        static ADDITIONAL_CHARACTER: OnceLock<bool> = OnceLock::new();
        static ALPHA: OnceLock<bool> = OnceLock::new();
        static EMISSIVE: OnceLock<bool> = OnceLock::new();
        static WORLD: OnceLock<bool> = OnceLock::new();
        static DECAL_DEFERRED: OnceLock<bool> = OnceLock::new();
        static WORLD_DEFERRED: OnceLock<bool> = OnceLock::new();
        const DECAL_DEFERRED_SWITCH: &str = "MIX_METAL_DECAL_DEFERRED_SOURCES";
        const WORLD_DEFERRED_SWITCH: &str = "MIX_METAL_WORLD_DEFERRED_SOURCES";
        let (setting, name) = if layout.kind == "emissive-layer" {
            (&EMISSIVE, "MIX_METAL_EMISSIVE_LAYER_SOURCES")
        } else if layout.is_world() {
            (&WORLD, "MIX_METAL_WORLD_MATERIAL_SOURCES")
        } else if layout.table_offset == ALPHA_TABLE {
            (&ALPHA, "MIX_METAL_ALPHA_SOURCES")
        } else if layout.additional_character {
            (&ADDITIONAL_CHARACTER, "MIX_METAL_EXTENDED_CHARACTER_SOURCES")
        } else {
            (&CHARACTER, "MIX_METAL_CHARACTER_SOURCES")
        };
        let prepare_all = *setting.get_or_init(|| crate::switch::on(name));
        let deferred_retry = !prepare_all
            && ((layout.kind == "world-decal"
                && *DECAL_DEFERRED.get_or_init(|| crate::switch::on(DECAL_DEFERRED_SWITCH)))
                || (layout.is_world()
                    && *WORLD_DEFERRED.get_or_init(|| crate::switch::on(WORLD_DEFERRED_SWITCH))));
        if !prepare_all && !deferred_retry {
            return;
        }
        let Some((start, end, step, heap)) = self.heap_spans[0] else { return };
        let material = self.material_textures(layout);
        let mut indices = material.as_ref().map_or([0; MAX_MATERIAL_TEXTURES], |m| m.indices);
        let direct_count = material.as_ref().map_or(0, |_| layout.words.len());
        static FIGURE: OnceLock<bool> = OnceLock::new();
        let mut texture_count = direct_count;
        if let Some(offsets) = figure_texture_offsets(hash)
            && *FIGURE.get_or_init(|| crate::switch::on("MIX_METAL_FIGURE_TEXTURES"))
            && let Some(added) = self.figure_texture_indices(offsets, &mut indices[direct_count..])
        {
            texture_count += added;
            static LOGGED_FIGURE: AtomicU64 = AtomicU64::new(0);
            if added != 0 && LOGGED_FIGURE.fetch_add(1, Ordering::Relaxed) < 24 {
                tracing::info!(frame = crate::frame::current(), shader = hash,
                    indices = ?&indices[direct_count..texture_count],
                    "metal found per-figure texture indices");
            }
        }
        if texture_count == 0 {
            return;
        }
        static POLL_HEAD: OnceLock<bool> = OnceLock::new();
        static POLL_HEAD_DETAIL: OnceLock<bool> = OnceLock::new();
        static POLL_CLOTHING: OnceLock<bool> = OnceLock::new();
        static POLL_BODY: OnceLock<bool> = OnceLock::new();
        let poll_primary = match layout.kind {
            "head" | "head-packed" => *POLL_HEAD.get_or_init(|| crate::switch::on("MIX_METAL_ACTIVE_HEAD_TEXTURES")),
            "multi-uv" | "multi-uv-variant" => *POLL_CLOTHING.get_or_init(|| crate::switch::on("MIX_METAL_ACTIVE_CLOTHING_TEXTURES")),
            _ => false,
        };
        let poll_body = matches!(layout.kind, "skin" | "skin-packed" | "standard" | "standard-variant" | "cutout")
            && *POLL_BODY.get_or_init(|| crate::switch::on("MIX_METAL_ACTIVE_BODY_TEXTURES"));
        let primary_index = material.as_ref().map(|m| m.indices[0]);
        // These secondary head bindings can retain older texture blocks
        // after the primary mip chain already matches the title.
        let head_detail = (matches!(layout.kind, "head" | "head-packed")
            && *POLL_HEAD_DETAIL.get_or_init(|| crate::switch::on("MIX_METAL_ACTIVE_HEAD_DETAIL")))
            .then(|| [3, 4, 6, 7, 8].map(|word| indices[word]));
        let indices = &mut indices[..texture_count];
        indices.sort_unstable();

        let mut slots = [(0, 0); MAX_MATERIAL_TEXTURES];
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
            // A heap-wide fill can leave a rebound world/decal slot deferred. Only
            // revisit records that the draw actually references and need mirroring.
            if deferred_retry && !heap.needs_mirror(index, handle) {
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
        if deferred_retry && count == 0 {
            return;
        }
        let slots = &mut slots[..count];
        heap.sync_indices(slots, true);
        let mut ready = 0;
        static PRIORITIZE_MISSING: OnceLock<bool> = OnceLock::new();
        let prioritize_missing = matches!(layout.kind, "head" | "head-packed" | "skin" | "skin-packed")
            && *PRIORITIZE_MISSING.get_or_init(|| crate::switch::on("MIX_LARP_PRIORITY_MATERIAL"));
        for &(index, handle) in slots.iter() {
            if let Some(texture) = heap.tex_at(index) {
                crate::metal::texture::note_sampled(&texture);
                if crate::metal::texture::gputrace::materials() {
                    crate::metal::texture::gputrace::mark_state(&texture, "material",
                        format_args!("kind={} slot={index} shader={hash}", layout.kind));
                }
                if poll_body || (poll_primary && Some(index) == primary_index)
                    || head_detail.is_some_and(|indices| indices.contains(&index))
                {
                    crate::metal::texture::poll_material(&texture);
                }
                self.current.keep.push(texture);
                ready += 1;
            } else {
                if prioritize_missing {
                    prioritize_missing_material(handle);
                }
                if crate::metal::texture::gputrace::materials() {
                    crate::metal::texture::gputrace::slot_without_texture(layout.kind, hash, index, heap.deferred_at(index));
                }
            }
        }
        static LOGGED_CHARACTER: AtomicU64 = AtomicU64::new(0);
        static LOGGED_ADDITIONAL: AtomicU64 = AtomicU64::new(0);
        static LOGGED_ALPHA: AtomicU64 = AtomicU64::new(0);
        static LOGGED_WORLD: AtomicU64 = AtomicU64::new(0);
        let logged = if layout.is_world() {
            &LOGGED_WORLD
        } else if layout.table_offset == ALPHA_TABLE {
            &LOGGED_ALPHA
        } else if layout.additional_character {
            &LOGGED_ADDITIONAL
        } else {
            &LOGGED_CHARACTER
        };
        if logged.fetch_add(1, Ordering::Relaxed) < 20 {
            let name = if deferred_retry {
                if layout.kind == "world-decal" { DECAL_DEFERRED_SWITCH } else { WORLD_DEFERRED_SWITCH }
            } else {
                name
            };
            tracing::info!(frame = crate::frame::current(), kind = layout.kind, ready, count,
                material_buffer = material.as_ref().map_or(0, |m| m.buffer),
                material_offset = material.as_ref().map_or(0, |m| m.offset), setting = name,
                "metal material textures prepared for the draw");
        }
    }
}

fn prioritize_missing_material(handle: u64) {
    let (end, readable) = crate::host::source_region(handle as usize);
    if !readable || handle as usize + 12 > end {
        return;
    }
    let Some(view) = crate::descriptor::view(handle) else { return };
    let placed = crate::descriptor::host::placed_texture(&view);
    let &View::Shader(resource, _) = placed.as_ref().unwrap_or(&view) else { return };
    if let Some((memory, _)) = crate::resource::texture_memory(resource as This) {
        crate::metal::larp_textures::prioritize_missing_material(memory as u64);
    }
}

fn read_material_bytes(address: u64, size: u64, offset: u64, bytes: &mut [u8]) -> bool {
    address != 0 && offset.checked_add(bytes.len() as u64).is_some_and(|end| end <= size)
        && address.checked_add(offset).is_some_and(|start| crate::host::read_into(start as *const u8, bytes))
}

fn read_figure_texture_indices(address: u64, size: u64, base: u32, offsets: &[u32], out: &mut [u32]) -> usize {
    let first = offsets[0];
    let Some(start) = base.checked_add(first).map(u64::from) else { return 0 };
    let end = u64::from(base) + u64::from(offsets[offsets.len() - 1]) + 4;
    let bytes = end.min(size).min(u64::from(u32::MAX) + 1).saturating_sub(start);
    let mut words = [0; 256];
    let Some(words) = words.get_mut(..bytes as usize).filter(|words| !words.is_empty()) else { return 0 };
    if !read_material_bytes(address, size, start, words) {
        return 0;
    }
    let indices = offsets.iter().map(|offset| (*offset - first) as usize).map_while(|offset| {
        let word = words.get(offset..offset + 4)?;
        Some(u32::from_le_bytes(word.try_into().expect("one texture index")) & FIGURE_TEXTURE_MASK)
    });
    let mut added = 0;
    for (slot, index) in out.iter_mut().zip(indices) {
        *slot = index;
        added += 1;
    }
    added
}

fn packed_clothing_extent(vertex: u64, indices: u64, index_bytes: u64, position: u32) -> Option<u64> {
    let offset = indices.checked_sub(vertex)?;
    let total = offset.checked_add(index_bytes)?;
    let stride = (position >> 3) & 60;
    let first = u64::from((position >> 7) & 0x01ff_fffc);
    (vertex != 0 && index_bytes != 0 && stride >= 8 && first + 8 <= offset
        && total <= 4 << 20 && (vertex & (PAGE_SIZE - 1)) + total > PAGE_SIZE)
        .then_some(total)
}

fn packed_clothing_word(header: &[u8; PACKED_VERTEX_HEADER_BYTES], field: usize) -> u32 {
    u32::from_le_bytes(header[field * 4..][..4].try_into().unwrap())
}

fn packed_clothing_uv_pages(vertex: u64, indices: u64, header: &[u8; PACKED_VERTEX_HEADER_BYTES]) -> u64 {
    let first_page = vertex >> PAGE_SHIFT;
    let index_page = indices >> PAGE_SHIFT;
    // The multi-UV mesh shader reads UVs from words 3, 4, 14, 15 and color
    // from word 12. The normal vertex and index bindings name the end pages.
    let mut pages = 0;
    for field in [3, 4, 12, 14, 15] {
        let word = packed_clothing_word(header, field);
        let stride = (word >> 3) & 60;
        let offset = u64::from((word >> 7) & 0x01ff_fffc);
        let Some(address) = vertex.checked_add(offset) else { continue };
        let page = address >> PAGE_SHIFT;
        if stride >= 4 && offset >= header.len() as u64 && first_page < page && page < index_page {
            pages |= 1 << (page - first_page);
        }
    }
    pages
}

#[cfg(test)]
mod tests {
    use super::{
        FIGURE_CONSTANTS_DWORD, FIGURE_TEXTURES_DWORD, FIGURE_TEXTURE_BASE, MAX_MATERIAL_TEXTURES,
        PACKED_VERTEX_HEADER_BYTES, Recording, Root, figure_texture_offsets, material_layout,
        packed_clothing_extent, packed_clothing_uv_pages,
    };

    #[test]
    fn reads_masked_figure_indices_from_the_bound_cbv_and_srv() {
        let hash = "1b76b94a7050f184";
        let offsets = figure_texture_offsets(hash).unwrap();
        let ordinary = material_layout(hash).unwrap().words.len();
        let mut recording = Recording::default();
        let mut table0 = [0u32; 164];
        let mut table1 = [0u32; 60];
        recording.roots[0] = vec![Root::Table(table0.as_mut_ptr() as u64), Root::Table(table1.as_mut_ptr() as u64)];

        let mut figure = [0u32; 8];
        figure[7] = 64;
        let figure_address = figure.as_ptr() as u64;
        let cbv_handle = table1[FIGURE_CONSTANTS_DWORD as usize..].as_mut_ptr() as u64;
        let mut cbv = [figure_address as u32, (figure_address >> 32) as u32, 32, 0];
        crate::descriptor::create_cbv(std::ptr::null(), &cbv, cbv_handle);

        let mut materials = [0u32; 600];
        for (i, offset) in FIGURE_TEXTURE_BASE.iter().chain(offsets).enumerate() {
            materials[((figure[7] + *offset) / 4) as usize] = 0xf800_0000 | (i as u32 + 31);
        }
        let address = materials.as_ptr() as u64;
        let srv_handle = table0[FIGURE_TEXTURES_DWORD as usize..].as_mut_ptr() as u64;
        let mut resource = [0u32; 14];
        resource[0] = 1;
        resource[4] = (materials.len() * 4) as u32;
        let mut srv = [0u32; 16];
        srv[..10].copy_from_slice(&[39, 1, 0x1688, 0, 0, 0, materials.len() as u32, 0, 1, 0]);
        srv[10] = address as u32;
        srv[11] = (address >> 32) as u32;
        crate::descriptor::create_placed_srv(std::ptr::null(), &resource, &srv, srv_handle);

        let mut indices = [0; MAX_MATERIAL_TEXTURES];
        indices[0] = 101;
        let count = recording.figure_texture_indices(offsets, &mut indices[ordinary..]);
        assert_eq!(count, Some(13));
        assert_eq!(indices, [101, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43]);

        // Trim the SRV just before its last texture index. Earlier slots stay usable.
        srv[6] = (figure[7] + offsets.last().unwrap()) / 4;
        crate::descriptor::create_placed_srv(std::ptr::null(), &resource, &srv, srv_handle);
        assert_eq!(recording.figure_texture_indices(offsets, &mut indices[ordinary..]), Some(12));

        // Dword 7 lies outside this CBV; it must never address the SRV.
        cbv[2] = 28;
        crate::descriptor::create_cbv(std::ptr::null(), &cbv, cbv_handle);
        assert_eq!(recording.figure_texture_indices(offsets, &mut indices[ordinary..]), None);
    }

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

    #[test]
    fn names_only_the_interior_pages_named_by_packed_uv_and_color_streams() {
        let vertex = 0x800_1000;
        let indices = vertex + 0x2_1000;
        let mut header = [0; PACKED_VERTEX_HEADER_BYTES];
        for (field, offset, stride) in [(3, 0xf040u32, 4), (4, 0xf600, 4), (5, 0x1f040, 4),
            (12, 0xefe0, 4), (14, 0x20000, 8), (15, 0x1f000, 0)] {
            let packed = (offset << 7) | (stride << 3);
            header[field * 4..][..4].copy_from_slice(&packed.to_le_bytes());
        }
        assert_eq!(packed_clothing_uv_pages(vertex, indices, &header), 0b10);
        assert_eq!(packed_clothing_uv_pages(vertex, vertex + 0xf000, &header), 0);
    }
}
