//! mac: `VICTORY_GHOST_FIX`, the narrowing of `VICTORY_METAL_KEEP_STALE`
//! (`crate::descriptor::metal`), in plain std so its tests run everywhere.
//!
//! A Metal descriptor heap's slot has a picture only once the texture its
//! record names has been made. Where a draw's sync may not make one
//! (`VICTORY_METAL_TEXTURE_CULL`, a refused copy at the cache's cap, an
//! uncreated render target), the slot would read as the 1x1 stand-in over
//! zeros — and a camera cut needs many textures at once, so the title's own
//! records name pictures that arrive after the submissions already sampling
//! the slot. `VICTORY_METAL_KEEP_STALE=1` keeps the picture the slot showed
//! instead, which is right where it is the *same* texture, late.
//!
//! It is wrong where the slot has been rebound to a different texture: the
//! shader then samples another resource's live contents, where D3D12's
//! resource view reads the texture that resource is now, or its own zeros
//! while no resource is there. A temporal resolve reading its history through
//! such a slot blends toward an image that is not its history — the previous
//! shot's light after a camera cut, a just-vacated character's light in a
//! corridor — and, the slot reading the wrong picture every frame, it never
//! rejects it: the ghost trails of defect 13 in `neon-review-wave3`.
//!
//! So the picture is kept only where it is the one the view names
//! ([`same_texture`]): the same console memory, whose copy or target arrives
//! after the submissions that already sample the slot. A slot rebound to
//! another resource takes the stand-in over zeros instead, and the draw that
//! samples it makes that resource's picture in the same recording
//! (`MetalHeap::needs_mirror` → `sync_indices(create)`, the make every slot
//! without a picture gets), so the frame shows the texture the view names
//! where it can be made at all, and what D3D12 shows where it cannot.
//! `VICTORY_GHOST_FIX` is that rule, on by default; `VICTORY_GHOST_FIX=0`
//! restores the old keep-any-picture-of-the-same-type rule, for one run to
//! compare against.
//!
//! Both rules below are the whole of it; the heap supplies the facts.
//!
//! `VICTORY_KEEP_STALE_STRICT=<list>` (unset or empty: the rule above,
//! unchanged) drops the rebound case for the programs the list names: a
//! container name, as `crate::ray_skip` knows its own programs, matched
//! against the bytes the title's shader container holds. `1` is the default
//! list ([`DEFAULT_STRICT`]: the screen probes' chain, the ray-traced shadows,
//! the reflection hits and the light mixer), a comma list names others. Those
//! programs read what a slot holds as light — a probe's radiance, a hit's
//! colour — so another texture's picture is what a temporal resolve then keeps
//! as its history, and the ghost trails of the corridor and the black clouds of
//! the common room are what it looks like (`neon-review-rayparts`,
//! `probes/report.md` §4: the activation's own translation is exact, so what it
//! reads is all that is left). The slot takes the 1x1 stand-in instead, which
//! is what D3D12's null view reads as zeros; the make the draw's own recording
//! asks for still runs before the draw, so the picture is used where it can be
//! made. With `VICTORY_GHOST_FIX` on (the default) every program already drops
//! the rebound picture; this list is what narrows a run that turned that
//! switch off.
//!
//! `VICTORY_STANDIN_BY_PROGRAM=1` also counts, per program, the reads that
//! named a slot holding a kept picture, split into `same` (the picture is of
//! the memory the slot's record now names, which is the case keep-stale was
//! written for) and `other` (a different texture's): [`Tally`], printed by
//! [`by_program_line`] on its own line. One run then says whether a program
//! reads another texture's picture at all.

// Used by `crate::descriptor::metal` and `crate::list::metal`, which are only
// built for Windows.
#![cfg_attr(not(windows), allow(dead_code))]

/// Whether a heap slot may keep the picture it showed while the view it now
/// names is not made yet.
///
/// - `had_tex`: the slot shows a texture at all.
/// - `shows_a_texture`: its entry holds a view that is not the stand-in it
///   would fall back to (a slot already reading zeros has no picture).
/// - `prev_null` / `null_view`: the stand-in the previous view wanted and the
///   one this view wants. Equal means the same Metal texture type and format
///   kind, which a typed access must find or the GPU faults.
/// - `own`: the picture is of the console memory the view names — the same
///   texture, late ([`same_texture`]). Anything else is another resource's
///   picture, which the slot must not show.
pub(crate) fn keeps_last_picture(
    had_tex: bool,
    shows_a_texture: bool,
    prev_null: u64,
    null_view: u64,
    own: bool,
) -> bool {
    had_tex && null_view != 0 && prev_null == null_view && shows_a_texture && own
}

