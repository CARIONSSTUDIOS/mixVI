//! From larp (GIMZZY build, GPL-3.0-or-later): `larp-hle/src/rainrange.rs`
//! and `apps/larp/src/hooks.rs` `rain_height_range`. The rain collision
//! volume's height range, taken with the view it belongs to.
//!
//! In rain the title draws a top-down depth map of the scene around the
//! camera (the rain collision phase), and `pass_weathering_heightmap_build`
//! turns it into the map of world heights that the fog march and the
//! weathering read: height = top + depth * (bottom - top). The phase's
//! update, in the game tick, writes the view and the top and bottom
//! together. At the update/render sync the phase's prepare copies the view
//! for the depth draws, but not the top and bottom: the build reads those
//! from the phase when the render thread records it, and by then the next
//! frame's tick may have written the next frame's. A frame's depth is then
//! read with the next frame's range and every height of the map is wrong
//! for that frame: the ground fog jumps for a frame whenever the range
//! changes. Nothing in the title orders the two.
//!
//! So the pair is copied where the view is, right after the prepare
//! ([`prepared`]), and the build's two reads are pointed at the copy
//! ([`read`]). The table: `victory_game::larp_rain`.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use victory_game::larp_rain::RainHeightRange;

static TABLE: OnceLock<&'static RainHeightRange> = OnceLock::new();
/// The top and the bottom as the phase had them at its last prepare (the
/// floats' bits), laid out as the phase has them: the title's two loads
/// read them here.
static RANGE: [AtomicU32; 2] = [const { AtomicU32::new(0) }; 2];
/// `pass_rain_collision_render_prepare_q` as it was.
static RAIN_PREPARE: AtomicUsize = AtomicUsize::new(0);

/// The phase's prepare has copied its view for the draws: the range that
/// goes with that view is copied too.
///
/// # Safety
/// `phase` is the rain collision phase object, whose prepare just ran.
unsafe fn prepared(phase: usize) {
    let Some(table) = TABLE.get() else { return };
    // SAFETY: two floats of the phase object (the caller); read as bits.
    let pair = unsafe { ((phase + table.range_at) as *const [u32; 2]).read_unaligned() };
    RANGE[0].store(pair[0], Ordering::Relaxed);
    RANGE[1].store(pair[1], Ordering::Relaxed);
}

/// What the build's two calls of the phase's getter get: an address whose
/// `range_at` is the copy, so the load after each call reads the top or
/// the bottom of the last prepare.
fn read() -> usize {
    let range_at = TABLE.get().map_or(0, |t| t.range_at);
    (RANGE.as_ptr() as usize).wrapping_sub(range_at)
}

/// In place of `pass_rain_collision_render_prepare_q(phase)`: the function
/// copies the phase's view for its depth draws, then the range that goes
/// with that view is copied.
extern "system" fn rain_collision_prepared(phase: usize) -> u64 {
    // SAFETY: the function as it was, with its own argument.
    let original: extern "system" fn(usize) -> u64 =
        unsafe { std::mem::transmute(RAIN_PREPARE.load(Ordering::Acquire)) };
    let result = original(phase);
    // SAFETY: the rain collision phase object, whose prepare this is.
    unsafe { prepared(phase) };
    result
}

/// In place of `pass_rain_collision_phase_get()` at the height map build's
/// two calls: the load after each reads the copy's top or bottom.
extern "system" fn rain_height_range_read() -> usize {
    read()
}

/// Detours the rain collision phase's prepare and retargets the height map
/// build's two reads of the phase's height range in the image at `base`, if
/// the table is built in for this build: the build then turns a frame's
/// depth into heights with the range that depth was drawn with, not with
/// what the next tick has made of it. Call before the title runs.
pub fn rain_height_range(blake3_hex: &str, base: usize) -> Result<(), String> {
    let r = victory_game::larp_rain::rain_height_range(blake3_hex)
        .ok_or("no table for this build (VICTORY_LARP_RAIN_TABLE at build time)")?;
    for site in &r.reads {
        // SAFETY: the table is for this exact image (its hash), mapped at `base`.
        if unsafe { std::slice::from_raw_parts((base + site.rva) as *const u8, 5) } != site.bytes {
            return Err(format!(
                "the height map build's call at title+{:#x} is not the code the table names",
                site.rva
            ));
        }
    }
    let _ = TABLE.set(r);
    let f = &r.prepare;
    // SAFETY: the table is for this exact image (its hash), mapped at
    // `base`, and no title code runs yet.
    unsafe {
        victory_loader::detour::detour(
            base + f.rva,
            f.entry,
            f.rip_relative,
            rain_collision_prepared as *const () as usize,
            &RAIN_PREPARE,
        )
    }
    .map_err(|e| format!("pass_rain_collision_render_prepare_q at title+{:#x} not placed: {e}", f.rva))?;
    for site in &r.reads {
        // SAFETY: a direct call of this exact image, compared above; the
        // hook has the called function's signature; no title code runs yet.
        unsafe {
            victory_loader::detour::call_site(
                base + site.rva,
                &site.bytes,
                rain_height_range_read as *const () as usize,
            )
        }
        .unwrap_or_else(|e| {
            panic!(
                "the height map build's call at title+{:#x} not changed after it was compared: {e}; \
                 its two reads would be of different ranges",
                site.rva
            )
        });
    }
    Ok(())
}
