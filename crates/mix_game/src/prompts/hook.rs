//! From VIctory-Hydra (GPL-3.0-or-later) `victory-game/src/prompts/hook.rs`;
//! mac: the front half is the prompts probe's reader (`prompts_probe.rs`, same
//! offsets), the redraw is ours per layer, and a refusal hands the title its
//! own bytes (`docs/plans/key-prompts.md`, "How it is swapped").
//!
//! Hands the redrawn icon movie to the title.
//!
//! The UI runtime asks one title function, through a pointer, for the address
//! of every movie it loads. [`install`] puts [`movie_address`] in that
//! pointer. The streaming store hands a movie over as an address in memory;
//! when that movie is the icon movie, a redrawn copy is kept. A movie that
//! later loads the icon movie by name is answered with the copy's address;
//! one that asks while the copy is still being drawn gets the original.
//! Nothing else about a request changes.

use std::ffi::{CString, c_char, c_void};
use std::mem::offset_of;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
#[cfg(windows)]
use std::time::Instant;

use mix_core::input::{Device, Layer};
#[cfg(windows)]
use mix_core::input::{self, ProbeSource, SignalProbe};
use mix_formats::gfx;

use super::{Glyph, Refusal, key_caps};
#[cfg(windows)]
use super::HookOffsets;

/// The size of the buffer a string's text is read into: text of 511 bytes
/// and its NUL at most.
const TEXT_BUFFER_BYTES: usize = 512;
/// The largest movie copied: the icon movie is 28 KB (Series 1.0.2.1), and
/// a larger one costs a copy and a parse on the loading thread for nothing.
const LARGEST_MOVIE_BYTES: usize = 256 << 10;
/// The most distinct icon movies redrawn in one run; the title has one.
const MOST_DRAWN: usize = 8;
/// The most places in the store remembered at once; the oldest go first.
const MOST_STORED: usize = 64;
/// A UI runtime string is a pointer to a block, with flags in these bits
/// (seen in the strings the title passes, Series 1.0.2.1).
const STRING_FLAG_MASK: usize = 3;
/// Where the text starts in a string's block, after a size and a count
/// (seen there too).
const STRING_TEXT_OFFSET_BYTES: usize = 12;

/// A UI runtime string: a pointer to a block, with flags in its low bits.
#[repr(transparent)]
#[derive(Clone, Copy, Debug)]
struct UiString(usize);

/// The start of what the UI runtime passes to describe the movie it wants:
/// the kind of request and the movie's name. The parent's path follows, and
/// is not read.
#[repr(C)]
struct Location {
    kind: u32,
    name: UiString,
}

const _: () = assert!(offset_of!(Location, kind) == 0 && offset_of!(Location, name) == 8);

/// The requests the hook acts on, by the kind the record names (seen in the
/// title's requests while its first screen loads, Series 1.0.2.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Request {
    /// Kind 0: the streaming store has just read the movie into memory.
    HandedOver,
    /// Kind 3: a movie loads another movie by name.
    LoadedByAMovie,
}

impl TryFrom<u32> for Request {
    type Error = u32;

    fn try_from(kind: u32) -> Result<Self, u32> {
        match kind {
            0 => Ok(Self::HandedOver),
            3 => Ok(Self::LoadedByAMovie),
            other => Err(other),
        }
    }
}

type BuildAddress = unsafe extern "system" fn(*mut c_void, *mut UiString, *const Location) -> u64;
type AssignString = unsafe extern "system" fn(*mut UiString, *const c_char);

/// The title's own functions, set once before the pointer is replaced.
struct Title {
    #[cfg_attr(
        not(windows),
        expect(dead_code, reason = "only the Windows hook calls the title's own")
    )]
    build_address: BuildAddress,
    assign_string: AssignString,
}

static TITLE: OnceLock<Title> = OnceLock::new();

/// Whether a movie has been answered with a copy yet, so that the first
/// answer is logged.
static SERVED: AtomicBool = AtomicBool::new(false);

/// `MIX_INPUT_SIGNAL_PROBE`'s state: the store asks on the loading thread,
/// and the probe's first line says what it does (`mix_core::input`).
#[cfg(windows)]
static SIGNAL: Mutex<SignalProbe> = Mutex::new(SignalProbe::new());

