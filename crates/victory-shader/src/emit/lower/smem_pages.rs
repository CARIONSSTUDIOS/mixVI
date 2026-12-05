//! Scalar title-memory loads that reuse an earlier scalar load's page-table
//! lookup in the same block (`Mac::smem_page_reuse`,
//! `VICTORY_SMEM_PAGE_REUSE=1`): kept apart from `lower.rs`, which is at the
//! repository's file-size limit.

use super::*;

/// A scalar load's page-table lookup kept for the next scalar load from the
/// same base in the same block (`Mac::smem_page_reuse`): the page it looked
/// up (address bits 16-31 and the high dword), the page's view (not yet
/// adjusted for coherence) and start, and whether it missed.
#[derive(Clone, Copy)]
pub(super) struct SmemPage {
    block: usize,
    base: (V, V),
    coherent: bool,
    page: V,
    hi: V,
    view: V,
    start: V,
    miss: V,
}

impl Lower<'_> {
    /// [`Self::memory`] for a scalar read of `bytes` at `(hi:lo)` from base
    /// registers `base` (`Mac::smem_page_reuse`): an earlier scalar read
    /// from the same base in this block whose page is this one at run time
    /// lends its lookup, and a wave-uniform branch skips the walk; other
    /// reads look their page up (marking a miss) as before. The page's view
    /// and start are joined, and the handle is made after the join.
    pub(super) fn memory_smem_reuse(&mut self, base: (V, V), lo: V, hi: V, bytes: u32, coherent: bool) -> (V, V) {
        let k16 = self.s.m.i32(16);
        let page = self.s.m.bin(self.cur, Bin::LShr, lo, k16);
        let kept = self.smem_pages.iter().rposition(|p| {
            p.block == self.cur && p.base == base && p.coherent == coherent
        });
        let (view, start, miss) = match kept.map(|i| self.smem_pages[i]) {
            Some(p) => {
                let c = self.cur;
                let same_page = self.s.m.cmp(c, pred::EQ, page, p.page);
                let same_hi = self.s.m.cmp(c, pred::EQ, hi, p.hi);
                let same = self.s.m.bin(c, Bin::And, same_page, same_hi);
                let t = self.s.m.bool(true);
                let other = self.s.m.bin(c, Bin::Xor, same, t);
                let at = self.begin_guarded(Some(other));
                let (v, s, m) = self.memory_read_view(lo, hi);
                let joined = self.end_guarded(at, &[(v, p.view), (s, p.start), (m, p.miss)]);
                (joined[0], joined[1], joined[2])
            }
            None => self.memory_read_view(lo, hi),
        };
        let entry = SmemPage { block: self.cur, base, coherent, page, hi, view, start, miss };
        match kept {
            Some(i) => self.smem_pages[i] = entry,
            None => self.smem_pages.push(entry),
        }
        let c = self.cur;
        let (view, props) = if coherent {
            let one = self.s.m.i32(1);
            (self.s.m.bin(c, Bin::Add, view, one), (11 | 0x1000 | 0x4000, 0))
        } else {
            (view, (11, 0))
        };
        let handle = self.s.heap_handle(c, view, false, true, props);
        self.s.view_index.remove(&handle);
        let offset = self.s.m.bin(c, Bin::Sub, lo, start);
        if bytes > 4 && self.x.mac.cross_page_reads && !self.pages.one_page {
            self.page_tail(lo, hi, bytes, handle, offset, None);
        }
        (handle, offset)
    }

    /// The page-table lookup of a read at `(hi:lo)` as [`Self::memory_entry`]
    /// and [`Self::memory_access`] make it, before the handle: the page's
    /// view, its start, and whether it missed (a miss marks its page or
    /// region, as a read's does).
    fn memory_read_view(&mut self, lo: V, hi: V) -> (V, V, V) {
        let (entry, block, l1) = self.memory_page(lo, hi);
        let c = self.cur;
        let map = self.s.memory_handle();
        let (k3, first) = (self.s.m.i32(3), self.s.m.i32(4096 * 4));
        let at = self.s.m.bin(c, Bin::Shl, entry, k3);
        let at = self.s.m.bin(c, Bin::Add, at, first);
        let (u, mask, al) = (self.s.m.undef(self.s.t.i32), self.s.m.i8(3), self.s.m.i32(4));
        let r = self.raw_buffer_load(c, &[map, at, u, mask, al]);
        let [view, start] = [0, 1].map(|j| {
            let x = self.s.m.extract(c, r, j);
            self.as_int(x)
        });
        let null = self.memory_null();
        let miss = self.s.m.cmp(c, pred::EQ, view, null);
        let missed = self.memory_mark_index(entry, block, l1);
        let first = self.s.m.select(c, miss, missed, entry);
        let bitmap = self.s.memory_dirty_handle();
        let at = self.begin_guarded(Some(miss));
        self.mark_memory_bit(bitmap, first);
        self.end_guarded(at, &[]);
        (view, start, miss)
    }

}
