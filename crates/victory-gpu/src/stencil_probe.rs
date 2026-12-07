//! mac: `VICTORY_STENCIL_PROBE=1` (off by default): the stencil plane of a
//! depth-stencil texture the screen probes' ray activation reads, once a
//! window, so one run says what the `.g` that pass loads from `t213`/`t59`
//! would hold.
//!
//! The pass reads the **G channel** of a depth-stencil texture twice
//! (`image_load dmask:0x2`, `~/MIXVI-runs/nanrays/report.md` §5.1) and the
//! title's own record for the slot says console format 19
//! (`R32G8X24_TYPELESS`), which the port binds as Metal 260
//! (`Depth32Float_Stencil8`, `crate::metal::format::pixel`). A shader read of
//! that is the **depth** plane, so `.g` is a constant 0. If the title meant the
//! stencil there, that pass reads 0 where it should read a stencil mask, and
//! nothing in the container says which it meant: only the texture's stencil
//! plane does.
//!
//! So this copies that plane out and counts it. The copy is an `X32_Stencil8`
//! view of the same texture (`MTLTextureView` of the depth-stencil texture's
//! stencil), an `R8_UINT` mirror and `sync_depth` mode 5 (stencil -> u8, the
//! path `metal::texture` already uses for its depth twin), then a blit into a
//! shared buffer. A blit straight off a depth-stencil texture needs
//! `MTLBlitOptionStencilFromDepthStencil` and the bridge's download passes no
//! blit options, so the mirror is what makes the plane readable as bytes.
//!
//! The line prints the bytes read, how many are not zero, how many distinct
//! values there are and the four most common of them. **An all-zero stencil
//! plane says binding it instead of the depth plane would change nothing**; a
//! plane with a few values says the pass could be reading a mask.
//!
//! It rides the ray probe's window (`crate::ray_probe`): the same pass, the
//! same once-a-window cadence, so it needs `VICTORY_RAY_PROBE=1` as well.
//!
//! Plain std, so its rules' tests run everywhere; the copy itself is Metal.

use std::fmt;
use std::sync::OnceLock;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// The title's name for the screen probes' ray activation, the pass whose
/// window this rides (`crate::ray_probe`'s programme).
pub(crate) const ACTIVATE_RAYS: &str = crate::ray_probe::ACTIVATE_RAYS;

/// `MTLPixelFormat` `Depth32Float_Stencil8`: what console format 19 becomes
/// ([`crate::metal::format::pixel`]), whose shader read is the depth plane.
pub(crate) const DEPTH32_FLOAT_STENCIL8: u64 = 260;

/// `MTLPixelFormat` `X32_Stencil8`: the same texture's stencil plane, whose
/// shader read puts the stencil in R.
pub(crate) const X32_STENCIL8: u64 = 261;

/// `MTLPixelFormat` `R8_UINT`: the mirror a `sync_depth` stencil conversion
/// writes into.
pub(crate) const R8_UINT: u64 = 13;

/// The console format this probe is about: `R32G8X24_TYPELESS`, the depth and
/// stencil texture's own format, which the port binds as the depth plane.
pub(crate) const TYPELESS_DEPTH_STENCIL: u32 = 19;

/// Bytes one window's copy reads of a plane: whole rows, so the first
/// `CAP_BYTES / row` of them. A screen-sized plane is a megabyte; a quarter of
/// it says what values the plane holds, which is what the question is.
pub(crate) const CAP_BYTES: u64 = 256 << 10;

/// Planes one window copies. The pass reads the whole screen-space family
/// (`t213`, `t208`-`t212`) the same way, and one plane of that family says what
/// its stencil holds; the rest are counted in `dropped`.
pub(crate) const KEPT_PLANES: usize = 4;

/// Values one line names, most common first.
pub(crate) const TOP: usize = 4;

/// What the read-back buffer is filled with before the copy: a plane that never
/// landed reads as this one value from end to end, which no copy of a real
/// stencil plane makes (it would mean every texel holds 205), so the line can
/// say `copy=no` rather than an all-zero plane that reads like "no stencil".
pub(crate) const SENTINEL: u8 = 0xcd;

