//! mac: how much dirty texture-upload work one frame takes
//! (`VICTORY_METAL_UPLOAD_MB`, the budget `crate::metal::texture`'s
//! `refresh_viewed` spends), and what the frame summary reports of it. Plain
//! std, so its rules' tests run anywhere.
//!
//! The uploads shaders need before they sample them are not this budget's:
//! a texture never uploaded (`!tried`, in `refresh_viewed`) and the ones a
//! mid-frame `sync_heaps` binds (`refresh_untried`) are taken whole. What the
//! budget turns away was uploaded already, and keeps its dirty pages (nothing
//! took them) or its checksum, so the frames after it find it again.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

/// The bytes of dirty upload work one frame takes (`VICTORY_METAL_UPLOAD_MB`,
/// unset or 0: no budget).
pub(crate) fn budget() -> u64 {
    static BUDGET: OnceLock<u64> = OnceLock::new();
    *BUDGET.get_or_init(|| {
        let bytes = budget_of(std::env::var("VICTORY_METAL_UPLOAD_MB").ok().as_deref());
        if bytes != u64::MAX {
            tracing::info!(
                mib = bytes >> 20,
                "metal textures: dirty uploads take this many bytes a frame (VICTORY_METAL_UPLOAD_MB), the rest \
                 in the frames after"
            );
        }
        bytes
    })
}

/// [`budget`] from the variable's value: unset, empty, `0` or nothing that
/// parses is no budget (a value that does not parse must not stop uploads).
fn budget_of(value: Option<&str>) -> u64 {
    match value.map(str::trim) {
        None | Some("" | "0") => u64::MAX,
        Some(mb) => mb.parse::<u64>().map_or(u64::MAX, |mb| mb << 20),
    }
}

/// Where a frame starts taking dirty uploads: one further along each frame,
/// so what the budget turned away is looked at first the next time (the turns
/// `texture::refresh_viewed`'s checksum polling takes, `CHECKS_PER_FRAME`).
static NEXT_DIRTY: AtomicU64 = AtomicU64::new(0);

pub(crate) fn turn() -> usize {
    NEXT_DIRTY.fetch_add(1, Ordering::Relaxed) as usize
}

/// How much of a frame's upload work is left: the bytes taken so far out of
/// the frame's budget (`u64::MAX`: none).
pub(crate) struct Budget {
    total: u64,
    spent: u64,
}

impl Budget {
    pub(crate) fn new(total: u64) -> Self {
        Self { total, spent: 0 }
    }

    /// Whether `bytes` more may be taken now, charged if so. A frame's first
    /// one is always taken: a texture of more bytes than the whole budget
    /// must still upload.
    pub(crate) fn take(&mut self, bytes: u64) -> bool {
        if self.spent == 0 || self.spent.saturating_add(bytes) <= self.total {
            self.spent = self.spent.saturating_add(bytes);
            true
        } else {
            false
        }
    }
}

/// Since the last frame summary: dirty uploads the budget turned away, and the
/// bytes it took.
static HELD: AtomicU64 = AtomicU64::new(0);
static TAKEN_BYTES: AtomicU64 = AtomicU64::new(0);

/// One frame's spending, for the frame summary after it.
pub(crate) fn note(held: u64, bytes: u64) {
    HELD.fetch_add(held, Ordering::Relaxed);
    TAKEN_BYTES.fetch_add(bytes, Ordering::Relaxed);
}

pub(crate) fn take_counts() -> (u64, u64) {
    (
        HELD.swap(0, Ordering::Relaxed),
        TAKEN_BYTES.swap(0, Ordering::Relaxed),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_budget_takes_whole_textures_until_it_is_spent() {
        let mut budget = Budget::new(100);
        assert!(budget.take(40));
        assert!(budget.take(40));
        assert!(!budget.take(40), "40 more is over the frame's budget");
        assert!(budget.take(20), "what is left is taken");
        assert!(!budget.take(1), "and then nothing is");
    }

    #[test]
    fn a_texture_of_more_bytes_than_the_budget_still_takes_the_frame() {
        let mut budget = Budget::new(10);
        assert!(budget.take(1 << 20), "a frame's first upload is always taken");
        assert!(!budget.take(1), "and the rest of the frame is over its budget");
    }

    #[test]
    fn no_budget_takes_everything() {
        let mut all = Budget::new(budget_of(None));
        for _ in 0..1_000 {
            assert!(all.take(1 << 20));
        }
    }

    #[test]
    fn the_variable_is_mebibytes_or_no_budget() {
        assert_eq!(budget_of(None), u64::MAX);
        assert_eq!(budget_of(Some("")), u64::MAX);
        assert_eq!(budget_of(Some("0")), u64::MAX);
        assert_eq!(budget_of(Some(" 8 ")), 8 << 20);
        assert_eq!(budget_of(Some("lots")), u64::MAX, "a value that does not parse is no budget");
    }

    #[test]
    fn the_budget_is_the_variable_and_the_turns_advance() {
        let var = std::env::var("VICTORY_METAL_UPLOAD_MB").ok();
        assert_eq!(budget(), budget_of(var.as_deref()));
        let first = turn();
        assert_eq!(turn(), first + 1, "each frame starts one further along");
    }

    #[test]
    fn the_counts_are_taken_once() {
        note(3, 1 << 20);
        note(2, 1 << 20);
        assert_eq!(take_counts(), (5, 2 << 20));
        assert_eq!(take_counts(), (0, 0), "taken: the next frame's line starts empty");
    }
}
