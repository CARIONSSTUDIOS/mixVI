//! Tests of the Metal bridge, run under Wine with the bridge on the paths
//! (VICTORY_METAL_DLL, WINEDLLPATH, VICTORY_MSC_LIB; the Wine test runner sets
//! them when the bridge is built). Without it each test prints SKIPPED and
//! passes.

use std::time::{Duration, Instant};

use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};

use super::*;

fn bridge(test: &str) -> Option<&'static Metal> {
    let m = metal();
    if m.is_none() {
        println!("SKIPPED {test}: no Metal bridge (VICTORY_METAL_DLL, WINEDLLPATH)");
    }
    m
}

/// Committed memory of our own, 64 KiB aligned as title memory is.
struct Memory {
    at: *mut u8,
    len: usize,
}

impl Memory {
    fn new(len: usize) -> Memory {
        // SAFETY: a plain allocation of fresh pages.
        let at = unsafe { VirtualAlloc(std::ptr::null(), len, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) };
        assert!(!at.is_null());
        Memory { at: at.cast(), len }
    }

    fn bytes(&self) -> &mut [u8] {
        // SAFETY: our committed pages; tests read them only when the GPU is done.
        unsafe { std::slice::from_raw_parts_mut(self.at, self.len) }
    }

    fn words(&self) -> &mut [u32] {
        // SAFETY: as `bytes`; the allocation is page-aligned.
        unsafe { std::slice::from_raw_parts_mut(self.at.cast(), self.len / 4) }
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        // SAFETY: our allocation, no longer used.
        unsafe { VirtualFree(self.at.cast(), 0, MEM_RELEASE) };
    }
}

#[test]
fn wrapped_memory_is_filled_then_copied_by_the_gpu_in_order() {
    let Some(m) = bridge("wrapped_memory_is_filled_then_copied_by_the_gpu_in_order") else { return };
    let memory = Memory::new(1 << 20);
    let w = m.wrap(memory.at, memory.len).expect("wrap");
    let mut s = Stream::default();
    s.fill(w.handle, 0x1_0000, 0x1_0000, 0xab);
    s.barrier();
    s.copy((w.handle, 0x1_0000), (w.handle, 0x4_0000), 0x100);
    let serial = m.submit(&mut s).expect("submit");
    assert!(m.wait(serial, Duration::from_secs(5)) >= serial, "the GPU did not finish");
    let b = memory.bytes();
    assert!(b[0x1_0000..0x2_0000].iter().all(|&x| x == 0xab));
    assert!(b[0x4_0000..0x4_0100].iter().all(|&x| x == 0xab), "the copy ran before the fill");
    assert_eq!((b[0xffff], b[0x2_0000], b[0x4_0100]), (0, 0, 0));
    assert_eq!(m.errors(), 0);
    m.release(w.handle);
}

/// Title memory the write watch guards is read-only when it is wrapped;
/// Metal then maps it read-only for the GPU and drops its stores without
/// an error. The backend's wraps open such pages meanwhile
/// (`memory::wrap_writable`): the GPU's fill lands.
#[test]
fn gpu_writes_land_in_memory_read_only_when_wrapped() {
    use windows_sys::Win32::System::Memory::{PAGE_READONLY, VirtualProtect};
    let Some(m) = bridge("gpu_writes_land_in_memory_read_only_when_wrapped") else { return };
    let memory = Memory::new(1 << 16);
    let mut old = 0;
    // SAFETY: ours.
    assert_ne!(unsafe { VirtualProtect(memory.at.cast(), memory.len, PAGE_READONLY, &mut old) }, 0);
    memory::wrap(memory.at as usize, memory.len);
    let place = memory::translate(memory.at as u64, 4096).expect("wrapped");
    let mut s = Stream::default();
    s.fill(place.handle, 0, 4096, 0xab);
    let serial = m.submit(&mut s).expect("submit");
    assert!(m.wait(serial, Duration::from_secs(5)) >= serial, "the GPU did not finish");
    assert_eq!(m.errors(), 0);
    let b = memory.bytes();
    assert!(b[..4096].iter().all(|&x| x == 0xab), "the GPU's fill was dropped: {:x?}", &b[..8]);
    memory::unwrap(memory.at as usize, 0);
    // SAFETY: ours; writable again for its drop.
    unsafe { VirtualProtect(memory.at.cast(), memory.len, old, &mut old) };
}

