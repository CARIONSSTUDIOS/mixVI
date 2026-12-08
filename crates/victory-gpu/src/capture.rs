//! Presented frames written to PNG files, to see what reaches the screen:
//! with `VICTORY_CAPTURE=<folder>`, every frame whose number is a power of
//! two (the frames the log reports) is saved as `frame-<n>.png`, at half
//! size. Only in builds with diagnostics.

use std::path::PathBuf;

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

/// The folder frames go to, if capturing.
pub(crate) fn folder() -> Option<&'static PathBuf> {
    static FOLDER: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    FOLDER
        .get_or_init(|| std::env::var_os("VICTORY_CAPTURE").map(PathBuf::from))
        .as_ref()
}

/// Frames listed in `VICTORY_CAPTURE_FRAMES` (comma-separated): saved
/// too, and their draws traced at debug level. `VICTORY_CAPTURE_WORLD`
/// lists frames counted from the first one that ran 500 draws (the world's
/// first, whose number depends on how fast the title loaded).
pub(crate) fn listed(n: u64) -> bool {
    let listed = in_list(n);
    // How far that counter gets, once every five hundred: a frame list the run
    // never reaches dumps nothing and used to say nothing either (run
    // `n12b-dump` asked for frame 7200, wrote no file, and left no clue).
    if n.is_multiple_of(500) {
        tracing::info!(frame = n, "capture: the present counter reached this frame");
    }
    listed
}

/// [`listed`] without the counter's line, for a caller asking again about a
/// frame the present already asked about.
fn in_list(n: u64) -> bool {
    static LIST: std::sync::OnceLock<Vec<u64>> = std::sync::OnceLock::new();
    let list = LIST.get_or_init(|| {
        let list = numbers("VICTORY_CAPTURE_FRAMES");
        if !list.is_empty() {
            tracing::info!(
                frames = ?list,
                world = WORLD.get().copied(),
                "capture: the frames listed, as the counter `host` asks about counts them"
            );
        }
        list
    });
    list.contains(&n) || WORLD.get().is_some_and(|&w| world_offsets().iter().any(|&k| w + k == n))
}

fn numbers(var: &str) -> Vec<u64> {
    let list = std::env::var(var).unwrap_or_default();
    list.split(',')
        .filter_map(|f| f.trim().parse().ok())
        .collect()
}

fn world_offsets() -> &'static [u64] {
    static OFFSETS: std::sync::OnceLock<Vec<u64>> = std::sync::OnceLock::new();
    OFFSETS.get_or_init(|| numbers("VICTORY_CAPTURE_WORLD"))
}

/// The first frame that ran 500 draws on the host.
static WORLD: std::sync::OnceLock<u64> = std::sync::OnceLock::new();

/// Frame `n` was presented: notes the world's first frame.
pub(crate) fn presented(n: u64) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static LAST: AtomicU64 = AtomicU64::new(0);
    let drawn = crate::draw::drawn();
    let draws = drawn - LAST.swap(drawn, Relaxed).min(drawn);
    if draws >= 500 && WORLD.get().is_none() && !world_offsets().is_empty() {
        let _ = WORLD.set(n);
        tracing::info!(frame = n, draws, "the world's first frame (VICTORY_CAPTURE_WORLD counts from it)");
    }
}

/// Whether frame `n` is saved.
pub(crate) fn wanted(n: u64) -> bool {
    folder().is_some() && (n.is_power_of_two() || listed(n))
}

/// Saves 8-bit RGBA or BGRA rows (`pitch` bytes apart) as frame `n`.
pub(crate) fn save(n: u64, width: u32, height: u32, pitch: usize, bgra: bool, rows: &[u8]) {
    save_as(&format!("frame-{n}"), width, height, pitch, bgra, rows);
}

/// Saves 8-bit RGBA or BGRA rows as `<name>.png`, at half size.
fn save_as(name: &str, width: u32, height: u32, pitch: usize, bgra: bool, rows: &[u8]) {
    let Some(folder) = folder() else { return };
    let (w, h) = ((width / 2).max(1), (height / 2).max(1));
    // Filter byte 0 per row, then RGB of every other pixel of every other row.
    let mut raw = Vec::with_capacity((w as usize * 3 + 1) * h as usize);
    for y in 0..h as usize {
        raw.push(0);
        let row = &rows[(2 * y).min(height as usize - 1) * pitch..];
        for x in 0..w as usize {
            let p = &row[(2 * x).min(width as usize - 1) * 4..][..3];
            if bgra {
                raw.extend([p[2], p[1], p[0]]);
            } else {
                raw.extend_from_slice(p);
            }
        }
    }
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut header = Vec::new();
    header.extend(w.to_be_bytes());
    header.extend(h.to_be_bytes());
    header.extend([8, 2, 0, 0, 0]); // 8-bit RGB
    chunk(&mut png, b"IHDR", &header);
    chunk(
        &mut png,
        b"IDAT",
        &miniz_oxide::deflate::compress_to_vec_zlib(&raw, 3),
    );
    chunk(&mut png, b"IEND", &[]);
    let path = folder.join(format!("{name}.png"));
    match std::fs::create_dir_all(folder).and_then(|()| std::fs::write(&path, png)) {
        Ok(()) => tracing::info!(path = %path.display(), "frame saved"),
        Err(e) => tracing::warn!(error = %e, path = %path.display(), "frame not saved"),
    }
}

fn chunk(png: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    png.extend((data.len() as u32).to_be_bytes());
    let start = png.len();
    png.extend(kind);
    png.extend(data);
    let crc = crc32(&png[start..]);
    png.extend(crc.to_be_bytes());
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

/// Records a copy of `texture` (in the copy-source state) into a
/// readback buffer.
pub(crate) fn read_back(
    device: &ID3D12Device,
    list: &ID3D12GraphicsCommandList,
    texture: &ID3D12Resource,
) -> Option<(ID3D12Resource, D3D12_PLACED_SUBRESOURCE_FOOTPRINT)> {
    let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
    let mut total = 0;
    // SAFETY: a live texture; outputs for one subresource.
    unsafe {
        let desc = texture.GetDesc();
        device.GetCopyableFootprints(
            &desc,
            0,
            1,
            0,
            Some(&mut footprint),
            None,
            None,
            Some(&mut total),
        );
    }
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_READBACK,
        ..Default::default()
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: total,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut buffer: Option<ID3D12Resource> = None;
    // SAFETY: plain creation; an open list; locations naming live resources.
    unsafe {
        device
            .CreateCommittedResource(
                &heap,
                D3D12_HEAP_FLAG_NONE,
                &desc,
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut buffer,
            )
            .ok()?;
        let buffer = buffer?;
        let to = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(&buffer),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: footprint,
            },
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(texture),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                SubresourceIndex: 0,
            },
        };
        list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
        Some((buffer, footprint))
    }
}

/// Saves a frame read back by [`read_back`] (8-bit color only).
pub(crate) fn save_read_back(
    frame: u64,
    buffer: &ID3D12Resource,
    footprint: &D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
) {
    let f = footprint.Footprint;
    let bgra = match f.Format {
        DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => false,
        DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => true,
        other => {
            tracing::warn!(format = other.0, "frame not saved: not 8-bit color");
            return;
        }
    };
    let mut data = std::ptr::null_mut();
    // SAFETY: the copy finished (every submission is waited for); the
    // mapping spans the footprint's rows.
    unsafe {
        if buffer.Map(0, None, Some(&mut data)).is_err() {
            return;
        }
        let len = f.RowPitch as usize * f.Height as usize;
        let rows = std::slice::from_raw_parts(data.cast::<u8>(), len);
        save(frame, f.Width, f.Height, f.RowPitch as usize, bgra, rows);
        buffer.Unmap(0, None);
    }
}

