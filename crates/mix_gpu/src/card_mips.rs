//! mac: `MIX_CARD_MIPS_TRACK` (off by default): a title texture the card
//! wrote some subresources of keeps those and takes the others from title
//! memory again when that memory changes.
//!
//! Without it, any card write makes the whole texture the card's for good
//! ([`crate::metal::texture`]'s `gpu_written`): its title memory is never read
//! again. A streamer that makes a texture, copies its resident small mips into
//! it on the card and then writes the large ones into title memory left those
//! as they were at the copy — zeros or the previous texture's — for the rest of
//! the run: a zero normal map turns a sunlit surface dark with its albedo
//! intact, a surface that goes dark after a load and never comes back.
//!
//! Every card write is noted by subresource, switch on or off. With the switch
//! on, a texture whose card writes cover some of its subresources is uploaded
//! as any title texture is (staged, checked for changes by the write watch or
//! the sampled checksum), and only the subresources the card wrote are left
//! alone. A whole write (`CopyResource`, an upscaler's or an external output),
//! or one this cannot name the subresource of, keeps the old rule for that
//! texture.
//!
//! Logged: `card mips: uploads` once a second while any happen, and up to
//! [`EXAMPLES`] `card mips: texture` lines (the subresources the card owns).
//!
//! Plain std, so its rules' tests run everywhere.

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

/// Subresources past this are not tracked: a write there makes the texture the
/// card's whole.
pub(crate) const MOST: u32 = 64 * 32;
/// `card mips: texture` lines in a run.
const EXAMPLES: u64 = 48;

/// Whether `MIX_CARD_MIPS_TRACK=1` is enabled.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("MIX_CARD_MIPS_TRACK");
        if on {
            tracing::info!(
                "MIX_CARD_MIPS_TRACK=1: a texture the card wrote some mips of takes the others from title memory"
            );
        }
        on
    })
}

/// The subresources of one title texture the card has written.
#[derive(Clone, Default)]
pub(crate) struct Writes {
    /// A bit per subresource, `None` until a write names one.
    bits: Option<Arc<[u64]>>,
    /// A write that named every subresource, or one this could not name.
    whole: bool,
}

impl Writes {
    /// The card wrote all of it.
    pub(crate) fn whole(&mut self) {
        self.bits = None;
        self.whole = true;
    }

    /// The card wrote subresource `sub` (`sub` of `subresources`); one past
    /// [`MOST`], or past the texture's own count, is a write this cannot track.
    pub(crate) fn note(&mut self, sub: u32, subresources: u32) {
        if self.whole {
            return;
        }
        if sub >= MOST || (subresources > 0 && sub >= subresources) {
            self.whole();
            return;
        }
        let known = self.bits.take();
        let mut bits = match &known {
            Some(bits) if owns(bits, sub) => {
                self.bits = known;
                return;
            }
            Some(bits) => bits.to_vec(),
            None => Vec::new(),
        };
        let word = (sub / 64) as usize;
        if bits.len() <= word {
            bits.resize(word + 1, 0);
        }
        bits[word] |= 1 << (sub % 64);
        self.bits = Some(Arc::from(bits));
    }

    /// Whether the card wrote subresource `sub`.
    pub(crate) fn has(&self, sub: u32) -> bool {
        self.whole || self.bits.as_ref().is_some_and(|bits| owns(bits, sub))
    }

    /// Whether the card wrote some of it and not all: the case the switch is
    /// for. `false` for a texture no card write named.
    pub(crate) fn partly(&self) -> bool {
        !self.whole && self.bits.is_some()
    }

    /// The subresources the card wrote, for an example line.
    pub(crate) fn named(&self) -> Vec<u32> {
        match &self.bits {
            Some(bits) => (0..MOST).filter(|&s| owns(bits, s)).collect(),
            None => Vec::new(),
        }
    }
}

/// Whether `bits` holds subresource `sub`.
fn owns(bits: &[u64], sub: u32) -> bool {
    bits.get((sub / 64) as usize)
        .is_some_and(|w| w & 1 << (sub % 64) != 0)
}

/// The subresource of mip `mip` (of `mips`) and array slice `slice`: D3D12's
/// numbering, `mip + slice * mips`.
pub(crate) fn subresource(mip: u32, slice: u32, mips: u32) -> u32 {
    mip.saturating_add(slice.saturating_mul(mips.max(1)))
}

/// Whether subresource `sub` of a texture the card wrote (some of) must be
/// taken from title memory again: with the switch, every subresource the card
/// did not write; without it, none (the texture is the card's once it wrote
/// any of it, as before).
pub(crate) fn from_memory(mode_on: bool, writes: &Writes, sub: u32) -> bool {
    mode_on && !writes.has(sub)
}

/// Textures first noted as partly the card's, the frame of the last
/// `card mips: partly` line, and how many of those lines have been said.
static PARTLY: AtomicU64 = AtomicU64::new(0);
static LAST_PARTLY: AtomicU64 = AtomicU64::new(0);
static PARTLY_SAID: AtomicU64 = AtomicU64::new(0);

