//! macOS port: a probe that logs every Scaleform movie the title's UI store
//! hands over, and dumps it (`MIX_PROMPTS_PROBE=<folder>`).
//!
//! Grand Theft Auto VI 1.0.2.1 (b99f876b...) asks one title function,
//! through the pointer at +0x62f3388, for the address of every movie its UI
//! runtime loads, and its streaming store answers with the movie it has just
//! read: `memory:$<address, hex>,<length>,<number>:<tag>`. The prompt
//! pictures ("press Y") are shapes inside one of those movies, so what the
//! prompt port needs to know first is whether the title reads that movie
//! once at start, or again when the pause menu opens or a vehicle is
//! entered. Nothing outside the title shows that.
//!
//! [`at_start`] puts [`movie_address`] in that pointer. Our function calls
//! the title's own, reads the request record beside it and the answer the
//! title has given, logs one line per movie
//!
//! ```text
//! prompts probe: kind=<n> name="<name>" movie=<address> len=<bytes> tag="<tag>" blake3=<hash>
//! ```
//!
//! and writes that movie's bytes to `<folder>/<hash>-<bytes>.gfx`, once per
//! distinct hash, when it is a `GFX` (or `CFX`) movie of 256 KiB or less.
//! `strings` on the dump identifies it (`Main_Button_30` is the marker), so
//! no movie parser is needed to use the answer.
//!
//! Nothing is substituted: the title gets its own answer, so the probe
//! cannot change what is drawn. Every read it makes is checked against the
//! pages it lies in first, so a pointer of another build costs a missing
//! line, never a crash. Off unless the switch names a folder, and the folder
//! must lie outside this source tree (the dumps are the game's, and stay
//! outside the repository: docs/asset-policy.md).
//!
//! Only offsets and short byte patterns of the build are stored here
//! (docs/asset-policy.md).

#[cfg(any(windows, test))]
use std::ops::Range;
#[cfg(any(windows, test))]
use std::path::{Path, PathBuf};
use std::sync::Mutex;
#[cfg(windows)]
use std::sync::OnceLock;

#[cfg(any(windows, test))]
use mix_pe::SectionInfo;

/// The switch: the folder to dump to. Unset, empty or `0`: the probe is off.
pub const SWITCH: &str = "MIX_PROMPTS_PROBE";

/// How the BLAKE3 (hex) of the executable the offset is for starts.
const BUILD: &str = "b99f876b74d4a77f";

/// The RVA, in `.rdata`, of the 8-byte pointer that holds the address of the
/// title's movie address builder: the function the UI runtime asks for the
/// address of every movie it loads. Its neighbours are function pointers of
/// the same array.
const SLOT: u32 = 0x062f_3388;

/// The largest movie read, hashed and dumped: the icon movie is 28 KB, and a
/// larger one costs a read of it on the loading thread for nothing.
const LARGEST_MOVIE_BYTES: usize = 256 << 10;

/// The bytes of a movie's header: its magic and its length.
const HEADER_BYTES: usize = 8;

/// The bytes a UI string's text is read into: 511 and its NUL at most.
const TEXT_BUFFER_BYTES: usize = 512;

/// A UI runtime string is a pointer to a block, with flags in these low bits
/// (seen in the strings the title passes, Series 1.0.2.1).
const STRING_FLAG_MASK: usize = 3;

/// Where the text starts in a string's block, after a size and a count (seen
/// there too).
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

const _: () =
    assert!(std::mem::offset_of!(Location, kind) == 0 && std::mem::offset_of!(Location, name) == 8);

/// Why the probe stays off. Each is one line's worth of reason in the
/// start-up log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    /// The executable is not the one the offset is for.
    AnotherBuild,
    /// The pointer at [`SLOT`] does not aim at the title's own code: another
    /// build's pointer, or something that is not a function.
    NotInText(u64),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AnotherBuild => {
                f.write_str("not the build it was written for (another executable)")
            }
            Self::NotInText(pointer) => write!(
                f,
                "the pointer at +{SLOT:#x} is {pointer:#x}, which is not the title's code"
            ),
        }
    }
}

