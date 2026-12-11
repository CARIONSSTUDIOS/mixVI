//! The console's DirectStorage (`XCRDAPI.dll`): a factory that opens files
//! and creates request queues and status arrays the title polls. Its
//! interfaces have grown since 2020 (new interface ids, new slots); the
//! slots here are the ones the title calls, read from its call
//! sites. Slots nobody has needed yet log their offset.
//!
//! Submitted requests of every queue run on one pool of workers, as the
//! console's hardware runs them: in parallel, started in queue order,
//! queues served by weighted round robin over their priorities (about 10x
//! per level, counted in bytes), with at most the staging buffer's worth of
//! compressed source in flight. Each request reads its source (a file or
//! memory), inflates zlib data and/or unpacks BCPack data, and writes the
//! destination (an address, or physical pages). Completion is what stays
//! in order: a status entry is written once every request enqueued before
//! it on its queue has finished, with the first failure (in queue order)
//! since the previous status entry, or success.
#![allow(non_snake_case)]
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::{c_char, c_void};
use std::os::windows::fs::FileExt;
use std::os::windows::io::FromRawHandle;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};

use mix_formats::bcpack::{self, Tables};

use super::xasync::{E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, E_PENDING};
use super::xgameruntime::{Guid, HRESULT, Methods, Object, S_OK, add_ref, missing, put, text};
use crate::{HleModule, hle_export};

mod read_cache;
mod store;
#[cfg(feature = "diagnostics")]
mod request_trace;

/// The factory interface the title asks for.
const FACTORY: Guid = Guid::new(
    0x6295_9d11,
    0xd45f,
    0x4884,
    [0xa0, 0xa3, 0xf7, 0x86, 0x2e, 0xa2, 0x43, 0xae],
);
/// `HRESULT_FROM_WIN32(ERROR_HANDLE_EOF)`: the source ends early.
const END_OF_FILE: HRESULT = 0x8007_0026_u32 as i32;
/// `HRESULT_FROM_WIN32(ERROR_INVALID_DATA)`: a bad compressed stream.
const INVALID_DATA: HRESULT = 0x8007_000D_u32 as i32;

type Out = *mut *mut c_void;

static FACTORY_OBJECT: Object = Object::new("dstorage factory", &FACTORY_VTABLE);

pub extern "system" fn DStorageGetFactory(iid: *const Guid, out: Out) -> HRESULT {
    // SAFETY: the title passes a GUID (null tolerated).
    match unsafe { iid.as_ref() } {
        Some(&iid) if iid == FACTORY => {
            put(out, std::ptr::from_ref(&FACTORY_OBJECT).cast_mut().cast())
        }
        iid => {
            tracing::warn!(iid = ?iid.map(Guid::to_string), "DStorageGetFactory: unknown interface");
            E_NOINTERFACE
        }
    }
}

/// One of our objects with state: the runtime's object header (method
/// table first), a reference count, then `T`.
#[repr(C)]
struct Instance<T> {
    base: Object,
    refs: AtomicU32,
    state: T,
}

impl<T> Instance<T> {
    fn create(base: Object, state: T) -> *mut c_void {
        Box::into_raw(Box::new(Instance {
            base,
            refs: AtomicU32::new(1),
            state,
        }))
        .cast()
    }
}

extern "system" fn add_ref_instance<T>(this: *const Instance<T>) -> u32 {
    // SAFETY: an instance we created and the title still holds.
    unsafe { &*this }.refs.fetch_add(1, Ordering::Relaxed) + 1
}

extern "system" fn release<T>(this: *mut Instance<T>) -> u32 {
    // SAFETY: as above.
    let left = unsafe { &*this }.refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if left == 0 {
        // SAFETY: the last reference; created by `Instance::create`.
        drop(unsafe { Box::from_raw(this) });
    }
    left
}

fn iid_text(iid: *const Guid) -> String {
    // SAFETY: the title passes a GUID (null tolerated).
    unsafe { iid.as_ref() }.map_or_else(|| "null".into(), Guid::to_string)
}

/// `HRESULT_FROM_WIN32` of a host error.
fn from_win32(error: &std::io::Error) -> HRESULT {
    error
        .raw_os_error()
        .map_or(E_INVALIDARG, |e| (0x8007_0000 | (e as u32 & 0xffff)) as i32)
}

// The factory.

type Factory = *const Object;

/// Opens `path` for reading; the file object owns the handle.
extern "system" fn open_file(_: Factory, path: *const u16, iid: *const Guid, out: Out) -> HRESULT {
    const GENERIC_READ: u32 = 0x8000_0000;
    const FILE_SHARE_READ: u32 = 1;
    const OPEN_EXISTING: u32 = 3;
    if path.is_null() {
        return E_INVALIDARG;
    }
    // Goes through `files`, so paths on our virtual drives work too.
    let handle = super::files::CreateFileW(
        path,
        GENERIC_READ,
        FILE_SHARE_READ,
        std::ptr::null(),
        OPEN_EXISTING,
        0,
        std::ptr::null_mut(),
    );
    // SAFETY: the title passes a NUL-terminated path.
    let name = unsafe {
        let len = (0..).take_while(|&i| *path.add(i) != 0).count();
        String::from_utf16_lossy(std::slice::from_raw_parts(path, len))
    };
    if handle as isize == -1 {
        let error = std::io::Error::last_os_error();
        tracing::warn!(path = name, %error, "dstorage: opening a file failed");
        return from_win32(&error);
    }
    tracing::info!(path = name, iid = iid_text(iid), "dstorage: file opened");
    // SAFETY: a handle we just opened and nobody else owns.
    let file = unsafe { std::fs::File::from_raw_handle(handle) };
    let read_cache = read_cache::ReadCache::for_source(&name, &file);
    // The decoded-result store's name for the file (`MIX_DSTORAGE_STORE`).
    let store_id = store::FileId::of(&name, &file);
    let worker_files = worker_handles::on().then(|| {
        // SAFETY: the title passes a NUL-terminated path.
        let wide_path = unsafe {
            let len = (0..).take_while(|&i| *path.add(i) != 0).count();
            std::slice::from_raw_parts(path, len + 1).to_vec()
        };
        worker_handles::Handles::new(wide_path)
    });
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let file = Instance::create(
        Object::new("dstorage file", &FILE_VTABLE),
        File { file, path: name, read_cache, worker_files, id, store_id },
    );
    put(out, file)
}

/// `(capacity, name, iid, out)`.
extern "system" fn create_status_array(
    _: Factory,
    capacity: u32,
    name: *const c_char,
    iid: *const Guid,
    out: Out,
) -> HRESULT {
    tracing::info!(
        capacity,
        name = text(name).unwrap_or_default(),
        iid = iid_text(iid),
        "dstorage: status array"
    );
    let entries = (0..capacity).map(|_| AtomicI32::new(S_OK)).collect();
    let array = Instance::create(
        Object::new("dstorage status array", &STATUS_VTABLE),
        StatusArray { entries },
    );
    put(out, array)
}

/// The queue's description: as in 2020 (source type, capacity, priority,
/// name), plus the queue's options, which the title sets to 1.
/// The console SDK's header: bit 0 is "auto-submit disabled", so the queue
/// waits for the title's Submit instead of submitting itself half full
/// (honoured with [`options_on`]).
#[repr(C)]
struct QueueDesc {
    source_type: u64,
    capacity: u16,
    priority: i8,
    name: *const c_char,
    options: u64,
}

/// [`QueueDesc::options`]: the queue submits only at the title's Submit.
const AUTO_SUBMIT_DISABLED: u64 = 1;

/// mac: `MIX_DSTORAGE_OPTIONS=1` (off by default): a queue created
/// with auto-submit disabled is not submitted half full, only at the
/// title's Submit (and when it is full while the title waits to enqueue,
/// which it could not get out of otherwise). Without it every queue
/// submits itself half full, holding back its reads into physical pages,
/// whose page lists the title may not have written yet.
fn options_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("MIX_DSTORAGE_OPTIONS").is_some_and(|v| v == "1");
        if on {
            tracing::info!(
                "MIX_DSTORAGE_OPTIONS=1: DirectStorage queues created with auto-submit disabled wait for the title's Submit"
            );
        }
        on
    })
}

extern "system" fn create_queue(
    _: Factory,
    desc: *const QueueDesc,
    iid: *const Guid,
    out: Out,
) -> HRESULT {
    // SAFETY: the title passes its description (null tolerated).
    let Some(desc) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    let Some(scheduler) = scheduler() else {
        return E_OUTOFMEMORY;
    };
    let mut lanes = scheduler.lock();
    let id = lanes.next_id;
    lanes.next_id += 1;
    let mut lane = Lane::new(desc.priority, desc.capacity);
    lane.auto_submit = auto_submits(options_on(), desc.options);
    lanes.lanes.insert(id, lane);
    drop(lanes);
    tracing::info!(
        queue = id,
        source = desc.source_type,
        capacity = desc.capacity,
        priority = desc.priority,
        name = text(desc.name).unwrap_or_default(),
        options = desc.options,
        iid = iid_text(iid),
        "dstorage: queue"
    );
    put(
        out,
        Instance::create(Object::new("dstorage queue", &QUEUE_VTABLE), Queue { id }),
    )
}

/// The title asks for 32 MiB and stops if this fails.
extern "system" fn set_staging_buffer_size(_: Factory, size: u32) -> HRESULT {
    tracing::info!(size, "dstorage: staging buffer size");
    // mac (`MIX_DSTORAGE_STAGING_MB=<n>`, off by default): the bytes of
    // reads in flight may reach `n` MiB when that is more than the title
    // asked for. Here staging is only an accounting limit (each read has its
    // own buffer), so a larger one lets more reads run at once.
    let floor = std::env::var("MIX_DSTORAGE_STAGING_MB")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map_or(0, |mb| mb << 20);
    let staging = u64::from(size).max(floor);
    if staging != u64::from(size) {
        tracing::info!(staging_mib = staging >> 20, "dstorage: staging limit raised (MIX_DSTORAGE_STAGING_MB)");
    }
    if let Some(scheduler) = scheduler() {
        scheduler.lock().staging = staging;
    }
    S_OK
}

static FACTORY_VTABLE: Methods<16> = Methods([
    missing::<0> as *const (),
    add_ref as *const (),
    add_ref as *const (),
    missing::<3> as *const (),            // 0x18 (2020: queue creation)
    open_file as *const (),               // 0x20
    create_status_array as *const (),     // 0x28
    missing::<6> as *const (),            // 0x30 (2020: CPU affinity)
    missing::<7> as *const (),            // 0x38 (2020: debug flags)
    set_staging_buffer_size as *const (), // 0x40
    missing::<9> as *const (),
    create_queue as *const (), // 0x50
    missing::<11> as *const (),
    missing::<12> as *const (),
    missing::<13> as *const (),
    missing::<14> as *const (),
    missing::<15> as *const (),
]);

// Files.

struct File {
    file: std::fs::File,
    /// As the title named it (diagnostics).
    path: String,
    read_cache: Option<&'static read_cache::ReadCache>,
    /// Worker handles close along with this title file.
    worker_files: Option<worker_handles::Handles>,
    id: u64,
    /// The decoded-result store's name for it (`MIX_DSTORAGE_STORE`).
    store_id: Option<store::FileId>,
}

static FILE_VTABLE: Methods<8> = Methods([
    missing::<0> as *const (),
    add_ref_instance::<File> as *const (),
    release::<File> as *const (),
    missing::<3> as *const (),
    missing::<4> as *const (),
    missing::<5> as *const (),
    missing::<6> as *const (),
    missing::<7> as *const (),
]);

// Status arrays.

struct StatusArray {
    entries: Box<[AtomicI32]>,
}

type Array = *mut Instance<StatusArray>;

/// The result of the requests before entry `index`: pending, the first
/// failure, or success.
extern "system" fn status_result(this: Array, index: u32) -> HRESULT {
    // SAFETY: an array we created and the title still holds.
    let entries = &unsafe { &*this }.state.entries;
    entries
        .get(index as usize)
        .map_or(E_INVALIDARG, |e| e.load(Ordering::Acquire))
}

/// The title polls this (entry 0, a `Sleep(1)` loop) and never
/// reads the result itself.
extern "system" fn is_complete(this: Array, index: u32) -> bool {
    status_result(this, index) != E_PENDING
}

static STATUS_VTABLE: Methods<5> = Methods([
    missing::<0> as *const (),
    add_ref_instance::<StatusArray> as *const (),
    release::<StatusArray> as *const (),
    is_complete as *const (),   // 0x18
    status_result as *const (), // 0x20
]);

// Queues.

/// A queue object: its lane in the scheduler.
struct Queue {
    id: u64,
}

impl Drop for Queue {
    fn drop(&mut self) {
        close_lane(self.id);
    }
}

type QueueRef = *const Instance<Queue>;

/// Every queue's requests, run by a pool of workers.
struct Scheduler {
    lanes: Mutex<Lanes>,
    /// Requests to start, or staging space freed.
    work: Condvar,
    /// A request finished (for full queues and `close`).
    finished: Condvar,
}

/// Priority weights per class (low, normal, high and real-time), as the
/// console's: about 10x per level, counted against request sizes.
const COST: [u64; 3] = [100, 10, 1];
/// The console's default staging buffer.
const STAGING: u64 = 32 << 20;