/// Whether the picture a slot shows is of the console memory its view names:
/// the same texture, whose copy or target arrives after the submissions that
/// already sample the slot. False where the view names no memory (`0`), which
/// cannot be shown to be the same texture, so the slot takes the stand-in.
///
/// `names` is the memory the view names and `shows` the console memory of the
/// picture the slot holds.
pub(crate) fn same_texture(names: usize, shows: Option<usize>) -> bool {
    names != 0 && shows == Some(names)
}

/// Whether the picture a slot shows belongs to another console memory than the
/// one its view names: the `same`/`other` test the frame line's by-program
/// count uses.
///
/// `names` is the memory the view names (`0` when it names none, which says
/// nothing) and `shows` the console memory of the picture the slot holds.
pub(crate) fn other_texture(names: usize, shows: Option<usize>) -> bool {
    names != 0 && shows.is_some_and(|memory| memory != names)
}

/// Whether the rebound picture is dropped rather than kept
/// ([`keeps_last_picture`]'s `own`, inverted): `VICTORY_GHOST_FIX` for every
/// slot, or `VICTORY_KEEP_STALE_STRICT` for the programs it names, while their
/// binds are under [`strict_scope`]. A slot whose picture cannot be shown to be
/// the one its view names is one a shader must not sample.
pub(crate) fn refuse_rebound(narrows: bool, names: usize, shows: Option<usize>) -> bool {
    narrows && !same_texture(names, shows)
}

/// Whether `VICTORY_GHOST_FIX` is on: `0` only turns it off, so that a run says
/// which rule it ran.
pub(crate) fn ghost_fix() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("VICTORY_GHOST_FIX").map_or(true, |value| value.trim() != "0");
        if !on {
            tracing::info!(
                "VICTORY_GHOST_FIX=0: a slot keeps any picture of the requested type and format \
                 kind, another texture's included, as before this rule"
            );
        }
        on
    })
}

/// The programs `VICTORY_KEEP_STALE_STRICT=1` names, by a part of the name
/// their shader container holds (`crate::ray_skip`'s own list, and the light
/// mixer the probes' light ends in): the probe chain's whole, the shadow rays,
/// and every `CS_Raytracing*` dispatch.
pub(crate) const DEFAULT_STRICT: [&str; 5] = [
    "CS_ScreenProbes_",
    "CS_RaytraceShadows",
    "CS_TraceShadowRays",
    "CS_Raytracing",
    "CS_LightMixer",
];

/// What `value` of `VICTORY_KEEP_STALE_STRICT` names: `None` when no slot is
/// narrowed (unset, empty, `0`, `off`), [`DEFAULT_STRICT`] for `1`, `on` or
/// `all`, else the names it lists (comma separated).
fn strict_value(value: Option<&str>) -> Option<Vec<String>> {
    let value = value.map(str::trim).unwrap_or_default();
    if value.is_empty() || value == "0" || value.eq_ignore_ascii_case("off") {
        return None;
    }
    if matches!(value.to_ascii_lowercase().as_str(), "1" | "on" | "all") {
        return Some(DEFAULT_STRICT.iter().map(|name| name.to_string()).collect());
    }
    let names: Vec<String> = value
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect();
    (!names.is_empty()).then_some(names)
}

/// The names `VICTORY_KEEP_STALE_STRICT` holds, read once; `None` while it
/// names none (the default, where nothing below does anything).
pub(crate) fn strict_list() -> Option<&'static [String]> {
    static NAMES: std::sync::OnceLock<Option<Vec<String>>> = std::sync::OnceLock::new();
    NAMES
        .get_or_init(|| {
            let value = std::env::var("VICTORY_KEEP_STALE_STRICT").ok();
            let names = strict_value(value.as_deref());
            if let Some(names) = &names {
                tracing::info!(
                    names = ?names,
                    "VICTORY_KEEP_STALE_STRICT: these programs read a slot's stand-in rather than a \
                     picture its record does not name (D3D12's null view); every other program keeps \
                     the picture the slot showed"
                );
            }
            names
        })
        .as_deref()
}

