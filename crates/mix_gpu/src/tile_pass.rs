//! mac: `MIX_METAL_STATS=1` (on in every timing run): the frame's render
//! encoders, and the ones that end where the next one binds **exactly the
//! attachments they stored** — the tile store and the reload a split costs on
//! an Apple GPU.
//!
//! **Why a split costs traffic.** On an Apple GPU a render pass runs over
//! tiles held in on-chip memory: an attachment with `storeAction = Store` is
//! written out of the tile to system memory at `endEncoding`, and one with
//! `loadAction = Load` is read back in at the next pass's start. So two
//! encoders over one attachment set cost a full store of every attachment and
//! a full reload of every attachment, where one encoder over the same work
//! would have paid one store at the end. Nothing in the shaders changes: the
//! cost grows with the *number of passes*, not with what they do, which is why
//! a frame of ~330 render encoders (`stats/frame`'s `enc(r=)`) can spend a
//! large part of its GPU time moving tiles it already had.
//!
//! **Nothing needs to be a split.** The words say who decided: only
//! `K_END_PASS` ends a render encoder (`tools/macos/metal-bridge.sh`), a
//! barrier that arrives with one open becomes `memoryBarrierWithScope` **on
//! that encoder** (`BARRIER_ALL_RENDER`), and a compute or blit encoder does
//! not touch it. The count is therefore the port's own choice, one `Pass` word
//! an encoder, and the reason two encoders stand back to back over one
//! attachment set is in the words *between* them — which is what this census
//! attributes: a barrier, a copy, a compute dispatch, or nothing at all.
//!
//! **The actions are the port's too.** `Stream::pass` starts every attachment
//! at `load = Load, store = Store` and only a merged pending clear sets the
//! load to `Clear`; `crate::dead_store` is what thins the rest. So the census
//! reads the actions the GPU will actually be given: it runs on the segment's
//! sealed words, after that rule's patches.
//!
//! **`MIX_METAL_BARRIER_IN_PASS` (off by default) acts on the biggest bucket.**
//! A guest barrier that names one of the open pass's targets ends the encoder
//! (`list::metal`'s `barrier`), and the next draw into those targets reopens it
//! with the same attachments — a full store and reload of every one of them for
//! one barrier word. The port already encodes a barrier that arrives inside an
//! encoder as `memoryBarrierWithScope` on it (`BARRIER_ALL_RENDER`), so the
//! split is only needed when something has to *see* the stored tile: a draw
//! that samples one of the pass's attachments, or one whose bindings the port
//! cannot resolve ([`keep_open`]). The barrier holds the encoder open instead,
//! and the first draw into that pass that reads an attachment closes it, once,
//! exactly where the split was needed. `held=` counts the barriers that left an
//! encoder open; what each came to is this census's own `passes=`, `same=` and
//! `barrier=` on the sealed words — a hold that ends before the pass does
//! removed nothing, and one that survives to the pass's next encoder removed a
//! store and a reload.
//!
//! The rules are plain std and take words, so their tests run everywhere.

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// The switch a timing run already sets: the census prints under it.
const NAME: &str = "MIX_METAL_STATS";

/// The switch one timing run sets: the line is printed under it too, so an
/// A/B reads both sides the same way.
const PERF: &str = "MIX_PERF_STATS";

/// `MIX_METAL_BARRIER_IN_PASS`: a barrier that names an open pass's target
/// leaves the encoder open (see [`keep_open`]). Off by default.
const PASS_BARRIER: &str = "MIX_METAL_BARRIER_IN_PASS";

/// The command kinds this census reads, as `metal::stream::Kind` encodes them
/// (`Stream::push`: kind in bits 0-15, its length in words in bits 16-31).
pub(crate) const PASS: u16 = 5;
pub(crate) const END_PASS: u16 = 6;
/// A `Pass` command's operands ([`crate::metal::Stream::pass`]).
pub(crate) const PASS_WORDS: usize = 52;

/// A render pass's attachment: the texture, its level and slice packed as
/// `Stream::pass` packs them, and its actions as the bridge decodes them
/// (`loads[3]`: 0 load, 1 clear, 2 don't care; `stores[2]`: 0 store, 1 don't
/// care).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Attachment {
    pub(crate) texture: u64,
    pub(crate) place: u64,
    pub(crate) load: u8,
    pub(crate) store: u8,
}

