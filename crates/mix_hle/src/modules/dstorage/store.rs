//! The decoded-result store (`MIX_DSTORAGE_STORE=<folder>`, off by
//! default; mac): the bytes a request with a file source wrote to its
//! destination, kept across runs, so that the same request again is one read
//! of the store and a copy, with no read of the title's archive and no
//! inflate or BCPack decode. Ported from larp's `dstorage::store` (GPL-3.0),
//! which keeps BCPack requests only; here every request from a file is kept
//! (`MIX_DSTORAGE_STORE_KINDS=bcpack` keeps larp's choice), because on a
//! Mac the archive's reads from an external drive through Wine are the slow
//! part (12.9 ms a request, 6 December), and the store sits on the internal
//! SSD.
//!
//! An entry is keyed by what decides its bytes: the file as the title
//! opened it (its path, size and modification time), the source offset and
//! size, the size between the zlib and BCPack stages (with both), the
//! options' decoding bits and the destination size. A request from a memory
//! source is never served, and one that failed is never stored.
//!
//! Two files in the folder: `data.bin`, records appended one after another
//! (magic, path length, key, path, bytes), and `index.bin`, one fixed record
//! per entry (key, where its data record starts, its lengths, the bytes'
//! CRC-32, the record's own CRC-32), written after the data record. Both
//! start with the store's identity (a magic, then a hash of the format, the
//! BCPack decoder's source and the inflater's version); another identity
//! empties both. At the start the index is read whole: a record whose CRC
//! fails or that points past the data is ignored, and a torn record at the
//! end and data no record names (a run killed while writing) are cut off. A
//! hit reads the record and checks its magic, key, path and CRC before it is
//! served; one that fails is dropped from the index and decoded again.
//!
//! Entries are written by one thread from a queue of at most 256 MiB; a
//! result that does not fit is not stored (counted). The store stops taking
//! entries at `MIX_DSTORAGE_STORE_GB` of data (16 by default). An optional
//! `MIX_DSTORAGE_STORE_FREE_MIB` reserve stops new writes while keeping hits.

use std::collections::{HashMap, VecDeque};
use std::fs::OpenOptions;
use std::os::windows::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::{Acquire, Relaxed, Release}};
use std::sync::{Condvar, Mutex, OnceLock, RwLock};

use super::{BCPACK, MEMORY_SOURCE, Request, ZLIB, stage_stats};

const MAGIC: &[u8; 16] = b"mixvi dstorage\0\0";
/// The layout of the two files and what a key means.
const FORMAT: u32 = 1;
/// Magic and identity.
const HEADER: u64 = 48;
const KEY: usize = 48;
/// Key, data offset, path length, length, CRC of the bytes, own CRC.
const INDEX_RECORD: usize = KEY + 8 + 4 + 4 + 4 + 4;
const RECORD_MAGIC: u32 = u32::from_le_bytes(*b"MDSR");
/// Magic, path length, key.
const RECORD_HEAD: usize = 4 + 4 + KEY;
/// Bytes waiting for the writer.
const QUEUE_BYTES: u64 = 256 << 20;
const DEFAULT_CAP_GB: u64 = 16;
/// Bound how much the writer can append before checking host free space again.
const DISK_SPACE_CHECK_BYTES: u64 = 16 << 20;

const FILE_SHARE_READ: u32 = 1;
const FILE_SHARE_WRITE: u32 = 2;

/// Not opened yet, being read, serving, or failed to open.
const OFF: u8 = 0;
const LOADING: u8 = 1;
const READY: u8 = 2;
const FAILED: u8 = 3;
static STATE: AtomicU8 = AtomicU8::new(OFF);
/// Cleared when a write fails: nothing more is stored.
static WRITING: AtomicBool = AtomicBool::new(true);
static FULL: AtomicBool = AtomicBool::new(false);
static PENDING: AtomicU64 = AtomicU64::new(0);

// Counts since the last report (the last two are the store's size).
static HITS: AtomicU64 = AtomicU64::new(0);
static HIT_BYTES: AtomicU64 = AtomicU64::new(0);
static MISSES: AtomicU64 = AtomicU64::new(0);
static BAD: AtomicU64 = AtomicU64::new(0);
static UNREADY: AtomicU64 = AtomicU64::new(0);
static STORED: AtomicU64 = AtomicU64::new(0);
static STORED_BYTES: AtomicU64 = AtomicU64::new(0);
static DUPLICATES: AtomicU64 = AtomicU64::new(0);
static DROPPED: AtomicU64 = AtomicU64::new(0);
static OVER_CAP: AtomicU64 = AtomicU64::new(0);
static ENTRIES: AtomicU64 = AtomicU64::new(0);
static DATA_END: AtomicU64 = AtomicU64::new(0);

