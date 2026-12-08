//! mac: `VICTORY_ALIAS_BLAME` (off by default): which way one surface comes to
//! show another resource's picture, counted and named — defect 16's family (a
//! sailboat painting and a wall clock showing the outdoor sky).
//!
//! The console reuses memory: an address range holds a render target in one
//! pass and a streamed texture later, with an aliasing barrier between. On
//! Metal the two are different objects, and three ways exist for the second
//! resource's view to end up with the first one's picture:
//!
//! 1. the keys collided — `metal::texture::TexKey` names an address and a
//!    shape, not an owner, so a sampled view of the same shape at the same
//!    address is served the render target's own texture (`texture_of`'s plain
//!    lookup, its target-key fallback, `cached`), and a placed view of
//!    automatic layout takes the writer's resource outright
//!    (`resource::written_twin`, `VICTORY_PLACED_TWIN`);
//! 2. the copy was never re-checked — an untracked copy is re-checksummed at
//!    `metal::texture::CHECKS_PER_FRAME` a frame, and `sampled_sum` reads 256
//!    words of a range that can be 16 MiB;
//! 3. `VICTORY_METAL_KEEP_STALE` kept the slot's previous picture
//!    (`crate::keep_stale`, `VICTORY_GHOST_FIX`; already counted as
//!    `slots_kept_stale`).
//!
//! The first two are what this module counts. `views_shown_a_target` climbs if
//! 1 is on the path, `copies_over_live_target` if 2's precondition is (a copy
//! made in memory a live render target's range covers), and 3 needs a run with
//! `VICTORY_GHOST_FIX=1` against one without. Off, nothing here is called but
//! the switch's own read, and no counter is printed.
//!
//! Of 1, only the views whose formats are *not* the console's own pairing are
//! counted as `views_shown_a_target`: an R9G9B9E5 view of the `R32UINT` storage
//! the port makes for that same texture is intended (`crate::alias_format`,
//! `format::rgb9e5_storage`, and `resource::written_twin`'s note on the title's
//! reflections history). Those are counted apart, as `views_shared_storage`, so
//! a window says both how many views the port served a target's picture to and
//! how many of them were one resource. The switch is not a gate: a lookup is
//! not refused on the format, because refusing this pairing is what left the
//! lighting reading memory nothing had written.
//!
//! Plain std, so its rules' tests run everywhere.

#![cfg_attr(not(windows), allow(dead_code))]

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Sampled views that were served a render target's own Metal texture in a
/// format that is not a legal reinterpretation of the texels it was made for:
/// another resource's picture, from any of the three lookups.
static VIEWS_SHOWN_A_TARGET: AtomicU64 = AtomicU64::new(0);
/// Sampled views served a render target's own Metal texture in the console's own
/// pairing (one resource, `crate::alias_format`): the port's R9G9B9E5 storage,
/// or a typeless resource's views. Not a fault, and counted apart so that the
/// counter above reads as what it is.
static VIEWS_SHARED_STORAGE: AtomicU64 = AtomicU64::new(0);
/// Placed views that took a written title texture's resource
/// (`resource::written_twin`), the placed door to the same collision.
static PLACED_TOOK_WRITTEN: AtomicU64 = AtomicU64::new(0);
/// Copies made in console memory a live render target's range covers: the
/// aliasing the console does, and the precondition of a copy showing what
/// another resource left there.
static COPIES_OVER_LIVE_TARGET: AtomicU64 = AtomicU64::new(0);
/// Sampled views of an `R32UINT` copy of a title R9G9B9E5 texture that were
/// not given an `RGB9E5Float` view: the shader reads packed bits as floats
/// (the wrong decode, and the one that would explain an overblown frame).
static SAMPLES_UNDECODED: AtomicU64 = AtomicU64::new(0);
/// Unordered views of such a copy asked for in R9G9B9E5: the same bits, but
/// written as floats or read as unsigned integers.
static WRITES_UNDECODED: AtomicU64 = AtomicU64::new(0);

/// How many notes of a kind one program may have logged in full, and how many
/// programs may be named at all. A single budget for the whole run was spent by
/// the title's own texture loading in its first second, so a note made later -
/// the office clock at frame 9,200, a character's material - was counted but
/// never named, which is the half of this switch that says *which* program.
const NAMED_PER_PROGRAM: u64 = 8;
const PROGRAMS_NAMED: usize = 64;

