//! mac: larp's streamed-texture port (`VICTORY_LARP_MIPS`), the title side.
//! Stage one: every function larp's `apps/larp/src/mips.rs` replaces is
//! compared with the mapped image, all or none, before anything else is
//! built on it. `VICTORY_LARP_MIPS=verify` only compares and reports.

use victory_game::larp_mips::{Function, Mips};

/// The functions the port replaces, by the names larp gives them.
pub fn replaced(m: &Mips) -> Vec<(&'static str, &Function)> {
    let mut list = vec![
        ("tex_mip_residency_update_q", &m.residency_update),
        ("tex_mip_release_levels_q", &m.release_levels),
        ("tex_mip_release_ready_q", &m.release_ready),
        ("tex_mip_drop_ready_q", &m.drop_ready),
        ("tex_mip_swap_in_levels", &m.swap_in),
        ("tex_mip_slot_free_memory_q", &m.slot_free_memory),
        ("tex_get_gpu_address", &m.gpu_address),
        ("desc_write_texture_srv", &m.write_view),
        ("desc_rewrite_texture_srv_mip_range", &m.rewrite_view),
        ("tex_hashed_texture_readback_once_q", &m.readback_once),
        ("tex_init_loaded_q", &m.init_loaded),
        ("tex_release", &m.release),
        ("tex_bc_readback_sync_level0_q", &m.bc_level0),
        ("tex_wind_entry_level_readbacks_create_q", &m.wind_levels),
        ("tex_rows_u32_read_from_memory_q", &m.rows_from_memory),
    ];
    const FILLS: [&str; 8] = [
        "tex_cpu_view_fill_0_q",
        "tex_cpu_view_fill_1_q",
        "tex_cpu_view_fill_2_q",
        "tex_cpu_view_fill_3_q",
        "tex_cpu_view_fill_4_q",
        "tex_cpu_view_fill_5_q",
        "tex_cpu_view_fill_6_q",
        "tex_cpu_view_fill_7_q",
    ];
    for (name, fill) in FILLS.iter().zip(&m.fills) {
        list.push((name, &fill.function));
    }
    list
}

/// Compares the table for the image whose BLAKE3 is `hash` with the image
/// mapped at `base`: `Ok(count)` when every function and call site matches.
pub fn verify(hash: &str, base: usize) -> Result<usize, String> {
    let m = victory_game::larp_mips::mips(hash).ok_or("no table of mip streaming's functions for this build")?;
    let functions = replaced(m);
    for (name, f) in &functions {
        // SAFETY: the image is mapped at `base` and the table's offsets lie in it.
        let bytes = unsafe { std::slice::from_raw_parts((base + f.rva) as *const u8, f.entry.len()) };
        if bytes != f.entry {
            return Err(format!("{name} at title+{:#x} is not the code the table names", f.rva));
        }
    }
    for (name, site) in [("tex_cpu_address_of_q", &m.ramp_address), ("tex_xg_layout_create_q", &m.ramp_layout)] {
        // SAFETY: as above.
        let bytes = unsafe { std::slice::from_raw_parts((base + site.rva) as *const u8, 5) };
        if bytes != site.bytes {
            return Err(format!("the colour ramp's call of {name} at title+{:#x} is not the code the table names", site.rva));
        }
    }
    Ok(functions.len() + 2)
}
