//! mac: SSD-backed unscrambled (detiled) texture cache (`VICTORY_METAL_TEXCACHE`).
//!
//! Console textures arrive in RDNA2 tiled layouts; detiling them on the CPU on
//! every first sample or post-cull reload burns frame time. After a texture's
//! full mip chain is detiled, we write its linear subresources to a sharded
//! file under `VICTORY_METAL_TEXCACHE_DIR` (default `<VICTORY_METAL_CACHE>/texcache-v1`,
//! size cap `VICTORY_METAL_TEXCACHE_GB` default 8 GiB, LRU eviction).
//!
//! Subsequent copies whose cheap sample hash + layout fingerprint match open
//! the file via read-only file mapping (`CreateFileMappingW(PAGE_READONLY)` +
//! `MapViewOfFile(FILE_MAP_READ)` — clean file-backed pages macOS drops freely
//! under memory pressure) and copy linear mips straight into staging with zero
//! detiling. To guarantee stale data is never served if the title rewrote
//! bytes between sample points, small textures verify their full `blake3` hash
//! inline and larger ones verify lazily on a background worker thread, which
//! deletes any stale entry and triggers an immediate fresh CPU detile.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock, Weak};
use std::time::UNIX_EPOCH;

use victory_formats::texture::{Dimension, Layout};

use super::texture::MetalTexture;

const MAGIC: &[u8; 8] = b"VMTEX001";
const HEADER_BYTES: usize = 72;
const SUB_ENTRY_BYTES: usize = 24;
/// Minimum tiled texture byte size eligible for SSD caching (4 KiB).
const DEFAULT_MIN_BYTES: usize = 4096;
/// Textures at or below this size verify their full `blake3` hash inline on a
/// cache hit (~<5 us); larger ones verify lazily on the background worker.
const INLINE_VERIFY_BYTES: usize = 64 << 10;
/// Maximum queued payload bytes in flight to the background writer thread so
/// world-load bursts never balloon RAM.
const MAX_QUEUED_WRITE_BYTES: usize = 64 << 20;
const MAX_QUEUED_WRITE_JOBS: usize = 64;
const MAX_QUEUED_VERIFY_JOBS: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct CacheKey {
    pub(crate) layout_fp: u64,
    pub(crate) fast_hash: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Stats {
    pub(crate) hits: u64,
    pub(crate) misses: u64,
    pub(crate) writes: u64,
    pub(crate) evicts: u64,
    pub(crate) stale: u64,
    pub(crate) disk_bytes: u64,
    pub(crate) hit_bytes: u64,
}

/// One subresource record inside a `VMTEX001` file.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SubEntry {
    pub(crate) slice: u32,
    pub(crate) lmip: u32,
    pub(crate) row_bytes: u32,
    pub(crate) data_offset: u64,
    pub(crate) data_len: u64,
}

/// Linear subresource payload passed to the background writer thread.
pub(crate) struct WriteSub {
    pub(crate) slice: u32,
    pub(crate) lmip: u32,
    pub(crate) row_bytes: u32,
    /// Empty means an all-zero subresource (0 bytes on disk).
    pub(crate) linear: Vec<u8>,
}

/// Clean, read-only memory-mapped cache file (unmapped on drop).
pub(crate) struct MappedFile {
    at: windows_sys::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS,
    len: usize,
    _file: std::fs::File,
}

// SAFETY: read-only memory mapping whose lifetime is tied to `self`.
unsafe impl Send for MappedFile {}
// SAFETY: read-only memory mapping.
unsafe impl Sync for MappedFile {}

impl MappedFile {
    fn open(path: &Path) -> Option<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_READ, MapViewOfFile, PAGE_READONLY};
        let file = std::fs::File::open(path).ok()?;
        let len = usize::try_from(file.metadata().ok()?.len()).ok()?;
        if len < HEADER_BYTES {
            return None;
        }
        // SAFETY: `file` is open for reading; closing the mapping handle leaves
        // the mapped view valid until `UnmapViewOfFile`.
        let at = unsafe {
            let mapping = CreateFileMappingW(
                file.as_raw_handle(),
                std::ptr::null(),
                PAGE_READONLY,
                0,
                0,
                std::ptr::null(),
            );
            if mapping.is_null() {
                return None;
            }
            let at = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0);
            CloseHandle(mapping);
            at
        };
        (!at.Value.is_null()).then_some(Self { at, len, _file: file })
    }

    #[inline]
    pub(crate) fn as_slice(&self) -> &[u8] {
        // SAFETY: `self.at.Value` is a valid read-only view of `self.len` bytes.
        unsafe { std::slice::from_raw_parts(self.at.Value.cast::<u8>(), self.len) }
    }
}