/// One stage of the pipeline whose binds are under way: the title's name for
/// the stage (`"vertex"`, `"mesh"`, `"pixel"`, `"compute"`), the number its
/// container hash spells, and whether it is the pipeline's pixel stage (the
/// draw's writing program).
type Stage = (&'static str, u64, bool);

std::thread_local! {
    /// The stages of the pipeline whose binds are being made
    /// ([`program_scope`]), in its order, `""` where a pipeline has fewer:
    /// two is all a pipeline has — a compute stage, or a vertex or mesh
    /// stage and a pixel one (`pipeline::metal`'s `build`) — and the joined
    /// name is what identifies the draw, which one stage's hash does not.
    static STAGES: std::cell::Cell<[Stage; 2]> =
        const { std::cell::Cell::new([("", 0, false), ("", 0, false)]) };
}

/// Names the pipeline's stages for notes made while the guard lives, and puts
/// back what was named before; none when the switch is off (nothing is parsed
/// then).
pub(crate) struct ProgramScope([Stage; 2]);

impl Drop for ProgramScope {
    fn drop(&mut self) {
        STAGES.with(|s| s.set(self.0));
    }
}

/// The program whose binds are under way on this thread, as the number its
/// hash spells (`0` when none is named): the pipeline's pixel stage, else its
/// only stage, which is the draw's writing program.
pub(crate) fn program() -> u64 {
    let stages = STAGES.with(std::cell::Cell::get);
    stages
        .iter()
        .find(|(_, _, pixel)| *pixel)
        .or(stages.first())
        .map_or(0, |(_, hash, _)| *hash)
}

/// Names the pipeline until the guard drops: the draws and dispatches of one
/// stage's arguments (`list::metal::arguments_into`), which is where the slots
/// these notes are made for are made. `stages` is the pipeline's own, as
/// `(stage, hash, is its pixel stage)`: two for a draw, one for a dispatch or
/// for a caller that knows only that.
pub(crate) fn program_scope<'a>(
    stages: impl Iterator<Item = (&'static str, &'a str, bool)>,
) -> Option<ProgramScope> {
    if !on() {
        return None;
    }
    let mut named = [("", 0, false); 2];
    for (slot, (stage, hash, pixel)) in named.iter_mut().zip(stages) {
        *slot = (stage, u64::from_str_radix(hash, 16).unwrap_or(0), pixel);
    }
    Some(ProgramScope(STAGES.with(|s| s.replace(named))))
}

/// The pipelines that asked for a render target's own picture this window, and
/// how often. `NAMED_PER_PROGRAM` saturates every program at its budget, so the
/// log's note lines cannot rank asks; this can, and `log` prints the top three.
static ASKED: Mutex<Vec<([Stage; 2], u64)>> = Mutex::new(Vec::new());

/// Counts one target-shown note against the pipeline whose binds are under way.
fn count_ask() {
    let stages = STAGES.with(std::cell::Cell::get);
    let mut asked = ASKED.lock().unwrap_or_else(|e| e.into_inner());
    match asked.iter_mut().find(|(s, _)| *s == stages) {
        Some((_, count)) => *count += 1,
        None => asked.push((stages, 1)),
    }
}

/// The top `limit` pipelines of `asked` as `name:count`, most asked first: the
/// ranking `log` prints. Pure, so its order and its naming are tested.
fn rank(asked: &[([Stage; 2], u64)], names: Option<&HashMap<String, String>>, limit: usize) -> String {
    let mut sorted: Vec<&([Stage; 2], u64)> = asked.iter().collect();
    sorted.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    sorted
        .into_iter()
        // The empty key is a note made outside a bind: it is dropped before the
        // limit is taken, or it would hold a place in the top three.
        .filter(|(stages, _)| stages.iter().any(|(stage, _, _)| !stage.is_empty()))
        .take(limit)
        .map(|(stages, count)| format!("{}:{count}", joined(stages, names)))
        .collect::<Vec<_>>()
        .join(",")
}

