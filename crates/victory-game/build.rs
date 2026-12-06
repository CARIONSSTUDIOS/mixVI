//! The table of mip streaming's functions (`src/larp_mips.rs`) is compiled
//! in only when `VICTORY_LARP_MIPS_TABLE` names a file written by
//! `tools/macos/larp-mips-table.py`: it holds the title's own instructions,
//! so it is never part of the repository.

fn main() {
    println!("cargo::rustc-check-cfg=cfg(victory_larp_pager_table)");
    println!("cargo::rerun-if-env-changed=VICTORY_LARP_PAGER_TABLE");
    if let Some(path) = std::env::var_os("VICTORY_LARP_PAGER_TABLE").filter(|p| !p.is_empty()) {
        if std::path::Path::new(&path).is_file() {
            println!("cargo::rerun-if-changed={}", path.to_string_lossy());
            println!("cargo::rustc-cfg=victory_larp_pager_table");
        } else {
            println!("cargo::warning=VICTORY_LARP_PAGER_TABLE names no file; the pager table stays empty");
        }
    }
    println!("cargo::rustc-check-cfg=cfg(victory_larp_rain_table)");
    println!("cargo::rerun-if-env-changed=VICTORY_LARP_RAIN_TABLE");
    if let Some(path) = std::env::var_os("VICTORY_LARP_RAIN_TABLE").filter(|p| !p.is_empty()) {
        if std::path::Path::new(&path).is_file() {
            println!("cargo::rerun-if-changed={}", path.to_string_lossy());
            println!("cargo::rustc-cfg=victory_larp_rain_table");
        } else {
            println!("cargo::warning=VICTORY_LARP_RAIN_TABLE names no file; the rain table stays empty");
        }
    }
    println!("cargo::rustc-check-cfg=cfg(victory_larp_mips_table)");
    println!("cargo::rerun-if-env-changed=VICTORY_LARP_MIPS_TABLE");
    if let Some(path) = std::env::var_os("VICTORY_LARP_MIPS_TABLE").filter(|p| !p.is_empty()) {
        if std::path::Path::new(&path).is_file() {
            println!("cargo::rerun-if-changed={}", path.to_string_lossy());
            println!("cargo::rustc-cfg=victory_larp_mips_table");
        } else {
            println!("cargo::warning=VICTORY_LARP_MIPS_TABLE names no file; the table stays empty");
        }
    }
}