/// With `VICTORY_DUMP_TARGETS` set: title textures the frames listed in
/// `VICTORY_CAPTURE_FRAMES` render to or write, in first-use order, saved
/// at that frame's present as `frame-<n>-<i>-<resource>-<w>x<h>-f<format>.png`
/// (what each holds at the end of the frame; formats normalized to show
/// structure: floats scaled by their largest value, depth by its range).
/// The host copies are held: the title may release a target before the
/// frame is presented.
/// Each with the first pipeline that wrote it as an unordered-access view
/// (`-by-<pipeline>` in the name; `-black` when its colour is all zeros).
/// `VICTORY_DUMP_WRITERS` (shader hashes) adds, in any frame, the textures
/// a pipeline with one of them writes, the first frame it runs.
#[allow(clippy::type_complexity)]
static TARGETS: std::sync::Mutex<
    Vec<(usize, std::sync::Arc<crate::resource::HostTexture>, String)>,
> = std::sync::Mutex::new(Vec::new());

thread_local! {
    /// The pipeline whose draw or dispatch this thread is binding.
    static WRITER: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// Names the pipeline whose views this thread binds next (empty: none).
pub(crate) fn binding(pipeline: &str) {
    if dump_on() {
        WRITER.with(|w| pipeline.clone_into(&mut w.borrow_mut()));
    }
}

pub(crate) fn dump_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| folder().is_some() && crate::switch::on("VICTORY_DUMP_TARGETS"))
}

/// `VICTORY_DUMP_WRITERS`' hashes not dumped yet.
static WRITERS: std::sync::Mutex<Option<Vec<String>>> = std::sync::Mutex::new(None);

/// Buffers such a pipeline writes: title memory, its bytes when first
/// bound in the frame, the pipeline. Logged at the present: dwords changed
/// and dwords not zero.
#[allow(clippy::type_complexity)]
static BUFFERS: std::sync::Mutex<Vec<(usize, Vec<u8>, String)>> = std::sync::Mutex::new(Vec::new());

/// `VICTORY_PRESENT_TARGET=<width>x<height>:<format>[:<n>]`: present the
/// `n`-th (first-use order, default 0) texture of that size and DXGI format
/// the frame renders to or writes, in place of what the title presents, to
/// see a pass the final image does not show (e.g. the G-buffer while lighting
/// is still black). Frames without such a texture present as usual. The size
/// and format are the host texture's, as the target dumps' file names and
/// the "presenting a title texture" line give them.
fn present_spec() -> Option<(u64, u32, i32, usize)> {
    static SPEC: std::sync::OnceLock<Option<(u64, u32, i32, usize)>> = std::sync::OnceLock::new();
    *SPEC.get_or_init(|| {
        let v = std::env::var("VICTORY_PRESENT_TARGET").ok()?;
        let spec = parse_present_spec(&v);
        match spec {
            Some(spec) => tracing::info!(
                ?spec,
                "presenting a render target in place of the title's image"
            ),
            None => tracing::warn!(
                value = v.as_str(),
                "VICTORY_PRESENT_TARGET is not <width>x<height>:<format>[:<n>]: ignored"
            ),
        }
        spec
    })
}

fn parse_present_spec(v: &str) -> Option<(u64, u32, i32, usize)> {
    let mut parts = v.split(':');
    let (w, h) = parts.next()?.split_once('x')?;
    let format = parts.next()?.trim().parse().ok()?;
    let n = parts.next().map_or(Some(0), |n| n.trim().parse().ok())?;
    Some((w.trim().parse().ok()?, h.trim().parse().ok()?, format, n))
}

/// The frame being built and the textures it used that match
/// [`present_spec`], in first-use order.
#[allow(clippy::type_complexity)]
static PRESENTED: std::sync::Mutex<(
    u64,
    Vec<(usize, std::sync::Arc<crate::resource::HostTexture>)>,
)> = std::sync::Mutex::new((0, Vec::new()));

fn note_present(resource: crate::object::This) {
    let Some((w, h, format, _)) = present_spec() else {
        return;
    };
    let Some(copy) = crate::resource::host_copy(resource) else {
        return;
    };
    // SAFETY: a live resource.
    let d = unsafe { copy.texture.GetDesc() };
    if (d.Width, d.Height, d.Format.0) != (w, h, format)
        || d.SampleDesc.Count > 1
        || d.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
    {
        return;
    }
    // The window is a copy into the swap chain: only formats it takes.
    if crate::host::swap_format(d.Format).is_none() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            tracing::warn!(
                format,
                "VICTORY_PRESENT_TARGET names a format the window cannot show (it shows 9 to 14, \
                 23 to 25, 27 to 32, 87, 90 and 91): the title's image is shown; dump the target \
                 instead (VICTORY_DUMP_TARGETS)"
            );
        });
        return;
    }
    let frame = crate::queue::presented() + 1;
    let mut p = PRESENTED.lock().unwrap_or_else(|e| e.into_inner());
    if p.0 != frame {
        *p = (frame, Vec::new());
    }
    if !p.1.iter().any(|&(r, _)| r == resource as usize) {
        p.1.push((resource as usize, copy));
    }
}

/// At the present of `frame`: the texture to show in place of the title's,
/// if [`present_spec`] names one the frame used.
pub(crate) fn present_override(frame: u64) -> Option<std::sync::Arc<crate::resource::HostTexture>> {
    let (.., n) = present_spec()?;
    let mut p = PRESENTED.lock().unwrap_or_else(|e| e.into_inner());
    if p.0 != frame {
        return None;
    }
    let (_, list) = std::mem::take(&mut *p);
    list.into_iter().nth(n).map(|(_, t)| t)
}

/// Notes a title texture the frame being built renders to or writes (by a
/// command of `list`, whose submission dumps it again when the frame is
/// listed).
pub(crate) fn note_target(list: &crate::host::HostList, resource: crate::object::This) {
    if !resource.is_null() {
        note_present(resource);
    }
    if resource.is_null() || !dump_on() {
        return;
    }
    let by = WRITER.with(|w| w.borrow().clone());
    // Lists are recorded ahead of the frame that submits them.
    list.note_target(resource as usize, &by);
    if !listed(crate::queue::presented() + 1) {
        let mut writers = WRITERS.lock().unwrap_or_else(|e| e.into_inner());
        let writers = writers.get_or_insert_with(|| {
            let list = std::env::var("VICTORY_DUMP_WRITERS").unwrap_or_default();
            list.split(',').map(|h| h.trim().to_owned()).filter(|h| !h.is_empty()).collect()
        });
        if by.is_empty() || !writers.iter().any(|h| by.contains(h.as_str())) {
            return;
        }
        if let Some((at, len)) = crate::resource::buffer_bytes(resource) {
            let mut buffers = BUFFERS.lock().unwrap_or_else(|e| e.into_inner());
            if !buffers.iter().any(|b| b.0 == at as usize) {
                let mut before = vec![0u8; (len as usize).min(64 << 20) & !3];
                if crate::host::read_into(at, &mut before) {
                    buffers.push((at as usize, before, by));
                }
            }
            return;
        }
    }
    let mut targets = TARGETS.lock().unwrap_or_else(|e| e.into_inner());
    if !targets.iter().any(|(r, _, _)| *r == resource as usize)
        && let Some(copy) = crate::resource::host_copy(resource)
    {
        targets.push((resource as usize, copy, by));
    }
}