impl Attachment {
    /// Whether the pass writes this attachment's tile out to memory.
    pub(crate) fn stores(&self) -> bool {
        self.store == STORE
    }

    /// Whether the pass reads this attachment's tile back in.
    pub(crate) fn loads(&self) -> bool {
        self.load == LOAD
    }
}

/// `loads[]`/`stores[]` of the bridge, by value. The three the census does
/// not compare against are the tests'.
pub(crate) const LOAD: u8 = 0;
pub(crate) const STORE: u8 = 0;
#[cfg(test)]
pub(crate) const CLEAR: u8 = 1;
#[cfg(test)]
pub(crate) const DONT_CARE_LOAD: u8 = 2;
#[cfg(test)]
pub(crate) const NO_STORE: u8 = 1;

/// One render pass, as the words describe it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pass {
    /// The eight colour attachment slots, in order.
    pub(crate) colors: [Option<Attachment>; 8],
    pub(crate) depth: Option<Attachment>,
    pub(crate) stencil: Option<Attachment>,
    /// The render target's size, and its array length (0 or 1: not layered).
    pub(crate) size: (u32, u32),
    pub(crate) layers: u32,
}

impl Pass {
    /// Every attachment the pass binds, colour then depth then stencil.
    pub(crate) fn attachments(&self) -> impl Iterator<Item = Attachment> + '_ {
        self.colors
            .iter()
            .flatten()
            .copied()
            .chain(self.depth)
            .chain(self.stencil)
    }

    /// The bytes one attachment occupies in this pass: its extent, at four
    /// bytes a pixel a plane. An estimate, and the one the tile traffic is
    /// made of: a colour target of another format than 8-4-4-4 costs its own
    /// bytes a pixel, and depth is usually four as well.
    pub(crate) fn attachment_bytes(&self) -> u64 {
        u64::from(self.size.0) * u64::from(self.size.1) * 4 * u64::from(self.layers.max(1))
    }
}

/// The pass command at header word `at`, or `None` when it is not one.
pub(crate) fn pass_at(words: &[u64], at: usize) -> Option<Pass> {
    let header = *words.get(at)?;
    if (header & 0xffff) as u16 != PASS || (header >> 16) as usize != PASS_WORDS + 1 {
        return None;
    }
    let o = words.get(at + 1..at + 1 + PASS_WORDS)?;
    let attachment = |i: usize| {
        let texture = o[i * 5];
        (texture != 0).then(|| Attachment {
            texture,
            place: o[i * 5 + 1],
            load: (o[i * 5 + 2] & 0xff) as u8 % 3,
            store: ((o[i * 5 + 2] >> 8) & 0xff) as u8 % 2,
        })
    };
    let depth = (o[40] != 0).then(|| Attachment {
        texture: o[40],
        place: o[41],
        load: (o[42] & 0xff) as u8 % 3,
        store: ((o[42] >> 8) & 0xff) as u8 % 2,
    });
    let stencil = (o[44] != 0).then(|| Attachment {
        texture: o[44],
        place: o[45],
        load: (o[46] & 0xff) as u8 % 3,
        store: ((o[46] >> 8) & 0xff) as u8 % 2,
    });
    Some(Pass {
        colors: std::array::from_fn(attachment),
        depth,
        stencil,
        size: (o[48] as u32, o[49] as u32),
        layers: (o[51] as u32).max(1),
    })
}

/// Whether two passes bind the same attachments: one texture, level and slice
/// a slot, the same size and the same array length. The actions are not part
/// of it — two encoders over one attachment set is the split this census is
/// about, whatever they do with each tile.
pub(crate) fn identical(a: &Pass, b: &Pass) -> bool {
    let key = |p: &Pass| {
        let mut k: Vec<(u64, u64)> = p.colors.iter().flatten().map(|a| (a.texture, a.place)).collect();
        k.extend(p.depth.map(|a| (a.texture, a.place)));
        k.extend(p.stencil.map(|a| (a.texture, a.place)));
        k
    };
    a.size == b.size && a.layers == b.layers && key(a) == key(b)
}

