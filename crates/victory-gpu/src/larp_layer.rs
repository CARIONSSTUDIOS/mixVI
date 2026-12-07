//! mac: larp's `larp_gpu::mips` functions by their names and signatures,
//! over this port's handles (`crate::larp_mips`, `metal::larp_textures`), so
//! that the title side ported from larp's `apps/larp/src/mips.rs`
//! (`apps/victory/src/larp_mips_hooks.rs`) calls them as larp's does.
//! Everything here does nothing useful unless `VICTORY_LARP_MIPS=1`.

use std::sync::Arc;

pub use crate::larp_mips::{Content, Kind, Range, is_handle};
use crate::metal::larp_textures as port;

/// A loaded texture's place (larp's `Loaded`).
pub struct Loaded {
    /// The title's texture object (a name for the diagnostics).
    pub texture: usize,
    /// The console description as the title creates the resource.
    pub desc: [u32; 14],
    /// The texture's bytes, whole in title memory, and their size.
    pub memory: usize,
    pub size: u64,
}

/// A level as a plain image (larp's `CpuImage`).
#[derive(Clone)]
pub struct CpuImage {
    pub bytes: Arc<[u8]>,
    /// The level's width and height in texels, and its depth or slices.
    pub width: u32,
    pub height: u32,
    pub depth: u32,
    /// The bytes of one row (of blocks), and the rows of a slice.
    pub row_bytes: u32,
    pub rows: u32,
}

/// A handle for `range`, its first change open until [`issued`]. Never 0.
pub fn hand_out(range: &Range) -> u64 {
    port::hand_out(*range).unwrap_or(0)
}

/// Opens a change of `handle` to the levels from `first` on.
pub fn set_levels(handle: u64, first: u32) {
    port::set_levels(handle, first);
}

/// Whether reads are to be made for the handle's open change.
pub fn wants_reads(handle: u64) -> bool {
    port::wants_reads(handle)
}

/// A read not made (counted by larp; nothing here).
pub fn not_read(_len: u64) {}
pub fn note_unrouted() {
    port::note_unrouted();
}

/// A level set the title's residency update asked for (`class.first(w)`).
pub fn note_ask(coarse: bool, none: bool) {
    port::note_ask(coarse, none);
}

/// Where a read of `len` bytes of the handle's range from `offset` lands, for
/// the level set from `first` on; None when the handle has no change open to
/// read into and `VICTORY_HAIR_FIX` is off.
pub fn read_into(handle: u64, offset: u64, len: u64, first: u32) -> Option<*mut u8> {
    port::read_into(handle, offset, len as usize, first)
}

/// The change being read is issued.
pub fn issued(handle: u64) {
    port::issued(handle);
}

/// Whether reads of the handle are still to land.
pub fn reads_pending(handle: u64) -> bool {
    port::reads_pending(handle)
}

/// The handle goes.
pub fn release(handle: u64) {
    port::release(handle);
}

/// Whether `handle` is a loaded texture's.
pub fn is_loaded(handle: u64) -> bool {
    port::is_loaded(handle)
}

/// A handle for a loaded texture, its bytes copied from title memory now.
pub fn hand_out_loaded(l: &Loaded) -> u64 {
    port::hand_out_loaded(l.desc, l.memory, l.size).unwrap_or(0)
}

fn image(parts: (Vec<u8>, u32, u32, u32, u32, u32)) -> CpuImage {
    let (bytes, width, height, depth, row_bytes, rows) = parts;
    CpuImage { bytes: bytes.into(), width, height, depth, row_bytes, rows }
}

/// Level 0 of the handle's texture as a plain image.
pub fn cpu_image(handle: u64) -> Option<CpuImage> {
    port::level_image(handle, 0).map(image)
}

/// Level `level` of the handle's texture as a plain image.
pub fn level_image(handle: u64, level: u32) -> Option<CpuImage> {
    port::level_image(handle, level).map(image)
}

/// The first `len` bytes of the handle's memory as the title placed them.
pub fn memory_start(handle: u64, len: usize) -> Option<Vec<u8>> {
    port::memory_start(handle, len)
}

/// Whether a texture's memory field names the handle (diagnostics in larp).
pub fn field_names(_handle: u64, _names: bool) {}

/// The texture the title placed at a loaded handle's memory was released
/// (`tex_release` of the texture `init_loaded` placed): the handle it named
/// goes, and its Metal texture and staging with it. `memory` is the field the
/// title's texture kept and `address` its resource object's (`texture_address`);
/// either may name the handle. Returns the handle named, None where the texture
/// named no loaded handle.
///
/// A streamed handle's release is the title's own mip drop path
/// ([`release`]), never this: a texture's release names the handle it was
/// placed at, not one of its streamed ranges.
pub fn loaded_texture_released(memory: u64, address: u64) -> Option<u64> {
    port::loaded_texture_released(memory, address)
}

/// The view of a handle in `slot`: the device's placed view with the handle
/// where the address is, which the Metal side resolves to its texture.
///
/// # Safety
/// `resource` and `desc` point at a placed view's 14 and 16 words.
pub unsafe extern "system" fn view(resource: *const [u32; 14], desc: *const [u32; 16], slot: u64) {
    crate::descriptor::create_placed_srv(std::ptr::null_mut(), resource, desc, slot);
}
