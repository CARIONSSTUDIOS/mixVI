//! mac: the frame line's counts by program — which programs' draws named a
//! descriptor slot that still held a 1x1 stand-in after the make the draw's
//! own recording did (`VICTORY_STANDIN_BY_PROGRAM=1`), and how many draws each
//! program ran at all (`VICTORY_DRAWS_BY_PROGRAM=1`); both off by default.
//!
//! `slots_stood_in_sampled_stuck` on the frame line
//! ([`crate::descriptor::metal::sampled_stand_in_stats`]) counts content a
//! frame went on sampling as missing: a draw named a root-table slot holding
//! a stand-in, and the make its recording caused did not repair it. The
//! number is large in a fast run (13.5 M in a 5 s window of `wave8-a`,
//! 22.5 fps) and says nothing about *what* is missing, so no run has been able
//! to tell a slot no shader reads from a character's hair drawn black. This
//! attributes the same count to the program that named the slot: one run then
//! names the programs the count is made of, and a run of the same scene at
//! another rate says whether the same programs are in it.
//!
//! Why it is worth asking: nothing on the Metal path decides anything from
//! elapsed time (`metal/` and `descriptor/` take `Instant::now()` for their
//! stats only), so a rate cannot change what the port chooses — only how soon
//! the title's streamed bytes arrive relative to the frame that first mirrors
//! a slot naming them. A slot whose copy brought nothing under its own
//! record's key is never asked again unless the title rewrites the record
//! (`crate::descriptor::metal`'s `write_view_in_stripe`), so a slot first
//! mirrored too early stands in for the rest of the run; that is the only
//! texture-side mechanism left in the hair's file after coarse levels (0.05%
//! of views, hair4) and sample-before-upload (hand-outs are uploaded before
//! the frame's draws, hair5) were ruled out.
//!
//! The hash is a program's own (the title's hex name for it), so a program the
//! port already names (`crate::list::metal_probe`) reads against this line.
//! The rules are plain std, so their tests run everywhere.
//!
//! What counts as a slot a draw reads is the title's own converter's answer,
//! not the host's guess: each stage's translated program carries the
//! descriptor ranges it reads ([`victory_shader::UsedResource`], one entry per
//! range, with the register of the first descriptor and its table word), and
//! [`read_of`] says which descriptor of a bound heap that is. A program that
//! takes its descriptors out of the heap itself (bindless) names no
//! descriptor at all: what it reads cannot be counted against a slot, so it
//! is counted apart (`unbounded` on the line).
//!
//! A slot holding a stand-in is not content missing for every kind of view:
//! [`crate::descriptor::metal::MetalHeap::stands_in`] is also true of a raw or
//! structured buffer view, which the host gives a stand-in texture buffer only
//! so a typed access through it cannot fault, while the shader reads its data
//! by address (that buffer's reads are `standin=yes` in
//! `VICTORY_STANDIN_DUMP` and always were). [`stand_in_of`] is the rule that
//! tells the two apart, and a slot of the by-design kind is counted apart
//! (`buffer_by_design=` on the frame line) instead of in this tally, so that a
//! program named here is one drawing with content it has not got.
//!
//! `VICTORY_STANDIN_DUMP=<hash>[,<hash>]` prints, for the first draws of a
//! named program, every descriptor its stages read: the register, the table
//! word, whether the slot stands in, and what the record is. One run then
//! says whether the program's own inputs are the stand-ins it is blamed for.

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use victory_shader::{ResourceType, RootType, UsedResource};

/// Programs the tally keeps at once. Past it a program new to the tally is
/// dropped, so that a scene in which every draw has its own program cannot
/// grow the window line: the ones already counted are the ones nearest the top
/// and a dropped one is still added to the line's `dropped`.
pub(crate) const KEPT: usize = 24;

/// Which descriptor a program's read names, as the title's converter listed
/// them (`victory_shader::UsedResource`): what a stand-in can be counted
/// against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Read {
    /// A descriptor of the table bound at root `slot`, at table word `word`
    /// (descriptor `word / 8` of the heap it lies in): the program reads it,
    /// so a stand-in there is content a draw shows as missing.
    Descriptor { slot: u8, word: u32 },
    /// A descriptor of the heap bound at root `slot` whose index the program
    /// works out as it runs (bindless, SM 6.6 dynamic resources): the host
    /// cannot say which descriptor that is, or whether it stands in.
    Unbounded { slot: u8 },
    /// Not a descriptor of a table: a root constant, a root view, a sampler
    /// (a sampler is not content, and samplers live in their own heap, whose
    /// slots are not the view heap's).
    NotADescriptor,
}