/// Whether two passes bind any one attachment in common: a partial overlap
/// stores and reloads the tiles they share.
pub(crate) fn shares(a: &Pass, b: &Pass) -> bool {
    let key = |p: &Pass| {
        let mut k: Vec<(u64, u64)> = p.colors.iter().flatten().map(|a| (a.texture, a.place)).collect();
        k.extend(p.depth.map(|a| (a.texture, a.place)));
        k.extend(p.stencil.map(|a| (a.texture, a.place)));
        k
    };
    let theirs = key(b);
    key(a).iter().any(|k| theirs.contains(k))
}

/// What lies between two renders encoders: the commands after one `EndPass`
/// and before the next `Pass`, by what they would need the tile for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Between(u8);

impl Between {
    pub(crate) const BARRIER: u8 = 1;
    pub(crate) const COPY: u8 = 2;
    pub(crate) const COMPUTE: u8 = 4;
    pub(crate) const OTHER: u8 = 8;

    /// The bucket a command of `kind` puts a pair in.
    fn kind(self, kind: u16) -> Between {
        Between(self.0 | match kind {
            // `Barrier`: orders what came before it.
            2 => Between::BARRIER,
            // Copy, Fill, Upload, Download, CopyTexture, SyncDepth,
            // CopyDepthPlane: a blit encoder between the two.
            3 | 4 | 17 | 18 | 20 | 23 | 28 => Between::COPY,
            // Dispatch, Indirect, Ambient, ClearUav: a compute encoder.
            1 | 21 | 24 | 25 => Between::COMPUTE,
            _ => Between::OTHER,
        })
    }

    /// The bucket, by what has to be waited for first: a barrier before a
    /// copy before a dispatch before the state commands.
    pub(crate) fn bucket(&self) -> Bucket {
        if self.0 & Between::BARRIER != 0 {
            Bucket::Barrier
        } else if self.0 & Between::COPY != 0 {
            Bucket::Copy
        } else if self.0 & Between::COMPUTE != 0 {
            Bucket::Compute
        } else if self.0 & Between::OTHER != 0 {
            Bucket::Other
        } else {
            Bucket::Bare
        }
    }
}

/// The five reasons two render encoders stand back to back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Bucket {
    /// No command at all: one `EndPass` and the next `Pass`.
    Bare = 0,
    Barrier = 1,
    Copy = 2,
    Compute = 3,
    Other = 4,
}

/// One segment's census: the render encoders it holds, and the ones that end
/// where the next binds what they stored.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Census {
    /// Render encoders.
    pub(crate) passes: u64,
    /// Adjacent encoders whose successor binds exactly the predecessor's
    /// attachments.
    pub(crate) same: u64,
    /// …of those, how many for each [`Bucket`].
    pub(crate) why: [u64; 5],
    /// Adjacent encoders that share at least one attachment but not all.
    pub(crate) overlap: u64,
    /// Attachments the frame's passes load, and store.
    pub(crate) loads: u64,
    pub(crate) stores: u64,
    /// Attachments a `same` pair carries out of the tiles and back: the
    /// predecessor stores this attachment and the successor loads it.
    pub(crate) pair: u64,
    /// The traffic those pairs imply, and the traffic every load and store
    /// implies ([`Pass::attachment_bytes`] an attachment: an estimate).
    pub(crate) pair_bytes: u64,
    pub(crate) load_bytes: u64,
    pub(crate) store_bytes: u64,
}

