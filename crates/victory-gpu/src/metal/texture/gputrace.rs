//! `VICTORY_METAL_TEXTURE_GPU_TRACE=1|2` (nothing without it): what happens
//! to the sampled copies the GPU writes, one line an event.
//!
//! The hunt (runs h8 and h11): with `VICTORY_METAL_TEXTURE_VIEWED_MIPS=1` a
//! character's composed textures came out blank in two runs of five, with
//! every counter clean. A composed texture has its content from the GPU
//! alone (a compression's or a composition's result copied into it), so a
//! copy object that is replaced, made again or uploaded over at the wrong
//! moment loses it for good, and nothing counts that.
//!
//! Traced: every address whose sampled (non-target) copy is a GPU copy's
//! source or destination or is otherwise GPU-written, from that moment on
//! (the copy's state then is in the first line); with `=2` also the textures
//! the material path prepares for character and prop draws (`material`).
//! Bounded: [`MAX_KEYS`] addresses, [`MAX_LINES`] lines an address and
//! [`MAX_VIEWS`] of them view lines.
//!
//! `VICTORY_METAL_TEXTURE_GPU_TRACE_FROM=<frame>`: nothing is traced before
//! that frame. Runs h23 and h24 spent every address in the first scene (a
//! material line a draw, 2,048 addresses by frame 2,500) and showed nothing
//! of the scene the fault was seen in; a material's texture is now said
//! once for each state it is found in.
//!
//! With the trace on the frame summary carries `tex_slot_audit`
//! (`descriptor::metal::audit_textures`): what the heaps' slots hold now,
//! whichever addresses are traced.
//!
//! One line: `metal gpu trace ev=<event> memory=<address> obj=<the copy
//! object's Metal handle> frame first_mip mips viewed tried gpu_written
//! live_slots w h format detail=<...>`. Two objects under one address differ
//! in `obj`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use super::MetalTexture;

const MAX_KEYS: usize = 8192;
const MAX_LINES: u32 = 160;
const MAX_VIEWS: u32 = 32;

fn level() -> u8 {
    static LEVEL: OnceLock<u8> = OnceLock::new();
    *LEVEL.get_or_init(|| {
        let level = match std::env::var("VICTORY_METAL_TEXTURE_GPU_TRACE").ok().as_deref().map(str::trim) {
            Some("2") => 2,
            Some(v) if !v.is_empty() && v != "0" => 1,
            _ => 0,
        };
        if level != 0 {
            tracing::info!(
                level,
                max_keys = MAX_KEYS,
                max_lines = MAX_LINES,
                "VICTORY_METAL_TEXTURE_GPU_TRACE: events of GPU-written sampled copies are logged (2: of material textures too)"
            );
        }
        level
    })
}

pub(crate) fn on() -> bool {
    level() != 0
}

/// Whether the material path's textures are traced too.
pub(crate) fn materials() -> bool {
    level() >= 2
}

/// The first frame traced (`VICTORY_METAL_TEXTURE_GPU_TRACE_FROM`, 0).
fn from_frame() -> u64 {
    static FROM: OnceLock<u64> = OnceLock::new();
    *FROM.get_or_init(|| {
        std::env::var("VICTORY_METAL_TEXTURE_GPU_TRACE_FROM").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0)
    })
}

/// What is said for one traced address: lines, view lines, and the state its
/// copy was in at its last state line.
type Said = (u32, u32, u64);

/// Lines and view lines said for each traced address, and the state its
/// copy was in at its last `material` line.
static KEYS: Mutex<Option<HashMap<usize, Said>>> = Mutex::new(None);
/// Whether any address is traced: what an untraced event asks first.
static ANY: AtomicBool = AtomicBool::new(false);

