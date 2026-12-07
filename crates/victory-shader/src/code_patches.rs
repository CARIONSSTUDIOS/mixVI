//! Stretches of single programs' GFX10 code swapped for other code before
//! the program is decoded (`VICTORY_CODE_PATCHES=<file>`, off by default;
//! mac). The idea and the table come from larp's `by_hash::CODE`
//! (`tools/macos/larp-code-patches.py` writes the file from a larp source
//! tree): each entry fixes a program whose console code has no exact form on
//! a host of 32-lane waves, such as a wave64 program that hands out list
//! slots by electing one lane per console wave.
//!
//! The table holds words of the title's code, so it is never part of the
//! repository: the file is read at run time from the user's own copy.
//!
//! The file has one entry per line, `#` beginning a comment:
//!
//! ```text
//! <name> <code length> <FNV-1a of the code, hex> <from, hex> <to, hex> <word, hex>...
//! ```
//!
//! An entry applies to a program whose code as stored has that length and
//! FNV-1a (64-bit). Bytes `from..to` become the words, then `s_nop 0` up to
//! `to`. A program may have several entries, each its own stretch.

use std::cell::RefCell;
use std::sync::OnceLock;

const S_NOP: u32 = 0xBF80_0000;

/// One entry of the table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Patch {
    pub name: String,
    pub len: usize,
    pub fnv: u64,
    pub from: usize,
    pub to: usize,
    pub words: Vec<u32>,
}

/// The table as loaded and its identity (the file's length and FNV-1a),
/// which the translation cache keys on while the table is in use.
pub struct Table {
    pub patches: Vec<Patch>,
    pub identity: [u8; 16],
}

static TABLE: OnceLock<Option<Table>> = OnceLock::new();

thread_local! {
    /// Names of the entries applied on this thread since the last
    /// [`take_applied`].
    static APPLIED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// The FNV-1a (64-bit) of a program's code as stored: with its length, the
/// key of a [`Patch`].
pub fn code_key(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Reads the table's text. An entry that does not parse or whose stretch is
/// not inside its code, word aligned and long enough for its words is an
/// error naming its line.
pub fn parse(text: &str) -> Result<Vec<Patch>, String> {
    let mut patches = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let bad = |why: &str| format!("line {}: {why}", n + 1);
        let mut fields = line.split_whitespace();
        let name = fields.next().ok_or_else(|| bad("no name"))?.to_string();
        let mut number = |what: &str, radix: u32| {
            let field = fields.next().ok_or_else(|| bad(&format!("no {what}")))?;
            let digits = field.trim_start_matches("0x").replace('_', "");
            u64::from_str_radix(&digits, radix).map_err(|_| bad(&format!("{what} {field:?} is not a number")))
        };
        let len = number("code length", 10)? as usize;
        let fnv = number("FNV-1a", 16)?;
        let from = number("start", 16)? as usize;
        let to = number("end", 16)? as usize;
        let words = fields
            .map(|w| {
                u32::from_str_radix(&w.trim_start_matches("0x").replace('_', ""), 16)
                    .map_err(|_| bad(&format!("word {w:?} is not a 32-bit hex number")))
            })
            .collect::<Result<Vec<u32>, String>>()?;
        if !from.is_multiple_of(4) || !to.is_multiple_of(4) || from >= to || to > len {
            return Err(bad("the stretch is not inside the code on whole words"));
        }
        if words.is_empty() || words.len() * 4 > to - from {
            return Err(bad("the words do not fit the stretch"));
        }
        patches.push(Patch {
            name,
            len,
            fnv,
            from,
            to,
            words,
        });
    }
    Ok(patches)
}

/// Loads the table from `VICTORY_CODE_PATCHES` the first time it is asked
/// for. Unset or empty: none. A file that cannot be read or parsed: none,
/// and the reason (for the caller to log once).
pub fn load() -> Result<Option<&'static Table>, String> {
    static ERROR: OnceLock<String> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let path = std::env::var("VICTORY_CODE_PATCHES").ok().filter(|p| !p.is_empty())?;
        let read = std::fs::read(&path)
            .map_err(|e| format!("{path}: {e}"))
            .and_then(|bytes| {
                let text = String::from_utf8(bytes.clone()).map_err(|_| format!("{path}: not UTF-8"))?;
                let patches = parse(&text).map_err(|e| format!("{path}: {e}"))?;
                Ok(Table {
                    patches,
                    identity: identity_of(&bytes),
                })
            });
        match read {
            Ok(table) => Some(table),
            Err(e) => {
                let _ = ERROR.set(e);
                None
            }
        }
    });
    match (table, ERROR.get()) {
        (Some(t), _) => Ok(Some(t)),
        (None, Some(e)) => Err(e.clone()),
        (None, None) => Ok(None),
    }
}

