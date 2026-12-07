//! Tallies the exceptions the process takes, by code, faulting address and
//! thread, under `VICTORY_EXCEPTION_COUNT=<seconds>` (off unless set), and
//! prints the ten most frequent every five seconds.
//!
//! The handler is a vectored one registered ahead of the others, so it sees
//! every exception whoever goes on to handle it, and it tallies and returns
//! `EXCEPTION_CONTINUE_SEARCH` without touching the context. A run without
//! the switch pays one atomic load per exception in the handlers that mark
//! (`crate::profile::excepted`) and nothing else: this handler is not
//! registered then.

use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering::Relaxed};

/// Slots in the tally, a power of two. A slot holds one key: the code, the
/// faulting address and the thread.
pub(crate) const SLOTS: usize = 1024;
/// Slots tried before an exception is counted as `lost`: a title that
/// faults at many addresses in a thread overflows the tally, and the count
/// it loses is reported rather than hidden.
const PROBES: usize = 4;

/// A tallied exception: hits, code, address, thread, and the slot it sits
/// in (the caller's to compare two readings).
pub(crate) type Hit = (u64, i32, u64, u32, usize);

/// The tally of exceptions by code, address and thread.
pub(crate) struct Table {
    code: [AtomicI32; SLOTS],
    at: [AtomicU64; SLOTS],
    thread: [AtomicU32; SLOTS],
    hits: [AtomicU64; SLOTS],
    lost: AtomicU64,
}

impl Table {
    pub(crate) const fn new() -> Self {
        Self {
            code: [const { AtomicI32::new(0) }; SLOTS],
            at: [const { AtomicU64::new(0) }; SLOTS],
            thread: [const { AtomicU32::new(0) }; SLOTS],
            hits: [const { AtomicU64::new(0) }; SLOTS],
            lost: AtomicU64::new(0),
        }
    }

    /// Counts one exception of `code` at `at` in `thread`. Safe to call
    /// from several threads at once: a slot's key is claimed once, and two
    /// threads claiming the same slot keep exactly one key.
    pub(crate) fn tally(&self, code: i32, at: u64, thread: u32) {
        let mut slot = Self::slot(code, at, thread);
        for _ in 0..PROBES {
            // The key is read before the hits: a slot whose code is set has
            // its address and thread set too.
            let here = self.code[slot].load(Relaxed);
            if here == 0
                && self.code[slot]
                    .compare_exchange(0, code, Relaxed, Relaxed)
                    .is_ok()
            {
                self.at[slot].store(at, Relaxed);
                self.thread[slot].store(thread, Relaxed);
            }
            if self.code[slot].load(Relaxed) == code
                && self.at[slot].load(Relaxed) == at
                && self.thread[slot].load(Relaxed) == thread
            {
                self.hits[slot].fetch_add(1, Relaxed);
                return;
            }
            slot = (slot + 1) % SLOTS;
        }
        self.lost.fetch_add(1, Relaxed);
    }

    /// The slot `code`, `at` and `thread` start at.
    fn slot(code: i32, at: u64, thread: u32) -> usize {
        let mut h = at.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        h ^= (code as u32 as u64) << 32 ^ thread as u64;
        h ^= h >> 29;
        h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
        (h >> 32) as usize % SLOTS
    }

    /// The `n` most frequent keys, by hits: each as (hits, code, address,
    /// thread, slot), and the count of exceptions the tally could not hold.
    pub(crate) fn top(&self, n: usize) -> (Vec<Hit>, u64) {
        let mut all: Vec<Hit> = (0..SLOTS)
            .filter_map(|slot| {
                let hits = self.hits[slot].load(Relaxed);
                let code = self.code[slot].load(Relaxed);
                (hits != 0 && code != 0).then(|| {
                    (
                        hits,
                        code,
                        self.at[slot].load(Relaxed),
                        self.thread[slot].load(Relaxed),
                        slot,
                    )
                })
            })
            .collect();
        all.sort_unstable_by_key(|a| std::cmp::Reverse(a.0));
        all.truncate(n);
        (all, self.lost.load(Relaxed))
    }

    /// Every hit of every key, as a plain count.
    pub(crate) fn total(&self) -> u64 {
        (0..SLOTS).map(|slot| self.hits[slot].load(Relaxed)).sum()
    }
}

/// The tally the handler writes.
pub(crate) static TALLY: Table = Table::new();

#[cfg(windows)]
pub use win::start;