struct Lanes {
    lanes: HashMap<u64, Lane>,
    next_id: u64,
    /// Submission order over all queues.
    next_seq: u64,
    /// Bytes of staging held by running requests, and the limit.
    staged: u64,
    staging: u64,
    /// Workers waiting for work, and threads waiting for a read to finish
    /// (a full queue, a closing one): who a wake has to reach (from
    /// macbox-gdk cdddb37).
    idle: usize,
    finish_waiters: usize,
    /// mac: a read the staging buffer has no room for does not hold back the
    /// reads behind it ([`skip_unstartable_on`],
    /// `MIX_DSTORAGE_SKIP_UNSTARTABLE=1`).
    skip_unstartable: bool,
    /// Weighted round robin: each class's virtual time (bytes × cost), and
    /// the time of the last start; within a class, the lane clock of the
    /// last start.
    clock: [u64; 3],
    now: u64,
    lane_now: [u64; 3],
    /// Since the last debug summary: requests, bytes written, time spent
    /// running them.
    done: (u64, u64, std::time::Duration),
    refused: u64,
    /// BCPack bytes written and time spent on them.
    bcpack: (u64, std::time::Duration),
    /// Requests into physical pages.
    pages: u64,
    since: Option<std::time::Instant>,
    /// mac: commands keep the sequence numbers of their enqueue order while
    /// held ([`order_on`], `MIX_DSTORAGE_ORDER=1`; Native-Victory-macOS
    /// f28024f6).
    ordered: bool,
    /// mac: Submits that released held commands after reads queued behind
    /// them were numbered, and the reads and status entries they released
    /// (with [`Lanes::ordered`] these keep their place, else they go
    /// behind the later reads).
    overtaken: [u64; 3],
}

/// mac: whether DirectStorage commands keep the sequence numbers of their
/// enqueue order while a queue that submitted itself holds them (from
/// Native-Victory-macOS f28024f6, their issue #550): only with
/// `MIX_DSTORAGE_ORDER=1`. Without it a held read into physical pages,
/// and a status entry behind it, are numbered only at the title's Submit:
/// after plain reads queued later, so held reads start after those, and a
/// status entry waits for later reads and can report their failure.
fn order_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("MIX_DSTORAGE_ORDER").is_some_and(|v| v != "0");
        if on {
            tracing::info!(
                "MIX_DSTORAGE_ORDER=1: held DirectStorage reads and status entries keep their enqueue order"
            );
        }
        on
    })
}

/// mac: `MIX_DSTORAGE_SKIP_UNSTARTABLE=1` (off by default): when the
/// next read of the chosen queue does not fit the staging buffer, start the
/// next queue's read that does rather than leave every worker waiting, and
/// refuse only when none fits.
fn skip_unstartable_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("MIX_DSTORAGE_SKIP_UNSTARTABLE").is_some_and(|v| v == "1");
        if on {
            tracing::info!(
                "MIX_DSTORAGE_SKIP_UNSTARTABLE=1: a read the staging buffer has no room for no longer holds back the reads behind it"
            );
        }
        on
    })
}

/// [`skip_unstartable_on`]: times a read is passed over before the reads
/// behind it wait for it, so a big read cannot starve behind small ones.
const SKIP_LIMIT: u32 = 8;

/// Whether a queue created with `options` submits itself half full;
/// `honoured`: [`options_on`].
fn auto_submits(honoured: bool, options: u64) -> bool {
    !(honoured && options & AUTO_SUBMIT_DISABLED != 0)
}

/// A queue's requests in the scheduler.
struct Lane {
    class: usize,
    capacity: usize,
    /// Bytes started, for round robin among the lanes of a class.
    clock: u64,
    /// Enqueued, not yet submitted.
    unsubmitted: Vec<Command>,
    /// Left out when the queue submitted itself, until the title's Submit:
    /// reads into physical pages and the status entries behind them, with
    /// the sequence numbers of their enqueue order when
    /// [`Lanes::ordered`] (else `None`: numbered at the Submit).
    held: Vec<(Option<u64>, Command)>,
    /// mac: a read was numbered while this lane held a read (queued later
    /// than it), since the last Submit that released the held ones.
    overtaken: bool,
    /// Submitted, by sequence number: reads not started, status entries
    /// not written, reads running, and failures not yet reported.
    reads: BTreeMap<u64, QueuedRead>,
    statuses: BTreeMap<u64, Status>,
    #[cfg(feature = "diagnostics")]
    previous_status: Option<u64>,
    running: BTreeSet<u64>,
    failures: BTreeMap<u64, HRESULT>,
    closed: bool,
    /// Whether the queue submits itself half full (unless the title
    /// disabled that, [`options_on`]).
    auto_submit: bool,
}

// SAFETY: requests point into title memory and our own objects, which stay
// valid until the title has seen them complete; status arrays count their
// references atomically.
unsafe impl Send for Lane {}

/// A read a worker runs.
struct Job {
    lane: u64,
    seq: u64,
    request: Request,
    staging: u64,
    #[cfg(feature = "diagnostics")]
    timing: Option<request_trace::Timing>,
}

// SAFETY: as for `Lane`.
unsafe impl Send for Job {}

/// The scheduler, with its workers started on first use; `None` if not
/// even one worker could start.
fn scheduler() -> Option<&'static Scheduler> {
    static SCHEDULER: OnceLock<Option<Scheduler>> = OnceLock::new();
    static STARTED: std::sync::Once = std::sync::Once::new();
    let scheduler = SCHEDULER
        .get_or_init(|| {
            Some(Scheduler {
                lanes: Mutex::new(Lanes {
                    lanes: HashMap::new(),
                    next_id: 0,
                    next_seq: 0,
                    staged: 0,
                    staging: STAGING,
                    idle: 0,
                    finish_waiters: 0,
                    skip_unstartable: skip_unstartable_on(),
                    clock: [0; 3],
                    now: 0,
                    lane_now: [0; 3],
                    done: Default::default(),
                    refused: 0,
                    bcpack: Default::default(),
                    pages: 0,
                    since: None,
                    ordered: order_on(),
                    overtaken: [0; 3],
                }),
                work: Condvar::new(),
                finished: Condvar::new(),
            })
        })
        .as_ref()?;
    STARTED.call_once(|| {
        // `MIX_DSTORAGE_WORKERS`: more reads in flight for storage
        // with a long wait per read (a network share), else one per core.
        let workers = std::env::var("MIX_DSTORAGE_WORKERS")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .filter(|&n| (1..=256).contains(&n))
            .unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get()));
        let started = (0..workers)
            .filter(|i| {
                std::thread::Builder::new()
                    .name(format!("dstorage {i}"))
                    .spawn(|| work(scheduler))
                    .is_ok()
            })
            .count();
        tracing::info!(workers = started, "dstorage: workers");
    });
    Some(scheduler)
}

impl Scheduler {
    fn lock(&self) -> MutexGuard<'_, Lanes> {
        self.lanes.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Wakes up to `reads` idle workers, one per read that can start.
    fn wake(&self, lanes: &Lanes, reads: usize) {
        for _ in 0..reads.min(lanes.idle) {
            self.work.notify_one();
        }
    }

    /// Waits for a read to finish (or a queue to close).
    fn wait_finished<'a>(&self, mut lanes: MutexGuard<'a, Lanes>) -> MutexGuard<'a, Lanes> {
        lanes.finish_waiters += 1;
        let mut lanes = self
            .finished
            .wait(lanes)
            .unwrap_or_else(|e| e.into_inner());
        lanes.finish_waiters -= 1;
        lanes
    }
}

/// A worker: runs the next read of the most deserving queue.
fn work(scheduler: &'static Scheduler) {
    let mut lanes = scheduler.lock();
    loop {
        let Some(job) = lanes.start() else {
            lanes.idle += 1;
            lanes = scheduler
                .work
                .wait(lanes)
                .unwrap_or_else(|e| e.into_inner());
            lanes.idle -= 1;
            continue;
        };
        // More reads wait: wake one idle worker more, which does the same in
        // turn rather than waking every worker on every submit and finish.
        if lanes.idle > 0 && lanes.lanes.values().any(|l| !l.reads.is_empty()) {
            scheduler.work.notify_one();
        }
        drop(lanes);
        let started = std::time::Instant::now();
        #[cfg(feature = "diagnostics")]
        let mut file_timing = None;
        let result = execute(
            &job.request,
            #[cfg(feature = "diagnostics")]
            job.timing.is_some().then_some(&mut file_timing),
        );
        #[cfg(feature = "diagnostics")]
        request_trace::read_finished(&job, started, std::time::Instant::now(), file_timing, result);
        lanes = scheduler.lock();
        lanes.finish(&job, result);
        lanes.count(&job, started);
        // Any staging freed by this read is picked up immediately by this
        // worker on the next loop iteration (which then wakes another idle
        // worker if more reads wait).
        if lanes.finish_waiters > 0 {
            scheduler.finished.notify_all();
        }
    }
}

impl Lanes {
    /// Counts a finished request; every 5 s a debug line sums them up.
    fn count(&mut self, job: &Job, started: std::time::Instant) {
        if super::read_stats::on() {
            super::read_stats::add(source_name(&job.request), u64::from(job.request.source_size));
        }
        let (requests, bytes, busy) = &mut self.done;
        *requests += 1;
        *bytes += u64::from(job.request.destination_size);
        *busy += started.elapsed();
        if job.request.options & BCPACK != 0 {
            self.bcpack.0 += u64::from(job.request.destination_size);
            self.bcpack.1 += started.elapsed();
        }
        if job.request.options & PAGE_DESTINATION != 0 {
            self.pages += 1;
        }
        let since = *self.since.get_or_insert(started);
        let elapsed = since.elapsed();
        if elapsed.as_secs() >= 5 {
            let waiting: usize = self.lanes.values().map(|l| l.reads.len()).sum();
            let running: usize = self.lanes.values().map(|l| l.running.len()).sum();
            let reading = READING.swap(0, Ordering::Relaxed) as f64 / 1e9;
            tracing::debug!(
                requests = *requests,
                mb_per_s = format_args!("{:.1}", *bytes as f64 / elapsed.as_secs_f64() / 1e6),
                busy_workers = format_args!("{:.2}", busy.as_secs_f64() / elapsed.as_secs_f64()),
                reading_workers = format_args!("{:.2}", reading / elapsed.as_secs_f64()),
                cache_hits = CACHE_HITS.swap(0, Ordering::Relaxed),
                cache_misses = CACHE_MISSES.swap(0, Ordering::Relaxed),
                staging_waits = std::mem::take(&mut self.refused),
                bcpack_mb = self.bcpack.0 / 1_000_000,
                bcpack_workers = format_args!("{:.2}", self.bcpack.1.as_secs_f64() / elapsed.as_secs_f64()),
                page_destinations = std::mem::take(&mut self.pages),
                waiting,
                running,
                "dstorage: last {:.1} s",
                elapsed.as_secs_f64()
            );
            self.done = Default::default();
            self.bcpack = Default::default();
            self.since = None;
        }
    }

    /// Starts the next read of the class with the least virtual time, from
    /// its lane that has started the fewest bytes, if the staging buffer
    /// has room for it (or nothing else holds any). When it has not, the
    /// most deserving read that needs no staging (raw, or from memory) goes
    /// ahead of it rather than the worker sleeping: those never take room
    /// the waiting read needs, so it still starts as soon as it fits
    /// (macbox-gdk cdddb37).
    fn start(&mut self) -> Option<Job> {
        let busy = || self.lanes.iter().filter(|(_, l)| !l.reads.is_empty());
        let (_, class) = busy().map(|(_, l)| (self.clock[l.class], l.class)).min()?;
        let (_, _, id) = busy()
            .filter(|(_, l)| l.class == class)
            .filter_map(|(&id, l)| Some((l.clock, *l.reads.keys().next()?, id)))
            .min()?;
        let Some(id) = self.pick(id) else {
            self.refused += 1;
            let (id, seq) = self.unstaged()?;
            return self.begin(id, seq, 0);
        };
        // With `MIX_DSTORAGE_SKIP_UNSTARTABLE` the read started may be
        // another lane's: its own class takes the credit.
        let seq = *self.lanes.get(&id)?.reads.keys().next()?;
        let staging = staging_bytes(&self.lanes.get(&id)?.reads.get(&seq)?.request);
        self.begin(id, seq, staging)
    }

    /// The most deserving read that needs no staging: by class time, lane
    /// clock and sequence number, among the first [`UNSTAGED_SCAN`] reads
    /// of each lane.
    fn unstaged(&self) -> Option<(u64, u64)> {
        self.lanes
            .iter()
            .filter_map(|(&id, l)| {
                let (&seq, _) = l
                    .reads
                    .iter()
                    .take(UNSTAGED_SCAN)
                    .find(|(_, r)| staging_bytes(&r.request) == 0)?;
                Some(((self.clock[l.class], l.clock, seq), id, seq))
            })
            .min()
            .map(|(_, id, seq)| (id, seq))
    }

    /// Starts read `seq` of lane `id`, holding `staging` bytes of staging.
    fn begin(&mut self, id: u64, seq: u64, staging: u64) -> Option<Job> {
        let lane = self.lanes.get_mut(&id)?;
        let class = lane.class;
        let queued = lane.reads.remove(&seq)?;
        let request = queued.request;
        lane.running.insert(seq);
        self.staged += staging;
        let size = u64::from(request.destination_size.max(request.source_size)).max(1);
        self.now = self.clock[class];
        self.clock[class] += size * COST[class];
        self.lane_now[class] = lane.clock;
        lane.clock += size;
        Some(Job {
            lane: id,
            seq,
            request,
            staging,
            #[cfg(feature = "diagnostics")]
            timing: queued.timing,
        })
    }