/// Whether the probe is on (`VICTORY_STENCIL_PROBE=1`).
pub(crate) fn probe_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("VICTORY_STENCIL_PROBE");
        if on {
            tracing::info!(
                program = ACTIVATE_RAYS,
                planes = KEPT_PLANES,
                cap_bytes = CAP_BYTES,
                "VICTORY_STENCIL_PROBE=1: each window copies the stencil plane of a \
                 depth-stencil texture the screen probes' ray activation reads (with \
                 VICTORY_RAY_PROBE=1) and prints what it holds"
            );
        }
        on
    })
}

/// Whether `VICTORY_STENCIL_VIEW=1` is on: a format-19 shader-resource view of a
/// depth-stencil texture binds its stencil plane instead of the depth plane.
///
/// A localising switch, not a fix: it says whether moving the stencil into the
/// channel the pass reads changes what the pass does.
pub(crate) fn view_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = crate::switch::on("VICTORY_STENCIL_VIEW");
        if on {
            tracing::info!(
                "VICTORY_STENCIL_VIEW=1: a console format-19 shader-resource view of a \
                 depth-stencil texture binds Metal 261 (its stencil plane) instead of 260 \
                 (its depth plane); the view's channel map already puts that stencil in G"
            );
        }
        on
    })
}

/// Whether `VICTORY_STENCIL_VIEW`'s blanket takes a shader-resource view whose
/// record says console format `dxgi` of a depth-stencil texture: every format-19
/// view of one, whatever its plane slice. The switch's whole purpose, and
/// nothing but it reads this — the port's own rule is [`view_asks_stencil`].
///
/// `R32G8X24_TYPELESS` (19) is the depth/stencil texture itself, so a record
/// naming it is what a title that means the depth plane and a title that means
/// the stencil both write; only a shader resource's view and a single-sample one
/// move, because an unordered view writes and a multisampled one has no single
/// plane to read.
pub(crate) fn stencil_plane_for(dxgi: u32, unordered: bool, samples: u32) -> bool {
    !unordered && samples == 1 && dxgi == TYPELESS_DEPTH_STENCIL
}

/// Whether a shader-resource view asks a depth-stencil texture for its
/// **stencil** plane, which the host binds as [`X32_STENCIL8`] instead of the
/// depth plane (`crate::descriptor::metal::texture_entry`).
///
/// # The rule
/// The texture is two surfaces, and on the GPU they are two addresses: a title
/// asks for one by pointing an image descriptor at that surface. A view record
/// has no address of its own, so the same question is its **`PlaneSlice`** — 1
/// is the stencil, 0 the depth — or, for a title that names the plane in the
/// format instead, the two formats whose read *is* the stencil:
/// `X32_TYPELESS_G8X24_UINT` (22) and `X24_TYPELESS_G8_UINT` (47), which
/// `crate::metal::format::pixel` already binds as 261.
///
/// A record that names the texture's own typeless format (19) with plane 0 reads
/// the depth plane, which is the plain `R32G8X24_TYPELESS` read and what most
/// programs over such a texture want. No record at all reads the texture's own
/// description, i.e. the depth plane.
pub(crate) fn view_asks_stencil(desc: Option<&[u32; 10]>) -> bool {
    desc.is_some_and(|d| plane_slice(d) == 1 || stencil_format(d[0]))
}

/// The `PlaneSlice` of a shader-resource view's record — the title's view
/// description in the words `crate::descriptor::View::Shader` keeps.
///
/// Word 6 of a 2D view and word 8 of a 2D array one; the view kinds with no such
/// field (a buffer, a 1D view, a multisampled one, a 3D one) have one plane to
/// read and answer 0.
pub(crate) fn plane_slice(desc: &[u32; 10]) -> u32 {
    match desc[1] {
        4 => desc[6],
        5 => desc[8],
        _ => 0,
    }
}

/// Whether a view record's format names the stencil plane outright: the two
/// `G8X24` / `G8` integer views, whose read puts the stencil in G.
fn stencil_format(format: u32) -> bool {
    matches!(crate::resource::pc_format(format), 22 | 47)
}

