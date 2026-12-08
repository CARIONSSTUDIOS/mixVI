//! mac: `VICTORY_SAMPLED_OFF` (off by default): which kinds of texture a
//! sampled view is not served, so one run says where a surface's pixels come
//! from — defect 16's family (a sailboat painting and a wall clock showing the
//! outdoor sky).
//!
//! A sampled (non-target) view can be given its pixels three ways on the Metal
//! line, and the counters do not separate them for one surface:
//!
//! - **a copy** detiled from title memory (`texture_of`'s plain key): what
//!   shows is the title's own bytes at that address;
//! - **a render target's own texture** (`t.target`, reached by the plain key or
//!   its target-key fallback): another pass's picture. Right for a target read
//!   through a shader-resource view, wrong for a resource the title never drew
//!   into that memory — `alias/report.md` §1's asymmetry;
//! - **a streamed handle's** texture (`larp_textures::texture`), whose levels
//!   come and go in place.
//!
//! With `VICTORY_SAMPLED_OFF=<kind>[,max=<texels>]` a sampled view of that kind
//! whose texture is no larger than `max` texels is refused: the slot binds its
//! 1x1 stand-in instead of the picture, so a screenshot says which kind a
//! surface's pixels came from. `kind` is `target`, `copy`, `streamed`, or `1`
//! for all three; `max` defaults to 65,536 texels (256x256), which leaves every
//! full-size scene target alone.
//!
//! Pair it with `VICTORY_METAL_KEEP_STALE=0`: otherwise a refused slot may keep
//! the picture it showed before, which is the thing being looked for.
//!
//! Off, this is one `OnceLock` read and a `false`: no allocation, no lock.
//!
//! The rules are plain std, so their tests run everywhere.

#![cfg_attr(not(windows), allow(dead_code))]

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// The largest a texture may be, in texels, for this probe to refuse it.
const DEFAULT_MAX_TEXELS: u64 = 65_536;

/// The most distinct surfaces one run names. A count of *events* spent the
/// budget on the same 32x32 texture refused a few times while the title loaded,
/// and named nothing after it; one line a surface is what a probe reads.
const NAMED_ADDRESSES: usize = 128;

/// Why a sampled view's pixels are what they are: where its texture came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Detiled from title memory: the title's own bytes.
    Copy,
    /// A render target's own Metal texture: another pass's picture.
    Target,
    /// A streamed handle's texture.
    Streamed,
}

impl Kind {
    pub(crate) fn of_target(target: bool) -> Kind {
        if target { Kind::Target } else { Kind::Copy }
    }
}

/// What `VICTORY_SAMPLED_OFF` asks for: which kinds to refuse, and the texel
/// cap. `None` is the switch unset or `0`: every view is served as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Spec {
    copy: bool,
    target: bool,
    streamed: bool,
    max: u64,
}

impl Spec {
    /// Whether a view of `kind` whose texture holds `texels` texels is refused.
    pub(crate) fn refuses(&self, kind: Kind, texels: u64) -> bool {
        let wanted = match kind {
            Kind::Copy => self.copy,
            Kind::Target => self.target,
            Kind::Streamed => self.streamed,
        };
        wanted && texels <= self.max
    }
}

/// The parse of `VICTORY_SAMPLED_OFF`'s value, in plain std so it is tested.
/// `None` is the switch off: `off`, `0`, or empty.
///
/// `1` and `all` take all three kinds; `target`, `copy` and `streamed` name one
/// each, comma separated, and the whole value is case-insensitive and may end
/// in `max=<texels>`. An unknown name turns the probe off rather than guessing
/// what it meant, and the start line says so.
pub(crate) fn parse(value: &str) -> Option<Spec> {
    let mut spec = Spec { max: DEFAULT_MAX_TEXELS, ..Spec::default() };
    let value = value.trim();
    if value.is_empty() || value == "0" {
        return None;
    }
    for part in value.split(',') {
        let part = part.trim().to_ascii_lowercase();
        if part.is_empty() {
            continue;
        }
        if let Some(max) = part.strip_prefix("max=") {
            spec.max = max.parse().ok()?;
            continue;
        }
        match part.as_str() {
            "1" | "all" => {
                spec.copy = true;
                spec.target = true;
                spec.streamed = true;
            }
            "target" | "targets" => spec.target = true,
            "copy" | "copies" => spec.copy = true,
            "streamed" | "handle" | "handles" => spec.streamed = true,
            "off" if value.eq_ignore_ascii_case("off") => return None,
            _ => return None,
        }
    }
    if !(spec.copy || spec.target || spec.streamed) {
        return None;
    }
    Some(spec)
}

/// The switch's spec, read once.
fn spec() -> Option<&'static Spec> {
    static SPEC: OnceLock<Option<Spec>> = OnceLock::new();
    SPEC.get_or_init(|| {
        let raw = std::env::var("VICTORY_SAMPLED_OFF").unwrap_or_default();
        let spec = parse(&raw);
        if let Some(spec) = spec {
            tracing::info!(
                targets = spec.target,
                copies = spec.copy,
                streamed = spec.streamed,
                max_texels = spec.max,
                "VICTORY_SAMPLED_OFF: a sampled view of a texture of these kinds and no more than \
                 this many texels is not served it; the slot binds its 1x1 stand-in, so a \
                 screenshot says where the surface's pixels came from (pair it with \
                 VICTORY_METAL_KEEP_STALE=0)"
            );
        }
        spec
    })
    .as_ref()
}