/// Whether a note made under `program` is logged in full: that program's first
/// [`NAMED_PER_PROGRAM`] of the kind, and only while fewer than
/// [`PROGRAMS_NAMED`] programs have been named. Bounded either way, so a run's
/// log names addresses without being filled by them, and the notes made after
/// loading are named rather than only counted.
fn named(program: u64) -> bool {
    static NAMED: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());
    let mut named = NAMED.lock().unwrap_or_else(|e| e.into_inner());
    let room = named.len() < PROGRAMS_NAMED;
    match named.iter_mut().find(|(p, _)| *p == program) {
        Some((_, count)) => {
            *count += 1;
            *count <= NAMED_PER_PROGRAM
        }
        None if room => {
            named.push((program, 1));
            true
        }
        None => false,
    }
}

/// Whether `VICTORY_ALIAS_BLAME` is on: `1` only, so that a run says so.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_ALIAS_BLAME"))
}

/// The program each container names, by its hash: the same reading of a
/// container `crate::pass_stats` keeps, kept here so that a note names the draw
/// in that report's words whether or not its own switch is on.
static NAMES: Mutex<Option<HashMap<String, String>>> = Mutex::new(None);

/// `hash`'s container, seen the first time: remembered if it names its program,
/// so the notes made later name it.
pub(crate) fn note_container(hash: &str, container: &[u8]) {
    if !on() {
        return;
    }
    let Some(name) = crate::pass_stats::program_name(container) else {
        return;
    };
    NAMES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(hash.to_owned(), name);
}

/// How a note names the pipeline whose binds are under way: its stages' program
/// names where their containers named them ([`note_container`]), else
/// `stage:hash`, joined with `+` as `VICTORY_GPU_PASS_STATS` joins a pipeline's
/// (`MS_VS_PedTransformPreSkinD+PS_DeferredPedTexturedNC`). The single program
/// number when no stage is known, which is what a note made outside a bind
/// prints.
fn joined(stages: &[Stage; 2], names: Option<&HashMap<String, String>>) -> String {
    let mut joined = String::new();
    for (stage, hash, _) in stages.iter().filter(|(stage, _, _)| !stage.is_empty()) {
        if !joined.is_empty() {
            joined.push('+');
        }
        let hex = format!("{hash:016x}");
        match names.and_then(|names| names.get(&hex)) {
            Some(name) => joined.push_str(name),
            None => {
                joined.push_str(stage);
                joined.push(':');
                joined.push_str(&hex);
            }
        }
    }
    if joined.is_empty() {
        return format!("{:016x}", program());
    }
    joined
}

/// [`joined`] for the pipeline whose binds are under way on this thread.
fn pipeline() -> String {
    let names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    joined(&STAGES.with(std::cell::Cell::get), names.as_ref())
}

/// Whether a view shows a render target's own texture: the view asks for
/// something that is not a render target, and the texture is one. That is the
/// collision, whether the lookup found it on the plain key or on the target
/// key; a render target's own shader-resource view is not one (it names the
/// same resource and must see what the target holds).
pub(crate) fn shows_a_target(view_is_a_target: bool, texture_is_a_target: bool) -> bool {
    !view_is_a_target && texture_is_a_target
}

/// Whether a console range `start..start + len` overlaps a live render target's
/// span: half-open, so ranges that only touch do not, as
/// `metal::texture::take_overlapping_target_keys` reads them.
pub(crate) fn overlaps(start: usize, len: usize, span: (usize, usize)) -> bool {
    start != 0 && len != 0 && span.0 < start.saturating_add(len) && start < span.1
}

/// A sampled view resolved to a render target's texture at `memory`: its own
/// format, and the Metal format the shown texture is in. A view of the same
/// resource (a render target read through a shader-resource view, the ordinary
/// case) names the texture's own format here; the two disagree where the text
/// memory holds two resources. `shown_console` is the console format the
/// texture was made for, which is `crate::alias_format`'s question: the view's
/// own console format, or another format's texels. Only the second is counted
/// here as a view of another resource's picture; the first is
/// [`VIEWS_SHARED_STORAGE`] and named nowhere, as before this split.
pub(crate) fn note_view(
    shows_a_target: bool,
    memory: usize,
    view_format: u32,
    shown_format: u64,
    shown_console: u32,
) {
    if !shows_a_target || !on() {
        return;
    }
    if crate::alias_format::legal_reinterpretation(view_format, shown_console) {
        VIEWS_SHARED_STORAGE.fetch_add(1, Relaxed);
        return;
    }
    let n = VIEWS_SHOWN_A_TARGET.fetch_add(1, Relaxed) + 1;
    count_ask();
    if named(program()) {
        tracing::info!(
            memory = format_args!("{memory:#x}"),
            view_format,
            shown_format,
            shown_console,
            program = %pipeline(),
            n,
            "VICTORY_ALIAS_BLAME: a sampled view shows a render target's own texture at its address"
        );
    }
}