/// Whether a slot's texture is one this probe copies: a depth-stencil texture,
/// whose shader read is the depth plane. Any record over one is copied, because
/// the plane's own bytes are the answer whichever channel the title asks for,
/// and the line prints the console format beside the Metal one.
pub(crate) fn stencil_plane_at(metal_format: u64) -> bool {
    metal_format == DEPTH32_FLOAT_STENCIL8
}

/// What one plane's bytes hold: how many were read, how many are not zero, how
/// many values there are, and the most common of them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Tally {
    pub bytes: u64,
    pub nonzero: u64,
    pub distinct: u32,
    /// `(value, count)`, most common first, at most [`TOP`]; a zero count is an
    /// unused slot.
    pub top: [(u8, u64); TOP],
}

impl Tally {
    /// The tally of `rows` rows of `width` bytes at the start of each `pitch` of
    /// `bytes`: the read-back buffer's rows are 256-byte aligned, and the bytes
    /// past `width` in a row are padding, not texels.
    pub(crate) fn of_rows(bytes: &[u8], pitch: usize, rows: u32, width: u32) -> Tally {
        let mut hist = [0u64; 256];
        let mut out = Tally::default();
        let width = width as usize;
        for row in 0..rows as usize {
            let at = row * pitch;
            let Some(line) = at.checked_add(width).and_then(|end| bytes.get(at..end)) else {
                break;
            };
            for &b in line {
                hist[usize::from(b)] += 1;
                out.bytes += 1;
                if b != 0 {
                    out.nonzero += 1;
                }
            }
        }
        out.distinct = hist.iter().filter(|&&n| n != 0).count() as u32;
        let mut values: Vec<(u8, u64)> = hist
            .iter()
            .enumerate()
            .filter(|&(_, &n)| n != 0)
            .map(|(v, &n)| (v as u8, n))
            .collect();
        // Most common first, then by value, so a line is the same for two runs
        // that read the same plane.
        values.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        for (slot, value) in out.top.iter_mut().zip(values) {
            *slot = value;
        }
        out
    }
}

impl fmt::Display for Tally {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "bytes={} nonzero={} distinct={} top=",
            self.bytes, self.nonzero, self.distinct
        )?;
        let mut any = false;
        for (value, count) in self.top.iter().take(TOP) {
            if *count == 0 {
                continue;
            }
            f.write_str(if any { "," } else { "" })?;
            write!(f, "{value}:{count}")?;
            any = true;
        }
        if !any {
            f.write_str("-")?;
        }
        Ok(())
    }
}

/// One plane, as the window prints it: the descriptor the pass reads it
/// through and what its stencil holds. An all-zero plane is the answer that
/// binding the stencil would change nothing, so the line also says whether the
/// copy landed at all ([`SENTINEL`]): a copy that never landed reads as zeros
/// too, and the two mean opposite things.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Plane {
    /// `t213 Srv i7 1280x720 fmt=19/260 rows=204/720`: the register the pass
    /// reads, the heap index of the slot, the plane's size and the slot's
    /// console and Metal formats, and the rows read of the plane's own.
    pub label: String,
    pub tally: Tally,
    /// Whether the copy landed: false when every byte read is still the fill
    /// [`SENTINEL`], which no copy made.
    pub landed: bool,
}

impl fmt::Display for Plane {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.label, self.tally)?;
        if !self.landed {
            f.write_str(" copy=no")?;
        }
        Ok(())
    }
}

/// One window's work.
#[derive(Debug, Default)]
pub(crate) struct Window {
    /// The planes this window asked a copy of, by label: one copy each, so a
    /// pass that dispatches sixty times a second copies one plane once.
    copied: Vec<String>,
    /// What those copies brought, once the GPU ran them: a copy finishes on the
    /// submit queue, so a plane can land in the window after the one that asked
    /// for it.
    pub planes: Vec<Plane>,
    /// Copies past [`KEPT_PLANES`].
    pub dropped: u64,
}

