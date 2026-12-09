//! mac: the title-memory page table on Metal (`VICTORY_GPU=metal`), to the
//! contract of `victory_shader::emit` ("Title memory"): per 64 KiB page
//! below 2^40, the resource-heap index of a pair of raw views (SRV, then
//! UAV) of the memory holding the page, and the low dword of that memory's
//! title address; level 1 names a block of pages per 256 MiB region.
//!
//! On Metal the memory holding a page is title memory itself, through its
//! wrap (`super::memory`): the GPU reads and writes it with no copy, so
//! nothing is brought up to date before a submission or copied back after
//! one, and the written-pages bitmap shaders mark is scratch nobody reads
//! ([`bitmap`]). Each wrap has an id; each view heap's twin keeps a pair of
//! entries per id after the title's slots (`first + 2 id`, both the wrap's
//! GPU address and length) and the null pair after them, and has a table
//! ([`Table`]) naming them. Which wrap holds each page changes as wraps
//! come and go ([`added`], [`unmap`], under the wraps' lock), and every
//! table is written in place then: a page's entry changes only where memory
//! was committed or released, which no GPU work in flight reads.
//!
//! A page is named only where a title buffer draws and dispatches use
//! covers it (one with a view in a heap, a root view, a root address read
//! as user data), or a window made for such an address outside buffers
//! ([`name_holding`]): the memory the D3D12 path makes copies of
//! (`crate::shadow`, on first use). Other memory reads 0 and takes no
//! writes, as there. Naming whole commits, then every buffer, would let
//! shaders following stale or garbage pointers overwrite the title's own data.
//!
//! A registered title buffer's pages are named for as long as it is
//! registered (`crate::shadow::register`, [`buffer_released`]); a root
//! address outside every one of them gets a window of the pages it touches,
//! and a window is kept only while addresses in it keep being named: one
//! nothing names for `idle` frames is dropped and its pages read missing
//! ([`age`]). Windows used to be 4 MiB and kept for the run, so about 20,000
//! descriptor writes a frame named all 12.7 GB of the title's memory within
//! seconds, and no wrap could leave the GPU's reach (`crate::metal_residency`
//! found no candidates). A stale root address now costs a page, not 4 MiB, and
//! only while it is asked for.
//!
//! shortcut: a page two wraps share is the one's that holds more of it, as
//! with the D3D12 path's copies; the other's part reads as missing.
//! shortcut: a named page is named whole and its view is its wrap's: a
//! buffer's 64 KiB pages are reachable, not just its bytes.
//! shortcut: at most [`IDS`] wraps and `CAPACITY` 256 MiB regions are
//! named; past that, memory reads as missing.

use std::sync::atomic::{AtomicU16, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use victory_formats::pagetable::{BLOCK, CAPACITY, LEVEL1};
use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree};

use super::Handle;
use crate::descriptor::metal::Entry;

mod read_feedback;
pub(crate) use read_feedback::{bvh_only as bvh_read_feedback_only, on as read_feedback_on};

/// Shader-visible mappings at `address` and the following pages, without
/// refreshing an expired entry as a normal resource bind would.
pub(crate) fn probe_named_pages(address: u64, count: u32) -> u64 {
    let mut owners = owners();
    let first = address >> PAGE_SHIFT;
    (0..count.min(64)).fold(0, |mask, index| {
        let page = first + u64::from(index);
        let visible = owners.entry(page, false).is_some_and(|entry| owners.gpu_name(entry).is_some());
        mask | (u64::from(visible) << index)
    })
}

#[derive(Debug)]
pub(crate) struct PageSnapshot {
    pub named: bool,
    pub covered: bool,
    pub expired: bool,
    pub wrap: Option<(u64, u64)>,
    pub wrap_bytes: u64,
}

