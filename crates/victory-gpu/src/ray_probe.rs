//! mac: `VICTORY_RAY_PROBE=1` (off by default): what the screen probes' ray
//! activation binds, once a 5 s window, so one run names the input that comes
//! to the pass as another picture.
//!
//! The defects this is for (ghost trails, charcoal smoke in corridors, a
//! blown frame, clouds inside rooms) all leave when the activation is skipped
//! (`VICTORY_RAY_SKIP=activate`), and the bounce light leaves with them. The
//! pass is `CS_ScreenProbes_ActivateRays` (`39f0e9aeb156a61c`), a console
//! **wave32** program whose translation is byte-identical under every halves
//! switch (`~/MIXVI-runs/probes/report.md`). Decoded, it **writes no texture
//! at all**: its five unordered views are buffers (the ray requests, the ray
//! bin lists and a counter), so it cannot put a wrong picture on screen
//! itself. What it can do is aim the rays wrongly, from what it *reads* —
//! fourteen textures, ten buffer views, two constant buffers and two
//! immediate samplers (`~/MIXVI-runs/rays/report.md` §2).
//!
//! Nothing on the drawing side says which of those is bound wrong, because
//! the port has four doors to a wrong picture and each is silent here:
//!
//! 1. the slot holds a 1x1 stand-in over zeros and the make the dispatch's
//!    own recording caused did not repair it (`slots_stood_in_sampled_stuck`,
//!    counted per program only by `VICTORY_STANDIN_BY_PROGRAM`);
//! 2. the slot kept the picture it showed before
//!    (`VICTORY_METAL_KEEP_STALE`; one event for this program in 540 s);
//! 3. the view resolved to a texture at its memory that another resource
//!    wrote — `TexKey` names an address and a shape, not an owner
//!    (`crate::alias_blame`), and a placed view of automatic layout takes the
//!    written title texture outright (`resource::written_twin`,
//!    `VICTORY_PLACED_TWIN`; ~600 a 5 s window, noted with no program on it);
//! 4. the view is in a format that does not hold the values the shader
//!    expects (an `R32UINT` copy of an `R9G9B9E5` texture read without its
//!    shared exponent).
//!
//! This line prints all four, per input, for the pass's own dispatch: the
//! register and table word the program reads, what the slot holds (a
//! stand-in, a kept picture, whether it is a placed view), the Metal texture
//! behind it (its object, console format, Metal format, size, mips and the
//! memory it copies), how many live textures share that memory and whether a
//! live render target's span covers it, and — for the buffers it writes — a
//! bounded scan of the memory for NaN and Inf words.
//!
//! It also prints the view's **record**, word for word (`record=`), because
//! that is where a title says which plane of a depth/stencil texture it reads:
//! `t213`/`t59` are console format 19 (`R32G8X24_TYPELESS`), Metal 260, whose
//! shader read is the depth plane, so the pass's `image_load dmask:0x2` reads a
//! constant 0 in G unless the record asks for the stencil plane — its
//! `PlaneSlice`, word 6 of a 2D view and word 8 of a 2D array one
//! (`crate::stencil_probe::plane_slice`), or a stencil format named outright
//! (22, 47). `plane=` says which of the two the record asks for, so a run reads
//! the title's own answer instead of a guess, and the bound `fmt=` beside it
//! says whether the port gave it that plane.
//!
//! A **buffer** slot needs the rest of that treatment and had none of it: its
//! record is four words and not ten, so `record=` used to print `-` for it and
//! every texture field of the line (`0x0 m0 f0 fmt=0/0`) is zero by
//! construction, which reads as a slot the port could not decode. `buf=` now
//! decodes the record's range (`off=`, `size=`, the element format, stride and
//! rawness), `view=` and `addr=` name what the port bound — a resource id and
//! the title address the view translates to, both `0` when it bound nothing —
//! and `null=yes` says the slot holds the port's null because the record names
//! no view at all. `standin=` cannot answer that last one for a buffer: a
//! buffer slot keeps no null of the kind it compares, so a buffer slot that
//! resolved and one the title never wrote both read `standin=no`.
//!
//! Plain std, so its rules' tests run everywhere. Off, nothing here is called
//! but the switch's own read.