impl Window {
    /// Whether this window should copy `label`'s plane: once each, and at most
    /// [`KEPT_PLANES`] a window.
    pub(crate) fn copy_wanted(&mut self, label: &str) -> bool {
        if self.copied.iter().any(|seen| seen == label) {
            return false;
        }
        if self.copied.len() >= KEPT_PLANES {
            self.dropped += 1;
            return false;
        }
        self.copied.push(label.to_string());
        true
    }

    /// One plane's tally arrived.
    pub(crate) fn note(&mut self, plane: Plane) {
        if self.planes.len() >= KEPT_PLANES || self.planes.iter().any(|seen| seen.label == plane.label) {
            return;
        }
        self.planes.push(plane);
    }

    /// Takes the window and starts the next one.
    pub(crate) fn take(&mut self) -> (Vec<String>, Vec<Plane>, u64) {
        let copied = std::mem::take(&mut self.copied);
        let planes = std::mem::take(&mut self.planes);
        let dropped = std::mem::take(&mut self.dropped);
        (copied, planes, dropped)
    }
}

/// The window under way.
static WINDOW: Mutex<Option<Window>> = Mutex::new(None);

/// Carries one window's work into the report, so that a test can run it without
/// the process's own window ([`report`]).
fn window_with<T>(window: &Mutex<Option<Window>>, f: impl FnOnce(&mut Window) -> T) -> T {
    let mut guard = window.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(Window::default))
}

/// Whether this window should copy `label`'s stencil plane.
pub(crate) fn copy_wanted(label: &str) -> bool {
    probe_on() && window_with(&WINDOW, |w| w.copy_wanted(label))
}

/// One plane's tally, from the copy that brought it.
pub(crate) fn note(plane: Plane) {
    if probe_on() {
        window_with(&WINDOW, |w| w.note(plane));
    }
}

/// How many windows have printed a block, so a run's first one says so.
static PRINTED: AtomicU64 = AtomicU64::new(0);

/// Prints the window's planes, and starts the next window. Nothing at all when
/// the probe is off, and nothing for a window that copied no plane (the pass
/// did not dispatch, or read no depth-stencil texture: a line of zeroes reads
/// like a fault).
pub(crate) fn report(frames: f64) {
    if !probe_on() {
        return;
    }
    let (copied, planes, dropped) = window_with(&WINDOW, Window::take);
    if copied.is_empty() && planes.is_empty() {
        return;
    }
    let n = PRINTED.fetch_add(1, Ordering::Relaxed);
    tracing::info!(
        program = ACTIVATE_RAYS,
        frames = format_args!("{frames:.0}"),
        copied = copied.len(),
        planes = planes.len(),
        dropped,
        window = n,
        "metal stencil probe: the screen probes' ray activation's depth-stencil planes"
    );
    for plane in &planes {
        tracing::info!(program = ACTIVATE_RAYS, window = n, plane = %plane, "metal stencil probe");
    }
}

/// One plane's copy in flight: the mirror the stencil conversion wrote into and
/// the shared buffer it was blitted to, kept until the segment that recorded
/// them has run, and tallied then.
#[cfg(windows)]
pub(crate) struct Read {
    label: String,
    mirror: crate::metal::Handle,
    buffer: crate::metal::Handle,
    data: usize,
    pitch: usize,
    width: u32,
    rows: u32,
    len: usize,
}

// SAFETY: `data` points into the Metal shared buffer `buffer`, kept until Drop.
#[cfg(windows)]
unsafe impl Send for Read {}
// SAFETY: as for `Send`: it points into the Metal shared buffer `buffer`, kept until Drop.
#[cfg(windows)]
unsafe impl Sync for Read {}

#[cfg(windows)]
impl Drop for Read {
    fn drop(&mut self) {
        let Some(m) = crate::metal::metal() else { return };
        m.release(self.buffer);
        m.release(self.mirror);
    }
}

#[cfg(windows)]
impl Read {
    /// What the plane holds, read from the buffer the GPU copied into.
    pub(crate) fn plane(&self) -> Plane {
        // SAFETY: the buffer's persistent mapping, `len` bytes long, which the
        // segment that recorded the copy has finished; the rows read are inside
        // it.
        let bytes = unsafe { std::slice::from_raw_parts(self.data as *const u8, self.len) };
        let tally = Tally::of_rows(bytes, self.pitch, self.rows, self.width);
        // Every byte read still the fill says no copy landed: the buffer's rows
        // were never written.
        let landed = !(tally.bytes > 0 && tally.distinct == 1 && tally.top[0] == (SENTINEL, tally.bytes));
        Plane { label: self.label.clone(), tally, landed }
    }
}