/// Snapshot the page table at readback time, without pinning or refreshing a wrap.
pub(crate) fn probe_page_owner(address: u64) -> Option<PageSnapshot> {
    if address >= TOP {
        return None;
    }
    let mut o = owners();
    let entry = o.entry(address >> PAGE_SHIFT, false)?;
    let owner = o.owner(entry);
    let wrap = (owner & OWNER_ID).checked_sub(1)
        .and_then(|id| o.ids.get(id as usize).copied().flatten())
        .map(|named| (named.va, named.len));
    Some(PageSnapshot {
        named: o.gpu_name(entry).is_some(),
        covered: o.covered(entry),
        expired: owner & EXPIRED_WINDOW != 0,
        wrap,
        wrap_bytes: owner >> 32,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SampledBvhPage {
    Unchanged,
    Published,
    Retained,
}

/// Keep one already wrapped page after a validated BVH readback.
pub(crate) fn repair_sampled_bvh_page(page: u64) -> SampledBvhPage {
    use SampledBvhPage::{Published, Retained, Unchanged};
    const HOLD_FRAMES: u64 = 96;
    if !(WINDOW..TOP).contains(&page) || !page.is_multiple_of(WINDOW) {
        return Unchanged;
    }
    let Some(id) = super::memory::touch_shader_page(page) else { return Unchanged };
    let frame = crate::frame::current();
    let keep_until = frame.saturating_add(HOLD_FRAMES);
    let mut o = owners();
    let Some(entry) = o.entry(page >> PAGE_SHIFT, false) else { return Unchanged };
    let owner = o.owner(entry);
    if owner & OWNER_ID != u64::from(id + 1) || owner >> 32 != WINDOW {
        return Unchanged;
    }
    if !o.covered(entry) {
        if owner & READ_WINDOW != 0 {
            return Unchanged;
        }
        o.windows.insert(page, Window { len: WINDOW, last: frame, keep_until });
        o.cover(page, WINDOW, 1);
        return Published;
    }
    // The ordinary miss handler can publish a page before the readback lands.
    // Keep its single-page window without extending a larger binding.
    if let Some(window) = o.windows.get_mut(&page).filter(|w| w.len == WINDOW) {
        window.keep_until = window.keep_until.max(keep_until);
        return Retained;
    }
    Unchanged
}

/// Wraps a table can name.
pub(crate) const IDS: u32 = 1 << 18;
/// Entries a view heap's twin keeps after the title's slots: a pair per
/// id, then the null pair.
pub(crate) const PAIR_ENTRIES: u32 = 2 * IDS + 2;
/// A window's least extent: one page, the one an address outside every
/// registered buffer falls in.
const WINDOW: u64 = 1 << PAGE_SHIFT;
/// A window's most: as much as the D3D12 path's copies name for one address,
/// for a root view that spans more than a page.
const WINDOW_MAX: u64 = 4 << 20;
/// A table's dwords: level 1, then the null block and `CAPACITY` more, two
/// dwords an entry.
const TABLE_DWORDS: usize = LEVEL1 + (CAPACITY + 1) * BLOCK * 2;
/// The written-pages bitmap: a bit per entry of every block.
const BITMAP_BYTES: usize = ((CAPACITY + 1) * BLOCK / 8).next_multiple_of(1 << 16);
pub(crate) const PAGE_SHIFT: u32 = 16;
const TOP: u64 = 1 << 40;

/// Memory of ours the GPU reads: committed, zeroed, wrapped.
pub(crate) struct Ours {
    pub(crate) at: *mut u8,
    handle: Handle,
    pub(crate) gpu: u64,
}

// SAFETY: plain memory of ours and a retained Metal object.
unsafe impl Send for Ours {}
// SAFETY: as above.
unsafe impl Sync for Ours {}

impl Ours {
    /// The wrap's handle.
    pub(crate) fn handle(&self) -> Handle {
        self.handle
    }

    pub(crate) fn new(bytes: usize) -> Option<Ours> {
        let m = super::metal()?;
        // SAFETY: a fresh, zeroed allocation of ours.
        let at = unsafe { VirtualAlloc(std::ptr::null(), bytes, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) }.cast::<u8>();
        if at.is_null() {
            return None;
        }
        match m.wrap(at, bytes) {
            Some(w) => {
                // The page tables, the bitmap and the write marks are reached
                // through heap slots nothing resolves again: always resident.
                super::budget::permanent(w.handle);
                Some(Ours { at, handle: w.handle, gpu: w.gpu })
            }
            None => {
                // SAFETY: ours, unused.
                unsafe { VirtualFree(at.cast(), 0, MEM_RELEASE) };
                None
            }
        }
    }
}

impl Drop for Ours {
    // The GPU may still read it: released and freed frames on.
    fn drop(&mut self) {
        super::memory::bury(self.handle);
        super::memory::bury_memory(self.at);
    }
}

/// A view heap twin's page table: its dwords, and where the twin's pairs
/// start among its entries.
pub(crate) struct Table {
    dwords: Ours,
    entries: *mut Entry,
    first: u32,
}

// SAFETY: plain memory, written only under [`OWNERS`]' lock; the entries
// outlive the table's registration ([`forget`]).
unsafe impl Send for Table {}
// SAFETY: as above.
unsafe impl Sync for Table {}

/// The heap index of wrap `id`'s pair (its raw SRV; the UAV is next) in a
/// view heap twin whose pairs start at `first`, else of its null pair.
pub(crate) fn pair_index_of(first: u32, id: Option<u32>) -> u32 {
    match id {
        Some(id) if id < IDS => first + 2 * id,
        _ => first + 2 * IDS,
    }
}

impl Table {
    /// Where this table's pairs start in its view heap twin.
    pub(crate) fn first(&self) -> u32 {
        self.first
    }

    /// The table's GPU address (the root SRV `t0` in the memory space).
    pub(crate) fn gpu(&self) -> u64 {
        self.dwords.gpu
    }

    /// The heap index of wrap `id`'s pair (its raw SRV; the UAV is next),
    /// or of the null pair, which reads 0 and takes no writes.
    pub(crate) fn pair_index(&self, id: Option<u32>) -> u32 {
        pair_index_of(self.first, id)
    }

    fn null(&self) -> u32 {
        self.first + 2 * IDS
    }

    fn set(&self, at: usize, value: u32) {
        debug_assert!(at < TABLE_DWORDS);
        // SAFETY: inside the table.
        unsafe { self.dwords.at.cast::<u32>().add(at).write_volatile(value) };
    }

    /// Entry `entry` (block × BLOCK + page) names wrap `id` at title
    /// address `va`, or nothing.
    fn name(&self, entry: usize, owner: Option<(u32, u64, bool)>) {
        let (index, low) = owner.map_or((self.null(), 0), |(id, va, read_only)| {
            let flag = if read_only { victory_shader::emit::METAL_READ_ONLY_PAGE } else { 0 };
            ((self.first + 2 * id) | flag, va as u32)
        });
        self.set(LEVEL1 + 2 * entry, index);
        self.set(LEVEL1 + 2 * entry + 1, low);
    }

    /// Id `id`'s pair: `len` bytes at GPU address `gpu` (0: null).
    fn pair(&self, id: u32, gpu: u64, len: u64) {
        let view = crate::descriptor::metal::stand_in_default();
        let e = if gpu == 0 {
            Entry { gpu: 0, view, metadata: 0 }
        } else {
            Entry { gpu, view, metadata: len.min(u64::from(u32::MAX)) }
        };
        // SAFETY: the twin keeps PAIR_ENTRIES entries from `first`.
        unsafe {
            crate::descriptor::metal::write_entry(self.entries.add((self.first + 2 * id) as usize), e);
            crate::descriptor::metal::write_entry(self.entries.add((self.first + 2 * id + 1) as usize), e);
        }
    }
}

/// A wrap the tables name.
#[derive(Clone, Copy)]
struct Named {
    va: u64,
    gpu: u64,
    len: u64,
    /// True once at least one page owned by this wrap was exposed in a page table.
    exposed: bool,
}

/// One block's pages past the null block: who holds each, and how many
/// buffers and windows cover it.
struct Block {
    /// 0 none, else (wrap id + 1), the expired-window bit, and bytes held << 32.
    owner: Box<[u64]>,
    covered: Box<[u32]>,
}

/// A window made for a root address outside every registered buffer: the
/// pages it touches, and the frame an address in it was last named.
struct Window {
    len: u64,
    last: u64,
    keep_until: u64,
}

const EXPIRED_WINDOW: u64 = 1 << 31;
const READ_WINDOW: u64 = 1 << 30;
const OWNER_ID: u64 = READ_WINDOW - 1;

/// Which wrap holds each page, the same for every table.
struct Owners {
    /// The block of each 256 MiB region (0: none).
    level1: Vec<u32>,
    blocks: Vec<Block>,
    /// Windows made for root addresses outside buffers, by start.
    windows: std::collections::BTreeMap<u64, Window>,
    /// Read-only pages and the last frame shaders requested them, by entry.
    read_windows: std::collections::BTreeMap<usize, u64>,
    /// Title buffers named, by (start, length).
    named: std::collections::BTreeSet<(u64, u64)>,
    /// Wraps by id, and the ids free (FIFO so a freshly unmapped id is not
    /// reused immediately).
    ids: Vec<Option<Named>>,
    free: std::collections::VecDeque<u32>,
    tables: Vec<Weak<Table>>,
}

/// Lock-free reverse map from 1-based block index to 256 MiB region index,
/// so [`drain_bitmap`] can convert set bits to title addresses without locking
/// [`OWNERS`].
static BLOCK_REGION: [AtomicU16; CAPACITY + 1] = [const { AtomicU16::new(0) }; CAPACITY + 1];
static BLOCK_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Lock-free 2 MiB bitset of covered 64 KiB pages below `TOP` (`1 << 24` pages),
/// updated under [`OWNERS`] in `Owners::cover` so `name_holding` skips locking
/// `OWNERS` for already-covered pages (called on every mirrored buffer view).
const COVERED_WORDS: usize = (1 << 24) / 64;
static COVERED: OnceLock<Box<[AtomicU64]>> = OnceLock::new();

/// The same sized bitset of pages an address was named in since [`age`] last
/// looked, so a covered page's window keeps its age without locking [`OWNERS`]
/// on the way a mirrored descriptor takes.
static USED: OnceLock<Box<[AtomicU64]>> = OnceLock::new();

fn covered_bits() -> &'static [AtomicU64] {
    COVERED.get_or_init(|| (0..COVERED_WORDS).map(|_| AtomicU64::new(0)).collect())
}

fn used_bits() -> &'static [AtomicU64] {
    USED.get_or_init(|| (0..COVERED_WORDS).map(|_| AtomicU64::new(0)).collect())
}

/// An address covered now was named again: the window it falls in is in use.
#[inline]
fn mark_used(address: u64) {
    let page = (address >> PAGE_SHIFT) as usize;
    if let Some(bits) = USED.get()
        && page < (1 << 24)
    {
        bits[page >> 6].fetch_or(1u64 << (page & 63), Ordering::Relaxed);
    }
}

#[inline]
fn is_page_covered(address: u64) -> bool {
    let page = (address >> PAGE_SHIFT) as usize;
    let Some(bits) = COVERED.get() else { return false };
    (bits[page >> 6].load(Ordering::Acquire) & (1u64 << (page & 63))) != 0
}

/// Refresh the age of a page-aligned range after checking its coverage.
fn refresh_covered_range(start: u64, len: u64) -> bool {
    let Some(covered) = COVERED.get() else { return false };
    let first = (start >> PAGE_SHIFT) as usize;
    let stop = ((start + len) >> PAGE_SHIFT) as usize;
    let words = || (first / 64..=(stop - 1) / 64).map(|word| {
        let begin = word * 64;
        let low = first.saturating_sub(begin);
        let high = (stop - begin).min(64);
        let mask = (u64::MAX << low) & (u64::MAX >> (64 - high));
        (word, mask)
    });
    if !words().all(|(word, mask)| covered[word].load(Ordering::Acquire) & mask == mask) {
        return false;
    }
    if let Some(used) = USED.get() {
        for (word, mask) in words() {
            used[word].fetch_or(mask, Ordering::Relaxed);
        }
    }
    true
}

/// Whether any 64 KiB page of `[va, va + len)` is named in a page table now:
/// a shader may compute an address there, so memory holding those pages must
/// stay in the GPU residency set (`crate::metal_residency`).
pub(crate) fn any_covered(va: u64, len: u64) -> bool {
    let end = va.saturating_add(len).min(TOP);
    if len == 0 || va >= end {
        return false;
    }
    let (first, last) = (va >> PAGE_SHIFT, (end - 1) >> PAGE_SHIFT);
    (first..=last).any(|page| is_page_covered(page << PAGE_SHIFT))
}

static OWNERS: Mutex<Owners> = Mutex::new(Owners {
    level1: Vec::new(),
    blocks: Vec::new(),
    windows: std::collections::BTreeMap::new(),
    read_windows: std::collections::BTreeMap::new(),
    named: std::collections::BTreeSet::new(),
    ids: Vec::new(),
    free: std::collections::VecDeque::new(),
    tables: Vec::new(),
});

fn owners() -> std::sync::MutexGuard<'static, Owners> {
    let mut o = OWNERS.lock().unwrap_or_else(|e| e.into_inner());
    if o.level1.is_empty() {
        o.level1 = vec![0; LEVEL1];
    }
    o
}