    /// mac: the lane whose next read to start: `preferred`'s when it fits the
    /// staging buffer, else (with `MIX_DSTORAGE_SKIP_UNSTARTABLE`) the
    /// first lane of the others in preference order (class virtual time,
    /// then lane clock) whose read fits. A read passed over [`SKIP_LIMIT`]
    /// times is no longer passed over (`None`: the others wait for it), so
    /// a big read cannot starve behind the small ones.
    fn pick(&mut self, preferred: u64) -> Option<u64> {
        let (staged, limit) = (self.staged, self.staging);
        let fits = |staging: u64| staged == 0 || staged + staging <= limit;
        let head = self.lanes.get(&preferred)?.reads.values().next()?;
        if fits(staging_bytes(&head.request)) {
            return Some(preferred);
        }
        if !self.skip_unstartable {
            return None;
        }
        let mut order: Vec<(u64, usize, u64, u64, u64)> = self
            .lanes
            .iter()
            .filter(|(_, l)| !l.reads.is_empty())
            .filter_map(|(&id, l)| {
                let seq = *l.reads.keys().next()?;
                Some((self.clock[l.class], l.class, l.clock, seq, id))
            })
            .collect();
        order.sort_unstable();
        let mut start = None;
        for (index, &(_, _, _, _, id)) in order.iter().enumerate() {
            let queued = self.lanes.get(&id)?.reads.values().next()?;
            if fits(staging_bytes(&queued.request)) {
                start = Some((index, id));
                break;
            }
            if queued.skipped >= SKIP_LIMIT {
                return None;
            }
        }
        let (index, start) = start?;
        // The reads passed over were all left out for one that fits.
        for &(_, _, _, _, id) in &order[..index] {
            let queued = self.lanes.get_mut(&id)?.reads.values_mut().next()?;
            queued.skipped += 1;
        }
        Some(start)
    }

    fn finish(&mut self, job: &Job, result: Result<(), HRESULT>) {
        in_flight::hold(&job.request, false);
        self.staged -= job.staging;
        if let Some(lane) = self.lanes.get_mut(&job.lane) {
            lane.running.remove(&job.seq);
            if let Err(hr) = result {
                lane.failures.insert(job.seq, hr);
            }
            lane.flush(job.lane);
        }
    }

    /// Moves a queue's enqueued commands to the workers (the title's
    /// Submit). Returns the reads moved.
    fn submit(&mut self, id: u64) -> usize {
        self.submit_as(id, true)
    }

    /// As [`Lanes::submit`]; `explicit` false when a half-full queue submits
    /// itself, which leaves reads into physical pages for the title's
    /// Submit: their page lists point into the title's page table, which
    /// The title fills for the batch in its own submit path, right
    /// before Submit (`sub_1400e88f0`), so until then they name no page or a
    /// page that now holds something else. A status entry behind a held
    /// read waits with it. Returns the reads moved.
    fn submit_as(&mut self, id: u64, explicit: bool) -> usize {
        let Some(class) = self.lanes.get(&id).map(|l| l.class) else {
            return 0;
        };
        // A class that had nothing waiting starts from now, not from the
        // credit it left behind.
        if !self
            .lanes
            .values()
            .any(|l| l.class == class && !l.reads.is_empty())
        {
            self.clock[class] = self.clock[class].max(self.now);
        }
        let Some(lane) = self.lanes.get_mut(&id) else {
            return 0;
        };
        if lane.reads.is_empty() {
            lane.clock = lane.clock.max(self.lane_now[class]);
        }
        let before = lane.reads.len();
        // mac: with `ordered` (Native-Victory-macOS f28024f6), commands are
        // numbered in enqueue order as they leave `unsubmitted`, held ones
        // too; without it, held ones get theirs at the Submit, after reads
        // queued later.
        let ordered = self.ordered;
        let mut commands: Vec<(Option<u64>, Command)> = Vec::new();
        if explicit {
            if std::mem::take(&mut lane.overtaken) && !lane.held.is_empty() {
                let reads = lane.held.iter().filter(|(_, c)| matches!(c, Command::Read(_))).count();
                let [submits, overtaken, statuses] = &mut self.overtaken;
                *submits += 1;
                *overtaken += reads as u64;
                *statuses += (lane.held.len() - reads) as u64;
            }
            commands = std::mem::take(&mut lane.held);
        }
        for command in std::mem::take(&mut lane.unsubmitted) {
            let seq = ordered.then(|| {
                self.next_seq += 1;
                self.next_seq - 1
            });
            commands.push((seq, command));
        }
        for (seq, command) in commands {
            let hold = !explicit
                && match &command {
                    Command::Read(r) => r.request.options & PAGE_DESTINATION != 0,
                    Command::Status(_) if ordered => lane
                        .held
                        .iter()
                        .any(|(s, c)| *s < seq && matches!(c, Command::Read(_))),
                    Command::Status(_) => !lane.held.is_empty(),
                };
            if hold {
                lane.held.push((seq, command));
                continue;
            }
            let seq = seq.unwrap_or_else(|| {
                self.next_seq += 1;
                self.next_seq - 1
            });
            match command {
                Command::Read(request) => {
                    if lane.held.iter().any(|(_, c)| matches!(c, Command::Read(_))) {
                        lane.overtaken = true;
                    }
                    lane.reads.insert(seq, request.submitted());
                }
                Command::Status(status) => {
                    lane.statuses.insert(seq, status.submitted());
                }
            }
        }
        lane.flush(id);
        lane.reads.len() - before
    }
}

impl Lane {
    fn new(priority: i8, capacity: u16) -> Lane {
        Lane {
            class: priority.clamp(-1, 1).wrapping_add(1) as usize,
            capacity: usize::from(capacity),
            clock: 0,
            unsubmitted: Vec::new(),
            held: Vec::new(),
            overtaken: false,
            reads: BTreeMap::new(),
            statuses: BTreeMap::new(),
            #[cfg(feature = "diagnostics")]
            previous_status: None,
            running: BTreeSet::new(),
            failures: BTreeMap::new(),
            closed: false,
            auto_submit: true,
        }
    }

    /// Requests and status entries held, submitted or not.
    fn entries(&self) -> usize {
        self.unsubmitted.len()
            + self.held.len()
            + self.reads.len()
            + self.statuses.len()
            + self.running.len()
    }

    /// Writes the status entries whose earlier reads have all finished.
    fn flush(&mut self, _queue: u64) {
        while let Some((&seq, _)) = self.statuses.first_key_value() {
            // mac: held reads numbered before the entry (only with
            // `Lanes::ordered`; else held reads have no number yet, and the
            // entries behind them are held too).
            let held_read = self
                .held
                .iter()
                .find_map(|(s, c)| s.filter(|_| matches!(c, Command::Read(_))));
            let waiting = self.reads.keys().next().copied();
            if held_read
                .into_iter()
                .chain(waiting)
                .chain(self.running.first().copied())
                .any(|s| s < seq)
            {
                return;
            }
            let Some((_, status)) = self.statuses.pop_first() else {
                return;
            };
            let later = self.failures.split_off(&seq);
            let first = std::mem::replace(&mut self.failures, later)
                .into_values()
                .next();
            status
                .entry()
                .store(first.unwrap_or(S_OK), Ordering::Release);
            #[cfg(feature = "diagnostics")]
            if let Some(timing) = status.timing {
                let previous = self.previous_status.replace(seq);
                request_trace::status_published(_queue, seq, previous, timing);
            }
        }
    }
}

/// Reads of a lane looked through for one that needs no staging.
const UNSTAGED_SCAN: usize = 256;

/// Staging bytes a request holds while it runs: what it buffers between
/// the file and the destination. Raw reads go straight to their
/// destination, memory sources need none (as on the console).
fn staging_bytes(request: &Request) -> u64 {
    let buffered = request.options & (ZLIB | BCPACK | PAGE_DESTINATION) != 0;
    if buffered && request.options & MEMORY_SOURCE == 0 {
        u64::from(request.source_size)
    } else {
        0
    }
}

/// Ends a queue: what was not started is dropped, and this waits for the
/// reads already running (they write title memory).
fn close_lane(id: u64) {
    let Some(scheduler) = scheduler() else {
        return;
    };
    let mut lanes = scheduler.lock();
    let Some(lane) = lanes.lanes.get_mut(&id) else {
        return;
    };
    lane.closed = true;
    lane.unsubmitted.clear();
    lane.held.clear();
    lane.reads.clear();
    lane.statuses.clear(); // releases their arrays
    while lanes.lanes.get(&id).is_some_and(|l| !l.running.is_empty()) {
        lanes = scheduler.wait_finished(lanes);
    }
    lanes.lanes.remove(&id);
    scheduler.finished.notify_all();
}

/// A read request as the title builds it, 0x48 bytes.
#[repr(C)]
#[derive(Clone, Copy)]
struct Request {
    options: u64,
    /// An address, or with `PAGE_DESTINATION` an array of 64 KiB page
    /// numbers.
    destination: *mut c_void,
    /// With `PAGE_DESTINATION`, the low 16 bits are where in the first page
    /// the destination starts.
    page_offset: u64,
    destination_size: u32,
    /// Our file object, or with `MEMORY_SOURCE` an address.
    source: *const c_void,
    offset: u64,
    source_size: u32,
    /// Compressed size between two decompression stages; unused here.
    intermediate_size: u32,
    /// Matched by cancellation; the title leaves it 0.
    tag: u64,
    name: *const c_char,
}

// Request options.
/// Inflate zlib (RFC 1950) data.
const ZLIB: u64 = 1;
/// Bits 1-4: decode BCPack data of this BC format number (0: none).
const BCPACK: u64 = 0xf << 1;
const PAGE_DESTINATION: u64 = 1 << 21;
const MEMORY_SOURCE: u64 = 1 << 22;
// Bits 5-20 select a further transform, bit 23 a source in physical pages;
// The title's packages need neither, so requests with them fail.
const SUPPORTED_OPTIONS: u64 = ZLIB | BCPACK | PAGE_DESTINATION | MEMORY_SOURCE;

const PAGE: usize = 64 * 1024;

enum Command {
    Read(QueuedRead),
    Status(Status),
}

#[derive(Clone, Copy)]
struct QueuedRead {
    request: Request,
    /// mac: times another read started in its place
    /// ([`skip_unstartable_on`]); past [`SKIP_LIMIT`] it is no longer
    /// passed over.
    skipped: u32,
    #[cfg(feature = "diagnostics")]
    timing: Option<request_trace::Timing>,
}

impl QueuedRead {
    fn new(request: Request) -> Self {
        Self {
            request,
            skipped: 0,
            #[cfg(feature = "diagnostics")]
            timing: request_trace::Timing::read(&request),
        }
    }

    fn submitted(self) -> Self {
        #[cfg(feature = "diagnostics")]
        {
            let mut submitted = self;
            if let Some(timing) = &mut submitted.timing {
                timing.mark_submitted();
            }
            submitted
        }
        #[cfg(not(feature = "diagnostics"))]
        self
    }
}

/// A status entry to write, holding a reference on its array.
struct Status {
    array: Array,
    index: u32,
    #[cfg(feature = "diagnostics")]
    timing: Option<request_trace::Timing>,
}

impl Drop for Status {
    fn drop(&mut self) {
        release(self.array);
    }
}

impl Status {
    fn new(array: Array, index: u32) -> Self {
        Self {
            array,
            index,
            #[cfg(feature = "diagnostics")]
            timing: request_trace::Timing::status(),
        }
    }

    fn submitted(self) -> Self {
        #[cfg(feature = "diagnostics")]
        {
            let mut submitted = self;
            if let Some(timing) = &mut submitted.timing {
                timing.mark_submitted();
            }
            submitted
        }
        #[cfg(not(feature = "diagnostics"))]
        self
    }

    fn entry(&self) -> &AtomicI32 {
        // SAFETY: we hold a reference; the index was checked when enqueued.
        &unsafe { &*self.array }.state.entries[self.index as usize]
    }
}

extern "system" fn enqueue_request(this: QueueRef, request: *const Request) {
    // SAFETY: the title passes its request (null tolerated).
    let Some(&request) = (unsafe { request.as_ref() }) else {
        return;
    };
    in_flight::hold(&request, true);
    queue(this, Command::Read(QueuedRead::new(request)));
}

/// mac: the destinations of requests enqueued and not finished, for larp's
/// allocator of streamed memory (`MIX_LARP_MIPS=1`), which does not hand
/// a block out again while a read still writes it (larp's
/// `destination_in_flight`). Off, nothing is kept.
pub mod in_flight {
    use std::collections::BTreeMap;
    use std::sync::{Mutex, OnceLock};

    use super::{PAGE_DESTINATION, Request};

    static HELD: Mutex<BTreeMap<usize, (usize, u32)>> = Mutex::new(BTreeMap::new());

    fn on() -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        *ON.get_or_init(|| std::env::var("MIX_LARP_MIPS").as_deref() == Ok("1"))
    }

    /// `request` is enqueued (`on`) or finished.
    pub(super) fn hold(request: &Request, on_queue: bool) {
        if !on() || request.options & PAGE_DESTINATION != 0 || request.destination.is_null() {
            return;
        }
        let (at, len) = (request.destination as usize, request.destination_size as usize);
        let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
        if on_queue {
            let e = held.entry(at).or_insert((len, 0));
            e.0 = e.0.max(len);
            e.1 += 1;
        } else if let Some(e) = held.get_mut(&at) {
            e.1 -= 1;
            if e.1 == 0 {
                held.remove(&at);
            }
        }
    }

    /// Whether a request enqueued and not finished writes `[at, at + len)`.
    pub fn destination_in_flight(at: usize, len: usize) -> bool {
        on() && HELD
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .range(..at + len)
            .any(|(&start, &(n, _))| start + n > at)
    }
}

extern "system" fn enqueue_status(this: QueueRef, array: Array, index: u32) {
    // SAFETY: the title passes an array we created (null tolerated).
    let Some(entries) = (unsafe { array.as_ref() }).map(|a| &a.state.entries) else {
        return;
    };
    let Some(entry) = entries.get(index as usize) else {
        tracing::warn!(index, "dstorage: status entry out of range");
        return;
    };
    entry.store(E_PENDING, Ordering::Release);
    add_ref_instance(array);
    queue(this, Command::Status(Status::new(array, index)));
}