/// mac (`VICTORY_STENCIL_PROBE`): records the copy of `t`'s stencil plane into a
/// shared read-back buffer, for [`Read::plane`] once the GPU has run it.
///
/// `None` unless the texture is a single-sample 2D `Depth32Float_Stencil8` one
/// (the only shape this asks about) and the view, mirror and buffer are made.
#[cfg(windows)]
pub(crate) fn record(
    stream: &mut crate::metal::Stream,
    t: &crate::metal::texture::MetalTexture,
    label: String,
) -> Option<Read> {
    use crate::metal::texture::kind;
    use crate::metal::{TextureArgs, metal};
    if t.format != DEPTH32_FLOAT_STENCIL8 || t.kind != kind::TWO || t.samples != 1 {
        return None;
    }
    let (width, height) = (t.width, t.height);
    if width == 0 || height == 0 {
        return None;
    }
    let pitch = u64::from(width).next_multiple_of(256);
    let rows = (CAP_BYTES / pitch).clamp(1, u64::from(height)) as u32;
    let len = usize::try_from(pitch * u64::from(rows)).ok()?;
    let stencil = t.view((X32_STENCIL8, kind::TWO, 0, 1, 0, 1, 0))?;
    let metal = metal()?;
    let mirror = metal.texture(TextureArgs {
        kind: kind::TWO,
        format: R8_UINT,
        width: u64::from(width),
        height: u64::from(height),
        usage: 1 | 2,
        storage: 2,
        ..Default::default()
    })?;
    let Some(buffer) = metal.new_buffer(len) else {
        metal.release(mirror.handle);
        return None;
    };
    // SAFETY: the buffer's persistent mapping, `len` bytes of it, which is the
    // allocation's own length.
    unsafe { std::ptr::write_bytes(buffer.cpu as *mut u8, SENTINEL, len) };
    stream.barrier();
    stream.sync_depth(5, stencil.handle, mirror.handle, width, height);
    stream.barrier();
    stream.download(mirror.handle, 0, 0, [0, 0, 0], [width, rows, 1], buffer.handle, 0, pitch, pitch * u64::from(rows));
    stream.barrier();
    Some(Read {
        label: format!("{label} rows={rows}/{height}"),
        mirror: mirror.handle,
        buffer: buffer.handle,
        data: buffer.cpu,
        pitch: pitch as usize,
        width,
        rows,
        len,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The format numbers this plain-std module decides with, as the Metal
    /// module spells them (`crate::metal::format::mtl`, which a host build does
    /// not have).
    #[cfg(windows)]
    #[test]
    fn the_plain_numbers_are_the_metal_ones() {
        use crate::metal::format::mtl;
        assert_eq!(DEPTH32_FLOAT_STENCIL8, mtl::DEPTH32_FLOAT_STENCIL8);
        assert_eq!(X32_STENCIL8, mtl::X32_STENCIL8);
        assert_eq!(R8_UINT, mtl::R8_UINT);
    }

    #[test]
    fn only_a_format_19_shader_resource_names_the_stencil_plane() {
        assert!(stencil_plane_for(19, false, 1), "the depth/stencil texture's own format");
        assert!(!stencil_plane_for(22, false, 1), "22 already asks for the stencil plane");
        assert!(!stencil_plane_for(21, false, 1), "21 asks for the depth plane");
        assert!(!stencil_plane_for(0, false, 1), "no record keeps the texture's own format");
        assert!(!stencil_plane_for(19, true, 1), "an unordered view writes");
        assert!(!stencil_plane_for(19, false, 4), "a multisampled view has no single plane");
    }

    /// A record's words as the title writes them: format, dimension, component
    /// mapping, padding, then the union.
    fn record(format: u32, dimension: u32, plane: u32) -> [u32; 10] {
        let mut d = [0u32; 10];
        d[0] = format;
        d[1] = dimension;
        d[2] = 0x1688;
        match dimension {
            // TEX2D: MostDetailedMip, MipLevels, PlaneSlice, ResourceMinLODClamp.
            4 => d[6] = plane,
            // TEX2DArray: ..., FirstArraySlice, ArraySize, PlaneSlice, MinLOD.
            5 => d[8] = plane,
            _ => {}
        }
        d
    }

    /// The rule that replaces the blanket switch: the plane a record asks for is
    /// its `PlaneSlice`, whatever format it spells out. The gap it closes is a
    /// record that names the texture's own typeless format (19) **and** plane 1
    /// — what an engine writes — which used to read the depth plane because only
    /// a record with no format at all was asked for its plane.
    #[test]
    fn a_records_plane_slice_picks_the_surface() {
        assert!(view_asks_stencil(Some(&record(19, 4, 1))), "a 2D view's PlaneSlice is word 6");
        assert!(!view_asks_stencil(Some(&record(19, 4, 0))), "plane 0 of 19 is the depth plane");
        assert!(view_asks_stencil(Some(&record(19, 5, 1))), "a 2D array view's PlaneSlice is word 8");
        assert!(!view_asks_stencil(Some(&record(19, 5, 0))), "plane 0 of a 2D array view");
        assert!(view_asks_stencil(Some(&record(20, 4, 1))), "the depth format's stencil plane");
        assert!(!view_asks_stencil(Some(&record(21, 4, 0))), "21 asks for the depth plane");
        assert!(!view_asks_stencil(None), "no record keeps the texture's own format");
    }

    /// An array view's first array slice (word 6) is not a plane: only word 8 is.
    #[test]
    fn an_array_views_first_slice_is_not_a_plane() {
        let mut d = record(19, 5, 0);
        d[6] = 1; // FirstArraySlice
        assert_eq!(plane_slice(&d), 0, "word 6 of a 2D array view is its first slice");
        assert!(!view_asks_stencil(Some(&d)));
        d[8] = 1;
        assert_eq!(plane_slice(&d), 1, "word 8 is its plane");
        assert!(view_asks_stencil(Some(&d)));
    }

    /// The two formats whose read is the stencil ask for it with no plane slice
    /// at all, and the view kinds without the field read the depth plane.
    #[test]
    fn a_stencil_format_asks_for_the_plane_by_name() {
        assert!(view_asks_stencil(Some(&record(22, 4, 0))), "X32_TYPELESS_G8X24_UINT");
        assert!(view_asks_stencil(Some(&record(47, 4, 0))), "X24_TYPELESS_G8_UINT");
        assert!(!view_asks_stencil(Some(&record(19, 4, 0))), "the typeless format is the depth plane");
        // Buffers, 1D views, multisampled ones and 3D ones have no PlaneSlice.
        for dimension in [1, 2, 3, 6, 7, 8, 9, 10] {
            let mut d = record(19, dimension, 0);
            d[6] = 1;
            d[8] = 1;
            assert_eq!(plane_slice(&d), 0, "view dimension {dimension} has no plane field");
            assert!(!view_asks_stencil(Some(&d)), "view dimension {dimension}");
        }
    }

    fn plane(label: &str) -> Plane {
        Plane { label: label.into(), tally: Tally::default(), landed: true }
    }

    #[test]
    fn a_zero_plane_reads_as_bytes_and_no_values() {
        let bytes = [0u8; 16];
        let tally = Tally::of_rows(&bytes, 16, 1, 16);
        assert_eq!((tally.bytes, tally.nonzero, tally.distinct), (16, 0, 1));
        assert_eq!(tally.top[0], (0, 16));
        assert_eq!(tally.to_string(), "bytes=16 nonzero=0 distinct=1 top=0:16");
    }

    #[test]
    fn a_plane_names_its_commonest_values_most_common_first() {
        // Three values, one of them once, and the tie broken by the value.
        let bytes = [5u8, 5, 5, 128, 128, 1, 0, 0];
        let tally = Tally::of_rows(&bytes, 8, 1, 8);
        assert_eq!((tally.bytes, tally.nonzero, tally.distinct), (8, 6, 4));
        assert_eq!(tally.top[..4], [(5, 3), (0, 2), (128, 2), (1, 1)]);
        assert_eq!(tally.to_string(), "bytes=8 nonzero=6 distinct=4 top=5:3,0:2,128:2,1:1");
    }

    #[test]
    fn a_row_reads_its_width_and_not_the_padding_behind_it() {
        // Two rows of four texels, 8 bytes a row: the padding is `0xff`.
        let mut bytes = [0xffu8; 16];
        bytes[..4].copy_from_slice(&[1, 0, 3, 0]);
        bytes[8..12].copy_from_slice(&[1, 0, 0, 0]);
        let tally = Tally::of_rows(&bytes, 8, 2, 4);
        assert_eq!((tally.bytes, tally.nonzero, tally.distinct), (8, 3, 3));
        assert_eq!(tally.top[..3], [(0, 5), (1, 2), (3, 1)]);
    }

    #[test]
    fn a_read_past_the_buffer_counts_the_rows_it_read() {
        // A copy shorter than its rows name: the tally stops, it does not panic.
        let bytes = [7u8; 8];
        let tally = Tally::of_rows(&bytes, 8, 4, 8);
        assert_eq!((tally.bytes, tally.nonzero), (8, 8));
    }

    #[test]
    fn a_plane_names_its_descriptor_its_size_its_formats_and_what_it_holds() {
        let plane = Plane {
            label: "t213 Srv i7 1280x720 fmt=19/260 rows=204/720".into(),
            tally: Tally {
                bytes: 261_120,
                nonzero: 180_334,
                distinct: 3,
                top: [(255, 179_000), (1, 1_200), (128, 134), (0, 0)],
            },
            landed: true,
        };
        assert_eq!(
            plane.to_string(),
            "t213 Srv i7 1280x720 fmt=19/260 rows=204/720 bytes=261120 nonzero=180334 \
             distinct=3 top=255:179000,1:1200,128:134"
        );
    }

    #[test]
    fn a_copy_that_never_landed_says_so_and_is_not_an_all_zero_plane() {
        // What the fill reads as: no copy, not a plane of 205s.
        let fill = [SENTINEL; 4];
        let tally = Tally::of_rows(&fill, 4, 1, 4);
        let missed = Plane { label: "t213 Srv i7 1280x720 fmt=19/260 rows=204/720".into(), tally, landed: false };
        assert!(missed.to_string().ends_with("copy=no"), "{missed}");
        let zeros = Tally::of_rows(&[0u8; 4], 4, 1, 4);
        let empty = Plane { tally: zeros, landed: true, ..missed.clone() };
        assert!(!empty.to_string().contains("copy=no"), "an all-zero plane landed: {empty}");
        assert!(empty.to_string().contains("nonzero=0 distinct=1 top=0:4"), "{empty}");
    }

    #[test]
    fn a_window_copies_a_plane_once_and_at_most_its_cap() {
        let mut w = Window::default();
        assert!(w.copy_wanted("t213"));
        assert!(!w.copy_wanted("t213"), "one copy a window");
        for k in 0..KEPT_PLANES + 3 {
            w.copy_wanted(&format!("t{}{k}", 208));
        }
        let (copied, _, dropped) = w.take();
        assert_eq!(copied.len(), KEPT_PLANES);
        assert_eq!(dropped, 4, "the rest are counted, not copied");
        let (copied, planes, dropped) = w.take();
        assert!(copied.is_empty() && planes.is_empty() && dropped == 0, "one window, not the run's");
    }

    #[test]
    fn a_window_keeps_one_line_a_plane() {
        let mut w = Window::default();
        w.note(plane("t213"));
        let mut second = plane("t213");
        second.tally.bytes = 4096;
        w.note(second);
        assert_eq!(w.planes.len(), 1, "the same plane twice in a window is one line");
        assert_eq!(w.planes[0].tally.bytes, 0);
        let (_, planes, _) = w.take();
        assert_eq!(planes.len(), 1);
    }
}