/// The pages `[va, va + len)` touches below 2^40, each with the bytes of it
/// the range holds.
fn pages(va: u64, len: u64) -> impl Iterator<Item = (u64, u32)> {
    let end = va.saturating_add(len).min(TOP);
    let (first, last) = (va >> PAGE_SHIFT, end.saturating_sub(1) >> PAGE_SHIFT);
    (first..=last).filter(move |_| va < end).map(move |page| {
        let (start, stop) = ((page << PAGE_SHIFT).max(va), ((page + 1) << PAGE_SHIFT).min(end));
        (page, (stop - start) as u32)
    })
}

impl Owners {
    fn live(&self) -> impl Iterator<Item = Arc<Table>> + '_ {
        self.tables.iter().filter_map(Weak::upgrade)
    }

    /// Page `page`'s entry (block × BLOCK + page in block), its block made
    /// if `make`.
    fn entry(&mut self, page: u64, make: bool) -> Option<usize> {
        let region = (page >> 12) as usize;
        let mut block = self.level1[region];
        if block == 0 {
            if !make {
                return None;
            }
            if self.blocks.len() >= CAPACITY {
                return None;
            }
            self.blocks.push(Block { owner: vec![0; BLOCK].into_boxed_slice(), covered: vec![0; BLOCK].into_boxed_slice() });
            block = self.blocks.len() as u32;
            BLOCK_REGION[block as usize].store(region as u16, Ordering::Release);
            BLOCK_COUNT.store(block as usize, Ordering::Release);
            self.level1[region] = block;
            for t in self.live() {
                t.set(region, block);
            }
        }
        Some(block as usize * BLOCK + (page as usize & (BLOCK - 1)))
    }

    fn owner(&self, entry: usize) -> u64 {
        self.blocks[entry / BLOCK - 1].owner[entry % BLOCK]
    }

    fn covered(&self, entry: usize) -> bool {
        self.blocks[entry / BLOCK - 1].covered[entry % BLOCK] != 0
    }

    /// Whether a buffer or window covers the page of `address`.
    #[cfg(test)]
    fn covered_at(&self, address: u64) -> bool {
        let page = address >> PAGE_SHIFT;
        let block = self.level1.get((page >> 12) as usize).copied().unwrap_or(0);
        block != 0 && self.covered(block as usize * BLOCK + (page as usize & (BLOCK - 1)))
    }

    /// What the tables name at `entry`: its owner, where the page is covered.
    fn named(&self, entry: usize) -> Option<(u32, u64)> {
        self.gpu_name(entry).and_then(|(id, va, read_only)| (!read_only).then_some((id, va)))
    }

    fn gpu_name(&self, entry: usize) -> Option<(u32, u64, bool)> {
        let word = self.owner(entry);
        let read_only = !self.covered(entry);
        if word == 0 || (read_only && word & READ_WINDOW == 0) {
            return None;
        }
        let id = (word & OWNER_ID) as u32 - 1;
        self.ids[id as usize].map(|n| (id, n.va, read_only))
    }

    fn can_recover(&self, entry: usize) -> bool {
        self.covered(entry) || self.owner(entry) & EXPIRED_WINDOW != 0
    }

    fn expire_window(&mut self, start: u64, len: u64, retain_authorization: bool) {
        if retain_authorization {
            for (page, _) in pages(start, len) {
                let Some(entry) = self.entry(page, false) else { continue };
                if self.named(entry).is_some() {
                    self.blocks[entry / BLOCK - 1].owner[entry % BLOCK] |= EXPIRED_WINDOW;
                }
            }
        }
        self.windows.remove(&start);
        self.cover(start, len, -1);
    }

    fn own(&mut self, entry: usize, owner: Option<(u32, u32)>) {
        if self.owner(entry) & READ_WINDOW != 0 {
            self.read_windows.remove(&entry);
        }
        let word = owner.map_or(0, |(id, bytes)| u64::from(id + 1) | u64::from(bytes) << 32);
        self.blocks[entry / BLOCK - 1].owner[entry % BLOCK] = word;
        self.update_name(entry);
    }

    fn update_name(&mut self, entry: usize) {
        let named = self.gpu_name(entry);
        if let Some((id, _, _)) = named
            && let Some(Some(n)) = self.ids.get_mut(id as usize)
        {
            n.exposed = true;
        }
        for t in self.live() {
            t.name(entry, named);
        }
    }

    /// Adds `delta` to the cover of the pages `[start, start + len)` touches,
    /// naming or unnaming those it changes.
    fn cover(&mut self, start: u64, len: u64, delta: i32) {
        for (page, _) in pages(start, len) {
            let Some(entry) = self.entry(page, delta > 0) else { continue };
            let count = &mut self.blocks[entry / BLOCK - 1].covered[entry % BLOCK];
            let before = *count != 0;
            *count = count.saturating_add_signed(delta);
            let after = *count != 0;
            if before != after {
                let bits = covered_bits();
                let p = page as usize;
                let mask = 1u64 << (p & 63);
                if after {
                    bits[p >> 6].fetch_or(mask, Ordering::Release);
                } else {
                    bits[p >> 6].fetch_and(!mask, Ordering::Release);
                }
                self.update_name(entry);
            }
        }
    }
}