/// Whether the shader container `container` holds one of `names`: a program is
/// known by the name in its container, as `crate::ray_skip` knows its own.
fn matches(names: &[String], container: &[u8]) -> bool {
    names.iter().any(|name| {
        let name = name.as_bytes();
        !name.is_empty() && container.windows(name.len()).any(|bytes| bytes == name)
    })
}

/// The programs `VICTORY_KEEP_STALE_STRICT` drops the rebound picture for, by
/// the hash a run logs.
static STRICT: std::sync::Mutex<Option<std::collections::HashSet<String>>> = std::sync::Mutex::new(None);

/// The title passed the shader container `container` of `stage` for the first
/// time, `hash` as logged: remembered when the strict list names a program in
/// it. Nothing while the list is unset.
pub(crate) fn note_program(stage: &str, hash: &str, container: &[u8]) {
    let Some(names) = strict_list() else { return };
    if stage != "compute" || !matches(names, container) {
        return;
    }
    let mut programs = STRICT.lock().unwrap_or_else(|e| e.into_inner());
    if programs.get_or_insert_with(std::collections::HashSet::new).insert(hash.to_owned()) {
        tracing::info!(
            hash,
            "VICTORY_KEEP_STALE_STRICT: this program's binds drop a slot's picture where it is \
             another texture's, rather than keeping it"
        );
    }
}

/// Whether the strict list names the program the title calls `hash`.
pub(crate) fn strict(hash: &str) -> bool {
    if strict_list().is_none() {
        return false;
    }
    STRICT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|programs| programs.contains(hash))
}

std::thread_local! {
    /// Whether the bind under way is one the strict list names
    /// ([`strict_scope`]).
    static STRICT_NOW: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the slot writes under way are a bind of a program the strict list
/// names: the keep rule drops another texture's picture for them.
pub(crate) fn strict_now() -> bool {
    STRICT_NOW.with(std::cell::Cell::get)
}

/// Makes [`strict_now`] answer for the program the title calls `hash` until it
/// drops, and puts back what it answered before (a stage that returns early
/// restores it too).
pub(crate) struct StrictScope(bool);

impl Drop for StrictScope {
    fn drop(&mut self) {
        STRICT_NOW.with(|now| now.set(self.0));
    }
}

/// The strict answer for `hash`, held while one stage's binds are made
/// (`list::metal::arguments_into`).
pub(crate) fn strict_scope(hash: &str) -> StrictScope {
    let prev = STRICT_NOW.with(|now| now.replace(strict(hash)));
    StrictScope(prev)
}

/// Programs [`Tally`] keeps at once, as the stand-in line does: past it a
/// program new to the tally is dropped, so a scene in which every draw has its
/// own program cannot grow the line.
pub(crate) const KEPT: usize = 24;

/// Programs and how many of their reads named a slot holding a kept picture,
/// of the memory the slot's record now names (`same`) or of another texture's
/// (`other`).
#[derive(Debug, Default)]
pub(crate) struct Tally {
    /// `(program, same, other)`, in no order: [`Tally::ranked`] sorts.
    counts: Vec<(u64, u64, u64)>,
    /// Reads of a program that arrived past the kept count.
    dropped: u64,
    /// The most programs kept.
    kept: usize,
}

impl Tally {
    fn new(kept: usize) -> Self {
        Self { kept, ..Self::default() }
    }

    /// One read of `program` named a kept picture, `other` when it is another
    /// texture's.
    fn note(&mut self, program: u64, other: bool) {
        if let Some(at) = self.counts.iter().position(|(p, _, _)| *p == program) {
            if other {
                self.counts[at].2 += 1;
            } else {
                self.counts[at].1 += 1;
            }
        } else if self.counts.len() < self.kept {
            self.counts.push(if other { (program, 0, 1) } else { (program, 1, 0) });
        } else {
            self.dropped += 1;
        }
    }

    /// The most `n` programs of this window, by reads and then by hash so that
    /// one run's line is the same line twice, with how many reads a program
    /// dropped for want of room had. Takes them, so the next call is the next
    /// window's.
    fn ranked(&mut self, n: usize) -> (Vec<(u64, u64, u64)>, u64) {
        let mut counts = std::mem::take(&mut self.counts);
        let dropped = std::mem::take(&mut self.dropped);
        counts.sort_unstable_by(|a, b| (b.1 + b.2).cmp(&(a.1 + a.2)).then(a.0.cmp(&b.0)));
        counts.truncate(n);
        (counts, dropped)
    }
}

static TALLY: std::sync::Mutex<Option<Tally>> = std::sync::Mutex::new(None);

/// Whether the count is on: the frame line's by-program switch
/// (`VICTORY_STANDIN_BY_PROGRAM=1`), which this line is a second of.
pub(crate) fn count_on() -> bool {
    crate::standin_by_program::on()
}

/// A read of the program the title names `program` named a slot holding a
/// picture the bind kept (`VICTORY_METAL_KEEP_STALE`), `other` when that
/// picture is another texture's. A no-op unless [`count_on`].
pub(crate) fn note(program: &str, other: bool) {
    if !count_on() {
        return;
    }
    let Ok(program) = u64::from_str_radix(program, 16) else { return };
    TALLY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(|| Tally::new(KEPT))
        .note(program, other);
}

/// [`Tally::ranked`] of the window's count, for the frame line: `program:same/other`
/// from the most reads, or `-`, and the reads a program dropped for want of
/// room.
pub(crate) struct ByProgram(Vec<(u64, u64, u64)>, u64);

impl std::fmt::Debug for ByProgram {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0.is_empty() && self.1 == 0 {
            return f.write_str("-");
        }
        for (i, (program, same, other)) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str(" ")?;
            }
            write!(f, "{program:016x}:{same}/{other}")?;
        }
        if self.1 > 0 {
            if !self.0.is_empty() {
                f.write_str(" ")?;
            }
            write!(f, "dropped:{}", self.1)?;
        }
        Ok(())
    }
}