/// The probe's line for one request: the kind, the movie asked for and the tag
/// the store answered with, with the layer in force. Whether a car door or the
/// pause menu makes the title ask again is the question one run has to answer.
#[must_use]
#[cfg_attr(
    all(not(windows), not(test)),
    expect(dead_code, reason = "only the Windows hook reports a request")
)]
fn request_line(kind: u32, name: &str, tag: &str, layer: Layer) -> String {
    format!(
        "input signal: prompts kind={kind} name=\"{name}\" tag=\"{tag}\" layer=\"{}\"",
        layer.name()
    )
}

/// The microseconds since the probe's clock started, for its once-a-second
/// rule.
#[cfg(windows)]
fn probe_now() -> u64 {
    static START: std::sync::LazyLock<std::time::Instant> = std::sync::LazyLock::new(Instant::now);
    START.elapsed().as_micros() as u64
}

/// Logs one request when the probe is on and a line is due. Never called with
/// the movie lock held.
#[cfg(windows)]
fn probed(kind: u32, name: &str, tag: &str) {
    let due = SIGNAL
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .due(ProbeSource::Request, probe_now());
    if due {
        tracing::info!("{}", request_line(kind, name, tag, input::layer()));
    }
}

/// Warnings logged once each, however often their cause comes back.
#[derive(Clone, Copy, Debug)]
enum Warning {
    Unreadable,
    NothingDrawn,
    TooManyMovies,
}

static WARNED: AtomicU8 = AtomicU8::new(0);

fn warn_once(warning: Warning) {
    let bit = 1 << warning as u8;
    if WARNED.fetch_or(bit, Ordering::Relaxed) & bit == 0 {
        tracing::warn!(
            ?warning,
            "prompts: the icon movie keeps its gamepad pictures"
        );
    }
}

/// The device and layer a copy was drawn for, with the movie it was drawn
/// from: the caps say the keys of the layer in force at that moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct For {
    device: Device,
    layer: Layer,
}

/// A movie the store handed over and our redrawn copy of it.
struct Drawn {
    original: Box<[u8]>,
    for_whose: For,
    redrawn: &'static [u8],
}

/// Where the store keeps a movie we have a redrawn copy of.
struct Stored {
    tag: String,
    address: usize,
    len: usize,
    redrawn: &'static [u8],
}

/// The redrawn movies, one per distinct original; icon movies that could
/// not be redrawn; and where the store keeps each original. A redrawn movie
/// is never freed: the title may read it for as long as it runs.
struct Kept {
    drawn: Vec<Drawn>,
    refused: Vec<Box<[u8]>>,
    stored: Vec<Stored>,
}

/// Held only to look up or change an entry: never across a call into the
/// title, a redraw or a log line.
static KEPT: Mutex<Kept> = Mutex::new(Kept {
    drawn: Vec::new(),
    refused: Vec::new(),
    stored: Vec::new(),
});

fn kept() -> MutexGuard<'static, Kept> {
    KEPT.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Why the hook was not placed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// The image has no `.text` section, so nothing could be checked.
    NoCode,
    /// The pointer at the build's offset could not be read.
    UnreadablePointer,
    /// The pointer at the build's offset does not aim at the title's code.
    NotInCode(u64),
    /// The string assignment's offset is not in the title's code either.
    AssignNotInCode,
    /// The hook is already placed.
    AlreadyPlaced,
    /// The pointer could not be written: the reason, as the detour gives it.
    NotWritten(String),
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoCode => f.write_str("the image has no code section to check the hook against"),
            Self::UnreadablePointer => {
                f.write_str("the pointer for the movie's address cannot be read")
            }
            Self::NotInCode(pointer) => write!(
                f,
                "the pointer for the movie's address is {pointer:#x}, which is not the title's code"
            ),
            Self::AssignNotInCode => {
                f.write_str("the string assignment is not in the title's code")
            }
            Self::AlreadyPlaced => f.write_str("the hook is already placed"),
            Self::NotWritten(why) => write!(f, "the pointer cannot be written: {why}"),
        }
    }
}

impl std::error::Error for Refused {}

/// A movie in memory, as the title's address text names it:
/// `memory:$<address, hex>,<length>,<number>:<tag>`.
#[derive(Debug, PartialEq, Eq)]
struct InMemory<'a> {
    address: usize,
    len: usize,
    tag: &'a str,
}

impl<'a> InMemory<'a> {
    /// `None` when the text names no movie, or one shorter than a movie's
    /// header or larger than this module copies.
    fn parse(text: &'a str) -> Option<Self> {
        let (fields, tag) = text.strip_prefix("memory:$")?.split_once(':')?;
        let mut fields = fields.split(',');
        let address = usize::from_str_radix(fields.next()?, 16).ok()?;
        let len: usize = fields.next()?.parse().ok()?;
        (address != 0 && (gfx::HEADER_BYTES..=LARGEST_MOVIE_BYTES).contains(&len)).then_some(Self {
            address,
            len,
            tag,
        })
    }
}