struct Store {
    data: PathBuf,
    cap: u64,
    free_reserve: u64,
    /// By the hash of the key: where the entry's data record is.
    index: RwLock<HashMap<u64, Loc>>,
    queue: Mutex<VecDeque<Entry>>,
    wake: Condvar,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Loc {
    offset: u64,
    path_len: u32,
    len: u32,
    crc: u32,
}

impl Loc {
    fn record_len(&self) -> u64 {
        (RECORD_HEAD + self.path_len as usize + self.len as usize) as u64
    }
}

struct Entry {
    key: Key,
    path: Box<str>,
    bytes: Kept,
}

static STORE: OnceLock<Store> = OnceLock::new();

/// The folder `MIX_DSTORAGE_STORE` names, opened the first time a file
/// is: the store is read on a thread of its own and serves nothing until it
/// is.
pub(super) fn open_from_env() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        if let Some(dir) = std::env::var_os("MIX_DSTORAGE_STORE").filter(|d| !d.is_empty()) {
            open(PathBuf::from(dir));
        }
    });
}

/// Whether every request from a file is kept (the default) or BCPack
/// requests only, as larp keeps (`MIX_DSTORAGE_STORE_KINDS=bcpack`).
fn bcpack_only() -> bool {
    static ONLY: OnceLock<bool> = OnceLock::new();
    *ONLY.get_or_init(|| std::env::var("MIX_DSTORAGE_STORE_KINDS").is_ok_and(|v| v == "bcpack"))
}

/// Disables further writes and drops any queued entries under `store.queue`'s
/// lock so no racing producer can push an entry after the queue is cleared.
fn stop_writing_with(store: &Store, writing: &AtomicBool) {
    let mut queue = store.queue.lock().unwrap_or_else(|e| e.into_inner());
    writing.store(false, Release);
    queue.clear();
}

/// Marks store startup as failed, disables writes, and drains any entries
/// queued while `STATE == LOADING` so their decoded buffers are not leaked
/// for the rest of the process lifetime.
fn fail_open_with(store: &Store, state: &AtomicU8, writing: &AtomicBool) {
    state.store(FAILED, Release);
    stop_writing_with(store, writing);
}

/// Enqueues `entry` if writing is still enabled under `store.queue`'s lock.
/// Returns `false` (dropping `entry` immediately) once `stop_writing_with`
/// has disabled writes.
fn enqueue_entry(store: &Store, writing: &AtomicBool, entry: Entry) -> bool {
    let mut queue = store.queue.lock().unwrap_or_else(|e| e.into_inner());
    if !writing.load(Acquire) {
        return false;
    }
    queue.push_back(entry);
    drop(queue);
    store.wake.notify_one();
    true
}

fn open(dir: PathBuf) {
    let cap = std::env::var("MIX_DSTORAGE_STORE_GB")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(DEFAULT_CAP_GB)
        << 30;
    if let Err(error) = std::fs::create_dir_all(&dir) {
        tracing::warn!(dir = %dir.display(), %error, "dstorage store: the folder cannot be made; nothing is stored or served");
        STATE.store(FAILED, Relaxed);
        return;
    }
    let store = Store {
        data: dir.join("data.bin"),
        cap,
        free_reserve: std::env::var("MIX_DSTORAGE_STORE_FREE_MIB")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0)
            .saturating_mul(1 << 20),
        index: RwLock::new(HashMap::new()),
        queue: Mutex::new(VecDeque::new()),
        wake: Condvar::new(),
    };
    if STORE.set(store).is_err() {
        return;
    }
    STATE.store(LOADING, Relaxed);
    let started = std::thread::Builder::new()
        .name("dstorage store".into())
        .spawn(move || {
            mix_core::thread_qos::mark(mix_core::thread_qos::Role::Background);
            let Some(store) = STORE.get() else { return };
            match load(store, &dir) {
                Ok(files) => {
                    STATE.store(READY, Relaxed);
                    let _ = std::thread::Builder::new()
                        .name("dstorage store report".into())
                        .spawn(report_every_10_s);
                    write(store, files, &dir);
                }
                Err(error) => {
                    fail_open_with(store, &STATE, &WRITING);
                    tracing::warn!(dir = %dir.display(), %error, "dstorage store: cannot be opened; nothing is stored or served");
                }
            }
        });
    if started.is_err() {
        if let Some(store) = STORE.get() {
            fail_open_with(store, &STATE, &WRITING);
        } else {
            STATE.store(FAILED, Release);
            WRITING.store(false, Release);
        }
    }
}

