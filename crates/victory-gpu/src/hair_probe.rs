//! mac: whether the strand hair was drawn this window, and whether the strand
//! data it draws from was there (`VICTORY_HAIR_PROBE=1`, off by default).
//!
//! The same build gives a character full hair in one run and buzzed hair in
//! its exact repeat (`wave21-a` against `wave24-a`), so it is a race and not a
//! setting. Everything before the draw has been ruled out on this path:
//! missing textures and stand-ins (`~/MIXVI-runs/standin3`), `HAIR_FIX`,
//! failed larp reads, the larp pager, 64-bit atomic drops and the BVH
//! (`~/MIXVI-runs/hair7`). What no run has said is whether the strand draws
//! themselves differ between the two outcomes, because nothing in the log
//! names them: the frame line counts slots and programs, never the hair's own
//! draws or the bytes they read.
//!
//! So this is one line a window, and it answers the question in one run. A
//! draw's programs are the hair's when any of its stages is [`PIXEL`]
//! (`PS_HairStrandVBuffer_8e7634e5`) or [`VERTEX`]
//! (`VS_HairStrandGeometry_8e7634e5`); a dispatch's when its program is
//! [`VIS`] (`CS_VisHair_969c6f85`) or one `VICTORY_HAIR_SOLVE` names
//! (`CS_SolvePerVertConstraint`, whose hash this build does not know — the
//! line's `cs=` names the window's compute programs by dispatch count, so the
//! run before the one that sets the switch says what to set it to).
//!
//! The strand buffers are the three the vertex, pixel and compute programs
//! read by address: `t73` (the title's own buffer), `t72` (16896 B) and `t71`
//! (54432 B). A title buffer is wrapped in place — the GPU reads the title's
//! own pages, no copy (`metal::memory`) — so the bytes the GPU is about to
//! read are readable here at encode time, and a fingerprint of them is a
//! fingerprint of what the draw draws from. [`Print`] is that fingerprint: a
//! hash of the first and a few evenly spaced 4 KiB pieces ([`pieces`]),
//! whether every sampled byte is zero, and the percent of bytes that differ
//! from the observation before it (the draw before, i.e. the frame before).
//!
//! **Reading the line.** Take the buzzed run and the full one and compare
//! their lines for a window in which the hair differs:
//!
//! - `draws=` smaller in the buzzed run, or `0` there, with `verts=`/`inst=`
//!   the same story: the title asked for less hair. The fault is upstream of
//!   the draw (the title's own culling, its strand stream) and no change to
//!   the draw can fix it.
//! - `t71=`/`t72=`/`t73=` with `zero=1`, or a hash unlike the full run's,
//!   while `draws=` and `verts=` agree: the draw ran with no strand data (or
//!   other strand data). The fault is in what the title put in that memory or
//!   in this port's view of it — which the copy-free wrap is what makes
//!   readable at all.
//! - `changed%` at `0` with `x` large (the buffer never moves while the draws
//!   go on): the strand data is frozen, so the pass that fills it is not
//!   running or is writing elsewhere. `solve=` says whether it ran.
//! - every field the same in both runs: the draw and its data are the same,
//!   so the fault is after the draw — [`VIS`]'s output (`u10`, 1066x600
//!   f103) or what reads it. That is where to look next, narrowed down with
//!   no video watched.
//!
//! `indirect=` counts the hair draws issued from a record table, whose record
//! counts are in `verts=`/`inst=` too (a record table is CPU memory like any
//! other); `unread=` appears when there were more records than this reads at
//! once, the only part of a draw's arguments the line does not see.
//!
//! The rules are plain std, so their tests run everywhere.

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::Mutex;
use std::sync::OnceLock;

/// `PS_HairStrandVBuffer_8e7634e5`: the hair's pixel program.
pub(crate) const PIXEL: u64 = 0x2d0c_ace6_5bc0_5bb2;
/// `VS_HairStrandGeometry_8e7634e5`: the stage that reads the strand data.
pub(crate) const VERTEX: u64 = 0x1df9_1ec8_1a67_8fd0;
/// `CS_VisHair_969c6f85`: the pass that writes u10 from those bytes.
pub(crate) const VIS: u64 = 0xb6df_66af_105d_8b2d;

/// The strand buffers, by the register the programs read them at and the name
/// the line prints them under.
pub(crate) const STRAND: [(u32, &str); 3] = [(71, "t71"), (72, "t72"), (73, "t73")];

/// Bytes one sampled piece of a strand buffer is: four pieces a buffer is
/// 16 KiB a fingerprint, small beside what the draw itself does.
pub(crate) const PIECE: usize = 4096;

