//! From larp (GIMZZY build, GPL-3.0-or-later) `larp-game/src/mips.rs` and its
//! `hooks::Function`; mac: the table the streamed-texture port (`VICTORY_LARP_MIPS`) reads.
//!
//! Streamed textures' functions that name memory, by build: the title
//! functions `apps/larp` `mips.rs` replaces whole (each with its first
//! instructions, compared before the replacement's jump is written), the
//! title functions the replacements call and the title's globals they
//! read. Offsets are for one exact executable. What each function does
//! is said at the replacements.



/// The replaced functions.
#[derive(Debug, Clone, Copy)]
pub struct Mips {
    /// BLAKE3 of the original executable, hex.
    pub blake3: &'static str,
    /// `tex_mip_residency_update_q(job) -> issued seq`, with what only it
    /// calls (`tex_mip_commit_levels_q`, `tex_mip_create_texture_fresh_range_q`,
    /// `tex_mip_drop_levels_q`, `tex_mip_free_fresh_range_q` from the drop).
    pub residency_update: Function,
    /// `tex_mip_release_levels_q(texinfo, entry)`.
    pub release_levels: Function,
    /// `tex_mip_release_ready_q(class key, levels, old memory) -> bool`.
    pub release_ready: Function,
    /// `tex_mip_drop_ready_q(texinfo, levels) -> bool`.
    pub drop_ready: Function,
    /// `tex_mip_swap_in_levels(texinfo, entry)`.
    pub swap_in: Function,
    /// `tex_mip_slot_free_memory_q(texinfo, &slot.texture) -> texture`, with
    /// `tex_mip_free_fresh_range_q`.
    pub slot_free_memory: Function,
    /// `tex_get_gpu_address(texture) -> address`.
    pub gpu_address: Function,
    /// `desc_write_texture_srv(view, texture, params) -> bool`.
    pub write_view: Function,
    /// `desc_rewrite_texture_srv_mip_range(view, first level, mode)`.
    pub rewrite_view: Function,
    /// `tex_hashed_texture_readback_once_q()`.
    pub readback_once: Function,
    /// `tex_init_loaded_q(texture, &map) -> texture`: a loaded texture's
    /// place constructor.
    pub init_loaded: Function,
    /// `tex_release(texture)`.
    pub release: Function,
    /// The eight CPU sampler views' fills `tex_cpu_view_fill_*_q()`.
    pub fills: [ViewFill; 8],
    /// `tex_bc_readback_sync_level0_q(texture) -> block cache`.
    pub bc_level0: Function,
    /// `tex_wind_entry_level_readbacks_create_q(entry)`.
    pub wind_levels: Function,
    /// `tex_rows_u32_read_from_memory_q(object)`: the rows of dwords an
    /// archetype extension object keeps, read from a texture's memory.
    pub rows_from_memory: Function,
    /// The two calls inside `tex_colour_ramp_sample_cpu_q` 0x140779DA0 that
    /// are made to call the layer (the function stands: 4.3 KB of vector
    /// math with these two in it): of `tex_cpu_address_of_q(memory,
    /// resource)` and of `tex_xg_layout_create_q(description block)`.
    pub ramp_address: CallSite,
    pub ramp_layout: CallSite,
    pub calls: Calls,
    pub globals: Globals,
}

/// A direct call in title code: where it is and its five bytes.
#[derive(Debug, Clone, Copy)]
pub struct CallSite {
    pub rva: usize,
    pub bytes: [u8; 5],
}

/// A CPU sampler view's fill: the view (its address: +8 the texels'
/// address, +16 width | height << 32, +24 the layout object), where the fill
/// finds its texture, and which of `g_tex_cpu_view_layouts_q` it gives the
/// view.
#[derive(Debug, Clone, Copy)]
pub struct ViewFill {
    pub function: Function,
    pub view: usize,
    pub texture: ViewTexture,
    pub layout: ViewLayout,
}

/// Where a fill finds its texture.
#[derive(Debug, Clone, Copy)]
pub enum ViewTexture {
    /// The title's global that holds it.
    Global(usize),
    /// A getter of no argument; `thrice`: called to test, then for the
    /// texture, then for the texture whose swizzle picks the layout.
    Getter { call: usize, thrice: bool },
}

/// The fill's entry of `g_tex_cpu_view_layouts_q` (10 more for a texture of
/// swizzle mode 9).
#[derive(Debug, Clone, Copy)]
pub enum ViewLayout {
    Fixed(usize),
    /// Entry `at` for a texture `height` rows high (the view's height then
    /// the constant), else `otherwise`.
    ByHeight { height: u16, at: usize, otherwise: usize },
}