/// The store's identity: its format and what fixes an entry's bytes (the
/// BCPack decoder's source, the inflater's version, which kinds are kept).
fn identity() -> [u8; 32] {
    let parts: [&[u8]; 4] = [
        &FORMAT.to_le_bytes(),
        include_bytes!("../../../../mix_formats/src/bcpack.rs"),
        b"miniz_oxide inflate, decompress_slice_iter_to_slice, zlib header",
        if bcpack_only() { b"bcpack" } else { b"every kind" },
    ];
    let mut id = [0u8; 32];
    for (i, part) in parts.iter().enumerate() {
        let h = fnv(part) ^ (part.len() as u64).rotate_left(17 * i as u32);
        for (j, b) in h.to_le_bytes().iter().enumerate() {
            id[(i * 8 + j) % 32] ^= b;
        }
    }
    id
}

/// The open data and index files and where each ends.
struct Files {
    data: std::fs::File,
    index: std::fs::File,
    data_end: u64,
    index_end: u64,
}

fn read_all_at(file: &std::fs::File, mut out: &mut [u8], mut at: u64) -> std::io::Result<()> {
    while !out.is_empty() {
        match file.seek_read(out, at)? {
            0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
            n => {
                out = &mut out[n..];
                at += n as u64;
            }
        }
    }
    Ok(())
}

fn write_all_at(file: &std::fs::File, mut bytes: &[u8], mut at: u64) -> std::io::Result<()> {
    while !bytes.is_empty() {
        match file.seek_write(bytes, at)? {
            0 => return Err(std::io::ErrorKind::WriteZero.into()),
            n => {
                bytes = &bytes[n..];
                at += n as u64;
            }
        }
    }
    Ok(())
}

/// Opens the two files (emptied if another identity made them) and reads
/// the index.
fn load(store: &Store, dir: &Path) -> std::io::Result<Files> {
    let open = |name: &str| {
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            // A second process does not write the same store.
            .share_mode(FILE_SHARE_READ)
            .open(dir.join(name))
    };
    let (data, index) = (open("data.bin")?, open("index.bin")?);
    let mut header = [0u8; HEADER as usize];
    header[..16].copy_from_slice(MAGIC);
    header[16..].copy_from_slice(&identity());
    let ours = |file: &std::fs::File| {
        let mut found = [0u8; HEADER as usize];
        read_all_at(file, &mut found, 0).is_ok() && found == header
    };
    let had = data.metadata()?.len();
    // A store that starts nearly full could take nothing new this run: the
    // places played next would be read from the archives again. It starts
    // over instead (there is no eviction of single entries).
    let full = had >= full_at(store.cap);
    let foreign = !(ours(&data) && ours(&index));
    if foreign || full {
        data.set_len(0)?;
        index.set_len(0)?;
        write_all_at(&data, &header, 0)?;
        write_all_at(&index, &header, 0)?;
        tracing::info!(
            dir = %dir.display(),
            emptied_mb = had >> 20,
            cap_gb = store.cap >> 30,
            "{}",
            if foreign {
                "dstorage store: new (another decoder, format or none before)"
            } else {
                "dstorage store: started over (95% of MIX_DSTORAGE_STORE_GB used at the start)"
            }
        );
        return Ok(Files {
            data,
            index,
            data_end: HEADER,
            index_end: HEADER,
        });
    }
    let data_len = data.metadata()?.len();
    let index_len = index.metadata()?.len();
    let whole = (index_len.saturating_sub(HEADER)) as usize / INDEX_RECORD;
    let mut records = vec![0u8; whole * INDEX_RECORD];
    read_all_at(&index, &mut records, HEADER)?;
    let mut map = HashMap::with_capacity(whole);
    let (mut data_end, mut bad) = (HEADER, 0u64);
    for record in records.as_chunks::<INDEX_RECORD>().0 {
        let word = |at: usize| u32::from_le_bytes(record[at..at + 4].try_into().unwrap_or_default());
        let own = word(INDEX_RECORD - 4);
        let loc = Loc {
            offset: u64::from_le_bytes(record[KEY..KEY + 8].try_into().unwrap_or_default()),
            path_len: word(KEY + 8),
            len: word(KEY + 12),
            crc: word(KEY + 16),
        };
        if crc32(&record[..INDEX_RECORD - 4]) != own
            || loc.offset < HEADER
            || loc.offset.saturating_add(loc.record_len()) > data_len
        {
            bad += 1;
            continue;
        }
        let key = Key(record[..KEY].try_into().unwrap_or([0; KEY]));
        // A later record of a key (one stored again after a bad read) wins.
        map.insert(key.hash(), loc);
        data_end = data_end.max(loc.offset + loc.record_len());
    }
    let index_end = HEADER + (whole * INDEX_RECORD) as u64;
    if index_len > index_end {
        index.set_len(index_end)?;
    }
    if data_len > data_end {
        data.set_len(data_end)?;
    }
    ENTRIES.store(map.len() as u64, Relaxed);
    DATA_END.store(data_end, Relaxed);
    tracing::info!(
        dir = %dir.display(),
        entries = map.len(),
        mb = data_end >> 20,
        cap_gb = store.cap >> 30,
        bad_records = bad,
        torn_index_bytes = index_len - index_end,
        unindexed_data_bytes = data_len - data_end,
        "dstorage store: read"
    );
    *store.index.write().unwrap_or_else(|e| e.into_inner()) = map;
    Ok(Files {
        data,
        index,
        data_end,
        index_end,
    })
}