impl Drop for MappedFile {
    fn drop(&mut self) {
        // SAFETY: `self.at` came from `MapViewOfFile`.
        unsafe {
            windows_sys::Win32::System::Memory::UnmapViewOfFile(self.at);
        }
    }
}

/// Parsed read-only mmap hit ready to copy directly into `StagingBatch`.
pub(crate) struct CacheHit {
    pub(crate) path: PathBuf,
    pub(crate) mapped: MappedFile,
    pub(crate) full_hash: [u8; 32],
    pub(crate) subs: Vec<SubEntry>,
}

impl CacheHit {
    pub(crate) fn find_sub(&self, slice: u32, lmip: u32) -> Option<SubEntry> {
        self.subs.iter().copied().find(|s| s.slice == slice && s.lmip == lmip)
    }

    pub(crate) fn sub_bytes(&self, sub: SubEntry) -> Option<&[u8]> {
        let start = usize::try_from(sub.data_offset).ok()?;
        let len = usize::try_from(sub.data_len).ok()?;
        let end = start.checked_add(len)?;
        self.mapped.as_slice().get(start..end)
    }
}

struct IndexEntry {
    path: PathBuf,
    size: u64,
    last_access: u64,
}

#[derive(Default)]
struct LruIndex {
    entries: HashMap<CacheKey, IndexEntry>,
    total_bytes: u64,
    access_seq: u64,
}

enum WriteJob {
    Ready {
        key: CacheKey,
        tiled: Vec<u8>,
        subs: Vec<WriteSub>,
        queued_bytes: usize,
    },
    Prewarm {
        layout: Layout,
        slices: u32,
        layout_fp: u64,
        fast_hash: u64,
        tiled: Vec<u8>,
        queued_bytes: usize,
    },
    #[cfg(test)]
    Sync(Arc<(Mutex<bool>, Condvar)>),
}

enum VerifyJob {
    Check {
        tex: Weak<MetalTexture>,
        key: CacheKey,
        path: PathBuf,
        memory: usize,
        len: usize,
        unmapped: BTreeSet<usize>,
        expected_full_hash: [u8; 32],
    },
    #[cfg(test)]
    Sync(Arc<(Mutex<bool>, Condvar)>),
}

pub(crate) struct TexCache {
    dir: PathBuf,
    max_bytes: u64,
    min_bytes: usize,
    index: RwLock<LruIndex>,
    write_q: Mutex<VecDeque<WriteJob>>,
    write_cv: Condvar,
    write_queued_bytes: AtomicUsize,
    verify_q: Mutex<VecDeque<VerifyJob>>,
    verify_cv: Condvar,
    tmp_seq: AtomicU64,
    hits: AtomicU64,
    misses: AtomicU64,
    writes: AtomicU64,
    evicts: AtomicU64,
    stale: AtomicU64,
    hit_bytes: AtomicU64,
}

/// Converts a POSIX macOS path (like `/Users/aero/...`) into a Wine Windows
/// path (`Z:\Users\aero\...`) while preserving paths that already carry a
/// Windows drive letter (`Z:\...`, `C:\...`).
pub(crate) fn to_win_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed.starts_with('/') {
        let mut s = String::with_capacity(trimmed.len() + 2);
        s.push_str("Z:");
        for ch in trimmed.chars() {
            s.push(if ch == '/' { '\\' } else { ch });
        }
        PathBuf::from(s)
    } else {
        PathBuf::from(trimmed.replace('/', "\\"))
    }
}

fn cache_dir_from_env() -> Option<PathBuf> {
    if std::env::var("VICTORY_METAL_TEXCACHE").ok().as_deref().is_some_and(|v| v.trim() == "0") {
        return None;
    }
    if let Ok(v) = std::env::var("VICTORY_METAL_TEXCACHE_DIR")
        && !v.trim().is_empty()
    {
        return Some(to_win_path(&v));
    }
    for base_var in ["VICTORY_METAL_CACHE", "VICTORY_CACHE_DIR"] {
        if let Ok(v) = std::env::var(base_var)
            && !v.trim().is_empty()
        {
            let mut p = to_win_path(&v);
            p.push("texcache-v1");
            return Some(p);
        }
    }
    None
}

fn max_bytes_from_env() -> u64 {
    match std::env::var("VICTORY_METAL_TEXCACHE_GB").ok().as_deref() {
        Some(v) => v.trim().parse::<u64>().unwrap_or(8) << 30,
        None => 8u64 << 30,
    }
}