/// mac (`VICTORY_DUMP_TARGETS`): the textures noted as rendered to on
/// Metal, the resource that named each, and the present counter it was noted
/// at. A list is recorded ahead of the frame that submits it, so a note is
/// not the frame's own: the present decides which notes to read, and says
/// which presents they were noted at.
#[allow(clippy::type_complexity)]
static METAL_TARGETS: std::sync::Mutex<
    Vec<(usize, std::sync::Arc<crate::metal::texture::MetalTexture>, u64)>,
> = std::sync::Mutex::new(Vec::new());

/// mac (`VICTORY_DUMP_TARGETS`): notes title resource `resource`, whose
/// Metal texture `t` the frame being built renders to. [`note_target`] never
/// sees it: the host texture it holds is never made under Metal.
///
/// Noted whatever frame is being recorded, as the D3D12 note is: whether a
/// present is listed is only known at that present (`VICTORY_CAPTURE_WORLD`
/// is set there), and a list recorded earlier and re-executed is not noted
/// again. The newest texture of a resource replaces the one noted before it.
pub(crate) fn note_metal_target(
    resource: crate::object::This,
    t: &std::sync::Arc<crate::metal::texture::MetalTexture>,
) {
    if resource.is_null() || !dump_on() {
        return;
    }
    let noted = crate::queue::presented();
    let mut targets = METAL_TARGETS.lock().unwrap_or_else(|e| e.into_inner());
    match targets.iter_mut().find(|(r, ..)| *r == resource as usize) {
        Some(entry) => *entry = (resource as usize, t.clone(), noted),
        None => targets.push((resource as usize, t.clone(), noted)),
    }
}

/// Whether textures wait to be dumped at this present.
pub(crate) fn has_targets() -> bool {
    !TARGETS.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
        || !BUFFERS.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
}

/// At the present of frame `frame`: saves the noted targets.
pub(crate) fn dump_targets(frame: u64) {
    use std::sync::atomic::Ordering::Relaxed;
    let targets = std::mem::take(&mut *TARGETS.lock().unwrap_or_else(|e| e.into_inner()));
    let buffers = std::mem::take(&mut *BUFFERS.lock().unwrap_or_else(|e| e.into_inner()));
    // Writers dumped once.
    if let Some(writers) = WRITERS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        writers.retain(|h| {
            !targets.iter().any(|t| t.2.contains(h.as_str()))
                && !buffers.iter().any(|b| b.2.contains(h.as_str()))
        });
    }
    for (at, before, by) in &buffers {
        let mut after = vec![0u8; before.len()];
        if !crate::host::read_into(*at as *const u8, &mut after) {
            continue;
        }
        let dwords = |b: &[u8]| -> Vec<u32> {
            b.chunks(4).map(|c| u32::from_le_bytes(c.try_into().unwrap_or_default())).collect()
        };
        let (old, new) = (dwords(before), dwords(&after));
        let changed = old.iter().zip(&new).filter(|(a, b)| a != b).count();
        let set = new.iter().filter(|&&x| x != 0).count();
        tracing::info!(
            frame,
            buffer = format_args!("{at:#x}"),
            dwords = new.len(),
            changed,
            set,
            by = by.as_str(),
            "a buffer the named pipeline writes, at the present"
        );
    }
    // mac (`VICTORY_DUMP_TARGETS`): the Metal targets noted so far, read with
    // a blit of our own: the host copies below never exist there, and a listed
    // present is decided here, where `VICTORY_CAPTURE_WORLD` is known.
    if dump_on() && crate::metal::on() {
        dump_metal_targets(frame);
    }
    let Some(host) = crate::host::host() else { return };
    for (i, (resource, copy, by)) in targets.iter().enumerate() {
        let texture = &copy.texture;
        // SAFETY: a live resource.
        let d = unsafe { texture.GetDesc() };
        if d.SampleDesc.Count > 1 || d.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
            continue;
        }
        // Every submission has run; the dump's list moves it there and back.
        let state = copy.state.load(Relaxed);
        let target = (i, *resource as crate::object::This, by.as_str());
        dump_one(host, texture, state, &format!("frame-{frame}"), target, &d);
    }
}

/// mac: how long the dump waits for the GPU, for the frame's own work and then
/// for each copy.
const METAL_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// mac (`VICTORY_DUMP_TARGETS`): at the present of a listed `frame`, saves
/// what the targets noted so far hold. Colour targets only: depth, and the
/// textures a shader writes through an unordered-access view, are not noted
/// on Metal at all.
fn dump_metal_targets(frame: u64) {
    if !in_list(frame) {
        return;
    }
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| {
        tracing::info!(
            "VICTORY_DUMP_TARGETS: on Metal, colour targets are dumped; depth and the textures a \
             shader writes through an unordered-access view are not noted at all"
        );
    });
    let targets = std::mem::take(&mut *METAL_TARGETS.lock().unwrap_or_else(|e| e.into_inner()));
    if targets.is_empty() {
        tracing::info!(
            frame,
            "no Metal target was noted: a list recorded while the dump was off, or re-executed \
             since it was recorded, is not noted again"
        );
        return;
    }
    let Some(metal) = crate::metal::metal() else {
        tracing::info!(frame, noted = targets.len(), "no Metal bridge: targets not read");
        return;
    };
    // A list is recorded ahead of the frame that submits it, so these are not
    // this frame's by construction: the presents they were noted at say which
    // frames recorded them.
    tracing::info!(
        frame,
        noted = targets.len(),
        first = targets.iter().map(|t| t.2).min().unwrap_or(frame),
        last = targets.iter().map(|t| t.2).max().unwrap_or(frame),
        "the Metal targets noted so far: a list is recorded ahead of the frame that submits it, so \
         one of these may be a neighbouring frame's, and a list re-executed since it was recorded \
         is not noted again"
    );
    // The frame's own work may still sit in the submit FIFO: `settle_late` and
    // `settle_for_present` return at once under Metal (no host), and
    // `queue::present` runs after this dump, so a copy committed here would
    // reach the GPU before the passes that fill what it copies.
    if !wait_enqueued(metal, frame) {
        return;
    }
    // What to copy and where: one buffer holds every target's rows, so the
    // frame's targets take one submit and one wait between them.
    let mut copies: Vec<MetalCopy> = Vec::with_capacity(targets.len());
    let mut total = 0;
    for (i, (resource, t, _)) in targets.iter().enumerate() {
        let Some(copy) = metal_copy(frame, i, *resource as crate::object::This, t, total) else {
            continue;
        };
        total = copy.offset + copy.bytes;
        copies.push(copy);
    }
    if copies.is_empty() {
        return;
    }
    let Some(buffer) = metal.new_buffer(total.next_multiple_of(65536)) else {
        tracing::info!(frame, bytes = total, "targets not read: no buffer of that size");
        return;
    };
    let mut stream = crate::metal::Stream::default();
    for copy in &copies {
        stream.download(
            copy.texture.handle,
            0,
            0,
            [0, 0, 0],
            [copy.texture.width, copy.texture.height, 1],
            buffer.handle,
            copy.offset as u64,
            copy.pitch as u64,
            copy.bytes as u64,
        );
    }
    // Blocking: the present waits for the dump, as the D3D12 one does, and the
    // copies were committed after the frame's own work had run
    // (`wait_enqueued`).
    let read = metal
        .submit(&mut stream)
        .is_ok_and(|serial| metal.wait(serial, METAL_WAIT) >= serial);
    if read {
        // SAFETY: the copies have run; `cpu` maps the buffer, `total` long.
        let rows = unsafe { std::slice::from_raw_parts(buffer.cpu as *const u8, total) };
        for copy in &copies {
            save_metal_copy(frame, copy, &rows[copy.offset..][..copy.bytes]);
        }
    } else {
        tracing::info!(frame, copies = copies.len(), "targets not read: the copy did not finish");
    }
    crate::metal::memory::bury(buffer.handle);
}