/// The size at which a store found at the start begins again: 95% of `cap`.
fn full_at(cap: u64) -> u64 {
    cap / 20 * 19
}

fn allow_disk_write(dir: &Path, reserve: u64, remaining: &mut u64, bytes: u64) -> bool {
    if reserve == 0 {
        return true;
    }
    if *remaining < bytes {
        let free = super::super::storage::disk_free(dir);
        *remaining = free.saturating_sub(reserve).min(DISK_SPACE_CHECK_BYTES.max(bytes));
        if *remaining < bytes {
            tracing::info!(free_mib = free >> 20, reserve_mib = reserve >> 20,
                "dstorage store: free space reserve reached, serving existing entries");
            return false;
        }
    }
    *remaining -= bytes;
    true
}

/// The writer: appends each queued entry not already stored, data record
/// first, then its index record, then makes it visible.
fn write(store: &Store, mut files: Files, dir: &Path) {
    let mut disk_write_bytes = 0;
    loop {
        let entry = {
            let mut queue = store.queue.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                match queue.pop_front() {
                    Some(entry) => break entry,
                    None => queue = store.wake.wait(queue).unwrap_or_else(|e| e.into_inner()),
                }
            }
        };
        let hash = entry.key.hash();
        if store.index.read().unwrap_or_else(|e| e.into_inner()).contains_key(&hash) {
            DUPLICATES.fetch_add(1, Relaxed);
            continue;
        }
        let bytes = &entry.bytes.0;
        let loc = Loc {
            offset: files.data_end,
            path_len: entry.path.len() as u32,
            len: bytes.len() as u32,
            crc: crc32(bytes),
        };
        if files.data_end + loc.record_len() > store.cap {
            if !FULL.swap(true, Relaxed) {
                tracing::info!(
                    cap_gb = store.cap >> 30,
                    "dstorage store: full (MIX_DSTORAGE_STORE_GB); nothing more is stored"
                );
            }
            OVER_CAP.fetch_add(1, Relaxed);
            continue;
        }
        let append_bytes = loc.record_len() + INDEX_RECORD as u64;
        if !allow_disk_write(dir, store.free_reserve, &mut disk_write_bytes, append_bytes) {
            stop_writing_with(store, &WRITING);
            return;
        }
        let mut head = Vec::with_capacity(RECORD_HEAD + entry.path.len());
        head.extend_from_slice(&RECORD_MAGIC.to_le_bytes());
        head.extend_from_slice(&loc.path_len.to_le_bytes());
        head.extend_from_slice(&entry.key.0);
        head.extend_from_slice(entry.path.as_bytes());
        let mut record = Vec::with_capacity(INDEX_RECORD);
        record.extend_from_slice(&entry.key.0);
        record.extend_from_slice(&loc.offset.to_le_bytes());
        for word in [loc.path_len, loc.len, loc.crc] {
            record.extend_from_slice(&word.to_le_bytes());
        }
        record.extend_from_slice(&crc32(&record).to_le_bytes());
        let written = write_all_at(&files.data, &head, loc.offset)
            .and_then(|()| write_all_at(&files.data, bytes, loc.offset + head.len() as u64))
            .and_then(|()| write_all_at(&files.index, &record, files.index_end));
        if let Err(error) = written {
            tracing::warn!(%error, "dstorage store: a write failed; nothing more is stored in this run");
            stop_writing_with(store, &WRITING);
            return;
        }
        files.data_end += loc.record_len();
        files.index_end += INDEX_RECORD as u64;
        let entries = {
            let mut index = store.index.write().unwrap_or_else(|e| e.into_inner());
            index.insert(hash, loc);
            index.len()
        };
        STORED.fetch_add(1, Relaxed);
        STORED_BYTES.fetch_add(u64::from(loc.len), Relaxed);
        ENTRIES.store(entries as u64, Relaxed);
        DATA_END.store(files.data_end, Relaxed);
    }
}