impl TexCache {
    pub(crate) fn open_at(dir: PathBuf, max_bytes: u64, min_bytes: usize) -> Option<Arc<Self>> {
        if max_bytes == 0 {
            return None;
        }
        std::fs::create_dir_all(&dir).ok()?;
        let cache = Arc::new(Self {
            dir,
            max_bytes,
            min_bytes,
            index: RwLock::new(LruIndex::default()),
            write_q: Mutex::new(VecDeque::new()),
            write_cv: Condvar::new(),
            write_queued_bytes: AtomicUsize::new(0),
            verify_q: Mutex::new(VecDeque::new()),
            verify_cv: Condvar::new(),
            tmp_seq: AtomicU64::new(1),
            hits: AtomicU64::new(0),
            misses: AtomicU64::new(0),
            writes: AtomicU64::new(0),
            evicts: AtomicU64::new(0),
            stale: AtomicU64::new(0),
            hit_bytes: AtomicU64::new(0),
        });
        cache.scan_existing();
        cache.spawn_workers();
        Some(cache)
    }

    fn key_path(&self, key: CacheKey) -> PathBuf {
        let shard = format!("{:02x}", (key.fast_hash & 0xff) as u8);
        let file = format!("{:016x}_{:016x}.vmtex", key.layout_fp, key.fast_hash);
        self.dir.join(shard).join(file)
    }

    fn parse_filename(name: &str) -> Option<CacheKey> {
        let stem = name.strip_suffix(".vmtex")?;
        let (a, b) = stem.split_once('_')?;
        if a.len() != 16 || b.len() != 16 {
            return None;
        }
        Some(CacheKey {
            layout_fp: u64::from_str_radix(a, 16).ok()?,
            fast_hash: u64::from_str_radix(b, 16).ok()?,
        })
    }