/// Adds a command to the queue; blocks while the queue is full, and
/// submits on its own once half of it is enqueued, as the console does.
fn queue(this: QueueRef, command: Command) {
    // SAFETY: a queue we created and the title still holds.
    let id = unsafe { &*this }.state.id;
    let Some(scheduler) = scheduler() else {
        return;
    };
    let mut lanes = scheduler.lock();
    loop {
        let Some(lane) = lanes.lanes.get(&id).filter(|l| !l.closed) else {
            return; // closed: dropped (a status releases its array)
        };
        // One slot stays free, as the console's count of empty slots says.
        if lane.entries() + 1 < lane.capacity.max(2) {
            break;
        }
        // Full with reads held for a Submit the title cannot make while it
        // waits here: they go now, page lists as they are.
        if !lane.held.is_empty() {
            static WARNED: AtomicBool = AtomicBool::new(false);
            if !WARNED.swap(true, Ordering::Relaxed) {
                tracing::warn!("dstorage: a full queue's reads into physical pages start before the title's Submit");
            }
            let reads = lanes.submit(id);
            scheduler.wake(&lanes, reads);
        } else if !lane.auto_submit && !lane.unsubmitted.is_empty() {
            // mac: full of requests that wait for a Submit the title cannot
            // make while it waits here (`MIX_DSTORAGE_OPTIONS`).
            static WARNED: AtomicBool = AtomicBool::new(false);
            if !WARNED.swap(true, Ordering::Relaxed) {
                tracing::warn!("dstorage: a full queue with auto-submit disabled submitted before the title's Submit");
            }
            let reads = lanes.submit(id);
            scheduler.wake(&lanes, reads);
        }
        lanes = scheduler.wait_finished(lanes);
    }
    let Some(lane) = lanes.lanes.get_mut(&id) else {
        return;
    };
    lane.unsubmitted.push(command);
    if lane.auto_submit && lane.unsubmitted.len() >= (lane.capacity / 2).max(1) {
        let capacity = lane.capacity;
        let reads = lanes.submit_as(id, false);
        scheduler.wake(&lanes, reads);
        let held = lanes.lanes.get(&id).map_or(0, |l| l.held.len());
        let n = AUTO_SUBMITS.fetch_add(1, Ordering::Relaxed) + 1;
        if n.is_power_of_two() {
            tracing::info!(
                n,
                capacity,
                held,
                "dstorage: a queue half full submitted itself; reads into physical pages wait for the title's Submit"
            );
        }
    }
}

extern "system" fn submit(this: QueueRef) {
    // SAFETY: as above.
    let id = unsafe { &*this }.state.id;
    let Some(scheduler) = scheduler() else {
        return;
    };
    let mut lanes = scheduler.lock();
    let pending = lanes.lanes.get(&id).map_or(0, |l| l.unsubmitted.len() + l.held.len());
    tracing::debug!(commands = pending, "dstorage: submit");
    let before = lanes.overtaken[0];
    let reads = lanes.submit(id);
    scheduler.wake(&lanes, reads);
    let [submits, reads, statuses] = lanes.overtaken;
    if submits != before && submits.is_power_of_two() {
        let order = if lanes.ordered { "1" } else { "off" };
        let place = if lanes.ordered { "they keep their enqueue order" } else { "they go behind the later reads" };
        tracing::info!(
            "dstorage: {submits} Submits released held commands after later reads: reads reordered {reads}, \
             statuses matched {statuses} (MIX_DSTORAGE_ORDER={order}: {place})"
        );
    }
}

/// Ends the queue whatever its reference count: what was not started never
/// completes, and this returns once the reads already running have
/// finished. The title calls this, not `Release`.
extern "system" fn close(this: QueueRef) {
    // SAFETY: as above.
    close_lane(unsafe { &*this }.state.id);
}

/// Worker time by stage (`MIX_DSTORAGE_STAGE_STATS=1`, off by default):
/// archive reads, zlib inflates, BCPack decodes and decoded-cache reads
/// and checksums, in nanoseconds and destination
/// bytes, summed over every worker and logged about every five seconds, to
/// show which stage keeps the streaming workers busy.
mod stage_stats {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Instant;

    pub(super) const READ: usize = 0;
    pub(super) const INFLATE: usize = 1;
    pub(super) const BCPACK: usize = 2;
    pub(super) const STORE_READ: usize = 3;
    pub(super) const STORE_CRC: usize = 4;
    const NAMES: [&str; 5] = ["read", "inflate", "bcpack", "store_read", "store_crc"];
    static NS: [AtomicU64; NAMES.len()] = [const { AtomicU64::new(0) }; NAMES.len()];
    static BYTES: [AtomicU64; NAMES.len()] = [const { AtomicU64::new(0) }; NAMES.len()];
    static COUNT: [AtomicU64; NAMES.len()] = [const { AtomicU64::new(0) }; NAMES.len()];
    static LAST_MS: AtomicU64 = AtomicU64::new(0);

    pub(super) fn on() -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        *ON.get_or_init(|| std::env::var("MIX_DSTORAGE_STAGE_STATS").is_ok_and(|v| v == "1"))
    }

    /// How many reads begin within 64 KiB after the end of one of the last
    /// 64 reads of the same file (merging candidates), and how many in all.
    static NEAR: AtomicU64 = AtomicU64::new(0);
    static ALL: AtomicU64 = AtomicU64::new(0);
    static RECENT: std::sync::Mutex<Option<std::collections::HashMap<u64, std::collections::VecDeque<u64>>>> =
        std::sync::Mutex::new(None);

    pub(super) fn note_offset(file: u64, offset: u64, len: u64) {
        let mut recent = RECENT.lock().unwrap_or_else(|e| e.into_inner());
        let ends = recent.get_or_insert_with(Default::default).entry(file).or_default();
        if ends.iter().any(|&end| offset >= end && offset - end <= 64 << 10) {
            NEAR.fetch_add(1, Ordering::Relaxed);
        }
        ALL.fetch_add(1, Ordering::Relaxed);
        ends.push_back(offset + len);
        if ends.len() > 64 {
            ends.pop_front();
        }
    }

    fn start() -> &'static Instant {
        static START: OnceLock<Instant> = OnceLock::new();
        START.get_or_init(Instant::now)
    }

    /// Times `f` as stage `stage` over `bytes` bytes when the stats are on.
    pub(super) fn time<T>(stage: usize, bytes: usize, f: impl FnOnce() -> T) -> T {
        if !on() {
            return f();
        }
        let begun = Instant::now();
        let out = f();
        NS[stage].fetch_add(begun.elapsed().as_nanos() as u64, Ordering::Relaxed);
        BYTES[stage].fetch_add(bytes as u64, Ordering::Relaxed);
        COUNT[stage].fetch_add(1, Ordering::Relaxed);
        report();
        out
    }

    fn report() {
        let now = start().elapsed().as_millis() as u64;
        let last = LAST_MS.load(Ordering::Relaxed);
        if now.saturating_sub(last) < 5000
            || LAST_MS.compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed).is_err()
        {
            return;
        }
        let window = now.saturating_sub(last).max(1) as f64 / 1000.0;
        let take = |a: &[AtomicU64; NAMES.len()]| -> [u64; NAMES.len()] {
            std::array::from_fn(|i| a[i].swap(0, Ordering::Relaxed))
        };
        let (ns, bytes, count) = (take(&NS), take(&BYTES), take(&COUNT));
        let (near, all) = (NEAR.swap(0, Ordering::Relaxed), ALL.swap(0, Ordering::Relaxed));
        tracing::info!(near, all, "dstorage reads starting within 64 KiB after a recent read of the same file");
        for (i, name) in NAMES.iter().enumerate() {
            tracing::info!(
                stage = *name,
                busy_s_per_s = format_args!("{:.2}", ns[i] as f64 / 1e9 / window),
                mib_per_s = format_args!("{:.1}", bytes[i] as f64 / 1048576.0 / window),
                requests = count[i],
                us_per_request = ns[i].checked_div(count[i]).map_or(0, |v| v / 1000),
                "dstorage worker stage time"
            );
        }
    }
}

/// Reads, inflates and/or unpacks, and writes one request.
fn execute(
    request: &Request,
    #[cfg(feature = "diagnostics")] file_timing: Option<&mut Option<request_trace::FileTiming>>,
) -> Result<(), HRESULT> {
    let options = request.options;
    let fail = |hr: HRESULT, why: &str| {
        tracing::warn!(
            options = format_args!("{options:#x}"),
            offset = request.offset,
            source_size = request.source_size,
            destination_size = request.destination_size,
            intermediate_size = request.intermediate_size,
            tag = request.tag,
            name = text(request.name).unwrap_or_default(),
            hr = format_args!("{:#010x}", hr as u32),
            "dstorage: request failed: {why}"
        );
        hr
    };
    if options & !SUPPORTED_OPTIONS != 0 {
        return Err(fail(E_NOTIMPL, "unsupported options"));
    }
    if request.source.is_null() || request.destination.is_null() {
        return Err(fail(E_INVALIDARG, "no source or destination"));
    }
    let bc = ((options & BCPACK) >> 1) as u8;
    let size = request.destination_size as usize;
    if options & (ZLIB | BCPACK) == 0 {
        if request.source_size > request.destination_size {
            return Err(fail(E_INVALIDARG, "source larger than destination"));
        }
        let size = request.source_size as usize;
        let wanted = store::wanted(request, store_file_id(request));
        if let Some(stored) = wanted.as_ref().and_then(store::Wanted::get) {
            let bytes = stored.bytes();
            let n = bytes.len().min(size);
            return into_destination(request, size, |out| {
                out[..n].copy_from_slice(&bytes[..n]);
                Ok(n)
            })
            .map_err(|hr| fail(hr, "copying from the store"));
        }
        let mut kept = None;
        into_destination(request, size, |out| {
            read_into(
                request, out,
                #[cfg(feature = "diagnostics")]
                file_timing,
            )?;
            if let Some(wanted) = &wanted {
                kept = wanted.keep(&out[..size]);
            }
            Ok(size)
        }).map_err(|hr| fail(hr, "copying"))?;
        if let (Some(wanted), Some(kept)) = (wanted, kept) {
            wanted.put(kept);
        }
        return Ok(());
    }
    let tables = if bc != 0 {
        Some(bcpack_tables()?)
    } else {
        None
    };
    // The store: a request from a file it holds is written from there,
    // through the same destination path as a decode.
    let wanted = store::wanted(request, store_file_id(request));
    if let Some(stored) = wanted.as_ref().and_then(store::Wanted::get) {
        let bytes = stored.bytes();
        let n = bytes.len().min(size);
        into_destination(request, size, |out| {
            out[..n].copy_from_slice(&bytes[..n]);
            Ok(n)
        })?;
        return Ok(());
    }
    let mut source_buf = None;
    let source: &[u8] = stage_stats::time(stage_stats::READ, request.source_size as usize, || {
        read_source(
            request,
            &mut source_buf,
            #[cfg(feature = "diagnostics")]
            file_timing,
        )
    })
    .map_err(|hr| fail(hr, "reading the source"))?;
    // The console's order: zlib first, then BCPack.
    let mut packed = None;
    let source: &[u8] = if bc != 0 && options & ZLIB != 0 {
        let packed = packed.insert(Scratch::new(request.intermediate_size as usize));
        let len = packed.len();
        let n = stage_stats::time(stage_stats::INFLATE, len, || inflate(source, packed))
            .map_err(|hr| fail(hr, "zlib"))?;
        &packed[..n]
    } else {
        source
    };
    let mut kept = None;
    into_destination(request, size, |out| {
        let n = match tables {
            Some(tables) => stage_stats::time(stage_stats::BCPACK, out.len(), || bcpack::decode(bc, source, out, tables))
                .map(|()| out.len())
                .map_err(|e| fail(INVALID_DATA, &e.to_string())),
            None => stage_stats::time(stage_stats::INFLATE, out.len(), || inflate(source, out)).map_err(|hr| fail(hr, "zlib")),
        }?;
        if let Some(wanted) = &wanted {
            kept = wanted.keep(&out[..n]);
        }
        Ok(n)
    })?;
    if let (Some(wanted), Some(kept)) = (wanted, kept) {
        wanted.put(kept);
    }
    tracing::trace!(
        options = format_args!("{options:#x}"),
        offset = request.offset,
        size,
        "dstorage: request done"
    );
    Ok(())
}

/// The store's name for a request's file (none for a memory source or
/// without a store).
fn store_file_id(request: &Request) -> Option<&store::FileId> {
    if request.options & MEMORY_SOURCE != 0 {
        return None;
    }
    // SAFETY: a file object we created; the title keeps it open until the
    // request completes.
    unsafe { &*request.source.cast::<Instance<File>>() }
        .state
        .store_id
        .as_ref()
}

/// Inflates a zlib stream into `out`, returning the bytes written. A stream
/// that ends short of `out` passes: the title's chunks fill it exactly, and
/// nothing says that is required.
fn inflate(source: &[u8], out: &mut [u8]) -> Result<usize, HRESULT> {
    miniz_oxide::inflate::decompress_slice_iter_to_slice(out, std::iter::once(source), true, false)
        .map_err(|status| {
            tracing::debug!(?status, "dstorage: zlib stream");
            INVALID_DATA
        })
}

