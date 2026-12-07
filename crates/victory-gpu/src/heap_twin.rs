//! The title's 32-bit graphics heap with a write-only twin on the card
//! (`VICTORY_HEAP_TWIN=1`, off by default).
//!
//! The shader-visible descriptor heaps the title places in its 32-bit
//! graphics heap are kept as watched private memory on the host, and the
//! card's reads of their records are served by the heap-sync rounds
//! ([`crate::descriptor::sync_heaps`]) mirroring each changed record into
//! a host heap. With this on, such a heap also gets a twin: an upload-heap
//! allocation of the heap's own size, at the same offsets, that only the
//! host writes and the card reads. At each sync round the round's own
//! dirty ranges — the write-watch set the round took — are copied into
//! the twin as well, so the twin is exactly as current as the round left
//! the host heap, and a card read of the heap's bytes can be served from
//! the twin ([`served`]) at the same offset.
//!
//! The twin composes with the rounds, never replaces them: `SYNC_ROUNDS`
//! and the mirroring run exactly as before, the twin is refreshed inside
//! the same rounds from the same dirty set, and with the switch off
//! nothing here runs and no twin is made. A twin whose heap goes away is
//! forgotten with it ([`forget`], from `Heap::drop`).
//!
//! The constant-buffer alignment patching rides on this switch (it is
//! meaningless without a twin to serve the aligned views from): with the
//! twin on, [`crate::descriptor::host`] makes the host view of a title
//! constant buffer that is not on 256 bytes from the twin's copy of its
//! bytes at a 256-byte offset ([`cbv_slot`]), instead of leaving the slot
//! unmade and the draw's table to be rebuilt around a copy at submission.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

/// The most bytes of one heap a twin is made for (a twin is commit on the
/// host and memory on the card both).
const MOST: u64 = 512 << 20;

/// The alignment the host asks of a constant buffer view.
pub(crate) const CBV_ALIGN: u64 = 256;

/// Whether the heap twin is on (`VICTORY_HEAP_TWIN=1`; unset or anything
/// else: off, the sync-rounds path exactly as before).
pub(crate) fn on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HEAP_TWIN").is_some_and(|v| v == "1"))
}

/// Whether the constant-buffer alignment patching is on: with the heap
/// twin, and only with it.
pub(crate) fn cbv_align_on() -> bool {
    on()
}

/// A heap's twin on the card: an upload buffer of the heap's size, mapped
/// for the host's writes, read by the card at the heap's own offsets.
struct Twin {
    /// The title heap's first byte (its key).
    start: u64,
    len: u64,
    buffer: ID3D12Resource,
    data: *mut u8,
    /// Aligned copies of constant buffers ([`cbv_slot`]): the buffer's
    /// offset in the heap, the copy's offset in the twin (on 256 bytes,
    /// past the heap's own bytes), and its size. A round that takes a
    /// dirty range over a buffer's bytes refreshes its copy too.
    aligned: Vec<(u64, u64, u64)>,
    /// The twin allocation's whole size: the heap's bytes, then the
    /// aligned copies' area, of which `next` is the first free offset.
    whole: u64,
    next: u64,
}

// SAFETY: the buffer is free-threaded; `data` is written only under
// `TWINS`, by the sync-round thread and at [`note_heap`].
unsafe impl Send for Twin {}

static TWINS: Mutex<Vec<Twin>> = Mutex::new(Vec::new());