use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// The title's name for the screen probes' ray activation
/// (`crate::ray_skip`'s `ACTIVATE`, the program this line is for).
pub(crate) const ACTIVATE_RAYS: &str = "39f0e9aeb156a61c";

/// Inputs one window keeps. The program reads 24 descriptors, so the cap only
/// bites if the title's own list grows; the rest are counted in `dropped`.
pub(crate) const KEPT_INPUTS: usize = 40;

/// Words a window's NaN scan reads of one buffer. The ray request list is
/// written every frame and is megabytes long; a quarter of a page of it says
/// whether the pass makes NaN or Inf at all, which is what the question is.
pub(crate) const SCAN_WORDS: usize = 1024;

/// Words of that scan the line prints as they are. A NaN count alone cannot
/// say what the words hold — a raw or integer record's words are not floats,
/// and `0xffff_ffff` reads as a NaN — so a reader needs four of them.
pub(crate) const HEAD_WORDS: usize = 4;

/// Whether the probe is on (`VICTORY_RAY_PROBE=1`).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("VICTORY_RAY_PROBE");
        if on {
            tracing::info!(
                program = ACTIVATE_RAYS,
                kept = KEPT_INPUTS,
                scan_words = SCAN_WORDS,
                "VICTORY_RAY_PROBE=1: each window prints the screen probes' ray activation's \
                 inputs and what the port bound for them"
            );
        }
        on
    })
}

/// Whether the program the title calls `hash` is the one the probe prints.
pub(crate) fn watched(hash: &str) -> bool {
    hash == ACTIVATE_RAYS
}

/// One input of the pass, as the window line prints it: the descriptor the
/// program reads and what the port put in the slot for it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Input {
    /// `t221`, `u50`, `b6`: the register of the first descriptor read.
    pub register: String,
    /// `Srv`, `Uav`, `Cbv`.
    pub kind: &'static str,
    /// The root parameter the table is bound at, its table word, and the
    /// descriptor's index in the heap that word addresses.
    pub slot: u8,
    pub word: u32,
    pub index: u32,
    /// The descriptor's size in dwords as the container's own metadata lists
    /// it: four for a **buffer** view, eight for a texture one. The one field
    /// that says which kind a slot is before any of the others are read — a
    /// buffer slot's texture fields are all zero, which reads as a slot the
    /// port could not decode but is only its shape.
    pub dwords: u8,
    /// The shape of the Metal texture the slot holds (`0x0` for a buffer
    /// view, which has none).
    pub width: u32,
    pub height: u32,
    pub mips: u32,
    /// The title mip level that is the copy's level 0.
    pub first_mip: u32,
    /// The view's format as the title's record has it, and the Metal pixel
    /// format the texture is in: equal kinds need no conversion, and a
    /// `R9G9B9E5` (`67`) over Metal's `R32UINT` (`53`) is the shared-exponent
    /// case the view has to be built for.
    pub console_format: u32,
    pub metal_format: u64,
    /// The view description the title wrote for this slot, word for word
    /// (`None` for a slot whose record names no view of the title's): word 0
    /// the format, 1 the view dimension, 2 the component mapping, 5 the mip
    /// count, and the union from word 4 — a **buffer** view's range where a
    /// texture's extents are (`buf=` says what those words decode to, since
    /// every texture field of the line is zero for a buffer by construction).
    pub record: Option<[u32; 10]>,
    /// For a slot whose record is a buffer view: the range it names, as
    /// `descriptor::metal::buffer_range` decodes it. `None` for a texture
    /// view and for a record that names no view.
    pub buffer: Option<Buf>,
    /// The resource id the slot holds — a texture's or a texture buffer's — as
    /// `0` when it holds none: an id of 0 faults the GPU where D3D12's null
    /// view reads 0.
    pub view: u64,
    /// The title address the slot's view was translated to, `0` when its
    /// memory is not wrapped: the address a byte-addressed read through the
    /// slot reaches, which for a buffer view is where its data is.
    pub addr: u64,
    /// Whether the slot holds the port's null because its record names no
    /// view at all (the title never wrote the descriptor, or wrote zeros):
    /// then nothing of the title's is bound there and every read is 0, as a
    /// D3D12 null view reads. `stands_in` cannot say this (a buffer slot keeps
    /// no null of the kind it compares), so the line says it outright.
    pub no_record: bool,
    /// For a slot that holds a depth-stencil texture (`fmt=` 260 or 261): the
    /// plane its record asks for, `Some(true)` the stencil, `Some(false)` the
    /// depth one. `None` for every other slot.
    pub plane: Option<bool>,
    /// The title memory the texture copies, and how many live Metal textures
    /// share that memory: the key collision `TexKey` allows.
    pub memory: u64,
    pub twins: usize,
    /// Whether a live render target's console span covers that memory.
    pub span: bool,
    /// Whether the slot's view describes memory with no resource object
    /// (`View::Placed`, the door `resource::written_twin` opens).
    pub placed: bool,
    /// Whether the texture is a GPU target (written, never uploaded).
    pub target: bool,
    /// Whether the slot holds a depth view.
    pub depth: bool,
    /// Whether the slot holds a 1x1 stand-in, and whether that stand-in is a
    /// buffer view's by design (not content missing).
    pub stand_in: bool,
    pub by_design: bool,
    /// `Some(other)` when the slot kept a picture and `other` says whether it
    /// is another texture's; `None` when nothing was kept.
    pub kept_stale: Option<bool>,
    /// What the words of a buffer the program writes hold, as the last
    /// dispatch left them. `None` when the slot is not a buffer this can read.
    pub out: Option<Out>,
}