/// A texture was noted as partly the card's for the first time: the case the
/// switch is for, counted with the switch on or off, so a run says how often
/// it happens at all (`card mips: partly`, every 60 frames while it does).
pub(crate) fn became_partly(describe: impl FnOnce() -> String) {
    PARTLY.fetch_add(1, Relaxed);
    let frame = crate::frame::current();
    let last = LAST_PARTLY.load(Relaxed);
    if frame < last + 60 || LAST_PARTLY.compare_exchange(last, frame, Relaxed, Relaxed).is_err() {
        return;
    }
    let n = PARTLY.swap(0, Relaxed);
    if n == 0 {
        return;
    }
    if PARTLY_SAID.fetch_add(1, Relaxed) < 8 {
        tracing::info!(frame, textures = n, example = %describe(), "card mips: partly (textures the card wrote some subresources of since the last line)");
    } else {
        tracing::info!(frame, textures = n, "card mips: partly (textures the card wrote some subresources of since the last line)");
    }
}

/// Uploads recorded with subresources skipped, subresources copied, and
/// subresources skipped.
static COUNTS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// The frame of the last `card mips: uploads` line.
static LAST: AtomicU64 = AtomicU64::new(0);
/// `card mips: texture` lines said.
static SAID: AtomicU64 = AtomicU64::new(0);
static TOLD: AtomicBool = AtomicBool::new(false);

/// An upload of a partly card-written texture was recorded: `copied`
/// subresources from title memory, `skipped` the card owns.
pub(crate) fn uploaded(copied: u64, skipped: u64, describe: impl FnOnce() -> String) {
    if copied == 0 && skipped == 0 {
        return;
    }
    COUNTS[0].fetch_add(1, Relaxed);
    COUNTS[1].fetch_add(copied, Relaxed);
    COUNTS[2].fetch_add(skipped, Relaxed);
    if !TOLD.swap(true, Relaxed) {
        tracing::info!(
            "card mips: a texture the card wrote some subresources of is uploaded again from title memory for the others (MIX_CARD_MIPS_TRACK=1)"
        );
    }
    if SAID.load(Relaxed) < EXAMPLES && SAID.fetch_add(1, Relaxed) < EXAMPLES {
        tracing::info!(
            texture = %describe(),
            copied,
            skipped,
            "card mips: texture (the card's subresources kept, the others uploaded from title memory)"
        );
    }
    let frame = crate::frame::current();
    let last = LAST.load(Relaxed);
    if frame >= last + 60 && LAST.compare_exchange(last, frame, Relaxed, Relaxed).is_ok() {
        tracing::info!(
            frame,
            uploads = COUNTS[0].swap(0, Relaxed),
            copied = COUNTS[1].swap(0, Relaxed),
            skipped = COUNTS[2].swap(0, Relaxed),
            "card mips: uploads (since the last line, of textures the card wrote some subresources of)"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_off_by_default() {
        assert!(!on());
    }

    #[test]
    fn a_texture_the_card_wrote_some_mips_of_keeps_those_and_takes_the_others() {
        // A streamer copies mips 8..12 of a 12-mip texture on the card, then
        // writes the large mips into title memory.
        let mut writes = Writes::default();
        for mip in 8..12 {
            writes.note(subresource(mip, 0, 12), 12);
        }
        assert!(writes.partly(), "the card wrote some of it");
        for mip in 0..12 {
            let sub = subresource(mip, 0, 12);
            assert_eq!(writes.has(sub), mip >= 8, "mip {mip} the card's");
            assert_eq!(
                from_memory(true, &writes, sub),
                mip < 8,
                "with the switch, mip {mip} is taken from title memory exactly when the card did not write it"
            );
            assert!(
                !from_memory(false, &writes, sub),
                "without it nothing is: the whole texture is the card's (mip {mip})"
            );
        }
        assert_eq!(writes.named(), vec![8, 9, 10, 11]);
    }

    #[test]
    fn array_slices_are_subresources_too() {
        // Two slices of three mips: slice 1's mip 0 is subresource 3.
        let mut writes = Writes::default();
        writes.note(subresource(0, 1, 3), 6);
        assert_eq!(writes.named(), vec![3]);
        assert!(from_memory(true, &writes, 0), "slice 0 is title memory's");
        assert!(!from_memory(true, &writes, 3), "slice 1's mip 0 is the card's");
    }

    #[test]
    fn a_whole_or_unnamed_write_keeps_the_old_rule() {
        let mut writes = Writes::default();
        writes.note(0, 12);
        writes.whole();
        assert!(!writes.partly());
        assert!(!from_memory(true, &writes, 5), "a whole write stays whole");

        let mut untracked = Writes::default();
        // A subresource this cannot track: the texture is the card's whole.
        untracked.note(MOST, 0);
        assert!(!untracked.partly());
        assert!(!from_memory(true, &untracked, 1));

        let mut past = Writes::default();
        past.note(13, 12);
        assert!(!past.partly(), "a subresource past the texture's own count");

        let none = Writes::default();
        assert!(!none.partly(), "no card write named it");
        assert!(from_memory(true, &none, 0), "so title memory is its own");
    }

    #[test]
    fn every_subresource_written_is_the_cards() {
        let mut writes = Writes::default();
        for mip in 0..4 {
            writes.note(subresource(mip, 0, 4), 4);
        }
        assert!(writes.partly());
        assert!((0..4).all(|m| !from_memory(true, &writes, m)));
        // The same subresource again changes nothing.
        let before = writes.clone();
        writes.note(0, 4);
        assert_eq!(writes.named(), before.named());
    }
}
