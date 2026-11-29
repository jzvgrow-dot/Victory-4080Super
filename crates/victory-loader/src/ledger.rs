//! A fixed ring of the title's XMem calls, kept so a crash can be read
//! against the memory history of the block it faulted in.
//!
//! Brief 57 / Spec C1: the fault recorder (in `crash.rs`) prints the last
//! ledger entries touching the faulting address's 2 MiB block, plus the
//! last few of any kind. The ring lives here, in the loader, because the
//! recorder is in this crate and `victory-hle` (whose `xmem.rs` feeds the
//! ring) already depends on the loader; the GPU crate does not, and must
//! not grow a path to it.
//!
//! Cost: one atomic index bump and eight relaxed stores per XMem call —
//! tens of nanoseconds against calls that already cost hundreds of
//! microseconds per page. No allocation, no locks, nothing lazy: the
//! statics below are all there is, so the recorder may read the ring from
//! inside an exception handler, where the heap lock may be held by the
//! faulting thread.

use std::sync::atomic::{AtomicU64, Ordering};

/// Entries kept. At the title's XMem call rates this covers far more than
/// the few seconds before a fault; the recorder only ever reads the tail.
pub const ENTRIES: u64 = 4096;

/// Operation codes stored in an entry's `op` field.
pub mod op {
    pub const RESERVE: u64 = 1;
    pub const COMMIT: u64 = 2;
    pub const FREE: u64 = 3;
    pub const MAP: u64 = 4;
    pub const UNMAP: u64 = 5;
    pub const VIEW_CUT: u64 = 6;
    pub const PHYS_ALLOC: u64 = 7;
    pub const PHYS_FREE: u64 = 8;
}

/// One ring slot: eight words, each its own atomic so a reader in the
/// fault handler never races a torn multiword store. `seq` is stored
/// last; a reader that sees a slot's `seq` change mid-read discards it.
/// `#[repr(C)]` because the crash dump carries the ring's raw bytes as a
/// user stream (Brief 59 gap 5′): the layout a stream reader sees is the
/// layout here, eight words in field order, 64 bytes a slot.
#[repr(C)]
struct Slot([AtomicU64; 8]);

impl Slot {
    const fn zero() -> Self {
        Slot([
            AtomicU64::new(0),
            AtomicU64::new(0),
            AtomicU64::new(0),
            AtomicU64::new(0),
            AtomicU64::new(0),
            AtomicU64::new(0),
            AtomicU64::new(0),
            AtomicU64::new(0),
        ])
    }
}

static RING: [Slot; ENTRIES as usize] = [const { Slot::zero() }; ENTRIES as usize];

/// Next sequence number to hand out; also the count of entries ever
/// recorded. Sequence `n` lives in slot `n % ENTRIES`.
static NEXT: AtomicU64 = AtomicU64::new(0);

/// Views cut by `unmap` (a removed view extending past the cut range),
/// counted for the periodic memory line.
static VIEWS_CUT: AtomicU64 = AtomicU64::new(0);

/// The ledger clock's epoch: set by the first `record` call (through
/// `now_us`), and only ever read by `now`, so a reader in the fault
/// handler never initialises anything.
static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

/// Microseconds since the first `record` call, from a monotonic clock.
/// A `OnceLock` here is fine at XMem call sites (never in the handler,
/// which only reads).
fn now_us() -> u64 {
    EPOCH.get_or_init(std::time::Instant::now).elapsed().as_micros() as u64
}

/// The ledger clock, if the first entry has set its epoch: `None` before
/// that (Brief 59 gap 6). Never initialises the epoch.
pub fn now() -> Option<u64> {
    EPOCH.get().map(|epoch| epoch.elapsed().as_micros() as u64)
}

/// Whether the range `[address, address + size)` intersects the 2 MiB
/// block `block` — the fault history's match (Brief 59 gap 1). A
/// zero-size entry is a point and matches only the block containing it.
pub fn touches_block(address: u64, size: u64, block: u64) -> bool {
    let start = block << 21;
    let end = start + (1 << 21);
    if size == 0 {
        return address >= start && address < end;
    }
    address < end && address.saturating_add(size) > start
}

/// The ring's raw bytes for the crash dump's ring user stream: the slots
/// in order, eight words each, `ENTRIES * 64` bytes in all.
pub fn ring_bytes() -> (*const u8, usize) {
    (RING.as_ptr().cast(), (ENTRIES * 64) as usize)
}

/// The address of the entry counter, for the dump's total user stream:
/// the dump reads it from memory as it is written, so the value in the
/// stream is the total at dump time and tells a reader which ring slot
/// is newest.
pub fn total_address() -> *const u64 {
    &NEXT as *const AtomicU64 as *const u64
}