/// Bytes of pages unnamed since the run began, by an aged window (and, in
/// time, by a sweep taking a wrap out of the GPU's reach).
static UNNAMED: AtomicU64 = AtomicU64::new(0);

/// A title buffer of `len` bytes at `start` is used: its pages are named for
/// as long as it is registered (`crate::shadow::register`), which is what
/// `name_holding` finds, and only for a registered buffer.
pub(crate) fn name_buffer(start: u64, len: u64) {
    let mut o = owners();
    if o.named.insert((start, len)) {
        o.cover(start, len, 1);
        drop(o);
        // A shader may compute an address in it now: the memory holding those
        // pages goes back into the GPU residency set first.
        super::memory::reachable(start, len);
    }
}

/// A title buffer was released (`crate::shadow::unregister`): its pages,
/// if it was named, no longer.
pub(crate) fn buffer_released(start: u64, len: u64) {
    let mut o = owners();
    if o.named.remove(&(start, len)) {
        o.cover(start, len, -1);
    }
}

/// Names the memory draws use at `address` (`len` bytes), as the D3D12 path
/// copies it on first use: the title buffer holding it, whose pages are named
/// while it is registered, else a window of the pages the range touches (one
/// page at the least, [`WINDOW_MAX`] at the most), kept only while addresses
/// in it keep being named ([`age`]).
pub(crate) fn name_holding(address: u64, len: u64) {
    static COMPLETE: OnceLock<bool> = OnceLock::new();
    let complete = len > 1 && *COMPLETE.get_or_init(|| {
        let enabled = crate::switch::on("VICTORY_METAL_NAME_BUFFER_RANGES");
        if enabled {
            tracing::info!("Metal names every page in a declared buffer range");
        }
        enabled
    });
    name_holding_range(address, len, complete);
}

/// A validated resource extent may span several ordinary page windows.
pub(crate) fn name_complete_holding(address: u64, len: u64) {
    let Some(end) = address.checked_add(len).filter(|&end| end <= TOP) else { return };
    let mut start = address;
    while start < end {
        let window = start & !(WINDOW - 1);
        let next = end.min(window + WINDOW_MAX);
        name_holding_range(start, next - start, true);
        start = next;
    }
}

fn name_holding_range(address: u64, len: u64, complete: bool) {
    if !(0x10000..TOP).contains(&address) {
        return;
    }
    let first_covered = is_page_covered(address);
    if first_covered && !complete {
        // Still named: the window it falls in is in use this age.
        mark_used(address);
        return;
    }
    let start = address & !(WINDOW - 1);
    let end = address.saturating_add(len.max(1)).min(TOP).max(start + WINDOW);
    let want = (end.next_multiple_of(WINDOW) - start).min(WINDOW_MAX);
    if first_covered && refresh_covered_range(start, want) {
        return;
    }
    if let Some((start, len)) = crate::shadow::buffer_holding(address, len) {
        name_buffer(start, len);
        return;
    }
    let frame = crate::frame::current();
    let mut o = owners();
    let had = o.windows.get(&start).map(|w| w.len);
    let added_from = match had {
        Some(len) if len >= want => {
            if let Some(w) = o.windows.get_mut(&start) {
                w.last = frame;
            }
            None
        }
        Some(len) => {
            // The same window, asked for more of it: name only the rest.
            o.cover(start + len, want - len, 1);
            if let Some(w) = o.windows.get_mut(&start) {
                w.len = want;
                w.last = frame;
                w.keep_until = 0;
            }
            complete.then_some(len)
        }
        None => {
            o.windows.insert(start, Window { len: want, last: frame, keep_until: 0 });
            o.cover(start, want, 1);
            Some(0)
        }
    };
    drop(o);
    if let Some(from) = added_from {
        // A shader may compute an address in these pages now: the memory
        // holding them goes back into the GPU residency set first.
        super::memory::reachable(start + from, want - from);
        if from != 0 {
            static EXTENSIONS: AtomicU64 = AtomicU64::new(0);
            if EXTENSIONS.fetch_add(1, Ordering::Relaxed) < 8 {
                tracing::info!(frame, start, previous_bytes = from, bytes = want,
                    "metal extended a shared buffer page window");
            }
        }
    }
}

/// Drops the windows no address has been named in for `idle` frames: their
/// pages are unnamed (`cover` with -1, so the tables name them nothing and
/// they read as missing), and the next address named in one makes it again.
/// Returns how many went. A window named since the last call keeps its age.
pub(crate) fn age(frame: u64, idle: u64) -> usize {
    if idle == 0 {
        return 0;
    }
    let bits = used_bits();
    let mut o = owners();
    let starts: Vec<u64> = o.windows.keys().copied().collect();
    let mut dropped = 0;
    for start in starts {
        let Some(w) = o.windows.get(&start) else { continue };
        let (len, last) = (w.len, w.last);
        if frame < w.keep_until || frame.saturating_sub(last) < idle {
            continue;
        }
        // Whether any of its pages was named again since the last look; the
        // bits are cleared either way so the next age starts fresh.
        let (first, stop) = ((start >> PAGE_SHIFT) as usize, ((start + len) >> PAGE_SHIFT) as usize);
        let mut used = false;
        for page in first..stop {
            let mask = 1u64 << (page & 63);
            if bits[page >> 6].fetch_and(!mask, Ordering::AcqRel) & mask != 0 {
                used = true;
            }
        }
        if used {
            if let Some(w) = o.windows.get_mut(&start) {
                w.last = frame;
            }
            continue;
        }
        o.expire_window(start, len, recover_page_misses());
        UNNAMED.fetch_add(len, Ordering::Relaxed);
        dropped += 1;
    }
    dropped
}