/// A buffer view's range as its record names it (`buf=`), so that a slot whose
/// record is a buffer — a slot the texture fields of the line cannot describe
/// at all — says what the title asked for: where in the buffer the view
/// starts, how much of it it names, and the element format, stride and rawness
/// that decide what a 4-byte read through it means.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Buf {
    /// Bytes from the buffer's start that the view's first element is at.
    pub offset: u64,
    /// Bytes of the view, of which a read past it is out of bounds (D3D12's
    /// out-of-bounds read of a structured or typed buffer returns 0).
    pub size: u64,
    /// The view's element format (`DXGI_FORMAT`, 0 for a raw view).
    pub format: u32,
    /// The element stride in bytes (0 for a typed view).
    pub stride: u32,
    /// Whether the view is raw: four bytes an element, no format.
    pub raw: bool,
}

impl std::fmt::Display for Buf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "off={} size={}B fmt={} stride={} raw={}",
            self.offset,
            self.size,
            self.format,
            self.stride,
            if self.raw { 1 } else { 0 }
        )
    }
}

/// One buffer the program writes, scanned (`out=`): the words it read, the
/// range and record it read them from, and how many were NaN or Inf read as
/// floats.
///
/// All of it is needed to read the counts. A record with a format of its own
/// is a typed view — the words are floats only if that format's kind is a
/// float kind, and `R32G32B32A32_UINT` holding `0xffff_ffff` (an empty bin,
/// say) reads as a NaN. A raw view (`raw=1`) or a structured one (`stride`
/// nonzero) has no element format at all, so its words are index or packing
/// data and every NaN in it is the scan's reading, not the pass's. And the
/// range is the view's own — `words=<read>/<the view's bytes>` — not the
/// allocation's: a title buffer is wrapped whole, and a view of it can start
/// anywhere.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Out {
    pub nan: u64,
    pub inf: u64,
    /// Words read: `0` for an empty range or a null pointer.
    pub words: u64,
    /// Bytes the view names, of which [`Self::words`] were read.
    pub len: u64,
    /// The view's element format (0 when it has no record of its own).
    pub format: u32,
    /// The view's element stride in bytes (0 for a typed or raw view).
    pub stride: u32,
    /// Whether the record's flags say raw: four bytes an element, no format.
    pub raw: bool,
    /// The first [`HEAD_WORDS`] words, as they are.
    pub head: [u32; HEAD_WORDS],
}

impl std::fmt::Display for Out {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "nan={},inf={} words={}/{}B fmt={} stride={} raw={} head=",
            self.nan,
            self.inf,
            self.words,
            self.len,
            self.format,
            self.stride,
            if self.raw { 1 } else { 0 }
        )?;
        for (i, word) in self.head.iter().enumerate() {
            f.write_str(if i == 0 { "" } else { "," })?;
            write!(f, "{word:08x}")?;
        }
        Ok(())
    }
}