/// mac: whether the GPU has run everything the submit queue held here.
/// `pending_token` counts every commit of the process, `serial_for_token`
/// flushes the queue and names the serial that outlives them all, so a copy
/// committed after this one returns reads what the frame left behind.
fn wait_enqueued(metal: &crate::metal::Metal, frame: u64) -> bool {
    // Work still held has not been enqueued at all (`pump_held` runs only what
    // may run), so the token below would name an older frame and the dump would
    // read texels this frame has not written yet.
    if crate::metal::queue::any_held() {
        tracing::info!(
            frame,
            "targets not read: the frame's work is still held, so what the targets hold is a \
             frame behind"
        );
        return false;
    }
    let token = crate::metal::queue::pending_token();
    let Some(serial) = crate::metal::queue::serial_for_token(token) else {
        return true;
    };
    if metal.wait(serial, METAL_WAIT) >= serial {
        return true;
    }
    tracing::warn!(frame, "targets not read: the frame's enqueued work did not finish");
    false
}

/// mac: the DXGI format a Metal target's rows are in, and its texel's bytes:
/// the one the title named, where the texture holds that format's texels as
/// they are ([`crate::metal::format::pixel`]). `None` where Metal holds
/// another layout - a packed 16-bit target is RGBA8 there, a 24-bit depth
/// 32-bit float with stencil - whose bytes this decode would misread.
fn metal_format(t: &crate::metal::texture::MetalTexture) -> Option<(u32, usize)> {
    let (format, held) = (crate::resource::pc_format(t.console_format), t.format);
    let (depth, stencil) =
        (crate::metal::format::has_depth(held), crate::metal::format::has_stencil(held));
    if depth || stencil || crate::metal::format::pixel(format) != held {
        return None;
    }
    let (bytes, blocks) = crate::resource::element(format)?;
    (blocks == 1).then_some((format, bytes as usize))
}

/// mac (`VICTORY_DUMP_TARGETS`): one target of a dump and where its rows land
/// in the read-back buffer.
struct MetalCopy {
    /// Its place in the order the targets were noted, which names the PNG.
    i: usize,
    resource: crate::object::This,
    texture: std::sync::Arc<crate::metal::texture::MetalTexture>,
    /// The DXGI format its rows hold, and its texel's bytes.
    format: u32,
    width: usize,
    height: usize,
    /// Bytes a row, and the bytes of the whole copy.
    pitch: usize,
    bytes: usize,
    /// Where its rows start in the buffer.
    offset: usize,
}

/// mac: the copy of one noted target, at the next 256-byte boundary after
/// `after`, or the line saying why it is not copied.
fn metal_copy(
    frame: u64,
    i: usize,
    resource: crate::object::This,
    t: &std::sync::Arc<crate::metal::texture::MetalTexture>,
    after: usize,
) -> Option<MetalCopy> {
    // The `Arc` pins the texture, not its texels: a target the title remade has
    // had its space handed back to the alias pool (`retire_aliasable`), and a
    // copy read now would show whatever took it under this resource's name. A
    // texture the title did not remake is still the one the resource names.
    match crate::metal::texture::texture_if_made(resource) {
        Some(live) if live.handle == t.handle => {}
        Some(_) => {
            tracing::info!(
                frame,
                ?resource,
                "target not dumped: Metal remade its texture since it was noted"
            );
            return None;
        }
        None => {
            tracing::info!(
                frame,
                ?resource,
                "target not dumped: it is no longer the resource's texture"
            );
            return None;
        }
    }
    let Some((format, texel)) = metal_format(t) else {
        tracing::info!(
            frame,
            ?resource,
            metal_format = t.format,
            console_format = t.console_format,
            "target not dumped: Metal holds it in another format"
        );
        return None;
    };
    if t.width == 0 || t.height == 0 {
        tracing::info!(
            frame,
            ?resource,
            width = t.width,
            height = t.height,
            "target not dumped: no texels"
        );
        return None;
    }
    if t.samples > 1 {
        tracing::info!(frame, ?resource, samples = t.samples, "target not dumped: multi-sampled");
        return None;
    }
    let (width, height) = (t.width as usize, t.height as usize);
    // Rows a multiple of 256 bytes, as every copy here rounds them (`texback`),
    // and every copy starts on one.
    let pitch = (width * texel).next_multiple_of(256);
    let bytes = pitch * height;
    Some(MetalCopy {
        i,
        resource,
        texture: t.clone(),
        format,
        width,
        height,
        pitch,
        bytes,
        offset: after.next_multiple_of(256),
    })
}

/// mac: one copy's rows decoded and saved as the D3D12 dump saves a target
/// (`frame-<n>-<i>-<resource>-<w>x<h>-f<format>`, `-black` when its colour is
/// all zeros).
fn save_metal_copy(frame: u64, copy: &MetalCopy, rows: &[u8]) {
    let Some(rgba) = to_rgba(copy.format, copy.width, copy.height, copy.pitch, rows) else {
        tracing::info!(frame, ?copy.resource, format = copy.format, "target not dumped: format");
        return;
    };
    let black = rgba.chunks(4).all(|p| p[..3] == [0, 0, 0]);
    let mut name = format!(
        "frame-{frame}-{:02}-{:?}-{}x{}-f{}",
        copy.i, copy.resource, copy.texture.width, copy.texture.height, copy.format
    );
    if black {
        name.push_str("-black");
    }
    tracing::info!(
        frame,
        resource = ?copy.resource,
        width = copy.texture.width,
        height = copy.texture.height,
        format = copy.format,
        black,
        name = name.as_str(),
        "a target noted before this present, read back at a listed frame"
    );
    save_as(&name, copy.texture.width, copy.texture.height, copy.width * 4, false, &rgba);
}