/// The BCPack format's constant tables, parsed once for the process. If
/// they do not parse every BCPack request fails: one warning, then debug.
fn bcpack_tables() -> Result<&'static Tables, HRESULT> {
    static TABLES: OnceLock<Result<Tables, String>> = OnceLock::new();
    static WARNED: AtomicBool = AtomicBool::new(false);
    match TABLES.get_or_init(load_bcpack_tables) {
        Ok(tables) => Ok(tables),
        Err(why) if !WARNED.swap(true, Ordering::Relaxed) => {
            tracing::warn!("dstorage: BCPack requests fail: {why} (more at debug)");
            Err(E_NOTIMPL)
        }
        Err(_) => {
            tracing::debug!("dstorage: BCPack request failed: no tables");
            Err(E_NOTIMPL)
        }
    }
}

/// The tables Mix ships with.
#[cfg(not(test))]
fn load_bcpack_tables() -> Result<Tables, String> {
    Tables::builtin().map_err(|e| format!("the built-in BCPack tables: {e}"))
}

/// Tests decode streams made against tables of their own, from this folder.
#[cfg(test)]
static BCPACK_DIR: OnceLock<std::path::PathBuf> = OnceLock::new();

#[cfg(test)]
fn use_bcpack_tables(dir: std::path::PathBuf) {
    let _ = BCPACK_DIR.set(dir);
}

#[cfg(test)]
fn load_bcpack_tables() -> Result<Tables, String> {
    let dir = BCPACK_DIR
        .get()
        .ok_or("no folder set for the test tables")?;
    let bytes = std::fs::read(dir.join("tables.bin")).map_err(|e| e.to_string())?;
    Tables::parse(&bytes).map_err(|e| e.to_string())
}

/// A compressed request's source: the title's memory, or the file's bytes
/// read into `buffer` (one of [`Scratch`]'s, so a multi-megabyte read does
/// not allocate).
fn read_source<'a>(
    request: &'a Request,
    buffer: &'a mut Option<Scratch>,
    #[cfg(feature = "diagnostics")] file_timing: Option<&mut Option<request_trace::FileTiming>>,
) -> Result<&'a [u8], HRESULT> {
    let size = request.source_size as usize;
    if request.options & MEMORY_SOURCE != 0 {
        // SAFETY: the title's source holds `size` bytes until completion.
        return Ok(unsafe { std::slice::from_raw_parts(request.source.cast(), size) });
    }
    let bytes = buffer.insert(Scratch::new(size));
    read_into(
        request,
        bytes,
        #[cfg(feature = "diagnostics")]
        file_timing,
    )?;
    Ok(bytes)
}

/// A buffer for one request (a source read from a file, zlib's output on
/// its way to BCPack, a destination's bytes on their way to scattered
/// pages), drawn from a pool left by earlier requests so multi-megabyte
/// requests avoid fresh zeroed allocations. The pool keeps up to
/// [`SCRATCH_KEPT`] bytes (macbox-gdk cdddb37).
struct Scratch {
    buffer: Vec<u8>,
    len: usize,
}

/// Bytes the pool of [`Scratch`] buffers keeps between requests.
const SCRATCH_KEPT: usize = 128 << 20;
const SCRATCH_COMPACT_KEPT: usize = 32 << 20;

static SCRATCH: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());

fn scratch_kept_limit() -> usize {
    static LIMIT: OnceLock<usize> = OnceLock::new();
    *LIMIT.get_or_init(|| match std::env::var_os("MIX_DSTORAGE_COMPACT_SCRATCH") {
        Some(value) if value != "0" => SCRATCH_COMPACT_KEPT,
        _ => SCRATCH_KEPT,
    })
}

impl Scratch {
    /// `len` bytes, of whatever an earlier request left in them: the
    /// smallest kept buffer that is large enough, or a new one.
    fn new(len: usize) -> Scratch {
        let mut pool = SCRATCH.lock().unwrap_or_else(|e| e.into_inner());
        let fit = (0..pool.len())
            .filter(|&i| pool[i].len() >= len)
            .min_by_key(|&i| pool[i].len());
        let buffer = match fit {
            Some(i) => pool.swap_remove(i),
            None => {
                drop(pool);
                vec![0; len]
            }
        };
        Scratch { buffer, len }
    }
}

impl std::ops::Deref for Scratch {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.buffer[..self.len]
    }
}

impl std::ops::DerefMut for Scratch {
    fn deref_mut(&mut self) -> &mut [u8] {
        &mut self.buffer[..self.len]
    }
}

impl Drop for Scratch {
    /// Returns the buffer to the pool, dropping the smallest kept buffers
    /// while the pool holds more than the idle retention budget.
    fn drop(&mut self) {
        let buffer = std::mem::take(&mut self.buffer);
        let limit = scratch_kept_limit();
        if buffer.is_empty() || buffer.len() > limit {
            return;
        }
        let mut pool = SCRATCH.lock().unwrap_or_else(|e| e.into_inner());
        pool.push(buffer);
        let mut kept: usize = pool.iter().map(Vec::len).sum();
        while kept > limit {
            let Some(smallest) = (0..pool.len()).min_by_key(|&i| pool[i].len()) else {
                break;
            };
            kept -= pool.swap_remove(smallest).len();
        }
    }
}

/// Nanoseconds workers spent reading files, for the debug summary.
static READING: AtomicU64 = AtomicU64::new(0);
static CACHE_HITS: AtomicU64 = AtomicU64::new(0);
static CACHE_MISSES: AtomicU64 = AtomicU64::new(0);

fn read_file(file: &std::fs::File, offset: u64, out: &mut [u8], done: &mut usize) -> Result<(), HRESULT> {
    while *done < out.len() {
        match file.seek_read(&mut out[*done..], offset + *done as u64) {
            Ok(0) => return Err(END_OF_FILE),
            Ok(n) => *done += n,
            Err(error) => return Err(from_win32(&error)),
        }
    }
    Ok(())
}

/// mac (`MIX_DSTORAGE_HANDLE_PER_WORKER=1`, off by default): each
/// worker reads a DirectStorage file through a handle of its own, opened on
/// its first read of that file. Every worker otherwise reads one shared
/// handle per archive, and Wine serializes I/O on a handle: with ten workers
/// a 5 KB read averaged about 2 ms, with twenty about 14 ms. A file the
/// worker cannot open again is read through the shared handle as before.
mod worker_handles {
    use std::collections::HashMap;
    use std::os::windows::io::FromRawHandle;
    use std::sync::{Arc, Mutex, OnceLock};
    use std::thread::{self, ThreadId};

    pub(super) fn on() -> bool {
        static ON: OnceLock<bool> = OnceLock::new();
        *ON.get_or_init(|| {
            let on = std::env::var("MIX_DSTORAGE_HANDLE_PER_WORKER").is_ok_and(|v| v == "1");
            if on {
                tracing::info!("MIX_DSTORAGE_HANDLE_PER_WORKER=1: each DirectStorage worker reads through its own file handles");
            }
            on
        })
    }

    #[derive(Default)]
    pub(super) struct FileHandles {
        opened: Mutex<HashMap<ThreadId, Option<Arc<std::fs::File>>>>,
    }

    impl FileHandles {
        /// Open once per worker for this file. Leaving the lock before the
        /// open and the read lets each worker issue I/O independently.
        pub(super) fn get_or_open(
            &self,
            open: impl FnOnce() -> Option<std::fs::File>,
        ) -> Option<Arc<std::fs::File>> {
            let id = thread::current().id();
            if let Some(file) = self.opened.lock().unwrap_or_else(|e| e.into_inner()).get(&id) {
                return file.clone();
            }
            let file = open().map(Arc::new);
            self.opened.lock().unwrap_or_else(|e| e.into_inner()).insert(id, file.clone());
            file
        }
    }

    pub(super) struct Handles {
        wide_path: Vec<u16>,
        files: FileHandles,
    }

    impl Handles {
        pub(super) fn new(wide_path: Vec<u16>) -> Self {
            Self { wide_path, files: FileHandles::default() }
        }

        pub(super) fn get(&self) -> Option<Arc<std::fs::File>> {
            self.files.get_or_open(|| {
                const GENERIC_READ: u32 = 0x8000_0000;
                const FILE_SHARE_READ: u32 = 1;
                const OPEN_EXISTING: u32 = 3;
                let handle = super::super::files::CreateFileW(
                    self.wide_path.as_ptr(),
                    GENERIC_READ,
                    FILE_SHARE_READ,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    0,
                    std::ptr::null_mut(),
                );
                // SAFETY: a handle we just opened and nobody else owns.
                (handle as isize != -1)
                    .then(|| unsafe { std::fs::File::from_raw_handle(handle) })
            })
        }
    }
}

/// Fills `out` (the source size) from the request's file or memory.
fn read_into(
    request: &Request,
    out: &mut [u8],
    #[cfg(feature = "diagnostics")] file_timing: Option<&mut Option<request_trace::FileTiming>>,
) -> Result<(), HRESULT> {
    if request.options & MEMORY_SOURCE != 0 {
        // SAFETY: the title's source holds `out.len()` bytes until completion.
        out.copy_from_slice(unsafe {
            std::slice::from_raw_parts(request.source.cast(), out.len())
        });
        return Ok(());
    }
    // SAFETY: a file object we created; the title keeps it open.
    let source = &unsafe { &*request.source.cast::<Instance<File>>() }.state;
    if stage_stats::on() {
        stage_stats::note_offset(source.id, request.offset, out.len() as u64);
    }
    let started = std::time::Instant::now();
    let cached = source.read_cache.is_some_and(|cache| {
        let hit = cache.read(request.offset, out);
        if hit {
            CACHE_HITS.fetch_add(1, Ordering::Relaxed);
        } else {
            CACHE_MISSES.fetch_add(1, Ordering::Relaxed);
        }
        hit
    });
    let mut done = if cached { out.len() } else { 0 };
    let result = if cached {
        Ok(())
    } else {
        // A partial SSD read may have written a prefix. Retry the entire request.
        let worker_file = source.worker_files.as_ref().and_then(worker_handles::Handles::get);
        let file = worker_file.as_deref().unwrap_or(&source.file);
        read_file(file, request.offset, out, &mut done)
    };
    let elapsed = started.elapsed();
    READING.fetch_add(elapsed.as_nanos() as u64, Ordering::Relaxed);
    #[cfg(feature = "diagnostics")]
    if let Some(timing) = file_timing {
        *timing = Some(request_trace::FileTiming { elapsed, cached });
    }
    #[cfg(feature = "diagnostics")]
    {
        use std::time::Duration;
        static THRESHOLD: OnceLock<Option<Duration>> = OnceLock::new();
        let threshold = *THRESHOLD.get_or_init(|| {
            let ms = std::env::var("MIX_DSTORAGE_TRACE_READ_MS").ok()?.parse::<u64>().ok()?;
            (ms != 0).then(|| Duration::from_millis(ms))
        });
        if threshold.is_some_and(|threshold| elapsed >= threshold) {
            tracing::info!(path = %source.path, offset = request.offset, bytes = out.len(), read = done, ok = result.is_ok(), cached,
                elapsed_ms = format_args!("{:.2}", elapsed.as_secs_f64() * 1e3),
                "dstorage: slow file read");
        }
    }
    #[cfg(feature = "diagnostics")]
    if result.is_ok() && tracing::enabled!(target: "mix_hle::asset_reads", tracing::Level::TRACE) {
        static TRACE_FILE: OnceLock<Option<String>> = OnceLock::new();
        let selected = TRACE_FILE.get_or_init(|| std::env::var("MIX_DSTORAGE_TRACE_FILE").ok());
        if selected.as_ref().is_some_and(|name| name.eq_ignore_ascii_case(&source.path)) {
            tracing::trace!(target: "mix_hle::asset_reads", path = %source.path,
                offset = request.offset, bytes = done, cached, "completed archive read");
        }
    }
    result
}

/// Runs `fill` on the destination's first `len` bytes; `fill` returns how
/// many it produced. GPU-visible destinations are host memory like the
/// rest (GPU address = CPU address), so an address is written in place;
/// physical pages are too when they are consecutive pages of one
/// allocation, and otherwise go through a buffer.
fn into_destination(
    request: &Request,
    len: usize,
    fill: impl FnOnce(&mut [u8]) -> Result<usize, HRESULT>,
) -> Result<(), HRESULT> {
    if request.options & PAGE_DESTINATION == 0 {
        // Raw reads land through the kernel, which does not fault into the
        // GPU side's guard on title buffers; open them first.
        let at = request.destination as usize;
        // mac: a read buffer of larp's streamed-texture handles is ours, not
        // title memory: no guard to open, and its end is said to the handles.
        let handle_buffer = mix_gpu::larp_read_buffer(at, len);
        let _writing = (!handle_buffer).then(|| mix_gpu::kernel_will_write(at, len));
        // SAFETY: the title's destination holds `destination_size` bytes, at
        // least `len`, and nothing else writes it until completion.
        let out = unsafe { std::slice::from_raw_parts_mut(request.destination.cast::<u8>(), len) };
        let done = fill(out).map(drop);
        if handle_buffer {
            mix_gpu::larp_landed(at, len, done.is_ok());
        }
        return done;
    }
    let offset = (request.page_offset & 0xffff) as usize;
    let count = (offset + len).div_ceil(PAGE);
    // The title's page list, copied: the title may still be filling it
    // (below), so each attempt is judged by the list it wrote through, not
    // by a later read of it.
    let list = || {
        // SAFETY: the title passes a page number per 64 KiB of destination,
        // which holds at least `len` bytes from `offset`.
        unsafe { std::slice::from_raw_parts(request.destination.cast::<usize>(), count) }.to_vec()
    };
    // Consecutive pages of one allocation (the usual case): written in
    // place through one view.
    if let Some(mut window) = super::xmem::page_window(&list(), offset, len) {
        return fill(window.bytes()).map(drop);
    }
    let mut data = Scratch::new(len);
    let n = fill(&mut data)?;
    let mut pages = list();
    if super::xmem::write_physical(&pages, offset, &data[..n]) {
        return Ok(());
    }
    // Page number 0 is no page (numbers start at 0x10_0000): a list naming
    // it is one the title has not filled yet. The title writes a request's
    // page list after enqueueing it, and a queue half full is submitted on
    // its own, so a read can start first. Read the list again for a few
    // milliseconds before failing: the title never looks at a request's
    // result, so a failed one is a model or texture left unwritten.
    let mut rereads = 0;
    while pages.contains(&0) && rereads < LATE_LIST_TRIES {
        rereads += 1;
        std::thread::sleep(std::time::Duration::from_millis(1));
        pages = list();
        if !pages.contains(&0) && super::xmem::write_physical(&pages, offset, &data[..n]) {
            let late = LATE_LISTS.fetch_add(1, Ordering::Relaxed) + 1;
            if late.is_power_of_two() {
                tracing::info!(
                    late,
                    rereads,
                    "dstorage: a page list filled after its request started: written late"
                );
            }
            return Ok(());
        }
    }
    // `still_empty`: the list still named page 0 after the last read;
    // else the pages it names could not be written.
    tracing::warn!(
        offset,
        len,
        pages = pages.len(),
        still_empty = pages.contains(&0),
        rereads,
        unknown = super::xmem::unknown_pages(&pages),
        list = format_args!("{:x?}", &pages[..pages.len().min(8)]),
        options = format_args!("{:#x}", request.options),
        file = source_name(request),
        file_offset = request.offset,
        "dstorage: a destination's physical pages could not be written; its request fails"
    );
    Err(E_INVALIDARG)
}