/// A file the title opened, as the store tells it apart: its path as the
/// title gave it (lower case), its size and its modification time.
pub(super) struct FileId {
    path: Box<str>,
    path_hash: u64,
    size: u64,
    time: u64,
}

impl FileId {
    /// None while no store is configured.
    pub(super) fn of(path: &str, file: &std::fs::File) -> Option<FileId> {
        open_from_env();
        if matches!(STATE.load(Relaxed), OFF | FAILED) {
            return None;
        }
        let meta = file.metadata().ok()?;
        let path: Box<str> = path.to_lowercase().into();
        Some(FileId {
            path_hash: fnv(path.as_bytes()),
            path,
            size: meta.file_size(),
            time: meta.last_write_time(),
        })
    }
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

/// CRC-32 (IEEE 802.3, reflected), as zlib computes it.
const fn crc_tables() -> [[u32; 256]; 8] {
    let mut tables = [[0; 256]; 8];
    let mut byte = 0;
    while byte < 256 {
        let mut crc = byte as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 != 0 { 0xEDB8_8320 ^ (crc >> 1) } else { crc >> 1 };
            bit += 1;
        }
        tables[0][byte] = crc;
        byte += 1;
    }
    let mut table = 1;
    while table < 8 {
        let mut byte = 0;
        while byte < 256 {
            let crc = tables[table - 1][byte];
            tables[table][byte] = tables[0][(crc & 0xff) as usize] ^ (crc >> 8);
            byte += 1;
        }
        table += 1;
    }
    tables
}

static CRC_TABLES: [[u32; 256]; 8] = crc_tables();

fn crc32_tail(mut crc: u32, bytes: &[u8]) -> u32 {
    for &byte in bytes {
        crc = CRC_TABLES[0][((crc ^ u32::from(byte)) & 0xff) as usize] ^ (crc >> 8);
    }
    !crc
}

fn crc32_bulk(bytes: &[u8]) -> u32 {
    let (words, tail) = bytes.as_chunks::<8>();
    let mut crc = !0u32;
    for &word in words {
        let [a, b, c, d, e, f, g, h] = (u64::from_le_bytes(word) ^ u64::from(crc)).to_le_bytes();
        crc = CRC_TABLES[7][a as usize]
            ^ CRC_TABLES[6][b as usize]
            ^ CRC_TABLES[5][c as usize]
            ^ CRC_TABLES[4][d as usize]
            ^ CRC_TABLES[3][e as usize]
            ^ CRC_TABLES[2][f as usize]
            ^ CRC_TABLES[1][g as usize]
            ^ CRC_TABLES[0][h as usize];
    }
    crc32_tail(crc, tail)
}

fn crc32(bytes: &[u8]) -> u32 {
    static FAST: OnceLock<bool> = OnceLock::new();
    if *FAST.get_or_init(|| {
        let on = std::env::var_os("MIX_DSTORAGE_FAST_STORE_CRC").is_some_and(|value| value == "1");
        if on {
            tracing::info!("MIX_DSTORAGE_FAST_STORE_CRC=1: check decoded store records eight bytes at a time");
        }
        on
    }) {
        crc32_bulk(bytes)
    } else {
        crc32_tail(!0, bytes)
    }
}

/// What decides a request's bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Key([u8; KEY]);

impl Key {
    fn of(file: &FileId, request: &Request) -> Key {
        let mut key = [0u8; KEY];
        let decoding = request.options & (ZLIB | BCPACK);
        let both = decoding & ZLIB != 0 && decoding & BCPACK != 0;
        let intermediate = if both { request.intermediate_size } else { 0 };
        let words = [file.path_hash, file.size, file.time, request.offset];
        for (i, w) in words.iter().enumerate() {
            key[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
        }
        let small = [request.source_size, intermediate, request.destination_size, decoding as u32];
        for (i, w) in small.iter().enumerate() {
            key[32 + i * 4..36 + i * 4].copy_from_slice(&w.to_le_bytes());
        }
        Key(key)
    }

    fn hash(&self) -> u64 {
        fnv(&self.0)
    }
}

/// A request the store could serve or keep.
pub(super) struct Wanted<'a> {
    key: Key,
    file: &'a FileId,
}

/// The store's interest in a request: one from a file it can tell apart
/// (every kind, or BCPack only), while the store is open.
pub(super) fn wanted<'a>(request: &Request, file: Option<&'a FileId>) -> Option<Wanted<'a>> {
    let file = file?;
    if request.options & MEMORY_SOURCE != 0 {
        return None;
    }
    if bcpack_only() && request.options & BCPACK == 0 {
        return None;
    }
    match STATE.load(Relaxed) {
        LOADING | READY => {}
        _ => return None,
    }
    Some(Wanted {
        key: Key::of(file, request),
        file,
    })
}