/// Whether a page table names the page of `address` now (a test's eye on
/// [`Owners::named`]).
#[cfg(test)]
pub(crate) fn named_at(address: u64) -> bool {
    let mut o = owners();
    let Some(entry) = o.entry(address >> PAGE_SHIFT, false) else { return false };
    o.named(entry).is_some()
}

/// The windows named now, and the bytes of pages unnamed since the run began.
pub(crate) fn counts() -> (usize, u64) {
    (owners().windows.len(), UNNAMED.load(Ordering::Relaxed))
}

/// A wrap of `len` bytes of title memory at `va`, GPU address `gpu`: its
/// id (none: past [`IDS`]); it takes the pages it holds more of than their
/// owners.
pub(crate) fn added(va: u64, len: u64, gpu: u64) -> Option<u32> {
    let mut o = owners();
    let id = match o.free.pop_front() {
        Some(id) => id,
        None if (o.ids.len() as u32) < IDS => {
            o.ids.push(None);
            o.ids.len() as u32 - 1
        }
        None => return None,
    };
    o.ids[id as usize] = Some(Named { va, gpu, len, exposed: false });
    for t in o.live() {
        t.pair(id, gpu, len);
    }
    for (page, bytes) in pages(va, len) {
        let Some(entry) = o.entry(page, true) else { continue };
        if o.owner(entry) >> 32 < u64::from(bytes) {
            o.own(entry, Some((id, bytes)));
        }
    }
    Some(id)
}

/// Wrap `id` (`len` bytes at `va`) is gone: the pages it held go to the
/// wrap `best` finds holding most of each (page start and end, from the
/// wraps left: its id and the bytes of the page it holds), else to none,
/// and its pair is cleared. Returns `(was_live, was_exposed)`: `was_live`
/// means the caller must return `id` via [`free_ids`]; `was_exposed` means
/// at least one page of this wrap was named in a page table so in-flight
/// GPU shaders may have indexed it.
pub(crate) fn unmap(id: u32, va: u64, len: u64, best: impl Fn(u64, u64) -> Option<(u32, u32)>) -> (bool, bool) {
    let mut o = owners();
    let Some(was) = o.ids.get(id as usize).copied().flatten() else {
        return (false, false);
    };
    for (page, _) in pages(va, len) {
        let Some(entry) = o.entry(page, false) else { continue };
        if o.owner(entry) & OWNER_ID == u64::from(id + 1) {
            let start = page << PAGE_SHIFT;
            let next = best(start, start + (1 << PAGE_SHIFT)).filter(|(other, _)| o.ids.get(*other as usize).is_some_and(Option::is_some));
            o.own(entry, next);
        }
    }
    o.ids[id as usize] = None;
    for t in o.live() {
        t.pair(id, 0, 0);
    }
    (true, was.exposed)
}

/// Allocates a descriptor-heap pair slot (`len` bytes at GPU address `gpu`)
/// for a multi-wrap span backing a root SRV/UAV, without altering page-table
/// ownership of the constituent 64 KiB pages.
pub(crate) fn add_pair(gpu: u64, len: u64) -> Option<u32> {
    let mut o = owners();
    let id = match o.free.pop_front() {
        Some(id) => id,
        None if (o.ids.len() as u32) < IDS => {
            o.ids.push(None);
            o.ids.len() as u32 - 1
        }
        None => return None,
    };
    o.ids[id as usize] = Some(Named { va: 0, gpu, len, exposed: true });
    for t in o.live() {
        t.pair(id, gpu, len);
    }
    Some(id)
}

/// Clears a pair slot allocated by [`add_pair`]; returns `true` when the
/// caller must return `id` via [`free_ids`] once in-flight GPU work finishes.
pub(crate) fn unmap_pair(id: u32) -> bool {
    let mut o = owners();
    if o.ids.get(id as usize).copied().flatten().is_none() {
        return false;
    }
    o.ids[id as usize] = None;
    for t in o.live() {
        t.pair(id, 0, 0);
    }
    true
}

/// Returns unmapped wrap ids to the free pool once no in-flight GPU work
/// may still index their pairs.
pub(crate) fn free_ids(ids: &[u32]) {
    if ids.is_empty() {
        return;
    }
    let mut o = owners();
    o.free.extend(ids.iter().copied());
}

/// A page table for a view heap twin whose entries are at `entries`, with
/// [`PAIR_ENTRIES`] of them from `first` for the pairs: written with every
/// wrap named now, and kept up to date until [`forget`].
pub(crate) fn table(entries: *mut Entry, first: u32) -> Option<Arc<Table>> {
    let dwords = Ours::new((TABLE_DWORDS * 4).next_multiple_of(1 << 16))?;
    let t = Arc::new(Table { dwords, entries, first });
    let mut o = owners();
    for entry in 0..(CAPACITY + 1) * BLOCK {
        t.name(entry, None);
    }
    for (region, &block) in o.level1.iter().enumerate() {
        t.set(region, block);
    }
    for (id, named) in o.ids.iter().enumerate() {
        let n = named.unwrap_or(Named { va: 0, gpu: 0, len: 0, exposed: false });
        t.pair(id as u32, n.gpu, n.len);
    }
    for b in 0..o.blocks.len() {
        for page in 0..BLOCK {
            let entry = (b + 1) * BLOCK + page;
            if let Some(named) = o.gpu_name(entry) {
                if let Some(Some(n)) = o.ids.get_mut(named.0 as usize) {
                    n.exposed = true;
                }
                t.name(entry, Some(named));
            }
        }
    }
    o.tables.retain(|w| w.strong_count() > 0);
    o.tables.push(Arc::downgrade(&t));
    Some(t)
}

/// Stops writing `table` (before its twin's entries go).
pub(crate) fn forget(table: &Arc<Table>) {
    let mut o = owners();
    o.tables.retain(|w| w.strong_count() > 0 && !std::ptr::eq(w.as_ptr(), Arc::as_ptr(table)));
}

static BITMAP_BUF: OnceLock<Option<Ours>> = OnceLock::new();