/// Pieces one fingerprint samples.
pub(crate) const PIECES: usize = 4;

/// Compute programs the line names, largest first.
pub(crate) const CS_NAMED: usize = 6;

/// Compute programs the window keeps, so that the largest of them are still
/// there to name when a frame has dispatched dozens.
pub(crate) const CS_KEPT: usize = 24;

/// Records of one indirect call this reads the counts of. A hair draw is one
/// record or a few; a table past this is counted apart in `unread=` instead of
/// walked, so a table of thousands cannot cost a frame its time.
pub(crate) const RECORDS: u32 = 64;

/// Whether the probe is on (`VICTORY_HAIR_PROBE=1`).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("VICTORY_HAIR_PROBE");
        if on {
            tracing::info!(
                "VICTORY_HAIR_PROBE=1: each 5 s line counts the hair's strand draws and \
                 dispatches and fingerprints the strand buffers t71/t72/t73 at encode time"
            );
        }
        on
    })
}

/// The programs `VICTORY_HAIR_SOLVE` names as the strand solver, empty when it
/// names none (`CS_SolvePerVertConstraint`'s hash is not in this build).
fn solve_set() -> &'static [u64] {
    static SET: OnceLock<Vec<u64>> = OnceLock::new();
    SET.get_or_init(|| {
        let named = std::env::var("VICTORY_HAIR_SOLVE").unwrap_or_default();
        let set: Vec<u64> = named
            .split(',')
            .filter_map(|h| u64::from_str_radix(h.trim(), 16).ok())
            .collect();
        if !set.is_empty() {
            tracing::info!(
                programs = ?set.iter().map(|p| format!("{p:016x}")).collect::<Vec<_>>(),
                "VICTORY_HAIR_SOLVE: the probe counts these programs' dispatches as the strand \
                 solver's"
            );
        }
        set
    })
}

/// The program `hash` names, when the title names one.
pub(crate) fn program(hash: &str) -> Option<u64> {
    u64::from_str_radix(hash.trim(), 16).ok()
}

/// Whether a program is one of the two that draw the strands.
pub(crate) fn draws_hair(hash: &str) -> bool {
    program(hash).is_some_and(|p| p == PIXEL || p == VERTEX)
}

/// `MTLCompareFunctionAlways`: a depth test every pixel passes.
pub(crate) const COMPARE_ALWAYS: u64 = 7;

/// `VICTORY_HAIR_DEPTH_ALWAYS=1`, off by default: the strand hair's pixel
/// program tests depth Always instead of the compare the title's pipeline set,
/// with the depth write left as the title set it. A depth reject then shows up
/// as hair that comes back, which is what says whether the missing strands are
/// lost at the depth test - the draws run with `compare=6` (Metal's
/// `GreaterEqual`, reversed Z) and the write on, so a stale or half-res depth
/// attachment would reject them silently.
///
/// The test is only the pixel program's: a pipeline whose pixel stage is
/// another program keeps the title's compare, and so does every compute
/// pipeline (`depth_always_compare`).
pub(crate) fn depth_always() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("VICTORY_HAIR_DEPTH_ALWAYS");
        if on {
            tracing::info!(
                "VICTORY_HAIR_DEPTH_ALWAYS=1: a pipeline whose pixel program is \
                 {PIXEL:016x} (the strand hair's) tests depth Always, with its write as the \
                 title set it"
            );
        }
        on
    })
}

/// `VICTORY_HAIR_NO_CULL=1`, off by default: the strand hair's pixel program
/// is translated without its own kills. The program narrows the live mask
/// twice - the object record's 2x2 dither nibble, then a stochastic alpha
/// test against `t13[0x5f0]` - and each narrowing is a `discard` in the
/// translation, so a run with this on says whether those kills are what leaves
/// the hair's visibility buffer almost empty. The pixels it would have killed
/// write the keys they computed, so a texel count under the switch is an upper
/// bound of what the two gates were taking out, not a picture.
pub(crate) fn no_cull() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("VICTORY_HAIR_NO_CULL");
        if on {
            tracing::info!(
                "VICTORY_HAIR_NO_CULL=1: the pixel program {PIXEL:016x} is translated without the \
                 discards its own mask narrowing makes; no other program changes"
            );
        }
        on
    })
}

/// Whether the program named `hash` is translated without those kills: with
/// the switch, and the strand hair's pixel program only.
pub(crate) fn no_cull_for(hash: &str, on: bool) -> bool {
    on && program(hash) == Some(PIXEL)
}