/// A sampled or unordered view of an `R32UINT` copy of a title R9G9B9E5
/// texture (`format::rgb9e5_storage`) made in `view_format` instead of
/// [`crate::metal::format::mtl::RGB9E5_FLOAT`]: the shader sees the packed
/// bits (as floats for a sampled view, as they are for an unordered one), so
/// the texture's values never come back. `unordered` says which.
pub(crate) fn note_undecoded(memory: usize, unordered: bool, view_format: u64) {
    if !on() {
        return;
    }
    let counter = if unordered { &WRITES_UNDECODED } else { &SAMPLES_UNDECODED };
    let n = counter.fetch_add(1, Relaxed) + 1;
    if named(program()) {
        tracing::info!(
            memory = format_args!("{memory:#x}"),
            unordered,
            view_format,
            program = %pipeline(),
            n,
            "VICTORY_ALIAS_BLAME: an R9G9B9E5 copy is viewed without its shared exponent"
        );
    }
}

/// A placed view took the resource of the title texture written at `address`
/// (`resource::written_twin`): the view's console format, and the written
/// resource's. This door's one pairing in run c7-a is view 67 of written 42,
/// which is the title's own (its reflections history is written as `R32_UINT`
/// and read back as `R9G9B9E5`, `written_twin`'s note), so the formats are named
/// rather than classified, and the addresses tell the doors apart: c7-a's six
/// placed addresses and its 43 sampled ones share none.
///
/// The program is whatever `program_scope` holds where a view is made, which is
/// not always the scope a draw's arguments are built in: a stage is an
/// attribution, and the zero a note outside every bind prints is the gap.
pub(crate) fn note_placed_took_written(address: u64, view_format: u32, written_format: u32) {
    if !on() {
        return;
    }
    let n = PLACED_TOOK_WRITTEN.fetch_add(1, Relaxed) + 1;
    if named(program()) {
        tracing::info!(
            memory = format_args!("{address:#x}"),
            view_format,
            written_format,
            program = %pipeline(),
            n,
            "VICTORY_ALIAS_BLAME: a placed view took the title texture written at its memory"
        );
    }
}

/// A copy of `size` bytes is being made at `memory`, inside the console range a
/// live render target covers.
pub(crate) fn note_copy(memory: usize, size: usize, span: (usize, usize)) {
    if !on() {
        return;
    }
    let n = COPIES_OVER_LIVE_TARGET.fetch_add(1, Relaxed) + 1;
    if named(program()) {
        tracing::info!(
            memory = format_args!("{memory:#x}"),
            size,
            target = format_args!("{:#x}..{:#x}", span.0, span.1),
            program = %pipeline(),
            n,
            "VICTORY_ALIAS_BLAME: a copy is made in memory a live render target covers"
        );
    }
}