/// The written-pages bitmap every shader marks (the root UAV `u0` in the
/// memory space): drained via [`drain_bitmap`] so tracked textures and heaps
/// over GPU-written title memory see the changes.
pub(crate) fn bitmap() -> Option<u64> {
    BITMAP_BUF.get_or_init(|| {
        Ours::new(if read_feedback_on() { read_feedback::BITMAP_BYTES } else { BITMAP_BYTES })
    }).as_ref().map(|b| b.gpu)
}

/// Highest completed Metal submission serial already drained from [`BITMAP_BUF`].
static LAST_DRAINED_SERIAL: AtomicU64 = AtomicU64::new(0);

fn recover_page_misses() -> bool {
    static RECOVER: OnceLock<bool> = OnceLock::new();
    *RECOVER.get_or_init(|| crate::switch::on("VICTORY_METAL_RECOVER_PAGE_MISSES"))
}

/// Drains GPU page marks. Optional miss handling restores requested pages
/// that a title resource or explicit GPU address previously made accessible.
pub(crate) fn drain_bitmap() -> u64 {
    if read_feedback_on() && let Some(Some(b)) = BITMAP_BUF.get() {
        read_feedback::drain(b);
    }
    drain_bitmap_inner(recover_page_misses())
}

fn drain_bitmap_inner(recover: bool) -> u64 {
    let Some(Some(b)) = BITMAP_BUF.get() else { return 0 };
    let done = super::metal().map_or(0, |m| m.completed());
    if done != 0 && done == LAST_DRAINED_SERIAL.load(Ordering::Acquire) {
        return 0;
    }
    const WORDS_PER_BLOCK: usize = BLOCK / 64;
    let n_blocks = BLOCK_COUNT.load(Ordering::Acquire).min(CAPACITY);
    if n_blocks == 0 {
        return 0;
    }
    let total_words = (n_blocks + 1) * WORDS_PER_BLOCK;
    // SAFETY: `b.at` holds `BITMAP_BYTES` bytes of shared memory (`>= (CAPACITY+1)*BLOCK/8`),
    // 64 KiB aligned; `AtomicU64` shares the layout of `u64`.
    let words = unsafe { std::slice::from_raw_parts(b.at.cast::<AtomicU64>(), total_words) };
    let mut marked = 0u64;
    let mut misses = Vec::new();
    let mut writes = Vec::new();
    let mut note_write = |from, to| {
        if recover {
            writes.push((from, to));
        } else {
            crate::watch::notify_written(from, to - from);
        }
    };
    let current_owners = recover.then(owners);
    for (blk, block_region) in BLOCK_REGION.iter().enumerate().skip(1).take(n_blocks) {
        let region = u64::from(block_region.load(Ordering::Acquire)) << 28;
        let base_word = blk * WORDS_PER_BLOCK;
        let mut run: Option<(usize, usize)> = None;
        for w in 0..WORDS_PER_BLOCK {
            let slot = &words[base_word + w];
            if slot.load(Ordering::Relaxed) == 0 {
                if let Some((from, to)) = run.take() {
                    note_write(from, to);
                }
                continue;
            }
            let mut bits = slot.swap(0, Ordering::AcqRel);
            while bits != 0 {
                let bit = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let page = w * 64 + bit;
                let from = (region | ((page as u64) << 16)) as usize;
                let to = from + (1 << 16);
                let entry = blk * BLOCK + page;
                if current_owners.as_ref().is_some_and(|o| o.named(entry).is_none() && o.can_recover(entry)) {
                    misses.push(from as u64);
                }
                // A page could have aged out after a successful GPU write.
                // Preserve the watch notification even when it now needs repair.
                marked += 1;
                match run {
                    Some((r_from, r_to)) if r_to == from => run = Some((r_from, to)),
                    Some((r_from, r_to)) => {
                        note_write(r_from, r_to);
                        run = Some((from, to));
                    }
                    None => run = Some((from, to)),
                }
            }
        }
        if let Some((from, to)) = run.take() {
            note_write(from, to);
        }
    }
    drop(current_owners);
    for (from, to) in writes {
        crate::watch::notify_written(from, to - from);
    }
    let recovered = misses.iter().filter(|&&page| recover_missed_page(page)).count();
    if recovered != 0 {
        static RECOVERY_BATCH: AtomicU64 = AtomicU64::new(0);
        let batch = RECOVERY_BATCH.fetch_add(1, Ordering::Relaxed);
        if batch < 16 || batch.is_multiple_of(64) {
            tracing::info!(frame = crate::frame::current(), batch, missed = misses.len(), recovered,
                "metal restored title pages requested by shaders");
        }
    }
    if done != 0 {
        LAST_DRAINED_SERIAL.store(done, Ordering::Release);
    }
    marked
}

fn recover_missed_page(address: u64) -> bool {
    if address < WINDOW || super::memory::translate(address, 1).is_none() {
        return false;
    }
    let frame = crate::frame::current();
    let mut o = owners();
    let Some(entry) = o.entry(address >> PAGE_SHIFT, false) else { return false };
    if o.covered(entry) {
        return o.named(entry).is_some();
    }
    if !o.can_recover(entry) {
        return false;
    }
    o.windows.insert(address, Window { len: WINDOW, last: frame, keep_until: 0 });
    o.cover(address, WINDOW, 1);
    o.named(entry).is_some()
}

/// The view writes every shader with view marks takes (`victory_shader::emit`,
/// "Write marks" and "Atomic locks"; the root UAV `VIEW_WRITES` in the
/// memory space), zeroed: its marks are scratch on Metal, where nothing is
/// copied back; its lock words are free again when each shader ends.
static VIEW_WRITES_BUF: OnceLock<Option<Ours>> = OnceLock::new();

pub(crate) fn view_writes() -> Option<u64> {
    let bytes = (victory_shader::emit::VIEW_WRITES_BYTES as usize).next_multiple_of(1 << 16);
    VIEW_WRITES_BUF.get_or_init(|| Ours::new(bytes)).as_ref().map(|w| w.gpu)
}

/// The CPU side of the same buffer: the bytes the shaders left in it, since the
/// buffer is shared (`crate::vishair`'s probe reads the atomic locks' words and
/// the count of lanes that gave one up; nothing on this path reads them back).
pub(crate) fn view_writes_cpu() -> Option<*mut u8> {
    view_writes()?;
    VIEW_WRITES_BUF.get().and_then(|b| b.as_ref()).map(|w| w.at)
}

/// A zeroed buffer nothing writes: what a vertex buffer slot the title left
/// unbound reads (D3D12 reads zeros there).
pub(crate) fn zeros() -> Option<Handle> {
    static ZEROS: OnceLock<Option<Ours>> = OnceLock::new();
    ZEROS.get_or_init(|| Ours::new(1 << 16)).as_ref().map(|z| z.handle)
}

/// An immutable zero-filled upload buffer shared by all copied texture mips.
pub(crate) const MIP_ZERO_BYTES: usize = 1 << 20;