/// The address text for one of our movies, tagged with the name the movie
/// was asked for by. With the store's own tag in the text instead, the
/// title's screen stayed black (Series 1.0.2.1, measured).
fn address_text(movie: &[u8], name: &str) -> Option<CString> {
    CString::new(format!(
        "memory:${:016X},{},0:mix:{name}",
        movie.as_ptr().addr(),
        movie.len()
    ))
    .ok()
}

/// The text of a UI runtime string, read into a buffer of our own.
struct UiText {
    bytes: [u8; TEXT_BUFFER_BYTES],
    len: usize,
}

impl UiText {
    fn as_str(&self) -> &str {
        self.bytes
            .get(..self.len)
            .and_then(|text| std::str::from_utf8(text).ok())
            .unwrap_or_default()
    }

    /// The text of `string`. `None` when it is empty, does not fit the
    /// buffer with its NUL, or is not UTF-8.
    ///
    /// # Safety
    ///
    /// `string` is a live UI runtime string that no other thread changes.
    unsafe fn read(string: UiString) -> Option<Self> {
        let block = string.0 & !STRING_FLAG_MASK;
        if block == 0 {
            return None;
        }
        let from = block.checked_add(STRING_TEXT_OFFSET_BYTES)? as *const u8;
        let mut text = Self {
            bytes: [0; TEXT_BUFFER_BYTES],
            len: 0,
        };
        for at in 0..TEXT_BUFFER_BYTES {
            // SAFETY: the text ends in a NUL, and the read stops at it.
            let byte = unsafe { from.add(at).read() };
            if byte == 0 {
                text.len = at;
                let valid = std::str::from_utf8(text.bytes.get(..at)?).is_ok();
                return (valid && at > 0).then_some(text);
            }
            *text.bytes.get_mut(at)? = byte;
        }
        None
    }
}

/// The redrawn copy of `original`, drawn once for each distinct original, in
/// the layer and for the device in force at the moment the store hands the
/// movie over. `None` when it is not the icon movie or cannot be drawn; an
/// icon movie that cannot be drawn is remembered, and not tried again.
fn redrawn(
    original: Box<[u8]>,
    device: Device,
    layer: Layer,
    glyph: &dyn Fn(char) -> Option<Glyph>,
) -> Option<&'static [u8]> {
    let whose = For { device, layer };
    let drawn_before = |kept: &Kept| {
        kept.drawn
            .iter()
            .find(|drawn| drawn.original == original && drawn.for_whose == whose)
            .map(|drawn| drawn.redrawn)
    };
    {
        let kept = kept();
        if let Some(redrawn) = drawn_before(&kept) {
            return Some(redrawn);
        }
        if kept.refused.contains(&original) {
            return None;
        }
        if kept.drawn.len() >= MOST_DRAWN {
            drop(kept);
            warn_once(Warning::TooManyMovies);
            return None;
        }
    }
    let warning = match key_caps(&original, device, layer, glyph) {
        Ok(drawn) => {
            let drawn = drawn.into_boxed_slice();
            let mut kept = kept();
            if let Some(redrawn) = drawn_before(&kept) {
                return Some(redrawn);
            }
            let redrawn: &'static [u8] = Box::leak(drawn);
            kept.drawn.push(Drawn {
                original,
                for_whose: whose,
                redrawn,
            });
            drop(kept);
            tracing::info!(
                bytes = redrawn.len(),
                ?device,
                layer = layer.name(),
                "prompts: key caps drawn into the icon movie"
            );
            return Some(redrawn);
        }
        Err(Refusal::NotIconMovie) => return None,
        Err(Refusal::Unreadable) => Warning::Unreadable,
        Err(Refusal::NothingDrawn) => Warning::NothingDrawn,
    };
    let mut kept = kept();
    if kept.refused.len() < MOST_DRAWN && !kept.refused.contains(&original) {
        kept.refused.push(original);
    }
    drop(kept);
    warn_once(warning);
    None
}