    fn scan_existing(&self) {
        let mut found: Vec<(u64, CacheKey, PathBuf, u64)> = Vec::new();
        let Ok(shards) = std::fs::read_dir(&self.dir) else { return };
        for shard_entry in shards.flatten() {
            let shard_path = shard_entry.path();
            if !shard_path.is_dir() {
                continue;
            }
            let Ok(files) = std::fs::read_dir(&shard_path) else { continue };
            for file_entry in files.flatten() {
                let p = file_entry.path();
                let Some(name) = p.file_name().and_then(|n| n.to_str()) else { continue };
                if name.contains(".tmp.") {
                    let _ = std::fs::remove_file(&p);
                    continue;
                }
                let Some(key) = Self::parse_filename(name) else { continue };
                let Ok(meta) = file_entry.metadata() else { continue };
                if !meta.is_file() || meta.len() < HEADER_BYTES as u64 {
                    let _ = std::fs::remove_file(&p);
                    continue;
                }
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs());
                found.push((mtime, key, p, meta.len()));
            }
        }
        found.sort_unstable_by_key(|&(mtime, ..)| mtime);
        let mut idx = self.index.write().unwrap_or_else(|e| e.into_inner());
        for (_, key, path, size) in found {
            idx.access_seq += 1;
            let seq = idx.access_seq;
            idx.total_bytes = idx.total_bytes.saturating_add(size);
            idx.entries.insert(key, IndexEntry { path, size, last_access: seq });
        }
        self.evict_if_over_locked(&mut idx);
    }

    fn spawn_workers(self: &Arc<Self>) {
        let w = Arc::downgrade(self);
        let _ = std::thread::Builder::new().name("victory texcache writer".into()).spawn(move || {
            victory_core::thread_qos::mark(victory_core::thread_qos::Role::Background);
            loop {
                let job = {
                    let Some(c) = w.upgrade() else { return };
                    let mut q = c.write_q.lock().unwrap_or_else(|e| e.into_inner());
                    while q.is_empty() {
                        q = c.write_cv.wait(q).unwrap_or_else(|e| e.into_inner());
                    }
                    q.pop_front().unwrap()
                };
                let Some(c) = w.upgrade() else { return };
                match job {
                    WriteJob::Ready { key, tiled, subs, queued_bytes } => {
                        c.write_queued_bytes.fetch_sub(queued_bytes, Ordering::AcqRel);
                        let full_hash = *blake3::hash(&tiled).as_bytes();
                        c.write_entry_file(key, tiled.len(), full_hash, &subs);
                    }
                    WriteJob::Prewarm { layout, slices, layout_fp, fast_hash, tiled, queued_bytes } => {
                        c.write_queued_bytes.fetch_sub(queued_bytes, Ordering::AcqRel);
                        let key = CacheKey { layout_fp, fast_hash };
                        if c.contains(key) {
                            continue;
                        }
                        if let Some(subs) = detile_full_chain(&layout, slices, &tiled) {
                            let full_hash = *blake3::hash(&tiled).as_bytes();
                            c.write_entry_file(key, tiled.len(), full_hash, &subs);
                        }
                    }
                    #[cfg(test)]
                    WriteJob::Sync(pair) => {
                        let (lock, cv) = &*pair;
                        let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
                        *done = true;
                        cv.notify_all();
                    }
                }
            }
        });
        let v = Arc::downgrade(self);
        let _ = std::thread::Builder::new().name("victory texcache verify".into()).spawn(move || {
            victory_core::thread_qos::mark(victory_core::thread_qos::Role::Background);
            let mut buf = vec![0u8; 64 << 10];
            loop {
                let job = {
                    let Some(c) = v.upgrade() else { return };
                    let mut q = c.verify_q.lock().unwrap_or_else(|e| e.into_inner());
                    while q.is_empty() {
                        q = c.verify_cv.wait(q).unwrap_or_else(|e| e.into_inner());
                    }
                    q.pop_front().unwrap()
                };
                let Some(c) = v.upgrade() else { return };
                match job {
                    VerifyJob::Check { tex, key, path, memory, len, unmapped, expected_full_hash } => {
                        if let Some(actual) = full_hash_title_memory(memory, len, &unmapped, &mut buf)
                            && actual != expected_full_hash
                        {
                            c.remove_stale(key, &path);
                            if let Some(t) = tex.upgrade() {
                                super::texture::invalidate_stale_texcache(&t);
                            }
                        }
                    }
                    #[cfg(test)]
                    VerifyJob::Sync(pair) => {
                        let (lock, cv) = &*pair;
                        let mut done = lock.lock().unwrap_or_else(|e| e.into_inner());
                        *done = true;
                        cv.notify_all();
                    }
                }
            }
        });
    }

    fn contains(&self, key: CacheKey) -> bool {
        self.index.read().unwrap_or_else(|e| e.into_inner()).entries.contains_key(&key)
    }

    fn write_entry_file(&self, key: CacheKey, tiled_len: usize, full_hash: [u8; 32], subs: &[WriteSub]) {
        let path = self.key_path(key);
        if let Some(parent) = path.parent()
            && std::fs::create_dir_all(parent).is_err()
        {
            return;
        }
        let table_bytes = subs.len() * SUB_ENTRY_BYTES;
        let data_start = (HEADER_BYTES + table_bytes).next_multiple_of(16);
        let mut cur_off = data_start;
        let mut entries = Vec::with_capacity(subs.len());
        for s in subs {
            if s.linear.is_empty() {
                entries.push(SubEntry { slice: s.slice, lmip: s.lmip, row_bytes: s.row_bytes, data_offset: 0, data_len: 0 });
            } else {
                let Ok(len32) = u32::try_from(s.linear.len()) else { return };
                let off = cur_off;
                cur_off = (off + s.linear.len()).next_multiple_of(16);
                entries.push(SubEntry {
                    slice: s.slice,
                    lmip: s.lmip,
                    row_bytes: s.row_bytes,
                    data_offset: off as u64,
                    data_len: u64::from(len32),
                });
            }
        }
        let final_size = cur_off as u64;
        if final_size > self.max_bytes {
            return;
        }
        let seq = self.tmp_seq.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_extension(format!("tmp.{}.{seq}", std::process::id()));
        let write_ok = (|| -> std::io::Result<()> {
            let mut f = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
            let mut hdr = [0u8; HEADER_BYTES];
            hdr[0..8].copy_from_slice(MAGIC);
            hdr[8..16].copy_from_slice(&key.layout_fp.to_le_bytes());
            hdr[16..24].copy_from_slice(&key.fast_hash.to_le_bytes());
            hdr[24..32].copy_from_slice(&(tiled_len as u64).to_le_bytes());
            hdr[32..64].copy_from_slice(&full_hash);
            hdr[64..68].copy_from_slice(&(entries.len() as u32).to_le_bytes());
            hdr[68..72].copy_from_slice(&0u32.to_le_bytes());
            f.write_all(&hdr)?;
            for e in &entries {
                let mut rec = [0u8; SUB_ENTRY_BYTES];
                rec[0..4].copy_from_slice(&e.slice.to_le_bytes());
                rec[4..8].copy_from_slice(&e.lmip.to_le_bytes());
                rec[8..12].copy_from_slice(&e.row_bytes.to_le_bytes());
                rec[12..16].copy_from_slice(&(e.data_len as u32).to_le_bytes());
                rec[16..24].copy_from_slice(&e.data_offset.to_le_bytes());
                f.write_all(&rec)?;
            }
            let pad_hdr = data_start - (HEADER_BYTES + table_bytes);
            if pad_hdr != 0 {
                f.write_all(&[0u8; 16][..pad_hdr])?;
            }
            let zeros = [0u8; 16];
            for s in subs {
                if !s.linear.is_empty() {
                    f.write_all(&s.linear)?;
                    let rem = s.linear.len() & 15;
                    if rem != 0 {
                        f.write_all(&zeros[..16 - rem])?;
                    }
                }
            }
            f.flush()?;
            Ok(())
        })();
        if write_ok.is_err() {
            let _ = std::fs::remove_file(&tmp);
            return;
        }
        // On Windows/Wine `rename` can fail if the target already exists;
        // remove existing target first when overwriting, else keep existing.
        if std::fs::rename(&tmp, &path).is_err() {
            let _ = std::fs::remove_file(&path);
            if std::fs::rename(&tmp, &path).is_err() {
                let _ = std::fs::remove_file(&tmp);
                return;
            }
        }
        self.writes.fetch_add(1, Ordering::Relaxed);
        let mut idx = self.index.write().unwrap_or_else(|e| e.into_inner());
        idx.access_seq += 1;
        let seq = idx.access_seq;
        if let Some(prev) = idx.entries.insert(key, IndexEntry { path, size: final_size, last_access: seq }) {
            idx.total_bytes = idx.total_bytes.saturating_sub(prev.size);
        }
        idx.total_bytes = idx.total_bytes.saturating_add(final_size);
        self.evict_if_over_locked(&mut idx);
    }

    fn evict_if_over_locked(&self, idx: &mut LruIndex) {
        if idx.total_bytes <= self.max_bytes {
            return;
        }
        let goal = self.max_bytes * 9 / 10;
        let mut victims: Vec<(u64, CacheKey)> = idx.entries.iter().map(|(&k, e)| (e.last_access, k)).collect();
        victims.sort_unstable_by_key(|&(seq, _)| seq);
        let mut evicted = 0u64;
        for (_, k) in victims {
            if idx.total_bytes <= goal {
                break;
            }
            let Some(entry) = idx.entries.get(&k) else { continue };
            if (std::fs::remove_file(&entry.path).is_ok() || !entry.path.exists())
                && let Some(removed) = idx.entries.remove(&k)
            {
                idx.total_bytes = idx.total_bytes.saturating_sub(removed.size);
                evicted += 1;
            }
        }
        if evicted != 0 {
            self.evicts.fetch_add(evicted, Ordering::Relaxed);
        }
    }

    pub(crate) fn remove_stale(&self, key: CacheKey, path: &Path) {
        self.stale.fetch_add(1, Ordering::Relaxed);
        let _ = std::fs::remove_file(path);
        let mut idx = self.index.write().unwrap_or_else(|e| e.into_inner());
        if let Some(removed) = idx.entries.remove(&key) {
            idx.total_bytes = idx.total_bytes.saturating_sub(removed.size);
        }
    }

    pub(crate) fn lookup(&self, key: CacheKey, expected_tiled_len: usize) -> Option<CacheHit> {
        let path = {
            let mut idx = self.index.write().unwrap_or_else(|e| e.into_inner());
            idx.access_seq += 1;
            let seq = idx.access_seq;
            let entry = idx.entries.get_mut(&key)?;
            entry.last_access = seq;
            entry.path.clone()
        };
        let mapped = MappedFile::open(&path)?;
        let raw = mapped.as_slice();
        if raw.len() < HEADER_BYTES || &raw[0..8] != MAGIC {
            return None;
        }
        let layout_fp = u64::from_le_bytes(raw[8..16].try_into().ok()?);
        let fast_hash = u64::from_le_bytes(raw[16..24].try_into().ok()?);
        let tiled_len = usize::try_from(u64::from_le_bytes(raw[24..32].try_into().ok()?)).ok()?;
        if layout_fp != key.layout_fp || fast_hash != key.fast_hash || tiled_len != expected_tiled_len {
            return None;
        }
        let mut full_hash = [0u8; 32];
        full_hash.copy_from_slice(&raw[32..64]);
        let sub_count = u32::from_le_bytes(raw[64..68].try_into().ok()?) as usize;
        let table_end = HEADER_BYTES.checked_add(sub_count.checked_mul(SUB_ENTRY_BYTES)?)?;
        if table_end > raw.len() {
            return None;
        }
        let mut subs = Vec::with_capacity(sub_count);
        for i in 0..sub_count {
            let off = HEADER_BYTES + i * SUB_ENTRY_BYTES;
            let slice = u32::from_le_bytes(raw[off..off + 4].try_into().ok()?);
            let lmip = u32::from_le_bytes(raw[off + 4..off + 8].try_into().ok()?);
            let row_bytes = u32::from_le_bytes(raw[off + 8..off + 12].try_into().ok()?);
            let data_len = u64::from(u32::from_le_bytes(raw[off + 12..off + 16].try_into().ok()?));
            let data_offset = u64::from_le_bytes(raw[off + 16..off + 24].try_into().ok()?);
            if data_len != 0 {
                let end = usize::try_from(data_offset).ok()?.checked_add(usize::try_from(data_len).ok()?)?;
                if end > raw.len() {
                    return None;
                }
            }
            subs.push(SubEntry { slice, lmip, row_bytes, data_offset, data_len });
        }
        Some(CacheHit { path, mapped, full_hash, subs })
    }

    pub(crate) fn note_hit(&self, linear_bytes: u64) {
        self.hits.fetch_add(1, Ordering::Relaxed);
        self.hit_bytes.fetch_add(linear_bytes, Ordering::Relaxed);
    }

    pub(crate) fn note_miss(&self) {
        self.misses.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn min_bytes(&self) -> usize {
        self.min_bytes
    }

    pub(crate) fn can_queue(&self, bytes: usize) -> bool {
        bytes > 0
            && (bytes as u64) <= self.max_bytes
            && self.write_queued_bytes.load(Ordering::Acquire).saturating_add(bytes) <= MAX_QUEUED_WRITE_BYTES
    }

    pub(crate) fn enqueue_write(&self, key: CacheKey, tiled: Vec<u8>, subs: Vec<WriteSub>) {
        let linear_total: usize = subs.iter().map(|s| s.linear.len()).sum();
        let queued_bytes = tiled.len().saturating_add(linear_total);
        if queued_bytes == 0 || queued_bytes as u64 > self.max_bytes {
            return;
        }
        let prev = self.write_queued_bytes.fetch_add(queued_bytes, Ordering::AcqRel);
        if prev.saturating_add(queued_bytes) > MAX_QUEUED_WRITE_BYTES {
            self.write_queued_bytes.fetch_sub(queued_bytes, Ordering::AcqRel);
            return;
        }
        let mut q = self.write_q.lock().unwrap_or_else(|e| e.into_inner());
        if q.len() >= MAX_QUEUED_WRITE_JOBS {
            self.write_queued_bytes.fetch_sub(queued_bytes, Ordering::AcqRel);
            return;
        }
        q.push_back(WriteJob::Ready { key, tiled, subs, queued_bytes });
        self.write_cv.notify_one();
    }

    pub(crate) fn enqueue_prewarm(&self, layout: Layout, slices: u32, layout_fp: u64, fast_hash: u64, tiled: Vec<u8>) {
        let key = CacheKey { layout_fp, fast_hash };
        if self.contains(key) {
            return;
        }
        let queued_bytes = tiled.len();
        if queued_bytes == 0 || queued_bytes as u64 > self.max_bytes {
            return;
        }
        let prev = self.write_queued_bytes.fetch_add(queued_bytes, Ordering::AcqRel);
        if prev.saturating_add(queued_bytes) > MAX_QUEUED_WRITE_BYTES {
            self.write_queued_bytes.fetch_sub(queued_bytes, Ordering::AcqRel);
            return;
        }
        let mut q = self.write_q.lock().unwrap_or_else(|e| e.into_inner());
        if q.len() >= MAX_QUEUED_WRITE_JOBS {
            self.write_queued_bytes.fetch_sub(queued_bytes, Ordering::AcqRel);
            return;
        }
        q.push_back(WriteJob::Prewarm { layout, slices, layout_fp, fast_hash, tiled, queued_bytes });
        self.write_cv.notify_one();
    }

    // The job's fields, as the queue's other jobs take theirs.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn enqueue_verify(
        &self,
        tex: Weak<MetalTexture>,
        key: CacheKey,
        path: PathBuf,
        memory: usize,
        len: usize,
        unmapped: BTreeSet<usize>,
        expected_full_hash: [u8; 32],
    ) {
        let mut q = self.verify_q.lock().unwrap_or_else(|e| e.into_inner());
        if q.len() >= MAX_QUEUED_VERIFY_JOBS {
            return;
        }
        q.push_back(VerifyJob::Check { tex, key, path, memory, len, unmapped, expected_full_hash });
        self.verify_cv.notify_one();
    }

    pub(crate) fn stats(&self) -> Stats {
        let disk_bytes = self.index.read().unwrap_or_else(|e| e.into_inner()).total_bytes;
        Stats {
            hits: self.hits.load(Ordering::Relaxed),
            misses: self.misses.load(Ordering::Relaxed),
            writes: self.writes.load(Ordering::Relaxed),
            evicts: self.evicts.load(Ordering::Relaxed),
            stale: self.stale.load(Ordering::Relaxed),
            disk_bytes,
            hit_bytes: self.hit_bytes.load(Ordering::Relaxed),
        }
    }

    #[cfg(test)]
    pub(crate) fn flush_workers(&self) {
        let wp = Arc::new((Mutex::new(false), Condvar::new()));
        {
            let mut q = self.write_q.lock().unwrap_or_else(|e| e.into_inner());
            q.push_back(WriteJob::Sync(wp.clone()));
            self.write_cv.notify_one();
        }
        let (wl, wcv) = &*wp;
        let mut wdone = wl.lock().unwrap_or_else(|e| e.into_inner());
        while !*wdone {
            wdone = wcv.wait(wdone).unwrap_or_else(|e| e.into_inner());
        }
        let vp = Arc::new((Mutex::new(false), Condvar::new()));
        {
            let mut q = self.verify_q.lock().unwrap_or_else(|e| e.into_inner());
            q.push_back(VerifyJob::Sync(vp.clone()));
            self.verify_cv.notify_one();
        }
        let (vl, vcv) = &*vp;
        let mut vdone = vl.lock().unwrap_or_else(|e| e.into_inner());
        while !*vdone {
            vdone = vcv.wait(vdone).unwrap_or_else(|e| e.into_inner());
        }
    }
}

