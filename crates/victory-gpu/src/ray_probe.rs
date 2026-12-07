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
    /// NaN and Inf words in the memory behind a buffer the program writes, as
    /// the last dispatch left it. `None` when the slot is not a buffer this
    /// can read.
    pub out: Option<(u64, u64)>,
}

fn yes(flag: bool) -> &'static str {
    if flag { "yes" } else { "no" }
}

impl std::fmt::Display for Input {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} {} s{} w{} i{} {}x{} m{} f{} fmt={}/{} mem={:#x} twins={} span={} placed={} \
             target={} depth={} standin={}{} kept={} out={}",
            self.register,
            self.kind,
            self.slot,
            self.word,
            self.index,
            self.width,
            self.height,
            self.mips,
            self.first_mip,
            self.console_format,
            self.metal_format,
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
            match self.out {
                None => "-".to_string(),
                Some((nan, inf)) => format!("nan={nan},inf={inf}"),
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

/// The first [`SCAN_WORDS`] words of `bytes`, or as many as it holds.
///
/// # Safety
/// `bytes` must point at that many readable bytes for the length given: a
/// title buffer is wrapped in place and is readable at encode time, as
/// `VICTORY_STANDIN_DUMP` and the hair probe read them.
pub(crate) unsafe fn scan_bytes(bytes: *const u8, len: u64) -> (u64, u64) {
    let words = (len / 4).min(SCAN_WORDS as u64) as usize;
    if bytes.is_null() || words == 0 {
        return (0, 0);
    }
    // SAFETY: the caller's contract, word by word from a four-byte aligned
    // title address.
    let words = unsafe { std::slice::from_raw_parts(bytes.cast::<u32>(), words) };
    scan(words)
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
        assert!(line.starts_with("t221 Srv s0 w168 i21 2048x1024 m5 f0 fmt=67/53"), "{line}");
        assert!(line.contains("mem=0x1c1a0000 twins=2 span=yes"), "{line}");
        assert!(line.ends_with("kept=- out=-"), "{line}");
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
    fn a_buffers_output_reads_as_two_counts() {
        let mut i = input();
        assert!(i.to_string().ends_with("out=-"));
        i.out = Some((3, 0));
        assert!(i.to_string().ends_with("out=nan=3,inf=0"), "{}", i);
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
        assert_eq!(unsafe { scan_bytes(std::ptr::null(), 0) }, (0, 0));
    }

    #[test]
    fn a_scan_reads_at_most_its_cap_of_a_long_buffer() {
        let words: Vec<u32> = std::iter::repeat_n(0x7fc0_0000u32, SCAN_WORDS * 2).collect();
        // SAFETY: the vector holds the bytes the length names.
        let (nan, inf) = unsafe { scan_bytes(words.as_ptr().cast::<u8>(), words.len() as u64 * 4) };
        assert_eq!((nan, inf), (SCAN_WORDS as u64, 0), "a cap, not the whole buffer");
    }

    #[test]
    fn the_probe_watches_the_activation_and_nothing_else() {
        assert!(watched(ACTIVATE_RAYS));
        assert!(!watched("34fb51b8a0312e82"), "the resolve is not this pass");
        assert!(!watched("0873f80dd84a3c5c"), "nor the shadows");
    }
}