/// The descriptor `u` names, out of the program's read list.
pub(crate) fn read_of(u: &UsedResource) -> Read {
    match (u.kind, u.root) {
        // A sampler's word is a slot of the sampler heap, not of the view
        // heap the stand-in test reads.
        (ResourceType::Sampler, _) => Read::NotADescriptor,
        // A constant buffer at a table word included: the console reads its
        // key/value buffers as data, and its stand-in reads as zeros.
        (_, RootType::Table) => Read::Descriptor { slot: u.slot, word: u.table_offset_dwords },
        (_, RootType::ResourceHeap | RootType::SamplerHeap) => Read::Unbounded { slot: u.slot },
        _ => Read::NotADescriptor,
    }
}

/// What a stand-in in a slot a draw named is: the content the frame is
/// missing, or a stand-in the host gives a slot by design. Read off the slot
/// ([`crate::descriptor::metal::MetalHeap`]): `stands_in` says it holds a
/// stand-in at all, `buffer_by_design` that the stand-in is a raw or
/// structured buffer view's, which is there only so a typed access through the
/// view cannot fault — the shader reads that data by address, so nothing is
/// missing for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StandInKind {
    /// The slot has its content.
    NotAStandIn,
    /// A stand-in that is content missing on screen: a texture whose copy was
    /// not made, or a typed buffer view whose texture buffer could not be made
    /// (a real miss).
    Missing,
    /// A stand-in by design: a raw or structured buffer view's texture buffer
    /// (`buffer_by_design` on the frame line).
    BufferByDesign,
}

/// Which count a slot a draw named goes into.
pub(crate) fn stand_in_of(stands_in: bool, buffer_by_design: bool) -> StandInKind {
    match (stands_in, buffer_by_design) {
        (false, _) => StandInKind::NotAStandIn,
        (true, true) => StandInKind::BufferByDesign,
        (true, false) => StandInKind::Missing,
    }
}

/// Heap reads a draw's stage named this window ([`Read::Unbounded`]): the
/// descriptors no slot can be counted for, so the frame line says how much of
/// its sampling the host cannot attribute at all.
static UNBOUNDED: AtomicU64 = AtomicU64::new(0);

/// `n` reads of the heap itself, from one stage of one draw, for the frame
/// line's `unbounded` count. A no-op unless [`on`].
pub(crate) fn note_unbounded(n: u64) {
    if n > 0 && on() {
        UNBOUNDED.fetch_add(n, Ordering::Relaxed);
    }
}

fn take_unbounded() -> u64 {
    UNBOUNDED.swap(0, Ordering::Relaxed)
}

/// Whether the tally is on (`VICTORY_STANDIN_BY_PROGRAM=1`).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("VICTORY_STANDIN_BY_PROGRAM");
        if on {
            tracing::info!(
                "VICTORY_STANDIN_BY_PROGRAM=1: the frame line names the programs whose draws named a \
                 slot still holding a stand-in after the draw's make"
            );
        }
        on
    })
}

/// Programs and how many of their draws named a stand-in the draw's own make
/// did not repair.
#[derive(Debug, Default)]
pub(crate) struct Tally {
    /// `(program, count)`, in no order: [`Tally::ranked`] sorts.
    counts: Vec<(u64, u64)>,
    /// Draws of a program that arrived past the kept count.
    dropped: u64,
    /// The most programs kept.
    kept: usize,
}

impl Tally {
    fn new(kept: usize) -> Self {
        Self { kept, ..Self::default() }
    }

    /// One draw of `program` named a stand-in its make did not repair.
    fn note(&mut self, program: u64) {
        if let Some((_, n)) = self.counts.iter_mut().find(|(p, _)| *p == program) {
            *n += 1;
        } else if self.counts.len() < self.kept {
            self.counts.push((program, 1));
        } else {
            self.dropped += 1;
        }
    }

    /// The most `n` programs of this window, by count and then by hash so that
    /// one run's line is the same line twice, with how many draws a program
    /// dropped for want of room had. Takes them, so the next call is the next
    /// window's, as the frame line's other counts are.
    fn ranked(&mut self, n: usize) -> (Vec<(u64, u64)>, u64) {
        let mut counts = std::mem::take(&mut self.counts);
        let dropped = std::mem::take(&mut self.dropped);
        counts.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        counts.truncate(n);
        (counts, dropped)
    }
}