/// Remembers where the store keeps `memory`, and our copy of it when it has
/// one: the entry under that tag goes, since the store has just replaced the
/// movie it named.
fn store(memory: &InMemory, redrawn: Option<&'static [u8]>) {
    let mut kept = kept();
    kept.stored.retain(|stored| stored.tag != memory.tag);
    let Some(redrawn) = redrawn else {
        return;
    };
    if kept.stored.len() >= MOST_STORED {
        kept.stored.remove(0);
    }
    kept.stored.push(Stored {
        tag: memory.tag.to_owned(),
        address: memory.address,
        len: memory.len,
        redrawn,
    });
}

/// The redrawn copy of the movie the store keeps at `memory`.
fn served(memory: &InMemory) -> Option<&'static [u8]> {
    kept()
        .stored
        .iter()
        .find(|stored| {
            stored.tag == memory.tag && stored.address == memory.address && stored.len == memory.len
        })
        .map(|stored| stored.redrawn)
}

/// Answers a movie that loads the icon movie by name with our copy.
fn serve(title: &Title, out: *mut UiString, name: UiString, memory: &InMemory) {
    let Some(movie) = served(memory) else {
        return;
    };
    // SAFETY: the name in the caller's record, owned by the caller.
    let Some(text) =
        unsafe { UiText::read(name) }.and_then(|name| address_text(movie, name.as_str()))
    else {
        return;
    };
    // SAFETY: the title's own string assignment on the answer string, the
    // way the title's function has just assigned it; the text is copied.
    unsafe { (title.assign_string)(out, text.as_ptr()) };
    if !SERVED.swap(true, Ordering::Relaxed) {
        tracing::info!("prompts: the title loads the icon movie with key caps");
    }
}

/// The title's functions, for the tests of the parts above: a hook is only
/// placed on Windows, so `install` is not reached by them.
#[cfg(test)]
fn title_for(build_address: BuildAddress, assign_string: AssignString) -> bool {
    TITLE
        .set(Title {
            build_address,
            assign_string,
        })
        .is_ok()
}

/// Whether the hook may replace the pointer: it must aim at the title's code,
/// and so must the string assignment. Anything else leaves the title as it
/// was, with its own pad pictures.
fn check(pointer: u64, assign: u64, text: &std::ops::Range<u64>) -> Result<(), Refused> {
    if !text.contains(&pointer) {
        return Err(Refused::NotInCode(pointer));
    }
    if !text.contains(&assign) {
        return Err(Refused::AssignNotInCode);
    }
    Ok(())
}

/// Replaces the title's movie address pointer with [`movie_address`]. The
/// pointer is read and checked, and the title's functions kept, before it
/// is written. The offsets are the ones the build was identified by (its
/// BLAKE3), so another build never reaches here.
///
/// # Safety
///
/// `image` is the mapped and bound image of `build`, and no title thread
/// runs yet.
///
/// Only a Windows build of this crate places hooks, so the tests of the parts
/// above can run on the host.
#[cfg(windows)]
pub unsafe fn install(
    image: &mix_loader::LoadedImage,
    build: &crate::KnownBuild,
) -> Result<(), Refused> {
    let offsets: HookOffsets = build.key_prompts;
    let text = image.code_range().ok_or(Refused::NoCode)?;
    let at = image
        .base()
        .checked_add(offsets.movie_address_builder.0 as usize)
        .ok_or(Refused::NoCode)?;
    let pointer = match mix_loader::read_guarded(at, 8).try_into() {
        Ok(bytes) => u64::from_le_bytes(bytes),
        Err(_) => return Err(Refused::UnreadablePointer),
    };
    let assign = image
        .base()
        .checked_add(offsets.string_assign.0 as usize)
        .ok_or(Refused::AssignNotInCode)?;
    check(pointer, assign as u64, &text)?;
    let title = Title {
        // SAFETY: the pointer is checked to lie in the build's code, and is
        // the function the UI runtime calls through it.
        build_address: unsafe { std::mem::transmute::<u64, BuildAddress>(pointer) },
        // SAFETY: the assignment's address is checked to lie in the build's
        // code too, and does a `(dst, src)` string copy.
        assign_string: unsafe { std::mem::transmute::<usize, AssignString>(assign) },
    };
    TITLE.set(title).map_err(|_| Refused::AlreadyPlaced)?;
    let old = pointer.to_le_bytes();
    let new = (movie_address as *const () as u64).to_le_bytes();
    // SAFETY: the image's own data, written before any title thread runs;
    // `detour::patch` compares the bytes it replaces and gives the page its
    // protection back.
    unsafe { mix_loader::detour::patch(at, &old, &new) }
        .map_err(|why| Refused::NotWritten(why.to_string()))?;
    Ok(())
}