/// After submission `sub` of a listed frame has run: the textures its lists
/// rendered to or wrote, as `frame-<n>-s<sub>-<i>-...` (what each holds
/// then, to follow a frame pass by pass).
pub(crate) fn dump_submission(sub: u64, targets: &[(usize, String)]) {
    use std::sync::atomic::Ordering::Relaxed;
    let Some(host) = crate::host::host() else { return };
    let frame = crate::queue::presented() + 1;
    peek(&format!("frame-{frame}-s{sub:04}"));
    for (i, (resource, by)) in targets.iter().enumerate() {
        let Some(copy) = crate::resource::host_copy(*resource as crate::object::This) else {
            continue;
        };
        let texture = &copy.texture;
        // SAFETY: a live resource.
        let d = unsafe { texture.GetDesc() };
        if d.SampleDesc.Count > 1 || d.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
            continue;
        }
        let state = copy.state.load(Relaxed);
        let target = (i, *resource as crate::object::This, by.as_str());
        dump_one(host, texture, state, &format!("frame-{frame}-s{sub:04}"), target, &d);
        // A depth texture's writable twin (`crate::twin`): what unordered
        // views wrote, which reaches the depth texture at its next use.
        for (p, plane) in copy.twin.get().and_then(Option::as_ref).iter().flat_map(|t| t.planes.iter().enumerate()) {
            // SAFETY: a live resource.
            let pd = unsafe { plane.texture.GetDesc() };
            let by = format!("{by}-twin{p}");
            let target = (i, *resource as crate::object::This, by.as_str());
            dump_one(host, &plane.texture, plane.state.load(Relaxed), &format!("frame-{frame}-s{sub:04}"), target, &pd);
        }
    }
}

/// `VICTORY_PEEK=<address>[:<bytes>],...` (hex addresses, 16 bytes by
/// default): those bytes of title memory, as dwords and floats, after each
/// submission of a listed frame.
/// mac (`VICTORY_PEEK`): the same bytes, at the present of a listed frame.
/// `peek` was written for the D3D12 submission path, which never runs when
/// Metal is on, so a listed frame would never print them here otherwise.
pub(crate) fn peek_at_present() {
    peek("at the present");
}

fn peek(when: &str) {
    static LIST: std::sync::OnceLock<Vec<(u64, usize)>> = std::sync::OnceLock::new();
    let list = LIST.get_or_init(|| {
        std::env::var("VICTORY_PEEK")
            .unwrap_or_default()
            .split(',')
            .filter_map(|e| {
                let (a, n) = e.split_once(':').unwrap_or((e, "16"));
                let a = u64::from_str_radix(a.trim().trim_start_matches("0x"), 16).ok()?;
                Some((a, n.trim().parse().ok()?))
            })
            .collect()
    });
    for &(at, len) in list {
        let mut bytes = vec![0u8; len.min(256)];
        if !crate::host::read_into(at as *const u8, &mut bytes) {
            tracing::info!("peek {when} {at:#x}: not readable here");
            continue;
        }
        let words: Vec<String> = bytes
            .chunks(4)
            .map(|c| {
                let w = u32::from_le_bytes(c.try_into().unwrap_or_default());
                format!("{w:#x}={}", f32::from_bits(w))
            })
            .collect();
        tracing::info!("peek {when} {at:#x}: {}", words.join(" "));
    }
}

/// In a listed frame: copies an indirect execution's records (`args`: the
/// list's argument buffer and offset, in the indirect-argument state) and
/// its count (a title buffer's copy) to readback memory,
/// logged once the list has run: how many records ask for work, and the
/// first ones.
pub(crate) fn read_indirect(
    list: &crate::host::HostList,
    args: (&ID3D12Resource, u64),
    count: Option<(&ID3D12Resource, u64)>,
    (kind, stride, max): (u32, u32, u32),
    name: String,
    always: bool,
) {
    struct Readback(ID3D12Resource);
    // SAFETY: D3D12 objects are free-threaded.
    unsafe impl Send for Readback {}
    // SAFETY: as above.
    unsafe impl Sync for Readback {}
    let Some(host) = crate::host::host() else { return };
    let len = u64::from(stride) * u64::from(max.max(1));
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: len + 4,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
    let mut buffer: Option<ID3D12Resource> = None;
    let l = &list.list;
    use crate::host::transition;
    let (arg_state, copy) = (D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT, D3D12_RESOURCE_STATE_COPY_SOURCE);
    // SAFETY: plain creation; an open list and live buffers in the states
    // named, put back after the copies.
    unsafe {
        if host
            .device
            .CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut buffer)
            .is_err()
        {
            return;
        }
        let Some(buffer) = buffer else { return };
        l.ResourceBarrier(&[transition(args.0, arg_state, copy)]);
        l.CopyBufferRegion(&buffer, 0, args.0, args.1, len);
        if let Some((c, at)) = count {
            // A title buffer's copy: never transitioned, the read promotes it.
            l.CopyBufferRegion(&buffer, len, c, at, 4);
        }
        l.ResourceBarrier(&[transition(args.0, copy, arg_state)]);
        list.keep(&buffer);
        let buffer = Readback(buffer);
        let counted = count.is_some();
        list.defer_after(move || {
            // Recorded ahead: logged if the frame running it is listed.
            let frame = crate::queue::presented() + 1;
            if !always && !listed(frame) {
                return;
            }
            let mut data = std::ptr::null_mut();
            if buffer.0.Map(0, None, Some(&mut data)).is_err() {
                return;
            }
            let words = std::slice::from_raw_parts(data.cast::<u32>(), (len as usize + 4) / 4);
            let n = counted.then(|| words[len as usize / 4]);
            let records = n.unwrap_or(max).min(max) as usize;
            let step = stride as usize / 4;
            let first = |r: usize| &words[r * step..r * step + step.min(4)];
            // Draws: vertices (or indices) × instances; dispatches: groups.
            let work = |r: usize| -> u64 {
                let w = first(r);
                match kind {
                    0 | 1 => u64::from(w[0]) * u64::from(w.get(1).copied().unwrap_or(1)),
                    _ => w.iter().take(3).map(|&x| u64::from(x)).product(),
                }
            };
            let busy = (0..records).filter(|&r| work(r) > 0).count();
            let total: u64 = (0..records).map(work).sum();
            let shown: Vec<&[u32]> = (0..records.min(4)).map(first).collect();
            tracing::info!(
                target: "victory_gpu::trace",
                "indirect kind {kind} max {max} count {n:?}: {busy} of {records} records with work, {total} in all; first {shown:?} {name} frame {frame}"
            );
            buffer.0.Unmap(0, None);
        });
    }
}