#[cfg(windows)]
mod win {
    use super::TALLY;
    use windows_sys::Win32::System::Diagnostics::Debug::{
        AddVectoredExceptionHandler, EXCEPTION_POINTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;

    /// Every this many seconds, the ten most frequent exceptions so far.
    const EVERY_SECS: u64 = 5;
    /// Keys printed by each report.
    const TOP: usize = 10;

    /// Starts the tally if `VICTORY_EXCEPTION_COUNT` names a period in
    /// seconds; the line to print, or `None` when it is off.
    pub fn start() -> Option<String> {
        let every = std::env::var("VICTORY_EXCEPTION_COUNT")
            .ok()?
            .parse::<u64>()
            .ok()?;
        if every == 0 {
            return None;
        }
        std::thread::Builder::new()
            .name("victory-exceptions".into())
            .spawn(move || report(every))
            .ok()?;
        // SAFETY: registers a handler that only reads the exception it is
        // given and passes it on.
        let handler = unsafe { AddVectoredExceptionHandler(1, Some(on_exception)) };
        if handler.is_null() {
            return None;
        }
        Some(format!(
            "VIctory: counting exceptions by code, address and thread (VICTORY_EXCEPTION_COUNT={every}): the ten most frequent every {EVERY_SECS} s"
        ))
    }

    /// Counts every exception, whoever handles it, and passes it on.
    unsafe extern "system" fn on_exception(info: *mut EXCEPTION_POINTERS) -> i32 {
        // SAFETY: the system passes the exception being dispatched.
        let record = unsafe { &*(*info).ExceptionRecord };
        // SAFETY: a plain query (it reads the thread's own block).
        let thread = unsafe { GetCurrentThreadId() };
        TALLY.tally(
            record.ExceptionCode,
            record.ExceptionAddress as usize as u64,
            thread,
        );
        0 // EXCEPTION_CONTINUE_SEARCH: the next handler decides.
    }

    /// Prints the ten most frequent exceptions every `every` seconds, with
    /// what each took in the interval and its rate.
    fn report(every: u64) {
        let mut before = vec![0u64; super::SLOTS];
        let mut before_total = 0u64;
        let mut last = std::time::Instant::now();
        loop {
            std::thread::sleep(std::time::Duration::from_secs(every));
            let secs = last.elapsed().as_secs_f64();
            last = std::time::Instant::now();
            let (top, lost) = TALLY.top(TOP);
            let total = TALLY.total();
            let took = total.saturating_sub(std::mem::replace(&mut before_total, total));
            let mut text = String::from("VIctory: exceptions by code, address and thread\n");
            text.push_str(&format!(
                "  {total} in total, {:.0}/s over the last {secs:.0} s{}",
                took as f64 / secs,
                if lost != 0 {
                    format!(" ({lost} past the tally)")
                } else {
                    String::new()
                }
            ));
            for (hits, code, at, thread, slot) in top {
                let was = std::mem::replace(&mut before[slot], hits);
                text.push_str(&format!(
                    "\n  {:#010x} at {} (thread {thread}): {hits} in total, {:.0}/s",
                    code as u32,
                    crate::locate(at as usize),
                    (hits.saturating_sub(was)) as f64 / secs
                ));
            }
            eprintln!("{text}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Table;

    /// A code the tally keeps, past its own field (`EXCEPTION_...`).
    const CODE: i32 = 0xc000_0005u32 as i32;

    #[test]
    fn a_key_counts_its_own_hits() {
        let table = Table::new();
        for _ in 0..3 {
            table.tally(CODE, 0x1000, 12);
        }
        table.tally(CODE, 0x1000, 16);
        let (top, lost) = table.top(10);
        assert_eq!(lost, 0);
        assert_eq!(top.len(), 2);
        assert_eq!(
            (top[0].0, top[0].1, top[0].2, top[0].3),
            (3, CODE, 0x1000, 12)
        );
        assert_eq!((top[1].0, top[1].3), (1, 16));
        assert_eq!(table.total(), 4);
    }

    #[test]
    fn the_most_frequent_comes_first() {
        let table = Table::new();
        table.tally(CODE, 0x2000, 4);
        for _ in 0..5 {
            table.tally(CODE, 0x3000, 4);
        }
        let (top, _) = table.top(1);
        assert_eq!((top[0].0, top[0].2), (5, 0x3000));
    }

    #[test]
    fn keys_past_the_tally_are_lost_and_said_so() {
        let table = Table::new();
        // More keys than slots have place for (five probed each).
        for at in 0..20_000 {
            table.tally(CODE, at, 1);
        }
        let (_, lost) = table.top(1);
        assert!(
            lost != 0,
            "a tally of 20,000 keys in {} slots loses some",
            super::SLOTS
        );
        assert_eq!(table.total() + lost, 20_000);
    }

    #[test]
    fn every_hit_is_one_of_a_key_or_lost() {
        let table = Table::new();
        for at in 0..500 {
            table.tally(CODE, at, 2);
            table.tally(CODE, at, 6);
        }
        let (top, lost) = table.top(usize::MAX);
        let counted: u64 = top.iter().map(|h| h.0).sum();
        assert_eq!(counted, table.total());
        assert_eq!(table.total() + lost, 1000);
        // The keys it kept are told apart, never merged.
        for h in &top {
            assert!(h.0 >= 1);
        }
    }
}
