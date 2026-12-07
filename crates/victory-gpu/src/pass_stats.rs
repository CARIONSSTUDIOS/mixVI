//! mac: `VICTORY_GPU_PASS_STATS=1` (off by default), which shader programs a
//! frame's GPU time goes to.
//!
//! Metal cannot be traced by Instruments from this x86_64 Wine process
//! (`crate::metal`), so the library samples its own timestamps
//! (`MTLCounterSamplingPointAtStageBoundary`, the
//! `MTLCommonCounterSetTimestamp` counter set): every stream encoder of a
//! command buffer is bracketed by one sample pair, and the pairs' ticks are
//! read back when the buffer completes. Each encoder's ticks are split
//! between the programs it ran by their invocations, so the whole window is
//! attributed to pipeline handles.
//!
//! This module keeps the other half: the program name behind each handle
//! (the title's entry point names are strings in the container it hands
//! over, [`program_name`]), the arithmetic that turns the window's
//! `(handle, ticks, invocations)` triples into the top programs by GPU ms a
//! frame ([`top`]), and the line printed every 5 s ([`report`]) beside the
//! frame summary.
//!
//! One program runs through many pipeline handles: a window of the 29 fps
//! build holds ~1,850 of them and the top 15 by handle were a fifth of its
//! GPU time, so a report ranked by handle could not say where the other
//! four fifths went. [`top`] folds the handles of one program together and
//! says how many it folded, and [`report`] states what its top 15 covers
//! (`top_ms` of `gpu_ms`).
//!
//! `VICTORY_PERF_STATS=1` turns the same report on, so the one switch a
//! timing run sets carries the per-program GPU time too.
//!
//! Plain std, so its tests run everywhere; the library's side is
//! `tools/macos/metal-bridge.sh`'s `pass_stats`.
#![cfg_attr(not(windows), allow(dead_code))]

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

const NAME: &str = "VICTORY_GPU_PASS_STATS";

/// The switch one timing run sets: it turns the per-program GPU time on too.
const PERF: &str = "VICTORY_PERF_STATS";

/// Triples one pull carries: a pipeline handle with its ticks and
/// invocations (`PT_TABLE` in tools/macos/metal-bridge.sh).
pub(crate) const SLOTS: usize = 8192;

/// Programs one report lists.
const TOP: usize = 15;

/// Whether the switch is on, read once.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on(NAME) || crate::switch::on(PERF);
        if on {
            tracing::info!(
                "{NAME}=1 or {PERF}=1: the library timestamps every stream encoder of the frame's \
                 command buffers and this names the programs their GPU time goes to, once every 5 s"
            );
        }
        on
    })
}

/// A container's program name, by its hash.
static PROGRAMS: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);
/// A pipeline's name (its stages'), by its handle.
static PIPELINES: Mutex<Option<HashMap<u64, String>>> = Mutex::new(None);

/// The identifier prefixes the title gives its entry points.
const PREFIXES: [&[u8]; 8] = [b"CS_", b"PS_", b"VS_", b"GS_", b"HS_", b"DS_", b"MS_", b"AS_"];