/// `VICTORY_HAIR_WIDTH_SCALE=<k>`, off by default: the strand hair's *vertex*
/// program is translated with its ribbon width multiplied by `k`.
///
/// The vertex program composes the width it offsets a ribbon by out of a half
/// float in the draw's own root constants (bits 16-31 of the third), `1/256` and
/// the segment's length, clamped to `[1e-6, 0.01]` world units (`crate::vishair`'s
/// `strand_widths=` line measures what those numbers are in a run). At the distances a third-person
/// close-up shows a head, `0.01` world units is a fraction of a pixel, so a
/// port that fed the program a smaller width than the console did would draw
/// ribbons narrower than one sample - which is what a buzzed head with only
/// the scalp visible looks like. With this at `4` the width is up to four
/// times what the program computes and the ribbons up to four times as wide:
/// if the hair comes back full, the width the program works with is what
/// covers nothing, and the next question is where that width comes from.
///
/// The scale is the translation's (`victory_shader::emit::Options`'
/// `strand_width_scale`, whose bits the shader cache keys on), so it reaches
/// the one program named here and no other, and it is exact up to the
/// literals' rounding.
pub(crate) fn width_scale() -> Option<f32> {
    static K: OnceLock<Option<f32>> = OnceLock::new();
    *K.get_or_init(|| {
        let set = std::env::var("VICTORY_HAIR_WIDTH_SCALE").ok();
        let k = set.as_deref().and_then(|v| v.trim().parse::<f32>().ok());
        let k = k.filter(|k| *k > 0.0 && k.is_finite());
        match (set.as_deref(), k) {
            (Some(v), None) => tracing::warn!(
                "VICTORY_HAIR_WIDTH_SCALE={v}: not a positive number; the strand hair's \
                 vertex program is translated as the console's"
            ),
            (Some(_), Some(k)) => tracing::info!(
                "VICTORY_HAIR_WIDTH_SCALE={k}: the vertex program {VERTEX:016x} is translated \
                 with its ribbon width {k} times what the program computes, after its own \
                 clamp; no other program changes"
            ),
            (None, _) => {}
        }
        k
    })
}

/// The scale the program named `hash` is translated with, as the bits
/// `Options::strand_width_scale` carries them: `scale`'s, for the strand
/// hair's vertex program only.
pub(crate) fn width_scale_for(hash: &str, scale: Option<f32>) -> Option<u32> {
    scale
        .filter(|_| program(hash) == Some(VERTEX))
        .map(f32::to_bits)
}

/// The compare a pipeline whose pixel stage is `pixel` is made with: the
/// title's `compare`, or Always for the strand hair's pixel program while
/// `VICTORY_HAIR_DEPTH_ALWAYS` is on. `None` when the title's compare stands,
/// which is every other program, every run without the switch, and a pipeline
/// the title already made Always.
pub(crate) fn depth_always_compare(pixel: Option<&str>, compare: u64, always: bool) -> Option<u64> {
    let strand = pixel.and_then(program) == Some(PIXEL);
    (always && strand && compare != COMPARE_ALWAYS).then_some(COMPARE_ALWAYS)
}

/// Whether a program is the pass that turns the strand data into u10.
pub(crate) fn is_vis(hash: &str) -> bool {
    program(hash) == Some(VIS)
}

/// Where the sampled pieces of a `len`-byte buffer lie: the first, then evenly
/// spaced out to the last byte, so a long buffer's tail is in the sample as
/// well as its head.
pub(crate) fn pieces(len: u64) -> Vec<(u64, usize)> {
    if len == 0 {
        return Vec::new();
    }
    if len <= PIECE as u64 {
        return vec![(0, len as usize)];
    }
    let last = len - PIECE as u64;
    (0..PIECES as u64)
        .map(|i| (last * i / (PIECES as u64 - 1), PIECE))
        .collect()
}

/// A cheap fingerprint of `bytes`: FNV-1a, a few instructions a byte, over a
/// sample that covers the buffer's head and tail.
pub(crate) fn hash(bytes: &[u8]) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for &b in bytes {
        h = (h ^ u32::from(b)).wrapping_mul(0x0100_0193);
    }
    h
}

/// What one observation of a strand buffer says: the hash of its sampled
/// bytes, whether every one of them is zero, and the percent of them that
/// differ from the observation before (`None` when there is none to compare
/// against: the run's first, or a buffer whose length changed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Print {
    pub(crate) hash: u32,
    pub(crate) zero: bool,
    pub(crate) changed: Option<u32>,
}