/// Since the start: twins made, their bytes; ranges copied up into a
/// twin, their bytes; constant-buffer views served at an aligned offset
/// of a twin.
static STATS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// Makes the twin of the heap at `[start, start + len)`, if the switch is
/// on, the heap lies in the title's 32-bit graphics heap and no twin of
/// it stands. Called with the heap's `pending` lock held, before the
/// `SYNC_ROUNDS` section that publishes the host heap (the tree's lock
/// order: `pending` -> `SYNC_ROUNDS`; `TWINS` is taken only inside
/// `pending` or alone, never the reverse). The twin starts as a copy of
/// what the heap holds now; the rounds keep it current from there.
pub(crate) fn note_heap(start: u64, len: u64) {
    if !on() || len == 0 || len > MOST || start.checked_add(len).is_none_or(|end| end > 1 << 32) {
        return;
    }
    let mut twins = TWINS.lock().unwrap_or_else(|e| e.into_inner());
    if twins.iter().any(|t| t.start == start) {
        return;
    }
    let Some(host) = crate::host::host() else { return };
    // The heap's bytes, then room for aligned copies past them.
    let whole = len + (len / 4).max(1 << 20);
    let Some((buffer, data)) = host.upload_buffer(whole) else { return };
    // SAFETY: `data` maps the whole twin; the heap's bytes are read
    // through the kernel, which fails a range instead of faulting where
    // a page is not there (those bytes stay zeroed in the twin until a
    // round copies them).
    unsafe {
        let mut at = 0usize;
        while at < len as usize {
            let n = (len as usize - at).min(64 << 10);
            let dst = std::slice::from_raw_parts_mut(data.add(at), n);
            crate::host::read_into((start as usize + at) as *const u8, dst);
            at += n;
        }
    }
    STATS[0].fetch_add(1, Relaxed);
    STATS[1].fetch_add(len, Relaxed);
    tracing::info!(
        start = format_args!("{start:#x}"),
        len,
        "heap twin: a write-only twin of the title's graphics heap on the card"
    );
    twins.push(Twin { start, len, buffer, data, aligned: Vec::new(), whole, next: len.next_multiple_of(CBV_ALIGN) });
}

/// Copies a sync round's dirty ranges of the heap at `start` into its
/// twin, at the same offsets. Called from the round itself
/// ([`crate::descriptor::sync_heaps`]) with the ranges the round took
/// from the write-watch; the round's own mirroring is untouched.
pub(crate) fn refresh(start: u64, taken: &[(usize, usize)]) {
    if !on() || taken.is_empty() {
        return;
    }
    let twins = TWINS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(twin) = twins.iter().find(|t| t.start == start) else { return };
    let (lo, hi) = (twin.start as usize, (twin.start + twin.len) as usize);
    for &(from, to) in taken {
        let (from, to) = (from.max(lo), to.min(hi));
        if from >= to {
            continue;
        }
        // SAFETY: as in [`note_heap`]: the range lies in the twin, and
        // the title's bytes are read through the kernel.
        unsafe {
            let dst = std::slice::from_raw_parts_mut(twin.data.add(from - lo), to - from);
            if crate::host::read_into(from as *const u8, dst) {
                STATS[2].fetch_add(1, Relaxed);
                STATS[3].fetch_add((to - from) as u64, Relaxed);
            }
        }
        // The same bytes in any aligned copy of a constant buffer over
        // this range, at the copy's offset.
        for &(src, dst, size) in &twin.aligned {
            let (s, e) = (lo + src as usize, lo + (src + size) as usize);
            let (f, t) = (from.max(s), to.min(e));
            if f >= t {
                continue;
            }
            // SAFETY: as above; the copy's range lies in the twin past
            // the heap's own bytes.
            unsafe {
                let out = std::slice::from_raw_parts_mut(twin.data.add((dst + (f - s) as u64) as usize), t - f);
                crate::host::read_into(f as *const u8, out);
            }
        }
    }
}

/// The card address of the twin's copy of `address` (a byte of a twinned
/// heap), at the same offset in the twin, and the twin buffer to keep
/// while a view of it stands: where a card read of the heap's bytes is
/// served from. `None`: no twin holds it (or the switch is off).
pub(crate) fn served(address: u64) -> Option<(u64, ID3D12Resource)> {
    if !on() {
        return None;
    }
    let twins = TWINS.lock().unwrap_or_else(|e| e.into_inner());
    let twin = twins.iter().find(|t| address >= t.start && address < t.start + t.len)?;
    let offset = address - twin.start;
    // SAFETY: a live buffer.
    Some((unsafe { twin.buffer.GetGPUVirtualAddress() } + offset, twin.buffer.clone()))
}