impl Census {
    fn add(&mut self, other: &Census) {
        self.passes += other.passes;
        self.same += other.same;
        for (a, b) in self.why.iter_mut().zip(other.why) {
            *a += b;
        }
        self.overlap += other.overlap;
        self.loads += other.loads;
        self.stores += other.stores;
        self.pair += other.pair;
        self.pair_bytes += other.pair_bytes;
        self.load_bytes += other.load_bytes;
        self.store_bytes += other.store_bytes;
    }
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

/// The census of one segment's sealed words.
///
/// A render encoder runs from a `Pass` to its `EndPass`; the pair one encoder
/// makes with the next is `same` when the two bind one attachment set, and
/// what stands between them (the commands after the first `EndPass`) is the
/// bucket. A command the census does not model between two passes is no
/// fiction: it lands in `other` and the pair is still counted.
pub(crate) fn census(words: &[u64]) -> Census {
    let mut c = Census::default();
    let mut prev: Option<Pass> = None;
    let mut between = Between::default();
    let mut inside = false;
    let mut at = 0;
    while at < words.len() {
        let header = words[at];
        let kind = (header & 0xffff) as u16;
        let len = ((header >> 16) as usize).max(1);
        match kind {
            PASS => {
                if let Some(p) = pass_at(words, at) {
                    c.passes += 1;
                    let bytes = p.attachment_bytes();
                    for a in p.attachments() {
                        if a.loads() {
                            c.loads += 1;
                            c.load_bytes += bytes;
                        }
                        if a.stores() {
                            c.stores += 1;
                            c.store_bytes += bytes;
                        }
                    }
                    if let Some(before) = prev {
                        if identical(&before, &p) {
                            c.same += 1;
                            c.why[between.bucket() as usize] += 1;
                            let paired: Vec<(Attachment, Attachment)> = before
                                .attachments()
                                .zip(p.attachments())
                                .filter(|(a, b)| a.stores() && b.loads())
                                .collect();
                            c.pair += paired.len() as u64;
                            c.pair_bytes += bytes * paired.len() as u64;
                        } else if shares(&before, &p) {
                            c.overlap += 1;
                        }
                    }
                    prev = Some(p);
                }
                between = Between::default();
                inside = true;
            }
            END_PASS => {
                inside = false;
                between = Between::default();
            }
            // Only what happens *between* two encoders is a reason for the
            // split; a pass's own commands are inside one.
            k if !inside => between = between.kind(k),
            _ => {}
        }
        at += len;
    }
    c
}

/// Whether the census is on, read once.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on(NAME) || crate::switch::on(PERF);
        if on {
            tracing::info!(
                "{NAME}=1: the frame line counts the render encoders a frame, the ones that end \
                 where the next binds exactly the attachments they stored, and what stands between \
                 the two (a barrier, a copy, a dispatch, nothing)"
            );
        }
        on
    })
}

/// The census since the last report, and the frames it covered.
static SINCE: std::sync::Mutex<Option<Census>> = std::sync::Mutex::new(None);
/// Segments, and frames, since the last report.
static SEGMENTS: AtomicU64 = AtomicU64::new(0);

/// Adds one sealed segment's words.
pub(crate) fn note(words: &[u64]) {
    if !on() {
        return;
    }
    let c = census(words);
    let mut since = SINCE.lock().unwrap_or_else(|e| e.into_inner());
    since.get_or_insert_with(Census::default).add(&c);
    SEGMENTS.fetch_add(1, Ordering::Relaxed);
}

/// The census since the last call, and the segments it covered, cleared.
pub(crate) fn counts() -> (Census, u64) {
    let mut since = SINCE.lock().unwrap_or_else(|e| e.into_inner());
    (since.take().unwrap_or_default(), SEGMENTS.swap(0, Ordering::Relaxed))
}

/// Whether `MIX_METAL_BARRIER_IN_PASS` is on, read once.
pub(crate) fn barrier_in_pass() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on(PASS_BARRIER);
        if on {
            tracing::info!(
                "{PASS_BARRIER}=1: a guest barrier that names an open render pass's target leaves \
                 the encoder open — a memoryBarrierWithScope on it orders the barrier's work — and \
                 the first draw into that pass that reads one of the attachments ends it, once, \
                 where the tile store is what the draw needs; the frame line counts both"
            );
        }
        on
    })
}

/// Whether the port must know which textures a draw reads: the liveness rule
/// needs it (`crate::dead_store`), and so does a barrier's hold on an encoder
/// ([`keep_open`]).
pub(crate) fn reads_wanted() -> bool {
    crate::dead_store::on() || barrier_in_pass()
}