/// The folder to dump into, from the switch's value: `None` when the probe is
/// off (unset, empty, or `0`).
#[cfg(any(windows, test))]
pub fn asked(value: Option<String>) -> Option<PathBuf> {
    let folder = value?.trim().to_owned();
    (!folder.is_empty() && folder != "0").then(|| PathBuf::from(folder))
}

/// The address range of the title's code in the image of `sections` mapped at
/// `base`: `.text`, where the function [`SLOT`] points at lives.
#[cfg(any(windows, test))]
fn text_range(base: u64, sections: &[SectionInfo]) -> Option<Range<u64>> {
    let text = sections
        .iter()
        .find(|section| section.name.starts_with(".text"))?;
    let start = base.checked_add(u64::from(text.rva))?;
    Some(start..start.checked_add(u64::from(text.virtual_size))?)
}

/// Whether the probe may be installed: the executable must be the one the
/// slot's offset is for, and the pointer there must aim at the title's code.
/// Anything else leaves the title as it was.
#[cfg(any(windows, test))]
fn decide(build: &str, pointer: u64, text: &Range<u64>) -> Result<(), Refusal> {
    let known = build
        .get(..BUILD.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(BUILD));
    if !known {
        return Err(Refusal::AnotherBuild);
    }
    if !text.contains(&pointer) {
        return Err(Refusal::NotInText(pointer));
    }
    Ok(())
}

/// The line logged for one movie.
#[cfg(any(windows, test))]
fn line(kind: u32, name: &str, address: usize, len: usize, tag: &str, digest: &str) -> String {
    format!(
        "prompts probe: kind={kind} name=\"{name}\" movie={address:#x} len={len} tag=\"{tag}\" blake3={digest}"
    )
}

/// The file a movie is dumped as: its hash and length, so two runs' dumps of
/// the same movie have the same name and different movies never share one.
#[cfg(any(windows, test))]
fn dump_name(digest: &str, len: usize) -> String {
    format!("{digest}-{len}.gfx")
}

/// Whether the header of a movie of `len` bytes names one: `GFX` and the
/// length the header itself gives, or `CFX`, whose bytes are compressed and
/// whose length field is not the size in memory.
#[cfg(any(windows, test))]
fn names_movie(header: &[u8; HEADER_BYTES], len: usize) -> bool {
    match *header {
        [b'G', b'F', b'X', a, b, c, d, _] => {
            usize::try_from(u32::from_le_bytes([a, b, c, d])) == Ok(len)
        }
        [b'C', b'F', b'X', ..] => true,
        _ => false,
    }
}

/// The text of a UI string's block, from the bytes read around it: up to the
/// first NUL, which must be there, and UTF-8, and not empty.
#[cfg(any(windows, test))]
fn text_of(bytes: &[u8]) -> Option<&str> {
    let end = bytes.iter().position(|&byte| byte == 0)?;
    let text = std::str::from_utf8(bytes.get(..end)?).ok()?;
    (!text.is_empty()).then_some(text)
}

/// The text of a movie's answer as the store writes it:
/// `memory:$<address, hex>,<length>,<number>:<tag>`.
#[derive(Debug, PartialEq, Eq)]
struct InMemory<'a> {
    address: usize,
    len: usize,
    tag: &'a str,
}

impl<'a> InMemory<'a> {
    /// `None` when the text names no movie: another scheme, another shape, a
    /// null address, or fewer bytes than a movie's header.
    #[cfg(any(windows, test))]
    fn parse(text: &'a str) -> Option<Self> {
        let (fields, tag) = text.strip_prefix("memory:$")?.split_once(':')?;
        let mut fields = fields.split(',');
        let address = usize::from_str_radix(fields.next()?, 16).ok()?;
        let len: usize = fields.next()?.parse().ok()?;
        fields.next()?;
        (address != 0 && len >= HEADER_BYTES).then_some(Self { address, len, tag })
    }
}