pub(crate) fn mip_zeros() -> Option<Handle> {
    static ZEROS: OnceLock<Option<Ours>> = OnceLock::new();
    ZEROS.get_or_init(|| Ours::new(MIP_ZERO_BYTES)).as_ref().map(Ours::handle)
}

/// What a root view with no memory of the title's behind it is bound to:
/// 1 MiB of ours (as much as the root views' ranges take), zeros for
/// reads; a root UAV's writes there are lost, as D3D12 drops writes
/// through a null view. A root view is a raw GPU address the shader reads
/// with no bounds, so 0 there faults the GPU.
pub(crate) fn no_memory(unordered: bool) -> Option<u64> {
    static ZEROS: OnceLock<Option<Ours>> = OnceLock::new();
    static SCRATCH: OnceLock<Option<Ours>> = OnceLock::new();
    let at = if unordered { &SCRATCH } else { &ZEROS };
    at.get_or_init(|| Ours::new(1 << 20)).as_ref().map(|z| z.gpu)
}

/// What a recorded command naming title memory no longer mapped is given
/// at submission (`memory::resolve`): 1 MiB of ours, its handle and GPU
/// address; reads find what earlier such writes left.
pub(crate) fn scratch() -> Option<(Handle, u64)> {
    static SCRATCH: OnceLock<Option<Ours>> = OnceLock::new();
    SCRATCH.get_or_init(|| Ours::new(1 << 20)).as_ref().map(|s| (s.handle(), s.gpu))
}

/// A view heap twin's view marks (the root SRV `VIEW_MARKS`): two dwords
/// per heap index, title slots and pairs, every one "mark nothing".
pub(crate) fn unmarked(slots: usize) -> Option<Ours> {
    let marks = Ours::new((slots * 8).next_multiple_of(1 << 16))?;
    for i in 0..slots {
        // SAFETY: inside the marks, 8 bytes a slot.
        unsafe { marks.at.cast::<[u32; 2]>().add(i).write([victory_shader::emit::VIEW_MARK_NONE, 0]) };
    }
    Some(marks)
}

/// Shared read-only `VIEW_MARKS` buffer reused across every Metal view heap
/// (avoids allocating a separate 8–16 MiB constant "mark nothing" buffer per heap).
pub(crate) fn shared_unmarked(slots: usize) -> Option<Arc<Ours>> {
    static SHARED: Mutex<Option<(usize, Arc<Ours>)>> = Mutex::new(None);
    let mut guard = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((cap, buf)) = guard.as_ref()
        && *cap >= slots
    {
        return Some(buf.clone());
    }
    let buf = Arc::new(unmarked(slots)?);
    *guard = Some((slots, buf.clone()));
    Some(buf)
}