fn yes(flag: bool) -> &'static str {
    if flag { "yes" } else { "no" }
}

impl std::fmt::Display for Input {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} {} s{} w{} i{} dw{} {}x{} m{} f{} fmt={}/{} ",
            self.register,
            self.kind,
            self.slot,
            self.word,
            self.index,
            self.dwords,
            self.width,
            self.height,
            self.mips,
            self.first_mip,
            self.console_format,
            self.metal_format
        )?;
        match &self.record {
            None => f.write_str("record=- ")?,
            Some(words) => {
                f.write_str("record=")?;
                for (i, word) in words.iter().enumerate() {
                    f.write_str(if i == 0 { "" } else { "," })?;
                    write!(f, "{word}")?;
                }
                f.write_str(" ")?;
            }
        }
        write!(
            f,
            "plane={} buf={} view={} addr={:#x} null={} mem={:#x} twins={} span={} placed={} target={} depth={} standin={}{} kept={} out={}",
            match self.plane {
                None => "-",
                Some(true) => "stencil",
                Some(false) => "depth",
            },
            match &self.buffer {
                None => "-".to_string(),
                Some(buf) => buf.to_string(),
            },
            self.view,
            self.addr,
            yes(self.no_record),
            self.memory,
            self.twins,
            yes(self.span),
            yes(self.placed),
            yes(self.target),
            yes(self.depth),
            yes(self.stand_in),
            if self.by_design { "-by-design" } else { "" },
            match self.kept_stale {
                None => "-",
                Some(true) => "other",
                Some(false) => "same",
            },
            match &self.out {
                None => "-".to_string(),
                Some(out) => out.to_string(),
            }
        )
    }
}

/// One window's tally.
#[derive(Debug, Default)]
pub(crate) struct Window {
    pub dispatches: u64,
    pub inputs: Vec<Input>,
    /// Inputs past [`KEPT_INPUTS`].
    pub dropped: u64,
}

impl Window {
    /// One dispatch of the pass ran.
    pub(crate) fn note_dispatch(&mut self) {
        self.dispatches += 1;
    }

    /// One input of one of its dispatches.
    pub(crate) fn note(&mut self, input: Input) {
        if self.inputs.len() < KEPT_INPUTS {
            self.inputs.push(input);
        } else {
            self.dropped += 1;
        }
    }

    /// Takes the window and starts the next one: a window's block, not the
    /// run's.
    pub(crate) fn take(&mut self) -> (u64, Vec<Input>, u64) {
        let dispatches = std::mem::take(&mut self.dispatches);
        let inputs = std::mem::take(&mut self.inputs);
        let dropped = std::mem::take(&mut self.dropped);
        (dispatches, inputs, dropped)
    }
}

/// The window under way.
static WINDOW: Mutex<Option<Window>> = Mutex::new(None);

/// Carries one window's work into the report, so that a test can run it
/// without the process's own window ([`report`]).
fn window_with<T>(window: &Mutex<Option<Window>>, f: impl FnOnce(&mut Window) -> T) -> T {
    let mut guard = window.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(Window::default))
}

/// One dispatch of the watched program ran this window.
pub(crate) fn note_dispatch() {
    if on() {
        window_with(&WINDOW, Window::note_dispatch);
    }
}

/// One input of one of them.
pub(crate) fn note(input: Input) {
    if on() {
        window_with(&WINDOW, |w| w.note(input));
    }
}

/// How many windows have printed a block, so that a run's first one says so.
static PRINTED: AtomicU64 = AtomicU64::new(0);

/// Prints the window's block, and starts the next window. Nothing at all when
/// the probe is off or the pass did not dispatch (a window with no dispatch
/// says nothing about the picture, and a line of zeroes reads like a fault).
pub(crate) fn report(frames: f64) {
    if !on() {
        return;
    }
    let (dispatches, inputs, dropped) = window_with(&WINDOW, Window::take);
    if dispatches == 0 {
        return;
    }
    let n = PRINTED.fetch_add(1, Ordering::Relaxed);
    tracing::info!(
        program = ACTIVATE_RAYS,
        frames = format_args!("{frames:.0}"),
        dispatches,
        inputs = inputs.len(),
        dropped,
        window = n,
        "metal ray probe: the screen probes' ray activation's window"
    );
    for input in &inputs {
        tracing::info!(program = ACTIVATE_RAYS, window = n, input = %input, "metal ray probe");
    }
}

