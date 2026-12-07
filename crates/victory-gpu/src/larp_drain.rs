//! mac: how much of a frame larp's texture drain may spend, and where its time
//! went.
//!
//! A drain ([`crate::metal::larp_textures::drain`]) makes and uploads the
//! Metal textures of the changes the title's streamed textures completed since
//! the last one. Its cost is per change and per byte --- a texture made, the
//! change's levels detiled into staging (about 1.5 ms a MiB under Rosetta) ---
//! and a scene's stream-in completes hundreds of changes between two frames.
//! One drain paid all of them: `drain_max_ms` 76.97 next to a 1.5 ms median
//! drain in `c8-a`, and the frame that took it took the same 77 ms.
//!
//! [`Worst`] is the window's longest drain and its split ([`Parts`]), which is
//! what the 5 s line prints beside `drain_max_ms`: `make` is Metal textures
//! allocated, `upload` the detile of the bytes, `take` the handle state,
//! `copy` the GPU copies a remake's kept levels go through.
//!
//! Plain std, so its tests run anywhere.

/// Where a drain's time goes, in microseconds. The rest of `drain_max_ms` is
/// the install under the handle state and the drain's tail after the fill.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Parts {
    /// The take: the ready list's dedup, under the handle state.
    pub take: u64,
    /// The textures made (`external_texture_chain`), one per change that did
    /// not fill the texture the handle showed.
    pub make: u64,
    /// The upload batch: every level of every texture of the drain detiled into
    /// staging and queued as a copy.
    pub upload: u64,
    /// The GPU copies of the levels a remade texture keeps from the one shown.
    pub copy: u64,
}

impl Parts {
    /// The parts as the line prints them, in milliseconds: the format is the
    /// one the run reads, so it is pinned here rather than in the line.
    pub fn ms(&self) -> String {
        format!(
            "[take {:.2} make {:.2} upload {:.2} copy {:.2}]",
            self.take as f64 / 1e3,
            self.make as f64 / 1e3,
            self.upload as f64 / 1e3,
            self.copy as f64 / 1e3
        )
    }
}

/// A window of drains: how many ran, and the longest one's time, its changes,
/// its bytes and its [`Parts`]. The longest keeps the numbers, so that
/// `drain_max_ms` and the split beside it are one drain and not a mix of two.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Worst {
    pub drains: u64,
    /// The longest drain's time, nanoseconds.
    pub ns: u64,
    /// The changes it took, the texels it detiled, and its split.
    pub jobs: u64,
    pub bytes: u64,
    pub parts: Parts,
}

impl Worst {
    /// Notes one drain of `ns`, `jobs` changes and `bytes` texels: counted, and
    /// kept when it is the window's longest.
    pub fn note(&mut self, ns: u64, jobs: u64, bytes: u64, parts: Parts) {
        self.drains += 1;
        if ns > self.ns {
            (self.ns, self.jobs, self.bytes, self.parts) = (ns, jobs, bytes, parts);
        }
    }

    /// The window so far, and a new one started: what the line reads.
    pub fn take(&mut self) -> Worst {
        std::mem::take(self)
    }

    /// The longest drain's time, milliseconds, as `drain_max_ms`.
    pub fn max_ms(&self) -> f64 {
        self.ns as f64 / 1e6
    }

    /// The texels it detiled, MiB, as `drain_max_mib`.
    pub fn max_mib(&self) -> f64 {
        self.bytes as f64 / 1048576.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_keeps_the_longest_drains_time_and_its_own_split() {
        let mut w = Worst::default();
        w.note(1_500_000, 3, 1024, Parts { take: 10, make: 200, upload: 900, copy: 0 });
        w.note(76_970_000, 186, 58 << 20, Parts { take: 40, make: 31_000, upload: 40_000, copy: 100 });
        // A short drain after it changes nothing: the split printed is the
        // longest drain's, and its own count is not mixed into it.
        w.note(900_000, 1, 0, Parts { take: 1, make: 0, upload: 0, copy: 0 });
        assert_eq!(w.drains, 3, "every drain is counted");
        assert_eq!(w.jobs, 186, "the longest drain's changes");
        assert_eq!(w.bytes, 58 << 20, "and its texels");
        assert_eq!((w.max_ms() * 100.0).round() / 100.0, 76.97, "as the line prints it");
        assert_eq!((w.max_mib() * 100.0).round() / 100.0, 58.0);
        assert_eq!(
            w.parts.ms(),
            "[take 0.04 make 31.00 upload 40.00 copy 0.10]",
            "the split is the longest drain's, in milliseconds"
        );
    }

    #[test]
    fn a_window_taken_starts_again_at_nothing() {
        let mut w = Worst::default();
        w.note(5_000_000, 2, 100, Parts { make: 5_000, ..Parts::default() });
        let window = w.take();
        assert_eq!(window.drains, 1);
        assert_eq!(window.max_ms(), 5.0);
        // What the next window reads has none of it.
        assert_eq!(w, Worst::default());
        assert_eq!(w.max_ms(), 0.0);
        assert_eq!(w.parts.ms(), "[take 0.00 make 0.00 upload 0.00 copy 0.00]");
    }
}