fn dump_one(
    host: &crate::host::Host,
    texture: &ID3D12Resource,
    state: u32,
    prefix: &str,
    (i, resource, by): (usize, crate::object::This, &str),
    d: &D3D12_RESOURCE_DESC,
) {
    let Ok(list) = host.new_list() else { return };
    let state = D3D12_RESOURCE_STATES(crate::host::legal_state(texture, state) as i32);
    let copy = D3D12_RESOURCE_STATE_COPY_SOURCE;
    // SAFETY: an open list of ours and a live texture.
    let read = unsafe {
        if state != copy {
            list.list
                .ResourceBarrier(&[crate::host::transition(texture, state, copy)]);
        }
        let read = read_back(&host.device, &list.list, texture);
        if state != copy {
            list.list
                .ResourceBarrier(&[crate::host::transition(texture, copy, state)]);
        }
        read
    };
    list.close();
    host.execute(&[&list]);
    let Some((buffer, footprint)) = read else {
        return;
    };
    let f = footprint.Footprint;
    let mut data = std::ptr::null_mut();
    // SAFETY: the copy finished; the mapping spans the footprint's rows.
    unsafe {
        if buffer.Map(0, None, Some(&mut data)).is_err() {
            return;
        }
        let pitch = f.RowPitch as usize;
        let rows = std::slice::from_raw_parts(data.cast::<u8>(), pitch * f.Height as usize);
        // Tiny targets (exposure, averages): their values as they are.
        if f.Width * f.Height <= 16 {
            let texel = crate::resource::element(f.Format.0 as u32).map_or(4, |(b, _)| b as usize);
            let words: Vec<String> = (0..f.Height as usize)
                .flat_map(|y| rows[y * pitch..][..f.Width as usize * texel].chunks(4))
                .map(|c| {
                    let w = u32::from_le_bytes(c.try_into().unwrap_or_default());
                    format!("{w:#x}={}", f32::from_bits(w))
                })
                .collect();
            tracing::info!(?resource, format = f.Format.0, "tiny target {prefix}-{i:02}: {}", words.join(" "));
        }
        // A 24-bit depth plane copies out as 32-bit words (`R32_TYPELESS`):
        // decode it as depth, not as floats (all denormals, shown black).
        let format = if matches!(d.Format.0, 44..=47) { d.Format.0 } else { f.Format.0 };
        // A texture a traced pipeline reads (`VICTORY_TRACE_READS`): its
        // values are logged (the "target values" line before this one),
        // nothing is saved: it may be one of the title's own textures.
        if by.starts_with("read ") {
            let rgba = to_rgba(format as u32, f.Width as usize, f.Height as usize, pitch, rows);
            let colour = match &rgba {
                Some(rgba) if rgba.chunks(4).all(|p| p[..3] == [0, 0, 0]) => "all zero",
                Some(_) => "not all zero",
                None => "format not decoded",
            };
            tracing::info!(
                "read texture {prefix}-{i:02} {resource:?} {}x{}x{} f{} levels {} ({by}): {colour}",
                d.Width,
                d.Height,
                d.DepthOrArraySize,
                d.Format.0,
                d.MipLevels
            );
            buffer.Unmap(0, None);
            return;
        }
        if let Some(rgba) = to_rgba(format as u32, f.Width as usize, f.Height as usize, pitch, rows) {
            let mut name = format!(
                "{prefix}-{i:02}-{resource:?}-{}x{}-f{}",
                d.Width, d.Height, d.Format.0
            );
            // The pipeline's hashes (its name is "[stage hash, ...]").
            let by: String = by.chars().filter(char::is_ascii_alphanumeric).collect();
            if !by.is_empty() {
                name.push_str("-by-");
                name.push_str(&by);
            }
            // Whether anything but zeros is there (a dump is normalized).
            if rgba.chunks(4).all(|p| p[..3] == [0, 0, 0]) {
                name.push_str("-black");
            }
            save_as(&name, f.Width, f.Height, f.Width as usize * 4, false, &rgba);
        } else {
            tracing::info!(format = f.Format.0, ?resource, "target not dumped: format");
        }
        buffer.Unmap(0, None);
    }
}

fn half(h: u16) -> f32 {
    let (sign, exp, man) = (
        (h >> 15) as u32,
        ((h >> 10) & 0x1f) as i32,
        (h & 0x3ff) as f32,
    );
    let v = match exp {
        0 => man * 2f32.powi(-24),
        31 if man != 0.0 => f32::NAN,
        31 => f32::INFINITY,
        e => (1.0 + man / 1024.0) * 2f32.powi(e - 15),
    };
    if sign == 1 { -v } else { v }
}

/// A float packed in `bits` with a 5-bit exponent and `man` mantissa bits
/// (the 11- and 10-bit floats of R11G11B10).
fn small_float(bits: u32, man: u32) -> f32 {
    let (exp, m) = ((bits >> man) & 0x1f, (bits & ((1 << man) - 1)) as f32);
    match exp {
        0 => m / (1 << man) as f32 * 2f32.powi(-14),
        31 if m != 0.0 => f32::NAN,
        31 => f32::INFINITY,
        e => (1.0 + m / (1 << man) as f32) * 2f32.powi(e as i32 - 15),
    }
}