/// Global SSD texture cache instance (lazily initialized from env vars).
static GLOBAL: OnceLock<Option<Arc<TexCache>>> = OnceLock::new();
#[cfg(test)]
static TEST_OVERRIDE: RwLock<Option<Arc<TexCache>>> = RwLock::new(None);

pub(crate) fn get() -> Option<Arc<TexCache>> {
    #[cfg(test)]
    if let Some(c) = TEST_OVERRIDE.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
        return Some(c.clone());
    }
    GLOBAL
        .get_or_init(|| {
            let dir = cache_dir_from_env()?;
            let max_bytes = max_bytes_from_env();
            let cache = TexCache::open_at(dir.clone(), max_bytes, DEFAULT_MIN_BYTES)?;
            let st = cache.stats();
            tracing::info!(
                dir = %dir.display(),
                cap_gib = max_bytes >> 30,
                existing_mib = st.disk_bytes >> 20,
                "metal texcache: SSD-backed unscrambled texture cache ready (VICTORY_METAL_TEXCACHE_DIR, VICTORY_METAL_TEXCACHE_GB)"
            );
            Some(cache)
        })
        .clone()
}

pub(crate) fn stats() -> Stats {
    get().map_or_else(Stats::default, |c| c.stats())
}

#[cfg(test)]
pub(crate) struct TestCacheGuard;