fn line(t: &MetalTexture, ev: &str, detail: std::fmt::Arguments) {
    tracing::info!(
        ev,
        memory = format_args!("{:#x}", t.memory),
        obj = format_args!("{:#x}", t.handle),
        frame = crate::frame::current(),
        first_mip = t.first_mip,
        mips = t.mips,
        viewed = t.min_viewed_mip.load(Ordering::Relaxed),
        tried = t.tried.load(Ordering::Relaxed),
        gpu_written = t.gpu_written.load(Ordering::Relaxed),
        live_slots = t.live_slots.load(Ordering::Relaxed),
        w = t.width,
        h = t.height,
        format = t.console_format,
        detail = %detail,
        "metal gpu trace"
    );
}

/// Whether a line may be said for `memory` (and counts it). `state`: for
/// a line said once a state (0: every time).
fn take(memory: usize, view: bool, add: bool, state: u64) -> bool {
    if crate::frame::current() < from_frame() {
        return false;
    }
    let mut keys = KEYS.lock().unwrap_or_else(|e| e.into_inner());
    let keys = keys.get_or_insert_with(HashMap::new);
    if add && !keys.contains_key(&memory) {
        if keys.len() >= MAX_KEYS {
            return false;
        }
        keys.insert(memory, (0, 0, 0));
        ANY.store(true, Ordering::Release);
    }
    let Some((lines, views, last)) = keys.get_mut(&memory) else { return false };
    if state != 0 {
        if *last == state {
            return false;
        }
        *last = state;
    }
    if *lines >= MAX_LINES || (view && *views >= MAX_VIEWS) {
        return false;
    }
    *lines += 1;
    *views += u32::from(view);
    true
}

/// An event that makes `t`'s address traced from now on (a GPU write, a GPU
/// copy's end, a material's texture).
pub(crate) fn mark(t: &MetalTexture, ev: &str, detail: std::fmt::Arguments) {
    if on() && !t.target && take(t.memory, false, true, 0) {
        line(t, ev, detail);
    }
}

/// [`mark`], said once for each state the copy at the address is found in
/// (the object, the mip it starts at, whether it was uploaded, whether the
/// GPU wrote it): for what every draw would say.
pub(crate) fn mark_state(t: &MetalTexture, ev: &str, detail: std::fmt::Arguments) {
    if !on() || t.target {
        return;
    }
    let state = t.handle << 8
        | u64::from(t.first_mip.min(31)) << 2
        | u64::from(t.tried.load(Ordering::Relaxed)) << 1
        | u64::from(t.gpu_written.load(Ordering::Relaxed));
    if take(t.memory, false, true, state | 1 << 63) {
        line(t, ev, detail);
    }
}

/// A line that is no copy's: a slot a draw's material names holds no
/// texture (said for the first of them).
pub(crate) fn slot_without_texture(kind: &str, shader: &str, index: u32, deferred: bool) {
    static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    if on() && crate::frame::current() >= from_frame() && SAID.fetch_add(1, Ordering::Relaxed) < 2000 {
        tracing::info!(
            ev = "material-no-texture",
            frame = crate::frame::current(),
            kind,
            shader,
            slot = index,
            deferred,
            "metal gpu trace"
        );
    }
}

/// An event of `t`, said if its address is traced.
pub(crate) fn ev(t: &MetalTexture, ev: &str, detail: std::fmt::Arguments) {
    if on() && ANY.load(Ordering::Acquire) && !t.target && take(t.memory, ev == "view", false, 0) {
        line(t, ev, detail);
    }
}

/// A short state of `t` for another copy's line (a GPU copy's other end).
pub(crate) fn state(t: &MetalTexture) -> String {
    format!(
        "{:#x}/obj{:#x} {}x{} fmt{} first{} mips{} viewed{} tried={} gpu={} target={} building={}",
        t.memory,
        t.handle,
        t.width,
        t.height,
        t.console_format,
        t.first_mip,
        t.mips,
        t.min_viewed_mip.load(Ordering::Relaxed),
        t.tried.load(Ordering::Relaxed),
        t.gpu_written.load(Ordering::Relaxed),
        t.target,
        super::viewedmips::in_works(t),
    )
}