/// Rows of a host format as 8-bit RGBA: 8-bit color as is, everything else
/// as channel values scaled so the largest finite one is white (single
/// channels: lowest black, highest white, as grey). `None` for formats not
/// handled.
fn to_rgba(format: u32, w: usize, h: usize, pitch: usize, rows: &[u8]) -> Option<Vec<u8>> {
    let px = |x: usize, y: usize, n: usize| &rows[y * pitch + x * n..][..n];
    let u16_at = |b: &[u8], i: usize| u16::from_le_bytes([b[2 * i], b[2 * i + 1]]);
    let u32_at = |b: &[u8], i: usize| u32::from_le_bytes(b[4 * i..4 * i + 4].try_into().unwrap_or([0; 4]));
    if matches!(format, 42 | 43) {
        let words = (0..h)
            .flat_map(|y| (0..w).map(move |x| (x, y)))
            .map(|(x, y)| u32_at(px(x, y, 4), 0));
        return Some(r32_integer_to_rgba(format, words));
    }
    let mut out = Vec::with_capacity(w * h * 4);
    // Channel values as floats, then scaled.
    type Decode = Box<dyn Fn(&[u8]) -> [f32; 3]>;
    let (n, decode): (usize, Decode) = match format {
        27..=32 => {
            // The PNG drops alpha: its range and how many texels have each
            // channel zero are logged.
            let (mut low, mut high, mut zero) = ([255u8; 4], [0u8; 4], [0usize; 4]);
            for y in 0..h {
                for x in 0..w {
                    let p = px(x, y, 4);
                    for c in 0..4 {
                        (low[c], high[c]) = (low[c].min(p[c]), high[c].max(p[c]));
                        zero[c] += usize::from(p[c] == 0);
                    }
                    out.extend([p[0], p[1], p[2], 255]);
                }
            }
            tracing::info!(format, ?low, ?high, ?zero, texels = w * h, "target values (8-bit, RGBA)");
            return Some(out);
        }
        // B8G8R8A8 and B8G8R8X8 (89 is R10G10B10_XR_BIAS_A2, below).
        87 | 88 | 90..=93 => {
            for y in 0..h {
                for x in 0..w {
                    let p = px(x, y, 4);
                    out.extend([p[2], p[1], p[0], 255]);
                }
            }
            return Some(out);
        }
        23..=25 | 89 => (
            4,
            Box::new(move |b| {
                let v = u32_at(b, 0);
                [
                    (v & 0x3ff) as f32,
                    (v >> 10 & 0x3ff) as f32,
                    (v >> 20 & 0x3ff) as f32,
                ]
            }),
        ),
        26 => (
            4,
            Box::new(move |b| {
                let v = u32_at(b, 0);
                [
                    small_float(v & 0x7ff, 6),
                    small_float(v >> 11 & 0x7ff, 6),
                    small_float(v >> 22, 5),
                ]
            }),
        ),
        9..=10 => (
            8,
            Box::new(move |b| [half(u16_at(b, 0)), half(u16_at(b, 1)), half(u16_at(b, 2))]),
        ),
        11..=14 => (
            8,
            Box::new(move |b| [0, 1, 2].map(|i| f32::from(u16_at(b, i)))),
        ),
        33..=34 => (
            4,
            Box::new(move |b| [half(u16_at(b, 0)), half(u16_at(b, 1)), 0.0]),
        ),
        1..=2 => (
            16,
            Box::new(move |b| [0, 1, 2].map(|i| f32::from_bits(u32_at(b, i)))),
        ),
        15..=16 => (
            8,
            Box::new(move |b| {
                [
                    f32::from_bits(u32_at(b, 0)),
                    f32::from_bits(u32_at(b, 1)),
                    0.0,
                ]
            }),
        ),
        35..=38 => (
            4,
            Box::new(move |b| [f32::from(u16_at(b, 0)), f32::from(u16_at(b, 1)), 0.0]),
        ),
        48..=52 => (
            2,
            Box::new(move |b| [f32::from(b[0]), f32::from(b[1]), 0.0]),
        ),
        // Single channels (and depth planes): shown as grey.
        39..=41 => (4, Box::new(move |b| [f32::from_bits(u32_at(b, 0)); 3])),
        19..=22 => (8, Box::new(move |b| [f32::from_bits(u32_at(b, 0)); 3])),
        44..=47 => (4, Box::new(move |b| [(u32_at(b, 0) & 0xff_ffff) as f32; 3])),
        53..=54 => (2, Box::new(move |b| [half(u16_at(b, 0)); 3])),
        55..=59 => (2, Box::new(move |b| [f32::from(u16_at(b, 0)); 3])),
        60..=65 => (1, Box::new(move |b| [f32::from(b[0]); 3])),
        _ => return None,
    };
    let values: Vec<[f32; 3]> = (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .map(|(x, y)| decode(px(x, y, n)))
        .collect();
    let grey = matches!(format, 19..=22 | 39..=41 | 44..=47 | 53..=65);
    let finite = values.iter().flatten().copied().filter(|v| v.is_finite());
    let (low, max) = if grey {
        finite.fold((f32::MAX, f32::MIN), |(l, h), v| (l.min(v), h.max(v)))
    } else {
        (0.0, finite.fold(0.0f32, f32::max))
    };
    // Colour scaled by the 99th percentile of the non-zero values, so a few
    // hot pixels do not hide the rest; how many are not zero, and the median.
    let mut set: Vec<f32> = values
        .iter()
        .flatten()
        .copied()
        .filter(|v| v.is_finite() && *v != 0.0)
        .map(f32::abs)
        .collect();
    let nonzero = set.len() as f64 / (values.len() * 3).max(1) as f64;
    let mut at = |q: f64| -> f32 {
        if set.is_empty() {
            return 0.0;
        }
        let k = ((set.len() - 1) as f64 * q).round() as usize;
        *set.select_nth_unstable_by(k, f32::total_cmp).1
    };
    let (p50, p99) = (at(0.5), at(0.99));
    let not_finite = values.iter().flatten().filter(|v| !v.is_finite()).count();
    let high = if grey || p99 == 0.0 { max } else { p99 };
    let range = (high - low).max(1e-20);
    tracing::info!(format, low, high = max, p50, p99, nonzero, not_finite, "target values");
    for v in values {
        let c = v.map(|c| (((c - low) / range).clamp(0.0, 1.0) * 255.0) as u8);
        out.extend([c[0], c[1], c[2], 255]);
    }
    Some(out)
}

fn r32_integer_to_rgba(format: u32, words: impl Iterator<Item = u32>) -> Vec<u8> {
    let signed = format == 43;
    let mut values: Vec<i64> = words
        .map(|word| if signed { i64::from(word as i32) } else { i64::from(word) })
        .collect();
    let first = values.first().copied().unwrap_or(0);
    let (low, high) = values.iter().copied().fold((first, first), |(low, high), value| {
        (low.min(value), high.max(value))
    });
    // The full 32-bit span scaled by 255 fits in i64, without float rounding.
    let range = (high - low).max(1);
    let flat_nonzero = high == low && low != 0;
    let mut out = Vec::with_capacity(values.len() * 4);
    for &value in &values {
        let grey = if flat_nonzero {
            255
        } else {
            ((value - low) * 255 / range) as u8
        };
        out.extend([grey, grey, grey, 255]);
    }

    let total = values.len();
    values.retain(|&value| value != 0);
    let nonzero = values.len() as f64 / total.max(1) as f64;
    for value in &mut values {
        *value = value.abs();
    }
    let mut at = |q: f64| -> i64 {
        if values.is_empty() {
            return 0;
        }
        let k = ((values.len() - 1) as f64 * q).round() as usize;
        *values.select_nth_unstable(k).1
    };
    let (p50, p99) = (at(0.5), at(0.99));
    tracing::info!(format, low, high, p50, p99, nonzero, not_finite = 0, "target values");
    out
}

/// Pixels per side of the grid [`probe`] reads.
const GRID: u32 = 4;
/// Bytes between the grid's pixels in the readback buffer (placement
/// alignment).
const SLOT: u64 = 512;

/// Records copies of a grid of pixels of `texture` (8-bit color, in the
/// copy-source state) into a readback buffer, to tell black frames.
pub(crate) fn probe(
    device: &ID3D12Device,
    list: &ID3D12GraphicsCommandList,
    texture: &ID3D12Resource,
) -> Option<ID3D12Resource> {
    // SAFETY: a live resource.
    let d = unsafe { texture.GetDesc() };
    if !matches!(d.Format.0, 27..=29 | 87 | 90 | 91) {
        return None;
    }
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: SLOT * u64::from(GRID * GRID),
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_READBACK,
        ..Default::default()
    };
    // One buffer for every present: each is waited for before the next
    // (made and released per present, it cost a kernel call per frame).
    static BUFFER: std::sync::OnceLock<Option<ID3D12Resource>> = std::sync::OnceLock::new();
    let buffer = BUFFER
        .get_or_init(|| {
            let mut buffer: Option<ID3D12Resource> = None;
            // SAFETY: plain creation.
            unsafe {
                device.CreateCommittedResource(
                    &heap,
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                    &mut buffer,
                )
            }
            .ok()?;
            buffer
        })
        .clone()?;
    // SAFETY: an open list; locations naming live resources.
    unsafe {
        for i in 0..GRID * GRID {
            let (x, y) = (
                (2 * (i % GRID) + 1) * d.Width as u32 / (2 * GRID),
                (2 * (i / GRID) + 1) * d.Height / (2 * GRID),
            );
            let to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(&buffer),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                        Offset: SLOT * u64::from(i),
                        Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                            Format: d.Format,
                            Width: 1,
                            Height: 1,
                            Depth: 1,
                            RowPitch: 256,
                        },
                    },
                },
            };
            let from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::transmute_copy(texture),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                    SubresourceIndex: 0,
                },
            };
            let pixel = D3D12_BOX {
                left: x,
                top: y,
                front: 0,
                right: x + 1,
                bottom: y + 1,
                back: 1,
            };
            list.CopyTextureRegion(&to, 0, 0, 0, &from, Some(&pixel));
        }
        Some(buffer)
    }
}

/// Whether every pixel [`probe`] read is (near) black.
pub(crate) fn black(buffer: &ID3D12Resource) -> bool {
    let mut data = std::ptr::null_mut();
    // SAFETY: the copies finished (every submission is waited for).
    unsafe {
        if buffer.Map(0, None, Some(&mut data)).is_err() {
            return false;
        }
        let bytes =
            std::slice::from_raw_parts(data.cast::<u8>(), (SLOT * u64::from(GRID * GRID)) as usize);
        let level = bytes
            .chunks(SLOT as usize)
            .flat_map(|pixel| pixel[..3].iter().copied())
            .max()
            .unwrap_or(0);
        buffer.Unmap(0, None);
        let mut levels = LEVELS.lock().unwrap_or_else(|e| e.into_inner());
        if levels.len() == 12 {
            levels.pop_front();
        }
        levels.push_back(level);
        level < 8
    }
}