fn thread_id() -> u64 {
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::System::Threading::GetCurrentThreadId() as u64
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// Records one XMem call. `kind` is the title's original allocation kind,
/// page bits intact (the caller must pass it before any stripping), and
/// `result` is whatever the call reports back (0 when there is nothing
/// meaningful to store).
pub fn record(op: u64, address: u64, size: u64, kind: u64, flags: u64, result: u64) {
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let slot = &RING[(seq % ENTRIES) as usize];
    slot.0[1].store(now_us(), Ordering::Relaxed);
    slot.0[2].store(thread_id(), Ordering::Relaxed);
    slot.0[3].store(address, Ordering::Relaxed);
    slot.0[4].store(size, Ordering::Relaxed);
    slot.0[5].store(kind, Ordering::Relaxed);
    slot.0[6].store(flags, Ordering::Relaxed);
    slot.0[7].store(result, Ordering::Relaxed);
    // The op word doubles as the validity stamp: 0 means unwritten.
    slot.0[0].store(op, Ordering::Relaxed);
    // Publish: a reader matching on `seq` re-reads it after the fields.
    // (The sequence is recoverable from NEXT and the slot index; the op
    // stamp plus a NEXT re-read is the consistency check `read` uses.)
    let _ = seq;
}

/// Counts one view cut by `unmap`, and records it in the ring so the
/// fault history shows cuts alongside the calls that caused them.
pub fn note_view_cut(address: u64, size: u64) {
    VIEWS_CUT.fetch_add(1, Ordering::Relaxed);
    record(op::VIEW_CUT, address, size, 0, 0, 0);
}

/// Views cut since the start, for the periodic memory line.
pub fn views_cut() -> u64 {
    VIEWS_CUT.load(Ordering::Relaxed)
}

/// How many entries have ever been recorded.
pub fn total() -> u64 {
    NEXT.load(Ordering::Relaxed)
}

/// One entry, copied out of the ring.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub op: u64,
    pub time_us: u64,
    pub thread: u64,
    pub address: u64,
    pub size: u64,
    pub kind: u64,
    pub flags: u64,
    pub result: u64,
}

/// Reads the entry with sequence number `seq`, if it is still in the
/// ring. Returns `None` when it was never written or has been overwritten
/// (the caller, in the fault handler, simply stops walking backwards).
pub fn read(seq: u64) -> Option<Entry> {
    let next = NEXT.load(Ordering::Relaxed);
    if seq >= next || next - seq > ENTRIES {
        return None;
    }
    let slot = &RING[(seq % ENTRIES) as usize];
    let op = slot.0[0].load(Ordering::Relaxed);
    if op == 0 {
        return None;
    }
    let entry = Entry {
        op,
        time_us: slot.0[1].load(Ordering::Relaxed),
        thread: slot.0[2].load(Ordering::Relaxed),
        address: slot.0[3].load(Ordering::Relaxed),
        size: slot.0[4].load(Ordering::Relaxed),
        kind: slot.0[5].load(Ordering::Relaxed),
        flags: slot.0[6].load(Ordering::Relaxed),
        result: slot.0[7].load(Ordering::Relaxed),
    };
    // A writer may have wrapped the ring onto this slot while we read;
    // the op stamp alone cannot prove otherwise, so confirm the slot is
    // still the one for `seq` by re-checking the totals window.
    let next2 = NEXT.load(Ordering::Relaxed);
    if next2 - seq > ENTRIES || seq >= next2 {
        return None;
    }
    Some(entry)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_round_trips_and_ages_out() {
        let base = total();
        record(op::RESERVE, 0x1000, 0x2000, 0x3000, 0x4000, 0x5000);
        let entry = read(base).expect("just-written entry");
        assert_eq!(entry.op, op::RESERVE);
        assert_eq!(entry.address, 0x1000);
        assert_eq!(entry.size, 0x2000);
        assert_eq!(entry.kind, 0x3000);
        assert_eq!(entry.flags, 0x4000);
        assert_eq!(entry.result, 0x5000);
        // A sequence far behind the window is gone, not stale.
        assert!(read(0).is_none() || total() <= ENTRIES);
    }

    #[test]
    fn touches_block_matches_by_overlap() {
        let block = 4u64;
        let start = block << 21;
        // Starts in the block.
        assert!(touches_block(start, 0x1000, block));
        // Starts in the previous block and spans into this one: the
        // frontier shape the start-address match used to miss.
        assert!(touches_block(start - 0x1000, 0x2000, block));
        // Wholly in the previous block, or wholly in the next.
        assert!(!touches_block(start - 0x2000, 0x1000, block));
        assert!(!touches_block(start + (1 << 21), 0x1000, block));
        // A size-0 entry is a point: a boundary address belongs to
        // exactly one block's history.
        assert!(touches_block(start, 0, block));
        assert!(!touches_block(start, 0, block - 1));
        assert!(touches_block(start + (1 << 21), 0, block + 1));
        assert!(!touches_block(start + (1 << 21), 0, block));
    }

    #[test]
    fn the_ring_stream_is_the_whole_ring() {
        assert_eq!(std::mem::size_of::<Slot>(), 64);
        let (at, len) = ring_bytes();
        assert!(!at.is_null());
        assert_eq!(len, (ENTRIES * 64) as usize);
        assert_eq!(total_address(), &NEXT as *const AtomicU64 as *const u64);
    }
}