/// Whether a barrier that named one of the open pass's targets may leave its
/// encoder open: the draw about to be recorded into that pass reads none of
/// the pass's attachments.
///
/// A draw that samples an attachment has to see what the pass wrote, and Metal
/// has no sampling of an attachment inside the encoder writing it, so that draw
/// is where the store is needed (`false`: the pass ends, as it always did). A
/// draw whose bindings could not be resolved at record time may read any
/// texture at all, so it ends the pass too. Otherwise nothing between the
/// barrier and this draw could have observed the tile, and the two encoders are
/// one.
pub(crate) fn keep_open(reads: &[usize], reads_anything: bool, attachments: &[usize]) -> bool {
    !reads_anything && !reads.iter().any(|r| attachments.contains(r))
}

/// Barriers that left an encoder open since the last line.
static HELD: AtomicU64 = AtomicU64::new(0);

/// One barrier left an encoder open. What that came to is the census's own
/// `passes=`, `same=` and `barrier=` (a hold a later draw's read, a clamp
/// look-ahead or a depth-twin sync ends is a split that was needed anyway).
pub(crate) fn note_held() {
    HELD.fetch_add(1, Ordering::Relaxed);
}

/// The census of what ran since the last line, on the frame summary's
/// cadence. Printed under `MIX_PERF_STATS` too, so an A/B reads both sides
/// the same way.
pub(crate) fn report(frame: u64) {
    if !on() {
        return;
    }
    let (c, segments) = counts();
    let held = HELD.swap(0, Ordering::Relaxed);
    if c.passes == 0 && held == 0 {
        return;
    }
    tracing::info!(
        frame,
        segments,
        passes = c.passes,
        same = c.same,
        bare = c.why[Bucket::Bare as usize],
        barrier = c.why[Bucket::Barrier as usize],
        copy = c.why[Bucket::Copy as usize],
        compute = c.why[Bucket::Compute as usize],
        other = c.why[Bucket::Other as usize],
        overlap = c.overlap,
        loads = c.loads,
        stores = c.stores,
        pair = c.pair,
        pair_mib = mib(c.pair_bytes),
        load_mib = mib(c.load_bytes),
        store_mib = mib(c.store_bytes),
        held,
        on = barrier_in_pass(),
        "{}: the render encoders since the last line, the adjacent ones that bind exactly the \
         attachments the encoder before them stored, what stands between the two, and the tile \
         traffic those pairs imply (a pass's extent at four bytes a pixel a plane, so an \
         estimate); and, under `{PASS_BARRIER}`, the barriers that left an encoder open",
        NAME
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `Pass` command of 53 words: `colors` as (texture, load, store) per
    /// slot, a depth attachment, the target size and the array length.
    fn pass(colors: &[(u64, u8, u8)], depth: Option<(u64, u8, u8)>, size: (u32, u32), layers: u32) -> Vec<u64> {
        let mut o = [0u64; PASS_WORDS];
        for (i, &(texture, load, store)) in colors.iter().enumerate() {
            o[i * 5] = texture;
            o[i * 5 + 2] = u64::from(load) | u64::from(store) << 8;
        }
        if let Some((texture, load, store)) = depth {
            o[40] = texture;
            o[42] = u64::from(load) | u64::from(store) << 8;
        }
        o[48] = u64::from(size.0);
        o[49] = u64::from(size.1);
        o[51] = u64::from(layers);
        let mut w = vec![u64::from(PASS) | (PASS_WORDS as u64 + 1) << 16];
        w.extend_from_slice(&o);
        w
    }

    /// An `EndPass`.
    fn end() -> Vec<u64> {
        vec![u64::from(END_PASS)]
    }

    /// One command of `kind`, of no operands.
    fn command(kind: u16) -> Vec<u64> {
        vec![u64::from(kind) | 1 << 16]
    }

    fn cat(parts: Vec<Vec<u64>>) -> Vec<u64> {
        parts.concat()
    }

    /// A full-resolution colour target at 8 bytes a pixel.
    const BYTES: u64 = 1920 * 1080 * 4;

    #[test]
    fn a_pass_on_its_own_is_no_pair() {
        let c = census(&cat(vec![pass(&[(10, LOAD, STORE)], None, (1920, 1080), 1), end()]));
        assert_eq!(c.passes, 1);
        assert_eq!(c.same, 0, "nothing before it to make a pair with");
        assert_eq!((c.loads, c.stores), (1, 1));
        assert_eq!((c.load_bytes, c.store_bytes), (BYTES, BYTES));
    }

    #[test]
    fn two_encoders_over_one_attachment_set_are_a_pair() {
        let one = pass(&[(10, LOAD, STORE), (11, LOAD, STORE)], Some((12, LOAD, STORE)), (1920, 1080), 1);
        let c = census(&cat(vec![one.clone(), end(), command(2), one.clone(), end()]));
        assert_eq!(c.passes, 2);
        assert_eq!(c.same, 1, "the second binds exactly what the first stored");
        assert_eq!(c.why[Bucket::Barrier as usize], 1, "a barrier stands between them");
        assert_eq!(c.why[Bucket::Bare as usize], 0);
        // Every attachment of the first is stored and loaded by the second.
        assert_eq!(c.pair, 3);
        assert_eq!(c.pair_bytes, BYTES * 3, "two colour targets and the depth plane, out and back");
    }

    #[test]
    fn a_split_with_nothing_between_it_is_bare() {
        let one = pass(&[(10, LOAD, STORE)], None, (640, 480), 1);
        let c = census(&cat(vec![one.clone(), end(), one, end()]));
        assert_eq!((c.same, c.why[Bucket::Bare as usize]), (1, 1));
        assert_eq!(c.pair_bytes, 640 * 480 * 4);
    }

    #[test]
    fn what_stands_between_the_two_names_the_bucket() {
        let one = pass(&[(10, LOAD, STORE)], None, (8, 8), 1);
        let buckets = |between: Vec<u64>| {
            let c = census(&cat(vec![one.clone(), end(), between, one.clone(), end()]));
            assert_eq!(c.same, 1);
            (Bucket::Bare as usize..=Bucket::Other as usize)
                .find(|&b| c.why[b] == 1)
                .map(|b| b as u8)
        };
        assert_eq!(buckets(vec![]), Some(Bucket::Bare as u8));
        assert_eq!(buckets(command(2)), Some(Bucket::Barrier as u8));
        // A texture copy, a fill, a staging upload, a depth-plane copy.
        for kind in [3u16, 4, 17, 18, 20, 23, 28] {
            assert_eq!(buckets(command(kind)), Some(Bucket::Copy as u8), "kind {kind} is a blit");
        }
        // A dispatch, an indirect execution, the ambient pass, a UAV clear.
        for kind in [1u16, 21, 24, 25] {
            assert_eq!(buckets(command(kind)), Some(Bucket::Compute as u8), "kind {kind} is compute");
        }
        assert_eq!(buckets(command(7)), Some(Bucket::Other as u8), "a state command binds nothing");
    }

    #[test]
    fn a_barrier_before_a_dispatch_is_filed_under_the_barrier() {
        let one = pass(&[(10, LOAD, STORE)], None, (8, 8), 1);
        let c = census(&cat(vec![one.clone(), end(), command(2), command(1), one, end()]));
        assert_eq!(c.why[Bucket::Barrier as usize], 1, "the first thing to wait for");
        assert_eq!(c.why[Bucket::Compute as usize], 0);
    }

    #[test]
    fn another_attachment_set_is_no_pair_but_a_shared_one_is_an_overlap() {
        let one = pass(&[(10, LOAD, STORE)], Some((12, LOAD, STORE)), (8, 8), 1);
        let other_depth = pass(&[(13, LOAD, STORE)], Some((12, LOAD, STORE)), (8, 8), 1);
        let unrelated = pass(&[(13, LOAD, STORE)], Some((14, LOAD, STORE)), (8, 8), 1);
        let c = census(&cat(vec![
            one.clone(),
            end(),
            other_depth,
            end(),
            unrelated.clone(),
            end(),
            one,
            end(),
        ]));
        assert_eq!(c.passes, 4);
        assert_eq!(c.same, 0, "no two of these bind one attachment set");
        assert_eq!(c.overlap, 2, "the first two pairs share one attachment each");
        assert_eq!(c.pair_bytes, 0, "an overlap is not counted as a stored-then-loaded pair");
    }

    #[test]
    fn a_successor_that_throws_the_tile_away_is_no_pair_traffic() {
        // The second pass clears the colour target: the first's store is what
        // `crate::dead_store` drops, so nothing is reloaded.
        let store = pass(&[(10, LOAD, STORE)], None, (16, 16), 1);
        let clear = pass(&[(10, CLEAR, STORE)], None, (16, 16), 1);
        let c = census(&cat(vec![store, end(), clear.clone(), end()]));
        assert_eq!(c.same, 1, "one attachment set, two encoders");
        assert_eq!(c.pair, 0, "and nothing carried out of the tile and back");
        assert_eq!(c.pair_bytes, 0);
    }

    #[test]
    fn a_dont_care_store_and_a_dont_care_load_are_not_traffic() {
        let no_store = pass(&[(10, LOAD, NO_STORE)], None, (16, 16), 1);
        let no_load = pass(&[(10, DONT_CARE_LOAD, STORE)], None, (16, 16), 1);
        let c = census(&cat(vec![no_store, end(), no_load, end()]));
        assert_eq!(c.same, 1);
        assert_eq!((c.pair, c.pair_bytes), (0, 0), "neither end moves a tile");
        assert_eq!((c.loads, c.stores), (1, 1), "the one real load and the one real store");
    }

    #[test]
    fn a_layered_pass_costs_a_tile_a_layer() {
        let one = pass(&[(10, LOAD, STORE)], None, (64, 64), 4);
        let c = census(&cat(vec![one.clone(), end(), one, end()]));
        assert_eq!(c.pair_bytes, 64 * 64 * 4 * 4, "four slices, out and back");
    }

    #[test]
    fn a_command_inside_a_pass_is_not_a_reason_for_the_next_split() {
        let one = pass(&[(10, LOAD, STORE)], None, (8, 8), 1);
        let c = census(&cat(vec![
            one.clone(),
            command(1),
            command(2),
            end(),
            one,
            end(),
        ]));
        assert_eq!(c.same, 1);
        assert_eq!(c.why[Bucket::Bare as usize], 1, "the dispatch is inside the first encoder");
    }

    #[test]
    fn a_barrier_holds_an_encoder_open_for_a_draw_that_reads_none_of_its_attachments() {
        let attachments = [7, 8, 9];
        assert!(keep_open(&[], false, &attachments), "a draw that samples nothing needs no store");
        assert!(keep_open(&[11, 12], false, &attachments), "nor one that reads other textures");
        assert!(!keep_open(&[12, 8], false, &attachments), "a read of one attachment needs the store");
        assert!(!keep_open(&[], true, &attachments), "an unresolved binding may read anything");
    }

    #[test]
    fn a_pass_with_no_attachment_read_holds_however_many_draws_it_takes() {
        // Every draw of the pass is asked; none of them names the depth plane.
        let attachments = [7];
        for reads in [vec![], vec![1, 2, 3], vec![9]] {
            assert!(keep_open(&reads, false, &attachments), "{reads:?}");
        }
    }

    #[test]
    fn a_truncated_or_odd_word_is_skipped_not_read_past() {
        let one = pass(&[(10, LOAD, STORE)], None, (8, 8), 1);
        let mut words = cat(vec![one.clone(), end(), one.clone()]);
        assert_eq!(census(&words).passes, 2, "a last pass with no EndPass still counts");
        words.truncate(20);
        assert_eq!(census(&words).passes, 0, "and one whose operands were cut off is not counted");
        assert!(pass_at(&words, 0).is_none(), "a pass whose 52 operands are not there is not one");
        // A length that is not a pass's is not a pass either.
        let mut short = one.clone();
        short[0] = u64::from(PASS) | 3 << 16;
        assert!(pass_at(&short, 0).is_none());
    }

    #[test]
    fn the_counters_add_up_across_segments() {
        let one = pass(&[(10, LOAD, STORE)], None, (8, 8), 1);
        let mut total = Census::default();
        total.add(&census(&cat(vec![one.clone(), end(), one.clone(), end()])));
        total.add(&census(&cat(vec![one.clone(), end(), one, end()])));
        assert_eq!(total.passes, 4);
        assert_eq!(total.same, 2);
        assert_eq!(total.why[Bucket::Bare as usize], 2);
        assert_eq!(total.pair_bytes, 2 * 8 * 8 * 4, "two pairs of one attachment each");
    }
}