/// The program name in a title shader container: the longest identifier in
/// its bytes that starts with an entry point prefix, without the title's
/// `_Wrapped` suffix and without the 8 hex digits it names a variant by
/// (so a program's variants share one name). `None` when the bytes hold no
/// such identifier.
pub(crate) fn program_name(container: &[u8]) -> Option<String> {
    let part = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut best: Option<(usize, usize)> = None;
    let mut i = 0;
    while i < container.len() {
        if !part(container[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < container.len() && part(container[i]) {
            i += 1;
        }
        let run = &container[start..i];
        if !PREFIXES.iter().any(|p| run.starts_with(p)) {
            continue;
        }
        if best.is_none_or(|(from, to)| i - start > to - from) {
            best = Some((start, i));
        }
    }
    let (from, to) = best?;
    let name = String::from_utf8_lossy(&container[from..to]).into_owned();
    Some(without_variant(name))
}

/// `name` without the title's `_Wrapped` suffix and the 8 hex digits that
/// tell a program's variants apart.
fn without_variant(name: String) -> String {
    let name = name.strip_suffix("_Wrapped").unwrap_or(&name).to_owned();
    let hex = |tail: &str| tail.len() == 8 && tail.bytes().all(|b| b.is_ascii_hexdigit());
    match name.rsplit_once('_') {
        Some((head, tail)) if hex(tail) => head.to_owned(),
        _ => name,
    }
}

/// A container seen the first time, `hash` as logged: remembered if it names
/// its program.
pub(crate) fn note_container(hash: &str, container: &[u8]) {
    if !on() {
        return;
    }
    let Some(name) = program_name(container) else {
        return;
    };
    let mut all = PROGRAMS.lock().unwrap_or_else(|e| e.into_inner());
    all.get_or_insert_with(HashMap::new).insert(hash.to_owned(), name);
}

/// A pipeline made: the stages it runs, as `(stage, hash)`.
pub(crate) fn note_pipeline<'a>(handle: u64, stages: impl Iterator<Item = (&'a str, &'a str)>) {
    if !on() {
        return;
    }
    let names: Vec<String> = {
        let programs = PROGRAMS.lock().unwrap_or_else(|e| e.into_inner());
        stages
            .map(|(stage, hash)| match programs.as_ref().and_then(|p| p.get(hash)) {
                Some(name) => name.clone(),
                // A container without a name: the stage and the hash the
                // pipeline-miss log prints.
                None => format!("{stage}:{hash}"),
            })
            .collect()
    };
    let mut all = PIPELINES.lock().unwrap_or_else(|e| e.into_inner());
    all.get_or_insert_with(HashMap::new).insert(handle, names.join("+"));
}

/// A pipeline's program, by its handle, for one line of the report.
fn name(handle: u64) -> String {
    let named = PIPELINES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|all| all.get(&handle).cloned());
    named.unwrap_or_else(|| format!("handle {handle}"))
}

/// One program's share of a window: the ticks its encoders' GPU time came to,
/// how many draws and dispatches it ran, and how many pipeline handles of it
/// the window ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Rank {
    /// The program (its stages, joined), as [`name`] reads it.
    pub(crate) program: String,
    /// The pipeline handles folded into this row: a program's variants each
    /// have their own, and ranking by handle split one program into many
    /// rows that were each too small to reach the top.
    pub(crate) pipelines: usize,
    pub(crate) ticks: u64,
    pub(crate) calls: u64,
}

/// The `limit` programs that took the most of these `(handle, ticks, calls)`
/// triples, the handles of one program folded together by `name`: most ticks
/// first, the one run more often first among equals, then by name so a report
/// reads the same twice. A program with no ticks is dropped.
pub(crate) fn top(samples: &[[u64; 3]], limit: usize, name: impl Fn(u64) -> String) -> Vec<Rank> {
    let mut folded: HashMap<String, Rank> = HashMap::new();
    for sample in samples.iter().filter(|sample| sample[1] != 0) {
        let program = name(sample[0]);
        let row = folded.entry(program.clone()).or_insert_with(|| Rank {
            program,
            pipelines: 0,
            ticks: 0,
            calls: 0,
        });
        row.pipelines += 1;
        row.ticks += sample[1];
        row.calls += sample[2];
    }
    let mut ranks: Vec<Rank> = folded.into_values().collect();
    ranks.sort_by(|a, b| {
        b.ticks.cmp(&a.ticks).then(b.calls.cmp(&a.calls)).then_with(|| a.program.cmp(&b.program))
    });
    ranks.truncate(limit);
    ranks
}