static TALLY: Mutex<Option<Tally>> = Mutex::new(None);
/// The window's draws by program ([`note_draw`]).
static DRAWS: Mutex<Option<Tally>> = Mutex::new(None);

/// A draw of the program the title names `program` named a slot holding a
/// stand-in that its own make did not repair. A no-op unless [`on`].
pub(crate) fn note(program: &str) {
    note_in(&TALLY, on(), program);
}

/// The top `n` programs since the last call, and how many draws a program
/// dropped for want of room had. Empty (and nothing dropped) until something
/// is noted, so a window with none reads `-`.
pub(crate) fn take(n: usize) -> (Vec<(u64, u64)>, u64) {
    take_in(&TALLY, n)
}

/// Whether the draws of the window are counted by program
/// (`VICTORY_DRAWS_BY_PROGRAM=1`).
pub(crate) fn draws_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("VICTORY_DRAWS_BY_PROGRAM");
        if on {
            tracing::info!(
                "VICTORY_DRAWS_BY_PROGRAM=1: the frame line counts the window's draws by the program \
                 that ran, largest first"
            );
        }
        on
    })
}

/// One graphics draw of the program the title names `program`, its pixel
/// program where the pipeline has one: the number that says whether a program
/// draws at all, which no line of the frame's says today
/// (`VICTORY_DRAWS_BY_PROGRAM`).
pub(crate) fn note_draw(program: &str) {
    note_in(&DRAWS, draws_on(), program);
}

/// The window's draws by program, largest first, for the frame line.
pub(crate) fn draws_line(n: usize) -> ByProgram {
    let (top, dropped) = take_in(&DRAWS, n);
    ByProgram(top, dropped, 0)
}

fn note_in(slot: &'static Mutex<Option<Tally>>, enabled: bool, program: &str) {
    if !enabled {
        return;
    }
    let Ok(program) = u64::from_str_radix(program, 16) else { return };
    slot.lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(|| Tally::new(KEPT))
        .note(program);
}

fn take_in(slot: &'static Mutex<Option<Tally>>, n: usize) -> (Vec<(u64, u64)>, u64) {
    match slot.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        Some(tally) => tally.ranked(n),
        None => (Vec::new(), 0),
    }
}

/// [`take`] for the frame line: `program:draws` from the largest, or `-`, and
/// the window's `unbounded` heap reads when it counted any.
pub(crate) struct ByProgram(Vec<(u64, u64)>, u64, u64);

impl std::fmt::Debug for ByProgram {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0.is_empty() && self.1 == 0 && self.2 == 0 {
            return f.write_str("-");
        }
        for (i, (program, draws)) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str(" ")?;
            }
            write!(f, "{program:016x}:{draws}")?;
        }
        if self.1 > 0 {
            if !self.0.is_empty() {
                f.write_str(" ")?;
            }
            write!(f, "dropped:{}", self.1)?;
        }
        if self.2 > 0 {
            if !self.0.is_empty() || self.1 > 0 {
                f.write_str(" ")?;
            }
            write!(f, "unbounded:{}", self.2)?;
        }
        Ok(())
    }
}

/// The window's tally for the frame line, at most `n` programs.
pub(crate) fn by_program_line(n: usize) -> ByProgram {
    let (top, dropped) = take(n);
    ByProgram(top, dropped, take_unbounded())
}

/// How many lines [`dump`] prints for one program in a run.
pub(crate) const DUMP_LINES: usize = 20;

/// The programs `VICTORY_STANDIN_DUMP` names, empty when it names none.
fn dump_set() -> &'static [u64] {
    static SET: OnceLock<Vec<u64>> = OnceLock::new();
    SET.get_or_init(|| {
        let named = std::env::var("VICTORY_STANDIN_DUMP").unwrap_or_default();
        let set: Vec<u64> = named
            .split(',')
            .filter_map(|h| u64::from_str_radix(h.trim(), 16).ok())
            .collect();
        if !set.is_empty() {
            tracing::info!(
                programs = ?set.iter().map(|p| format!("{p:016x}")).collect::<Vec<_>>(),
                lines = DUMP_LINES,
                "VICTORY_STANDIN_DUMP: the first draws of these programs print every descriptor of \
                 the tables their stages read"
            );
        }
        set
    })
}

