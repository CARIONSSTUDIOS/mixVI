//! Read-only observations of a Series 1.0.2.1 interior during its per-frame update.
//! The object test at +0x4e7ac10 can acknowledge a reference by writing its high
//! bits. Read the references as the game left them; never invoke that test here.

use windows_sys::Win32::System::{
    Diagnostics::Debug::ReadProcessMemory, Threading::GetCurrentProcess,
};

fn copy(address: usize, dst: &mut [u8]) -> Option<()> {
    let mut read = 0;
    // SAFETY: dst is ours. The kernel checks the source since a streamed object
    // or its dependency array can disappear between these observations.
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            address as _,
            dst.as_mut_ptr().cast(),
            dst.len(),
            &mut read,
        )
    };
    (ok != 0 && read == dst.len()).then_some(())
}

fn bytes<const N: usize>(base: usize, offset: usize) -> Option<[u8; N]> {
    let mut value = [0; N];
    copy(base.checked_add(offset)?, &mut value)?;
    Some(value)
}

fn pointer(base: usize, offset: usize) -> Option<usize> {
    Some(usize::from_le_bytes(bytes(base, offset)?))
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct Snapshot {
    pub(super) state: u8,
    delay_frames: u8,
    flags: u16,
    wanted_module: u8,
    instance_flags: Option<u8>,
    reference_count: Option<u32>,
    sampled: usize,
    valid_references: usize,
    acknowledged: usize,
    // First eight valid references without the acknowledgment bit, and their
    // bits in the engine's global availability table (first gate at +0x4e7ac6f).
    pending: Vec<(u32, Option<bool>)>,
    // Store class from the same ordered table as the title’s object-ready test.
    pending_stores: Vec<(u32, u32)>,
    // Streaming record state and dependent count for each sampled pending object.
    pending_records: Vec<(u32, u8, u16)>,
}

const TRACE_REFERENCES: usize = 32;
const TRACE_REQUESTS: usize = 512;
const OBJECT_MASK: u32 = 0x0fff_ffff;

#[derive(Debug, PartialEq)]
pub(super) struct Reference {
    pub(super) index: usize,
    pub(super) object: u32,
    pub(super) acknowledged: bool,
    pub(super) available: Option<bool>,
    pub(super) record: Option<(u8, u16)>,
    pub(super) request_stages: u32,
}

#[derive(Debug, Default, PartialEq)]
pub(super) struct Lifecycle {
    pub(super) references: Vec<Reference>,
    pub(super) stage_scan_complete: bool,
}

impl Lifecycle {
    fn find_requests(&mut self, engine: usize) {
        let mut budget = TRACE_REQUESTS;
        for stage in 0..super::STAGE_COUNT {
            let Some(mut request) = pointer(engine, super::STAGES + 8 * stage) else { return };
            while request != 0 {
                if budget == 0 {
                    return;
                }
                budget -= 1;
                let Some(node) = bytes::<{ super::REQUEST_NEXT + 8 }>(request, 0) else { return };
                let object = u32::from_le_bytes(node[..4].try_into().unwrap()) & OBJECT_MASK;
                for reference in self.references.iter_mut().filter(|r| r.object == object) {
                    reference.request_stages |= 1 << stage;
                }
                request = usize::from_le_bytes(node[super::REQUEST_NEXT..].try_into().unwrap());
            }
        }
        self.stage_scan_complete = true;
    }
}

fn stores(image: usize) -> Option<Vec<(u32, usize)>> {
    let count = u16::from_le_bytes(bytes(image, 0xabc_d208)?) as usize;
    if !(1..=256).contains(&count) {
        return None;
    }
    let mut table = vec![0; count * 16];
    copy(pointer(image, 0xabc_d200)?, &mut table)?;
    let mut ranges = Vec::with_capacity(count);
    for entry in table.chunks_exact(16) {
        let end = u32::from_le_bytes(entry[8..12].try_into().unwrap());
        let store = usize::from_le_bytes(entry[..8].try_into().unwrap());
        ranges.push((end, store));
    }
    Some(ranges)
}

fn record(engine: usize, object: u32) -> Option<(u8, u16)> {
    let shift = u32::from_le_bytes(bytes(engine, 0x14)?);
    let bucket = super::record_bucket(engine, object, shift)?;
    let count = u32::from_le_bytes(bytes(bucket, 0x24)?) as usize;
    // Observe a bounded prefix of a changing bucket in one checked read.
    // An absent result leaves the object's streaming state unknown.
    let mut rows = vec![0; count.min(1024) * super::RECORD];
    if rows.is_empty() {
        return None;
    }
    copy(pointer(bucket, 0x28)?, &mut rows)?;
    rows.chunks_exact(super::RECORD).find_map(|row| {
        let row = <&[u8; super::RECORD]>::try_from(row).ok()?;
        let key = u32::from_le_bytes(row[..4].try_into().ok()?) & OBJECT_MASK;
        (key == object).then(|| {
            (
                super::state_of(row),
                u16::from_le_bytes([row[0x14], row[0x15]]),
            )
        })
    })
}

pub(super) fn snapshot(image: usize, slot: usize, trace: bool) -> Option<(Snapshot, Lifecycle)> {
    let pool = image + super::INTERIORS as usize;
    let engine = image + super::ENGINE as usize;
    let header = pointer(pool, 0)?;
    let stride = u32::from_le_bytes(bytes(header, 8)?) as usize;
    let capacity = u32::from_le_bytes(bytes(header, 12)?) as usize;
    if slot >= capacity || stride != 0x150 {
        return None;
    }
    let flags = pointer(header, 0x28)?;
    let mask = u32::from_le_bytes(bytes(header, 0x30)?);
    if u32::from_le_bytes(bytes(flags, slot.checked_mul(4)?)?) & mask != mask {
        return None;
    }
    let interior = pointer(header, 0)?.checked_add(slot.checked_mul(stride)?)?;
    let status = bytes::<4>(interior, 0xc1)?;
    let mut snap = Snapshot {
        state: status[0],
        delay_frames: status[1],
        wanted_module: status[2],
        flags: u16::from_le_bytes(bytes(interior, 0xb0)?),
        ..Default::default()
    };
    let mut lifecycle = Lifecycle::default();
    if !matches!(snap.state, 2 | 3) {
        return Some((snap, lifecycle));
    }
    let instance = pointer(interior, 0xc8)?;
    if instance == 0 {
        return Some((snap, lifecycle));
    }
    snap.instance_flags = Some(bytes::<1>(instance, 0x3fc)?[0]);
    let list = pointer(instance, 0x1b8)?;
    if list == 0 {
        return Some((snap, lifecycle));
    }
    let count = u32::from_le_bytes(bytes(list, 4)?);
    snap.reference_count = Some(count);
    let mut words = vec![0; (count as usize).min(4096) * 4];
    if words.is_empty() {
        return Some((snap, lifecycle));
    }
    copy(pointer(list, 8)?, &mut words)?;
    let engine = pointer(engine, 0);
    let available = engine.and_then(|p| pointer(p, 0x16850));
    snap.sampled = words.len() / 4;
    for (index, raw) in words.chunks_exact(4).enumerate() {
        let word = u32::from_le_bytes(raw.try_into().unwrap());
        let object = word & OBJECT_MASK;
        if word & 0x1000_0000 == 0 || object == OBJECT_MASK {
            continue;
        }
        snap.valid_references += 1;
        let acknowledged = word & 0x4000_0000 != 0;
        snap.acknowledged += usize::from(acknowledged);
        let pending = !acknowledged && snap.pending.len() < 8;
        let track = trace && lifecycle.references.len() < TRACE_REFERENCES;
        if pending || track {
            let bit = available
                .and_then(|p| bytes(p, (object as usize / 32) * 4))
                .map(|v| u32::from_le_bytes(v) & (1 << (object % 32)) != 0);
            let record = engine.and_then(|p| record(p, object));
            if pending {
                snap.pending.push((object, bit));
                if let Some((state, dependents)) = record {
                    snap.pending_records.push((object, state, dependents));
                }
            }
            if track {
                lifecycle.references.push(Reference {
                    index, object, acknowledged, available: bit, record, request_stages: 0,
                });
            }
        }
    }
    if !snap.pending.is_empty()
        && let Some(ranges) = stores(image)
    {
        for &(object, _) in &snap.pending {
            if let Some(&(_, store)) = ranges.iter().find(|&&(end, _)| end > object)
                && let Some(class) = bytes(store, 12)
            {
                snap.pending_stores
                    .push((object, u32::from_le_bytes(class) & 0x3f));
            }
        }
    }
    if !lifecycle.references.is_empty() && let Some(engine) = engine {
        lifecycle.find_requests(engine);
    }
    Some((snap, lifecycle))
}