/// What `now` says, against `before`'s sampled bytes.
pub(crate) fn observe(now: &[u8], before: Option<&[u8]>) -> Print {
    let zero = !now.is_empty() && now.iter().all(|&b| b == 0);
    let changed = before
        .filter(|before| before.len() == now.len() && !before.is_empty())
        .map(|before| {
            let diff = now.iter().zip(before).filter(|(a, b)| a != b).count();
            // A buffer whose bytes moved at all has changed: 0% is kept for a
            // buffer frozen, which is the reading worth trusting.
            if diff == 0 { 0 } else { ((diff * 100) / now.len()).max(1) as u32 }
        });
    Print { hash: hash(now), zero, changed }
}

impl std::fmt::Display for Print {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:08x}/{}/", self.hash, u8::from(self.zero))?;
        match self.changed {
            Some(changed) => write!(f, "{changed}%"),
            None => f.write_str("-"),
        }
    }
}

/// The run's state: the window's counts, and each strand buffer as it was last
/// seen.
#[derive(Debug, Default)]
pub(crate) struct State {
    window: Window,
    /// The sampled bytes of each strand buffer as the last observation saw
    /// them: what the next one's `changed%` is against. Kept across a window,
    /// so a buffer frozen for the run reads `0%` from the first line.
    prev: [Option<Vec<u8>>; 3],
    /// The window's last observation of each, and how many it made.
    last: [Option<Print>; 3],
    observations: [u64; 3],
}

/// One window's counts, cleared by [`State::take`].
#[derive(Debug, Default)]
struct Window {
    draws: u64,
    verts: u64,
    instances: u64,
    /// Hair draws issued from a record table, whose records were read.
    indirect: u64,
    /// Records past what one call reads, which are in no count here.
    unread: u64,
    vis: u64,
    solve: u64,
    cs: Vec<(u64, u64)>,
}

impl Window {
    fn note_cs(&mut self, program: u64) {
        if let Some((_, n)) = self.cs.iter_mut().find(|(p, _)| *p == program) {
            *n += 1;
        } else if self.cs.len() < CS_KEPT {
            self.cs.push((program, 1));
        }
    }
}

impl State {
    /// One graphics draw: whether any of its stages is the hair's, and what it
    /// asked for. An indexed draw asks for indices, and its count is in
    /// `verts=` all the same: the field that says whether a draw asked for
    /// nothing is the same either way.
    pub(crate) fn note_draw(&mut self, hair: bool, vertices: u64, instances: u64) {
        if !hair {
            return;
        }
        self.window.draws += 1;
        self.window.verts += vertices;
        self.window.instances += instances;
    }

    /// One hair draw issued from a record table: what the records it read
    /// asked for, and how many were past what one call reads.
    pub(crate) fn note_records(&mut self, vertices: u64, instances: u64, unread: u32) {
        self.window.draws += 1;
        self.window.indirect += 1;
        self.window.verts += vertices;
        self.window.instances += instances;
        self.window.unread += u64::from(unread);
    }

    /// One compute dispatch, by its stage's program, and the programs
    /// `VICTORY_HAIR_SOLVE` names as the strand solver's.
    pub(crate) fn note_dispatch(&mut self, hash: &str, solver: &[u64]) {
        if is_vis(hash) {
            self.window.vis += 1;
        }
        if program(hash).is_some_and(|p| solver.contains(&p)) {
            self.window.solve += 1;
        }
        if let Some(program) = program(hash) {
            self.window.note_cs(program);
        }
    }

    /// One observation of the strand buffer at [`STRAND`]'s index `index`.
    pub(crate) fn note_sample(&mut self, index: usize, now: &[u8]) {
        let print = observe(now, self.prev[index].as_deref());
        self.last[index] = Some(print);
        self.observations[index] += 1;
        self.prev[index] = Some(now.to_vec());
    }

    /// This window's line, and the next window's counts. `solver_named` is
    /// whether `VICTORY_HAIR_SOLVE` names a program at all: `solve=` reads `-`
    /// rather than `0` when it does not, so an unset switch cannot be mistaken
    /// for a solver that never ran.
    pub(crate) fn take(&mut self, frame: u64, solver_named: bool) -> Line {
        let window = std::mem::take(&mut self.window);
        let observations = std::mem::take(&mut self.observations);
        let last = std::mem::take(&mut self.last);
        let strands: [Field; STRAND.len()] =
            std::array::from_fn(|i| Field { print: last[i], observations: observations[i] });
        let mut cs = window.cs;
        cs.sort_unstable_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let unnamed = cs.len().saturating_sub(CS_NAMED);
        cs.truncate(CS_NAMED);
        Line {
            frame,
            draws: window.draws,
            verts: window.verts,
            instances: window.instances,
            indirect: window.indirect,
            unread: window.unread,
            vis: window.vis,
            solve: window.solve,
            solver_named,
            strands,
            cs,
            unnamed,
        }
    }
}