/// Writes a movie to the folder once per distinct hash, and says so.
#[cfg(any(windows, test))]
fn dump(folder: &Path, digest: &str, movie: &[u8]) {
    {
        let Ok(dumped) = DUMPED.lock() else { return };
        if dumped.iter().any(|seen| seen == digest) {
            return;
        }
    }
    let path = folder.join(dump_name(digest, movie.len()));
    match std::fs::write(&path, movie) {
        Ok(()) => {
            if let Ok(mut dumped) = DUMPED.lock() {
                dumped.push(digest.to_owned());
            }
            tracing::info!(path = %path.display(), "prompts probe: dumped");
        }
        Err(why) => tracing::warn!(
            path = %path.display(),
            %why,
            "prompts probe: the dump cannot be written"
        ),
    }
}

/// The title's own movie address builder: `(this, out, location)`. Its
/// return is passed on as it comes: the caller's use of it is the title's,
/// not this probe's business.
#[cfg(windows)]
type BuildAddress =
    unsafe extern "system" fn(*mut std::ffi::c_void, *mut UiString, *const Location) -> u64;

/// The title's function, and the folder to dump to: both set before the
/// pointer that calls it is replaced.
#[cfg(windows)]
static TITLE: OnceLock<BuildAddress> = OnceLock::new();
#[cfg(windows)]
static FOLDER: OnceLock<PathBuf> = OnceLock::new();

/// The hashes dumped so far: one file per distinct movie.
static DUMPED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// `N` bytes at `at`, or `None` when a page they lie in is not committed and
/// readable: a wild or half-mapped pointer is a missing line, not a fault.
#[cfg(windows)]
fn read<const N: usize>(at: usize) -> Option<[u8; N]> {
    crate::crash::read_guarded(at, N).try_into().ok()
}

/// The `usize` at `at`, or `None` when its page cannot be read.
#[cfg(windows)]
fn usize_at(at: usize) -> Option<usize> {
    read::<8>(at).map(usize::from_le_bytes)
}

/// The text of a UI runtime string, or `None` when its block cannot be read
/// or holds no NUL-terminated UTF-8 text.
#[cfg(windows)]
fn ui_text(string: UiString) -> Option<String> {
    let block = string.0 & !STRING_FLAG_MASK;
    let at = block.checked_add(STRING_TEXT_OFFSET_BYTES)?;
    // A block near the end of the address space would wrap the read's end.
    at.checked_add(TEXT_BUFFER_BYTES)?;
    text_of(&crate::crash::read_guarded(at, TEXT_BUFFER_BYTES)).map(str::to_owned)
}

/// The bytes of the movie an answer names, or `None` when they are larger
/// than this reads or do not start like a movie.
#[cfg(windows)]
fn movie_bytes(memory: &InMemory<'_>) -> Option<Vec<u8>> {
    if memory.len > LARGEST_MOVIE_BYTES {
        return None;
    }
    // A movie near the end of the address space would wrap the read's end.
    memory.address.checked_add(memory.len)?;
    let header: [u8; HEADER_BYTES] = read(memory.address)?;
    if !names_movie(&header, memory.len) {
        return None;
    }
    let movie = crate::crash::read_guarded(memory.address, memory.len);
    (movie.len() == memory.len).then_some(movie)
}

/// Logs the request the title has just answered, and dumps the movie the
/// first time its hash is seen. Nothing here may disturb the caller: a record
/// or a string that cannot be read is a missing line, and no answer is ever
/// changed.
#[cfg(windows)]
fn probed(out: *mut UiString, location: *const Location) {
    let Some(folder) = FOLDER.get() else { return };
    if out.is_null() || location.is_null() {
        return;
    }
    let at = location as usize;
    let (Some(kind), Some(name), Some(answer)) = (
        read::<4>(at),
        usize_at(at + std::mem::offset_of!(Location, name)),
        usize_at(out as usize),
    ) else {
        return;
    };
    let (Some(name), Some(answer)) = (ui_text(UiString(name)), ui_text(UiString(answer))) else {
        return;
    };
    let Some(memory) = InMemory::parse(&answer) else {
        return;
    };
    let Some(movie) = movie_bytes(&memory) else {
        return;
    };
    let digest = blake3::hash(&movie).to_hex().to_string();
    tracing::info!(
        "{}",
        line(
            u32::from_le_bytes(kind),
            &name,
            memory.address,
            memory.len,
            memory.tag,
            &digest
        )
    );
    dump(folder, &digest, &movie);
}

