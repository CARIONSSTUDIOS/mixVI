//! mac: `VICTORY_TEX_EPOCH` (off by default): which owner of console memory a
//! Metal texture was made for — defect 16's aliasing family (a sailboat
//! painting and a wall clock showing the outdoor sky).
//!
//! The console reuses memory: an address range holds a render target in one
//! pass and a streamed texture later, with an aliasing barrier between. On
//! Metal the two are different objects, and `metal::texture::TexKey` names an
//! address and a shape, not an owner, so the later resource's view is served
//! the earlier one's texture.
//!
//! This is the owner the key was missing: one `u64` per 64 KiB page of console
//! memory, bumped when the console says the memory changed hands — an aliasing
//! barrier, or a placed resource made over a range a texture is cached at
//! (`metal::texture::changed_hands`). A lookup asks its own page's epoch, a
//! texture answers only in the epoch it was made in, and the textures of an
//! older epoch are retired on the next miss. A render target read through a
//! shader-resource view is in the same epoch as the target (nothing bumped
//! between), so that ordinary D3D12 case keeps working.
//!
//! The pages only ever go up and are never removed, so an address's epoch is
//! monotone and the table is bounded by console memory / 64 KiB. Off, one read
//! of the switch and a zero; no allocation, no lock.
//!
//! Plain std, so its rules' tests run everywhere.

#![cfg_attr(not(windows), allow(dead_code))]

use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::RwLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// The granularity of a change of hands: every page a named range covers moves
/// to the next epoch, and a lookup asks by its own page.
const PAGE: usize = 64 << 10;

/// Whether a cached copy over memory that changed hands is dropped
/// (`VICTORY_TEX_CACHE_ALIAS`, on unless it reads `0`).
///
/// The copy cache answers a view by the console address and shape it names
/// (`TexKey`), not by an owner, so a copy made for one owner of a range answers
/// the next owner's view there: defect 16's family, a sailboat painting where a
/// wall clock should be, a whole room of the previous room's surfaces where this
/// one's are. Dropping that copy is the cache's correctness rather than one of
/// this module's experiments, so it is on by default; a run turns it off only to
/// compare, which is what the night runs did while it still had a switch of its
/// own.
pub(crate) fn cache_alias() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| crate::switch::on_unless_off("VICTORY_TEX_CACHE_ALIAS"))
}

/// What `changed_hands` does with a range that changed hands, from the two
/// switches' answers: whether the copies cached over the range are dropped, and
/// whether every page of it moves to the next epoch.
///
/// The one thing this says is that they are independent. Turning the epoch
/// experiment off must not turn the cache's correctness off with it, and that is
/// what it used to do: both hung on `VICTORY_TEX_EPOCH`, so a run without it
/// served the previous owner of a range's picture — the copy cache is
/// unconditional, and had no invalidation at all.
pub(crate) fn changed_hands_plan(epoch: bool, cache_alias: bool) -> (bool, bool) {
    (cache_alias, epoch)
}

/// The epoch of every page of console memory that has changed hands.
static PAGES: RwLock<Option<Pages>> = RwLock::new(None);

/// Ranges that changed hands ([`bump`]).
static EPOCHS_BUMPED: AtomicU64 = AtomicU64::new(0);
/// Lookups refused the texture an older epoch made for the same address.
static REFUSED_STALE: AtomicU64 = AtomicU64::new(0);
/// Copies dropped where the memory changed hands ([`crate::metal::texture`]).
static COPIES_DROPPED: AtomicU64 = AtomicU64::new(0);

/// Whether `VICTORY_TEX_EPOCH` is on: `1` only, so that a run says so.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("VICTORY_TEX_EPOCH");
        if on {
            tracing::info!(
                "VICTORY_TEX_EPOCH: a texture is made for the owner of its memory, and the ones an \
                 earlier owner left there are retired with the copies' slots"
            );
        }
        on
    })
}