/// Where a constant buffer of `size` bytes at title `address` is served
/// from, on 256 bytes: the twin of the heap holding it holds a copy of
/// the buffer's bytes at an aligned offset past the heap's own bytes,
/// made now from the title's bytes and refreshed by the rounds
/// ([`refresh`]) whenever the buffer's range is dirty. Returns the twin
/// address to make the view at and the twin buffer to keep while the
/// view stands. `None`: no twin holds the buffer, or the aligned area
/// is full (the caller then does what it did before).
pub(crate) fn cbv_slot(address: u64, size: u64) -> Option<(u64, ID3D12Resource)> {
    if !cbv_align_on() || size == 0 || size > MOST {
        return None;
    }
    let mut twins = TWINS.lock().unwrap_or_else(|e| e.into_inner());
    let twin = twins.iter_mut().find(|t| address >= t.start && address + size <= t.start + t.len)?;
    let offset = address - twin.start;
    if let Some(&(_, dst, _)) = twin.aligned.iter().find(|&&(src, _, s)| src == offset && s == size) {
        // SAFETY: a live buffer.
        return Some((unsafe { twin.buffer.GetGPUVirtualAddress() } + dst, twin.buffer.clone()));
    }
    let dst = twin.next;
    let next = dst + size.next_multiple_of(CBV_ALIGN);
    if next > twin.whole {
        return None;
    }
    twin.next = next;
    twin.aligned.push((offset, dst, size));
    // SAFETY: the copy's range lies in the twin past the heap's own
    // bytes; the title's bytes are read through the kernel.
    unsafe {
        let out = std::slice::from_raw_parts_mut(twin.data.add(dst as usize), size as usize);
        crate::host::read_into(address as *const u8, out);
    }
    STATS[4].fetch_add(1, Relaxed);
    // SAFETY: a live buffer.
    Some((unsafe { twin.buffer.GetGPUVirtualAddress() } + dst, twin.buffer.clone()))
}

/// The heap at `start` is gone: its twin goes with it.
pub(crate) fn forget(start: u64) {
    if !on() {
        return;
    }
    TWINS.lock().unwrap_or_else(|e| e.into_inner()).retain(|t| t.start != start);
}

/// For the frame-rate line.
pub(crate) fn log(frames: f64) {
    if !on() {
        return;
    }
    let s: Vec<u64> = STATS.iter().map(|s| s.load(Relaxed)).collect();
    let copied = STATS[3].swap(0, Relaxed);
    tracing::info!(
        "heap twin (VICTORY_HEAP_TWIN=1): {} twins of the title's graphics heap on the card ({} MB), \
         {} ranges copied up since the start, {:.1} KB copied up per frame this stretch, {} constant-buffer views served at a 256-byte offset of a twin",
        s[0],
        s[1] >> 20,
        s[2],
        copied as f64 / frames.max(1e-9) / 1024.0,
        s[4],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alignment_rounds_up_to_256() {
        assert_eq!(0u64.next_multiple_of(CBV_ALIGN), 0);
        assert_eq!(16u64.next_multiple_of(CBV_ALIGN), 256);
        assert_eq!(256u64.next_multiple_of(CBV_ALIGN), 256);
        assert_eq!(0x1010u64.next_multiple_of(CBV_ALIGN), 0x1100);
    }

    /// With the switch unset (as in tests), nothing is served and no
    /// aligned slot is given out.
    #[test]
    fn off_by_default_serves_nothing() {
        if !on() {
            assert!(served(0x3431_0010).is_none());
            assert!(cbv_slot(0x3431_0010, 256).is_none());
        }
    }
}