#[cfg(test)]
impl Drop for TestCacheGuard {
    fn drop(&mut self) {
        *TEST_OVERRIDE.write().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

#[cfg(test)]
pub(crate) fn install_test_cache(cache: Arc<TexCache>) -> TestCacheGuard {
    *TEST_OVERRIDE.write().unwrap_or_else(|e| e.into_inner()) = Some(cache);
    TestCacheGuard
}

/// Stable 64-bit fingerprint of a console texture's complete tiled layout
/// (independent of `first_mip` so low-detail and full copies share one entry).
pub(crate) fn layout_fingerprint(layout: &Layout, slices: u32) -> u64 {
    let mut h = blake3::Hasher::new();
    let d = &layout.desc;
    let dim_tag: u32 = match d.dimension {
        Dimension::Tex1d => 1,
        Dimension::Tex2d => 2,
        Dimension::Tex3d => 3,
    };
    h.update(&dim_tag.to_le_bytes());
    h.update(&d.width.to_le_bytes());
    h.update(&d.height.to_le_bytes());
    h.update(&d.depth.to_le_bytes());
    h.update(&d.mips.to_le_bytes());
    h.update(&d.element_bytes.to_le_bytes());
    h.update(&d.block.to_le_bytes());
    h.update(&d.samples.to_le_bytes());
    h.update(&d.swizzle.0.to_le_bytes());
    h.update(&slices.to_le_bytes());
    h.update(&layout.size.to_le_bytes());
    h.update(&layout.alignment.to_le_bytes());
    for m in &layout.mips {
        h.update(&m.width.to_le_bytes());
        h.update(&m.height.to_le_bytes());
        h.update(&m.depth.to_le_bytes());
        h.update(&m.pitch.to_le_bytes());
        h.update(&m.rows.to_le_bytes());
        h.update(&m.offset.to_le_bytes());
    }
    let out = h.finalize();
    u64::from_le_bytes(out.as_bytes()[0..8].try_into().unwrap())
}

/// Cheap sample-based hash (`<= 1 KiB` sampled across `[0..len)` at start, end,
/// and evenly strided interior offsets + `layout_fp` + `len`).
pub(crate) fn sample_hash_memory(layout_fp: u64, memory: usize, len: usize, unmapped: &BTreeSet<usize>) -> u64 {
    let mut h = blake3::Hasher::new();
    h.update(&layout_fp.to_le_bytes());
    h.update(&(len as u64).to_le_bytes());
    let mut chunk = [0u8; 64];
    let page = crate::watch::PAGE;
    let mut feed_at = |off: usize, n: usize| {
        let end = off + n;
        let a0 = memory + off;
        let b0 = memory + end;
        if !unmapped.is_empty() && unmapped.range(a0 / page..b0.div_ceil(page)).next().is_some() {
            let mut cur = a0;
            while cur < b0 {
                let next = ((cur / page) + 1).saturating_mul(page).min(b0);
                let dst = &mut chunk[cur - a0..next - a0];
                if unmapped.contains(&(cur / page)) {
                    dst.fill(0);
                } else {
                    crate::host::copy_mapped(dst.as_mut_ptr(), cur as *const u8, dst.len(), false);
                }
                cur = next;
            }
        } else {
            crate::host::copy_mapped(chunk[..n].as_mut_ptr(), a0 as *const u8, n, false);
        }
        h.update(&chunk[..n]);
    };
    if len <= 1024 {
        let mut pos = 0usize;
        while pos < len {
            let n = (len - pos).min(64);
            feed_at(pos, n);
            pos += n;
        }
    } else {
        const SAMPLES: usize = 16;
        let last_off = len - 64;
        for i in 0..SAMPLES {
            let off = if i == SAMPLES - 1 {
                last_off
            } else {
                (i * last_off / (SAMPLES - 1)) & !7
            };
            feed_at(off, 64);
        }
    }
    let out = h.finalize();
    u64::from_le_bytes(out.as_bytes()[0..8].try_into().unwrap())
}

/// Same sample hash computed over an already-copied tiled byte slice.
pub(crate) fn sample_hash_slice(layout_fp: u64, tiled: &[u8]) -> u64 {
    let len = tiled.len();
    let mut h = blake3::Hasher::new();
    h.update(&layout_fp.to_le_bytes());
    h.update(&(len as u64).to_le_bytes());
    if len <= 1024 {
        h.update(tiled);
    } else {
        const SAMPLES: usize = 16;
        let last_off = len - 64;
        for i in 0..SAMPLES {
            let off = if i == SAMPLES - 1 {
                last_off
            } else {
                (i * last_off / (SAMPLES - 1)) & !7
            };
            h.update(&tiled[off..off + 64]);
        }
    }
    let out = h.finalize();
    u64::from_le_bytes(out.as_bytes()[0..8].try_into().unwrap())
}

/// Computes the full `blake3` hash of title memory `[memory .. memory + len)`
/// safely via `crate::host::read_into` (returns `None` if memory was unmapped
/// mid-read so a freed title texture is never falsely flagged stale).
pub(crate) fn full_hash_title_memory(
    memory: usize,
    len: usize,
    unmapped: &BTreeSet<usize>,
    scratch: &mut [u8],
) -> Option<[u8; 32]> {
    let page = crate::watch::PAGE;
    let mut h = blake3::Hasher::new();
    let mut off = 0usize;
    while off < len {
        let a0 = memory + off;
        let next_page_end = ((a0 / page) + 1).saturating_mul(page);
        let step = (next_page_end - a0).min(len - off).min(scratch.len());
        if unmapped.contains(&(a0 / page)) {
            scratch[..step].fill(0);
            h.update(&scratch[..step]);
        } else {
            if !crate::host::read_into(a0 as *const u8, &mut scratch[..step]) {
                return None;
            }
            h.update(&scratch[..step]);
        }
        off += step;
    }
    Some(*h.finalize().as_bytes())
}

pub(crate) fn should_verify_inline(len: usize) -> bool {
    len <= INLINE_VERIFY_BYTES
}

/// Detiles the entire mip chain `0..layout.mips.len()` across `slices` off-thread
/// to pre-warm the SSD cache for future low-detail -> full upgrades.
fn detile_full_chain(layout: &Layout, slices: u32, tiled: &[u8]) -> Option<Vec<WriteSub>> {
    let lmips = layout.mips.len() as u32;
    let element = layout.desc.element_bytes;
    let mut subs = Vec::with_capacity((slices * lmips) as usize);
    for slice in 0..slices {
        for lmip in 0..lmips {
            let info = &layout.mips[lmip as usize];
            let row = info.width as usize * element as usize;
            let image = row * info.height as usize;
            let depth = layout.subresource_depth(lmip) as usize;
            let sub_bytes = image * depth;
            if sub_bytes == 0 {
                subs.push(WriteSub { slice, lmip, row_bytes: row as u32, linear: Vec::new() });
                continue;
            }
            let mut linear = vec![0u8; sub_bytes];
            layout.detile(tiled, lmip, slice, &mut linear, row, image).ok()?;
            let all_zero = linear.iter().all(|&b| b == 0);
            subs.push(WriteSub {
                slice,
                lmip,
                row_bytes: row as u32,
                linear: if all_zero { Vec::new() } else { linear },
            });
        }
    }
    Some(subs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posix_cache_paths_convert_to_wine_z_drive() {
        assert_eq!(
            to_win_path("/Users/aero/Library/Caches/victory-macos"),
            PathBuf::from(r"Z:\Users\aero\Library\Caches\victory-macos")
        );
        assert_eq!(
            to_win_path(r"Z:\Users\aero\texcache"),
            PathBuf::from(r"Z:\Users\aero\texcache")
        );
        assert_eq!(
            to_win_path("C:/temp/cache"),
            PathBuf::from(r"C:\temp\cache")
        );
    }
}