/// The epochs of the pages of console memory that have changed hands: a page
/// holds the number of the last change, and a page never named is in epoch 0
/// (that memory has not changed hands since the run started).
#[derive(Default)]
pub(crate) struct Pages {
    next: u64,
    pages: HashMap<usize, u64>,
}

impl Pages {
    /// The epoch `address`'s page is in.
    pub(crate) fn epoch_at(&self, address: usize) -> u64 {
        self.pages.get(&(address / PAGE)).copied().unwrap_or(0)
    }

    /// `start .. start + size` changed hands: every page it covers moves to the
    /// next epoch, which is what a lookup there asks for from now on. Returns
    /// the epoch it moved to.
    pub(crate) fn bump(&mut self, start: usize, size: usize) -> u64 {
        if start == 0 || size == 0 {
            return self.next;
        }
        self.next += 1;
        let end = start.saturating_add(size).saturating_sub(1);
        for page in start / PAGE..=end / PAGE {
            self.pages.insert(page, self.next);
        }
        self.next
    }
}

/// Whether a texture made in epoch `made` was made for the owner the memory has
/// now: only in the epoch it was made in. A texture of an older one is retired
/// on the next miss at that address.
pub(crate) fn stale(made: u64, now: u64) -> bool {
    made < now
}

/// The epoch the page of console memory at `address` is in: 0 when the switch
/// is off, and 0 while that memory has not changed hands.
pub(crate) fn epoch_at(address: usize) -> u64 {
    if !on() {
        return 0;
    }
    PAGES
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map_or(0, |pages| pages.epoch_at(address))
}

/// The memory `start .. start + size` changed hands: every page of it moves to
/// the next epoch, so a lookup there asks for a texture of its own.
pub(crate) fn bump(start: usize, size: usize) -> u64 {
    if !on() || start == 0 || size == 0 {
        return 0;
    }
    let mut pages = PAGES.write().unwrap_or_else(|e| e.into_inner());
    let epoch = pages.get_or_insert_with(Pages::default).bump(start, size);
    EPOCHS_BUMPED.fetch_add(1, Relaxed);
    epoch
}

/// How many lookups an older epoch's texture would have answered, and this
/// switch refused.
pub(crate) fn note_refused(n: u64) {
    if n != 0 && on() {
        REFUSED_STALE.fetch_add(n, Relaxed);
    }
}

/// How many copies were dropped where the memory changed hands.
pub(crate) fn note_copies_dropped(n: u64) {
    if n != 0 && (on() || cache_alias_stats()) {
        COPIES_DROPPED.fetch_add(n, Relaxed);
    }
}

/// Whether each window prints what the copy cache's aliasing rule dropped
/// (`VICTORY_TEX_CACHE_ALIAS_STATS=1`, off by default).
///
/// The one number that says whether defect 16's family is live in a run at all:
/// a copy cache that is invalidated constantly is serving the next owner of a
/// range the previous owner's picture every time the console reuses memory, and
/// one that drops nothing cannot be serving a wrong picture this way. With
/// `VICTORY_TEX_EPOCH` off there is no epoch line to read it from, and a run
/// should not have to turn a retired-experiment's whole epoch table on (and its
/// texture-retiring with it) to see it.
pub(crate) fn cache_alias_stats() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("VICTORY_TEX_CACHE_ALIAS_STATS");
        if on {
            tracing::info!(
                "VICTORY_TEX_CACHE_ALIAS_STATS=1: each window prints how many cached copies the \
                 copy cache dropped where the memory under them changed hands"
            );
        }
        on
    })
}