/// Title functions the replacements call, by offset in the image; each
/// signature as read in the database.
#[derive(Debug, Clone, Copy)]
pub struct Calls {
    /// `xmem_stream_pool_release(bytes)`: `g_mem_stream_pool_used -= bytes`
    /// under the pager's lock (a break when it would go negative).
    pub pool_release: usize,
    /// `xmem_mip_round_alloc_size(bytes) -> bytes`.
    pub round_size: usize,
    /// `tex_mip_file_offset_q(texinfo, level entry) -> file offset`.
    pub file_offset: usize,
    /// `tex_mip_file_object_q(file index) -> file`.
    pub file_object: usize,
    /// `xmem_stream_read_to_address_q(file, file offset, destination,
    /// destination offset, size)`.
    pub read: usize,
    /// `xmem_stream_issued_seq() -> seq`.
    pub issued_seq: usize,
    /// `tex_create_thunk(owner, desc, cpu, mapping, placement, bind, gpu,
    /// clear, packed, existing) -> texture`.
    pub create_texture: usize,
    /// `tex_mip_texinfo_name_hash(texinfo) -> u64`.
    pub name_hash: usize,
    /// `tex_take_storage_or_release_deferred_q(texture, from)`.
    pub take_storage: usize,
    /// `tex_release_ref(texture)`.
    pub release_ref: usize,
    /// `desc_texture_srv_set_min_mip(texture, mode, first level)`.
    pub set_min_mip: usize,
    /// `tex_mip_slot_srv_set_min_mip(slot index, first level)`.
    pub slot_set_min_mip: usize,
    /// `tex_mip_class_level_bytes(class key, level entry) -> bytes`.
    pub level_bytes: usize,
    /// `tex_mip_slot_requested_bytes_q(class key, slot index) -> bytes`.
    pub requested_bytes: usize,
    /// `tex_mip_slot_push_free_q(texinfo)`.
    pub push_free: usize,
    /// `tex_desc_to_d3d_desc_thunk(out, rage_tex_desc, bind, allow swizzle)`:
    /// the console's 56-byte resource description.
    pub d3d_desc: usize,
    /// `desc_view_pool_alloc_thunk(&slot)`.
    pub view_alloc: usize,
    /// `desc_create_srv(resource, view desc, slot)`.
    pub create_srv: usize,
    /// `sub_144ECC890(out, view desc)`: the view description (40 bytes)
    /// as the console's 16 dwords of device method 0x230.
    pub view_desc: usize,
    /// `desc_create_placed_srv(resource desc, view desc, slot)`: device
    /// method 0x230, then `desc_publish_record(slot, 0)`.
    pub create_placed_srv: usize,
    /// `desc_publish_record(slot, to the sampler heap)`.
    pub publish_record: usize,
    /// `sub_144E3EE00(dictionary) -> bool`: the dictionary is loaded.
    pub dict_ready: usize,
    /// `tex_mip_slot_texture_by_hash_in_dict_q(dictionary, hash) -> texture`.
    pub texture_by_hash: usize,
    /// `tex_readback_item_create_level0_q(texture) -> item`.
    pub readback_item: usize,
    /// `sub_141F79130(item)`: frees the item's copy destination (+0x50).
    pub item_free_dest: usize,
    /// `sub_1418EF680(item)`: the item's destructor (vt+8) with delete.
    pub item_free: usize,
    /// `d3dx_format_bits_per_element_q(format) -> bits`.
    pub bits_per_element: usize,
    /// `tex_xg_layout_linear_offset_vfn_q`: the layout object's vt+24 that
    /// a readback item's plain-image mode reads rows with.
    pub linear_offset: usize,
    /// `sub_1455DB994()`: the calling thread's static TLS block made, where
    /// its byte +8 is 0 (the title tests it before it uses a readback item).
    pub tls_init: usize,
    /// `gbuf_resource_place_base(object, &map)`.
    pub place_base: usize,
    /// `tex_needs_state_track(bind) -> bool`.
    pub needs_state_track: usize,
    /// `tex_alloc_state_track(texture, levels, slices, bind)`.
    pub alloc_state_track: usize,
    /// `tex_desc_plain_size_q(rage_tex_desc) -> bytes`: every level's bytes,
    /// times the slices.
    pub plain_size: usize,
    /// `tex_create_d3d_resource(texture, placement) -> bool`.
    pub create_resource: usize,
    /// `tex_view_object_init_q(view)`: the texture's view object's vtable.
    pub view_init: usize,
    /// `tex_view_params_clamp(texture, packed out, params)`.
    pub view_params_clamp: usize,
    /// `tex_cpu_address_of_q(memory, resource) -> address`.
    pub cpu_address_of: usize,
    /// `tex_release_parts(parts)`.
    pub release_parts: usize,
    /// `gctx_texture_readback_sync_level_q(texture, level, copy out) -> item`.
    pub readback_sync_level: usize,
    /// `xmem_new16(bytes) -> memory`.
    pub new16: usize,
    /// `tex_readback_item_free_copied_src_q(item)`: frees +0x18 when the
    /// item copied out (+0x49).
    pub item_free_source: usize,
    /// `array_ptr_reserve_q(array, count)`: {+0 capacity, +4 count, +8 items}.
    pub array_reserve: usize,
    /// The plain image's measures at a level: `tex_level_row_pitch_q(width,
    /// format, level)`, `tex_level_slice_pitch_q(rage_tex_desc, level)`,
    /// `tex_level_extent_aligned_q(extent, format, level)`,
    /// `tex_level_depth_q(depth, dimension, level)`.
    pub row_pitch: usize,
    pub slice_pitch: usize,
    pub level_extent: usize,
    pub level_depth: usize,
    /// `archetype_drawable_q(archetype) -> drawable`: by the archetype's
    /// kind (+132) and index (+88), from its store; 0 while not loaded.
    pub archetype_drawable: usize,
    /// The allocator of the calling thread: `sub_144D9C140(alignment,
    /// bytes) -> memory` and `j_j_xmem_free_any_allocator_0(memory)`.
    pub alloc_aligned: usize,
    pub free: usize,
}