/// Whether a sampled view of `kind` must not be served a texture holding
/// `texels` texels.
pub(crate) fn refuses(kind: Kind, texels: u64) -> bool {
    spec().is_some_and(|s| s.refuses(kind, texels))
}

/// The texels a texture of this shape holds, whole chain.
pub(crate) fn texels(width: u32, height: u32, layers: u32, mips: u32) -> u64 {
    u64::from(width)
        .saturating_mul(u64::from(height))
        .saturating_mul(u64::from(layers.max(1)))
        .saturating_mul(u64::from(mips.max(1)))
}

/// Refusals this run, all of them counted.
static REFUSED: AtomicU64 = AtomicU64::new(0);

/// Names a refusal once per surface, with the address, the shape and the kind —
/// the address a later probe or run asks about. Bounded by
/// [`NAMED_ADDRESSES`], so a run that refuses thousands of views still logs at
/// most that many lines, and the distinct surfaces it names are the ones a
/// probe can act on.
pub(crate) fn note(memory: usize, width: u32, height: u32, mips: u32, kind: Kind) {
    static NAMED: std::sync::Mutex<Vec<(usize, Kind)>> = std::sync::Mutex::new(Vec::new());
    REFUSED.fetch_add(1, Relaxed);
    let mut named = NAMED.lock().unwrap_or_else(|e| e.into_inner());
    if named.contains(&(memory, kind)) {
        return;
    }
    if named.len() >= NAMED_ADDRESSES {
        return;
    }
    named.push((memory, kind));
    let seen = named.len();
    drop(named);
    tracing::info!(
        address = format_args!("{memory:#x}"),
        width,
        height,
        mips,
        kind = ?kind,
        seen,
        "sampled off: a sampled view was not served this texture"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unset_and_zero_serve_everything() {
        assert_eq!(parse(""), None);
        assert_eq!(parse("0"), None);
        assert_eq!(parse("off"), None);
        assert_eq!(parse(" nonsense "), None);
        let none = Spec::default();
        for kind in [Kind::Copy, Kind::Target, Kind::Streamed] {
            assert!(!none.refuses(kind, 1));
        }
    }

    #[test]
    fn a_named_kind_is_refused_and_the_others_are_not() {
        let spec = parse("target").expect("a kind");
        assert!(spec.refuses(Kind::Target, 64));
        assert!(!spec.refuses(Kind::Copy, 64));
        assert!(!spec.refuses(Kind::Streamed, 64));

        let spec = parse("Copy, Streamed").expect("two kinds");
        assert!(spec.refuses(Kind::Copy, 64));
        assert!(spec.refuses(Kind::Streamed, 64));
        assert!(!spec.refuses(Kind::Target, 64));

        let spec = parse("1").expect("all kinds");
        for kind in [Kind::Copy, Kind::Target, Kind::Streamed] {
            assert!(spec.refuses(kind, 64));
        }
    }

    #[test]
    fn the_cap_leaves_a_full_size_target_alone_and_takes_a_small_one() {
        let spec = parse("target").expect("a kind");
        // 256x256, one level, is the default cap: 65,536 texels.
        assert!(spec.refuses(Kind::Target, texels(256, 256, 1, 1)));
        // A 480p and a 720p scene target stay served.
        assert!(!spec.refuses(Kind::Target, texels(854, 480, 1, 1)));
        assert!(!spec.refuses(Kind::Target, texels(1280, 720, 1, 1)));
        // A probe chain's target is small.
        assert!(spec.refuses(Kind::Target, texels(128, 128, 1, 1)));

        let spec = parse("target,max=16").expect("a cap");
        assert!(spec.refuses(Kind::Target, 16));
        assert!(!spec.refuses(Kind::Target, 17));
    }

    #[test]
    fn a_whole_chain_counts_its_levels() {
        assert_eq!(texels(256, 256, 1, 1), 65_536);
        assert!(texels(256, 256, 1, 2) > 65_536);
        // A zero of any of the shape's parts is one of each, not nothing.
        assert_eq!(texels(1, 1, 0, 0), 1);
    }

    #[test]
    fn a_target_answers_by_its_flag() {
        // The kind a view's texture was made as, from the one flag `texture_of`
        // reads: a render target's own texture, or a copy of title memory.
        assert_eq!(Kind::of_target(true), Kind::Target);
        assert_eq!(Kind::of_target(false), Kind::Copy);
        let spec = parse("target").expect("a kind");
        assert!(spec.refuses(Kind::of_target(true), texels(64, 64, 1, 1)));
        assert!(!spec.refuses(Kind::of_target(false), texels(64, 64, 1, 1)));
    }
}