/// A stored result read back: the data record, the bytes at its end.
pub(super) struct Stored {
    record: Vec<u8>,
    start: usize,
}

impl Stored {
    pub(super) fn bytes(&self) -> &[u8] {
        &self.record[self.start..]
    }
}

/// Why a stored result was not served: this thread has no handle on the
/// data file, or the record did not check (dropped from the index).
enum Unread {
    NoReader,
    Bad,
}

/// Bytes held for the writer; their room in its queue is given back when
/// they are dropped.
pub(super) struct Kept(Vec<u8>);

impl Drop for Kept {
    fn drop(&mut self) {
        PENDING.fetch_sub(self.0.len() as u64, Relaxed);
    }
}

impl Wanted<'_> {
    /// The stored result, checked, if there is one.
    pub(super) fn get(&self) -> Option<Stored> {
        if STATE.load(Relaxed) != READY {
            UNREADY.fetch_add(1, Relaxed);
            return None;
        }
        let store = STORE.get()?;
        let hash = self.key.hash();
        let Some(loc) = store.index.read().unwrap_or_else(|e| e.into_inner()).get(&hash).copied() else {
            MISSES.fetch_add(1, Relaxed);
            return None;
        };
        match self.read(store, loc) {
            Ok(stored) => {
                HITS.fetch_add(1, Relaxed);
                HIT_BYTES.fetch_add(u64::from(loc.len), Relaxed);
                Some(stored)
            }
            Err(Unread::NoReader) => {
                UNREADY.fetch_add(1, Relaxed);
                None
            }
            Err(Unread::Bad) => {
                BAD.fetch_add(1, Relaxed);
                let mut index = store.index.write().unwrap_or_else(|e| e.into_inner());
                if index.get(&hash) == Some(&loc) {
                    index.remove(&hash);
                }
                None
            }
        }
    }

    /// Reads and checks the record at `loc`, through this thread's own
    /// handle on the data file.
    fn read(&self, store: &Store, loc: Loc) -> Result<Stored, Unread> {
        thread_local! {
            static READER: std::cell::OnceCell<Option<std::fs::File>> = const { std::cell::OnceCell::new() };
        }
        let mut record = vec![0u8; loc.record_len() as usize];
        let read = READER.with(|reader| {
            let file = reader.get_or_init(|| {
                OpenOptions::new()
                    .read(true)
                    .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                    .open(&store.data)
                    .ok()
            });
            file.as_ref().map(|file| {
                stage_stats::time(stage_stats::STORE_READ, record.len(), || {
                    read_all_at(file, &mut record, loc.offset).is_ok()
                })
            })
        });
        let Some(read) = read else {
            return Err(Unread::NoReader);
        };
        let start = RECORD_HEAD + loc.path_len as usize;
        let ok = read
            && record[..4] == RECORD_MAGIC.to_le_bytes()
            && record[4..8] == loc.path_len.to_le_bytes()
            && record[8..RECORD_HEAD] == self.key.0
            && record[RECORD_HEAD..start] == *self.file.path.as_bytes()
            && stage_stats::time(stage_stats::STORE_CRC, loc.len as usize, || {
                crc32(&record[start..]) == loc.crc
            });
        if ok { Ok(Stored { record, start }) } else { Err(Unread::Bad) }
    }

    /// A copy of `bytes` for the writer, if its queue has room for them.
    pub(super) fn keep(&self, bytes: &[u8]) -> Option<Kept> {
        if !WRITING.load(Relaxed) || STATE.load(Relaxed) == FAILED {
            return None;
        }
        if FULL.load(Relaxed) {
            OVER_CAP.fetch_add(1, Relaxed);
            return None;
        }
        let n = bytes.len() as u64;
        if PENDING.fetch_add(n, Relaxed) + n > QUEUE_BYTES {
            PENDING.fetch_sub(n, Relaxed);
            DROPPED.fetch_add(1, Relaxed);
            return None;
        }
        Some(Kept(bytes.to_vec()))
    }

    /// Hands a request's bytes (its destination written) to the writer.
    pub(super) fn put(self, bytes: Kept) {
        let Some(store) = STORE.get() else { return };
        let entry = Entry {
            key: self.key,
            path: self.file.path.clone(),
            bytes,
        };
        let _ = enqueue_entry(store, &WRITING, entry);
    }
}

