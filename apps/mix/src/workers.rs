//! How many cores the offline work gets: the pre-build's pipeline compiles
//! (`crate::prebuild`), which run with no title on the Mac.

/// The workers a native Metal pre-build makes its pipelines on:
/// `MIX_METAL_PREBUILD_WORKERS`, else every core bar two, 2 to 12.
///
/// Each one is a Metal compiler-service compile (measured on an 18-core M5 Pro:
/// 0.3 to 1.2 s of CPU for a pipeline macOS has not compiled before). The three
/// this used to cap at resolved 228 states in 120 s where twelve resolved 1,761,
/// and the pack holds 28,164, so a cold preparation is tens of minutes instead
/// of hours. Nothing else is on the Mac here: no title memory is wrapped, so the
/// limits `mix_gpu`'s `small` keeps for play (compiler memory in flight against
/// a full device) do not apply.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn native_threads(setting: Option<&str>, cores: usize) -> usize {
    setting
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or_else(|| cores.saturating_sub(2).clamp(2, 12))
}

#[cfg(test)]
mod tests {
    use super::native_threads;

    /// A cold preparation compiles on the cores the Mac has, bar two, up to
    /// twelve: three of them made the pack's 28,164 records an hours-long job.
    #[test]
    fn a_cold_preparation_compiles_on_the_cores_it_has() {
        assert_eq!(native_threads(None, 18), 12);
        assert_eq!(native_threads(None, 8), 6);
        assert_eq!(native_threads(None, 4), 2);
        assert_eq!(native_threads(None, 2), 2);
        assert_eq!(native_threads(None, 1), 2);
    }

    /// The switch sets it, and anything that is not a count leaves the rule.
    #[test]
    fn the_switch_sets_the_workers() {
        assert_eq!(native_threads(Some("3"), 18), 3);
        assert_eq!(native_threads(Some(" 16 "), 18), 16);
        assert_eq!(native_threads(Some("0"), 18), 12);
        assert_eq!(native_threads(Some(""), 18), 12);
        assert_eq!(native_threads(Some("many"), 18), 12);
    }
}