/// The title's movie address builder, with a line logged and a dump written
/// for every movie it answers with. The UI runtime calls it from any thread
/// that loads a movie; the title's own function answers, as it would have.
#[cfg(windows)]
extern "system" fn movie_address(
    this: *mut std::ffi::c_void,
    out: *mut UiString,
    location: *const Location,
) -> u64 {
    let Some(build_address) = TITLE.get().copied() else {
        return 0;
    };
    // SAFETY: the title's own function, with the caller's own arguments.
    let answer = unsafe { build_address(this, out, location) };
    probed(out, location);
    answer
}

/// Puts [`movie_address`] in the title's pointer, once the pointer is known to
/// be one of this build's code, and takes the folder the dumps go to. Before
/// any title thread runs. Returns the title's own function address.
#[cfg(windows)]
fn install(base: u64, sections: &[SectionInfo], build: &str, folder: &Path) -> Result<u64, String> {
    let text = text_range(base, sections).ok_or("the image has no .text section")?;
    let slot = base
        .checked_add(u64::from(SLOT))
        .ok_or("the slot is outside the image")?;
    let pointer = usize_at(slot as usize)
        .ok_or_else(|| format!("the pointer at +{SLOT:#x} cannot be read"))?;
    decide(build, pointer as u64, &text).map_err(|refusal| refusal.to_string())?;
    mix_core::ensure_outside_repo(folder).map_err(|why| why.to_string())?;
    std::fs::create_dir_all(folder)
        .map_err(|why| format!("{} cannot be made: {why}", folder.display()))?;
    // SAFETY: the pointer is checked to lie in the image's code, which is a
    // function of the signature the UI runtime calls it with (the build's
    // own, by the offset's check above and by `decide`).
    let build_address: BuildAddress = unsafe { std::mem::transmute(pointer) };
    if TITLE.set(build_address).is_err() || FOLDER.set(folder.to_path_buf()).is_err() {
        return Err("the probe was installed twice".into());
    }
    let old = (pointer as u64).to_le_bytes();
    let hook: BuildAddress = movie_address;
    let new = (hook as usize as u64).to_le_bytes();
    // SAFETY: the image's own data, written before any title thread runs;
    // `detour::patch` compares the bytes it replaces and gives the page its
    // protection back.
    unsafe { crate::detour::patch(slot as usize, &old, &new) }.map_err(|why| why.to_string())?;
    Ok(pointer as u64)
}