/// The brightest probed channel of the last frames, oldest first: a fade
/// darkens over several, a glitch drops at once.
static LEVELS: std::sync::Mutex<std::collections::VecDeque<u8>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());

pub(crate) fn recent_levels() -> Vec<u8> {
    let levels = LEVELS.lock().unwrap_or_else(|e| e.into_inner());
    levels.iter().copied().collect()
}

#[cfg(test)]
mod tests {
    /// `VICTORY_PRESENT_TARGET`: size, format and an optional index; anything
    /// else is no value at all.
    #[test]
    fn present_target_values_are_read() {
        use super::parse_present_spec as parse;

        assert_eq!(parse("3840x2160:10"), Some((3840, 2160, 10, 0)));
        assert_eq!(parse(" 1920 x 1080 : 28 : 2 "), Some((1920, 1080, 28, 2)));
        assert_eq!(parse("3840x2160"), None);
        assert_eq!(parse("3840:2160:10"), None);
        assert_eq!(parse("3840x2160:rgba"), None);
        assert_eq!(parse("3840x2160:10:first"), None);
        assert_eq!(parse(""), None);
    }

    #[test]
    fn half_classifies_special_and_finite_values() {
        use super::half;

        assert!(half(0x7c01).is_nan());
        assert!(half(0xfe00).is_nan());
        assert_eq!(half(0x7c00), f32::INFINITY);
        assert_eq!(half(0xfc00), f32::NEG_INFINITY);
        assert_eq!(half(0x0000).to_bits(), 0.0f32.to_bits());
        assert_eq!(half(0x8000).to_bits(), (-0.0f32).to_bits());
        assert_eq!(half(0x0001), 2f32.powi(-24));
        assert_eq!(half(0xbe00), -1.5);
    }

    #[test]
    fn packed_float_classifies_special_and_finite_values() {
        use super::small_float;

        for mantissa_bits in [5, 6] {
            let special = 31 << mantissa_bits;
            assert!(small_float(special | 1, mantissa_bits).is_nan());
            assert!(small_float(special | (1 << (mantissa_bits - 1)), mantissa_bits).is_nan());
            assert_eq!(small_float(special, mantissa_bits), f32::INFINITY);
            assert_eq!(small_float(0, mantissa_bits).to_bits(), 0.0f32.to_bits());
            assert_eq!(small_float(1, mantissa_bits), 2f32.powi(-14 - mantissa_bits as i32));
            assert_eq!(small_float(15 << mantissa_bits, mantissa_bits), 1.0);
        }
    }

    #[test]
    fn hdr_targets_render_nan_and_infinity_as_distinct_channel_values() {
        // R16G16B16A16_FLOAT: [NaN, +Inf, NaN], [1, 0.5, 0].
        let half = [0x7c01u16, 0x7c00, 0xfe00, 0, 0x3c00, 0x3800, 0, 0];
        let half: Vec<_> = half.into_iter().flat_map(u16::to_le_bytes).collect();
        // R11G11B10_FLOAT: the same values with 6-bit and 5-bit mantissas.
        let packed = [
            0x7c1u32 | (0x7c0 << 11) | (0x3e1 << 22),
            0x3c0 | (0x380 << 11),
        ];
        let packed: Vec<_> = packed.into_iter().flat_map(u32::to_le_bytes).collect();
        let expected = [0, 255, 0, 255, 255, 127, 0, 255];
        for (format, row) in [(10, half), (26, packed)] {
            assert_eq!(
                super::to_rgba(format, 2, 1, row.len(), &row).as_deref(),
                Some(&expected[..]),
                "format {format}"
            );
        }
    }

    #[test]
    fn crc_matches_the_png_check_value() {
        assert_eq!(super::crc32(b"IEND"), 0xae42_6082);
    }

    /// R16G16B16A16_UNORM is integers, not half floats; 89 is 10:10:10:2,
    /// not B8G8R8A8.
    #[test]
    fn unorm16_and_xr_bias_targets_decode_as_their_formats() {
        // Red 0x8000 (a half-float -0), green 0x4000, blue 0.
        let unorm16 = [0x00, 0x80, 0x00, 0x40, 0, 0, 0xff, 0xff];
        assert_eq!(
            super::to_rgba(11, 1, 1, 8, &unorm16),
            Some(vec![255, 127, 0, 255])
        );
        // Red 0x3ff, green 0x1ff, blue 0, alpha 3.
        let xr = (0x3ffu32 | 0x1ff << 10 | 3 << 30).to_le_bytes();
        assert_eq!(
            super::to_rgba(89, 1, 1, 4, &xr),
            Some(vec![255, 127, 0, 255])
        );
        // B8G8R8A8 still swaps to RGBA.
        assert_eq!(
            super::to_rgba(87, 1, 1, 4, &[1, 2, 3, 4]),
            Some(vec![3, 2, 1, 255])
        );
    }
}

#[cfg(test)]
mod r32_tests {
    #[test]
    fn r32_integer_captures_scale_numeric_values() {
        let unsigned = [1u32, 2, 3].map(u32::to_le_bytes).concat();
        let signed = [-2i32, -1, 0].map(i32::to_le_bytes).concat();
        let expected = Some(vec![0, 0, 0, 255, 127, 127, 127, 255, 255, 255, 255, 255]);

        assert_eq!(super::to_rgba(42, 3, 1, 12, &unsigned), expected);
        assert_eq!(super::to_rgba(43, 3, 1, 12, &signed), expected);
    }

    #[test]
    fn r32_integer_captures_keep_adjacent_contrast() {
        let unsigned = [16_777_216u32, 16_777_217].map(u32::to_le_bytes).concat();
        let signed = [-16_777_217i32, -16_777_216].map(i32::to_le_bytes).concat();
        let expected = Some(vec![0, 0, 0, 255, 255, 255, 255, 255]);

        assert_eq!(super::to_rgba(42, 2, 1, 8, &unsigned), expected);
        assert_eq!(super::to_rgba(43, 2, 1, 8, &signed), expected);
    }

    #[test]
    fn r32_integer_captures_handle_full_range_and_row_pitch() {
        let signed = [i32::MIN, -1, i32::MIN, 0, i32::MAX].map(i32::to_le_bytes).concat();
        let expected = Some(vec![0, 0, 0, 255, 127, 127, 127, 255, 127, 127, 127, 255, 255, 255, 255, 255]);

        assert_eq!(super::to_rgba(43, 2, 2, 12, &signed), expected);
    }

    #[test]
    fn r32_integer_captures_constant_uint_is_white() {
        let rows = [7u32; 2].map(u32::to_le_bytes).concat();
        assert_eq!(super::to_rgba(42, 2, 1, 8, &rows), Some(vec![255; 8]));
    }

    #[test]
    fn r32_integer_captures_constant_sint_is_white() {
        let rows = [-7i32; 2].map(i32::to_le_bytes).concat();
        assert_eq!(super::to_rgba(43, 2, 1, 8, &rows), Some(vec![255; 8]));
    }

    #[test]
    fn r32_integer_captures_constant_zero_is_black() {
        let expected = Some([0, 0, 0, 255].repeat(2));
        assert_eq!(super::to_rgba(42, 2, 1, 8, &[0; 8]), expected);
        assert_eq!(super::to_rgba(43, 2, 1, 8, &[0; 8]), expected);
    }
}