/// The window's count for the frame line, at most `n` programs.
pub(crate) fn by_program_line(n: usize) -> ByProgram {
    let (top, dropped) = match TALLY.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        Some(tally) => tally.ranked(n),
        None => (Vec::new(), 0),
    };
    ByProgram(top, dropped)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rule behind the keep: a slot shows a texture of its own, its
    /// previous view wanted the same stand-in (the same Metal type and format
    /// kind) as the one it cannot make, and that picture is the one the view
    /// names.
    #[test]
    fn only_a_texture_of_the_same_type_as_the_missing_picture_is_kept() {
        assert!(keeps_last_picture(true, true, 7, 7, true), "same type and kind, a texture of its own");
        assert!(!keeps_last_picture(true, true, 7, 9, true), "the new view asks for another type or kind");
        assert!(!keeps_last_picture(true, false, 7, 7, true), "the slot already shows a stand-in");
        assert!(!keeps_last_picture(true, true, 0, 7, true), "no stand-in was recorded for the previous view");
        assert!(!keeps_last_picture(false, true, 7, 7, true), "a buffer view, whose address went");
        assert!(!keeps_last_picture(false, false, 7, 7, true), "a slot that showed nothing");
        assert!(!keeps_last_picture(true, true, 7, 0, true), "no stand-in for this view");
        assert!(!keeps_last_picture(true, true, 7, 7, false), "another picture than the view names");
    }

    /// A slot rebound to another texture is not kept, so a draw shows that
    /// texture's picture or D3D12's zeros, never the previous texture's.
    #[test]
    fn a_slot_rebound_to_another_texture_keeps_no_picture() {
        assert!(refuse_rebound(true, 0x1000, Some(0x2000)), "another texture's memory");
        assert!(!keeps_last_picture(true, true, 7, 7, !refuse_rebound(true, 0x1000, Some(0x2000))));
        // Off, that same slot keeps the picture: the old rule, for one run to
        // compare against.
        assert!(!refuse_rebound(false, 0x1000, Some(0x2000)));
        assert!(keeps_last_picture(true, true, 7, 7, !refuse_rebound(false, 0x1000, Some(0x2000))));
        // A view that names no memory cannot be shown to be the same texture.
        assert!(refuse_rebound(true, 0, Some(0x2000)), "a view that names no memory");
        assert!(refuse_rebound(true, 0x1000, None), "a slot that shows no texture");
    }

    /// A slot whose own texture is being remade keeps its picture until the new
    /// one is ready: what `VICTORY_METAL_KEEP_STALE` was written for, and the
    /// reason the black pops of a camera cut do not come back.
    #[test]
    fn a_slot_whose_own_picture_is_pending_keeps_the_one_it_shows() {
        // The same memory, its copy or target late.
        assert!(!refuse_rebound(true, 0x1000, Some(0x1000)), "the same texture, whose picture is late");
        assert!(
            keeps_last_picture(true, true, 7, 7, !refuse_rebound(true, 0x1000, Some(0x1000))),
            "its own picture stands in for the make that has not finished"
        );
    }

    /// Whether a picture is of the memory a view names: the same texture and
    /// only that, so a view naming nothing is refused rather than kept.
    #[test]
    fn a_picture_is_the_views_own_only_for_its_own_memory() {
        assert!(same_texture(0x1000, Some(0x1000)), "the same texture");
        assert!(!same_texture(0x1000, Some(0x2000)), "another texture");
        assert!(!same_texture(0, Some(0x2000)), "a view that names no memory");
        assert!(!same_texture(0x1000, None), "a slot that shows no texture");
        assert!(!same_texture(0, Some(0)), "a view naming nothing and a picture of nothing");
        // The drop is the narrowing of the same test, never a wider refusal.
        for names in [0usize, 0x1000] {
            for shows in [None, Some(0x1000), Some(0x2000)] {
                assert_eq!(
                    refuse_rebound(true, names, shows),
                    !same_texture(names, shows),
                    "names={names:#x} shows={shows:x?}"
                );
                assert!(!refuse_rebound(false, names, shows), "off, nothing is refused");
            }
        }
    }

    /// A picture is another texture's only where both memories are known and
    /// differ: the frame line's `same`/`other` split.
    #[test]
    fn a_picture_is_another_textures_only_when_its_memory_differs() {
        assert!(other_texture(0x1000, Some(0x2000)), "another texture's memory");
        assert!(!other_texture(0x1000, Some(0x1000)), "the same texture, whose picture is late");
        assert!(!other_texture(0, Some(0x2000)), "a view that names no memory says nothing");
        assert!(!other_texture(0x1000, None), "a slot that shows no texture");
    }

    /// The `VICTORY_KEEP_STALE_STRICT` list: unset and `off` name nothing,
    /// `1` is the default list, and anything else is the names it lists.
    #[test]
    fn the_strict_list_names_its_programs() {
        assert_eq!(strict_value(None), None);
        assert_eq!(strict_value(Some("")), None);
        assert_eq!(strict_value(Some("  ")), None);
        assert_eq!(strict_value(Some("0")), None);
        assert_eq!(strict_value(Some("OFF")), None);
        assert_eq!(
            strict_value(Some("1")),
            Some(DEFAULT_STRICT.iter().map(|n| n.to_string()).collect::<Vec<_>>())
        );
        assert_eq!(strict_value(Some("all")), strict_value(Some("on")));
        assert_eq!(
            strict_value(Some(" CS_ScreenProbes_ , CS_LightMixer ")),
            Some(vec!["CS_ScreenProbes_".to_string(), "CS_LightMixer".to_string()])
        );
        assert_eq!(strict_value(Some(" , ")), None, "a list of nothing names nothing");
    }

    /// A program is known by a part of the name its container holds, as
    /// `crate::ray_skip` knows its own: the whole probe chain is the default's
    /// first name, and a program whose name merely starts the same is not.
    #[test]
    fn programs_are_known_by_their_container_name() {
        let names = strict_value(Some("1")).unwrap();
        let container = |name: &str| {
            let mut c = vec![0u8; 300];
            c.extend_from_slice(name.as_bytes());
            c.extend_from_slice(b"_Wrapped\0\x01\x02");
            c
        };
        for name in [
            "CS_ScreenProbes_ActivateRays_d60186e6",
            "CS_ScreenProbes_TraceRays_RayBinning_BVH_Mixed_ShaderBinning_WithFar_43a82a92",
            "CS_ScreenProbes_TemporalResolve_ReflectiveCaustics_a911b49c",
            "CS_RaytraceShadows_Mixed_22f3acbc",
            "CS_TraceShadowRays_Checkerboard_c568be8a",
            "CS_RaytracingResolve_a56bfb9c",
            "CS_LightMixer_1234abcd",
        ] {
            assert!(matches(&names, &container(name)), "{name}");
        }
        for name in [
            "CS_RaytraceVBuffer",
            "CS_RTDistantShadowTrace32_Tiled",
            "CS_ScreenProbesX",
            "vs_ScreenProbes_ActivateRays",
            "CS_LightMix",
        ] {
            assert!(!matches(&names, &container(name)), "{name}");
        }
        assert!(!matches(&names, b""), "an empty container names nothing");
        assert!(!matches(&[], &container("CS_ScreenProbes_ActivateRays")), "no names, nothing matches");
    }

    /// The count splits a program's reads by what the kept picture is: the
    /// memory the slot's record names, or another texture's.
    #[test]
    fn the_count_keeps_same_and_other_apart() {
        let mut t = Tally::new(KEPT);
        t.note(0xa, false);
        t.note(0xa, true);
        t.note(0xa, true);
        t.note(0xb, false);
        let (top, dropped) = t.ranked(8);
        assert_eq!(top, vec![(0xa, 1, 2), (0xb, 1, 0)], "largest first, same and other apart");
        assert_eq!(dropped, 0);
        // A window's counts are its own.
        assert_eq!(t.ranked(8), (Vec::new(), 0));
    }

    /// Read counts rank a program, not one of the two halves, so a program
    /// that reads another texture twice is above one that read its own once.
    #[test]
    fn programs_rank_by_reads_whichever_kind_they_are() {
        let mut t = Tally::new(KEPT);
        t.note(0x10, false);
        t.note(0x20, true);
        t.note(0x20, true);
        let (top, _) = t.ranked(8);
        assert_eq!(top, vec![(0x20, 0, 2), (0x10, 1, 0)], "two reads beat one");
        // A tie is broken by hash, so one run reads the same line twice.
        let mut t = Tally::new(KEPT);
        t.note(0x20, true);
        t.note(0x10, false);
        assert_eq!(t.ranked(8).0, vec![(0x10, 1, 0), (0x20, 0, 1)]);
    }

    /// A program past the kept count is dropped, not lost: it is still added
    /// to the line's `dropped`.
    #[test]
    fn a_program_past_the_kept_count_is_only_counted() {
        let mut t = Tally::new(2);
        t.note(1, false);
        t.note(2, true);
        t.note(3, true);
        t.note(1, true);
        let (top, dropped) = t.ranked(8);
        assert_eq!(top, vec![(1, 1, 1), (2, 0, 1)], "a counted program still counts");
        assert_eq!(dropped, 1);
        assert_eq!(t.ranked(2).0.len(), 0, "one window's counts, not the run's");
    }

    /// The line: `program:same/other` from the most reads, `-` for a window
    /// that counted nothing, and `dropped` when a program was turned away.
    #[test]
    fn the_line_names_the_programs_or_says_none() {
        assert_eq!(format!("{:?}", ByProgram(Vec::new(), 0)), "-");
        assert_eq!(
            format!("{:?}", ByProgram(vec![(0xa, 3, 1), (0xb, 0, 2)], 0)),
            "000000000000000a:3/1 000000000000000b:0/2"
        );
        assert_eq!(format!("{:?}", ByProgram(vec![(0xa, 3, 1)], 7)), "000000000000000a:3/1 dropped:7");
        assert_eq!(format!("{:?}", ByProgram(Vec::new(), 7)), "dropped:7");
    }

    /// The scope answers for the program it was made for and puts back what
    /// it answered before, so a stage that returns early narrows nothing.
    #[test]
    fn the_strict_scope_answers_for_its_program_and_restores() {
        STRICT_NOW.with(|now| now.set(false));
        // The list is unset in a test run, so no program is strict: the scope
        // narrows nothing and leaves the answer it found.
        let outer = strict_scope("000000000000000a");
        assert!(!strict_now());
        STRICT_NOW.with(|now| now.set(true));
        {
            let _inner = strict_scope("000000000000000b");
            assert!(!strict_now(), "a program the list does not name");
        }
        assert!(strict_now(), "the answer before the inner scope");
        drop(outer);
        assert!(!strict_now(), "the answer before the outer scope");
    }

    /// One run's count is off unless the frame line's by-program switch asks
    /// for it, so nothing is tallied by default.
    #[test]
    fn the_count_is_the_by_program_switch() {
        assert_eq!(count_on(), crate::standin_by_program::on());
        if !count_on() {
            note("000000000000000a", true);
            assert_eq!(format!("{:?}", by_program_line(4)), "-", "nothing tallied");
        }
    }
}