/// Whether the dump names the program the title calls `program`.
pub(crate) fn dumping(program: &str) -> bool {
    let set = dump_set();
    !set.is_empty()
        && u64::from_str_radix(program, 16).is_ok_and(|program| set.contains(&program))
}

/// How many lines each dump-named program has printed so far this run.
static DUMPED: Mutex<Vec<(u64, usize)>> = Mutex::new(Vec::new());

/// One descriptor a program reads, as [`dump`] prints it.
#[derive(Debug, Default)]
pub(crate) struct DumpRead {
    /// The register of the first descriptor read, with its space: `t13`,
    /// `u5`, `b0`.
    pub(crate) register: String,
    /// The root parameter it comes from, the table word, and the descriptor's
    /// index in the heap that word addresses.
    pub(crate) slot: u8,
    pub(crate) word: u32,
    pub(crate) index: u32,
    /// The kind of the view: `Srv`, `Uav`, `Cbv`.
    pub(crate) kind: &'static str,
    /// Whether the slot holds a stand-in, and whether the draw's own make
    /// repairs it.
    pub(crate) stand_in: bool,
    pub(crate) repaired: bool,
    /// What its record names and the size of its copy when there is one.
    pub(crate) picture: String,
}

impl DumpRead {
    /// The read `u` names, as the dump prints it: the draw bound the table at
    /// `u.slot`, its word `u.table_offset_dwords` is descriptor `index` of the
    /// heap that word addresses, and the slot holds a stand-in or not (and the
    /// draw's own make repairs it or not).
    pub(crate) fn of(u: &UsedResource, index: u32, stand_in: bool, repaired: bool, picture: String) -> Self {
        Self {
            register: format!("{}{}", register_space(u.kind), u.lower_bound),
            slot: u.slot,
            word: u.table_offset_dwords,
            index,
            kind: view_kind(u.kind),
            stand_in,
            repaired,
            picture,
        }
    }
}

/// The register a read of `kind` is in: `t` for a shader resource, `u` for an
/// unordered one, `b` for a constant buffer.
pub(crate) fn register_space(kind: ResourceType) -> char {
    match kind {
        ResourceType::Srv => 't',
        ResourceType::Uav => 'u',
        ResourceType::Cbv => 'b',
        _ => '?',
    }
}

/// The view's kind, as the dump names it.
pub(crate) fn view_kind(kind: ResourceType) -> &'static str {
    match kind {
        ResourceType::Srv => "Srv",
        ResourceType::Uav => "Uav",
        ResourceType::Cbv => "Cbv",
        ResourceType::Sampler => "Sampler",
        ResourceType::Other(_) => "Other",
    }
}

impl std::fmt::Display for DumpRead {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} s{} w{} i{} {} standin={} repaired={} {}",
            self.register,
            self.slot,
            self.word,
            self.index,
            self.kind,
            if self.stand_in { "yes" } else { "no" },
            if self.repaired { "yes" } else { "no" },
            self.picture,
        )
    }
}

/// The reads of one stage of one draw, as `[a; b]`.
fn reads_line(reads: &[DumpRead]) -> String {
    let mut out = String::from("[");
    for (i, read) in reads.iter().enumerate() {
        if i > 0 {
            out.push_str("; ");
        }
        out.push_str(&read.to_string());
    }
    out.push(']');
    out
}