/// Held by the tests that watch the process's page state: another test's
/// `age` would drop a window they are about to look at.
#[cfg(test)]
pub(crate) fn pages_held() -> std::sync::MutexGuard<'static, ()> {
    static PAGES: Mutex<()> = Mutex::new(());
    PAGES.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pages of our own below [`TOP`], so no other test's memory (and no
    /// window over it) can be at this test's addresses: `VirtualFree` them
    /// when done.
    fn our_pages(count: usize) -> u64 {
        use windows_sys::Win32::System::Memory::{
            MEM_ADDRESS_REQUIREMENTS, MEM_EXTENDED_PARAMETER, MEM_EXTENDED_PARAMETER_0,
            MEM_EXTENDED_PARAMETER_1, MemExtendedParameterAddressRequirements, VirtualAlloc2,
        };
        let mut req = MEM_ADDRESS_REQUIREMENTS {
            LowestStartingAddress: std::ptr::null_mut(),
            HighestEndingAddress: (TOP - 1) as usize as *mut _,
            Alignment: 0,
        };
        let mut ext = MEM_EXTENDED_PARAMETER {
            Anonymous1: MEM_EXTENDED_PARAMETER_0 {
                _bitfield: MemExtendedParameterAddressRequirements as u64,
            },
            Anonymous2: MEM_EXTENDED_PARAMETER_1 { Pointer: (&raw mut req).cast() },
        };
        // SAFETY: fresh pages of ours below TOP, freed by the test.
        let p = unsafe {
            VirtualAlloc2(
                std::ptr::null_mut(),
                std::ptr::null(),
                count << PAGE_SHIFT,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
                &mut ext,
                1,
            )
        };
        if !p.is_null() {
            return p as u64;
        }
        // SAFETY: fallback allocation, freed by the test.
        unsafe { VirtualAlloc(std::ptr::null(), count << PAGE_SHIFT, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) as u64 }
    }

    #[test]
    fn a_range_touches_its_pages_with_the_bytes_it_holds() {
        let got: Vec<_> = pages(0x1_8000, 0x2_0000).collect();
        assert_eq!(got, [(1, 0x8000), (2, 0x1_0000), (3, 0x8000)]);
        assert_eq!(pages(0x3_0000, 0x1_0000).collect::<Vec<_>>(), [(3, 0x1_0000)]);
        assert_eq!(pages(TOP, 0x1_0000).count(), 0, "at or above 2^40: block 0");
        assert_eq!(pages(0x5_0000, 0).count(), 0);
    }

    #[test]
    fn a_root_address_outside_buffers_gets_a_window_and_buffers_name_their_pages() {
        let _held = pages_held();
        // Our own pages: another test's memory is named at its own addresses.
        let at = our_pages(0x60);
        assert_ne!(at, 0);
        let named = |a: u64| owners().covered_at(a);
        name_holding(at + 0x1234, 1);
        assert!(named(at + 0x1234) && named(at) && named(at + 0xffff), "the page around it");
        assert!(!named(at + 0x1_0000), "not past the page");
        // A root view of a range names the pages it spans, never more than the
        // most a window may be.
        name_holding(at + 0x20_0100, 0x2_0000);
        assert!(named(at + 0x20_0000) && named(at + 0x22_0000), "three pages, as asked");
        assert!(!named(at + 0x24_0000), "and nothing past them");
        name_buffer(at + 0x60_8000, 0x1_0000);
        assert!(named(at + 0x60_0000) && named(at + 0x61_0000), "both pages the buffer touches");
        assert!(!named(at + 0x62_0000));
        buffer_released(at + 0x60_8000, 0x1_0000);
        assert!(!named(at + 0x60_0000) && !named(at + 0x61_0000), "unnamed once released");
        name_holding(at + 0x10_0000, 256 << 20);
        assert!(named(at + 0x10_0000) && named(at + 0x4f_0000), "a window stops at 4 MiB");
        assert!(!named(at + 0x50_0000), "and names nothing past it");
        // SAFETY: ours, no longer used.
        unsafe { VirtualFree(at as *mut _, 0, MEM_RELEASE) };
    }

    #[test]
    fn a_named_first_page_does_not_hide_the_rest_of_a_buffer_range() {
        let _held = pages_held();
        let Some(_) = super::super::metal() else {
            println!("SKIPPED page-range extension: no Metal bridge");
            return;
        };
        let reservation = our_pages(68);
        assert_ne!(reservation, 0);
        let base = (reservation + WINDOW).next_multiple_of(64 * WINDOW) - WINDOW;
        assert!((WINDOW..TOP - 4 * WINDOW).contains(&base));
        super::super::memory::wrap(base as usize, (4 * WINDOW) as usize);
        name_holding_range(base, 1, false);
        assert_eq!(probe_named_pages(base, 4), 0b0001);

        name_holding_range(base, 2 * WINDOW + 8, true);
        assert_eq!(probe_named_pages(base, 4), 0b0111);

        let word = ((base >> PAGE_SHIFT) / 64) as usize;
        let used = used_bits();
        used[word].fetch_and(!(1u64 << 63), Ordering::Relaxed);
        used[word + 1].fetch_and(!0b111, Ordering::Relaxed);
        name_holding_range(base, 2 * WINDOW + 8, true);
        assert_ne!(used[word].load(Ordering::Relaxed) & (1u64 << 63), 0);
        assert_eq!(used[word + 1].load(Ordering::Relaxed) & 0b111, 0b011);

        owners().expire_window(base, 3 * WINDOW, false);
        super::super::memory::unwrap(base as usize, (4 * WINDOW) as usize);
        // SAFETY: this allocation and the affected page mappings belong to this test.
        unsafe { VirtualFree(reservation as *mut _, 0, MEM_RELEASE) };
    }

    #[test]
    fn a_sampled_bvh_repair_names_one_existing_page() {
        use SampledBvhPage::{Published, Retained, Unchanged};

        let _held = pages_held();
        if super::super::metal().is_none() {
            println!("SKIPPED sampled BVH repair: no Metal bridge");
            return;
        }
        let base = our_pages(4);
        assert!((WINDOW..TOP - 4 * WINDOW).contains(&base));
        super::super::memory::wrap(base as usize, (3 * WINDOW) as usize);
        assert_eq!(probe_named_pages(base, 4), 0);
        assert_eq!(repair_sampled_bvh_page(base + 3 * WINDOW), Unchanged);
        assert_eq!(repair_sampled_bvh_page(base + WINDOW + 1), Unchanged);
        assert_eq!(repair_sampled_bvh_page(base + WINDOW), Published);
        assert_eq!(repair_sampled_bvh_page(base + WINDOW), Retained);
        assert_eq!(probe_named_pages(base, 4), 0b0010);
        name_holding_range(base + 2 * WINDOW, 1, false);
        assert_eq!(repair_sampled_bvh_page(base + 2 * WINDOW), Retained);
        let frame = crate::frame::current();
        age(frame + 36, 32);
        assert_eq!(probe_named_pages(base, 4), 0b0110);
        age(frame + 96, 32);
        assert_eq!(probe_named_pages(base, 4), 0);
        super::super::memory::unwrap(base as usize, (3 * WINDOW) as usize);
        // SAFETY: the test owns the reservation and has retired its Metal buffer.
        unsafe { VirtualFree(base as *mut _, 0, MEM_RELEASE) };
    }

    #[test]
    fn a_window_unnamed_by_its_age_is_named_again_when_a_submit_names_it() {
        let _held = pages_held();
        // Our own pages: another test's memory is named at its own addresses.
        let base = our_pages(3);
        assert_ne!(base, 0);
        let at = base + 0x1234;
        let named = |a: u64| owners().covered_at(a);
        name_holding(at, 1);
        assert!(named(at), "named on first use");
        // Nothing named it for 100 frames: it goes, and its pages read missing.
        assert!(age(1_000, 100) >= 1, "a window nothing names goes");
        assert!(!named(at), "unnamed, so its pages read missing");
        // The draw that names the address again names it before it submits.
        name_holding(at, 1);
        assert!(named(at), "named again before the submit that names it");
        // Named since the last look, it keeps its age, however old it is.
        name_holding(at, 1);
        age(1_001, 100);
        assert!(named(at), "in use since the last look: it stays");
        age(1_101, 100);
        assert!(!named(at), "and gone once nothing names it");
        // A registered buffer's pages are not the windows' to drop.
        name_buffer(base + 0x1_0000, 0x1_0000);
        age(100_000, 100);
        assert!(named(base + 0x1_0000), "a buffer's pages stay however old");
        buffer_released(base + 0x1_0000, 0x1_0000);
        // SAFETY: ours, no longer used.
        unsafe { VirtualFree(base as *mut _, 0, MEM_RELEASE) };
    }

    #[test]
    fn a_gpu_page_miss_recovers_a_live_title_page_without_naming_neighbors() {
        let _held = pages_held();
        let Some(_) = super::super::metal() else {
            println!("SKIPPED page-miss recovery: no Metal bridge");
            return;
        };
        let base = our_pages(2);
        assert!((WINDOW..TOP - WINDOW).contains(&base));
        super::super::memory::wrap(base as usize, 2 * WINDOW as usize);
        name_holding(base, 1);
        assert!(named_at(base));
        owners().expire_window(base, WINDOW, true);
        let entry = owners().entry(base >> PAGE_SHIFT, false).unwrap();
        let neighbor = owners().entry((base + WINDOW) >> PAGE_SHIFT, false).unwrap();
        assert!(owners().named(entry).is_none());
        assert!(bitmap().is_some());
        let b = BITMAP_BUF.get().and_then(Option::as_ref).unwrap();
        for bit in [entry, neighbor] {
            // SAFETY: this is the aligned bitmap word for an allocated entry.
            let word = unsafe { &*b.at.cast::<AtomicU64>().add(bit / 64) };
            word.fetch_or(1 << (bit % 64), Ordering::Release);
        }
        LAST_DRAINED_SERIAL.store(0, Ordering::Release);
        assert_eq!(drain_bitmap_inner(true), 2);
        assert!(named_at(base), "the missed page now has its native address");
        assert!(!named_at(base + WINDOW), "the neighbor had no authorization");

        owners().expire_window(base, WINDOW, false);
        super::super::memory::unwrap(base as usize, 2 * WINDOW as usize);
        // SAFETY: ours, the bridge no longer wraps the allocation.
        unsafe { VirtualFree(base as *mut _, 0, MEM_RELEASE) };
    }

    #[test]
    fn view_marks_mark_nothing_and_view_writes_start_zeroed() {
        let Some(marks) = unmarked(3) else {
            println!("SKIPPED view_marks_mark_nothing_and_view_writes_start_zeroed: no Metal bridge");
            return;
        };
        // SAFETY: the first three slots' 8 bytes each.
        let words = unsafe { std::slice::from_raw_parts(marks.at.cast::<u32>(), 6) };
        let none = victory_shader::emit::VIEW_MARK_NONE;
        assert_eq!(words, [none, 0, none, 0, none, 0]);
        assert!(view_writes().is_some());
    }
}