/// The window's counts, and the start of a new window.
pub(crate) fn log(frames: f64) {
    let (epoch, stats) = (on(), cache_alias_stats());
    if !epoch && !stats {
        return;
    }
    let [bumped, refused, dropped] = [&EPOCHS_BUMPED, &REFUSED_STALE, &COPIES_DROPPED].map(|c| c.swap(0, Relaxed));
    if epoch {
        tracing::info!(
            frames = format_args!("{frames:.0}"),
            epochs_bumped = bumped,
            refused_stale = refused,
            copies_dropped = dropped,
            "tex epoch"
        );
    } else {
        tracing::info!(
            frames = format_args!("{frames:.0}"),
            copies_dropped = dropped,
            "tex cache alias"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A copy cached at an address is not the memory's new owner's: a placed
    /// resource made over the range moves every page of it to the next epoch,
    /// which the copy's key does not carry, so a lookup there makes a texture
    /// of its own and retires the copy's.
    #[test]
    fn a_placement_over_a_cached_range_is_a_new_epoch() {
        let mut pages = Pages::default();
        const ADDRESS: usize = 0x1000_0000;
        let cached = pages.epoch_at(ADDRESS);
        assert_eq!(cached, 0, "nothing has changed hands yet");
        let placed = pages.bump(ADDRESS, 4 << 20);
        assert_ne!(placed, cached, "the placement moved the range on");
        let now = pages.epoch_at(ADDRESS);
        assert_eq!(now, placed, "a lookup there asks the new epoch");
        assert!(
            stale(cached, now),
            "the copy's epoch is behind it, so it retires"
        );
        assert_eq!(
            pages.epoch_at(ADDRESS + (4 << 20) - PAGE),
            now,
            "every page the range covers, not only its first"
        );
        assert_eq!(
            pages.epoch_at(ADDRESS + (4 << 20)),
            0,
            "and no page past it"
        );
    }

    /// A render target read through a shader-resource view asks in the target's
    /// own epoch (nothing changed hands between), so it keeps the target's
    /// texture: the ordinary D3D12 case the target-key fallback exists for.
    #[test]
    fn a_targets_own_view_keeps_its_epoch() {
        let mut pages = Pages::default();
        const TARGET: usize = 0x2000_0000;
        let made = pages.epoch_at(TARGET);
        assert_eq!(pages.epoch_at(TARGET), made, "its own view asks the same epoch");
        assert!(!stale(made, made), "so the texture answers");
        pages.bump(TARGET + (64 << 20), PAGE);
        assert_eq!(pages.epoch_at(TARGET), made, "another range's change is not this one's");
        assert!(!stale(made, pages.epoch_at(TARGET)), "and the target still answers");
    }

    /// Epochs only go up, and a miss retires exactly the entries behind them:
    /// the second change of hands at an address is a later epoch again, and an
    /// entry made in either is stale.
    #[test]
    fn the_entries_of_an_older_epoch_retire() {
        let mut pages = Pages::default();
        const ADDRESS: usize = 0x3000_0000;
        let first = pages.bump(ADDRESS, PAGE);
        let second = pages.bump(ADDRESS, PAGE);
        assert!(second > first, "each change of hands is later than the last");
        assert_eq!(pages.epoch_at(ADDRESS), second);
        assert!(stale(first, second), "the first owner's texture retires");
        assert!(stale(0, second), "and so does one from before any change");
        assert!(!stale(second, second), "the current owner's stays");
        assert!(!stale(second, first), "an entry is never ahead of what asks for it");
    }

    /// Dropping the copies over a range that changed hands is the cache's
    /// correctness, not the epoch experiment: a run that turns `VICTORY_TEX_EPOCH`
    /// off still drops them, and only `VICTORY_TEX_CACHE_ALIAS=0` stops that.
    #[test]
    fn copies_are_dropped_even_with_the_epoch_experiment_off() {
        // A run that names neither: the copies go, the epochs stay.
        assert_eq!(changed_hands_plan(false, true), (true, false));
        // A run comparing the cache rule off, with the epochs on.
        assert_eq!(changed_hands_plan(true, false), (false, true));
        assert_eq!(changed_hands_plan(true, true), (true, true));
    }
}