/// What a strand buffer's field on the line says: nothing, or its last
/// observation and how many the window made.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Field {
    print: Option<Print>,
    observations: u64,
}

impl std::fmt::Display for Field {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.print {
            None => f.write_str("-"),
            Some(print) => write!(f, "{print}x{}", self.observations),
        }
    }
}

/// One window's line (`VICTORY_HAIR_PROBE`).
#[derive(Debug)]
pub(crate) struct Line {
    pub(crate) frame: u64,
    pub(crate) draws: u64,
    pub(crate) verts: u64,
    pub(crate) instances: u64,
    pub(crate) indirect: u64,
    pub(crate) unread: u64,
    pub(crate) vis: u64,
    /// The window's dispatches of the programs `VICTORY_HAIR_SOLVE` names.
    pub(crate) solve: u64,
    /// Whether that switch names any: `solve=` reads `-` rather than `0` when
    /// it does not, so an unset switch cannot read as a solver that never ran.
    pub(crate) solver_named: bool,
    pub(crate) strands: [Field; STRAND.len()],
    pub(crate) cs: Vec<(u64, u64)>,
    /// Compute programs the window kept and the line did not name.
    pub(crate) unnamed: usize,
}

impl std::fmt::Display for Line {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "frame={} draws={} verts={} inst={} indirect={} dispatches_vis={} ",
            self.frame, self.draws, self.verts, self.instances, self.indirect, self.vis
        )?;
        if self.solver_named {
            write!(f, "solve={}", self.solve)?;
        } else {
            f.write_str("solve=-")?;
        }
        if self.unread > 0 {
            write!(f, " unread={}", self.unread)?;
        }
        for (i, (_, name)) in STRAND.iter().enumerate() {
            write!(f, " {name}={}", self.strands[i])?;
        }
        f.write_str(" cs=")?;
        if self.cs.is_empty() {
            return f.write_str("-");
        }
        for (i, (program, count)) in self.cs.iter().enumerate() {
            if i > 0 {
                f.write_str(" ")?;
            }
            write!(f, "{program:016x}:{count}")?;
        }
        match self.unnamed {
            0 => Ok(()),
            unnamed => write!(f, " +{unnamed}"),
        }
    }
}

/// The run's state; made on the first note the probe sees.
static STATE: Mutex<Option<State>> = Mutex::new(None);

/// Runs `f` on the run's state, made if this is its first.
fn with_state<T>(f: impl FnOnce(&mut State) -> T) -> T {
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    f(state.get_or_insert_with(State::default))
}

/// One graphics draw, and what it asked for: `hair` is whether any of its
/// stages is one of the hair's, the stage scan being the caller's
/// (`crate::list::metal`'s `hair_draw`, which the vis-hair probe's counts come
/// from too).
pub(crate) fn note_draw_hair(hair: bool, vertices: u64, instances: u64) {
    if !on() {
        return;
    }
    with_state(|state| state.note_draw(hair, vertices, instances));
}

/// One compute dispatch, by its stage's program.
pub(crate) fn note_dispatch(hash: &str) {
    if !on() {
        return;
    }
    with_state(|state| state.note_dispatch(hash, solve_set()));
}

/// The sampled bytes `bytes` names, read out of title memory — the same pages
/// the GPU reads, since a title buffer is wrapped in place, no copy. `None`
/// when a page of the sample is not readable.
#[cfg(windows)]
fn sampled(bytes: *const u8, len: u64) -> Option<Vec<u8>> {
    use crate::host::read_into;
    if bytes.is_null() || len == 0 {
        return None;
    }
    let plan = pieces(len);
    let mut now = Vec::with_capacity(plan.iter().map(|&(_, n)| n).sum());
    for (offset, n) in plan {
        let at = (bytes as usize).checked_add(offset as usize)?;
        let mut piece = vec![0u8; n];
        if !read_into(at as *const u8, &mut piece) {
            return None;
        }
        now.extend_from_slice(&piece);
    }
    Some(now)
}

/// The strand buffer whose read is at `register`, as [`STRAND`]'s index.
fn strand_index(register: u32) -> Option<usize> {
    STRAND.iter().position(|(r, _)| *r == register)
}