fn identity_of(bytes: &[u8]) -> [u8; 16] {
    let mut id = [0u8; 16];
    id[..8].copy_from_slice(&(bytes.len() as u64).to_le_bytes());
    id[8..].copy_from_slice(&code_key(bytes).to_le_bytes());
    id
}

/// The identity of the table in use, if any.
pub fn identity() -> Option<[u8; 16]> {
    load().ok().flatten().map(|t| t.identity)
}

/// Applies `patches` to `code` (a program's code as stored); returns how
/// many applied.
pub fn apply_with(patches: &[Patch], code: &mut [u8]) -> usize {
    let (len, fnv) = (code.len(), code_key(code));
    let mut applied = 0;
    for p in patches.iter().filter(|p| p.len == len && p.fnv == fnv) {
        let words = p.words.iter().copied().chain(std::iter::repeat(S_NOP));
        for (at, word) in (p.from..p.to).step_by(4).zip(words) {
            code[at..at + 4].copy_from_slice(&word.to_le_bytes());
        }
        APPLIED.with(|a| a.borrow_mut().push(p.name.clone()));
        applied += 1;
    }
    applied
}

/// Applies the loaded table, if any, to `code`.
pub fn apply(code: &mut [u8]) -> usize {
    match load() {
        Ok(Some(table)) => apply_with(&table.patches, code),
        _ => 0,
    }
}

/// The names of the entries applied on this thread since the last call.
pub fn take_applied() -> Vec<String> {
    APPLIED.with(|a| std::mem::take(&mut *a.borrow_mut()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    #[test]
    fn a_patch_replaces_its_stretch_and_pads_with_nops_only_in_its_program() {
        let original = code(&[1, 2, 3, 4, 5, 6]);
        let fnv = code_key(&original);
        let text = format!("# a comment\nfirst 24 {fnv:x} 0x4 0x10 aa bb # trailing\n");
        let patches = parse(&text).expect("the table parses");
        assert_eq!(patches.len(), 1);
        let mut patched = original.clone();
        assert_eq!(apply_with(&patches, &mut patched), 1);
        assert_eq!(patched, code(&[1, 0xaa, 0xbb, S_NOP, 5, 6]));
        assert_eq!(take_applied(), vec!["first".to_string()]);
        // Another program of the same length is left alone.
        let mut other = code(&[9, 2, 3, 4, 5, 6]);
        assert_eq!(apply_with(&patches, &mut other), 0);
        assert_eq!(other, code(&[9, 2, 3, 4, 5, 6]));
        assert!(take_applied().is_empty());
    }

    #[test]
    fn two_stretches_of_one_program_both_apply() {
        let original = code(&[1, 2, 3, 4]);
        let fnv = code_key(&original);
        let text = format!("a 16 {fnv:x} 0 4 10\nb 16 {fnv:x} 8 c 30\n");
        let patches = parse(&text).expect("the table parses");
        let mut patched = original;
        assert_eq!(apply_with(&patches, &mut patched), 2);
        assert_eq!(patched, code(&[0x10, 2, 0x30, 4]));
        assert_eq!(take_applied().len(), 2);
    }

    #[test]
    fn entries_outside_their_code_or_too_long_are_refused() {
        assert!(parse("x 16 0 0 14 1").is_err(), "past the end");
        assert!(parse("x 16 0 2 8 1").is_err(), "not word aligned");
        assert!(parse("x 16 0 0 4 1 2").is_err(), "more words than the stretch");
        assert!(parse("x 16 0 0 4").is_err(), "no words");
        assert!(parse("x 16 zz 0 4 1").is_err(), "not hex");
        assert!(parse("").expect("empty").is_empty());
    }

    #[test]
    fn underscores_and_prefixes_in_numbers_are_read() {
        let p = parse("x 16 0x89a2_528d 0x0 0x4 0xBF80_0000").expect("parses");
        assert_eq!(p[0].fnv, 0x89a2_528d);
        assert_eq!(p[0].words, vec![S_NOP]);
    }
}