/// The file a request reads, as the title named it, or "memory".
fn source_name(request: &Request) -> &str {
    if request.options & MEMORY_SOURCE != 0 {
        return "memory";
    }
    // SAFETY: a file object we created; the title keeps it open.
    &unsafe { &*request.source.cast::<Instance<File>>() }.state.path
}

/// Queues that submitted themselves, half full (diagnostics).
static AUTO_SUBMITS: AtomicU32 = AtomicU32::new(0);

/// Milliseconds a page list naming page 0 is read again for.
const LATE_LIST_TRIES: u32 = 8;
/// Page lists filled after their request started (written late).
static LATE_LISTS: AtomicU32 = AtomicU32::new(0);

/// Slots in the 2020 order used by the title's call sites (0x18, 0x20,
/// 0x30 and 0x40 are called).
static QUEUE_VTABLE: Methods<12> = Methods([
    missing::<0> as *const (),
    add_ref_instance::<Queue> as *const (),
    release::<Queue> as *const (),
    enqueue_request as *const (), // 0x18
    enqueue_status as *const (),  // 0x20
    missing::<5> as *const (),    // 0x28 (2020: fence signal)
    submit as *const (),          // 0x30
    missing::<7> as *const (),    // 0x38 (2020: cancel by tag)
    close as *const (),           // 0x40
    missing::<9> as *const (),    // 0x48 (2020: error event)
    missing::<10> as *const (),   // 0x50 (2020: error record)
    missing::<11> as *const (),   // 0x58 (2020: queue info)
]);

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "dstorage",
        dlls: &["xcrdapi.dll"],
        exports: vec![hle_export!(DStorageGetFactory)],
    }
}

#[cfg(test)]
mod tests {
    use std::os::windows::ffi::OsStrExt;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::modules::xgameruntime::method;

    fn call<F: Copy>(object: *mut c_void, slot: usize) -> F {
        // SAFETY: every object here starts with the runtime header.
        method(unsafe { &*object.cast::<Object>() }, slot)
    }

    fn factory() -> *mut c_void {
        let mut factory = std::ptr::null_mut();
        assert_eq!(DStorageGetFactory(&FACTORY, &mut factory), S_OK);
        factory
    }

    fn open(path: &std::path::Path) -> *mut c_void {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let open: extern "system" fn(*mut c_void, *const u16, *const Guid, Out) -> HRESULT =
            call(factory(), 0x20);
        let mut file = std::ptr::null_mut();
        assert_eq!(
            open(factory(), wide.as_ptr(), std::ptr::null(), &mut file),
            S_OK
        );
        file
    }

    fn status_array(capacity: u32) -> *mut c_void {
        let create: extern "system" fn(
            *mut c_void,
            u32,
            *const c_char,
            *const Guid,
            Out,
        ) -> HRESULT = call(factory(), 0x28);
        let mut array = std::ptr::null_mut();
        let name = c"test".as_ptr();
        assert_eq!(
            create(factory(), capacity, name, std::ptr::null(), &mut array),
            S_OK
        );
        array
    }

    fn new_queue(source_type: u64) -> *mut c_void {
        let create: extern "system" fn(*mut c_void, *const QueueDesc, *const Guid, Out) -> HRESULT =
            call(factory(), 0x50);
        let desc = QueueDesc {
            source_type,
            capacity: 0x80,
            priority: 0,
            name: c"test".as_ptr(),
            options: 1,
        };
        let mut queue = std::ptr::null_mut();
        assert_eq!(create(factory(), &desc, std::ptr::null(), &mut queue), S_OK);
        queue
    }

    fn request(
        options: u64,
        destination: *mut c_void,
        destination_size: usize,
        source: *const c_void,
        offset: u64,
        source_size: usize,
    ) -> Request {
        Request {
            options,
            destination,
            page_offset: 0,
            destination_size: destination_size as u32,
            source,
            offset,
            source_size: source_size as u32,
            intermediate_size: 0,
            tag: 0,
            name: std::ptr::null(),
        }
    }

    fn enqueue(queue: *mut c_void, request: &Request) {
        let f: extern "system" fn(*mut c_void, *const Request) = call(queue, 0x18);
        f(queue, request);
    }

    fn enqueue_status(queue: *mut c_void, array: *mut c_void, index: u32) {
        let f: extern "system" fn(*mut c_void, *mut c_void, u32) = call(queue, 0x20);
        f(queue, array, index);
    }

    fn void(object: *mut c_void, slot: usize) {
        let f: extern "system" fn(*mut c_void) = call(object, slot);
        f(object);
    }

    fn result(array: *mut c_void, index: u32) -> HRESULT {
        let f: extern "system" fn(*mut c_void, u32) -> HRESULT = call(array, 0x20);
        f(array, index)
    }

    /// Polls as the title does, then returns the entry's result.
    fn wait(array: *mut c_void, index: u32) -> HRESULT {
        let done: extern "system" fn(*mut c_void, u32) -> bool = call(array, 0x18);
        let start = Instant::now();
        while !done(array, index) {
            assert!(start.elapsed() < Duration::from_secs(10), "never completed");
            std::thread::sleep(Duration::from_millis(1));
        }
        result(array, index)
    }