/// Counts the NaN and Inf words of `words`, read as `f32` (the pass's own
/// outputs are `f32` fields in `R32_*` buffers): `(nan, inf)`. A NaN is any
/// exponent of all ones with a nonzero mantissa, an Inf one with a zero
/// mantissa.
pub(crate) fn scan(words: &[u32]) -> (u64, u64) {
    let (mut nan, mut inf) = (0u64, 0u64);
    for &w in words {
        if w & 0x7f80_0000 != 0x7f80_0000 {
            continue;
        }
        if w & 0x007f_ffff != 0 {
            nan += 1;
        } else {
            inf += 1;
        }
    }
    (nan, inf)
}

/// The first [`SCAN_WORDS`] words of a view's `len` bytes at `bytes`, with the
/// record that makes them what they are ([`Out`]).
///
/// # Safety
/// `bytes` must point at that many readable bytes for the length given: a
/// title buffer is wrapped in place and is readable at encode time, as
/// `VICTORY_STANDIN_DUMP` and the hair probe read them.
pub(crate) unsafe fn scan_view(bytes: *const u8, len: u64, format: u32, stride: u32, raw: bool) -> Out {
    let read = (len / 4).min(SCAN_WORDS as u64) as usize;
    let mut out = Out { len, format, stride, raw, ..Out::default() };
    if bytes.is_null() || read == 0 {
        return out;
    }
    // SAFETY: the caller's contract, word by word from a four-byte aligned
    // title address.
    let words = unsafe { std::slice::from_raw_parts(bytes.cast::<u32>(), read) };
    (out.nan, out.inf) = scan(words);
    out.words = words.len() as u64;
    let head = words.len().min(HEAD_WORDS);
    out.head[..head].copy_from_slice(&words[..head]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> Input {
        Input {
            register: "t221".into(),
            kind: "Srv",
            slot: 0,
            word: 168,
            index: 21,
            dwords: 8,
            width: 2048,
            height: 1024,
            mips: 5,
            first_mip: 0,
            console_format: 67,
            metal_format: 53,
            memory: 0x1c1a_0000,
            twins: 2,
            span: true,
            ..Input::default()
        }
    }

    #[test]
    fn an_input_names_its_register_its_table_place_and_what_it_holds() {
        let line = input().to_string();
        assert!(line.starts_with("t221 Srv s0 w168 i21 dw8 2048x1024 m5 f0 fmt=67/53"), "{line}");
        assert!(line.contains("mem=0x1c1a0000 twins=2 span=yes"), "{line}");
        assert!(line.ends_with("kept=- out=-"), "{line}");
    }

    #[test]
    fn a_depth_stencil_input_names_its_record_and_the_plane_it_asks_for() {
        let mut i = input();
        let mut record = [0u32; 10];
        (record[0], record[1], record[2], record[6]) = (19, 4, 0x1688, 1);
        i.record = Some(record);
        i.plane = Some(true);
        assert!(
            i.to_string().contains("fmt=67/53 record=19,4,5768,0,0,0,1,0,0,0 plane=stencil"),
            "{i}"
        );
        i.plane = Some(false);
        assert!(i.to_string().contains("plane=depth"), "{i}");
        // A texture that is not depth/stencil has no plane to ask for, and a
        // slot whose record names no view has no record to print.
        i.record = None;
        i.plane = None;
        assert!(i.to_string().contains("fmt=67/53 record=- plane=- buf=- view=0 addr=0x0 null=no mem="), "{i}");
    }

    #[test]
    fn a_buffer_slot_names_its_record_its_range_and_what_was_bound() {
        // The screen probes' ray activation reads two slots whose every texture
        // field is zero: they are **buffer** views (`dwords=4` in the
        // container's own metadata), the pass's 4-byte mask words. A line with
        // no record, no range and no bound resource read as a slot the port
        // resolved to nothing, and one run chased it as a picture fault. It
        // must name all three.
        let mut i = input();
        i.register = "t123".into();
        i.word = 400;
        i.index = 338882;
        i.slot = 0;
        i.dwords = 4;
        // A buffer's shape is its record's, not a texture's: no extents.
        (i.width, i.height, i.mips, i.console_format, i.metal_format) = (0, 0, 0, 0, 0);
        (i.memory, i.twins, i.span) = (0, 0, false);
        // `R32_UINT`, one element an element, a typed view of 16,384 bytes.
        i.record = Some([42, 1, 0, 0, 0, 0, 4096, 0, 0, 0]);
        i.buffer = Some(Buf { offset: 0, size: 0x4000, format: 42, stride: 0, raw: false });
        (i.view, i.addr) = (1_234, 0x4000_0000_1000_0000);
        let line = i.to_string();
        assert!(line.starts_with("t123 Srv s0 w400 i338882 dw4 0x0 m0 f0 fmt=0/0"), "{line}");
        assert!(line.contains("record=42,1,0,0,0,0,4096,0,0,0"), "{line}");
        assert!(line.contains("buf=off=0 size=16384B fmt=42 stride=0 raw=0"), "{line}");
        assert!(line.contains("view=1234 addr=0x4000000010000000 null=no"), "{line}");
        // A slot whose record names no view at all says so, and shows what the
        // port bound for it: the null, at no address.
        i.record = None;
        i.buffer = None;
        i.no_record = true;
        (i.view, i.addr) = (2_000, 0);
        let line = i.to_string();
        assert!(line.contains("record=- plane=- buf=- view=2000 addr=0x0 null=yes"), "{line}");
    }

    #[test]
    fn a_buffers_range_reads_as_the_words_that_make_it_up() {
        let typed = Buf { offset: 64, size: 0x1000, format: 41, stride: 0, raw: false };
        assert_eq!(typed.to_string(), "off=64 size=4096B fmt=41 stride=0 raw=0");
        // A structured view: the stride is the element size and there is no
        // format to read the words as.
        let structured = Buf { stride: 12, raw: true, ..Buf::default() };
        assert_eq!(structured.to_string(), "off=0 size=0B fmt=0 stride=12 raw=1");
    }

    #[test]
    fn a_kept_picture_says_whether_it_is_another_textures() {
        let mut i = input();
        i.kept_stale = Some(true);
        assert!(i.to_string().contains("kept=other"), "{}", i);
        i.kept_stale = Some(false);
        assert!(i.to_string().contains("kept=same"), "{}", i);
    }

    #[test]
    fn a_stand_in_by_design_is_not_read_as_content_missing() {
        let mut i = input();
        i.stand_in = true;
        assert!(i.to_string().contains("standin=yes kept=-"), "{}", i);
        i.by_design = true;
        assert!(i.to_string().contains("standin=yes-by-design"), "{}", i);
    }

    #[test]
    fn a_buffers_output_reads_as_its_counts() {
        let mut i = input();
        assert!(i.to_string().ends_with("out=-"));
        i.out = Some(Out { nan: 3, words: 1024, ..Out::default() });
        assert!(i.to_string().contains("out=nan=3,inf=0 words=1024/0B"), "{}", i);
    }

    #[test]
    fn a_buffers_output_says_its_range_and_its_record() {
        // A typed view: the format makes the words floats or not.
        let typed = Out { format: 42, len: 0x4000, words: 1024, ..Out::default() };
        assert!(typed.to_string().ends_with("words=1024/16384B fmt=42 stride=0 raw=0 head=00000000,00000000,00000000,00000000"), "{typed}");
        // A raw view: no format at all, four bytes an element.
        let raw = Out { raw: true, ..Out::default() };
        assert!(raw.to_string().contains("fmt=0 stride=0 raw=1"), "{raw}");
        // A structured one: an element of several words.
        let structured = Out { stride: 288, ..Out::default() };
        assert!(structured.to_string().contains("stride=288 raw=0"), "{structured}");
    }

    #[test]
    fn a_sentinel_word_of_an_integer_record_reads_as_a_nan_and_its_bits_say_so() {
        // What an integer bin list's empty bin looks like: not a float at all,
        // but the scan counts it, and `head=` is what tells the reader that.
        let words = [0xffff_ffffu32, 0x0000_ffff, 0xffff_ffff, 0x0000_ffff];
        // SAFETY: the array holds the bytes the length names.
        let out = unsafe { scan_view(words.as_ptr().cast::<u8>(), words.len() as u64 * 4, 42, 0, false) };
        assert_eq!((out.nan, out.inf, out.words), (2, 0, 4));
        assert_eq!(out.head, words, "the words as they are");
        assert!(out.to_string().contains("head=ffffffff,0000ffff,ffffffff,0000ffff"), "{out}");
    }

    #[test]
    fn a_scan_of_a_views_own_range_reads_no_other_words() {
        // Two views of one allocation: only the words the view names count.
        let words: Vec<u32> = (0..8).map(|k| if k < 4 { 0x7fc0_0000 } else { 0x3f80_0000 }).collect();
        let second = words[4..].as_ptr().cast::<u8>();
        // SAFETY: the second half of the vector, as `len` names it.
        let out = unsafe { scan_view(second, 16, 0, 0, false) };
        assert_eq!((out.nan, out.inf, out.words), (0, 0, 4), "the view's own four words");
        assert_eq!(out.head[0], 0x3f80_0000);
    }

    #[test]
    fn a_window_keeps_its_dispatches_and_its_inputs_and_then_starts_empty() {
        let w: Mutex<Option<Window>> = Mutex::new(None);
        window_with(&w, |w| {
            w.note_dispatch();
            w.note(input());
        });
        let (dispatches, inputs, dropped) = window_with(&w, Window::take);
        assert_eq!((dispatches, inputs.len(), dropped), (1, 1, 0));
        let (dispatches, inputs, _) = window_with(&w, Window::take);
        assert_eq!((dispatches, inputs.len()), (0, 0), "one window, not the run's");
    }

    #[test]
    fn inputs_past_the_cap_are_counted_not_kept() {
        let mut w = Window::default();
        for _ in 0..KEPT_INPUTS + 3 {
            w.note(input());
        }
        let (_, inputs, dropped) = w.take();
        assert_eq!(inputs.len(), KEPT_INPUTS);
        assert_eq!(dropped, 3, "a dropped input still says the pass read it");
    }

    #[test]
    fn the_scan_counts_nan_and_inf_and_nothing_else() {
        // quiet, +Inf, -Inf, NaN, a denormal, a large finite.
        let words = [0x3f80_0000, 0x7f80_0000, 0xff80_0000, 0x7fc0_0000, 0x0000_0001, 0x7f7f_ffff];
        assert_eq!(scan(&words), (1, 2));
    }

    #[test]
    fn a_scan_of_nothing_is_no_words_and_no_counts() {
        assert_eq!(scan(&[]), (0, 0));
        // SAFETY: a null pointer with no length reads nothing.
        let out = unsafe { scan_view(std::ptr::null(), 0, 42, 0, false) };
        assert_eq!((out.nan, out.inf, out.words), (0, 0, 0));
        assert_eq!(out.format, 42, "a range of nothing still names its record");
    }

    #[test]
    fn a_scan_reads_at_most_its_cap_of_a_long_buffer() {
        let words: Vec<u32> = std::iter::repeat_n(0x7fc0_0000u32, SCAN_WORDS * 2).collect();
        // SAFETY: the vector holds the bytes the length names.
        let out = unsafe { scan_view(words.as_ptr().cast::<u8>(), words.len() as u64 * 4, 0, 0, true) };
        assert_eq!((out.nan, out.inf, out.words), (SCAN_WORDS as u64, 0, SCAN_WORDS as u64), "a cap, not the whole buffer");
        assert_eq!(out.len, SCAN_WORDS as u64 * 8, "the range it was asked about, not the range it read");
    }

    #[test]
    fn the_probe_watches_the_activation_and_nothing_else() {
        assert!(watched(ACTIVATE_RAYS));
        assert!(!watched("34fb51b8a0312e82"), "the resolve is not this pass");
        assert!(!watched("0873f80dd84a3c5c"), "nor the shadows");
    }
}