/// Prints one stage's reads of a dump-named program's draw, until the
/// program's [`DUMP_LINES`] are spent: the first draws of a run are what says
/// whether a program's own inputs are the stand-ins it is blamed for.
pub(crate) fn dump(program: &str, stage: &str, shader: &str, reads: &[DumpRead]) {
    if reads.is_empty() {
        return;
    }
    let Ok(key) = u64::from_str_radix(program, 16) else { return };
    let mut dumped = DUMPED.lock().unwrap_or_else(|e| e.into_inner());
    let at = match dumped.iter().position(|(p, _)| *p == key) {
        Some(at) => at,
        None => {
            dumped.push((key, 0));
            dumped.len() - 1
        }
    };
    if dumped[at].1 >= DUMP_LINES {
        return;
    }
    dumped[at].1 += 1;
    tracing::info!(program, stage, shader, reads = %reads_line(reads), "metal stand-in dump");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_is_counted_once_per_note_and_ranked_by_count() {
        let mut t = Tally::new(KEPT);
        for _ in 0..3 {
            t.note(0xa);
        }
        t.note(0xb);
        let (top, dropped) = t.ranked(8);
        assert_eq!(top, vec![(0xa, 3), (0xb, 1)], "largest first");
        assert_eq!(dropped, 0);
    }

    #[test]
    fn a_tie_is_broken_by_hash_so_one_run_reads_the_same_line_twice() {
        let mut t = Tally::new(KEPT);
        t.note(0x20);
        t.note(0x10);
        let (top, _) = t.ranked(8);
        assert_eq!(top, vec![(0x10, 1), (0x20, 1)], "equal counts, lower hash first");
    }

    #[test]
    fn only_the_top_n_are_named() {
        let mut t = Tally::new(KEPT);
        for program in 0..5u64 {
            t.note(program);
        }
        let (top, _) = t.ranked(2);
        assert_eq!(top, vec![(0, 1), (1, 1)], "two of five");
    }

    #[test]
    fn a_program_past_the_kept_count_is_dropped_not_lost() {
        let mut t = Tally::new(2);
        t.note(1);
        t.note(2);
        t.note(3);
        t.note(3);
        t.note(1);
        let (top, dropped) = t.ranked(8);
        assert_eq!(top, vec![(1, 2), (2, 1)], "a counted program still counts");
        assert_eq!(dropped, 2, "the program new to a full tally is only counted");
    }

    #[test]
    fn a_window_takes_its_counts_and_the_next_one_starts_empty() {
        let mut t = Tally::new(KEPT);
        t.note(0xa);
        assert_eq!(t.ranked(4), (vec![(0xa, 1)], 0));
        assert_eq!(t.ranked(4), (Vec::new(), 0), "one window's counts, not the run's");
        t.note(0xa);
        assert_eq!(t.ranked(4), (vec![(0xa, 1)], 0));
    }

    #[test]
    fn the_two_tallies_are_apart() {
        static ONE: Mutex<Option<Tally>> = Mutex::new(None);
        static TWO: Mutex<Option<Tally>> = Mutex::new(None);
        note_in(&ONE, true, "a");
        note_in(&TWO, true, "b");
        note_in(&TWO, true, "b");
        assert_eq!(take_in(&ONE, 4), (vec![(0xa, 1)], 0), "a draw is not a stand-in");
        assert_eq!(take_in(&TWO, 4), (vec![(0xb, 2)], 0));
    }

    #[test]
    fn a_tally_with_its_switch_off_counts_nothing() {
        static OFF: Mutex<Option<Tally>> = Mutex::new(None);
        note_in(&OFF, false, "a");
        assert_eq!(take_in(&OFF, 4), (Vec::new(), 0));
    }

    #[test]
    fn the_line_names_the_programs_or_says_none() {
        assert_eq!(format!("{:?}", ByProgram(Vec::new(), 0, 0)), "-");
        assert_eq!(
            format!("{:?}", ByProgram(vec![(0xa, 3), (0xb, 1)], 0, 0)),
            "000000000000000a:3 000000000000000b:1"
        );
        assert_eq!(
            format!("{:?}", ByProgram(vec![(0xa, 3)], 7, 0)),
            "000000000000000a:3 dropped:7"
        );
        assert_eq!(format!("{:?}", ByProgram(Vec::new(), 7, 0)), "dropped:7");
    }

    /// A read as the converter lists it: kind, root, table word, register.
    fn used(kind: ResourceType, root: RootType, word: u32, register: u32) -> UsedResource {
        UsedResource {
            kind,
            root,
            table_offset_dwords: word,
            lower_bound: register,
            stride: 0,
            dwords: 8,
            user_data: 8,
            slot: 0,
        }
    }

    #[test]
    fn a_read_of_a_table_names_the_descriptor_its_word_addresses() {
        // t71 of the hair's pixel program: table word 168, descriptor 21.
        let read = used(ResourceType::Srv, RootType::Table, 168, 71);
        assert_eq!(read_of(&read), Read::Descriptor { slot: 0, word: 168 });
        // A root constant is not a descriptor a table holds.
        assert_eq!(
            read_of(&used(ResourceType::Cbv, RootType::Constants, 0, 500)),
            Read::NotADescriptor
        );
        // Nor is a root view, which no table mirrors.
        assert_eq!(
            read_of(&used(ResourceType::Srv, RootType::Descriptor, 0, 4)),
            Read::NotADescriptor
        );
    }

    #[test]
    fn a_sampler_is_not_counted_even_at_a_table_word() {
        // Samplers live in their own heap: the view heap's slot at this word
        // is another program's texture, so a stand-in there is not this
        // program's read.
        assert_eq!(
            read_of(&used(ResourceType::Sampler, RootType::Table, 8, 3)),
            Read::NotADescriptor
        );
        assert_eq!(
            read_of(&used(ResourceType::Sampler, RootType::ImmediateSampler, 0, 0)),
            Read::NotADescriptor
        );
    }

    #[test]
    fn a_heap_read_is_unbounded_not_a_descriptor() {
        // Bindless: the program picks the descriptor as it runs.
        assert_eq!(
            read_of(&used(ResourceType::Srv, RootType::ResourceHeap, 0, 0)),
            Read::Unbounded { slot: 0 }
        );
        assert_eq!(
            read_of(&used(ResourceType::Sampler, RootType::SamplerHeap, 0, 0)),
            Read::NotADescriptor,
            "a sampler heap read is not content"
        );
    }

    #[test]
    fn the_line_says_how_much_of_the_sampling_cannot_be_attributed() {
        assert_eq!(format!("{:?}", ByProgram(vec![(0xa, 3)], 0, 12)), "000000000000000a:3 unbounded:12");
        assert_eq!(format!("{:?}", ByProgram(Vec::new(), 0, 12)), "unbounded:12");
        assert_eq!(
            format!("{:?}", ByProgram(vec![(0xa, 3)], 7, 12)),
            "000000000000000a:3 dropped:7 unbounded:12"
        );
    }

    #[test]
    fn asking_for_the_kept_count_names_every_program_the_tally_keeps() {
        let mut t = Tally::new(KEPT);
        for program in 0..KEPT as u64 {
            t.note(program);
        }
        let (top, dropped) = t.ranked(KEPT);
        assert_eq!(top.len(), KEPT, "the line names every program the tally keeps");
        assert_eq!(dropped, 0);
    }

    #[test]
    fn a_stand_in_by_design_is_not_content_missing() {
        // A slot holding its content is neither kind of stand-in.
        assert_eq!(stand_in_of(false, false), StandInKind::NotAStandIn);
        // A texture whose copy was not made, or a typed buffer view whose
        // texture buffer could not be made: content missing.
        assert_eq!(stand_in_of(true, false), StandInKind::Missing);
        // A raw or structured buffer view's stand-in texture buffer, which the
        // shader never reads as a texture: by design, counted apart.
        assert_eq!(stand_in_of(true, true), StandInKind::BufferByDesign);
        // Nothing is by design unless it holds a stand-in at all (a slot whose
        // view is a buffer keeps the mark across a clear, say).
        assert_eq!(stand_in_of(false, true), StandInKind::NotAStandIn);
    }

    #[test]
    fn a_dump_names_the_register_the_word_the_index_and_what_stands_there() {
        let reads = [
            DumpRead {
                register: "t13".into(),
                slot: 0,
                word: 104,
                index: 13,
                kind: "Srv",
                stand_in: true,
                repaired: false,
                picture: "2048B".into(),
            },
            DumpRead {
                register: "t71".into(),
                slot: 0,
                word: 168,
                index: 21,
                kind: "Srv",
                stand_in: false,
                repaired: false,
                picture: "96x96 m7 f70".into(),
            },
        ];
        assert_eq!(
            reads_line(&reads),
            "[t13 s0 w104 i13 Srv standin=yes repaired=no 2048B; \
             t71 s0 w168 i21 Srv standin=no repaired=no 96x96 m7 f70]"
        );
    }

    #[test]
    fn a_dump_of_no_reads_prints_nothing() {
        assert_eq!(reads_line(&[]), "[]");
        // And the budget is untouched by it, so a program's first draw still
        // prints.
        dump("00000000000000d1", "pixel", "00000000000000d1", &[]);
        assert_eq!(printed(0xd1), 0);
    }

    /// How many lines program `program` has printed.
    fn printed(program: u64) -> usize {
        DUMPED
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|(p, _)| *p == program)
            .map_or(0, |&(_, n)| n)
    }

    #[test]
    fn a_program_prints_its_lines_and_no_more_and_each_program_has_its_own() {
        let one = [DumpRead { register: "t0".into(), ..DumpRead::default() }];
        for _ in 0..DUMP_LINES + 3 {
            dump("00000000000000d2", "pixel", "00000000000000d2", &one);
        }
        assert_eq!(printed(0xd2), DUMP_LINES, "a run's lines for one program");
        dump("00000000000000d3", "vertex", "00000000000000d3", &one);
        assert_eq!(printed(0xd3), 1, "another program still prints");
    }
}