/// Title globals, by offset in the image.
#[derive(Debug, Clone, Copy)]
pub struct Globals {
    /// `g_tex_mip_class_table` (56-byte classes, the array itself) and
    /// `g_tex_mip_slots` (a pointer to the 16-byte slots).
    pub classes: usize,
    pub slots: usize,
    /// `g_tex_mip_jobs_pending` and `g_tex_mip_jobs_reading` with its tail.
    pub jobs_pending: usize,
    pub jobs_reading: usize,
    pub jobs_reading_tail: usize,
    /// `word_14A943AB8`: a texture is tracked (has a resource object of
    /// its own) when its +0x12 minus 1 is below this u16.
    pub tracked: usize,
    /// The one mip texture the CPU reads: the done flag (byte), the
    /// dictionary (u32), the texture and the item (pointers), the table of
    /// 16-byte texels.
    pub readback_done: usize,
    pub readback_dict: usize,
    pub readback_texture: usize,
    pub readback_item: usize,
    pub readback_table: usize,
    /// The name hash the reader finds its texture by (an immediate in its
    /// code), and `TlsIndex`, the title's static TLS slot (u32).
    pub readback_hash: u64,
    pub tls_index: usize,
    /// The loaded texture's vtable (`off_1461E0370`), the view parameters'
    /// 16 bytes that show every level and slice (`xmmword_14615C120`), the
    /// import slot of `VirtualFree`, `g_tex_cpu_view_layouts_q` (20
    /// pointers) and the XG layout object's vtable (`off_1461ECEF0`).
    pub loaded_vtable: usize,
    pub view_params_all: usize,
    pub virtual_free: usize,
    pub view_layouts: usize,
    pub layout_vtable: usize,
    /// `qword_14999E9E0`: the view of the default texture that stands in
    /// where an object's texture is missing.
    pub default_view: usize,
    /// `g_tex_mip_files`: the registered mip files' records (56 bytes; +0
    /// the file's texinfos, 8 bytes each; +36 the hash of the file's path),
    /// an array of pointers indexed by a texinfo's byte +4
    /// (`tex_mip_file_object_q`, `tex_mip_texinfo_name_hash`).
    pub files: usize,
}

/// The tables, by build: written outside the repository from a larp source
/// tree (`tools/macos/larp-mips-table.py`), because they hold the title's
/// own instructions, and compiled in when `VICTORY_LARP_MIPS_TABLE` names
/// the file at build time (`build.rs`). Without it there are none.
#[cfg(victory_larp_mips_table)]
const MIPS: &[Mips] = include!(env!("VICTORY_LARP_MIPS_TABLE"));
#[cfg(not(victory_larp_mips_table))]
const MIPS: &[Mips] = &[];

/// The table of the build with this BLAKE3 hash, if we have one for it.
pub fn mips(blake3_hex: &str) -> Option<&'static Mips> {
    MIPS.iter().find(|m| m.blake3.eq_ignore_ascii_case(blake3_hex))
}

/// A title function: where it is and its first whole instructions (larp's
/// `hooks::Function`).
#[derive(Debug, Clone, Copy)]
pub struct Function {
    /// Its offset in the image.
    pub rva: usize,
    /// Its first whole instructions, five bytes or more: what the detour's
    /// jump displaces. None is a relative branch or a branch's target.
    pub entry: &'static [u8],
    /// Offsets in `entry` of the 32-bit displacements of RIP-relative
    /// operands.
    pub rip_relative: &'static [usize],
}