/// One read of a strand buffer by a hair draw, at encode time: `register` is
/// the register the program named (`t71`, `t72`, `t73`), and `bytes`/`len` the
/// title memory that read names, as the CPU sees it.
#[cfg(windows)]
pub(crate) fn note_strand(register: u32, bytes: *const u8, len: u64) {
    if !on() {
        return;
    }
    let Some(index) = strand_index(register) else { return };
    let Some(now) = sampled(bytes, len) else { return };
    with_state(|state| state.note_sample(index, &now));
}

/// The records of one indirect hair draw, read out of title memory: the first
/// two dwords of each record (its count and its instances — D3D12's own
/// layout, which `crate::signature`'s strides are taken from), `stride` bytes
/// apart, up to [`RECORDS`] of them. `count` is where the call's count word
/// lies when it has one; a count past `max` or past the cap is counted apart
/// rather than guessed at.
#[cfg(windows)]
pub(crate) fn note_records(records: *const u8, stride: u32, max: u32, count: Option<*const u8>) {
    use crate::host::read_into;
    if !on() || records.is_null() || stride < 8 {
        return;
    }
    let asked = match count {
        None => max,
        Some(count) => {
            let mut word = [0u8; 4];
            if !read_into(count, &mut word) {
                return;
            }
            u32::from_le_bytes(word)
        }
    };
    let run = asked.min(max);
    let read = run.min(RECORDS);
    let (mut verts, mut instances, mut got) = (0u64, 0u64, 0u32);
    for i in 0..read {
        let Some(at) = (records as usize).checked_add(i as usize * stride as usize) else { break };
        let mut words = [0u8; 8];
        if !read_into(at as *const u8, &mut words) {
            break;
        }
        verts += u64::from(u32::from_le_bytes([words[0], words[1], words[2], words[3]]));
        instances += u64::from(u32::from_le_bytes([words[4], words[5], words[6], words[7]]));
        got += 1;
    }
    with_state(|state| state.note_records(verts, instances, run - got));
}