/// Installs the probe on the image of `sections` mapped at `base` if it is
/// the build this was written for, and returns what to print at start-up.
#[cfg(windows)]
pub fn at_start(base: u64, sections: &[SectionInfo], build: &str, folder: &Path) -> String {
    match install(base, sections, build, folder) {
        Ok(pointer) => format!(
            "on: every movie the UI store hands over is logged and dumped to {}, +{SLOT:#x} -> +{:#x}; nothing is substituted",
            folder.display(),
            pointer - base
        ),
        Err(why) => format!("not applied: {why}; the title is unchanged"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The BLAKE3 the code knows the build by (mix_game), in full.
    const KNOWN: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

    /// A `.text` section as the build has it: RVA 0x1000, 0x05f3_f966 bytes,
    /// so the title's code ends at 0x5f40966.
    fn sections() -> Vec<SectionInfo> {
        let section = |name: &str, rva: u32, virtual_size: u32| SectionInfo {
            name: name.into(),
            rva,
            virtual_size,
            file_offset: 0,
            file_size: 0,
            characteristics: 0,
        };
        vec![
            section(".text", 0x1_000, 0x05f3_f966),
            section(".rdata", 0x05f4_1000, 0x08a0_0c0c),
        ]
    }

    fn movie(len: usize, magic: [u8; 3]) -> Vec<u8> {
        let mut movie = vec![0u8; len];
        movie[..3].copy_from_slice(&magic);
        movie[3..7].copy_from_slice(&u32::try_from(len).unwrap().to_le_bytes());
        movie
    }

    #[test]
    fn the_switch_is_off_without_a_folder() {
        assert_eq!(asked(None), None);
        assert_eq!(asked(Some(String::new())), None);
        assert_eq!(asked(Some("   ".into())), None);
        assert_eq!(asked(Some("0".into())), None);
        assert_eq!(
            asked(Some(" ~/MIXVI-runs/kbm/prompts ".into())),
            Some(PathBuf::from("~/MIXVI-runs/kbm/prompts"))
        );
    }

    /// The pointer at the slot is one of the title's own functions
    /// (+0x1a30040 in this build), so it lies in `.text` and the probe goes
    /// in. `.text` ends where the section says, at 0x05f3_f966.
    #[test]
    fn a_pointer_into_the_titles_code_is_installed() {
        let base = 0x7ff6_0000_0000u64;
        let text = text_range(base, &sections()).unwrap();
        assert_eq!(text, base + 0x1_000..base + 0x05f4_0966);
        assert_eq!(decide(KNOWN, base + 0x01a3_0040, &text), Ok(()));
        assert_eq!(decide(KNOWN, text.start, &text), Ok(()));
        assert_eq!(decide(KNOWN, text.end - 1, &text), Ok(()));
    }

    /// A pointer anywhere but the title's own code, and one that is the
    /// image's data or null, keep the probe off: nothing is written and the
    /// title is not called differently.
    #[test]
    fn a_pointer_outside_the_titles_code_keeps_the_probe_off() {
        let base = 0x7ff6_0000_0000u64;
        let text = text_range(base, &sections()).unwrap();
        for pointer in [0, base + 0x62f_3388, text.end, text.start - 1] {
            assert_eq!(
                decide(KNOWN, pointer, &text),
                Err(Refusal::NotInText(pointer)),
                "{pointer:#x}"
            );
        }
    }

    /// Another executable has another function at the slot (or none), so the
    /// probe stays off whatever the pointer says.
    #[test]
    fn another_build_keeps_the_probe_off() {
        let base = 0x7ff6_0000_0000u64;
        let text = text_range(base, &sections()).unwrap();
        let other = "0000000000000000000000000000000000000000000000000000000000000000";
        assert_eq!(
            decide(other, base + 0x01a3_0040, &text),
            Err(Refusal::AnotherBuild)
        );
        assert_eq!(decide("", text.start, &text), Err(Refusal::AnotherBuild));
        // The known build's hash is compared as a prefix, in either case.
        assert_eq!(decide(&KNOWN.to_uppercase(), text.start, &text), Ok(()));
    }

    /// An image without `.text` has nothing the slot could point into.
    #[test]
    fn an_image_without_text_is_refused() {
        let base = 0x7ff6_0000_0000u64;
        assert_eq!(text_range(base, &[]), None);
        assert_eq!(text_range(base, &sections()[1..]), None);
    }

    /// The line the night run greps: the kind, the name the request carried,
    /// the address and length of the movie, the store's tag, and the hash.
    #[test]
    fn one_line_names_the_movie_and_its_hash() {
        assert_eq!(
            line(
                0,
                "gamepad_icons.gfx",
                0x7ff6_0000_1234,
                28_672,
                "UI:mem:1",
                "3f2b1c",
            ),
            "prompts probe: kind=0 name=\"gamepad_icons.gfx\" movie=0x7ff600001234 len=28672 tag=\"UI:mem:1\" blake3=3f2b1c"
        );
        // The kind the request named is the title's, not one of ours.
        assert!(line(3, "", 0, 8, "", "00").starts_with("prompts probe: kind=3 name=\"\""));
    }

    /// The answer's own text gives the movie's address, length and tag; any
    /// other text is not a movie and is not logged.
    #[test]
    fn a_memory_answer_gives_its_address_length_and_tag() {
        assert_eq!(
            InMemory::parse("memory:$00000000DEADBEEF,28672,0:tag-one"),
            Some(InMemory {
                address: 0xdead_beef,
                len: 28_672,
                tag: "tag-one"
            })
        );
        for other in [
            "",
            "memory:$00000000DEADBEEF,28672,0",
            "memory:$0000000000000000,10,0:tag",
            "memory:$00000000DEADBEEF,7,0:tag",
            "memory:$00000000DEADBEEF,ten,0:tag",
            "memory:$XYZ,10,0:tag",
            "memory:$00000000DEADBEEF,10:tag",
            "file:$00000000DEADBEEF,10,0:tag",
        ] {
            assert_eq!(InMemory::parse(other), None, "{other:?}");
        }
        // The tag is everything after the second colon, colons included.
        assert_eq!(
            InMemory::parse("memory:$1,8,0:a:b").map(|memory| memory.tag),
            Some("a:b")
        );
    }

    /// Only a movie's bytes are dumped: an uncompressed one whose header
    /// gives its length, or a compressed one, whose length the header cannot.
    #[test]
    fn only_a_movie_is_dumped() {
        let header = |bytes: &[u8]| <[u8; HEADER_BYTES]>::try_from(&bytes[..HEADER_BYTES]).unwrap();
        let gfx = movie(28_672, *b"GFX");
        assert!(names_movie(&header(&gfx), 28_672));
        assert!(
            !names_movie(&header(&gfx), 28_671),
            "the length is the header's"
        );
        let cfx = movie(28_672, *b"CFX");
        assert!(names_movie(&header(&cfx), 28_672));
        for other in [movie(28_672, *b"SWF"), vec![0u8; HEADER_BYTES]] {
            assert!(!names_movie(&header(&other), 28_672));
        }
    }

    /// A dump is named by the movie's hash and length, so the same movie has
    /// the same name in every run and two movies never share one.
    #[test]
    fn a_dump_is_named_by_its_hash_and_length() {
        assert_eq!(dump_name("ab12", 28_672), "ab12-28672.gfx");
        assert_ne!(dump_name("ab12", 28_672), dump_name("ab12", 28_671));
        assert_ne!(dump_name("ab12", 8), dump_name("ab13", 8));
    }

    /// The same movie handed over twice is written once, and another movie
    /// is another file.
    #[test]
    fn a_movie_is_dumped_once_per_hash() {
        let folder = tempfile::tempdir().unwrap();
        let movie = movie(28_672, *b"GFX");
        dump(folder.path(), "aa11", &movie);
        let path = folder.path().join("aa11-28672.gfx");
        assert_eq!(std::fs::read(&path).unwrap(), movie);
        // What the folder holds for a movie already dumped stays as it is:
        // the second handing over of the same movie writes nothing.
        std::fs::write(&path, b"kept").unwrap();
        dump(folder.path(), "aa11", &movie);
        assert_eq!(std::fs::read(&path).unwrap(), b"kept");
        dump(folder.path(), "bb22", &movie);
        let mut names: Vec<String> = std::fs::read_dir(folder.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["aa11-28672.gfx", "bb22-28672.gfx"]);
        assert_eq!(
            std::fs::read(folder.path().join("bb22-28672.gfx")).unwrap(),
            movie
        );
    }

    /// A UI string's text is its block's text up to the NUL; a block without
    /// one, an empty one, and one that is not UTF-8 name nothing.
    #[test]
    fn a_ui_strings_text_ends_at_its_nul() {
        assert_eq!(
            text_of(b"gamepad_icons.gfx\0and more"),
            Some("gamepad_icons.gfx")
        );
        assert_eq!(text_of(b""), None);
        assert_eq!(text_of(b"no nul here"), None);
        assert_eq!(text_of(b"\0"), None);
        assert_eq!(text_of(&[0xff, 0xfe, 0]), None);
    }

    /// The block pointer's low two bits are flags, and its text starts 12
    /// bytes in.
    #[test]
    fn a_ui_string_is_read_from_its_block_and_flags() {
        assert_eq!(STRING_FLAG_MASK, 0b11);
        assert_eq!(STRING_TEXT_OFFSET_BYTES, 12);
        let block = 0x7ff6_0000_1000usize;
        assert_eq!(UiString(block | 0b10).0 & !STRING_FLAG_MASK, block);
        assert_eq!(std::mem::size_of::<Location>(), 16);
    }
}