    fn file_with(bytes: &[u8]) -> (tempfile::TempDir, *mut c_void) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.bin");
        std::fs::write(&path, bytes).unwrap();
        let file = open(&path);
        (dir, file)
    }

    fn pattern(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i * 7 + i / 251) as u8).collect()
    }

    #[test]
    fn request_layout_is_the_titles() {
        assert_eq!(size_of::<Request>(), 0x48);
        assert_eq!(std::mem::offset_of!(Request, destination_size), 0x18);
        assert_eq!(std::mem::offset_of!(Request, source), 0x20);
        assert_eq!(std::mem::offset_of!(Request, source_size), 0x30);
        assert_eq!(std::mem::offset_of!(Request, name), 0x40);
        assert_eq!(std::mem::offset_of!(QueueDesc, options), 0x18);
    }

    #[test]
    fn worker_handles_read_the_same_bytes_from_every_thread() {
        use std::sync::Arc;

        let dir = std::env::temp_dir().join(format!("mix-dstorage-workers-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("archive.bin");
        let bytes: Vec<u8> = (0..300_000u32).map(|i| (i * 13 + 5) as u8).collect();
        std::fs::write(&path, &bytes).unwrap();
        let wide = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let handles = Arc::new(worker_handles::Handles::new(wide));
        let threads: Vec<_> = (0..8u64)
            .map(|t| {
                let (handles, bytes) = (handles.clone(), bytes.clone());
                std::thread::spawn(move || {
                    let opened = handles.get().expect("this thread's own handle");
                    for k in 0..50u64 {
                        let offset = ((t * 37_000 + k * 4_099) % 290_000) as usize;
                        let mut out = vec![0u8; 5_000];
                        let mut done = 0;
                        let own = handles.get().expect("reuse the worker's handle");
                        assert!(Arc::ptr_eq(&opened, &own));
                        read_file(&own, offset as u64, &mut out, &mut done).expect("read");
                        assert_eq!(out, bytes[offset..offset + 5_000], "thread {t} at {offset}");
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let missing = dir.join("no-such-archive.bin").as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        assert!(worker_handles::Handles::new(missing).get().is_none(), "an unopenable file falls back");
        drop(handles);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn worker_handles_close_before_the_worker_exits() {
        use std::sync::{Arc, mpsc};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("archive.bin");
        std::fs::write(&path, b"archive").unwrap();
        let wide = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let handles = Arc::new(worker_handles::Handles::new(wide));
        let worker_handles = handles.clone();
        let (report, opened) = mpsc::sync_channel(1);
        let (finish, wait) = mpsc::channel::<()>();
        let worker = std::thread::spawn(move || {
            let weak = Arc::downgrade(&worker_handles.get().expect("private worker handle"));
            drop(worker_handles);
            report.send(weak).unwrap();
            let _ = wait.recv();
        });
        let weak = opened.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(weak.upgrade().is_some(), "the file retains the open handle");
        drop(handles);
        assert!(weak.upgrade().is_none(), "the file released the worker handle");
        std::fs::remove_file(path).expect("no worker handle keeps the file open");
        drop(finish);
        worker.join().unwrap();
    }

    #[test]
    fn raw_and_zlib_reads_from_a_file() {
        let plain = pattern(300_000);
        let packed = miniz_oxide::deflate::compress_to_vec_zlib(&plain, 6);
        let mut contents = plain.clone();
        contents.extend_from_slice(&packed);
        let (_dir, file) = file_with(&contents);
        let (queue, array) = (new_queue(0), status_array(1));

        let mut raw = vec![0u8; 1000];
        let mut inflated = vec![0u8; plain.len()];
        let at = |b: &mut Vec<u8>| b.as_mut_ptr().cast();
        enqueue(queue, &request(0, at(&mut raw), 1000, file, 5000, 1000));
        let offset = plain.len() as u64;
        let zlib = request(
            ZLIB,
            at(&mut inflated),
            plain.len(),
            file,
            offset,
            packed.len(),
        );
        enqueue(queue, &zlib);
        enqueue_status(queue, array, 0);
        assert_eq!(result(array, 0), E_PENDING, "pending until done");
        void(queue, 0x30);
        assert_eq!(wait(array, 0), S_OK);
        assert_eq!(raw, plain[5000..6000]);
        assert_eq!(inflated, plain);
        void(queue, 0x40);
    }

    #[test]
    fn memory_sources_inflate_too() {
        let plain = pattern(70_000);
        let packed = miniz_oxide::deflate::compress_to_vec_zlib(&plain, 6);
        let (queue, array) = (new_queue(1), status_array(1));
        let mut out = vec![0u8; plain.len()];
        let options = ZLIB | MEMORY_SOURCE;
        let r = request(
            options,
            out.as_mut_ptr().cast(),
            out.len(),
            packed.as_ptr().cast(),
            0,
            packed.len(),
        );
        enqueue(queue, &r);
        enqueue_status(queue, array, 0);
        void(queue, 0x30);
        assert_eq!(wait(array, 0), S_OK);
        assert_eq!(out, plain);
    }

    #[test]
    fn statuses_complete_in_order_with_the_first_failure() {
        let contents = pattern(4096);
        let (_dir, file) = file_with(&contents);
        let (queue, array) = (new_queue(0), status_array(3));
        // Requests in flight together run in any order, so none of them
        // shares a destination (failed ones leave theirs undefined).
        let mut buffers = [[0u8; 16]; 5];
        let [failed, failed_too, out, other, bcpack] =
            buffers.each_mut().map(|b| b.as_mut_ptr().cast());

        // Segment 0: a read past the end, then a bad stream; the first wins.
        enqueue(queue, &request(0, failed, 16, file, 4090, 16));
        enqueue(queue, &request(ZLIB, failed_too, 16, file, 0, 16));
        enqueue_status(queue, array, 0);
        // Segment 1: two reads.
        enqueue(queue, &request(0, other, 16, file, 0, 16));
        enqueue(queue, &request(0, out, 16, file, 100, 16));
        enqueue_status(queue, array, 1);
        void(queue, 0x30);
        // Segment 2: a BCPack request (BC7) whose stream is empty fails.
        with_test_tables();
        enqueue(queue, &request(7 << 1, bcpack, 16, file, 0, 0));
        enqueue_status(queue, array, 2);
        void(queue, 0x30);

        assert_eq!(wait(array, 2), INVALID_DATA);
        assert_eq!(result(array, 0), END_OF_FILE);
        assert_eq!(result(array, 1), S_OK);
        assert_eq!(buffers[2], contents[100..116]);
        assert_eq!(buffers[3], contents[..16]);
    }

    #[test]
    fn only_an_honoured_option_stops_a_queue_submitting_itself() {
        assert!(auto_submits(false, AUTO_SUBMIT_DISABLED));
        assert!(auto_submits(true, 0));
        assert!(auto_submits(true, 2));
        assert!(!auto_submits(true, AUTO_SUBMIT_DISABLED));
    }

    #[test]
    fn half_a_queue_submits_itself() {
        let (_dir, file) = file_with(&pattern(64));
        let create: extern "system" fn(*mut c_void, *const QueueDesc, *const Guid, Out) -> HRESULT =
            call(factory(), 0x50);
        let desc = QueueDesc {
            source_type: 0,
            capacity: 4,
            priority: 1,
            name: c"small".as_ptr(),
            options: 1,
        };
        let mut queue = std::ptr::null_mut();
        assert_eq!(create(factory(), &desc, std::ptr::null(), &mut queue), S_OK);
        let array = status_array(1);
        let mut out = [0u8; 16];
        enqueue(queue, &request(0, out.as_mut_ptr().cast(), 16, file, 8, 16));
        enqueue_status(queue, array, 0); // the second of four: no submit needed
        assert_eq!(wait(array, 0), S_OK);
        assert_eq!(out, pattern(64)[8..24]);
    }

    /// Lanes without workers: what `start` picks, and when statuses land.
    fn lanes(staging: u64) -> Lanes {
        Lanes {
            lanes: HashMap::new(),
            next_id: 0,
            next_seq: 0,
            staged: 0,
            staging,
            idle: 0,
            finish_waiters: 0,
            skip_unstartable: false,
            clock: [0; 3],
            now: 0,
            lane_now: [0; 3],
            done: Default::default(),
            refused: 0,
            bcpack: Default::default(),
            pages: 0,
            since: None,
            ordered: false,
            overtaken: [0; 3],
        }
    }

    fn read(lanes: &mut Lanes, id: u64, options: u64, size: u32) {
        let mut r = request(options, std::ptr::null_mut(), 0, std::ptr::null(), 0, 0);
        (r.destination_size, r.source_size) = (size, size);
        let lane = lanes.lanes.get_mut(&id).unwrap();
        lane.unsubmitted.push(Command::Read(QueuedRead::new(r)));
    }

    #[test]
    fn priorities_share_by_bytes_about_tenfold() {
        let mut l = lanes(STAGING);
        l.lanes.insert(0, Lane::new(0, 4096));
        l.lanes.insert(1, Lane::new(1, 4096));
        l.lanes.insert(2, Lane::new(2, 4096)); // real-time: as high
        for _ in 0..400 {
            for id in 0..3 {
                read(&mut l, id, 0, 4096);
            }
        }
        for id in 0..3 {
            l.submit(id);
        }
        let mut started = [0u32; 3];
        for _ in 0..330 {
            let job = l.start().unwrap();
            started[job.lane as usize] += 1;
            l.finish(&job, Ok(()));
        }
        // Normal gets about a tenth of what high and real-time get together.
        assert_eq!(started[1] + started[2], 300, "{started:?}");
        assert_eq!(started[0], 30, "{started:?}");
        assert!(started[1].abs_diff(started[2]) <= 1, "{started:?}");
    }

    #[test]
    fn staging_bounds_compressed_bytes_in_flight() {
        let mut l = lanes(100);
        l.lanes.insert(0, Lane::new(0, 64));
        read(&mut l, 0, ZLIB, 60);
        read(&mut l, 0, ZLIB, 60);
        read(&mut l, 0, 0, 1000); // raw: straight to its destination
        l.submit(0);
        let first = l.start().unwrap();
        // Second compressed read waits for staging (60 + 60 > 100), so the
        // staging-free raw read goes ahead of it rather than stalling.
        let raw = l.start().unwrap();
        assert_eq!((first.staging, raw.staging), (60, 0));
        assert!(l.start().is_none(), "60 + 60 > 100");
        l.finish(&first, Ok(()));
        let second = l.start().unwrap();
        assert_eq!(second.staging, 60);
        // Alone, a request larger than the buffer still runs.
        read(&mut l, 0, ZLIB, 500);
        l.submit(0);
        assert!(l.start().is_none());
        l.finish(&second, Ok(()));
        assert!(l.start().is_some());
    }

    /// Staging mostly held by a running read, a read behind it that does not
    /// fit, and `small` reads in another queue that do: what
    /// `MIX_DSTORAGE_SKIP_UNSTARTABLE=1` changes.
    fn skip_setup(skip: bool, small: usize) -> (Lanes, Job) {
        let mut l = lanes(100);
        l.skip_unstartable = skip;
        for id in 0..3 {
            l.lanes.insert(id, Lane::new(0, 64));
        }
        read(&mut l, 2, ZLIB, 60); // runs, holding 60 of the 100 bytes
        l.submit(2);
        let running = l.start().unwrap();
        read(&mut l, 0, ZLIB, 60); // first in its class: 60 + 60 > 100
        l.submit(0);
        for _ in 0..small {
            read(&mut l, 1, ZLIB, 10);
        }
        l.submit(1);
        (l, running)
    }

    #[test]
    fn a_read_that_does_not_fit_steps_aside_for_one_that_does() {
        let (mut l, _running) = skip_setup(true, 1);
        let job = l.start().unwrap(); // lane 0's 60-byte read came first
        assert_eq!((job.lane, job.staging), (1, 10));
        assert_eq!(l.lanes[&0].reads.len(), 1, "the big read still waits");
        assert_eq!(l.refused, 0, "something started");
    }

    #[test]
    fn a_read_passed_over_eight_times_holds_the_staging_buffer() {
        let (mut l, running) = skip_setup(true, SKIP_LIMIT as usize + 1);
        for _ in 0..SKIP_LIMIT {
            let job = l.start().unwrap();
            assert_eq!(job.lane, 1);
            l.finish(&job, Ok(()));
        }
        assert!(l.start().is_none(), "no more stepping aside");
        assert_eq!(l.refused, 1);
        l.finish(&running, Ok(()));
        let job = l.start().unwrap();
        assert_eq!((job.lane, job.staging), (0, 60));
    }

    #[test]
    fn without_the_switch_a_read_that_does_not_fit_holds_the_staging_buffer() {
        let (mut l, _running) = skip_setup(false, 1);
        assert!(l.start().is_none());
        assert_eq!(l.refused, 1);
    }

    #[test]
    fn reads_without_staging_go_ahead_of_one_waiting_for_it() {
        let mut l = lanes(100);
        l.lanes.insert(0, Lane::new(0, 64));
        l.lanes.insert(1, Lane::new(0, 64));
        let array = status_array(1).cast::<Instance<StatusArray>>();
        add_ref_instance(array);
        // SAFETY: an array we created.
        unsafe { (*array).state.entries[0].store(E_PENDING, Ordering::Release) };
        read(&mut l, 0, ZLIB, 60);
        read(&mut l, 0, ZLIB, 60); // blocks on staging
        read(&mut l, 0, MEMORY_SOURCE | ZLIB, 60); // memory source: 0 staging
        l.lanes
            .get_mut(&0)
            .unwrap()
            .unsubmitted
            .push(Command::Status(Status::new(array, 0)));
        read(&mut l, 1, 0, 16); // raw read on another lane: 0 staging
        l.submit(0);
        l.submit(1);
        let first = l.start().unwrap();
        assert_eq!((first.lane, first.staging), (0, 60));
        // Lane 1 has the lower lane clock (0 < 60), so its raw read goes next,
        // then lane 0's memory-source read, while lane 0's second compressed
        // read still waits for staging.
        let lane1_raw = l.start().unwrap();
        let lane0_mem = l.start().unwrap();
        assert_eq!((lane1_raw.lane, lane1_raw.staging), (1, 0));
        assert_eq!((lane0_mem.lane, lane0_mem.staging), (0, 0));
        assert!(l.start().is_none());
        // Finishing the bypassed reads must not release the status entry ahead
        // of the waiting compressed read.
        l.finish(&lane0_mem, Ok(()));
        assert_eq!(result(array.cast(), 0), E_PENDING);
        l.finish(&first, Ok(()));
        let second = l.start().unwrap();
        assert_eq!((second.lane, second.staging), (0, 60));
        l.finish(&second, Ok(()));
        assert_eq!(result(array.cast(), 0), S_OK);
    }

    #[test]
    fn request_buffers_are_reused() {
        // Well above any test read, so parallel tests do not share it.
        const LEN: usize = 3 << 20;
        let ptr = {
            let mut s = Scratch::new(LEN);
            s[0] = 0x5a;
            s.as_ptr() as usize
        };
        let reused = Scratch::new(LEN - 1024);
        assert_eq!(reused.len(), LEN - 1024);
        assert_eq!(reused.as_ptr() as usize, ptr);
    }

    #[test]
    fn a_status_waits_for_every_earlier_read() {
        let mut l = lanes(STAGING);
        l.lanes.insert(0, Lane::new(0, 64));
        let array = status_array(2).cast::<Instance<StatusArray>>();
        let status = |index| {
            add_ref_instance(array);
            Command::Status(Status::new(array, index))
        };
        read(&mut l, 0, 0, 16);
        read(&mut l, 0, 0, 16);
        l.lanes.get_mut(&0).unwrap().unsubmitted.push(status(0));
        read(&mut l, 0, 0, 16);
        l.lanes.get_mut(&0).unwrap().unsubmitted.push(status(1));
        // SAFETY: an array we created.
        for entry in unsafe { &(*array).state.entries }.iter() {
            entry.store(E_PENDING, Ordering::Release);
        }
        l.submit(0);
        let jobs: Vec<Job> = (0..3).map(|_| l.start().unwrap()).collect();
        // The last read and the first finish; the second then fails.
        l.finish(&jobs[2], Ok(()));
        l.finish(&jobs[0], Ok(()));
        let results = || (result(array.cast(), 0), result(array.cast(), 1));
        assert_eq!(results(), (E_PENDING, E_PENDING));
        l.finish(&jobs[1], Err(INVALID_DATA));
        assert_eq!(results(), (INVALID_DATA, S_OK));
    }

    #[test]
    fn zlib_then_bcpack() {
        with_test_tables();
        let packed = miniz_oxide::deflate::compress_to_vec_zlib(&BC4_STREAM, 6);
        let (_dir, file) = file_with(&packed);
        let (queue, array) = (new_queue(0), status_array(1));
        let mut out = [0u8; 16];
        let options = ZLIB | 4 << 1;
        let mut r = request(options, out.as_mut_ptr().cast(), 16, file, 0, packed.len());
        r.intermediate_size = BC4_STREAM.len() as u32;
        enqueue(queue, &r);
        enqueue_status(queue, array, 0);
        void(queue, 0x30);
        assert_eq!(wait(array, 0), S_OK);
        assert_eq!(out, bc4_blocks());
    }

    /// BCPack tables we made (uniform models; BC4 index pairs: low 3 bits,
    /// next 3 bits), in a folder kept for the test process.
    fn with_test_tables() {
        static DIR: OnceLock<()> = OnceLock::new();
        DIR.get_or_init(|| {
            let mut t = Vec::new();
            for m in 0..128 {
                let g = m / 16;
                for b in 0..9 {
                    let f: u16 = if b < g + 2 { 1 << (15 - g) } else { 0 };
                    t.extend_from_slice(&f.to_le_bytes());
                }
            }
            t.extend([0; 256 + 64 + 256]);
            t.extend((0..64u8).map(|v| (v & 7) | (v >> 3) << 4));
            t.resize(bcpack::TABLES_SIZE, 0);
            let dir = tempfile::tempdir().unwrap().keep();
            std::fs::write(dir.join("tables.bin"), t).unwrap();
            use_bcpack_tables(dir);
        });
    }

    /// Two BC4 blocks from the format's test encoder: endpoints 10, -3 with
    /// indices p -> p & 7, then the same block plus 1 everywhere.
    const BC4_STREAM: [u8; 88] = [
        0, 0, 0, 0, 0, 0, 0, 0, 5, 5, 5, 5, 4, 4, 4, 4, 1, 1, 1, 1, 0x10, 0x10, 0x10, 0x10, 2, 1,
        0, 0, 0, 0, 0, 0, 0, 0, 0x14, 5, 0x20, 0x68, 0xb0, 0xf8, 3, 3, 2, 2, 0x24, 0x24, 0x24,
        0x24, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 4, 4, 4, 4, 0x10, 0x10, 0x10, 0x10, 0, 0, 0, 0,
        0x20, 0x68, 0xb0, 0xf8, 0x24, 0x24, 0x24, 0x24, 0, 0, 0, 0, 0, 0, 0, 0,
    ];

    /// What `BC4_STREAM` unpacks to.
    fn bc4_blocks() -> [u8; 16] {
        let code = [0u64, 2, 3, 4, 5, 6, 7, 1];
        let block = |e0: u64, e1: u64, add: usize| {
            let bits = (0..16).fold(0, |a, p| a | code[(p + add) & 7] << (16 + 3 * p));
            (e0 | e1 << 8 | bits).to_le_bytes()
        };
        let mut out = [0; 16];
        out[..8].copy_from_slice(&block(138, 125, 0));
        out[8..].copy_from_slice(&block(139, 126, 1));
        out
    }

    #[test]
    fn bcpack_requests_unpack_into_the_destination() {
        with_test_tables();
        let mut contents = pattern(100);
        contents.extend_from_slice(&BC4_STREAM);
        let (_dir, file) = file_with(&contents);
        let (queue, array) = (new_queue(0), status_array(1));
        let mut out = [0u8; 16];
        enqueue(
            queue,
            &request(4 << 1, out.as_mut_ptr().cast(), 16, file, 100, 88),
        );
        enqueue_status(queue, array, 0);
        void(queue, 0x30);
        assert_eq!(wait(array, 0), S_OK);
        assert_eq!(out, bc4_blocks());
    }

    #[test]
    fn a_closed_queue_completes_nothing() {
        let (_dir, file) = file_with(&pattern(64));
        let (queue, array) = (new_queue(0), status_array(1));
        let mut out = [0u8; 16];
        enqueue(queue, &request(0, out.as_mut_ptr().cast(), 16, file, 0, 16));
        enqueue_status(queue, array, 0);
        void(queue, 0x40);
        void(queue, 0x30);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(result(array, 0), E_PENDING);
        assert_eq!(out, [0; 16]);
    }

    #[test]
    fn physical_page_destinations() {
        use crate::modules::xmem;
        let mut pages = [0usize; 2];
        let mut n = 2;
        assert_eq!(
            xmem::XMemAllocatePhysicalPages(0, &mut n, pages.as_mut_ptr()),
            1
        );
        // Where the title would see them: a reservation of 64 KiB pages.
        let mapped = xmem::XMemVirtualAlloc(
            std::ptr::null_mut(),
            2 * PAGE,
            0x2000 | 0x2040_0000, // reserve, 64 KiB pages
            0,
            0x04,
        );
        assert!(!mapped.is_null());
        assert_eq!(
            xmem::XMemMapPhysicalPages(mapped, 2, pages.as_ptr()),
            mapped
        );

        let plain = pattern(100);
        let (queue, array) = (new_queue(1), status_array(1));
        let mut r = request(
            PAGE_DESTINATION | MEMORY_SOURCE,
            pages.as_mut_ptr().cast(),
            plain.len(),
            plain.as_ptr().cast(),
            0,
            plain.len(),
        );
        r.page_offset = (PAGE - 40) as u64; // across the page boundary
        enqueue(queue, &r);
        enqueue_status(queue, array, 0);
        void(queue, 0x30);
        assert_eq!(wait(array, 0), S_OK);
        // SAFETY: both pages are mapped read-write.
        let seen = unsafe { std::slice::from_raw_parts(mapped.cast::<u8>().add(PAGE - 40), 100) };
        assert_eq!(seen, plain);
    }
    #[test]
    fn a_page_list_filled_after_its_request_starts() {
        use crate::modules::xmem;
        let (mut given, mut page) = (1usize, [0usize; 1]);
        assert_eq!(
            xmem::XMemAllocatePhysicalPages(0, &mut given, page.as_mut_ptr()),
            1
        );
        let mapped = xmem::XMemVirtualAlloc(
            std::ptr::null_mut(),
            PAGE,
            0x2000 | 0x2040_0000, // reserve, 64 KiB pages
            0,
            0x04,
        );
        assert!(!mapped.is_null());
        assert_eq!(xmem::XMemMapPhysicalPages(mapped, 1, page.as_ptr()), mapped);

        // The title's list, still empty when the request is submitted.
        let list = Box::leak(Box::new([0usize; 1]));
        let at = std::ptr::from_mut(list) as usize;
        let plain = pattern(4096);
        let (queue, array) = (new_queue(1), status_array(1));
        let r = request(
            PAGE_DESTINATION | MEMORY_SOURCE,
            list.as_mut_ptr().cast(),
            plain.len(),
            plain.as_ptr().cast(),
            0,
            plain.len(),
        );
        let number = page[0];
        let filler = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(2));
            // SAFETY: the leaked list, alive for the whole test.
            unsafe { std::ptr::write_volatile(at as *mut usize, number) };
        });
        enqueue(queue, &r);
        enqueue_status(queue, array, 0);
        void(queue, 0x30);
        assert_eq!(wait(array, 0), S_OK);
        filler.join().unwrap();
        // SAFETY: the page is mapped read-write.
        let seen = unsafe { std::slice::from_raw_parts(mapped.cast::<u8>(), plain.len()) };
        assert_eq!(seen, plain);
    }

    #[test]
    fn a_page_list_never_filled_fails_its_request() {
        let list = [0usize; 1];
        let plain = pattern(4096);
        let (queue, array) = (new_queue(1), status_array(1));
        let r = request(
            PAGE_DESTINATION | MEMORY_SOURCE,
            list.as_ptr().cast_mut().cast(),
            plain.len(),
            plain.as_ptr().cast(),
            0,
            plain.len(),
        );
        enqueue(queue, &r);
        enqueue_status(queue, array, 0);
        void(queue, 0x30);
        assert_eq!(wait(array, 0), E_INVALIDARG);
    }
    #[test]
    fn a_queue_that_submits_itself_holds_reads_into_pages() {
        let mut l = lanes(STAGING);
        l.lanes.insert(0, Lane::new(0, 64));
        let array = status_array(1).cast::<Instance<StatusArray>>();
        read(&mut l, 0, PAGE_DESTINATION, 16);
        read(&mut l, 0, 0, 16);
        add_ref_instance(array);
        l.lanes.get_mut(&0).unwrap().unsubmitted.push(Command::Status(Status::new(array, 0)));
        l.submit_as(0, false);
        // Only the plain read starts; the status waits behind the held one.
        let plain = l.start().unwrap();
        assert_eq!(plain.request.options, 0);
        assert!(l.start().is_none());
        l.finish(&plain, Ok(()));
        assert_eq!(l.lanes[&0].held.len(), 2);
        l.submit(0);
        let paged = l.start().unwrap();
        assert_eq!(paged.request.options, PAGE_DESTINATION);
        assert!(l.lanes[&0].held.is_empty());
        assert!(!l.lanes[&0].statuses.is_empty());
        l.finish(&paged, Ok(()));
        assert!(l.lanes[&0].statuses.is_empty());
    }

    /// The sequence of Native-Victory-macOS f28024f6's test (their issue
    /// #550): two auto-submits hold a page read and two status entries
    /// while plain reads queued later run, one of them failing.
    /// Reads by (sequence number, size) in start order, the two status
    /// results, and [`Lanes::overtaken`].
    type Outcome = (Vec<(u64, u32)>, (HRESULT, HRESULT), [u64; 3]);

    fn held_auto_submits(ordered: bool) -> Outcome {
        let mut l = lanes(STAGING);
        l.ordered = ordered;
        l.lanes.insert(0, Lane::new(0, 64));
        let array = status_array(2).cast::<Instance<StatusArray>>();
        let status = |index| {
            add_ref_instance(array);
            // SAFETY: an array we created.
            unsafe { (*array).state.entries[index as usize].store(E_PENDING, Ordering::Release) };
            Command::Status(Status::new(array, index))
        };
        let results = || (result(array.cast(), 0), result(array.cast(), 1));
        let mut started = Vec::new();
        // Batch 1 submits itself: a page read and status 0 are held, plain
        // read A runs.
        read(&mut l, 0, PAGE_DESTINATION, 16);
        read(&mut l, 0, 0, 16);
        l.lanes.get_mut(&0).unwrap().unsubmitted.push(status(0));
        l.submit_as(0, false);
        let a = l.start().unwrap();
        started.push((a.seq, a.request.destination_size));
        l.finish(&a, Ok(()));
        assert_eq!(result(array.cast(), 0), E_PENDING);
        // Batch 2 submits itself before the title's Submit: plain read B
        // runs and fails, status 1 is held, plain read C waits.
        read(&mut l, 0, 0, 32);
        l.lanes.get_mut(&0).unwrap().unsubmitted.push(status(1));
        read(&mut l, 0, 0, 64);
        l.submit_as(0, false);
        let b = l.start().unwrap();
        started.push((b.seq, b.request.destination_size));
        l.finish(&b, Err(INVALID_DATA));
        assert_eq!(results(), (E_PENDING, E_PENDING));
        // The title's Submit; then every read runs.
        l.submit(0);
        while let Some(job) = l.start() {
            started.push((job.seq, job.request.destination_size));
            l.finish(&job, Ok(()));
        }
        (started, results(), l.overtaken)
    }

    /// mac: with `MIX_DSTORAGE_ORDER=1` (Native-Victory-macOS
    /// f28024f6), the held page read starts ahead of plain read C, queued
    /// after it, and each status entry reports its own segment: status 0
    /// `S_OK`, status 1 plain read B's failure.
    #[test]
    fn held_auto_submits_keep_sequence_order_status_boundaries_and_errors() {
        let (started, results, overtaken) = held_auto_submits(true);
        // Sequence numbers in enqueue order: page 0, A 1, status 0 2, B 3,
        // status 1 4, C 5.
        assert_eq!(started, [(1, 16), (3, 32), (0, 16), (5, 64)]);
        assert_eq!(results, (S_OK, INVALID_DATA), "status 0 must not take segment 1's failure");
        // One Submit released one read and two status entries held behind
        // later reads.
        assert_eq!(overtaken, [1, 1, 2]);
    }

    /// mac: without the switch (as before), the held page read and status
    /// entries are numbered at the Submit: the page read starts after
    /// plain read C, and status 0 reports read B's failure while status 1,
    /// whose segment it is, reports `S_OK`. The counters see the same.
    #[test]
    fn held_auto_submits_go_behind_later_reads_without_the_switch() {
        let (started, results, overtaken) = held_auto_submits(false);
        assert_eq!(started, [(0, 16), (1, 32), (2, 64), (3, 16)]);
        assert_eq!(results, (INVALID_DATA, S_OK));
        assert_eq!(overtaken, [1, 1, 2]);
    }

    #[test]
    fn a_page_list_the_title_changes_before_its_submit() {
        use crate::modules::xmem;
        let (mut given, mut pages) = (2usize, [0usize; 2]);
        assert_eq!(
            xmem::XMemAllocatePhysicalPages(0, &mut given, pages.as_mut_ptr()),
            1
        );
        let mapped = xmem::XMemVirtualAlloc(
            std::ptr::null_mut(),
            2 * PAGE,
            0x2000 | 0x2040_0000, // reserve, 64 KiB pages
            0,
            0x04,
        );
        assert!(!mapped.is_null());
        assert_eq!(xmem::XMemMapPhysicalPages(mapped, 2, pages.as_ptr()), mapped);
        // The title's page table: still the page's previous owner when the
        // request is enqueued, the right page by its Submit.
        let mut list = [pages[0]];
        let plain = pattern(4096);
        let create: extern "system" fn(*mut c_void, *const QueueDesc, *const Guid, Out) -> HRESULT =
            call(factory(), 0x50);
        let desc = QueueDesc {
            source_type: 0,
            capacity: 4,
            priority: 1,
            name: c"pages".as_ptr(),
            options: 1,
        };
        let mut queue = std::ptr::null_mut();
        assert_eq!(create(factory(), &desc, std::ptr::null(), &mut queue), S_OK);
        let array = status_array(1);
        let r = request(
            PAGE_DESTINATION | MEMORY_SOURCE,
            list.as_mut_ptr().cast(),
            plain.len(),
            plain.as_ptr().cast(),
            0,
            plain.len(),
        );
        enqueue(queue, &r);
        let mut out = [0u8; 16];
        enqueue(queue, &request(MEMORY_SOURCE, out.as_mut_ptr().cast(), 16, plain.as_ptr().cast(), 0, 16));
        // Half of four: the queue submitted itself. Time for a read started
        // then to land in the old page.
        std::thread::sleep(std::time::Duration::from_millis(50));
        // SAFETY: the list outlives the request, which reads it when it runs.
        unsafe { std::ptr::write_volatile(list.as_mut_ptr(), pages[1]) };
        enqueue_status(queue, array, 0);
        void(queue, 0x30);
        assert_eq!(wait(array, 0), S_OK);
        assert_eq!(out, plain[..16]);
        // SAFETY: both pages are mapped read-write.
        let (first, second) = unsafe {
            (
                std::slice::from_raw_parts(mapped.cast::<u8>(), plain.len()),
                std::slice::from_raw_parts(mapped.cast::<u8>().add(PAGE), plain.len()),
            )
        };
        assert_eq!(second, plain);
        assert!(first.iter().all(|&b| b == 0), "the old page was written");
    }

    #[test]
    fn zlib_into_pages_in_place_and_across_allocations() {
        use crate::modules::xmem;
        let allocate = |n: usize| {
            let (mut pages, mut given) = (vec![0usize; n], n);
            assert_eq!(
                xmem::XMemAllocatePhysicalPages(0, &mut given, pages.as_mut_ptr()),
                1
            );
            pages
        };
        let (a, b) = (allocate(3), allocate(1));
        let plain = pattern(2 * PAGE + 100);
        let packed = miniz_oxide::deflate::compress_to_vec_zlib(&plain, 6);
        // One allocation's pages in order (one window), then pages of two
        // (through a buffer), both from 50 bytes into the first.
        let mut destinations = [a.clone(), vec![a[0], a[1], b[0]]];
        let (queue, array) = (new_queue(1), status_array(1));
        for pages in &mut destinations {
            let mut r = request(
                ZLIB | PAGE_DESTINATION | MEMORY_SOURCE,
                pages.as_mut_ptr().cast(),
                plain.len(),
                packed.as_ptr().cast(),
                0,
                packed.len(),
            );
            r.page_offset = 50;
            enqueue(queue, &r);
        }
        enqueue_status(queue, array, 0);
        void(queue, 0x30);
        assert_eq!(wait(array, 0), S_OK);
        for pages in &destinations {
            let mapped = xmem::XMemVirtualAlloc(
                std::ptr::null_mut(),
                3 * PAGE,
                0x2000 | 0x2040_0000, // reserve, 64 KiB pages
                0,
                0x04,
            );
            assert!(!mapped.is_null());
            assert_eq!(
                xmem::XMemMapPhysicalPages(mapped, 3, pages.as_ptr()),
                mapped
            );
            // SAFETY: all three pages are mapped read-write.
            let seen = unsafe { std::slice::from_raw_parts(mapped.cast::<u8>(), 3 * PAGE) };
            assert!(seen[..50].iter().all(|&b| b == 0));
            assert_eq!(seen[50..50 + plain.len()], plain);
            assert_eq!(
                xmem::XMemMapPhysicalPages(mapped, 3, std::ptr::null()),
                mapped
            );
        }
        assert_eq!(xmem::XMemFreePhysicalPages(3, a.as_ptr()), 1);
        assert_eq!(xmem::XMemFreePhysicalPages(1, b.as_ptr()), 1);
    }
}