/// Prints the window's line and starts the next window's
/// (`VICTORY_HAIR_PROBE`), beside the frame line.
pub(crate) fn report(frame: u64) {
    if !on() {
        return;
    }
    let named = !solve_set().is_empty();
    let line = with_state(|state| state.take(frame, named));
    tracing::info!("hair probe {line}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_depth_switch_reaches_the_strand_hair_and_no_other_pipeline() {
        let hair = format!("{PIXEL:016x}");
        // On: the strand hair's own pixel program tests Always, and its write
        // is not this rule's to change.
        assert_eq!(depth_always_compare(Some(&hair), 6, true), Some(COMPARE_ALWAYS));
        // Every other program keeps the compare the title set: the vertex
        // stage of the same draw, another pixel program, and a pipeline with
        // no pixel stage at all (compute, or a vertex-only draw).
        for other in [format!("{VERTEX:016x}"), format!("{VIS:016x}"), "5d2c3a1f9e770b14".into()] {
            assert_eq!(depth_always_compare(Some(&other), 6, true), None, "{other}");
        }
        assert_eq!(depth_always_compare(None, 6, true), None, "no pixel stage");
        // Off: nothing is touched, the strand hair's included.
        assert_eq!(depth_always_compare(Some(&hair), 6, false), None, "off by default");
        // A compare the title already made Always is not a change to count.
        assert_eq!(depth_always_compare(Some(&hair), COMPARE_ALWAYS, true), None);
        // And the compare it replaces is the one the run printed for these
        // draws: Metal's GreaterEqual, 6, with the write on.
        assert_eq!(depth_always_compare(Some(&hair), 6, true), Some(7));
    }

    #[test]
    fn the_no_kill_switch_is_the_strand_hairs_pixel_program_only() {
        let hair = format!("{PIXEL:016x}");
        assert!(no_cull_for(&hair, true), "the program the kills are in");
        for other in [format!("{VERTEX:016x}"), format!("{VIS:016x}"), "5d2c3a1f9e770b14".into()] {
            assert!(!no_cull_for(&other, true), "{other}");
        }
        assert!(!no_cull_for(&hair, false), "off by default");
        assert!(!no_cull_for("", true), "an unnamed program");
    }

    #[test]
    fn the_width_scale_is_the_strand_hairs_vertex_program_only() {
        let hair = format!("{VERTEX:016x}");
        assert_eq!(width_scale_for(&hair, Some(4.0)), Some(4.0f32.to_bits()));
        // The pixel program draws the ribbons and does not size them, and no
        // other program of the title has a width to scale.
        for other in [
            format!("{PIXEL:016x}"),
            format!("{VIS:016x}"),
            "5d2c3a1f9e770b14".into(),
        ] {
            assert_eq!(width_scale_for(&other, Some(4.0)), None, "{other}");
        }
        assert_eq!(width_scale_for(&hair, None), None, "off by default");
        assert_eq!(width_scale_for("", Some(4.0)), None, "an unnamed program");
    }

    #[test]
    fn a_short_buffer_is_one_piece_and_a_long_one_covers_head_and_tail() {
        assert!(pieces(0).is_empty(), "nothing to read");
        assert_eq!(pieces(12), vec![(0, 12)], "all of a piece's worth");
        assert_eq!(pieces(PIECE as u64), vec![(0, PIECE)]);
        let plan = pieces(54432);
        assert_eq!(plan.len(), PIECES);
        assert_eq!(plan[0], (0, PIECE), "the first bytes");
        let last = plan[PIECES - 1];
        assert_eq!(last.0 + last.1 as u64, 54432, "the last byte is in the sample");
        assert!(plan.windows(2).all(|w| w[0].0 < w[1].0), "no two pieces are the same one");
    }

    #[test]
    fn the_same_bytes_hash_the_same_and_other_bytes_do_not() {
        assert_eq!(hash(&[1, 2, 3]), hash(&[1, 2, 3]));
        assert_ne!(hash(&[1, 2, 3]), hash(&[1, 2, 4]));
        assert_ne!(hash(&[0; 64]), hash(&[1; 64]), "content, not length");
        // Two pieces swapped: a sample that is a set of pieces would miss it,
        // a sample in order does not.
        let piece: Vec<u8> = (0..PIECE).map(|i| i as u8).collect();
        let mut one = piece.clone();
        one.extend_from_slice(&piece);
        let mut two = piece.clone();
        two.extend_from_slice(&piece);
        two[..PIECE].copy_from_slice(&vec![7u8; PIECE]);
        assert_ne!(hash(&one), hash(&two));
    }

    #[test]
    fn zeros_say_zero_and_a_filled_buffer_does_not() {
        assert!(observe(&[0; 32], None).zero);
        assert!(!observe(&[0, 1, 0], None).zero);
        // No bytes read is not content read as zeros.
        assert!(!observe(&[], None).zero);
    }

    #[test]
    fn changed_is_against_the_observation_before_and_zero_means_frozen() {
        assert_eq!(observe(&[0; 16], None).changed, None, "nothing to compare against yet");
        assert_eq!(observe(&[0; 16], Some(&[0; 16])).changed, Some(0), "frozen");
        assert_eq!(observe(&[1; 16], Some(&[0; 16])).changed, Some(100), "every byte");
        // One byte of a large sample is 0% by division, which would read as
        // frozen: a buffer that moved at all says so.
        let before = vec![0u8; PIECE];
        let mut now = before.clone();
        now[0] = 1;
        assert_eq!(observe(&now, Some(&before)).changed, Some(1));
        // A length change is not a comparison.
        assert_eq!(observe(&[0; 8], Some(&[0; 16])).changed, None);
    }

    #[test]
    fn a_print_says_the_hash_the_zero_flag_and_the_change() {
        assert_eq!(Print { hash: 0x1a2b_3c4d, zero: true, changed: None }.to_string(), "1a2b3c4d/1/-");
        assert_eq!(Print { hash: 4, zero: false, changed: Some(25) }.to_string(), "00000004/0/25%");
    }

    #[test]
    fn a_hair_draw_is_counted_with_what_it_asked_for_and_nothing_else_is() {
        let mut state = State::default();
        state.note_draw(true, 1000, 2);
        state.note_draw(false, 999, 9);
        state.note_draw(true, 24, 1);
        let line = state.take(7, false);
        assert_eq!((line.frame, line.draws, line.verts, line.instances), (7, 2, 1024, 3));
        assert_eq!(state.take(8, false).draws, 0, "one window's counts, not the run's");
    }

    #[test]
    fn the_hair_s_programs_are_the_two_that_draw_it_and_the_visibility_pass() {
        assert!(draws_hair("2d0cace65bc05bb2"), "the hair's pixel program");
        assert!(draws_hair("1df91ec81a678fd0"), "its vertex stage");
        assert!(!draws_hair("b6df66af105d8b2d"), "the visibility pass is a dispatch, not a draw");
        assert!(is_vis("b6df66af105d8b2d"));
        // A program the title does not name is not one of ours.
        assert!(!draws_hair("-"));
        assert!(!is_vis(""));
    }

    #[test]
    fn the_visibility_pass_and_the_solver_are_counted_apart() {
        let mut state = State::default();
        state.note_dispatch("b6df66af105d8b2d", &[]);
        state.note_dispatch("b6df66af105d8b2d", &[]);
        state.note_dispatch("c42a31951201f9a0", &[]);
        let line = state.take(1, false);
        assert_eq!(line.vis, 2);
        assert_eq!(line.solve, 0);
        assert!(!line.solver_named, "unset, so the line reads `solve=-` rather than `solve=0`");
        assert_eq!(line.cs, vec![(0xb6df66af105d8b2d, 2), (0xc42a31951201f9a0, 1)], "largest first");
        // Named, the solver's dispatches are counted, and the line says so
        // rather than reading `-` for a switch that is set.
        let mut state = State::default();
        let solver = [0xcafe_0000_0000_0001u64];
        state.note_dispatch("cafe000000000001", &solver);
        state.note_dispatch("b6df66af105d8b2d", &solver);
        let line = state.take(2, true);
        assert_eq!((line.solve, line.vis), (1, 1));
        assert!(line.to_string().contains(" solve=1 "), "{}", line);
    }

    #[test]
    fn a_frame_s_dozens_of_compute_programs_are_ranked_and_the_most_are_named() {
        let mut state = State::default();
        for program in 0..(CS_KEPT + 3) as u64 {
            state.note_dispatch(&format!("{program:016x}"), &[]);
        }
        let line = state.take(1, false);
        assert_eq!(line.cs.len(), CS_NAMED, "the line names the most, not all of them");
        assert_eq!(line.unnamed, CS_KEPT - CS_NAMED, "and says how many it did not");
        assert_eq!(line.cs[0].0, 0, "a tie is broken by hash, so one run reads the same line twice");
        assert!(line.to_string().ends_with(&format!(" +{}", CS_KEPT - CS_NAMED)));
    }

    #[test]
    fn a_strand_buffer_says_its_last_observation_how_many_and_whether_it_froze() {
        let mut state = State::default();
        assert_eq!(state.take(1, false).strands[0].to_string(), "-", "not read this window");
        state.note_sample(0, &[0; 64]);
        state.note_sample(0, &[0; 64]);
        let field = state.take(1, false).strands[0];
        assert_eq!(field.observations, 2, "both of the window's reads");
        let text = field.to_string();
        assert_eq!(text, format!("{:08x}/1/0%x2", hash(&[0; 64])));
        // The next window compares against the bytes the last one left, so a
        // buffer frozen for the run reads frozen from its first line.
        state.note_sample(0, &[0; 64]);
        assert_eq!(state.take(2, false).strands[0].to_string(), format!("{:08x}/1/0%x1", hash(&[0; 64])));
        // And one that moved says so.
        state.note_sample(0, &[1; 64]);
        let moved = state.take(3, false).strands[0].to_string();
        assert!(moved.ends_with("/0/100%x1"), "{moved}");
    }

    #[test]
    fn a_line_names_every_field_the_question_needs() {
        let mut state = State::default();
        state.note_draw(true, 768, 4);
        state.note_dispatch("b6df66af105d8b2d", &[]);
        state.note_sample(0, &[0; 32]);
        assert_eq!(
            state.take(2414, false).to_string(),
            format!(
                "frame=2414 draws=1 verts=768 inst=4 indirect=0 dispatches_vis=1 solve=- \
                 t71={:08x}/1/-x1 t72=- t73=- cs=b6df66af105d8b2d:1",
                hash(&[0; 32])
            )
        );
    }

    #[test]
    fn a_window_that_drew_no_hair_still_prints_its_line() {
        let text = State::default().take(9, false).to_string();
        assert!(text.starts_with("frame=9 draws=0 verts=0 inst=0 indirect=0 dispatches_vis=0 "), "{text}");
        assert!(text.ends_with("solve=- t71=- t72=- t73=- cs=-"), "{text}");
    }

    #[test]
    fn an_indirect_draw_is_a_draw_with_the_counts_its_records_hold() {
        let mut state = State::default();
        state.note_records(4096, 8, 0);
        let line = state.take(1, false);
        assert_eq!((line.draws, line.indirect, line.verts, line.instances), (1, 1, 4096, 8));
        assert_eq!(line.unread, 0);
        // Records past what one call reads are named, not guessed at.
        state.note_records(0, 0, 100);
        let line = state.take(2, false);
        assert_eq!(line.unread, 100);
        assert!(line.to_string().contains(" unread=100"));
        assert!(!state.take(3, false).to_string().contains(" unread="), "and only while there are some");
    }
}