/// A copy of the movie at `memory`; `None` when its header does not name an
/// uncompressed movie of that length.
///
/// # Safety
///
/// `memory` names bytes the title holds readable for this call.
#[cfg(windows)]
unsafe fn copy_of(memory: &InMemory) -> Option<Box<[u8]>> {
    let header: [u8; gfx::HEADER_BYTES] =
        match mix_loader::read_guarded(memory.address, 8).try_into() {
            Ok(header) => header,
            Err(_) => return None,
        };
    if !gfx::names_movie(&header, memory.len) {
        return None;
    }
    let copy = mix_loader::read_guarded(memory.address, memory.len);
    (copy.len() == memory.len).then(|| copy.into_boxed_slice())
}

/// Keeps a redrawn copy of the movie at `memory` when it is the icon movie,
/// and forgets what the store kept under its tag before.
///
/// # Safety
///
/// `memory` names bytes the title holds readable for this call.
#[cfg(windows)]
unsafe fn keep(memory: &InMemory) {
    // SAFETY: forwarded from the caller.
    let original = unsafe { copy_of(memory) };
    // The face is opened for this redraw and closed after it: a device
    // context is not shared between the threads that load movies, and one
    // redraw of one movie is all it takes.
    let fonts = std::cell::OnceCell::new();
    let glyph = |character: char| fonts.get_or_init(super::font::Fonts::open).glyph(character);
    let redrawn =
        original.and_then(|original| redrawn(original, input::device(), input::layer(), &glyph));
    store(memory, redrawn);
}

/// The title's movie address function, with the icon movie's address
/// replaced by our copy's.
///
/// The UI runtime calls it from any thread that loads a movie. It takes the
/// [`KEPT`] lock to look up or change an entry, and redraws a movie the
/// store hands over outside it. The title's own return is passed on as it
/// comes: the caller may use it, so the hook is not `void` (the title's
/// epilogue does not clear it).
///
/// # Safety
///
/// `out` and `location` are the caller's, live for this call, as the UI
/// runtime hands them over.
#[cfg(windows)]
unsafe extern "system" fn movie_address(
    this: *mut c_void,
    out: *mut UiString,
    location: *const Location,
) -> u64 {
    let Some(title) = TITLE.get() else {
        return 0;
    };
    // SAFETY: the title's own function with the title's own arguments.
    let answer = unsafe { (title.build_address)(this, out, location) };
    if !out.is_null() && !location.is_null() {
        // SAFETY: the caller's record and its answer string, which the
        // caller owns for this call.
        unsafe { acted(title, out, location) };
    }
    answer
}