/// One line every 10 s while the store serves.
fn report_every_10_s() {
    loop {
        std::thread::sleep(std::time::Duration::from_secs(10));
        let take = |a: &AtomicU64| a.swap(0, Relaxed);
        let state = if FULL.load(Relaxed) {
            "full"
        } else if !WRITING.load(Relaxed) {
            "on, not writing"
        } else {
            "on"
        };
        let mb = |b: u64| b as f64 / 1e6;
        tracing::info!(
            state,
            served = take(&HITS),
            served_mb = format_args!("{:.1}", mb(take(&HIT_BYTES))),
            not_found = take(&MISSES),
            bad = take(&BAD),
            not_ready = take(&UNREADY),
            stored = take(&STORED),
            stored_mb = format_args!("{:.1}", mb(take(&STORED_BYTES))),
            already_stored = take(&DUPLICATES),
            queue_full = take(&DROPPED),
            over_cap = take(&OVER_CAP),
            entries = ENTRIES.load(Relaxed),
            store_gb = format_args!("{:.2}", DATA_END.load(Relaxed) as f64 / 1e9),
            "dstorage store (10 s)"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_matches_zlib() {
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn bulk_crc_agrees_with_bytewise_at_every_alignment_and_tail() {
        let bytes: Vec<u8> = (0..4104u32)
            .map(|index| (index.wrapping_mul(0x9e37_79b9) >> 8) as u8)
            .collect();
        for offset in 0..8 {
            for len in (0..80).chain([257, 4095, 4096]) {
                let slice = &bytes[offset..offset + len];
                assert_eq!(crc32_bulk(slice), crc32_tail(!0, slice));
            }
        }
    }

    #[test]
    fn the_disk_reserve_checks_again_after_the_write_budget_is_spent() {
        let dir = std::env::temp_dir();
        let mut remaining = 100;
        assert!(allow_disk_write(&dir, u64::MAX, &mut remaining, 100));
        assert_eq!(remaining, 0);
        assert!(!allow_disk_write(&dir, u64::MAX, &mut remaining, 1));
        assert!(allow_disk_write(&dir, 0, &mut remaining, 1));
    }

    #[test]
    fn keys_differ_by_offset_size_and_decoding() {
        let file = FileId {
            path: "a".into(),
            path_hash: fnv(b"a"),
            size: 10,
            time: 1,
        };
        let request = || Request {
            options: 0,
            destination: std::ptr::null_mut(),
            page_offset: 0,
            destination_size: 16,
            source: std::ptr::null(),
            offset: 0,
            source_size: 16,
            intermediate_size: 0,
            tag: 0,
            name: std::ptr::null(),
        };
        let mut r = request();
        let a = Key::of(&file, &r);
        r.offset += 1;
        let b = Key::of(&file, &r);
        r.offset -= 1;
        r.options |= ZLIB;
        let c = Key::of(&file, &r);
        assert!(a != b && a != c && b != c);
        assert!(a == Key::of(&file, &request()));
    }

    #[test]
    fn a_kept_request_reads_back_the_same_bytes_and_survives_a_reload() {
        let dir = std::env::temp_dir().join(format!("mixvi-store-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        open(dir.clone());
        let ready = std::time::Instant::now();
        while STATE.load(Relaxed) != READY {
            assert!(ready.elapsed().as_secs() < 10, "the store opens");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let file = FileId {
            path: "d:\\archive.rpf".into(),
            path_hash: fnv(b"d:\\archive.rpf"),
            size: 1 << 20,
            time: 7,
        };
        let request = Request {
            options: ZLIB,
            destination: std::ptr::null_mut(),
            page_offset: 0,
            destination_size: 300,
            source: std::ptr::null(),
            offset: 4096,
            source_size: 100,
            intermediate_size: 0,
            tag: 0,
            name: std::ptr::null(),
        };
        let wanted = wanted(&request, Some(&file)).expect("a file request is wanted");
        assert!(wanted.get().is_none(), "nothing stored yet");
        let bytes: Vec<u8> = (0..300u32).map(|i| (i * 7) as u8).collect();
        let kept = wanted.keep(&bytes).expect("room in the queue");
        wanted.put(kept);
        let wanted = super::wanted(&request, Some(&file)).expect("wanted");
        let stored = std::time::Instant::now();
        let back = loop {
            if let Some(back) = wanted.get() {
                break back;
            }
            assert!(stored.elapsed().as_secs() < 10, "the writer stores it");
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(back.bytes(), &bytes[..]);
        // Another offset is another entry.
        let mut other = request;
        other.offset += 1;
        assert!(super::wanted(&other, Some(&file)).expect("wanted").get().is_none());
        // The index on disk names the entry: a fresh read of the files finds it.
        let fresh = Store {
            data: dir.join("data.bin"),
            cap: 1 << 30,
            free_reserve: 0,
            index: RwLock::new(HashMap::new()),
            queue: Mutex::new(VecDeque::new()),
            wake: Condvar::new(),
        };
        // The writer holds the files open for writing; read them shared.
        let index = std::fs::read(dir.join("index.bin")).expect("index readable");
        // Other tests of this process may have stored entries meanwhile (the
        // store is the process's): whole records after the header.
        assert!(index.len() as u64 >= HEADER + INDEX_RECORD as u64);
        assert_eq!((index.len() as u64 - HEADER) % INDEX_RECORD as u64, 0);
        assert_eq!(&index[..16], MAGIC);
        drop(fresh);
    }

    #[test]
    fn a_store_nearly_full_at_the_start_begins_again_and_one_with_room_is_kept() {
        let dir = std::env::temp_dir().join(format!("mixvi-store-full-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("folder");
        let store = |cap: u64| Store {
            data: dir.join("data.bin"),
            cap,
            free_reserve: 0,
            index: RwLock::new(HashMap::new()),
            queue: Mutex::new(VecDeque::new()),
            wake: Condvar::new(),
        };
        // A new store: header only.
        let files = load(&store(1 << 20), &dir).expect("made");
        assert_eq!(files.data_end, HEADER);
        // Grow the data file past 95% of a 1 MiB cap with unindexed bytes.
        files.data.set_len(1 << 20).expect("grown");
        drop(files);
        let files = load(&store(1 << 20), &dir).expect("read");
        assert_eq!(files.data_end, HEADER, "started over");
        assert_eq!(files.data.metadata().expect("meta").len(), HEADER);
        // Under the mark the store is read and its unindexed tail cut off.
        files.data.set_len(4096).expect("grown");
        drop(files);
        let files = load(&store(1 << 20), &dir).expect("read");
        assert_eq!(files.data_end, HEADER);
        assert_eq!(full_at(20 << 30), 19 << 30);
        drop(files);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn test_store(name: &str) -> Store {
        let dir = std::env::temp_dir().join(format!("mixvi-store-{name}-{}", std::process::id()));
        Store {
            data: dir.join("data.bin"),
            cap: 64 << 20,
            free_reserve: 0,
            index: RwLock::new(HashMap::new()),
            queue: Mutex::new(VecDeque::new()),
            wake: Condvar::new(),
        }
    }

    fn make_test_entry(path: &str, offset: u64, bytes: Vec<u8>) -> Entry {
        let mut key = [0u8; KEY];
        key[..8].copy_from_slice(&offset.to_le_bytes());
        PENDING.fetch_add(bytes.len() as u64, Relaxed);
        Entry {
            key: Key(key),
            path: path.into(),
            bytes: Kept(bytes),
        }
    }

    #[test]
    fn failed_open_drains_queued_entries_and_rejects_late_puts() {
        let store = test_store("failed-open");
        let state = AtomicU8::new(LOADING);
        let writing = AtomicBool::new(true);

        for i in 0..3u64 {
            let entry = make_test_entry("stream.rpf", i * 0x1000, vec![0xAB; 4096]);
            assert!(enqueue_entry(&store, &writing, entry));
        }
        assert_eq!(store.queue.lock().unwrap().len(), 3);

        fail_open_with(&store, &state, &writing);
        assert_eq!(state.load(Acquire), FAILED);
        assert!(!writing.load(Acquire));
        assert!(store.queue.lock().unwrap().is_empty());

        let late = make_test_entry("stream.rpf", 0x9000, vec![0xCD; 8192]);
        assert!(!enqueue_entry(&store, &writing, late));
        assert!(store.queue.lock().unwrap().is_empty());
    }

    #[test]
    fn concurrent_enqueue_and_fail_open_never_leaves_orphaned_entries() {
        let store = test_store("failed-open-race");
        let state = AtomicU8::new(LOADING);
        let writing = AtomicBool::new(true);

        std::thread::scope(|s| {
            for t in 0..4u64 {
                let store = &store;
                let writing = &writing;
                s.spawn(move || {
                    for i in 0..64u64 {
                        let entry = make_test_entry("race.rpf", (t << 16) + i, vec![t as u8; 512]);
                        let _ = enqueue_entry(store, writing, entry);
                    }
                });
            }
            s.spawn(|| {
                std::thread::yield_now();
                fail_open_with(&store, &state, &writing);
            });
        });

        assert_eq!(state.load(Acquire), FAILED);
        assert!(!writing.load(Acquire));
        assert!(store.queue.lock().unwrap().is_empty());
    }
}