/// Writes the window's breakdown: the programs' GPU time a frame, what share
/// of the window's GPU time each took, and what the listed ones leave out.
/// `unattributed` is the ticks of the encoders that ran no draw or dispatch of
/// a known pipeline (blits, a pass's own clear); `lost` counts the encoders
/// whose samples the counter buffer did not have.
pub(crate) fn report(samples: &[[u64; 3]], frames: f64, ns_per_tick: f64, lost: u64, unattributed: u64) {
    if !on() {
        return;
    }
    let frames = frames.max(1.0);
    // Every program the window ran, folded; the top `TOP` are the ones listed.
    let ranks = top(samples, usize::MAX, name);
    let attributed: u64 = samples.iter().map(|sample| sample[1]).sum();
    let total = attributed + unattributed;
    let listed: u64 = ranks.iter().take(TOP).map(|rank| rank.ticks).sum();
    let ms = |ticks: u64| ticks as f64 * ns_per_tick / 1e6 / frames;
    tracing::info!(
        programs = ranks.len(),
        pipelines = samples.len(),
        gpu_ms = format_args!("{:.2}", ms(total)),
        top_ms = format_args!("{:.2}", ms(listed)),
        top_share = format_args!("{:.0}", 100.0 * listed as f64 / total.max(1) as f64),
        unattributed_ms = format_args!("{:.2}", ms(unattributed)),
        lost_samples = lost,
        ns_per_tick = format_args!("{ns_per_tick:.3}"),
        "{NAME}: GPU time per program, per frame, top {TOP}"
    );
    for (place, rank) in ranks.iter().take(TOP).enumerate() {
        tracing::info!(
            rank = place + 1,
            program = %rank.program,
            pipelines = rank.pipelines,
            gpu_ms = format_args!("{:.2}", ms(rank.ticks)),
            calls = format_args!("{:.1}", rank.calls as f64 / frames),
            share = format_args!("{:.1}", 100.0 * rank.ticks as f64 / total.max(1) as f64),
            "{NAME}: program"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A window's triples, as the library packs them: handle, ticks, calls.
    fn samples(list: &[(u64, u64, u64)]) -> Vec<[u64; 3]> {
        list.iter().map(|&(handle, ticks, calls)| [handle, ticks, calls]).collect()
    }

    /// One program per handle, so a test reads the order in the names.
    fn by_handle(handle: u64) -> String {
        format!("P{handle}")
    }

    #[test]
    fn the_top_is_by_ticks_then_calls_then_name() {
        let window = samples(&[(7, 30, 2), (3, 90, 1), (5, 30, 4), (9, 30, 4), (1, 0, 10)]);
        let top3 = top(&window, 3, by_handle);
        // 90 first; the three with 30 by calls, then by name; the one with no
        // ticks is not a program that cost anything.
        let rows: Vec<(&str, u64, u64)> =
            top3.iter().map(|rank| (rank.program.as_str(), rank.ticks, rank.calls)).collect();
        assert_eq!(rows, vec![("P3", 90, 1), ("P5", 30, 4), ("P9", 30, 4)]);
        assert_eq!(top(&window, 15, by_handle).len(), 4);
    }

    #[test]
    fn the_handles_of_one_program_are_one_row() {
        // Four handles of one program, each too small to reach a top list on
        // its own; together they are the largest row of the window.
        let window = samples(&[(10, 100, 1), (11, 100, 1), (12, 100, 1), (13, 100, 1), (20, 300, 2)]);
        let named = |handle: u64| match handle {
            10..=13 => "CS_One".to_owned(),
            _ => "CS_Two".to_owned(),
        };
        let folded = top(&window, 15, named);
        assert_eq!(folded.len(), 2);
        assert_eq!(folded[0].program, "CS_One");
        assert_eq!((folded[0].ticks, folded[0].calls, folded[0].pipelines), (400, 4, 4));
        // By handle CS_Two's 300 would have led; folded it is second.
        assert_eq!((folded[1].program.as_str(), folded[1].ticks, folded[1].pipelines), ("CS_Two", 300, 1));
        // And a list shorter than the programs keeps the largest of them.
        assert_eq!(top(&window, 1, named)[0].program, "CS_One");
    }

    #[test]
    fn a_window_with_nothing_is_no_programs() {
        assert!(top(&[], 15, by_handle).is_empty());
        assert!(top(&samples(&[(7, 0, 3)]), 15, by_handle).is_empty());
    }

    #[test]
    fn the_longest_entry_point_name_is_the_program() {
        // The title's container holds the program among other strings.
        assert_eq!(
            program_name(b"PSV0\x00\x00CS_TileClassificationDownsample8x8_3a39267b\x00RDAT").as_deref(),
            Some("CS_TileClassificationDownsample8x8")
        );
        // A `_Wrapped` variant of a program shares its name.
        assert_eq!(
            program_name(b"\x00PS_TAA2_SpatialUpscaleWithDithering_1a2b3c4d_Wrapped\x00").as_deref(),
            Some("PS_TAA2_SpatialUpscaleWithDithering")
        );
        // The longest identifier wins over a shorter one beside it.
        assert_eq!(
            program_name(b"VS_Main\0VS_Main_Skinning_0123abcd\0").as_deref(),
            Some("VS_Main_Skinning")
        );
        // Not 8 hex digits: the tail stays, as the title wrote it.
        assert_eq!(program_name(b"VS_Main_v2\0").as_deref(), Some("VS_Main_v2"));
        // No entry point name at all.
        assert_eq!(program_name(b"\x00main\0Upscale\0"), None);
    }
}