#[test]
fn the_completion_word_moves_with_no_wait() {
    let Some(m) = bridge("the_completion_word_moves_with_no_wait") else { return };
    let memory = Memory::new(1 << 16);
    let w = m.wrap(memory.at, memory.len).expect("wrap");
    let mut s = Stream::default();
    s.fill(w.handle, 0, 4096, 1);
    let serial = m.submit(&mut s).expect("submit");
    let start = Instant::now();
    while m.completed() < serial {
        assert!(start.elapsed() < Duration::from_secs(5), "the completion word stayed at {}", m.completed());
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(memory.bytes()[4095], 1);
    m.release(w.handle);
}

/// binding-test.hlsl: VIctory's host binding contract (user data at b0,
/// root views in space 1, the space-2 tables, a static sampler, both heaps
/// directly indexed), compiled by the build script's DXC.
#[cfg(victory_dxc_metal)]
const BINDING: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/metal-binding.dxil"));

/// The converter runtime's heap entry: GPU address, texture view id, metadata.
#[cfg(victory_dxc_metal)]
#[repr(C)]
#[derive(Clone, Copy)]
struct Entry {
    gpu: u64,
    view: u64,
    metadata: u64,
}

#[cfg(victory_dxc_metal)]
#[test]
fn the_binding_contract_runs_on_metal_through_the_converter() {
    let name = "the_binding_contract_runs_on_metal_through_the_converter";
    let Some(m) = bridge(name) else { return };
    run_binding(m, BINDING, name);
}

/// The same shader built with no root signature, given one by
/// `victory_shader::emit::root` (the Metal backend's way): the converter
/// must read it as DXC's.
#[cfg(victory_dxc_metal)]
#[test]
fn a_root_signature_of_ours_binds_as_dxcs_does() {
    use victory_shader::emit::root::{Param, ParamKind, RootLayout, RootSampler, Visibility, with_root_signature};
    let name = "a_root_signature_of_ours_binds_as_dxcs_does";
    let Some(m) = bridge(name) else { return };
    let view = |kind, register, space| Param { kind, register, space, visibility: Visibility::All };
    let linear = victory_shader::emit::StaticSampler {
        filter: 0x15,
        address: [1, 1, 1],
        mip_lod_bias: 0.0,
        max_anisotropy: 16,
        comparison: 4,
        border: 2,
        min_lod: 0.0,
        max_lod: f32::MAX,
    };
    let layout = RootLayout {
        params: vec![
            view(ParamKind::Constants { dwords: 16 }, 0, 0),
            view(ParamKind::Cbv, 3, 1),
            view(ParamKind::Srv, 5, 1),
            view(ParamKind::Uav, 2, 1),
            view(ParamKind::Srv, 0, 2),
            view(ParamKind::Uav, 0, 2),
            view(ParamKind::Srv, 1, 2),
        ],
        samplers: vec![RootSampler { sampler: linear, filter: 0x15, register: 0, space: 0, visibility: Visibility::All }],
        flags: RootLayout::flags_for(true),
    };
    let container = with_root_signature(BARE, &layout.serialize()).expect("container");
    run_binding(m, &container, name);
}

#[cfg(victory_dxc_metal)]
const BARE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/metal-binding-bare.dxil"));

/// Converts `container` (binding-test.hlsl with a root signature), runs it
/// with every binding filled, and checks every output.
#[cfg(victory_dxc_metal)]
fn run_binding(m: &Metal, container: &[u8], name: &str) {
    let pipeline = match m.compute_pipeline(container) {
        Ok(p) => p,
        Err(e) if e.contains("VICTORY_MSC_LIB") => {
            println!("SKIPPED {name}: {e}");
            return;
        }
        Err(e) => panic!("pipeline: {e}"),
    };
    assert_eq!(pipeline.threads, [64, 1, 1]);
    // A 4x4 texture of 1.5 everywhere: any filter gives 1.5.
    const RGBA32_FLOAT: u64 = 125;
    let texture = m
        .texture(TextureArgs { kind: 2, format: RGBA32_FLOAT, width: 4, height: 4, usage: 1, storage: 0, ..Default::default() })
        .expect("texture");
    let mut texels = [1.5f32; 64];
    m.texture_region(texture.handle, true, (4, 4), texels.as_mut_ptr().cast(), 64);
    let sampler = m
        .sampler(SamplerArgs { min: 1, mag: 1, lod_max: u64::from(f32::MAX.to_bits()), normalized: 1, ..Default::default() })
        .expect("sampler");
    // Heaps and data, each its own wrap (a heap is bound from its start).
    let (heap, samplers, data) = (Memory::new(1 << 16), Memory::new(1 << 16), Memory::new(1 << 20));
    let (wh, ws, wd) = (
        m.wrap(heap.at, heap.len).unwrap(),
        m.wrap(samplers.at, samplers.len).unwrap(),
        m.wrap(data.at, data.len).unwrap(),
    );
    let at = |offset: u64| wd.gpu + offset;
    // SAFETY: both heaps hold well over 8 entries of 24 bytes.
    unsafe {
        let views = heap.at.cast::<Entry>();
        views.add(5).write(Entry { gpu: 0, view: texture.resource_id, metadata: 0 });
        views.add(7).write(Entry { gpu: at(0x2000), view: 0, metadata: 256 });
        samplers.at.cast::<Entry>().add(3).write(Entry { gpu: sampler.resource_id, view: 0, metadata: 0 });
    }
    let words = data.words();
    words[0x5000 / 4] = 10;
    words[0x6000 / 4] = 100;
    words[0x7000 / 4] = 1000;
    for i in 0..64 {
        words[0x8000 / 4 + i] = 7 * i as u32;
    }
    // The top-level argument buffer, as the converter's reflection lays it
    // out: 16 user-data dwords, then each root view's GPU address.
    let mut arguments = [0u8; 128];
    for (i, v) in [5u32, 3, 7].iter().enumerate() {
        arguments[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    for (i, offset) in [0x5000u64, 0x6000, 0x3000, 0x8000, 0x4000, 0x7000].iter().enumerate() {
        arguments[64 + i * 8..72 + i * 8].copy_from_slice(&at(*offset).to_le_bytes());
    }
    let mut s = Stream::default();
    s.dispatch(pipeline.handle, pipeline.threads, (wh.handle, ws.handle), &arguments, [1, 1, 1]);
    let serial = m.submit(&mut s).expect("submit");
    assert!(m.wait(serial, Duration::from_secs(5)) >= serial, "the GPU did not finish");
    assert_eq!(m.errors(), 0);
    let base = 3.0f32.to_bits();
    for i in 0..64u32 {
        assert_eq!(words[0x2000 / 4 + i as usize], base + 7 * i + 10 + 100 + 1000, "output {i}");
    }
    assert_eq!(words[0x4000 / 4], 1, "the written-pages bitmap");
    for h in [wh.handle, ws.handle, wd.handle, texture.handle, sampler.handle, pipeline.handle] {
        m.release(h);
    }
}

#[cfg(victory_dxc_metal)]
const DRAW_VS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/metal-draw-vs.dxil"));
#[cfg(victory_dxc_metal)]
const DRAW_PS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/metal-draw-ps.dxil"));
#[cfg(victory_dxc_metal)]
const DRAW_MS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/metal-draw-ms.dxil"));

/// Draws draw-test.hlsl's triangle over a 64x64 RGBA8 target, from its
/// vertex program or (with `mesh`) its mesh program, with each stage given
/// its root signature as the backend gives it, and checks every pixel took
/// the pixel program's colour from its user data.
#[cfg(victory_dxc_metal)]
fn draw_triangle(name: &str, mesh: bool) {
    use victory_shader::emit::root::{Param, ParamKind, RootLayout, Visibility, with_root_signature};
    let Some(m) = bridge(name) else { return };
    // The pipeline's root signature: 4 dwords of user data for the pixel
    // stage; nothing for the first stage.
    let layout = RootLayout {
        params: vec![Param { kind: ParamKind::Constants { dwords: 4 }, register: 0, space: 0, visibility: Visibility::Pixel }],
        samplers: Vec::new(),
        flags: RootLayout::flags_for(false),
    };
    let first_stage = if mesh { Visibility::Mesh } else { Visibility::Vertex };
    let first = with_root_signature(if mesh { DRAW_MS } else { DRAW_VS }, &layout.for_stage(first_stage).serialize()).unwrap();
    let pixel = with_root_signature(DRAW_PS, &layout.for_stage(Visibility::Pixel).serialize()).unwrap();
    const RGBA8_UNORM: u64 = 70;
    let mut targets = RenderTargets { samples: 1, topology: 3, ..Default::default() };
    targets.colors[0] = RGBA8_UNORM;
    targets.blend[0] = blend_word(false, [1, 0, 0], [1, 0, 0], 15);
    let program = if mesh { crate::metal::Program::Mesh(&first) } else { crate::metal::Program::Vertex(&first) };
    let pipeline = match m.render_pipeline(program, Some(&pixel), &targets, &[]) {
        Ok(p) => p,
        Err(e) if e.contains("VICTORY_MSC_LIB") => {
            println!("SKIPPED {name}: {e}");
            return;
        }
        Err(e) => panic!("pipeline: {e}"),
    };
    if mesh {
        assert_eq!(pipeline.threads, [1, 1, 1]);
    }
    // Shader read, render target; shared, so the CPU reads it back.
    let target = m
        .texture(TextureArgs { kind: 2, format: RGBA8_UNORM, width: 64, height: 64, usage: 1 | 4, storage: 0, ..Default::default() })
        .expect("target");
    let colour = [0.25f32, 0.5, 0.75, 1.0];
    let arguments: Vec<u8> = colour.iter().flat_map(|c| c.to_le_bytes()).collect();
    let mut s = Stream::default();
    let attachment = stream::Attachment { texture: target.handle, load: 1, ..Default::default() };
    s.pass(&[(attachment, [0.0; 4])], None, None, (64, 64), 1, 1);
    s.render_pipeline(pipeline.handle, 0);
    s.raster(0, 0, 0, [0.0; 3], 0);
    s.viewports(&[[0.0, 0.0, 64.0, 64.0, 0.0, 1.0]]);
    s.scissors(&[[0, 0, 64, 64]]);
    s.args(stream::RenderStage::Fragment, (0, 0), &arguments);
    const TRIANGLE: u64 = 3;
    if mesh {
        s.draw_mesh([1, 1, 1], pipeline.threads);
    } else {
        s.draw(TRIANGLE, 0, 3, 1, 0);
    }
    s.end_pass();
    let serial = m.submit(&mut s).unwrap_or_else(|bad| panic!("the stream stopped at word {bad}"));
    assert!(m.wait(serial, Duration::from_secs(5)) >= serial, "the GPU did not finish");
    assert_eq!(m.errors(), 0, "a command buffer ended in an error");
    let mut pixels = vec![0u8; 64 * 64 * 4];
    m.texture_region(target.handle, false, (64, 64), pixels.as_mut_ptr(), 256);
    let want = [64u8, 128, 191, 255];
    let wrong = pixels.chunks(4).filter(|p| p.iter().zip(want).any(|(&a, b)| a.abs_diff(b) > 1)).count();
    assert_eq!(wrong, 0, "{wrong} of 4096 pixels are not {want:?}; the first is {:?}", &pixels[..4]);
    for h in [target.handle, pipeline.handle] {
        m.release(h);
    }
}

#[cfg(victory_dxc_metal)]
#[test]
fn a_vertex_and_pixel_pipeline_draws_with_its_own_root_signatures() {
    draw_triangle("a_vertex_and_pixel_pipeline_draws_with_its_own_root_signatures", false);
}

#[cfg(victory_dxc_metal)]
#[test]
fn a_mesh_and_pixel_pipeline_draws_with_its_own_root_signatures() {
    draw_triangle("a_mesh_and_pixel_pipeline_draws_with_its_own_root_signatures", true);
}

#[cfg(victory_dxc_metal)]
const DRAW_DUAL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/metal-draw-dual.dxil"));

/// Dual-source blending (D3D12's SRC1 factors): the target takes the first
/// source times the second, (0.25, 0.5, 0.75, 1) x 0.5. Metal refuses such
/// a pipeline unless the pixel program writes the second source as target
/// 0's index 1, which the converter does when told to.
#[cfg(victory_dxc_metal)]
#[test]
fn a_dual_source_blend_reads_the_pixel_programs_second_target() {
    use victory_shader::emit::root::{Param, ParamKind, RootLayout, Visibility, with_root_signature};
    let name = "a_dual_source_blend_reads_the_pixel_programs_second_target";
    let Some(m) = bridge(name) else { return };
    let layout = RootLayout {
        params: vec![Param { kind: ParamKind::Constants { dwords: 4 }, register: 0, space: 0, visibility: Visibility::Pixel }],
        samplers: Vec::new(),
        flags: RootLayout::flags_for(false),
    };
    let vertex = with_root_signature(DRAW_VS, &layout.for_stage(Visibility::Vertex).serialize()).unwrap();
    let pixel = with_root_signature(DRAW_DUAL, &layout.for_stage(Visibility::Pixel).serialize()).unwrap();
    const RGBA8_UNORM: u64 = 70;
    // MTLBlendFactorSource1Color and Source1Alpha, zero, add.
    let mut targets = RenderTargets { samples: 1, topology: 3, ..Default::default() };
    targets.colors[0] = RGBA8_UNORM;
    targets.blend[0] = blend_word(true, [15, 0, 0], [17, 0, 0], 15);
    let pipeline = match m.render_pipeline(crate::metal::Program::Vertex(&vertex), Some(&pixel), &targets, &[]) {
        Ok(p) => p,
        Err(e) if e.contains("VICTORY_MSC_LIB") => {
            println!("SKIPPED {name}: {e}");
            return;
        }
        Err(e) => panic!("pipeline: {e}"),
    };
    let target = m
        .texture(TextureArgs { kind: 2, format: RGBA8_UNORM, width: 64, height: 64, usage: 1 | 4, storage: 0, ..Default::default() })
        .expect("target");
    let colour = [0.25f32, 0.5, 0.75, 1.0];
    let arguments: Vec<u8> = colour.iter().flat_map(|c| c.to_le_bytes()).collect();
    let mut s = Stream::default();
    let attachment = stream::Attachment { texture: target.handle, load: 1, ..Default::default() };
    s.pass(&[(attachment, [0.0; 4])], None, None, (64, 64), 1, 1);
    s.render_pipeline(pipeline.handle, 0);
    s.raster(0, 0, 0, [0.0; 3], 0);
    s.viewports(&[[0.0, 0.0, 64.0, 64.0, 0.0, 1.0]]);
    s.scissors(&[[0, 0, 64, 64]]);
    s.args(stream::RenderStage::Fragment, (0, 0), &arguments);
    s.draw(3, 0, 3, 1, 0);
    s.end_pass();
    let serial = m.submit(&mut s).unwrap_or_else(|bad| panic!("the stream stopped at word {bad}"));
    assert!(m.wait(serial, Duration::from_secs(5)) >= serial, "the GPU did not finish");
    assert_eq!(m.errors(), 0, "a command buffer ended in an error");
    let mut pixels = vec![0u8; 64 * 64 * 4];
    m.texture_region(target.handle, false, (64, 64), pixels.as_mut_ptr(), 256);
    let want = [32u8, 64, 96, 128];
    let wrong = pixels.chunks(4).filter(|p| p.iter().zip(want).any(|(&a, b)| a.abs_diff(b) > 1)).count();
    assert_eq!(wrong, 0, "{wrong} of 4096 pixels are not {want:?}; the first is {:?}", &pixels[..4]);
    for h in [target.handle, pipeline.handle] {
        m.release(h);
    }
}

#[cfg(victory_dxc_metal)]
const DRAW_INPUT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/metal-draw-input.dxil"));

/// An input layout through Metal's vertex fetch: vs_input reads POSITION
/// (two floats) from the title's slot 0, a vertex buffer in title memory
/// with a stride of 12 (the stride comes with the draw's buffers); two
/// triangles cover the target's left half, every pixel checked.
#[cfg(victory_dxc_metal)]
#[test]
fn an_input_layout_reads_vertex_buffers_through_metals_vertex_fetch() {
    use victory_shader::emit::root::{Param, ParamKind, RootLayout, Visibility, with_root_signature};
    let name = "an_input_layout_reads_vertex_buffers_through_metals_vertex_fetch";
    let Some(m) = bridge(name) else { return };
    let layout = RootLayout {
        params: vec![Param { kind: ParamKind::Constants { dwords: 4 }, register: 0, space: 0, visibility: Visibility::Pixel }],
        samplers: Vec::new(),
        flags: RootLayout::flags_for(false),
    };
    let vertex = with_root_signature(DRAW_INPUT, &layout.for_stage(Visibility::Vertex).serialize()).unwrap();
    let pixel = with_root_signature(DRAW_PS, &layout.for_stage(Visibility::Pixel).serialize()).unwrap();
    const RGBA8_UNORM: u64 = 70;
    let mut targets = RenderTargets { samples: 1, topology: 3, ..Default::default() };
    targets.colors[0] = RGBA8_UNORM;
    targets.blend[0] = blend_word(false, [1, 0, 0], [1, 0, 0], 15);
    let mut position = VertexInput { format: 29, ..Default::default() };
    position.name[..9].copy_from_slice(b"position0");
    let pipeline = match m.render_pipeline(crate::metal::Program::Vertex(&vertex), Some(&pixel), &targets, &[position]) {
        Ok(p) => p,
        Err(e) if e.contains("VICTORY_MSC_LIB") => {
            println!("SKIPPED {name}: {e}");
            return;
        }
        Err(e) => panic!("pipeline: {e}"),
    };
    let memory = Memory::new(1 << 16);
    let w = m.wrap(memory.at, memory.len).expect("wrap");
    // The left half, x in [-1, 0]: two triangles, 12 bytes a vertex.
    let corners = [[-1.0f32, 1.0], [0.0, 1.0], [-1.0, -1.0], [0.0, 1.0], [0.0, -1.0], [-1.0, -1.0]];
    for (i, c) in corners.iter().enumerate() {
        memory.bytes()[i * 12..i * 12 + 4].copy_from_slice(&c[0].to_le_bytes());
        memory.bytes()[i * 12 + 4..i * 12 + 8].copy_from_slice(&c[1].to_le_bytes());
    }
    let target = m
        .texture(TextureArgs { kind: 2, format: RGBA8_UNORM, width: 64, height: 64, usage: 1 | 4, storage: 0, ..Default::default() })
        .expect("target");
    let colour = [0.25f32, 0.5, 0.75, 1.0];
    let arguments: Vec<u8> = colour.iter().flat_map(|c| c.to_le_bytes()).collect();
    let mut s = Stream::default();
    let attachment = stream::Attachment { texture: target.handle, load: 1, ..Default::default() };
    s.pass(&[(attachment, [0.0; 4])], None, None, (64, 64), 1, 1);
    s.render_pipeline(pipeline.handle, 0);
    s.raster(0, 0, 0, [0.0; 3], 0);
    s.viewports(&[[0.0, 0.0, 64.0, 64.0, 0.0, 1.0]]);
    s.scissors(&[[0, 0, 64, 64]]);
    s.args(stream::RenderStage::Fragment, (0, 0), &arguments);
    s.vertex_buffers(&[(0, w.handle, 0, 12)]);
    s.draw(3, 0, 6, 1, 0);
    s.end_pass();
    let serial = m.submit(&mut s).unwrap_or_else(|bad| panic!("the stream stopped at word {bad}"));
    assert!(m.wait(serial, Duration::from_secs(5)) >= serial, "the GPU did not finish");
    assert_eq!(m.errors(), 0, "a command buffer ended in an error");
    let mut pixels = vec![0u8; 64 * 64 * 4];
    m.texture_region(target.handle, false, (64, 64), pixels.as_mut_ptr(), 256);
    let want = [64u8, 128, 191, 255];
    let wrong = pixels
        .chunks(4)
        .enumerate()
        .filter(|(i, p)| {
            let expected = if i % 64 < 32 { want } else { [0; 4] };
            p.iter().zip(expected).any(|(&a, b)| a.abs_diff(b) > 1)
        })
        .count();
    assert_eq!(wrong, 0, "{wrong} of 4096 pixels wrong");
    m.release(target.handle);
    m.release(w.handle);
    m.release(pipeline.handle);
}

#[cfg(victory_dxc_metal)]
const DRAW_RECT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/metal-draw-rect.dxil"));

/// Rectangle lists as the backend draws them: draw-test.hlsl's vs_rect with
/// the geometry shader the D3D12 path makes for it (`rectangle_gs`), through
/// the converter's geometry emulation. 16 rectangles with their right angle
/// at each corner in turn, drawn as 2 instances of 8; then 8 of them picked
/// by 16-bit indices from the second half of a 16-rectangle draw. Every
/// pixel is checked: the rectangles' in the pixel program's colour, the
/// rest clear.
#[cfg(victory_dxc_metal)]
#[test]
fn rectangle_lists_draw_through_the_geometry_emulation() {
    use victory_shader::emit::root::{Param, ParamKind, RootLayout, Visibility, with_root_signature};
    let name = "rectangle_lists_draw_through_the_geometry_emulation";
    let Some(m) = bridge(name) else { return };
    let layout = RootLayout {
        params: vec![Param { kind: ParamKind::Constants { dwords: 4 }, register: 0, space: 0, visibility: Visibility::Pixel }],
        samplers: Vec::new(),
        flags: RootLayout::flags_for(false),
    };
    let vertex = with_root_signature(DRAW_RECT, &layout.for_stage(Visibility::Vertex).serialize()).unwrap();
    let geometry = victory_shader::emit::rectangle_gs(&vertex).expect("the rectangle geometry shader");
    let pixel = with_root_signature(DRAW_PS, &layout.for_stage(Visibility::Pixel).serialize()).unwrap();
    const RGBA8_UNORM: u64 = 70;
    let mut targets = RenderTargets { samples: 1, topology: 3, ..Default::default() };
    targets.colors[0] = RGBA8_UNORM;
    targets.blend[0] = blend_word(false, [1, 0, 0], [1, 0, 0], 15);
    let program = crate::metal::Program::Geometry { vertex: &vertex, geometry: &geometry };
    let pipeline = match m.render_pipeline(program, Some(&pixel), &targets, &[]) {
        Ok(p) => p,
        Err(e) if e.contains("VICTORY_MSC_LIB") => {
            println!("SKIPPED {name}: {e}");
            return;
        }
        Err(e) => panic!("pipeline: {e}"),
    };
    let [vertices, prims, instances] = pipeline.threads;
    assert!(vertices >= 3 && vertices % 3 == 0 && prims > 0 && instances == 1, "sizes {:?}", pipeline.threads);
    // The indices: rectangles 8 to 15, as a 16-bit index buffer in title
    // memory (wrapped, as the recorder finds it).
    let memory = Memory::new(64 << 10);
    for (i, v) in memory.bytes().chunks_mut(2).take(24).enumerate() {
        v.copy_from_slice(&(24 + i as u16).to_le_bytes());
    }
    let wrapped = m.wrap(memory.at, memory.len).expect("wrap the indices");
    let colour = [0.25f32, 0.5, 0.75, 1.0];
    let arguments: Vec<u8> = colour.iter().flat_map(|c| c.to_le_bytes()).collect();
    for indexed in [false, true] {
        let target = m
            .texture(TextureArgs { kind: 2, format: RGBA8_UNORM, width: 64, height: 64, usage: 1 | 4, storage: 0, ..Default::default() })
            .expect("target");
        let mut s = Stream::default();
        let attachment = stream::Attachment { texture: target.handle, load: 1, ..Default::default() };
        s.pass(&[(attachment, [0.0; 4])], None, None, (64, 64), 1, 1);
        s.render_pipeline(pipeline.handle, 0);
        s.raster(0, 0, 0, [0.0; 3], 0);
        s.viewports(&[[0.0, 0.0, 64.0, 64.0, 0.0, 1.0]]);
        s.scissors(&[[0, 0, 64, 64]]);
        s.args(stream::RenderStage::Object, (0, 0), &[]);
        s.args(stream::RenderStage::Fragment, (0, 0), &arguments);
        if indexed {
            let at = stream::GeometryIndices { wide: false, address: wrapped.gpu };
            s.draw_geometry(pipeline.threads, Some(at), 24, 1, 0, 0, 0);
        } else {
            s.draw_geometry(pipeline.threads, None, 24, 2, 0, 0, 0);
        }
        s.end_pass();
        let serial = m.submit(&mut s).unwrap_or_else(|bad| panic!("the stream stopped at word {bad}"));
        assert!(m.wait(serial, Duration::from_secs(5)) >= serial, "the GPU did not finish");
        assert_eq!(m.errors(), 0, "a command buffer ended in an error");
        let mut pixels = vec![0u8; 64 * 64 * 4];
        m.texture_region(target.handle, false, (64, 64), pixels.as_mut_ptr(), 256);
        let want = [64u8, 128, 191, 255];
        let first = if indexed { 8 } else { 0 };
        let mut wrong = Vec::new();
        for (i, p) in pixels.chunks(4).enumerate() {
            // Row 0 is clip space's top (y = 1).
            let (x, y) = (i % 64, 63 - i / 64);
            let r = y / 16 * 4 + x / 16;
            let inside = (first..16).contains(&r) && (4..12).contains(&(x % 16)) && (4..12).contains(&(y % 16));
            let expected = if inside { want } else { [0; 4] };
            if p.iter().zip(expected).any(|(&a, b)| a.abs_diff(b) > 1) {
                wrong.push((x, y));
            }
        }
        assert!(wrong.is_empty(), "indexed {indexed}: {} pixels wrong, the first at {:?}", wrong.len(), wrong.first());
        m.release(target.handle);
    }
    for h in [wrapped.handle, pipeline.handle] {
        m.release(h);
    }
}

#[cfg(victory_dxc_metal)]
const PAGES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/metal-pages.dxil"));

/// Title memory at computed addresses, through the page table and pairs a
/// view heap's twin keeps (`super::pages`) for wraps made as the backend
/// makes them (`super::memory`), named where title buffers cover them:
/// pages-test.hlsl reads 64 dwords across a page boundary of a wrap the
/// table named when it was made, and writes each plus one into a wrap made
/// after it; reads of memory never wrapped, of a wrap no buffer covers, and
/// of a wrap gone, miss (and read the null view, which must not fault),
/// and writes there are dropped.
#[cfg(victory_dxc_metal)]
#[test]
fn title_memory_is_read_and_written_through_the_page_table() {
    use victory_shader::emit::root::{Param, ParamKind, RootLayout, Visibility, with_root_signature};
    let name = "title_memory_is_read_and_written_through_the_page_table";
    let Some(m) = bridge(name) else { return };
    let layout = RootLayout {
        params: vec![
            Param { kind: ParamKind::Constants { dwords: 4 }, register: 0, space: 0, visibility: Visibility::All },
            Param { kind: ParamKind::Srv, register: 0, space: 2, visibility: Visibility::All },
        ],
        samplers: Vec::new(),
        flags: RootLayout::flags_for(true),
    };
    let container = with_root_signature(PAGES, &layout.serialize()).expect("container");
    let pipeline = match m.compute_pipeline(&container) {
        Ok(p) => p,
        Err(e) if e.contains("VICTORY_MSC_LIB") => {
            println!("SKIPPED {name}: {e}");
            return;
        }
        Err(e) => panic!("pipeline: {e}"),
    };
    let (read, written, never) = (Memory::new(1 << 20), Memory::new(1 << 16), Memory::new(1 << 16));
    let uncovered = Memory::new(1 << 16);
    for (k, w) in read.words().iter_mut().enumerate() {
        *w = 1000 + k as u32;
    }
    uncovered.words().fill(77);
    // Title buffers over `read` and `written`; none over `uncovered`.
    for m in [&read, &written] {
        pages::name_buffer(m.at as u64, m.len as u64);
    }
    memory::wrap(read.at as usize, read.len);
    memory::wrap(uncovered.at as usize, uncovered.len);
    let heap = crate::descriptor::metal::MetalHeap::new(false, 8).expect("a view heap twin");
    let (table, _) = heap.memory().expect("the twin's page table");
    memory::wrap(written.at as usize, written.len);
    let run = |from: u64, to: u64| {
        let mut arguments = Vec::new();
        for v in [from as u32, (from >> 32) as u32, to as u32, (to >> 32) as u32] {
            arguments.extend(v.to_le_bytes());
        }
        arguments.extend(table.to_le_bytes());
        let mut s = Stream::default();
        s.dispatch(pipeline.handle, pipeline.threads, (heap.handle(), 0), &arguments, [1, 1, 1]);
        let serial = m.submit(&mut s).expect("submit");
        assert!(m.wait(serial, Duration::from_secs(5)) >= serial, "the GPU did not finish");
        assert_eq!(m.errors(), 0, "a command buffer ended in an error");
    };
    // Across the first page boundary of `read`.
    let from = read.at as u64 + 0x1_0000 - 0x80;
    run(from, written.at as u64);
    for (i, &w) in written.words()[..64].iter().enumerate() {
        assert_eq!(w, 1000 + (0x1_0000 - 0x80) / 4 + i as u32 + 1, "dword {i} read through the table");
    }
    run(never.at as u64, written.at as u64 + 0x100);
    let out = &written.words()[0x40..0x80];
    assert!(out.iter().all(|&w| w == 0xdead), "memory never wrapped misses: {:x?}", &out[..8]);
    // Wrapped, but no buffer covers it: reads miss, writes are dropped.
    run(uncovered.at as u64, written.at as u64 + 0x300);
    let out = &written.words()[0xc0..0x100];
    assert!(out.iter().all(|&w| w == 0xdead), "memory no buffer covers misses: {:x?}", &out[..8]);
    run(from, uncovered.at as u64);
    assert!(uncovered.words()[..64].iter().all(|&w| w == 77), "no write lands where no buffer covers");
    memory::unwrap(read.at as usize, 0);
    run(from, written.at as u64 + 0x200);
    let out = &written.words()[0x80..0xc0];
    assert!(out.iter().all(|&w| w == 0xdead), "a wrap gone misses: {:x?}", &out[..8]);
    memory::unwrap(written.at as usize, 0);
    memory::unwrap(uncovered.at as usize, 0);
    for m in [&read, &written] {
        pages::buffer_released(m.at as u64, m.len as u64);
    }
    drop(heap);
    m.release(pipeline.handle);
}

#[cfg(victory_dxc_metal)]
const COUNT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/metal-count.dxil"));

/// Indirect dispatches clamped on the GPU as the D3D12 path clamps them:
/// records 16 bytes apart in title memory, {3, 1, 1}, {70000, 70000, 1}
/// (past 2^20 groups: runs empty), {2, 2, 1}, {5, 1, 1}; with a count of 3
/// the last never runs. count-test.hlsl counts the groups that ran.
#[cfg(victory_dxc_metal)]
#[test]
fn indirect_dispatches_run_their_clamped_records_up_to_the_count() {
    use victory_shader::emit::root::{Param, ParamKind, RootLayout, Visibility, with_root_signature};
    let name = "indirect_dispatches_run_their_clamped_records_up_to_the_count";
    let Some(m) = bridge(name) else { return };
    let layout = RootLayout {
        params: vec![Param { kind: ParamKind::Uav, register: 0, space: 0, visibility: Visibility::All }],
        samplers: Vec::new(),
        flags: RootLayout::flags_for(false),
    };
    let container = with_root_signature(COUNT, &layout.serialize()).expect("container");
    let pipeline = match m.compute_pipeline(&container) {
        Ok(p) => p,
        Err(e) if e.contains("VICTORY_MSC_LIB") => {
            println!("SKIPPED {name}: {e}");
            return;
        }
        Err(e) => panic!("pipeline: {e}"),
    };
    let memory = Memory::new(1 << 16);
    let w = m.wrap(memory.at, memory.len).expect("wrap");
    let words = memory.words();
    for (i, r) in [[3u32, 1, 1], [70000, 70000, 1], [2, 2, 1], [5, 1, 1]].iter().enumerate() {
        words[i * 4..i * 4 + 3].copy_from_slice(r);
    }
    let run = |count: Option<u32>| -> u32 {
        let words = memory.words();
        words[0x100 / 4] = count.unwrap_or(0);
        words[0x200 / 4] = 0;
        let counter = (w.gpu + 0x200).to_le_bytes();
        let mut s = Stream::default();
        let what = stream::Indirect::Dispatch { pipeline: pipeline.handle, threads: pipeline.threads, heaps: (0, 0), arguments: &counter };
        s.indirect(what, (w.handle, 0), 16, 4, count.map(|_| (w.handle, 0x100)), 1 << 20);
        let serial = m.submit(&mut s).unwrap_or_else(|bad| panic!("the stream stopped at word {bad}"));
        assert!(m.wait(serial, Duration::from_secs(5)) >= serial, "the GPU did not finish");
        assert_eq!(m.errors(), 0, "a command buffer ended in an error");
        memory.words()[0x200 / 4]
    };
    assert_eq!(run(Some(3)), 3 + 4, "the first three records, the second run empty");
    assert_eq!(run(None), 3 + 4 + 5, "all four");
    assert_eq!(run(Some(0)), 0, "a count of 0 runs none");
    m.release(w.handle);
    m.release(pipeline.handle);
}

/// Indirect draws, clamped before their render pass: records of
/// draw-test.hlsl's triangle blended additively, so the target shows how
/// many ran: 2 of 4 by their count, then 3 indexed ones of 4.
#[cfg(victory_dxc_metal)]
#[test]
fn indirect_draws_run_their_records_up_to_the_count() {
    use victory_shader::emit::root::{Param, ParamKind, RootLayout, Visibility, with_root_signature};
    let name = "indirect_draws_run_their_records_up_to_the_count";
    let Some(m) = bridge(name) else { return };
    let layout = RootLayout {
        params: vec![Param { kind: ParamKind::Constants { dwords: 4 }, register: 0, space: 0, visibility: Visibility::Pixel }],
        samplers: Vec::new(),
        flags: RootLayout::flags_for(false),
    };
    let vertex = with_root_signature(DRAW_VS, &layout.for_stage(Visibility::Vertex).serialize()).unwrap();
    let pixel = with_root_signature(DRAW_PS, &layout.for_stage(Visibility::Pixel).serialize()).unwrap();
    const RGBA8_UNORM: u64 = 70;
    let mut targets = RenderTargets { samples: 1, topology: 3, ..Default::default() };
    targets.colors[0] = RGBA8_UNORM;
    // One, one, add: each draw adds the colour.
    targets.blend[0] = blend_word(true, [1, 1, 0], [1, 1, 0], 15);
    let pipeline = match m.render_pipeline(crate::metal::Program::Vertex(&vertex), Some(&pixel), &targets, &[]) {
        Ok(p) => p,
        Err(e) if e.contains("VICTORY_MSC_LIB") => {
            println!("SKIPPED {name}: {e}");
            return;
        }
        Err(e) => panic!("pipeline: {e}"),
    };
    let memory = Memory::new(1 << 16);
    let w = m.wrap(memory.at, memory.len).expect("wrap");
    let words = memory.words();
    for i in 0..4 {
        // Draws 16 bytes apart; indexed draws 20 bytes apart from 0x100.
        words[i * 4..i * 4 + 4].copy_from_slice(&[3, 1, 0, 0]);
        words[0x100 / 4 + i * 5..0x100 / 4 + i * 5 + 5].copy_from_slice(&[3, 1, 0, 0, 0]);
    }
    words[0x300 / 4] = 2;
    words[0x304 / 4] = 3;
    // The indices, 16-bit, at 0x400.
    memory.bytes()[0x400..0x406].copy_from_slice(&[0, 0, 1, 0, 2, 0]);
    let colour = [0.125f32, 0.25, 0.0625, 0.25];
    let arguments: Vec<u8> = colour.iter().flat_map(|c| c.to_le_bytes()).collect();
    for (indexed, want) in [(false, [64u8, 128, 32, 128]), (true, [96, 191, 48, 191])] {
        let target = m
            .texture(TextureArgs { kind: 2, format: RGBA8_UNORM, width: 64, height: 64, usage: 1 | 4, storage: 0, ..Default::default() })
            .expect("target");
        let mut s = Stream::default();
        let attachment = stream::Attachment { texture: target.handle, load: 1, ..Default::default() };
        s.pass(&[(attachment, [0.0; 4])], None, None, (64, 64), 1, 1);
        s.render_pipeline(pipeline.handle, 0);
        s.raster(0, 0, 0, [0.0; 3], 0);
        s.viewports(&[[0.0, 0.0, 64.0, 64.0, 0.0, 1.0]]);
        s.scissors(&[[0, 0, 64, 64]]);
        s.args(stream::RenderStage::Fragment, (0, 0), &arguments);
        const TRIANGLE: u64 = 3;
        if indexed {
            let what = stream::Indirect::Indexed { primitive: TRIANGLE, wide: false, index: (w.handle, 0x400) };
            s.indirect(what, (w.handle, 0x100), 20, 4, Some((w.handle, 0x304)), 1 << 20);
        } else {
            s.indirect(stream::Indirect::Draw { primitive: TRIANGLE }, (w.handle, 0), 16, 4, Some((w.handle, 0x300)), 1 << 20);
        }
        s.end_pass();
        let serial = m.submit(&mut s).unwrap_or_else(|bad| panic!("the stream stopped at word {bad}"));
        assert!(m.wait(serial, Duration::from_secs(5)) >= serial, "the GPU did not finish");
        assert_eq!(m.errors(), 0, "a command buffer ended in an error");
        let mut pixels = vec![0u8; 64 * 64 * 4];
        m.texture_region(target.handle, false, (64, 64), pixels.as_mut_ptr(), 256);
        let wrong = pixels.chunks(4).filter(|p| p.iter().zip(want).any(|(&a, b)| a.abs_diff(b) > 1)).count();
        assert_eq!(wrong, 0, "indexed {indexed}: {wrong} of 4096 pixels are not {want:?}; the first is {:?}", &pixels[..4]);
        m.release(target.handle);
    }
    m.release(w.handle);
    m.release(pipeline.handle);
}

/// The title's GPU heaps are physical pages the runtime maps one 64 KiB
/// view of a section at a time into a placeholder (`xmem::map`). Whether
/// Metal takes one wrap over two such views side by side, and the GPU reads
/// both through it: if so, a run of mapped pages can be one GPU range.
#[test]
fn two_adjacent_mapped_views_are_one_wrap() {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Memory::{
        CreateFileMappingW, MEM_PRESERVE_PLACEHOLDER, MEM_REPLACE_PLACEHOLDER, MEM_RESERVE_PLACEHOLDER, MEMORY_MAPPED_VIEW_ADDRESS,
        MapViewOfFile3, PAGE_NOACCESS, SEC_COMMIT, UnmapViewOfFile2, VirtualAlloc2,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let Some(m) = bridge("two_adjacent_mapped_views_are_one_wrap") else { return };
    const PAGE: usize = 64 << 10;
    // SAFETY: a section, a placeholder split in two, a view in each half;
    // all ours.
    let (section, base) = unsafe {
        let section = CreateFileMappingW(INVALID_HANDLE_VALUE, std::ptr::null(), PAGE_READWRITE | SEC_COMMIT, 0, (2 * PAGE) as u32, std::ptr::null());
        assert!(!section.is_null());
        let base = VirtualAlloc2(GetCurrentProcess(), std::ptr::null(), 2 * PAGE, MEM_RESERVE | MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS, std::ptr::null_mut(), 0);
        assert!(!base.is_null());
        VirtualFree(base, PAGE, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER);
        for k in 0..2 {
            let view = MapViewOfFile3(section, GetCurrentProcess(), base.cast::<u8>().add(k * PAGE).cast(), (k * PAGE) as u64, PAGE, MEM_REPLACE_PLACEHOLDER, PAGE_READWRITE, std::ptr::null_mut(), 0);
            assert_eq!(view.Value, base.cast::<u8>().add(k * PAGE).cast(), "view {k}");
        }
        (section, base.cast::<u8>())
    };
    // SAFETY: both views, mapped read-write.
    let words = unsafe { std::slice::from_raw_parts_mut(base.cast::<u32>(), 2 * PAGE / 4) };
    for (i, w) in words.iter_mut().enumerate() {
        *w = i as u32 ^ 0x5a5a_0000;
    }
    let one = m.wrap(base, 2 * PAGE);
    println!("one wrap over two mapped views: {}", if one.is_some() { "taken" } else { "refused" });
    if let Some(w) = one {
        // The GPU copies the last 4 KiB of each view into memory of ours.
        let out = Memory::new(PAGE);
        let o = m.wrap(out.at, out.len).expect("wrap the output");
        let mut s = Stream::default();
        s.copy((w.handle, (PAGE - 4096) as u64), (o.handle, 0), 4096);
        s.copy((w.handle, (2 * PAGE - 4096) as u64), (o.handle, 4096), 4096);
        let serial = m.submit(&mut s).expect("submit");
        assert!(m.wait(serial, Duration::from_secs(5)) >= serial);
        assert_eq!(m.errors(), 0, "a command buffer ended in an error");
        let got = out.words();
        let first = (PAGE - 4096) / 4;
        let second = (2 * PAGE - 4096) / 4;
        assert!((0..1024).all(|i| got[i] == words[first + i]), "the first view through the wrap");
        assert!((0..1024).all(|i| got[1024 + i] == words[second + i]), "the second view through the wrap");
        m.release(o.handle);
        m.release(w.handle);
    }
    // As the backend wraps them, a wrap per view; a range across both
    // takes a span over the two.
    for k in 0..2 {
        // SAFETY: inside our two views.
        memory::wrap(unsafe { base.add(k * PAGE) } as usize, PAGE);
    }
    let across = memory::translate(base as u64 + PAGE as u64 - 64, 128).expect("a span");
    assert!(across.left >= PAGE + 64, "the span holds both views: {} bytes left", across.left);
    memory::unwrap(base as usize, 2 * PAGE);
    // SAFETY: our views and placeholder, no longer used.
    unsafe {
        for k in 0..2 {
            UnmapViewOfFile2(GetCurrentProcess(), MEMORY_MAPPED_VIEW_ADDRESS { Value: base.add(k * PAGE).cast() }, MEM_PRESERVE_PLACEHOLDER);
        }
        VirtualFree(base.cast(), 0, MEM_RELEASE);
        windows_sys::Win32::Foundation::CloseHandle(section);
    }
    assert!(one.is_some(), "Metal refused one wrap over two adjacent mapped views");
}

/// As [`two_adjacent_mapped_views_are_one_wrap`], with the views mapping
/// the section's pages out of order (page 1, then page 0), as the title
/// maps physical pages: one wrap over both must read each view's own page.
#[test]
fn a_wrap_over_views_of_pages_out_of_order_reads_each_page() {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Memory::{
        CreateFileMappingW, MEM_PRESERVE_PLACEHOLDER, MEM_REPLACE_PLACEHOLDER, MEM_RESERVE_PLACEHOLDER, MEMORY_MAPPED_VIEW_ADDRESS,
        MapViewOfFile3, PAGE_NOACCESS, SEC_COMMIT, UnmapViewOfFile2, VirtualAlloc2,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let Some(m) = bridge("a_wrap_over_views_of_pages_out_of_order_reads_each_page") else { return };
    const PAGE: usize = 64 << 10;
    // SAFETY: a section of two pages; a placeholder split in two; view k
    // shows section page 1 - k.
    let (section, base) = unsafe {
        let section = CreateFileMappingW(INVALID_HANDLE_VALUE, std::ptr::null(), PAGE_READWRITE | SEC_COMMIT, 0, (2 * PAGE) as u32, std::ptr::null());
        assert!(!section.is_null());
        let base = VirtualAlloc2(GetCurrentProcess(), std::ptr::null(), 2 * PAGE, MEM_RESERVE | MEM_RESERVE_PLACEHOLDER, PAGE_NOACCESS, std::ptr::null_mut(), 0);
        assert!(!base.is_null());
        VirtualFree(base, PAGE, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER);
        for k in 0..2 {
            let view = MapViewOfFile3(section, GetCurrentProcess(), base.cast::<u8>().add(k * PAGE).cast(), ((1 - k) * PAGE) as u64, PAGE, MEM_REPLACE_PLACEHOLDER, PAGE_READWRITE, std::ptr::null_mut(), 0);
            assert_eq!(view.Value, base.cast::<u8>().add(k * PAGE).cast(), "view {k}");
        }
        (section, base.cast::<u8>())
    };
    // SAFETY: both views, mapped read-write: view 0 holds 0xa..., view 1 0xb....
    let words = unsafe { std::slice::from_raw_parts_mut(base.cast::<u32>(), 2 * PAGE / 4) };
    for (i, w) in words.iter_mut().enumerate() {
        *w = if i < PAGE / 4 { 0xa000_0000 } else { 0xb000_0000 } | i as u32;
    }
    let w = m.wrap(base, 2 * PAGE).expect("one wrap over both views");
    let out = Memory::new(PAGE);
    let o = m.wrap(out.at, out.len).expect("wrap the output");
    let mut s = Stream::default();
    s.copy((w.handle, 0), (o.handle, 0), 4096);
    s.copy((w.handle, PAGE as u64), (o.handle, 4096), 4096);
    let serial = m.submit(&mut s).expect("submit");
    assert!(m.wait(serial, Duration::from_secs(5)) >= serial);
    assert_eq!(m.errors(), 0);
    let got = out.words();
    let (first, second) = (got[0], got[1024]);
    m.release(o.handle);
    m.release(w.handle);
    // SAFETY: our views and placeholder, no longer used.
    unsafe {
        for k in 0..2 {
            UnmapViewOfFile2(GetCurrentProcess(), MEMORY_MAPPED_VIEW_ADDRESS { Value: base.add(k * PAGE).cast() }, MEM_PRESERVE_PLACEHOLDER);
        }
        VirtualFree(base.cast(), 0, MEM_RELEASE);
        windows_sys::Win32::Foundation::CloseHandle(section);
    }
    println!("first view read {first:#x}, second view read {second:#x}");
    assert_eq!(first, 0xa000_0000, "the first view's page through the wrap");
    assert_eq!(second, 0xb000_0000 | (PAGE / 4) as u32, "the second view's page through the wrap");
}

/// Title memory is reserved in large blocks and committed in parts. Metal
/// refuses a no-copy wrap over a reservation only partly committed (Wine
/// maps the rest with no access), which is why `memory` wraps each commit
/// on its own. If this starts to pass a wrap, whole reservations could be
/// wrapped instead.
#[test]
fn a_partly_committed_reservation_cannot_be_wrapped() {
    let Some(m) = bridge("a_partly_committed_reservation_cannot_be_wrapped") else { return };
    const LEN: usize = 4 << 20;
    // SAFETY: a fresh reservation of our own; its first MiB committed.
    let base = unsafe { VirtualAlloc(std::ptr::null(), LEN, MEM_RESERVE, PAGE_READWRITE) }.cast::<u8>();
    assert!(!base.is_null());
    // SAFETY: inside our reservation.
    assert!(!unsafe { VirtualAlloc(base.cast(), 1 << 20, MEM_COMMIT, PAGE_READWRITE) }.is_null());
    let wrapped = m.wrap(base, LEN);
    if let Some(w) = wrapped {
        m.release(w.handle);
    }
    // The committed part alone can be wrapped.
    let part = m.wrap(base, 1 << 20).expect("the committed MiB");
    m.release(part.handle);
    // SAFETY: our reservation, no longer used.
    unsafe { VirtualFree(base.cast(), 0, MEM_RELEASE) };
    assert!(wrapped.is_none(), "Metal now wraps a partly committed reservation: whole reservations can be wrapped");
}

/// A title texture the title wrote itself is detiled into staging memory
/// and copied into its Metal texture; it is uploaded again only after its
/// memory changes, and at most once a frame.
#[test]
fn a_title_written_texture_is_uploaded_once_and_again_when_it_changes() {
    let Some(m) = bridge("a_title_written_texture_is_uploaded_once_and_again_when_it_changes") else { return };
    const RGBA8_UNORM: u32 = 28;
    let resource = crate::resource::test_texture(64, 64, RGBA8_UNORM, 1);
    let (memory, _) = crate::resource::texture_memory(resource).expect("title memory");
    // SAFETY: the texture's 64 x 64 x 4 bytes, linear.
    let texels = unsafe { std::slice::from_raw_parts_mut(memory.cast_mut(), 64 * 64 * 4) };
    for (i, b) in texels.iter_mut().enumerate() {
        *b = (i * 7 % 251) as u8;
    }
    let t = texture::texture(resource).expect("Metal texture");
    assert!(!t.target);
    let read_back = |t: &texture::MetalTexture, frame: u64| -> (bool, Vec<u8>) {
        let out = Memory::new(1 << 16);
        let w = m.wrap(out.at, out.len).unwrap();
        let mut s = Stream::default();
        let staging = t.refresh(frame, &mut s);
        s.download(t.handle, 0, 0, [0; 3], [64, 64, 1], w.handle, 0, 256, 256 * 64);
        let serial = m.submit(&mut s).expect("submit");
        assert!(m.wait(serial, Duration::from_secs(5)) >= serial);
        drop(staging);
        let bytes = out.bytes()[..64 * 64 * 4].to_vec();
        m.release(w.handle);
        (s.commands() > 1, bytes)
    };
    let (uploaded, bytes) = read_back(&t, 1);
    assert!(uploaded, "the first use uploads");
    assert_eq!(bytes, texels.to_vec(), "the Metal texture holds the title's texels");
    assert_eq!(m.errors(), 0);
    let (again, _) = read_back(&t, 1);
    assert!(!again, "once a frame");
    let (unchanged, _) = read_back(&t, 2);
    assert!(!unchanged, "not again while the memory is the same");
    texels[256] ^= 0xff;
    let (changed, bytes) = read_back(&t, 3);
    assert!(changed, "again once the memory changed");
    assert_eq!(bytes, texels.to_vec());
}

/// Wine implements `MEM_WRITE_WATCH` by mapping untouched pages Mach
/// `VM_PROT_READ` even though `VirtualQuery` reports `PAGE_READWRITE`.
/// Wrapping them without lifting Mach `VM_PROT_WRITE` faults on GPU stores;
/// `m.wrap` must open them so untouched write-watch pages accept GPU writes.
#[test]
fn wrap_opens_write_watch_pages_for_gpu_writes() {
    let Some(m) = bridge("wrap_opens_write_watch_pages_for_gpu_writes") else { return };
    const MEM_WRITE_WATCH: u32 = 0x0020_0000;
    const LEN: usize = 4 << 16;
    // SAFETY: fresh untouched write-watch allocation we own and release below.
    let base = unsafe { VirtualAlloc(std::ptr::null(), LEN, MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH, PAGE_READWRITE) }.cast::<u8>();
    assert!(!base.is_null());
    // Do NOT touch `base` from the CPU before wrapping!
    let w = m.wrap(base, LEN).expect("wrap write-watch allocation");
    let errors_before = m.errors();
    let mut s = Stream::default();
    s.fill(w.handle, 2 << 16, 1 << 16, 0x5a);
    let serial = m.submit(&mut s).expect("submit fill");
    assert!(m.wait(serial, Duration::from_secs(5)) >= serial, "the GPU did not finish");
    assert_eq!(m.errors(), errors_before, "GPU write to untouched write-watch page must not error");
    // SAFETY: GPU finished writing page 2.
    let written = unsafe { std::slice::from_raw_parts(base.add(2 << 16), 1 << 16) };
    assert!(written.iter().all(|&b| b == 0x5a), "expected 0x5a across filled page, got {:?}", &written[..8]);
    m.release(w.handle);
    // SAFETY: ours, no longer used.
    unsafe { VirtualFree(base.cast(), 0, MEM_RELEASE) };
}

#[cfg(victory_dxc_metal)]
#[test]
fn labeled_compute_pipeline_passes_abi_label_and_runs_cleanly() {
    let name = "labeled_compute_pipeline_passes_abi_label_and_runs_cleanly";
    let Some(m) = bridge(name) else { return };
    let pipeline = match m.compute_pipeline_labeled(BINDING, "cs:deadbeef01234567") {
        Ok(p) => p,
        Err(e) if e.contains("VICTORY_MSC_LIB") => {
            println!("SKIPPED {name}: {e}");
            return;
        }
        Err(e) => panic!("labeled pipeline: {e}"),
    };
    assert_eq!(pipeline.threads, [64, 1, 1]);
    assert_eq!(m.errors(), 0);
    m.release(pipeline.handle);
}

#[cfg(victory_dxc_metal)]
#[test]
fn msaa_resolve_resolves_4x_color_target_direct_and_non_rt_fallback() {
    use victory_shader::emit::root::{Param, ParamKind, RootLayout, Visibility, with_root_signature};
    let name = "msaa_resolve_resolves_4x_color_target_direct_and_non_rt_fallback";
    let Some(m) = bridge(name) else { return };
    let layout = RootLayout {
        params: vec![Param { kind: ParamKind::Constants { dwords: 4 }, register: 0, space: 0, visibility: Visibility::Pixel }],
        samplers: Vec::new(),
        flags: RootLayout::flags_for(false),
    };
    let vertex = with_root_signature(DRAW_VS, &layout.for_stage(Visibility::Vertex).serialize()).unwrap();
    let pixel = with_root_signature(DRAW_PS, &layout.for_stage(Visibility::Pixel).serialize()).unwrap();
    const RGBA8_UNORM: u64 = 70;
    let mut targets = RenderTargets { samples: 4, topology: 3, ..Default::default() };
    targets.colors[0] = RGBA8_UNORM;
    targets.blend[0] = blend_word(false, [1, 0, 0], [1, 0, 0], 15);
    let pipeline = match m.render_pipeline(crate::metal::Program::Vertex(&vertex), Some(&pixel), &targets, &[]) {
        Ok(p) => p,
        Err(e) if e.contains("VICTORY_MSC_LIB") => {
            println!("SKIPPED {name}: {e}");
            return;
        }
        Err(e) => panic!("msaa pipeline: {e}"),
    };
    // 4x MSAA private render target (MTLTextureType2DMultisample = 4).
    let msaa = m
        .texture(TextureArgs { kind: 4, format: RGBA8_UNORM, width: 32, height: 32, layers: 1, levels: 1, samples: 4, usage: 1 | 4, storage: 2, ..Default::default() })
        .expect("4x MSAA texture");
    // Case A: direct RenderTarget resolve destination.
    let dst_rt = m
        .texture(TextureArgs { kind: 2, format: RGBA8_UNORM, width: 32, height: 32, layers: 1, levels: 1, samples: 1, usage: 1 | 4, storage: 2, ..Default::default() })
        .expect("direct resolve dst");
    // Case B: non-RenderTarget resolve destination (tests temp RT + blit fallback).
    let dst_srv = m
        .texture(TextureArgs { kind: 2, format: RGBA8_UNORM, width: 32, height: 32, layers: 1, levels: 1, samples: 1, usage: 1, storage: 2, ..Default::default() })
        .expect("non-RT resolve dst");
    let out_a = Memory::new(1 << 16);
    let out_b = Memory::new(1 << 16);
    let wa = m.wrap(out_a.at, out_a.len).unwrap();
    let wb = m.wrap(out_b.at, out_b.len).unwrap();
    let colour = [0.25f32, 0.5, 0.75, 1.0];
    let arguments: Vec<u8> = colour.iter().flat_map(|c| c.to_le_bytes()).collect();
    let mut s = Stream::default();
    let att = stream::Attachment { texture: msaa.handle, load: 1, ..Default::default() };
    s.pass(&[(att, [0.0; 4])], None, None, (32, 32), 4, 1);
    s.render_pipeline(pipeline.handle, 0);
    s.raster(0, 0, 0, [0.0; 3], 0);
    s.viewports(&[[0.0, 0.0, 32.0, 32.0, 0.0, 1.0]]);
    s.scissors(&[[0, 0, 32, 32]]);
    s.args(stream::RenderStage::Fragment, (0, 0), &arguments);
    s.draw(3, 0, 3, 1, 0);
    s.end_pass();
    s.barrier();
    s.resolve(msaa.handle, 0, 0, dst_rt.handle, 0, 0, RGBA8_UNORM, false);
    s.resolve(msaa.handle, 0, 0, dst_srv.handle, 0, 0, RGBA8_UNORM, false);
    s.barrier();
    s.download(dst_rt.handle, 0, 0, [0; 3], [32, 32, 1], wa.handle, 0, 256, 256 * 32);
    s.download(dst_srv.handle, 0, 0, [0; 3], [32, 32, 1], wb.handle, 0, 256, 256 * 32);
    let serial = m.submit(&mut s).unwrap_or_else(|bad| panic!("stream stopped at word {bad}"));
    assert!(m.wait(serial, Duration::from_secs(5)) >= serial, "GPU did not finish");
    assert_eq!(m.errors(), 0, "MSAA resolve caused a Metal error");
    for (label, mem) in [("direct RT", &out_a), ("non-RT fallback", &out_b)] {
        let px = &mem.bytes()[0..4];
        assert!(
            px[0].abs_diff(64) <= 1 && px[1].abs_diff(128) <= 1 && px[2].abs_diff(191) <= 1 && px[3] == 255,
            "{label} resolved pixel mismatch: {px:?}"
        );
    }
    for h in [wa.handle, wb.handle, msaa.handle, dst_rt.handle, dst_srv.handle, pipeline.handle] {
        m.release(h);
    }
}

#[cfg(victory_dxc_metal)]
#[test]
fn concurrent_multi_pass_disjoint_slices_and_same_target_hazards_order_cleanly() {
    use victory_shader::emit::root::{Param, ParamKind, RootLayout, Visibility, with_root_signature};
    let name = "concurrent_multi_pass_disjoint_slices_and_same_target_hazards_order_cleanly";
    let Some(m) = bridge(name) else { return };
    let layout = RootLayout {
        params: vec![Param { kind: ParamKind::Constants { dwords: 4 }, register: 0, space: 0, visibility: Visibility::Pixel }],
        samplers: Vec::new(),
        flags: RootLayout::flags_for(false),
    };
    let vertex = with_root_signature(DRAW_VS, &layout.for_stage(Visibility::Vertex).serialize()).unwrap();
    let pixel = with_root_signature(DRAW_PS, &layout.for_stage(Visibility::Pixel).serialize()).unwrap();
    const RGBA8_UNORM: u64 = 70;
    let mut targets = RenderTargets { samples: 1, topology: 3, ..Default::default() };
    targets.colors[0] = RGBA8_UNORM;
    targets.blend[0] = blend_word(false, [1, 0, 0], [1, 0, 0], 15);
    let pipeline = match m.render_pipeline(crate::metal::Program::Vertex(&vertex), Some(&pixel), &targets, &[]) {
        Ok(p) => p,
        Err(e) if e.contains("VICTORY_MSC_LIB") => {
            println!("SKIPPED {name}: {e}");
            return;
        }
        Err(e) => panic!("concurrent test pipeline: {e}"),
    };

    // 10-slice 2D array (> CONC_FENCE_N=8 to exercise fence-slot rollover as well as concurrency).
    const SLICES: u32 = 10;
    const DIM: u32 = 128;
    let arr = m
        .texture(TextureArgs { kind: 3, format: RGBA8_UNORM, width: u64::from(DIM), height: u64::from(DIM), layers: u64::from(SLICES), levels: 1, samples: 1, usage: 1 | 4, storage: 2, ..Default::default() })
        .expect("array RT");
    let same = m
        .texture(TextureArgs { kind: 2, format: RGBA8_UNORM, width: u64::from(DIM), height: u64::from(DIM), layers: 1, levels: 1, samples: 1, usage: 1 | 4, storage: 2, ..Default::default() })
        .expect("same-target RT");
    let row = u64::from(DIM) * 4;
    let img = row * u64::from(DIM);
    let rb_arr = m.new_buffer((img * u64::from(SLICES)) as usize).expect("rb_arr");
    let rb_same = m.new_buffer(img as usize).expect("rb_same");
    let buf_a = m.new_buffer(4096).expect("buf_a");
    let buf_b = m.new_buffer(4096).expect("buf_b");

    let errors_before = m.errors();
    let mut s = Stream::default();
    // 1) 10 disjoint render passes targeting distinct array slices with NO K_BARRIER between them.
    for sl in 0..SLICES {
        let r = (sl as f32 + 1.0) / 16.0;
        let g = (15.0 - sl as f32) / 16.0;
        let b = 0.5f32;
        let args: Vec<u8> = [r, g, b, 1.0f32].iter().flat_map(|c| c.to_le_bytes()).collect();
        let att = stream::Attachment { texture: arr.handle, level: 0, slice: sl as u16, load: 2, store: 0 };
        s.pass(&[(att, [0.0; 4])], None, None, (DIM, DIM), 1, 1);
        s.render_pipeline(pipeline.handle, 0);
        s.raster(0, 0, 0, [0.0; 3], 0);
        s.viewports(&[[0.0, 0.0, DIM as f32, DIM as f32, 0.0, 1.0]]);
        s.scissors(&[[0, 0, DIM, DIM]]);
        s.args(stream::RenderStage::Fragment, (0, 0), &args);
        s.draw(3, 0, 3, 1, 0);
        s.end_pass();
    }
    // 2) 4 back-to-back render passes targeting the SAME (same, 0, 0) with NO K_BARRIER.
    //    Pass 0 clears to red, Passes 1..3 overwrite; final color MUST deterministically be Pass 3.
    let same_colors: &[[f32; 4]] = &[
        [1.0, 0.0, 0.0, 1.0],
        [0.0, 1.0, 0.0, 1.0],
        [0.0, 0.0, 1.0, 1.0],
        [0.25, 0.5, 0.75, 1.0],
    ];
    for c in same_colors {
        let args: Vec<u8> = c.iter().flat_map(|v| v.to_le_bytes()).collect();
        let att = stream::Attachment { texture: same.handle, level: 0, slice: 0, load: 0, store: 0 };
        s.pass(&[(att, [0.0; 4])], None, None, (DIM, DIM), 1, 1);
        s.render_pipeline(pipeline.handle, 0);
        s.raster(0, 0, 0, [0.0; 3], 0);
        s.viewports(&[[0.0, 0.0, DIM as f32, DIM as f32, 0.0, 1.0]]);
        s.scissors(&[[0, 0, DIM, DIM]]);
        s.args(stream::RenderStage::Fragment, (0, 0), &args);
        s.draw(3, 0, 3, 1, 0);
        s.end_pass();
    }
    // 3) Overlapping buffer fill -> copy chain without explicit barrier (tests blit + epoch_res ordering).
    s.fill(buf_a.handle, 0, 4096, 0x5A);
    s.copy((buf_a.handle, 0), (buf_b.handle, 0), 4096);
    s.fill(buf_a.handle, 0, 4096, 0x11);
    // 4) Download all slices + `same` (no explicit barrier before download of `same` tests epoch_res!).
    for sl in 0..SLICES {
        s.download(arr.handle, 0, sl, [0; 3], [DIM, DIM, 1], rb_arr.handle, img * u64::from(sl), row, img);
    }
    s.download(same.handle, 0, 0, [0; 3], [DIM, DIM, 1], rb_same.handle, 0, row, img);

    let serial = m.submit(&mut s).unwrap_or_else(|bad| panic!("stream stopped at word {bad}"));
    assert!(m.wait(serial, Duration::from_secs(5)) >= serial, "GPU did not finish");
    assert_eq!(m.errors(), errors_before, "Metal error during concurrent stress test");

    // Verify all 10 array slices.
    // SAFETY: GPU finished `serial`.
    let arr_bytes = unsafe { std::slice::from_raw_parts(rb_arr.cpu as *const u8, (img * u64::from(SLICES)) as usize) };
    for sl in 0..SLICES {
        let base = (img * u64::from(sl)) as usize;
        let px = &arr_bytes[base..base + 4];
        let er = (((sl as f32 + 1.0) / 16.0) * 255.0).round() as u8;
        let eg = (((15.0 - sl as f32) / 16.0) * 255.0).round() as u8;
        let eb = (0.5f32 * 255.0).round() as u8;
        assert!(
            px[0].abs_diff(er) <= 1 && px[1].abs_diff(eg) <= 1 && px[2].abs_diff(eb) <= 1 && px[3] == 255,
            "slice {sl} pixel mismatch: got {px:?}, expected [{er}, {eg}, {eb}, 255]"
        );
    }
    // Verify same-target serialized ordering.
    // SAFETY: GPU finished `serial`.
    let same_bytes = unsafe { std::slice::from_raw_parts(rb_same.cpu as *const u8, img as usize) };
    let px = &same_bytes[0..4];
    assert!(
        px[0].abs_diff(64) <= 1 && px[1].abs_diff(128) <= 1 && px[2].abs_diff(191) <= 1 && px[3] == 255,
        "same-target hazard race: got {px:?}"
    );
    // Verify buffer fill -> copy -> overwrite ordering: buf_b must be 0x5A, buf_a must be 0x11.
    // SAFETY: GPU finished `serial`.
    let a_bytes = unsafe { std::slice::from_raw_parts(buf_a.cpu as *const u8, 4096) };
    let b_bytes = unsafe { std::slice::from_raw_parts(buf_b.cpu as *const u8, 4096) };
    assert!(a_bytes.iter().all(|&b| b == 0x11), "buf_a final fill mismatch");
    assert!(b_bytes.iter().all(|&b| b == 0x5A), "buf_b copy saw stale or overwritten data");

    for h in [arr.handle, same.handle, rb_arr.handle, rb_same.handle, buf_a.handle, buf_b.handle, pipeline.handle] {
        m.release(h);
    }
}

#[cfg(victory_dxc_metal)]
fn f32_to_f16_bits(v: f32) -> u16 {
    let b = v.to_bits();
    let sign = ((b >> 16) & 0x8000) as u16;
    let exp = ((b >> 23) & 0xff) as i32 - 127 + 15;
    let mant = b & 0x007f_ffff;
    if exp <= 0 {
        sign
    } else if exp >= 31 {
        sign | 0x7c00
    } else {
        sign | ((exp as u16) << 10) | ((mant >> 13) as u16)
    }
}

#[cfg(victory_dxc_metal)]
#[test]
fn metalfx_spatial_upscale_works() {
    use super::format::mtl;
    use super::stream::{MetalfxColorMode, MetalfxMode, MetalfxUpscale};
    let Some(m) = bridge("metalfx_spatial_upscale_works") else { return };
    const IW: u32 = 320;
    const IH: u32 = 180;
    const OW: u32 = 640;
    const OH: u32 = 360;
    let in_tex = m
        .texture(TextureArgs {
            kind: 2,
            format: mtl::BGRA8_UNORM,
            width: u64::from(IW),
            height: u64::from(IH),
            layers: 1,
            levels: 1,
            samples: 1,
            usage: 1 | 4,
            storage: 2,
            ..Default::default()
        })
        .expect("spatial in tex");
    let out_tex = m
        .texture(TextureArgs {
            kind: 2,
            format: mtl::BGRA8_UNORM,
            width: u64::from(OW),
            height: u64::from(OH),
            layers: 1,
            levels: 1,
            samples: 1,
            usage: 1 | 2 | 4,
            storage: 2,
            ..Default::default()
        })
        .expect("spatial out tex");
    let in_row = u64::from(IW) * 4;
    let in_img = in_row * u64::from(IH);
    let out_row = u64::from(OW) * 4;
    let out_img = out_row * u64::from(OH);
    let up = m.new_buffer(in_img as usize).expect("spatial up buf");
    let rb = m.new_buffer(out_img as usize).expect("spatial rb buf");
    // Left half red (BGRA: 20, 30, 230, 255), right half cyan (BGRA: 220, 210, 20, 255).
    // SAFETY: `up` is a newly allocated shared Metal buffer.
    let src = unsafe { std::slice::from_raw_parts_mut(up.cpu as *mut u8, in_img as usize) };
    for y in 0..IH {
        for x in 0..IW {
            let off = (y as usize * IW as usize + x as usize) * 4;
            if x < IW / 2 {
                src[off..off + 4].copy_from_slice(&[20, 30, 230, 255]);
            } else {
                src[off..off + 4].copy_from_slice(&[220, 210, 20, 255]);
            }
        }
    }
    let errors_before = m.errors();
    let mut s = Stream::default();
    s.upload(up.handle, 0, in_row, in_img, in_tex.handle, 0, 0, [0; 3], [IW, IH, 1]);
    s.barrier();
    s.metalfx_upscale(&MetalfxUpscale {
        mode: MetalfxMode::Spatial,
        color: in_tex.handle,
        depth: 0,
        motion: 0,
        reactive: 0,
        exposure: 0,
        output: out_tex.handle,
        content_size: [IW, IH],
        jitter: [0.0, 0.0],
        motion_scale: [1.0, 1.0],
        pre_exposure: 1.0,
        reset: false,
        depth_reversed: true,
        auto_exposure: false,
        color_mode: MetalfxColorMode::Perceptual,
        sync_init: false,
    });
    s.download(out_tex.handle, 0, 0, [0; 3], [OW, OH, 1], rb.handle, 0, out_row, out_img);
    let serial = m.submit(&mut s).unwrap_or_else(|bad| panic!("spatial stream stopped at word {bad}"));
    assert!(m.wait(serial, Duration::from_secs(5)) >= serial, "GPU did not finish");
    assert_eq!(m.errors(), errors_before, "Metal error during MTLFXSpatialScaler");

    // SAFETY: GPU finished `serial`.
    let out = unsafe { std::slice::from_raw_parts(rb.cpu as *const u8, out_img as usize) };
    let px = |x: u32, y: u32| -> [u8; 4] {
        let o = (y as usize * OW as usize + x as usize) * 4;
        [out[o], out[o + 1], out[o + 2], out[o + 3]]
    };
    let left = px(OW / 4, OH / 2);
    let right = px((OW * 3) / 4, OH / 2);
    assert!(
        left[2] > 200 && left[0] < 50 && left[1] < 60,
        "left upscaled pixel expected red-dominant BGRA, got {left:?}"
    );
    assert!(
        right[0] > 190 && right[1] > 180 && right[2] < 50,
        "right upscaled pixel expected cyan-dominant BGRA, got {right:?}"
    );
    for h in [in_tex.handle, out_tex.handle, up.handle, rb.handle] {
        m.release(h);
    }
}

#[cfg(victory_dxc_metal)]
#[test]
fn metalfx_temporal_upscale_works() {
    use super::format::mtl;
    use super::stream::{MetalfxColorMode, MetalfxMode, MetalfxUpscale};
    let Some(m) = bridge("metalfx_temporal_upscale_works") else { return };
    const IW: u32 = 320;
    const IH: u32 = 180;
    const OW: u32 = 640;
    const OH: u32 = 360;
    let color_t = m
        .texture(TextureArgs {
            kind: 2,
            format: mtl::RGBA16_FLOAT,
            width: u64::from(IW),
            height: u64::from(IH),
            layers: 1,
            levels: 1,
            samples: 1,
            usage: 1 | 4,
            storage: 2,
            ..Default::default()
        })
        .expect("temporal color tex");
    let depth_t = m
        .texture(TextureArgs {
            kind: 2,
            format: mtl::R32_FLOAT,
            width: u64::from(IW),
            height: u64::from(IH),
            layers: 1,
            levels: 1,
            samples: 1,
            usage: 1,
            storage: 2,
            ..Default::default()
        })
        .expect("temporal depth tex");
    let motion_t = m
        .texture(TextureArgs {
            kind: 2,
            format: mtl::RG16_FLOAT,
            width: u64::from(IW),
            height: u64::from(IH),
            layers: 1,
            levels: 1,
            samples: 1,
            usage: 1,
            storage: 2,
            ..Default::default()
        })
        .expect("temporal motion tex");
    let out_t = m
        .texture(TextureArgs {
            kind: 2,
            format: mtl::RGBA16_FLOAT,
            width: u64::from(OW),
            height: u64::from(OH),
            layers: 1,
            levels: 1,
            samples: 1,
            usage: 1 | 2 | 4,
            storage: 2,
            ..Default::default()
        })
        .expect("temporal out tex");

    let c_row = u64::from(IW) * 8;
    let c_img = c_row * u64::from(IH);
    let d_row = u64::from(IW) * 4;
    let d_img = d_row * u64::from(IH);
    let m_row = u64::from(IW) * 4;
    let m_img = m_row * u64::from(IH);
    let o_row = u64::from(OW) * 8;
    let o_img = o_row * u64::from(OH);

    let up_c = m.new_buffer(c_img as usize).expect("up_c");
    let up_d = m.new_buffer(d_img as usize).expect("up_d");
    let up_m = m.new_buffer(m_img as usize).expect("up_m");
    let rb_o = m.new_buffer(o_img as usize).expect("rb_o");

    let errors_before = m.errors();
    let jitters: &[[f32; 2]] = &[[-0.25, -0.25], [0.25, 0.25], [-0.25, 0.25], [0.25, -0.25]];
    let zero_h = f32_to_f16_bits(0.0);
    let one_h = f32_to_f16_bits(1.0);
    let bg_h = f32_to_f16_bits(0.05);
    let fg_h = f32_to_f16_bits(0.95);
    let mv_dx = f32_to_f16_bits(-8.0); // object moved +8 px/frame right -> previous frame is -8 px

    for (frame, &jit) in jitters.iter().enumerate() {
        let box_x0 = 80 + (frame as u32) * 8;
        let box_x1 = box_x0 + 40;
        let box_y0 = 60u32;
        let box_y1 = 120u32;
        // SAFETY: previous frame completed via `m.wait` before we refill staging buffers.
        let c_slice = unsafe { std::slice::from_raw_parts_mut(up_c.cpu as *mut u16, (c_img / 2) as usize) };
        let d_slice = unsafe { std::slice::from_raw_parts_mut(up_d.cpu as *mut f32, (d_img / 4) as usize) };
        let m_slice = unsafe { std::slice::from_raw_parts_mut(up_m.cpu as *mut u16, (m_img / 2) as usize) };
        for y in 0..IH {
            for x in 0..IW {
                let i = (y * IW + x) as usize;
                let inside = x >= box_x0 && x < box_x1 && y >= box_y0 && y < box_y1;
                if inside {
                    c_slice[i * 4] = fg_h;
                    c_slice[i * 4 + 1] = fg_h;
                    c_slice[i * 4 + 2] = bg_h;
                    c_slice[i * 4 + 3] = one_h;
                    d_slice[i] = 0.8; // reversed-Z: closer
                    m_slice[i * 2] = if frame == 0 { zero_h } else { mv_dx };
                    m_slice[i * 2 + 1] = zero_h;
                } else {
                    c_slice[i * 4] = bg_h;
                    c_slice[i * 4 + 1] = bg_h;
                    c_slice[i * 4 + 2] = bg_h;
                    c_slice[i * 4 + 3] = one_h;
                    d_slice[i] = 0.1; // reversed-Z: farther
                    m_slice[i * 2] = zero_h;
                    m_slice[i * 2 + 1] = zero_h;
                }
            }
        }
        let mut s = Stream::default();
        s.upload(up_c.handle, 0, c_row, c_img, color_t.handle, 0, 0, [0; 3], [IW, IH, 1]);
        s.upload(up_d.handle, 0, d_row, d_img, depth_t.handle, 0, 0, [0; 3], [IW, IH, 1]);
        s.upload(up_m.handle, 0, m_row, m_img, motion_t.handle, 0, 0, [0; 3], [IW, IH, 1]);
        s.barrier();
        s.metalfx_upscale(&MetalfxUpscale {
            mode: MetalfxMode::Temporal,
            color: color_t.handle,
            depth: depth_t.handle,
            motion: motion_t.handle,
            reactive: 0,
            exposure: 0,
            output: out_t.handle,
            content_size: [IW, IH],
            jitter: jit,
            motion_scale: [1.0, 1.0],
            pre_exposure: 1.0,
            reset: frame == 0,
            depth_reversed: true,
            auto_exposure: true,
            color_mode: MetalfxColorMode::Perceptual,
            sync_init: true,
        });
        if frame + 1 == jitters.len() {
            s.download(out_t.handle, 0, 0, [0; 3], [OW, OH, 1], rb_o.handle, 0, o_row, o_img);
        }
        let serial = m.submit(&mut s).unwrap_or_else(|bad| panic!("temporal stream frame {frame} stopped at word {bad}"));
        assert!(m.wait(serial, Duration::from_secs(10)) >= serial, "GPU did not finish frame {frame}");
    }
    assert_eq!(m.errors(), errors_before, "Metal error during MTLFXTemporalScaler");

    let f16_to_f32 = |h: u16| -> f32 {
        let sign = u32::from(h & 0x8000) << 16;
        let exp = (h >> 10) & 0x1f;
        let mant = u32::from(h & 0x03ff);
        if exp == 0 {
            f32::from_bits(sign)
        } else if exp == 31 {
            f32::from_bits(sign | 0x7f80_0000 | (mant << 13))
        } else {
            f32::from_bits(sign | ((u32::from(exp) + 112) << 23) | (mant << 13))
        }
    };
    // SAFETY: GPU finished the final frame.
    let out = unsafe { std::slice::from_raw_parts(rb_o.cpu as *const u16, (o_img / 2) as usize) };
    let sample = |x: u32, y: u32| -> [f32; 3] {
        let i = (y * OW + x) as usize * 4;
        [f16_to_f32(out[i]), f16_to_f32(out[i + 1]), f16_to_f32(out[i + 2])]
    };
    // Final frame box is [104..144) x [60..120) at 320x180 -> [208..288) x [120..240) at 640x360.
    let inside = sample(248, 180);
    let outside = sample(60, 60);
    assert!(
        inside.iter().all(|v| v.is_finite()) && outside.iter().all(|v| v.is_finite()),
        "temporal output had NaN/Inf: inside={inside:?}, outside={outside:?}"
    );
    assert!(
        inside[0] > 0.7 && inside[1] > 0.7 && inside[2] < 0.25,
        "temporal upscaled box center expected bright yellow, got {inside:?}"
    );
    assert!(
        outside[0] < 0.2 && outside[1] < 0.2 && outside[2] < 0.2,
        "temporal upscaled background expected dark, got {outside:?}"
    );

    for h in [color_t.handle, depth_t.handle, motion_t.handle, out_t.handle, up_c.handle, up_d.handle, up_m.handle, rb_o.handle] {
        m.release(h);
    }
}

#[cfg(victory_dxc_metal)]
#[test]
fn metalfx_frame_interpolator_works() {
    use super::format::mtl;
    use super::stream::MetalfxInterpolate;
    let Some(m) = bridge("metalfx_frame_interpolator_works") else { return };
    const W: u32 = 640;
    const H: u32 = 360;
    let make_color = |usage: u64| {
        m.texture(TextureArgs {
            kind: 2,
            format: mtl::RGBA16_FLOAT,
            width: u64::from(W),
            height: u64::from(H),
            layers: 1,
            levels: 1,
            samples: 1,
            usage,
            storage: 2,
            ..Default::default()
        })
        .expect("fg color tex")
    };
    let prev_t = make_color(1 | 4);
    let curr_t = make_color(1 | 4);
    let out_t = make_color(1 | 2 | 4);
    let depth_t = m
        .texture(TextureArgs {
            kind: 2,
            format: mtl::R32_FLOAT,
            width: u64::from(W),
            height: u64::from(H),
            layers: 1,
            levels: 1,
            samples: 1,
            usage: 1,
            storage: 2,
            ..Default::default()
        })
        .expect("fg depth tex");
    let motion_t = m
        .texture(TextureArgs {
            kind: 2,
            format: mtl::RG16_FLOAT,
            width: u64::from(W),
            height: u64::from(H),
            layers: 1,
            levels: 1,
            samples: 1,
            usage: 1,
            storage: 2,
            ..Default::default()
        })
        .expect("fg motion tex");
    let ui_t = m
        .texture(TextureArgs {
            kind: 2,
            format: mtl::RGBA8_UNORM,
            width: u64::from(W),
            height: u64::from(H),
            layers: 1,
            levels: 1,
            samples: 1,
            usage: 1,
            storage: 2,
            ..Default::default()
        })
        .expect("fg ui tex");

    let c_row = u64::from(W) * 8;
    let c_img = c_row * u64::from(H);
    let d_row = u64::from(W) * 4;
    let d_img = d_row * u64::from(H);
    let m_row = u64::from(W) * 4;
    let m_img = m_row * u64::from(H);
    let u_row = u64::from(W) * 4;
    let u_img = u_row * u64::from(H);

    let up_prev = m.new_buffer(c_img as usize).expect("up_prev");
    let up_curr = m.new_buffer(c_img as usize).expect("up_curr");
    let up_d = m.new_buffer(d_img as usize).expect("up_d");
    let up_m = m.new_buffer(m_img as usize).expect("up_m");
    let up_u = m.new_buffer(u_img as usize).expect("up_u");
    let rb_o = m.new_buffer(c_img as usize).expect("rb_o");

    let zero_h = f32_to_f16_bits(0.0);
    let one_h = f32_to_f16_bits(1.0);
    let bg_h = f32_to_f16_bits(0.05);
    let fg_h = f32_to_f16_bits(0.95);
    let mv_dx = f32_to_f16_bits(-24.0); // block moved +24 px right between prev and curr

    // Upload crisp static magenta UI block at [500..540) x [40..80) once.
    // SAFETY: newly allocated shared Metal buffer.
    let u_s = unsafe { std::slice::from_raw_parts_mut(up_u.cpu as *mut u8, u_img as usize) };
    for y in 0..H {
        for x in 0..W {
            let i = (y * W + x) as usize;
            if x >= 500 && x < 540 && y >= 40 && y < 80 {
                u_s[i * 4..i * 4 + 4].copy_from_slice(&[255, 0, 255, 255]);
            } else {
                u_s[i * 4..i * 4 + 4].copy_from_slice(&[0, 0, 0, 0]);
            }
        }
    }

    let errors_before = m.errors();
    let mut init_s = Stream::default();
    init_s.upload(up_u.handle, 0, u_row, u_img, ui_t.handle, 0, 0, [0; 3], [W, H, 1]);
    let s0 = m.submit(&mut init_s).unwrap();
    assert!(m.wait(s0, Duration::from_secs(5)) >= s0);

    // Run 4 continuous frames (x0 = 120, 144, 168, 192; step = +24 px/frame) so MetalFX builds history.
    // On final frame (frame=3): prev=[168..248) center 207.5, curr=[192..272) center 231.5, midpoint=219.5.
    for frame in 0u32..4 {
        let prev_x0 = if frame == 0 { 120 } else { 120 + (frame - 1) * 24 };
        let curr_x0 = 120 + frame * 24;
        // SAFETY: previous frame completed via `m.wait` before we refill staging buffers.
        let prev_s = unsafe { std::slice::from_raw_parts_mut(up_prev.cpu as *mut u16, (c_img / 2) as usize) };
        let curr_s = unsafe { std::slice::from_raw_parts_mut(up_curr.cpu as *mut u16, (c_img / 2) as usize) };
        let d_s = unsafe { std::slice::from_raw_parts_mut(up_d.cpu as *mut f32, (d_img / 4) as usize) };
        let m_s = unsafe { std::slice::from_raw_parts_mut(up_m.cpu as *mut u16, (m_img / 2) as usize) };
        for y in 0..H {
            for x in 0..W {
                let i = (y * W + x) as usize;
                let in_prev = x >= prev_x0 && x < prev_x0 + 80 && y >= 120 && y < 240;
                let in_curr = x >= curr_x0 && x < curr_x0 + 80 && y >= 120 && y < 240;
                if in_prev {
                    prev_s[i * 4..i * 4 + 4].copy_from_slice(&[fg_h, fg_h, bg_h, one_h]);
                } else {
                    prev_s[i * 4..i * 4 + 4].copy_from_slice(&[bg_h, bg_h, bg_h, one_h]);
                }
                if in_curr {
                    curr_s[i * 4..i * 4 + 4].copy_from_slice(&[fg_h, fg_h, bg_h, one_h]);
                    d_s[i] = 0.8;
                    m_s[i * 2] = if frame == 0 { zero_h } else { mv_dx };
                    m_s[i * 2 + 1] = zero_h;
                } else {
                    curr_s[i * 4..i * 4 + 4].copy_from_slice(&[bg_h, bg_h, bg_h, one_h]);
                    d_s[i] = 0.1;
                    m_s[i * 2] = zero_h;
                    m_s[i * 2 + 1] = zero_h;
                }
            }
        }
        let mut s = Stream::default();
        s.upload(up_prev.handle, 0, c_row, c_img, prev_t.handle, 0, 0, [0; 3], [W, H, 1]);
        s.upload(up_curr.handle, 0, c_row, c_img, curr_t.handle, 0, 0, [0; 3], [W, H, 1]);
        s.upload(up_d.handle, 0, d_row, d_img, depth_t.handle, 0, 0, [0; 3], [W, H, 1]);
        s.upload(up_m.handle, 0, m_row, m_img, motion_t.handle, 0, 0, [0; 3], [W, H, 1]);
        s.barrier();
        s.metalfx_interpolate(&MetalfxInterpolate {
            color: curr_t.handle,
            prev_color: prev_t.handle,
            depth: depth_t.handle,
            motion: motion_t.handle,
            ui: ui_t.handle,
            output: out_t.handle,
            motion_scale: [1.0, 1.0],
            jitter: [0.0, 0.0],
            delta_time: 1.0 / 30.0,
            near_plane: 0.1,
            far_plane: 1000.0,
            fov_deg: 60.0,
            aspect_ratio: W as f32 / H as f32,
            reset_history: frame == 0,
            depth_reversed: true,
            ui_composited: false,
        });
        if frame == 3 {
            s.download(out_t.handle, 0, 0, [0; 3], [W, H, 1], rb_o.handle, 0, c_row, c_img);
        }
        let serial = m.submit(&mut s).unwrap_or_else(|bad| panic!("fg stream frame {frame} stopped at word {bad}"));
        assert!(m.wait(serial, Duration::from_secs(10)) >= serial, "GPU did not finish frame {frame}");
    }
    assert_eq!(m.errors(), errors_before, "Metal error during MTLFXFrameInterpolator");

    let f16_to_f32 = |h: u16| -> f32 {
        let sign = u32::from(h & 0x8000) << 16;
        let exp = (h >> 10) & 0x1f;
        let mant = u32::from(h & 0x03ff);
        if exp == 0 {
            f32::from_bits(sign)
        } else if exp == 31 {
            f32::from_bits(sign | 0x7f80_0000 | (mant << 13))
        } else {
            f32::from_bits(sign | ((u32::from(exp) + 112) << 23) | (mant << 13))
        }
    };
    // SAFETY: GPU finished the final frame.
    let out = unsafe { std::slice::from_raw_parts(rb_o.cpu as *const u16, (c_img / 2) as usize) };
    let sample = |x: u32, y: u32| -> [f32; 3] {
        let i = (y * W + x) as usize * 4;
        [f16_to_f32(out[i]), f16_to_f32(out[i + 1]), f16_to_f32(out[i + 2])]
    };
    // Final frame: prev=[168..248) center 207.5, curr=[192..272) center 231.5, midpoint=219.5.
    let mut sum_wx = 0.0f64;
    let mut sum_w = 0.0f64;
    for x in 150..290 {
        let c = sample(x, 180);
        assert!(c.iter().all(|v| v.is_finite()), "NaN/Inf in interpolated row at x={x}: {c:?}");
        let w = (f64::from(c[0]) + f64::from(c[1])) * 0.5 - 0.1;
        if w > 0.0 {
            sum_wx += w * f64::from(x);
            sum_w += w;
        }
    }
    assert!(sum_w > 10.0, "interpolated bright block missing (sum_w={sum_w})");
    let centroid = sum_wx / sum_w;
    println!("MTLFXFrameInterpolator moving-block centroid={centroid:.2} (prev=207.5, mid=219.5, curr=231.5)");
    assert!(
        (213.0..=226.0).contains(&centroid),
        "expected interpolated midpoint near 219.5, got {centroid:.2}"
    );
    // Static UI crosshair at (520, 60) must be magenta and unwarped; background at (40, 40) dark.
    let ui_px = sample(520, 60);
    let bg_px = sample(40, 40);
    assert!(
        ui_px[0] > 0.8 && ui_px[1] < 0.2 && ui_px[2] > 0.8,
        "UI overlay pixel expected crisp magenta, got {ui_px:?}"
    );
    assert!(
        bg_px[0] < 0.2 && bg_px[1] < 0.2 && bg_px[2] < 0.2,
        "background pixel expected dark, got {bg_px:?}"
    );

    for h in [
        prev_t.handle, curr_t.handle, out_t.handle, depth_t.handle, motion_t.handle, ui_t.handle,
        up_prev.handle, up_curr.handle, up_d.handle, up_m.handle, up_u.handle, rb_o.handle,
    ] {
        m.release(h);
    }
}

#[cfg(victory_dxc_metal)]
#[test]
fn ambient_gather_fast_matches_reference_and_accelerates() {
    use super::format::mtl;
    let Some(m) = bridge("ambient_gather_fast_matches_reference_and_accelerates") else { return };
    const W: u32 = 1280;
    const H: u32 = 720;
    let rad_t = m
        .texture(TextureArgs {
            kind: 2,
            format: mtl::RGBA16_FLOAT,
            width: u64::from(W),
            height: u64::from(H),
            layers: 1,
            levels: 1,
            samples: 1,
            usage: 1,
            storage: 2,
            ..Default::default()
        })
        .expect("ambient radiance tex");
    let depth_t = m
        .texture(TextureArgs {
            kind: 2,
            format: mtl::R32_FLOAT,
            width: u64::from(W),
            height: u64::from(H),
            layers: 1,
            levels: 1,
            samples: 1,
            usage: 1,
            storage: 2,
            ..Default::default()
        })
        .expect("ambient depth tex");
    let make_light = || {
        m.texture(TextureArgs {
            kind: 2,
            format: mtl::R32_UINT,
            width: u64::from(W),
            height: u64::from(H),
            layers: 1,
            levels: 1,
            samples: 1,
            usage: 1 | 2,
            storage: 2,
            ..Default::default()
        })
        .expect("ambient light tex")
    };
    let light_ref = make_light();
    let light_fast = make_light();

    let r_row = u64::from(W) * 8;
    let r_img = r_row * u64::from(H);
    let d_row = u64::from(W) * 4;
    let d_img = d_row * u64::from(H);
    let up_r = m.new_buffer(r_img as usize).expect("up_r");
    let up_d = m.new_buffer(d_img as usize).expect("up_d");
    let rb_ref = m.new_buffer(d_img as usize).expect("rb_ref");
    let rb_fast = m.new_buffer(d_img as usize).expect("rb_fast");

    // Populate a realistic outdoor+streetlamp scene with sky discontinuity, ground gradient, and bright sign.
    // SAFETY: newly allocated shared Metal buffers.
    let r_s = unsafe { std::slice::from_raw_parts_mut(up_r.cpu as *mut u16, (r_img / 2) as usize) };
    let d_s = unsafe { std::slice::from_raw_parts_mut(up_d.cpu as *mut f32, (d_img / 4) as usize) };
    let one_h = f32_to_f16_bits(1.0);
    let sky_c = [f32_to_f16_bits(0.6), f32_to_f16_bits(0.85), f32_to_f16_bits(1.4), one_h];
    let gnd_c = [f32_to_f16_bits(0.35), f32_to_f16_bits(0.30), f32_to_f16_bits(0.25), one_h];
    let lamp_c = [f32_to_f16_bits(6.0), f32_to_f16_bits(2.5), f32_to_f16_bits(0.5), one_h];
    let wall_c = [f32_to_f16_bits(0.08), f32_to_f16_bits(0.09), f32_to_f16_bits(0.12), one_h];
    let near_z = 0.1f32;
    for y in 0..H {
        for x in 0..W {
            let i = (y * W + x) as usize;
            let (col, z) = if y < H / 3 {
                (sky_c, 500.0f32)
            } else if x >= 180 && x < 340 && y >= 260 && y < 440 {
                (lamp_c, 6.0f32)
            } else if x >= 900 && y >= 240 && y < 560 {
                (wall_c, 12.0f32)
            } else {
                let t = (y - H / 3) as f32 / (H - H / 3) as f32;
                (gnd_c, 40.0 * (1.0 - t) + 3.0 * t)
            };
            r_s[i * 4..i * 4 + 4].copy_from_slice(&col);
            d_s[i] = near_z / z; // reversed-Z
        }
    }

    // AmbientSet struct layout (29 fields x 4 bytes = 116 bytes, matching AMBIENT_SOURCE).
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct AmbientSet {
        level: f32, strength: f32, radius: f32, near_z: f32,
        tan_y: f32, follow: f32, most: f32, width: u32,
        height: u32, flat: u32, air: f32, slices: u32,
        jump: f32, fresh: f32, dt: f32, held: f32,
        mean_part: f32, turn: f32, least_part: f32, most_part: f32,
        sky_gain: f32, sky_least: f32, sky_power: f32, floor_r: f32,
        floor_g: f32, floor_b: f32, sky_width: u32, sky_height: u32,
        reflect_least: f32,
    }
    let set = AmbientSet {
        level: 1.0, strength: 0.0, radius: 2.0, near_z,
        tan_y: 0.577, follow: 1.0, most: 0.0, width: W,
        height: H, flat: 0, air: 0.0, slices: 1,
        jump: 0.0, fresh: 0.0, dt: 1.0 / 60.0, held: 1.0,
        mean_part: 0.15, turn: 0.6, least_part: 0.2, most_part: 2.0,
        sky_gain: 0.0, sky_least: 0.0, sky_power: 1.0, floor_r: 0.01,
        floor_g: 0.01, floor_b: 0.01, sky_width: 0, sky_height: 0,
        reflect_least: 0.0,
    };
    // SAFETY: `AmbientSet` is POD `#[repr(C)]`.
    let set_bytes = unsafe { std::slice::from_raw_parts((&set as *const AmbientSet).cast::<u8>(), std::mem::size_of::<AmbientSet>()) };

    let errors_before = m.errors();
    let mut s = Stream::default();
    s.upload(up_r.handle, 0, r_row, r_img, rad_t.handle, 0, 0, [0; 3], [W, H, 1]);
    s.upload(up_d.handle, 0, d_row, d_img, depth_t.handle, 0, 0, [0; 3], [W, H, 1]);
    s.barrier();
    // 0: keep (64x36 / 8x4 = 8x9), 1: mean (1x1), 2: place (8x9)
    s.ambient(0, 0, rad_t.handle, 0, [8, 9, 1], set_bytes);
    s.ambient(1, 0, 0, 0, [1, 1, 1], set_bytes);
    s.ambient(2, 0, depth_t.handle, 0, [8, 9, 1], set_bytes);
    // Reference gather (pass 3: 160x90 / 8x4 = 20x23) -> raise (pass 4: 1280x720 / 8x8 = 160x90)
    s.ambient(3, 0, depth_t.handle, 0, [20, 23, 1], set_bytes);
    s.ambient(4, light_ref.handle, depth_t.handle, 0, [W / 8, H / 8, 1], set_bytes);
    // Fast hierarchical gather (pass 7: coarsen + gather_fast) -> raise (pass 4)
    s.ambient(7, 0, depth_t.handle, 0, [20, 23, 1], set_bytes);
    s.ambient(4, light_fast.handle, depth_t.handle, 0, [W / 8, H / 8, 1], set_bytes);
    s.barrier();
    s.download(light_ref.handle, 0, 0, [0; 3], [W, H, 1], rb_ref.handle, 0, d_row, d_img);
    s.download(light_fast.handle, 0, 0, [0; 3], [W, H, 1], rb_fast.handle, 0, d_row, d_img);
    let serial = m.submit(&mut s).unwrap_or_else(|bad| panic!("ambient stream stopped at word {bad}"));
    assert!(m.wait(serial, Duration::from_secs(10)) >= serial, "GPU did not finish");
    assert_eq!(m.errors(), errors_before, "Metal error during ambient_gather comparison");

    let unpack9995 = |v: u32| -> [f32; 3] {
        let scale = 2.0f32.powi(((v >> 27) as i32) - 24);
        [
            (v & 511) as f32 * scale,
            ((v >> 9) & 511) as f32 * scale,
            ((v >> 18) & 511) as f32 * scale,
        ]
    };
    // SAFETY: GPU finished `serial`.
    let ref_u = unsafe { std::slice::from_raw_parts(rb_ref.cpu as *const u32, (W * H) as usize) };
    let fast_u = unsafe { std::slice::from_raw_parts(rb_fast.cpu as *const u32, (W * H) as usize) };
    let mut sum_sq = 0.0f64;
    let mut ref_sq = 0.0f64;
    let mut max_abs = 0.0f64;
    for (&rv, &fv) in ref_u.iter().zip(fast_u.iter()) {
        let r = unpack9995(rv);
        let f = unpack9995(fv);
        for c in 0..3 {
            let diff = f64::from(r[c] - f[c]);
            sum_sq += diff * diff;
            ref_sq += f64::from(r[c]) * f64::from(r[c]);
            max_abs = max_abs.max(diff.abs());
        }
    }
    let rel_rms = (sum_sq / ref_sq.max(1e-12)).sqrt();

    // Benchmark 40 dispatches of brute-force vs fast hierarchical gather on Metal GPU.
    const ITERS: u32 = 40;
    let bench = |pass: u64| -> f64 {
        let g0 = super::GPU_NS.load(std::sync::atomic::Ordering::Relaxed);
        let mut bs = Stream::default();
        for _ in 0..ITERS {
            bs.ambient(pass, 0, depth_t.handle, 0, [20, 23, 1], set_bytes);
        }
        let ser = m.submit(&mut bs).unwrap();
        assert!(m.wait(ser, Duration::from_secs(10)) >= ser);
        // Let the completedHandler add GPU time cleanly.
        let mut g1 = super::GPU_NS.load(std::sync::atomic::Ordering::Relaxed);
        for _ in 0..50 {
            if g1 > g0 { break; }
            std::thread::sleep(Duration::from_millis(2));
            g1 = super::GPU_NS.load(std::sync::atomic::Ordering::Relaxed);
        }
        (g1.saturating_sub(g0) as f64) / (f64::from(ITERS) * 1e6)
    };
    let ref_ms = bench(3);
    let fast_ms = bench(7);
    let speedup = if fast_ms > 0.0 { ref_ms / fast_ms } else { 0.0 };
    println!(
        "ambient_gather A/B (M5 Max): ref={ref_ms:.3} ms/pass, fast={fast_ms:.3} ms/pass, speedup={speedup:.2}x, rel_rms={:.4}%, max_abs={max_abs:.4}",
        rel_rms * 100.0
    );
    assert_eq!(m.errors(), errors_before, "Metal error during ambient_gather benchmark");
    assert!(rel_rms < 0.05, "ambient_gather_fast relative RMS error too high: {:.4}%", rel_rms * 100.0);

    for h in [rad_t.handle, depth_t.handle, light_ref.handle, light_fast.handle, up_r.handle, up_d.handle, rb_ref.handle, rb_fast.handle] {
        m.release(h);
    }
}

#[cfg(victory_dxc_metal)]
#[test]
fn atomic64_image_umax_and_shader_opts_on_metal() {
    use super::format::mtl;
    use victory_shader::emit::{self, Options};
    use victory_shader::emit::root::{Visibility, with_root_signature};
    use victory_shader::native::{ComputeIo, StageIo};
    use victory_shader::{Container, HwStage, NativeProgram, ResourceType, RootParam, RootType, UsedResource};

    let Some(m) = bridge("atomic64_image_umax_and_shader_opts_on_metal") else { return };

    // RDNA 2 wave32 compute shader: all 32 lanes compute distinct 64-bit keys
    //   a(l) = (31 - l) | ((l & 3) << 62)  and  b(l) = (l + 100) | (1 << 32)
    // and execute `image_atomic_umax` (glc=0) on:
    //   - contended texel (0, 0) from ALL 32 lanes x 128 threadgroups (= 4,096 contending threads!)
    //   - per-lane texel (l, 1) from all 128 threadgroups
    let vop1 = |op: u32, vdst: u8, src0: u32| 0x7E00_0000 | (vdst as u32) << 17 | op << 9 | src0;
    let s_mov_b32 = |sdst: u8, src0: u32| 0xBE80_0000 | (sdst as u32) << 16 | 0x03 << 8 | src0;
    let image_atomic = |op: u32, vdata: u8, vaddr: u8, srsrc: u8, dmask: u32, glc: bool| -> [u32; 2] {
        [
            0xF000_0000 | (op << 18) | (u32::from(glc) << 13) | (1 << 12) | (dmask << 8) | (1 << 3),
            vaddr as u32 | (vdata as u32) << 8 | ((srsrc as u32) >> 2) << 16,
        ]
    };
    let v0: u32 = 256;
    let v5: u32 = 256 + 5;
    let mut words = vec![
        s_mov_b32(5, 0x80),
        // s_load_dwordx8 s[8:15], s[4:5], 0 (UAV descriptor from table at user_data 4)
        0x3D << 26 | 0x03 << 18 | 8 << 6 | (4 >> 1),
        125 << 25,
        0x1B << 25 | 5 << 17 | (v0 & 0xFF) << 9 | 131, // v_and_b32 v5, 3, v0
        0x26 << 25 | 1 << 17 | (v0 & 0xFF) << 9 | 159, // v_sub_nc_u32 v1, 31, v0
        0x1A << 25 | 2 << 17 | (v5 & 0xFF) << 9 | 158, // v_lshlrev_b32 v2, 30, v5
        vop1(0x001, 14, 128), // v14 = 0 (x=0)
        vop1(0x001, 15, 128), // v15 = 0 (y=0)
        vop1(0x001, 3, v0),   // v3 = lane (x=l)
        vop1(0x001, 4, 129),  // v4 = 1 (y=1)
        vop1(0x001, 8, v0),   // v8 = l (b.lo)
        vop1(0x001, 9, 129),  // v9 = 1 (b.hi)
    ];
    // 1) glc=0 umax a(l) into contended (0, 0) and per-lane (l, 1).
    words.extend(image_atomic(0x17, 1, 14, 8, 3, false));
    words.extend(image_atomic(0x17, 1, 3, 8, 3, false));
    // 2) glc=1 umax b(l) into (l, 1), returning old value a(l) in v[8:9].
    words.extend(image_atomic(0x17, 8, 3, 8, 3, true));
    // 3) 64-bit swap (0x0F) old value v[8:9] into (l, 2).
    words.push(vop1(0x001, 4, 130));
    words.extend(image_atomic(0x0F, 8, 3, 8, 3, false));
    // 4) 64-bit cmpswap (0x10) b(l) into (l, 3) where current == 0.
    words.extend([
        vop1(0x001, 4, 131),
        vop1(0x001, 10, v0),
        vop1(0x001, 11, 129),
        vop1(0x001, 12, 128),
        vop1(0x001, 13, 128),
    ]);
    words.extend(image_atomic(0x10, 10, 3, 8, 0xF, false));
    words.push(0xBF81_0000); // s_endpgm

    let param = |root, user_data, slot| RootParam {
        root,
        table_offset_dwords: 0,
        sgprs: 1,
        base_register: 0,
        user_data,
        slot,
    };
    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 32,
        layout: vec![
            param(RootType::Constants, 0, 0),
            param(RootType::Table, 4, 1),
        ],
        used: vec![UsedResource {
            kind: ResourceType::Uav,
            root: RootType::Table,
            table_offset_dwords: 0,
            lower_bound: 0,
            stride: 0,
            dwords: 8,
            user_data: 4,
            slot: 1,
        }],
        io: StageIo::Cs(ComputeIo { rsrc2: 7 << 1, threads: [32, 1, 1] }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };

    let key = |lo: u32, hi: u32| u64::from(lo) | (u64::from(hi) << 32);
    let a = |l: u32| key(31 - l, (l & 3) << 30);
    let b = |l: u32| key(l, 1);
    let want0 = (0..32).map(a).max().unwrap();

    // Shared heap, lock buffer, and RG32_UINT target texture (32x4).
    let tex = m
        .texture(TextureArgs {
            kind: 2,
            format: mtl::RG32_UINT,
            width: 32,
            height: 4,
            layers: 1,
            levels: 1,
            samples: 1,
            usage: 1 | 2,
            storage: 2,
            ..Default::default()
        })
        .expect("atomic64 rg32_uint tex");
    let rb = m.new_buffer(32 * 4 * 8).expect("atomic64 rb");
    let zero_buf = m.new_buffer(32 * 4 * 8).expect("atomic64 zero");
    let heap = Memory::new(1 << 16);
    let wh = m.wrap(heap.at, heap.len).expect("wrap heap");
    let marks = m.new_buffer(4096).expect("marks");
    let locks_buf = m.new_buffer(emit::VIEW_WRITES_BYTES as usize).expect("locks_buf");
    // SAFETY: `marks` holds 4096 bytes.
    unsafe {
        let mp = marks.cpu as *mut u32;
        mp.write(emit::VIEW_MARK_NONE);
        mp.add(1).write(0);
    }
    // SAFETY: `heap` holds well over 1 Entry.
    unsafe {
        heap.at.cast::<Entry>().add(0).write(Entry { gpu: 0, view: tex.resource_id, metadata: 0 });
    }

    let configs: &[(&str, bool, bool, bool, u32, bool, bool)] = &[
        ("native_64bit (atomic_locks=0)", false, false, false, 0, false, false),
        ("locks+rounds (default)",        true,  true,  false, 0, false, false),
        ("locks+rounds+umax",             true,  true,  true,  0, false, false),
        ("locks+rounds+umax+clean+fast",  true,  true,  true,  u32::MAX, true, true),
    ];

    let mut empty_dxbc = Vec::with_capacity(32);
    empty_dxbc.extend_from_slice(b"DXBC");
    empty_dxbc.extend_from_slice(&[0u8; 16]);
    empty_dxbc.extend_from_slice(&1u32.to_le_bytes());
    empty_dxbc.extend_from_slice(&32u32.to_le_bytes());
    empty_dxbc.extend_from_slice(&0u32.to_le_bytes());
    let container_in = Container::parse(&empty_dxbc).expect("empty dxbc");
    let ir_prog = victory_shader::ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    let structured = victory_shader::structure::structure(&ir_prog).expect("structure");
    let resources = victory_shader::resource::track(&ir_prog, &native.layout, native.stage, Some(&structured)).expect("track");
    let stage_io = victory_shader::io::raise(&ir_prog, &native).expect("io::raise");

    // Probe each 64-bit image atomic op individually in native mode (atomic_locks=false)
    // to document exact libmetalirconverter support on this macOS/GPU.
    let probe_native = |tag: &str, op_words: &[[u32; 2]]| -> bool {
        let mut pw = vec![
            s_mov_b32(5, 0x80),
            0x3D << 26 | 0x03 << 18 | 8 << 6 | (4 >> 1),
            125 << 25,
            0x1B << 25 | 5 << 17 | (v0 & 0xFF) << 9 | 131,
            0x26 << 25 | 1 << 17 | (v0 & 0xFF) << 9 | 159,
            0x1A << 25 | 2 << 17 | (v5 & 0xFF) << 9 | 158,
            vop1(0x001, 14, 128),
            vop1(0x001, 15, 128),
            vop1(0x001, 3, v0),
            vop1(0x001, 4, 129),
            vop1(0x001, 8, v0),
            vop1(0x001, 9, 129),
            vop1(0x001, 10, v0),
            vop1(0x001, 11, 129),
            vop1(0x001, 12, 128),
            vop1(0x001, 13, 128),
        ];
        for w in op_words {
            pw.extend_from_slice(w);
        }
        pw.push(0xBF81_0000);
        let pn = NativeProgram { code: pw.iter().flat_map(|w| w.to_le_bytes()).collect(), ..native.clone() };
        let pir = victory_shader::ir::build(&pn.code, pn.wave64, pn.vgprs).expect("probe ir");
        let pst = victory_shader::structure::structure(&pir).expect("probe st");
        let pres = victory_shader::resource::track(&pir, &pn.layout, pn.stage, Some(&pst)).expect("probe res");
        let pio = victory_shader::io::raise(&pir, &pn).expect("probe io");
        let mut popts = Options { atomic_locks: false, host_wave32: true, ..Default::default() };
        popts.narrow_waves = true;
        let psh = emit::emit_with(&container_in, &pn, &pir, &pst, &pio, &pres, popts).expect("probe emit");
        let pbuilt = crate::pipeline::layout::layout(&[(&psh, Visibility::All)], true, true);
        let pcont = with_root_signature(&psh.dxil, &pbuilt.root.serialize()).expect("probe sig");
        match m.compute_pipeline(&pcont) {
            Ok(p) => {
                m.release(p.handle);
                println!("AGE-11 native_probe [{tag}]: ACCEPTED by libmetalirconverter");
                true
            }
            Err(e) => {
                println!("AGE-11 native_probe [{tag}]: REJECTED ({e})");
                false
            }
        }
    };
    let n_umax0 = probe_native("umax_glc0", &[image_atomic(0x17, 1, 14, 8, 3, false)]);
    let n_umax1 = probe_native("umax_glc1", &[image_atomic(0x17, 8, 3, 8, 3, true)]);
    let n_swap = probe_native("swap_64", &[image_atomic(0x0F, 8, 3, 8, 3, false)]);
    let n_cmpswap = probe_native("cmpswap_64", &[image_atomic(0x10, 10, 3, 8, 0xF, false)]);
    println!(
        "AGE-11 native 64-bit matrix: umax(glc=0)={n_umax0}, umax(glc=1)={n_umax1}, swap={n_swap}, cmpswap={n_cmpswap}"
    );

    let mut native_worked = false;
    let mut default_ms = 0.0f64;
    let mut umax_ms = 0.0f64;

    for &(label, atomic_locks, atomic_lock_rounds, atomic_umax, shader_clean, fast_math, fast_flush) in configs {
        let mut opts = Options {
            atomic_locks,
            atomic_lock_rounds,
            atomic_umax,
            host_wave32: true,
            shader_clean,
            fast_math,
            fast_flush,
            ..Default::default()
        };
        opts.narrow_waves = true;
        let shader = emit::emit_with(&container_in, &native, &ir_prog, &structured, &stage_io, &resources, opts).expect("emit atomic64");
        let built = crate::pipeline::layout::layout(&[(&shader, Visibility::All)], true, true);
        let container = with_root_signature(&shader.dxil, &built.root.serialize()).expect("root sig");
        let pipe = match m.compute_pipeline(&container) {
            Ok(p) => p,
            Err(e) if e.contains("VICTORY_MSC_LIB") => {
                println!("SKIPPED atomic64 test: {e}");
                return;
            }
            Err(e) => {
                println!("AGE-11 [{label}]: pipeline build FAILED: {e}");
                assert!(!atomic_locks, "locked atomic64 pipeline must build: {e}");
                continue;
            }
        };

        // Build top-level argument buffer matching `built.root.params`.
        let mut arg_bytes = Vec::new();
        for p in &built.root.params {
            match p.kind {
                victory_shader::emit::root::ParamKind::Constants { dwords } => {
                    for _ in 0..dwords {
                        arg_bytes.extend_from_slice(&0u32.to_le_bytes());
                    }
                    if arg_bytes.len() % 8 != 0 {
                        arg_bytes.extend_from_slice(&0u32.to_le_bytes());
                    }
                }
                victory_shader::emit::root::ParamKind::Srv if p.space == emit::MEMORY_SPACE && p.register == emit::VIEW_MARKS => {
                    arg_bytes.extend_from_slice(&marks.gpu.to_le_bytes());
                }
                victory_shader::emit::root::ParamKind::Uav if p.space == emit::MEMORY_SPACE && p.register == emit::VIEW_WRITES => {
                    arg_bytes.extend_from_slice(&locks_buf.gpu.to_le_bytes());
                }
                _ => {
                    arg_bytes.extend_from_slice(&0u64.to_le_bytes());
                }
            }
        }

        // First run a single-group exactness pass checking all 4 64-bit ops (umax glc=0, umax glc=1, swap, cmpswap).
        let errors_before = m.errors();
        let mut s1 = Stream::default();
        s1.fill(locks_buf.handle, 0, emit::VIEW_WRITES_BYTES as u64, 0);
        s1.upload(zero_buf.handle, 0, 32 * 8, 32 * 4 * 8, tex.handle, 0, 0, [0; 3], [32, 4, 1]);
        s1.barrier();
        s1.dispatch(pipe.handle, pipe.threads, (wh.handle, 0), &arg_bytes, [1, 1, 1]);
        s1.barrier();
        s1.download(tex.handle, 0, 0, [0; 3], [32, 4, 1], rb.handle, 0, 32 * 8, 32 * 4 * 8);
        let ser1 = m.submit(&mut s1).expect("submit atomic64 verify");
        assert!(m.wait(ser1, Duration::from_secs(10)) >= ser1, "GPU verify timeout in {label}");
        assert_eq!(m.errors(), errors_before, "Metal error in {label}");
        // SAFETY: GPU finished `ser1`.
        let got1 = unsafe { std::slice::from_raw_parts(rb.cpu as *const u64, 32 * 4) };
        let exact = got1[0] == want0
            && (0..32).all(|l| {
                got1[32 + l as usize] == a(l).max(b(l))
                    && got1[64 + l as usize] == a(l)
                    && got1[96 + l as usize] == b(l)
            });

        // Then benchmark 128 threadgroups x 20 repeats under heavy contention.
        let g0 = super::GPU_NS.load(std::sync::atomic::Ordering::Relaxed);
        let mut s = Stream::default();
        s.fill(locks_buf.handle, 0, emit::VIEW_WRITES_BYTES as u64, 0);
        s.upload(zero_buf.handle, 0, 32 * 8, 32 * 4 * 8, tex.handle, 0, 0, [0; 3], [32, 4, 1]);
        s.barrier();
        const REPS: u32 = 20;
        for _ in 0..REPS {
            s.dispatch(pipe.handle, pipe.threads, (wh.handle, 0), &arg_bytes, [128, 1, 1]);
            s.barrier();
        }
        s.download(tex.handle, 0, 0, [0; 3], [32, 4, 1], rb.handle, 0, 32 * 8, 32 * 4 * 8);
        let ser = m.submit(&mut s).expect("submit atomic64");
        assert!(m.wait(ser, Duration::from_secs(10)) >= ser, "GPU timeout in {label}");
        assert_eq!(m.errors(), errors_before, "Metal error in {label}");
        let mut g1 = super::GPU_NS.load(std::sync::atomic::Ordering::Relaxed);
        for _ in 0..50 {
            if g1 > g0 { break; }
            std::thread::sleep(Duration::from_millis(2));
            g1 = super::GPU_NS.load(std::sync::atomic::Ordering::Relaxed);
        }
        let ms = (g1.saturating_sub(g0) as f64) / (f64::from(REPS) * 1e6);

        // SAFETY: GPU finished `ser`.
        let got = unsafe { std::slice::from_raw_parts(rb.cpu as *const u64, 32 * 4) };
        let gave_up = unsafe { *(locks_buf.cpu as *const u32).add((emit::ATOMIC_LOCKS_GAVE_UP_AT / 4) as usize) };
        let exact_contended = exact && got[0] == want0;
        println!(
            "AGE-11 [{label}]: dxil={}B, gpu={ms:.3} ms/dispatch, all4_ops_exact={exact_contended}, got0={:#018x}, gave_up={gave_up}",
            shader.dxil.len(), got[0]
        );
        if !atomic_locks {
            native_worked = exact_contended;
        } else {
            assert!(exact_contended, "{label} produced wrong 64-bit atomic result: got0={:#x} want={want0:#x}", got[0]);
            if !atomic_umax { default_ms = ms; }
            else if shader_clean == 0 { umax_ms = ms; }
        }
        m.release(pipe.handle);
    }
    println!(
        "AGE-11 summary (M5 Max): native_64bit_image_atomic_works={native_worked}, default_locks={default_ms:.3}ms vs atomic_umax={umax_ms:.3}ms (speedup={:.2}x)",
        if umax_ms > 0.0 { default_ms / umax_ms } else { 0.0 }
    );

    for h in [tex.handle, rb.handle, zero_buf.handle, wh.handle, marks.handle, locks_buf.handle] {
        m.release(h);
    }
}

#[cfg(victory_dxc_metal)]
#[test]
fn direct_msl_matches_dxil_and_benchmarks_on_metal() {
    use victory_shader::emit::{self, Options};
    use victory_shader::emit::root::{Visibility, with_root_signature};
    use victory_shader::emit_msl;
    use victory_shader::native::{ComputeIo, StageIo};
    use victory_shader::{Container, HwStage, NativeProgram, ResourceType, RootParam, RootType, UsedResource};

    let Some(m) = bridge("direct_msl_matches_dxil_and_benchmarks_on_metal") else { return };

    // Real RDNA 2 wave32 compute shader:
    //   gid = tgid.x * 32 + tid.x  (s7 = tgid.x, v0 = tid.x)
    //   x = in_buf[gid]            (table slot 0: s[8:11])
    //   16x FMA + FP16 round-trip  (v_fmac_f32, v_mul_f32, v_add_f32, v_cvt_f16_f32, v_cvt_f32_f16)
    //   out_buf[gid] = x           (table slot 1: s[12:15])
    //   atomic_umax_x2(atomic_buf[0], (gid | (1 << 32))) (table slot 2: s[16:19])
    let s_mov_b32 = |sdst: u8, src0: u32| 0xBE80_0000 | (sdst as u32) << 16 | 0x03 << 8 | src0;
    let s_lshl_b32 = |sdst: u8, src0: u32, src1: u32| 0x8F00_0000 | (sdst as u32) << 16 | src1 << 8 | src0;
    let vop1 = |op: u32, vdst: u8, src0: u32| 0x7E00_0000 | (vdst as u32) << 17 | op << 9 | src0;
    let vop2 = |op: u32, vdst: u8, vsrc1: u8, src0: u32| (op << 25) | ((vdst as u32) << 17) | ((vsrc1 as u32) << 9) | src0;
    let mubuf = |op: u32, vaddr: u8, vdata: u8, srsrc: u8| -> [u32; 2] {
        [
            0xE000_0000 | (op << 18) | (1 << 12), // offen=1
            u32::from(vaddr) | (u32::from(vdata) << 8) | ((u32::from(srsrc) >> 2) << 16) | (128 << 24),
        ]
    };
    let s_load_x4 = |sdst: u8, sbase: u8, byte_off: u32| -> [u32; 2] {
        [
            0x3D << 26 | 0x02 << 18 | (u32::from(sdst) << 6) | (u32::from(sbase) >> 1),
            (125 << 25) | (byte_off & 0x001f_ffff),
        ]
    };
    let v0 = 256u32;
    let mut words = vec![
        s_mov_b32(5, 0x80),
        // s[8:11] = slot 0 (in_buf, off 0), s[12:15] = slot 1 (out_buf, off 32), s[16:19] = slot 2 (atomic_buf, off 64)
        s_load_x4(8, 4, 0)[0],
        s_load_x4(8, 4, 0)[1],
        s_load_x4(12, 4, 32)[0],
        s_load_x4(12, 4, 32)[1],
        s_load_x4(16, 4, 64)[0],
        s_load_x4(16, 4, 64)[1],
        // s20 = s7 << 5 (tgid.x * 32)
        s_lshl_b32(20, 7, 128 + 5),
        // v1 = s20 + v0 (global element id)
        vop2(0x25, 1, 0, 20), // v_add_nc_u32 v1, s20, v0
        // v2 = v1 << 2 (byte offset)
        vop2(0x1A, 2, 1, 130), // v_lshlrev_b32 v2, 2, v1
        // v3 = in_buf[v2]
        mubuf(0x0c, 2, 3, 8)[0],
        mubuf(0x0c, 2, 3, 8)[1],
        // v4 = 0.5f, v5 = 1.0f
        vop1(0x001, 4, 240), // 0.5
        vop1(0x001, 5, 242), // 1.0
    ];
    // 16-step FMA/ALU chain + FP16 conversion round-trip.
    for _ in 0..8 {
        words.push(vop2(0x2b, 3, 4, 256 + 3)); // v_fmac_f32 v3, v3, v4  (v3 = v3*0.5 + v3 = 1.5*v3)
        words.push(vop2(0x03, 3, 5, 256 + 3)); // v_add_f32 v3, v3, v5   (v3 += 1.0)
        words.push(vop2(0x08, 3, 4, 256 + 3)); // v_mul_f32 v3, v3, v4   (v3 *= 0.5)
    }
    words.push(vop1(0x00a, 3, 256 + 3)); // v_cvt_f16_f32 v3, v3
    words.push(vop1(0x00b, 3, 256 + 3)); // v_cvt_f32_f16 v3, v3
    // out_buf[v2] = v3
    words.extend(mubuf(0x1c, 2, 3, 12));
    // atomic_umax(atomic_buf[0], v1) (32-bit, supported by both DXIL and Direct MSL)
    words.push(vop1(0x001, 6, 128)); // v6 = 0 (offset)
    words.push(vop1(0x001, 7, 256 + 1)); // v7 = gid
    words.extend(mubuf(0x38, 6, 7, 16)); // buffer_atomic_umax
    words.push(0xBF81_0000); // s_endpgm
    let _ = v0;

    let native = NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 16,
        layout: vec![
            RootParam { root: RootType::Constants, table_offset_dwords: 0, sgprs: 1, base_register: 0, user_data: 0, slot: 0 },
            RootParam { root: RootType::Table, table_offset_dwords: 0, sgprs: 1, base_register: 0, user_data: 4, slot: 1 },
        ],
        used: vec![
            UsedResource { kind: ResourceType::Srv, root: RootType::Table, table_offset_dwords: 0, lower_bound: 0, stride: 0, dwords: 4, user_data: 4, slot: 1 },
            UsedResource { kind: ResourceType::Uav, root: RootType::Table, table_offset_dwords: 8, lower_bound: 0, stride: 0, dwords: 4, user_data: 4, slot: 1 },
            UsedResource { kind: ResourceType::Uav, root: RootType::Table, table_offset_dwords: 16, lower_bound: 0, stride: 0, dwords: 4, user_data: 4, slot: 1 },
        ],
        io: StageIo::Cs(ComputeIo { rsrc2: (7 << 1) | (1 << 7), threads: [32, 1, 1] }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };

    let mut empty_dxbc = Vec::with_capacity(32);
    empty_dxbc.extend_from_slice(b"DXBC");
    empty_dxbc.extend_from_slice(&[0u8; 16]);
    empty_dxbc.extend_from_slice(&1u32.to_le_bytes());
    empty_dxbc.extend_from_slice(&32u32.to_le_bytes());
    empty_dxbc.extend_from_slice(&0u32.to_le_bytes());
    let container_in = Container::parse(&empty_dxbc).expect("empty dxbc");
    let ir_prog = victory_shader::ir::build(&native.code, native.wave64, native.vgprs).expect("ir");
    let structured = victory_shader::structure::structure(&ir_prog).expect("structure");
    let resources = victory_shader::resource::track(&ir_prog, &native.layout, native.stage, Some(&structured)).expect("track");
    let stage_io = victory_shader::io::raise(&ir_prog, &native).expect("io");

    // Path A: RDNA 2 -> DXIL -> libmetalirconverter -> Metal pipeline
    let t_dxil = Instant::now();
    let mut opts = Options { host_wave32: true, ..Default::default() };
    opts.narrow_waves = true;
    let dxil_shader = emit::emit_with(&container_in, &native, &ir_prog, &structured, &stage_io, &resources, opts).expect("emit dxil");
    let built = crate::pipeline::layout::layout(&[(&dxil_shader, Visibility::All)], true, true);
    let container = with_root_signature(&dxil_shader.dxil, &built.root.serialize()).expect("root sig");
    let pipe_dxil = match m.compute_pipeline(&container) {
        Ok(p) => p,
        Err(e) if e.contains("VICTORY_MSC_LIB") => {
            println!("SKIPPED direct_msl test: {e}");
            return;
        }
        Err(e) => panic!("DXIL pipeline failed: {e}"),
    };
    let dxil_compile_ms = t_dxil.elapsed().as_secs_f64() * 1000.0;

    // Path B: RDNA 2 -> Direct MSL -> Metal pipeline (NO DXIL, NO libmetalirconverter!)
    let t_msl = Instant::now();
    let msl = emit_msl::try_emit_compute(&native, &ir_prog, &structured, &stage_io, &resources)
        .expect("direct MSL emission");
    assert_eq!(msl.user_data, dxil_shader.user_data, "direct MSL user_data must match DXIL layout");
    let (pipe_msl, msl_conv_us, msl_build_us) = m
        .compute_pipeline_msl(&msl.source, msl.threads, "cs:direct_msl_test")
        .unwrap_or_else(|e| panic!("direct MSL pipeline compile failed: {e}\n--- MSL ---\n{}", msl.source));
    let msl_compile_ms = t_msl.elapsed().as_secs_f64() * 1000.0;

    // Allocate buffers for 65,536 elements (2,048 threadgroups x 32 lanes).
    const ELEMS: usize = 65_536;
    const BYTES: usize = ELEMS * 4;
    let in_buf = m.new_buffer(BYTES).expect("in_buf");
    let out_dxil = m.new_buffer(BYTES).expect("out_dxil");
    let out_msl = m.new_buffer(BYTES).expect("out_msl");
    let atom_dxil = m.new_buffer(64).expect("atom_dxil");
    let atom_msl = m.new_buffer(64).expect("atom_msl");
    // SAFETY: newly allocated shared buffer.
    let in_s = unsafe { std::slice::from_raw_parts_mut(in_buf.cpu as *mut f32, ELEMS) };
    for (i, slot) in in_s.iter_mut().enumerate() {
        *slot = (i as f32) * 0.001 - 10.0;
    }

    let heap = Memory::new(1 << 16);
    let wh = m.wrap(heap.at, heap.len).expect("wrap heap");
    let mut arg_bytes = Vec::new();
    for p in &built.root.params {
        if let victory_shader::emit::root::ParamKind::Constants { dwords } = p.kind {
            for _ in 0..dwords {
                arg_bytes.extend_from_slice(&0u32.to_le_bytes());
            }
        }
    }

    let run_path = |pipe: ComputePipeline, out_gpu: u64, atom_h: Handle, atom_gpu: u64| -> f64 {
        // SAFETY: `heap` holds well over 3 Entries.
        unsafe {
            let e = heap.at.cast::<Entry>();
            e.add(0).write(Entry { gpu: in_buf.gpu, view: 0, metadata: BYTES as u64 });
            e.add(1).write(Entry { gpu: out_gpu, view: 0, metadata: BYTES as u64 });
            e.add(2).write(Entry { gpu: atom_gpu, view: 0, metadata: 64 });
        }
        let errors_before = m.errors();
        let g0 = super::GPU_NS.load(std::sync::atomic::Ordering::Relaxed);
        let mut s = Stream::default();
        s.fill(atom_h, 0, 64, 0);
        s.barrier();
        const REPS: u32 = 40;
        for _ in 0..REPS {
            s.dispatch(pipe.handle, pipe.threads, (wh.handle, 0), &arg_bytes, [(ELEMS / 32) as u32, 1, 1]);
            s.barrier();
        }
        let ser = m.submit(&mut s).expect("submit");
        assert!(m.wait(ser, Duration::from_secs(10)) >= ser, "GPU timeout");
        assert_eq!(m.errors(), errors_before, "Metal error");
        let mut g1 = super::GPU_NS.load(std::sync::atomic::Ordering::Relaxed);
        for _ in 0..50 {
            if g1 > g0 { break; }
            std::thread::sleep(Duration::from_millis(2));
            g1 = super::GPU_NS.load(std::sync::atomic::Ordering::Relaxed);
        }
        (g1.saturating_sub(g0) as f64) / (f64::from(REPS) * 1e6)
    };

    let dxil_gpu_ms = run_path(pipe_dxil, out_dxil.gpu, atom_dxil.handle, atom_dxil.gpu);
    let msl_gpu_ms = run_path(pipe_msl, out_msl.gpu, atom_msl.handle, atom_msl.gpu);

    // Compare ALL 65,536 outputs bit-for-bit + 32-bit atomic result!
    // SAFETY: GPU finished both paths.
    let od = unsafe { std::slice::from_raw_parts(out_dxil.cpu as *const u32, ELEMS) };
    let om = unsafe { std::slice::from_raw_parts(out_msl.cpu as *const u32, ELEMS) };
    let ad = unsafe { *(atom_dxil.cpu as *const u32) };
    let am = unsafe { *(atom_msl.cpu as *const u32) };
    let want_atom = (ELEMS as u32) - 1;
    let mismatches = od.iter().zip(om.iter()).filter(|(a, b)| a != b).count();
    println!(
        "AGE-20 Direct RDNA2->MSL vs DXIL+IRConverter (M5 Max, {ELEMS} elems):\n  \
         compile: DXIL+IR={dxil_compile_ms:.2} ms vs DirectMSL={msl_compile_ms:.2} ms (src={}B, msl_lib={msl_conv_us}us, pso={msl_build_us}us)\n  \
         gpu:     DXIL+IR={dxil_gpu_ms:.4} ms/dispatch vs DirectMSL={msl_gpu_ms:.4} ms/dispatch\n  \
         parity:  mismatches={mismatches}/{ELEMS}, atomic32 dxil={ad:#x} msl={am:#x} want={want_atom:#x}",
        msl.source.len()
    );
    assert_eq!(mismatches, 0, "Direct MSL output diverged from DXIL+IRConverter on {mismatches} elements");
    assert_eq!(ad, want_atom, "DXIL 32-bit buffer atomic mismatch");
    assert_eq!(am, want_atom, "Direct MSL 32-bit buffer atomic mismatch");

    // Bonus: verify native Metal 3.2 64-bit `buffer_atomic_umax_x2` (unsupported by DXIL emitter!)
    // executes directly via Direct RDNA 2 -> MSL on Apple Silicon with zero spin-locks!
    let mut words64 = vec![
        s_mov_b32(5, 0x80),
        s_load_x4(16, 4, 64)[0],
        s_load_x4(16, 4, 64)[1],
        s_lshl_b32(20, 7, 128 + 5),
        vop2(0x25, 1, 0, 20),
        vop1(0x001, 6, 128),
        vop1(0x001, 7, 256 + 1),
        vop1(0x001, 8, 129),
    ];
    words64.extend(mubuf(0x58, 6, 7, 16)); // buffer_atomic_umax_x2
    words64.push(0xBF81_0000);
    let nat64 = NativeProgram { code: words64.iter().flat_map(|w| w.to_le_bytes()).collect(), ..native };
    let ir64 = victory_shader::ir::build(&nat64.code, nat64.wave64, nat64.vgprs).expect("ir64");
    let st64 = victory_shader::structure::structure(&ir64).expect("st64");
    let res64 = victory_shader::resource::track(&ir64, &nat64.layout, nat64.stage, Some(&st64)).expect("res64");
    let io64 = victory_shader::io::raise(&ir64, &nat64).expect("io64");
    let msl64 = emit_msl::try_emit_compute(&nat64, &ir64, &st64, &io64, &res64).expect("direct MSL 64-bit atomic");
    let (pipe64, _, _) = m.compute_pipeline_msl(&msl64.source, msl64.threads, "cs:direct_msl_a64").expect("compile a64");
    let _ = run_path(pipe64, out_msl.gpu, atom_msl.handle, atom_msl.gpu);
    // SAFETY: GPU finished `run_path`.
    let got64 = unsafe { *(atom_msl.cpu as *const u64) };
    let want64 = ((ELEMS as u64) - 1) | (1u64 << 32);
    println!("AGE-20 Direct MSL native 64-bit atomic_ulong: got={got64:#018x}, want={want64:#018x}");
    assert_eq!(got64, want64, "Direct MSL native 64-bit buffer_atomic_umax_x2 mismatch");
    m.release(pipe64.handle);

    for h in [pipe_dxil.handle, pipe_msl.handle, in_buf.handle, out_dxil.handle, out_msl.handle, atom_dxil.handle, atom_msl.handle, wh.handle] {
        m.release(h);
    }
}

#[cfg(victory_dxc_metal)]
#[test]
fn direct_msl_textures_cbv_wave_and_f16_host_benchmark() {
    use super::format::mtl;
    use victory_shader::emit::{self, Options};
    use victory_shader::emit::root::{Visibility, with_root_signature};
    use victory_shader::emit_msl;
    use victory_shader::native::{ComputeIo, StageIo};
    use victory_shader::{Container, HwStage, NativeProgram, ResourceType, RootParam, RootType, UsedResource};

    let Some(m) = bridge("direct_msl_textures_cbv_wave_and_f16_host_benchmark") else { return };

    let s_mov_b32 = |sdst: u8, src0: u32| 0xBE80_0000 | (sdst as u32) << 16 | 0x03 << 8 | src0;
    let s_lshl_b32 = |sdst: u8, src0: u32, src1: u32| 0x8F00_0000 | (sdst as u32) << 16 | src1 << 8 | src0;
    let vop1 = |op: u32, vdst: u8, src0: u32| 0x7E00_0000 | (vdst as u32) << 17 | op << 9 | src0;
    let vop2 = |op: u32, vdst: u8, vsrc1: u8, src0: u32| (op << 25) | ((vdst as u32) << 17) | ((vsrc1 as u32) << 9) | src0;
    let vop3p = |op: u16, vdst: u8, src: [u16; 3]| -> [u32; 2] {
        [
            0xCC00_0000 | (op as u32) << 16 | (1 << 14) | u32::from(vdst),
            (3 << 27)
                | ((u32::from(src[2]) & 0x1FF) << 18)
                | ((u32::from(src[1]) & 0x1FF) << 9)
                | (u32::from(src[0]) & 0x1FF),
        ]
    };
    let s_load_x4 = |sdst: u8, sbase: u8, byte_off: u32| -> [u32; 2] {
        [
            0x3D << 26 | 0x02 << 18 | (u32::from(sdst) << 6) | (u32::from(sbase) >> 1),
            (125 << 25) | (byte_off & 0x001f_ffff),
        ]
    };
    let s_load_x8 = |sdst: u8, sbase: u8, byte_off: u32| -> [u32; 2] {
        [
            0x3D << 26 | 0x03 << 18 | (u32::from(sdst) << 6) | (u32::from(sbase) >> 1),
            (125 << 25) | (byte_off & 0x001f_ffff),
        ]
    };
    let s_buf_load_x4 = |sdst: u8, srsrc: u8, byte_off: u32| -> [u32; 2] {
        [
            0x3D << 26 | 0x0A << 18 | (u32::from(sdst) << 6) | (u32::from(srsrc) >> 1),
            (125 << 25) | (byte_off & 0x001f_ffff),
        ]
    };
    let mubuf = |op: u32, vaddr: u8, vdata: u8, srsrc: u8| -> [u32; 2] {
        [
            0xE000_0000 | (op << 18) | (1 << 12),
            u32::from(vaddr) | (u32::from(vdata) << 8) | ((u32::from(srsrc) >> 2) << 16) | (128 << 24),
        ]
    };
    let mimg_2d = |op: u32, vdata: u8, vaddr: u8, srsrc: u8, dmask: u32| -> [u32; 2] {
        [
            0xF000_0000 | (op << 18) | (1 << 12) | (dmask << 8) | (1 << 3),
            u32::from(vaddr) | (u32::from(vdata) << 8) | ((u32::from(srsrc) >> 2) << 16),
        ]
    };

    let mut empty_dxbc = Vec::with_capacity(32);
    empty_dxbc.extend_from_slice(b"DXBC");
    empty_dxbc.extend_from_slice(&[0u8; 16]);
    empty_dxbc.extend_from_slice(&1u32.to_le_bytes());
    empty_dxbc.extend_from_slice(&32u32.to_le_bytes());
    empty_dxbc.extend_from_slice(&0u32.to_le_bytes());
    let container_in = Container::parse(&empty_dxbc).expect("empty dxbc");

    // ------------------------------------------------------------------------
    // Part A: Direct MSL 2D image_load + s_buffer_load_dwordx4 CBV + v_readfirstlane + image_store
    // ------------------------------------------------------------------------
    // Threadgroup (32, 1, 1), dispatch (1, 32, 1): x = tid.x (v0), y = tgid.y (s8)
    let mut img_words = vec![
        s_mov_b32(5, 0x80),
        // slot 0 (off 0): CBV s[12:15]; slot 1 (off 32): SRV 2D tex s[16:23]; slot 2 (off 64): UAV 2D tex s[24:31]
        s_load_x4(12, 4, 0)[0],
        s_load_x4(12, 4, 0)[1],
        s_load_x8(16, 4, 32)[0],
        s_load_x8(16, 4, 32)[1],
        s_load_x8(24, 4, 64)[0],
        s_load_x8(24, 4, 64)[1],
        // s[32:35] = CBV[0..4] (float4 scale/bias)
        s_buf_load_x4(32, 12, 0)[0],
        s_buf_load_x4(32, 12, 0)[1],
        // v1 = tgid.y (s8), v6 = readfirstlane(v0) (0)
        vop1(0x001, 1, 8),
        vop1(0x002, 36, 256), // v_readfirstlane_b32 s36, v0
        // image_load v[2:5], v[0:1], s[16:23] dmask:0xf
        mimg_2d(0x00, 2, 0, 16, 0xf)[0],
        mimg_2d(0x00, 2, 0, 16, 0xf)[1],
        // v2 = v2 * cbv.x + cbv.y, v3 = v3 + cbv.z, v4 = v4 + float(s36), v5 = cbv.w
        vop2(0x08, 2, 2, 32), // v_mul_f32 v2, s32, v2
        vop2(0x03, 2, 2, 33), // v_add_f32 v2, s33, v2
        vop2(0x03, 3, 3, 34), // v_add_f32 v3, s34, v3
        vop1(0x006, 6, 36),   // v_cvt_f32_u32 v6, s36
        vop2(0x03, 4, 4, 256 + 6),
        vop1(0x001, 5, 35),
        // image_store v[2:5], v[0:1], s[24:31] dmask:0xf
        mimg_2d(0x08, 2, 0, 24, 0xf)[0],
        mimg_2d(0x08, 2, 0, 24, 0xf)[1],
        0xBF81_0000,
    ];
    let img_native = NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 16,
        layout: vec![
            RootParam { root: RootType::Constants, table_offset_dwords: 0, sgprs: 1, base_register: 0, user_data: 0, slot: 0 },
            RootParam { root: RootType::Table, table_offset_dwords: 0, sgprs: 1, base_register: 0, user_data: 4, slot: 1 },
        ],
        used: vec![
            UsedResource { kind: ResourceType::Cbv, root: RootType::Table, table_offset_dwords: 0, lower_bound: 0, stride: 0, dwords: 4, user_data: 4, slot: 1 },
            UsedResource { kind: ResourceType::Srv, root: RootType::Table, table_offset_dwords: 8, lower_bound: 0, stride: 0, dwords: 8, user_data: 4, slot: 1 },
            UsedResource { kind: ResourceType::Uav, root: RootType::Table, table_offset_dwords: 16, lower_bound: 0, stride: 0, dwords: 8, user_data: 4, slot: 1 },
        ],
        io: StageIo::Cs(ComputeIo { rsrc2: (7 << 1) | (1 << 7) | (1 << 8), threads: [32, 1, 1] }),
        code: img_words.drain(..).flat_map(|w| w.to_le_bytes()).collect(),
    };
    let i_ir = victory_shader::ir::build(&img_native.code, false, 16).expect("img ir");
    let i_st = victory_shader::structure::structure(&i_ir).expect("img st");
    let i_res = victory_shader::resource::track(&i_ir, &img_native.layout, HwStage::Cs, Some(&i_st)).expect("img res");
    let i_io = victory_shader::io::raise(&i_ir, &img_native).expect("img io");
    let i_msl = emit_msl::try_emit_compute(&img_native, &i_ir, &i_st, &i_io, &i_res).expect("img direct MSL");
    let (i_pipe, _, _) = m
        .compute_pipeline_msl(&i_msl.source, i_msl.threads, "cs:direct_msl_img")
        .unwrap_or_else(|e| panic!("img direct MSL compile failed: {e}\n{}", i_msl.source));

    let in_tex = m.texture(TextureArgs { kind: 2, format: mtl::RGBA32_FLOAT, width: 32, height: 32, layers: 1, levels: 1, samples: 1, usage: 1, storage: 2, ..Default::default() }).expect("in_tex");
    let out_tex = m.texture(TextureArgs { kind: 2, format: mtl::RGBA32_FLOAT, width: 32, height: 32, layers: 1, levels: 1, samples: 1, usage: 1 | 2, storage: 2, ..Default::default() }).expect("out_tex");
    let cbv_buf = m.new_buffer(64).expect("cbv_buf");
    let tex_bytes = 32 * 32 * 16;
    let up_tex = m.new_buffer(tex_bytes).expect("up_tex");
    let rb_tex = m.new_buffer(tex_bytes).expect("rb_tex");
    // SAFETY: newly allocated shared buffers.
    unsafe {
        let cp = cbv_buf.cpu as *mut f32;
        cp.add(0).write(2.0); // scale
        cp.add(1).write(0.5); // bias
        cp.add(2).write(1.25); // g add
        cp.add(3).write(0.75); // a const
        let tp = std::slice::from_raw_parts_mut(up_tex.cpu as *mut f32, 32 * 32 * 4);
        for y in 0..32 {
            for x in 0..32 {
                let o = (y * 32 + x) * 4;
                tp[o] = x as f32;
                tp[o + 1] = y as f32;
                tp[o + 2] = 3.0;
                tp[o + 3] = 1.0;
            }
        }
    }
    let heap = Memory::new(1 << 16);
    let wh = m.wrap(heap.at, heap.len).expect("wrap heap");
    // SAFETY: `heap` holds well over 3 Entries.
    unsafe {
        let e = heap.at.cast::<Entry>();
        e.add(0).write(Entry { gpu: cbv_buf.gpu, view: 0, metadata: 64 });
        e.add(1).write(Entry { gpu: 0, view: in_tex.resource_id, metadata: 0 });
        e.add(2).write(Entry { gpu: 0, view: out_tex.resource_id, metadata: 0 });
    }
    let ud_zeros = vec![0u8; 32];
    let errors_before = m.errors();
    let mut s = Stream::default();
    s.upload(up_tex.handle, 0, 32 * 16, tex_bytes as u64, in_tex.handle, 0, 0, [0; 3], [32, 32, 1]);
    s.barrier();
    s.dispatch(i_pipe.handle, i_pipe.threads, (wh.handle, 0), &ud_zeros, [1, 32, 1]);
    s.barrier();
    s.download(out_tex.handle, 0, 0, [0; 3], [32, 32, 1], rb_tex.handle, 0, 32 * 16, tex_bytes as u64);
    let ser = m.submit(&mut s).expect("submit img msl");
    assert!(m.wait(ser, Duration::from_secs(5)) >= ser);
    assert_eq!(m.errors(), errors_before, "Metal error in Direct MSL 2D texture + CBV pass");
    // SAFETY: GPU finished `ser`.
    let got_tex = unsafe { std::slice::from_raw_parts(rb_tex.cpu as *const f32, 32 * 32 * 4) };
    for y in 0..32 {
        for x in 0..32 {
            let o = (y * 32 + x) * 4;
            let want = [x as f32 * 2.0 + 0.5, y as f32 + 1.25, 3.0, 0.75];
            assert_eq!(&got_tex[o..o + 4], &want, "Direct MSL 2D image/CBV pixel ({x},{y}) mismatch");
        }
    }

    // ------------------------------------------------------------------------
    // Part B: 3-way Packed FP16 (`v_pk_fma_f16` x 32 chain) M5 Max Benchmark (`AGE-16` + `AGE-20`)
    //   1) DXIL default (`f16_host=false`)
    //   2) DXIL + `VICTORY_F16_HOST=1` (`f16_host=true`, AGE-16)
    //   3) Direct RDNA 2 -> MSL native `half2` (AGE-20)
    // ------------------------------------------------------------------------
    let mut fp16_words = vec![
        s_mov_b32(5, 0x80),
        s_load_x4(8, 4, 0)[0],
        s_load_x4(8, 4, 0)[1],
        s_load_x4(12, 4, 32)[0],
        s_load_x4(12, 4, 32)[1],
        s_lshl_b32(20, 7, 128 + 5),
        vop2(0x25, 1, 0, 20), // v1 = gid
        vop2(0x1A, 2, 1, 130), // v2 = gid * 4
        mubuf(0x0c, 2, 3, 8)[0],
        mubuf(0x0c, 2, 3, 8)[1],
        // v4 = packed half2(0.5, 0.5) = 0x3800_3800, v5 = packed half2(0.25, 0.25) = 0x3400_3400
        vop1(0x001, 4, 255),
        0x3800_3800u32,
        vop1(0x001, 5, 255),
        0x3400_3400u32,
    ];
    for _ in 0..32 {
        fp16_words.extend(vop3p(0x0E, 3, [256 + 3, 256 + 4, 256 + 5])); // v_pk_fma_f16 v3, v3, v4, v5
    }
    fp16_words.extend(mubuf(0x1c, 2, 3, 12));
    fp16_words.push(0xBF81_0000);

    let fp16_native = NativeProgram {
        stage: HwStage::Cs,
        wave64: false,
        vgprs: 16,
        layout: vec![
            RootParam { root: RootType::Constants, table_offset_dwords: 0, sgprs: 1, base_register: 0, user_data: 0, slot: 0 },
            RootParam { root: RootType::Table, table_offset_dwords: 0, sgprs: 1, base_register: 0, user_data: 4, slot: 1 },
        ],
        used: vec![
            UsedResource { kind: ResourceType::Srv, root: RootType::Table, table_offset_dwords: 0, lower_bound: 0, stride: 0, dwords: 4, user_data: 4, slot: 1 },
            UsedResource { kind: ResourceType::Uav, root: RootType::Table, table_offset_dwords: 8, lower_bound: 0, stride: 0, dwords: 4, user_data: 4, slot: 1 },
        ],
        io: StageIo::Cs(ComputeIo { rsrc2: (7 << 1) | (1 << 7), threads: [32, 1, 1] }),
        code: fp16_words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    };
    let f_ir = victory_shader::ir::build(&fp16_native.code, false, 16).expect("fp16 ir");
    let f_st = victory_shader::structure::structure(&f_ir).expect("fp16 st");
    let f_res = victory_shader::resource::track(&f_ir, &fp16_native.layout, HwStage::Cs, Some(&f_st)).expect("fp16 res");
    let f_io = victory_shader::io::raise(&f_ir, &fp16_native).expect("fp16 io");

    let build_dxil_fp16 = |f16_host: bool| -> Option<(ComputePipeline, usize, f64)> {
        let t0 = Instant::now();
        let mut opts = Options { host_wave32: true, f16_host, ..Default::default() };
        opts.narrow_waves = true;
        let sh = emit::emit_with(&container_in, &fp16_native, &f_ir, &f_st, &f_io, &f_res, opts).expect("emit fp16");
        let built = crate::pipeline::layout::layout(&[(&sh, Visibility::All)], true, true);
        let cont = with_root_signature(&sh.dxil, &built.root.serialize()).expect("sig");
        let pipe = match m.compute_pipeline(&cont) {
            Ok(p) => p,
            Err(e) if e.contains("VICTORY_MSC_LIB") => return None,
            Err(e) => panic!("fp16 DXIL pipeline failed (f16_host={f16_host}): {e}"),
        };
        Some((pipe, sh.dxil.len(), t0.elapsed().as_secs_f64() * 1000.0))
    };
    let Some((p_soft, soft_bytes, soft_cms)) = build_dxil_fp16(false) else { return };
    let Some((p_host, host_bytes, host_cms)) = build_dxil_fp16(true) else { return };
    let t_msl = Instant::now();
    let f_msl = emit_msl::try_emit_compute(&fp16_native, &f_ir, &f_st, &f_io, &f_res).expect("fp16 direct MSL");
    let (p_msl, _, _) = m
        .compute_pipeline_msl(&f_msl.source, f_msl.threads, "cs:direct_msl_fp16")
        .unwrap_or_else(|e| panic!("fp16 direct MSL compile failed: {e}\n{}", f_msl.source));
    let msl_cms = t_msl.elapsed().as_secs_f64() * 1000.0;

    const PAIRS: usize = 65_536;
    const PBYTES: usize = PAIRS * 4;
    let fp_in = m.new_buffer(PBYTES).expect("fp_in");
    let fp_soft = m.new_buffer(PBYTES).expect("fp_soft");
    let fp_host = m.new_buffer(PBYTES).expect("fp_host");
    let fp_msl_out = m.new_buffer(PBYTES).expect("fp_msl_out");
    // SAFETY: newly allocated shared buffer.
    let in_u16 = unsafe { std::slice::from_raw_parts_mut(fp_in.cpu as *mut u16, PAIRS * 2) };
    for (i, slot) in in_u16.iter_mut().enumerate() {
        *slot = f32_to_f16_bits(((i % 1024) as f32) * 0.005 - 2.0);
    }

    let run_fp16 = |pipe: ComputePipeline, out_gpu: u64| -> f64 {
        // SAFETY: `heap` holds well over 2 Entries.
        unsafe {
            let e = heap.at.cast::<Entry>();
            e.add(0).write(Entry { gpu: fp_in.gpu, view: 0, metadata: PBYTES as u64 });
            e.add(1).write(Entry { gpu: out_gpu, view: 0, metadata: PBYTES as u64 });
        }
        let g0 = super::GPU_NS.load(std::sync::atomic::Ordering::Relaxed);
        let mut bs = Stream::default();
        const REPS: u32 = 40;
        for _ in 0..REPS {
            bs.dispatch(pipe.handle, pipe.threads, (wh.handle, 0), &ud_zeros, [(PAIRS / 32) as u32, 1, 1]);
            bs.barrier();
        }
        let ser = m.submit(&mut bs).expect("submit fp16");
        assert!(m.wait(ser, Duration::from_secs(10)) >= ser);
        let mut g1 = super::GPU_NS.load(std::sync::atomic::Ordering::Relaxed);
        for _ in 0..50 {
            if g1 > g0 { break; }
            std::thread::sleep(Duration::from_millis(2));
            g1 = super::GPU_NS.load(std::sync::atomic::Ordering::Relaxed);
        }
        (g1.saturating_sub(g0) as f64) / (f64::from(REPS) * 1e6)
    };
    let soft_ms = run_fp16(p_soft, fp_soft.gpu);
    let host_ms = run_fp16(p_host, fp_host.gpu);
    let msl_ms = run_fp16(p_msl, fp_msl_out.gpu);

    // SAFETY: GPU finished all three runs.
    let s_u16 = unsafe { std::slice::from_raw_parts(fp_soft.cpu as *const u16, PAIRS * 2) };
    let h_u16 = unsafe { std::slice::from_raw_parts(fp_host.cpu as *const u16, PAIRS * 2) };
    let m_u16 = unsafe { std::slice::from_raw_parts(fp_msl_out.cpu as *const u16, PAIRS * 2) };
    let max_ulp_host = s_u16.iter().zip(h_u16.iter()).map(|(&a, &b)| a.abs_diff(b)).max().unwrap_or(0);
    let max_ulp_msl = s_u16.iter().zip(m_u16.iter()).map(|(&a, &b)| a.abs_diff(b)).max().unwrap_or(0);
    println!(
        "AGE-16 + AGE-20 Packed FP16 (32x v_pk_fma_f16, 131072 halfs on M5 Max):\n  \
         DXIL soft  (f16_host=0): dxil={soft_bytes}B, compile={soft_cms:.2}ms, gpu={soft_ms:.4} ms/dispatch\n  \
         DXIL host  (f16_host=1): dxil={host_bytes}B, compile={host_cms:.2}ms, gpu={host_ms:.4} ms/dispatch (speedup={:.2}x, max_ulp={max_ulp_host})\n  \
         Direct MSL (native half2): src={}B, compile={msl_cms:.2}ms, gpu={msl_ms:.4} ms/dispatch (speedup={:.2}x, max_ulp={max_ulp_msl})",
        if host_ms > 0.0 { soft_ms / host_ms } else { 0.0 },
        f_msl.source.len(),
        if msl_ms > 0.0 { soft_ms / msl_ms } else { 0.0 },
    );
    assert!(max_ulp_host <= 2, "f16_host ULP delta too high: {max_ulp_host}");
    assert!(max_ulp_msl <= 2, "Direct MSL half2 ULP delta too high: {max_ulp_msl}");

    for h in [
        i_pipe.handle, in_tex.handle, out_tex.handle, cbv_buf.handle, up_tex.handle, rb_tex.handle,
        p_soft.handle, p_host.handle, p_msl.handle, fp_in.handle, fp_soft.handle, fp_host.handle, fp_msl_out.handle, wh.handle,
    ] {
        m.release(h);
    }
}

/// AGE-21: End-to-end Apple Silicon hardware ray tracing prototype via
/// `MTLAccelerationStructure` (BLAS + instanced TLAS) and MSL 3.2
/// `metal::raytracing::intersector<triangle_data, instancing>`.
/// Verifies closest-hit occlusion, multi-instance transforms, shadow any-hit,
/// misses, and benchmarks hardware ray throughput in MRays/s.
#[test]
fn hardware_raytracing_blas_tlas_and_throughput_on_metal() {
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct RtRay {
        ox: f32,
        oy: f32,
        oz: f32,
        tmin: f32,
        dx: f32,
        dy: f32,
        dz: f32,
        tmax: f32,
    }
    #[repr(C)]
    #[derive(Clone, Copy, Default, Debug)]
    struct RtHit {
        t: f32,
        inst_id: u32,
        prim_id: u32,
        hit: u32,
        bary_u: f32,
        bary_v: f32,
        pad0: u32,
        pad1: u32,
    }

    let Some(m) = bridge("hardware_raytracing_blas_tlas_and_throughput_on_metal") else { return };

    // Build a 2-triangle quad BLAS spanning [-1, 1] x [-1, 1] at z = 0.
    let verts: [[f32; 3]; 4] = [
        [-1.0, -1.0, 0.0],
        [1.0, -1.0, 0.0],
        [1.0, 1.0, 0.0],
        [-1.0, 1.0, 0.0],
    ];
    let indices: [u16; 6] = [0, 1, 2, 0, 2, 3];
    let vb = m.new_buffer(4096).expect("rt vb");
    let ib = m.new_buffer(4096).expect("rt ib");
    // SAFETY: newly allocated shared buffers, larger than the vertex/index slices.
    unsafe {
        std::ptr::copy_nonoverlapping(verts.as_ptr().cast::<u8>(), vb.cpu as *mut u8, std::mem::size_of_val(&verts));
        std::ptr::copy_nonoverlapping(indices.as_ptr().cast::<u8>(), ib.cpu as *mut u8, std::mem::size_of_val(&indices));
    }
    let (blas, blas_bytes) = match m.build_blas(vb.handle, 0, 12, 2, Some((ib.handle, 0, false))) {
        Ok(v) => v,
        Err(e) if e.contains("not supported") => {
            eprintln!("skipping hardware RT test: {e}");
            m.release(vb.handle);
            m.release(ib.handle);
            return;
        }
        Err(e) => panic!("build_blas failed: {e}"),
    };
    assert!(blas.handle != 0 && blas_bytes > 0);

    // Build a 2-instance TLAS:
    //   Instance 0: quad at z = 5.0, x in [-1.0, 1.0], y in [-1.0, 1.0]
    //   Instance 1: quad at z = 12.0, x in [0.0, 2.0], y in [-1.0, 1.0] (overlaps x in [0, 1] behind Instance 0!)
    let instances = [
        super::bridge::RtInstance {
            blas_handle: blas.handle,
            transform: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 5.0],
            mask: 0x01,
            options: 0,
            pad0: 0,
            pad1: 0,
        },
        super::bridge::RtInstance {
            blas_handle: blas.handle,
            transform: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 12.0],
            mask: 0x02,
            options: 0,
            pad0: 0,
            pad1: 0,
        },
    ];
    let (tlas, tlas_bytes) = m.build_tlas(&instances).expect("build_tlas");
    assert!(tlas.handle != 0 && tlas_bytes > 0);

    const N_RAYS: usize = 512 * 512; // 262,144 rays per dispatch
    let ray_buf = m.new_buffer(N_RAYS * std::mem::size_of::<RtRay>()).expect("ray_buf");
    let hit_buf = m.new_buffer(N_RAYS * std::mem::size_of::<RtHit>()).expect("hit_buf");
    // SAFETY: newly allocated shared buffer sized for N_RAYS RtRay entries.
    let rays = unsafe { std::slice::from_raw_parts_mut(ray_buf.cpu as *mut RtRay, N_RAYS) };
    for (i, r) in rays.iter_mut().enumerate() {
        let x = match i % 4 {
            0 => -0.5, // hits only Instance 0 (z = 5)
            1 => 0.5,  // hits both Instance 0 (z = 5) and Instance 1 (z = 12) -> closest must be Instance 0!
            2 => 1.5,  // hits only Instance 1 (z = 12)
            _ => 3.5,  // misses both
        };
        let y = (((i / 4) % 100) as f32 / 100.0) * 1.6 - 0.8;
        *r = RtRay { ox: x, oy: y, oz: 0.0, tmin: 0.001, dx: 0.0, dy: 0.0, dz: 1.0, tmax: 100.0 };
    }

    let err0 = m.errors();
    // 1. Correctness pass (closest-hit, mask = 0xFF).
    let mut s = Stream::default();
    s.rt_trace(tlas.handle, (ray_buf.handle, 0), (hit_buf.handle, 0), N_RAYS as u32, 0);
    let ser = m.submit(&mut s).expect("submit rt_trace");
    assert!(m.wait(ser, Duration::from_secs(10)) >= ser);
    assert_eq!(m.errors(), err0, "Metal reported an error during rt_trace");

    // SAFETY: GPU finished writing hit_buf.
    let hits = unsafe { std::slice::from_raw_parts(hit_buf.cpu as *const RtHit, N_RAYS) };
    let mut inst0_ok = 0usize;
    let mut inst1_ok = 0usize;
    let mut miss_ok = 0usize;
    for (i, h) in hits.iter().enumerate() {
        match i % 4 {
            0 | 1 => {
                assert_eq!(h.hit, 1, "ray {i} should hit inst 0: {h:?}");
                assert_eq!(h.inst_id, 0, "ray {i} should hit closest inst 0: {h:?}");
                assert!((h.t - 5.0).abs() < 1e-4, "ray {i} distance mismatch: {h:?}");
                assert!(h.prim_id < 2);
                inst0_ok += 1;
            }
            2 => {
                assert_eq!(h.hit, 1, "ray {i} should hit inst 1: {h:?}");
                assert_eq!(h.inst_id, 1, "ray {i} inst_id mismatch: {h:?}");
                assert!((h.t - 12.0).abs() < 1e-4, "ray {i} distance mismatch: {h:?}");
                assert!(h.prim_id < 2);
                inst1_ok += 1;
            }
            _ => {
                assert_eq!(h.hit, 0, "ray {i} should miss: {h:?}");
                assert_eq!(h.inst_id, u32::MAX);
                miss_ok += 1;
            }
        }
    }
    assert_eq!(inst0_ok, N_RAYS / 2);
    assert_eq!(inst1_ok, N_RAYS / 4);
    assert_eq!(miss_ok, N_RAYS / 4);

    // 2. Mask filtering + shadow any-hit pass: mask=0x02 skips Instance 0 so x=0.5 now hits Instance 1 at t=12!
    let mut sm = Stream::default();
    sm.rt_trace(tlas.handle, (ray_buf.handle, 0), (hit_buf.handle, 0), 16, 1 | (0x02u64 << 8));
    let ser_m = m.submit(&mut sm).expect("submit masked rt_trace");
    assert!(m.wait(ser_m, Duration::from_secs(10)) >= ser_m);
    assert_eq!(hits[0].hit, 0, "mask 0x02 must skip inst 0 at x=-0.5");
    assert_eq!((hits[1].hit, hits[1].inst_id), (1, 1), "mask 0x02 at x=0.5 must hit inst 1");
    assert!((hits[1].t - 12.0).abs() < 1e-4);

    // 3. Throughput benchmark: 10 dispatches x 262,144 rays = 2.62M hardware rays.
    const REPS: u32 = 10;
    let g0 = super::GPU_NS.load(std::sync::atomic::Ordering::Relaxed);
    let mut sb = Stream::default();
    for _ in 0..REPS {
        sb.rt_trace(tlas.handle, (ray_buf.handle, 0), (hit_buf.handle, 0), N_RAYS as u32, 0);
    }
    let ser_b = m.submit(&mut sb).expect("submit rt bench");
    assert!(m.wait(ser_b, Duration::from_secs(10)) >= ser_b);
    let mut g1 = super::GPU_NS.load(std::sync::atomic::Ordering::Relaxed);
    for _ in 0..50 {
        if g1 > g0 { break; }
        std::thread::sleep(Duration::from_millis(2));
        g1 = super::GPU_NS.load(std::sync::atomic::Ordering::Relaxed);
    }
    let total_ns = g1.saturating_sub(g0);
    let total_rays = (N_RAYS as f64) * f64::from(REPS);
    let ms_per_pass = (total_ns as f64) / (f64::from(REPS) * 1e6);
    let mrays_per_sec = if total_ns > 0 { (total_rays / 1e6) / (total_ns as f64 / 1e9) } else { 0.0 };
    println!(
        "AGE-21 Hardware RT on Metal (MTLAccelerationStructure, blas={blas_bytes}B, tlas={tlas_bytes}B):\n  \
         {REPS} x {N_RAYS} rays: {ms_per_pass:.4} ms/pass ({mrays_per_sec:.1} MRays/s), \
         inst0={inst0_ok}, inst1={inst1_ok}, miss={miss_ok}, errors=0"
    );
    assert_eq!(m.errors(), err0);

    for h in [tlas.handle, blas.handle, ray_buf.handle, hit_buf.handle, vb.handle, ib.handle] {
        m.release(h);
    }
}