/// The window's counts, and the start of a new window.
pub(crate) fn log(frames: f64) {
    if !on() {
        return;
    }
    let counts = [
        &VIEWS_SHOWN_A_TARGET,
        &PLACED_TOOK_WRITTEN,
        &COPIES_OVER_LIVE_TARGET,
        &SAMPLES_UNDECODED,
        &WRITES_UNDECODED,
        &VIEWS_SHARED_STORAGE,
    ]
    .map(|c| c.swap(0, Relaxed));
    let [views, placed, copies, samples, writes, shared] = counts;
    let asked = {
        let mut asked = ASKED.lock().unwrap_or_else(|e| e.into_inner());
        let taken = std::mem::take(&mut *asked);
        let names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
        rank(&taken, names.as_ref(), 3)
    };
    tracing::info!(
        frames = format_args!("{frames:.0}"),
        views_shown_a_target = views,
        placed_took_written = placed,
        copies_over_live_target = copies,
        samples_undecoded = samples,
        writes_undecoded = writes,
        // The views of 1 that were one resource's own storage, not another
        // resource's texels (`crate::alias_format`).
        views_shared_storage = shared,
        // The three pipelines that asked most for a target's own picture: the
        // ranking the note lines cannot give, because each program's budget is 8.
        top_asked = %asked,
        "metal alias blame"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The collision: a view that is not a render target's is served one.
    #[test]
    fn a_view_of_another_resource_shows_a_target_only_when_it_is_one() {
        assert!(
            shows_a_target(false, true),
            "a sampled view served the target at its address"
        );
        assert!(
            !shows_a_target(true, true),
            "a render target's own view, which must see its contents"
        );
        assert!(
            !shows_a_target(false, false),
            "a copy of its own, the ordinary case"
        );
        assert!(
            !shows_a_target(true, false),
            "a target view served a copy: another fault, not this one"
        );
    }

    /// Run c7-a's line is the console's own pairing, and must not be counted as
    /// another resource's picture: an R9G9B9E5 view of the `R32UINT` storage the
    /// port makes for that very texture. One view of a title `R32_UINT`
    /// resource's texels is, and it is the lot the counter keeps.
    #[test]
    fn a_view_of_the_ports_own_storage_is_not_another_resources_picture() {
        assert!(
            crate::alias_format::legal_reinterpretation(67, 67),
            "the port's own R9G9B9E5 storage: not counted"
        );
        assert!(
            !crate::alias_format::legal_reinterpretation(67, 42),
            "a title R32_UINT resource's texels read as R9G9B9E5: counted"
        );
        assert!(
            !crate::alias_format::legal_reinterpretation(29, 41),
            "a static sRGB texture's view of a float target: counted"
        );
    }

    /// Ranges are half-open: a copy that ends where a target's range starts
    /// shares no byte with it.
    #[test]
    fn ranges_overlap_only_where_they_share_a_byte() {
        assert!(overlaps(0x1000, 0x1000, (0x1000, 0x2000)), "the same range");
        assert!(
            overlaps(0x1800, 0x1000, (0x1000, 0x2000)),
            "the copy runs off the end"
        );
        assert!(
            overlaps(0x800, 0x1000, (0x1000, 0x2000)),
            "the copy starts before the target"
        );
        assert!(
            overlaps(0x1200, 0x100, (0x1000, 0x2000)),
            "the copy inside the target"
        );
        assert!(
            !overlaps(0x2000, 0x1000, (0x1000, 0x2000)),
            "the copy starts where the target ends"
        );
        assert!(
            !overlaps(0x800, 0x800, (0x1000, 0x2000)),
            "the copy ends where the target starts"
        );
        assert!(!overlaps(0x1000, 0, (0x1000, 0x2000)), "a copy of no bytes");
        assert!(
            !overlaps(0, 0x1000, (0x1000, 0x2000)),
            "a resource at no address"
        );
    }

    /// The ranking names the pipelines that asked most, in order, and says
    /// nothing when no pipeline is known (a note made outside a bind).
    #[test]
    fn the_ranking_names_the_pipelines_that_asked_most() {
        let names = HashMap::new();
        let asked = [
            ([("vertex", 0x11, false), ("pixel", 0xaa, true)], 2u64),
            ([("vertex", 0x22, false), ("pixel", 0xbb, true)], 5),
            ([("", 0, false), ("", 0, false)], 9),
        ];
        assert_eq!(
            rank(&asked, Some(&names), 2),
            "vertex:0000000000000022+pixel:00000000000000bb:5,vertex:0000000000000011+pixel:00000000000000aa:2",
            "most asked first, and a pipeline nobody named is left out"
        );
        assert_eq!(rank(&asked[2..], Some(&names), 3), "", "nothing known, nothing said");
    }

    /// Each program names its own first notes, so a note made long after the
    /// title loaded its textures is named; and only so many programs are named,
    /// so a title with thousands cannot fill the log.
    #[test]
    fn each_program_names_its_first_notes_and_only_so_many_programs_are_named() {
        for n in 1..=NAMED_PER_PROGRAM {
            assert!(named(0x10), "a program's own budget, note {n}");
        }
        assert!(!named(0x10), "and no more of it");
        assert!(named(0x20), "another program has its own budget");
        assert!(named(0x0), "the gap between a draw and a view names its notes too");
        let mut refused = 0;
        for program in 0..(PROGRAMS_NAMED as u64 * 2) {
            if !named(0x1_0000 + program) {
                refused += 1;
            }
        }
        assert_eq!(refused, PROGRAMS_NAMED as u64 * 2 - (PROGRAMS_NAMED as u64 - 3),
                   "every program past the cap is counted only");
    }

    /// A draw's two stages, as `MS_VS_PedTransformPreSkinD` and
    /// `PS_DeferredPedTexturedNC`'s hashes in the run that named them.
    const DRAW: [Stage; 2] = [
        ("vertex", 0x39f0_e9ae_b156_a61c, false),
        ("pixel", 0x8906_9e13_1eab_ee03, true),
    ];
    /// A compute pipeline's one stage, which is the program it runs.
    const COMPUTE: [Stage; 2] = [("compute", 0x39f0_e9ae_b156_a61c, true), ("", 0, false)];
    /// No stage: the gap between a draw and the view it makes.
    const NONE: [Stage; 2] = [("", 0, false); 2];

    /// A program is named for the binds under way and no longer: the notes made
    /// outside one name none, and a stage's leaves the one before it.
    #[test]
    fn a_program_is_named_only_while_its_binds_are_made() {
        assert_eq!(program(), 0, "nothing is named outside a bind");
        let outer = ProgramScope(STAGES.with(|s| s.replace(DRAW)));
        assert_eq!(program(), 0x8906_9e13_1eab_ee03, "the draw's pixel stage");
        let inner = ProgramScope(STAGES.with(|s| s.replace(COMPUTE)));
        assert_eq!(program(), 0x39f0_e9ae_b156_a61c, "the inner one's");
        drop(inner);
        assert_eq!(program(), 0x8906_9e13_1eab_ee03, "the draw's again");
        drop(outer);
        assert_eq!(program(), 0, "and none when both are done");
    }

    /// A note made outside every bind names no draw, as it always has: the zero
    /// program, not an empty name.
    #[test]
    fn a_note_outside_a_bind_names_no_draw() {
        assert_eq!(
            joined(&NONE, None),
            "0000000000000000",
            "no stage, so the number and not a name"
        );
    }

    /// With one stage known a note still names that program, by its stage and
    /// hash: a dispatch's, whose pipeline has the one stage.
    #[test]
    fn a_note_names_the_program_of_the_one_stage_it_knows() {
        let _only = ProgramScope(STAGES.with(|s| s.replace(COMPUTE)));
        assert_eq!(program(), 0x39f0_e9ae_b156_a61c, "the only stage's program");
        assert_eq!(
            joined(&COMPUTE, None),
            "compute:39f0e9aeb156a61c",
            "the one stage is the whole name"
        );
    }

    /// With both stages known a note names the joined pipeline, which is what
    /// `VICTORY_GPU_PASS_STATS` names the draw by: the containers' program names
    /// where they gave one, else both stages' hashes.
    #[test]
    fn a_note_names_the_joined_pipeline_when_both_stages_are_known() {
        let _draw = ProgramScope(STAGES.with(|s| s.replace(DRAW)));
        assert_eq!(program(), 0x8906_9e13_1eab_ee03, "the draw's writing program");
        assert_eq!(
            joined(&DRAW, None),
            "vertex:39f0e9aeb156a61c+pixel:89069e131eabee03",
            "both stages, as the hashes a container without a name is known by"
        );
        let names = HashMap::from([
            ("39f0e9aeb156a61c".to_owned(), "MS_VS_PedTransformPreSkinD".to_owned()),
            ("89069e131eabee03".to_owned(), "PS_DeferredPedTexturedNC".to_owned()),
        ]);
        assert_eq!(
            joined(&DRAW, Some(&names)),
            "MS_VS_PedTransformPreSkinD+PS_DeferredPedTexturedNC",
            "the draw the report names"
        );
    }
}