/// Acts on the request the title has just answered: keeps a movie the store
/// handed over, or answers one loaded by name with our copy.
///
/// # Safety
///
/// `out` and `location` are the caller's, live for this call.
#[cfg(windows)]
unsafe fn acted(title: &Title, out: *mut UiString, location: *const Location) {
    // SAFETY: the caller's record and answer string, owned for this call.
    let (Location { kind, name }, answer) =
        unsafe { (location.read_unaligned(), out.read_unaligned()) };
    let Ok(request) = Request::try_from(kind) else {
        return;
    };
    // SAFETY: the answer the title has just assigned, owned by the caller.
    let Some(answer) = (unsafe { UiText::read(answer) }) else {
        return;
    };
    let Some(memory) = InMemory::parse(answer.as_str()) else {
        return;
    };
    // macOS port: `MIX_INPUT_SIGNAL_PROBE`, the search for a real vehicle
    // signal: what the title asks the store for, and when, so one run can say
    // whether a car door or the pause menu makes it ask again. The name is the
    // movie asked for; the record's parent path is not read.
    // SAFETY: the caller's record and answer string, live for this call.
    let asked = unsafe { UiText::read(name) };
    probed(kind, asked.as_ref().map(UiText::as_str).unwrap_or_default(), memory.tag);
    match request {
        // SAFETY: the store has just read the movie into the bytes it names.
        Request::HandedOver => unsafe { keep(&memory) },
        Request::LoadedByAMovie => serve(title, out, name, &memory),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::ffi::{CStr, c_char, c_void};
    use std::sync::Mutex;

    use mix_core::input::{Device, Layer};
    use mix_formats::gfx::{Contour, Edge};

    use super::super::Glyph;
    use super::super::fixtures::{icon_movie, known_icons, parts};
    use super::{
        InMemory, LARGEST_MOVIE_BYTES, Location, Request, TEXT_BUFFER_BYTES, UiString, UiText,
        address_text, check, redrawn, request_line, serve, served, store, title_for,
    };

    /// A square half an em wide on the baseline, clockwise with y up.
    fn square(_: char) -> Option<Glyph> {
        Some(Glyph {
            contours: vec![Contour {
                start: [0.0, 0.0],
                edges: [[0.0, 0.5], [0.5, 0.5], [0.5, 0.0], [0.0, 0.0]]
                    .map(Edge::Line)
                    .to_vec(),
            }],
            advance_ems: 0.6,
        })
    }

    /// A UI runtime string block: twelve bytes of header, then the text and
    /// its NUL, in words so that it is aligned like the title's.
    fn block(text: &[u8]) -> Vec<u64> {
        let mut bytes = vec![0u8; 12];
        bytes.extend(text);
        bytes.push(0);
        bytes.resize(bytes.len().next_multiple_of(8), 0);
        let (words, _) = bytes.as_chunks::<8>();
        words.iter().map(|word| u64::from_le_bytes(*word)).collect()
    }

    fn string(block: &[u64]) -> UiString {
        UiString(block.as_ptr().addr())
    }

    #[test]
    fn an_address_in_memory_gives_its_address_length_and_tag() {
        assert_eq!(
            InMemory::parse("memory:$00000000DEADBEEF,300,0:tag-one"),
            Some(InMemory {
                address: 0xDEAD_BEEF,
                len: 300,
                tag: "tag-one",
            })
        );
    }

    #[test]
    fn other_addresses_are_not_in_memory() {
        for text in [
            "disk:/our/movie",
            "memory:$0000000000000000,10,0:tag",
            "memory:$00000000DEADBEEF,0,0:tag",
            "memory:$00000000DEADBEEF,7,0:tag",
            "memory:$00000000DEADBEEF,ten,0:tag",
            "memory:$00000000DEADBEEF,10,0",
            "memory:$XYZ,10,0:tag",
        ] {
            assert_eq!(InMemory::parse(text), None, "{text}");
        }
        let too_large = format!("memory:$00000000DEADBEEF,{},0:tag", LARGEST_MOVIE_BYTES + 1);
        assert_eq!(InMemory::parse(&too_large), None);
        assert!(InMemory::parse("memory:$00000000DEADBEEF,8,0:tag").is_some());
    }

    /// Our answer is the store's own form, so the title's reader takes it,
    /// and it names our tag rather than the store's.
    #[test]
    fn our_address_text_parses_back_to_our_movie() {
        let movie = [1u8; 9];

        let text = address_text(&movie, "our.movie").unwrap();

        assert_eq!(
            InMemory::parse(text.to_str().unwrap()),
            Some(InMemory {
                address: movie.as_ptr().addr(),
                len: 9,
                tag: "mix:our.movie",
            })
        );
    }

    #[test]
    fn a_string_gives_its_text_whatever_its_flag_bits() {
        let block = block(b"memory:$1,2,0:tag");

        // SAFETY: the block is ours and ends in a NUL.
        let read = unsafe { UiText::read(UiString(block.as_ptr().addr() | 2)) };

        assert_eq!(read.as_ref().map(UiText::as_str), Some("memory:$1,2,0:tag"));
    }

    #[test]
    fn a_null_an_empty_an_overlong_or_a_wrapping_string_gives_nothing() {
        let empty = block(b"");
        let longest = block(&[b'a'; TEXT_BUFFER_BYTES - 1]);
        let overlong = block(&[b'a'; TEXT_BUFFER_BYTES]);

        // SAFETY: a null string and one whose text would start past the end
        // of the address space are not read; the blocks are ours, end in a
        // NUL and are read no further than it.
        let read = unsafe {
            [
                UiText::read(UiString(1)).is_some(),
                UiText::read(UiString(usize::MAX)).is_some(),
                UiText::read(string(&empty)).is_some(),
                UiText::read(string(&longest)).is_some(),
                UiText::read(string(&overlong)).is_some(),
            ]
        };

        assert_eq!(read, [false, false, false, true, false]);
    }

    #[test]
    fn only_two_kinds_of_request_are_acted_on() {
        assert_eq!(Request::try_from(0), Ok(Request::HandedOver));
        assert_eq!(Request::try_from(3), Ok(Request::LoadedByAMovie));
        for kind in [1, 2, 4, u32::MAX] {
            assert_eq!(Request::try_from(kind), Err(kind));
        }
    }

    /// A movie of its own, so that the redrawn copies this test and the
    /// others keep do not meet: one extra shape changes its bytes.
    fn own_movie(marker: u16) -> Vec<u8> {
        let mut parts = parts(&known_icons());
        parts.shapes.push(marker);
        parts.movie()
    }

    /// The probe's line: the kind, the movie asked for, the tag the store
    /// answered with and the layer, which is what a run reads to tell a car
    /// door from a pause menu.
    #[test]
    fn the_signal_probe_names_the_request_and_the_layer() {
        assert_eq!(
            request_line(3, "gamepad_icons.gfx", "UI:mem:1", Layer::OnFoot),
            "input signal: prompts kind=3 name=\"gamepad_icons.gfx\" tag=\"UI:mem:1\" layer=\"On foot\""
        );
        assert_eq!(
            request_line(0, "", "UI:mem:2", Layer::Driving),
            "input signal: prompts kind=0 name=\"\" tag=\"UI:mem:2\" layer=\"Driving\""
        );
    }

    #[test]
    fn the_same_movie_handed_over_twice_is_drawn_once() {
        let movie = own_movie(9001).into_boxed_slice();
        let asked = Cell::new(0);
        let counting = |character| {
            asked.set(asked.get() + 1);
            square(character)
        };

        let first = redrawn(movie.clone(), Device::Keys, Layer::OnFoot, &counting).unwrap();
        let second = redrawn(movie, Device::Keys, Layer::OnFoot, &counting).unwrap();

        // The second handing over drew nothing: the copy is the same one.
        assert_eq!(first, second);
        assert!(asked.get() > 0);
        let asked_before = asked.get();
        let third = redrawn(
            own_movie(9001).into_boxed_slice(),
            Device::Keys,
            Layer::OnFoot,
            &counting,
        )
        .unwrap();
        assert_eq!(third, first);
        assert_eq!(asked.get(), asked_before);
    }

    #[test]
    fn a_movie_that_is_not_the_icon_movie_is_remembered_as_refused() {
        // A `GFX` header and nothing else: no icons, no classes.
        let mut movie = b"GFX\x0b\0\0\0\0".to_vec();
        movie.extend([0; 5]);
        let len = u32::try_from(movie.len()).unwrap().to_le_bytes();
        movie[4..8].copy_from_slice(&len);

        assert_eq!(
            redrawn(
                movie.clone().into_boxed_slice(),
                Device::Keys,
                Layer::OnFoot,
                &square
            ),
            None
        );
        // And not tried again: the second answer is `None` without asking
        // for a glyph.
        let asked = Cell::new(0);
        let counting = |character| {
            asked.set(asked.get() + 1);
            square(character)
        };
        assert_eq!(
            redrawn(
                movie.into_boxed_slice(),
                Device::Keys,
                Layer::OnFoot,
                &counting
            ),
            None
        );
        assert_eq!(asked.get(), 0);
    }

    /// The store's tag, address and length name one entry: a movie under
    /// another tag is not our copy, and one handed over under the tag we have
    /// ends it there.
    #[test]
    fn an_entry_is_keyed_by_its_tag_address_and_length() {
        let movie = own_movie(9002);
        let memory = InMemory {
            address: movie.as_ptr().addr(),
            len: movie.len(),
            tag: "tag-one",
        };
        let drawn = redrawn(
            movie.clone().into_boxed_slice(),
            Device::Keys,
            Layer::OnFoot,
            &square,
        )
        .unwrap();

        assert_eq!(served(&memory), None);
        store(&memory, Some(drawn));
        assert_eq!(served(&memory), Some(drawn));

        let other_tag = InMemory {
            tag: "tag-two",
            ..memory
        };
        assert_eq!(served(&other_tag), None);
        let other_address = InMemory {
            address: memory.address + 8,
            ..memory
        };
        assert_eq!(served(&other_address), None);
        let other_len = InMemory {
            len: memory.len - 1,
            ..memory
        };
        assert_eq!(served(&other_len), None);

        // The store replaced that tag's movie with one we have no copy of.
        store(&other_tag, None);
        assert_eq!(served(&memory), Some(drawn));
        let second = redrawn(
            own_movie(9003).into_boxed_slice(),
            Device::Keys,
            Layer::OnFoot,
            &square,
        )
        .unwrap();
        store(&memory, Some(second));
        assert_eq!(served(&memory), Some(second));
    }

    /// A pad keeps the title's pictures: the movie is not redrawn for it, and
    /// the store's answer stands.
    #[test]
    fn a_pad_hands_back_the_titles_own_movie() {
        let movie = own_movie(9004);

        assert_eq!(
            redrawn(
                movie.into_boxed_slice(),
                Device::Pad,
                Layer::OnFoot,
                &square
            ),
            None
        );
    }

    /// The two layers are two pictures of one movie: a car's copy is not the
    /// pavement's, so which was drawn is visible in what is answered.
    #[test]
    fn each_layer_has_its_own_copy_of_the_movie() {
        let movie = own_movie(9005);

        let on_foot = redrawn(
            movie.clone().into_boxed_slice(),
            Device::Keys,
            Layer::OnFoot,
            &square,
        )
        .unwrap();
        let driving = redrawn(
            movie.into_boxed_slice(),
            Device::Keys,
            Layer::Driving,
            &square,
        )
        .unwrap();

        assert_ne!(on_foot, driving);
    }

    static ASSIGNED: Mutex<Vec<String>> = Mutex::new(Vec::new());

    /// A stand-in for the title's string assignment: it records the text.
    unsafe extern "system" fn assign_string(_: *mut UiString, text: *const c_char) {
        // SAFETY: the hook passes NUL-terminated text.
        let text = unsafe { CStr::from_ptr(text) }.to_str().unwrap().to_owned();
        ASSIGNED.lock().unwrap().push(text);
    }

    /// A stand-in for the title's function: the answer is the address its
    /// first argument names.
    unsafe extern "system" fn build_address(
        this: *mut c_void,
        out: *mut UiString,
        _: *const Location,
    ) -> u64 {
        // SAFETY: the test passes a live answer slot.
        unsafe { out.write(UiString(this.addr())) };
        0
    }

    #[test]
    fn a_movie_loaded_by_name_is_answered_with_our_copy_and_its_name() {
        assert!(title_for(build_address, assign_string));
        let title = super::TITLE.get().unwrap();
        let name = block(b"our.movie");
        let movie = own_movie(9006);
        let memory = InMemory {
            address: movie.as_ptr().addr(),
            len: movie.len(),
            tag: "tag-one",
        };
        let drawn = redrawn(
            movie.into_boxed_slice(),
            Device::Keys,
            Layer::OnFoot,
            &square,
        )
        .unwrap();
        store(&memory, Some(drawn));

        let mut out = UiString(0);
        serve(title, &raw mut out, string(&name), &memory);

        let assigned = std::mem::take(&mut *ASSIGNED.lock().unwrap());
        assert_eq!(assigned.len(), 1);
        let ours = InMemory::parse(&assigned[0]).unwrap();
        assert_eq!(ours.tag, "mix:our.movie");
        assert_eq!(ours.address, drawn.as_ptr().addr());
        assert_eq!(ours.len, drawn.len());

        // A movie the store no longer keeps there is not answered.
        let gone = InMemory {
            tag: "tag-two",
            ..memory
        };
        serve(title, &raw mut out, string(&name), &gone);
        assert!(ASSIGNED.lock().unwrap().is_empty());
    }

    /// The hook is placed only where the pointer aims at the title's code and
    /// the string assignment lies there too: another build's data, or a
    /// pointer that is not a function, keeps the pad pictures.
    #[test]
    fn only_a_pointer_into_the_titles_code_is_hooked() {
        // This build's `.text`: RVA 0x1000 of 0x5f3f966 bytes.
        let text = 0x1000..0x5f4_0966;
        // The pointer this build has there, and the assignment's offset.
        assert_eq!(check(0x1a3_0040, 0xeb_ba60, &text), Ok(()));
        for pointer in [0, 0x62f_3388, text.end, text.start - 1] {
            assert_eq!(
                check(pointer, 0xeb_ba60, &text),
                Err(super::Refused::NotInCode(pointer)),
                "{pointer:#x}"
            );
        }
        assert_eq!(
            check(0x1a3_0040, text.end, &text),
            Err(super::Refused::AssignNotInCode)
        );
    }

    /// Only the movie the title handed over is redrawn: the icons of a movie
    /// that is not the icon movie keep their picture.
    #[test]
    fn another_movie_is_never_drawn() {
        let not_icons = icon_movie(&[(3, vec![1, 2])]);

        assert_eq!(
            redrawn(
                not_icons.into_boxed_slice(),
                Device::Keys,
                Layer::OnFoot,
                &square
            ),
            None
        );
    }
}
