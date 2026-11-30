//! Title memory the GPU only reads (`VICTORY_GPURO_SPLIT=1`; off by default).
//!
//! The title says how each processor may reach the memory it reserves: the
//! protection it asks `XMemVirtualAlloc` for carries, beside the CPU's
//! (`PAGE_READWRITE`, 0x04), the GPU's: read (0x1000, 0x8000) and write
//! (0x2000, 0x10000). Memory the GPU may read and not write cannot be written
//! by any shader. A shader's declared writes (a view it may store through,
//! `Shadow::gpu_writes`, or the views it picks by index, `crate::picked`)
//! often cover such memory all the same: a buffer view spans memory of
//! several allocations. Those parts need no snapshot before the submission,
//! no compare after it, nothing copied back and no wait on their account;
//! they are cut from the declarations here.
//!
//! The ranges are those of the reservations that asked for it, as the title
//! made them (`XMemVirtualAlloc`, the parts of a placeholder it splits off
//! with `MEM_REPLACE_PLACEHOLDER`), each noted again by every such call over
//! it, and forgotten when the memory is freed or decommitted
//! (`watch::title_memory_freed`) or allocated by another path
//! (`XMemAllocDefault`'s watched blocks). Physical pages mapped into a
//! reservation take its protection (`XMemMapPhysicalPages` has none of its
//! own), so a mapping leaves the ranges as they are.
//!
//! What it does not touch: copies of title memory into its host copies (the
//! CPU's writes reach the card as before), and the write watch.

use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

/// Whether it is on (`VICTORY_GPURO_SPLIT=1`; off). Read once: the ranges
/// are kept from the start or not at all.
pub(crate) fn on() -> bool {
    #[cfg(test)]
    if ON_IN_TEST.get() {
        return true;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_GPURO_SPLIT").is_some_and(|v| v == "1"))
}

#[cfg(test)]
thread_local! {
    static ON_IN_TEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether memory asked for as `protect` is read by the GPU and never
/// written by it: the CPU's read-write (0x04), a GPU read bit (0x1000,
/// 0x8000) and no GPU write bit (0x2000, 0x10000).
pub(crate) fn read_only(protect: u32) -> bool {
    const CPU_READ_WRITE: u32 = 0x04;
    const GPU_READ: u32 = 0x1000 | 0x8000;
    const GPU_WRITE: u32 = 0x2000 | 0x1_0000;
    protect & CPU_READ_WRITE != 0 && protect & GPU_READ != 0 && protect & GPU_WRITE == 0
}

/// The ranges, in order, none touching another.
static RANGES: RwLock<Vec<(usize, usize)>> = RwLock::new(Vec::new());
/// Whether [`RANGES`] holds any: the declarations look no further if not.
static ANY: AtomicBool = AtomicBool::new(false);
/// Cut from declarations since the start: ranges, bytes.
pub(crate) static TRIMMED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// `[at, at + size)` was reserved or committed as `protect` (the title's,
/// console bits and all): read-only for the GPU from now on, or not.
pub(crate) fn noted(at: usize, size: usize, protect: u32) {
    if !on() || size == 0 {
        return;
    }
    let mut ranges = RANGES.write().unwrap_or_else(|e| e.into_inner());
    if read_only(protect) {
        insert(&mut ranges, at, at.saturating_add(size));
    } else {
        remove(&mut ranges, at, at.saturating_add(size));
    }
    ANY.store(!ranges.is_empty(), Relaxed);
}

/// `[at, at + size)` is no longer what was noted (freed, decommitted, or
/// another allocation's).
pub(crate) fn forgotten(at: usize, size: usize) {
    if !ANY.load(Relaxed) || size == 0 {
        return;
    }
    let mut ranges = RANGES.write().unwrap_or_else(|e| e.into_inner());
    remove(&mut ranges, at, at.saturating_add(size));
    ANY.store(!ranges.is_empty(), Relaxed);
}

/// Whether any range is noted: a declaration looks no further if not (and
/// none ever is with the switch off).
pub(crate) fn any() -> bool {
    ANY.load(Relaxed)
}

/// The parts of `[at, at + len)` the GPU may write (all of it unless some
/// is read-only for it), each `(at, len)`; the bytes cut are counted (per
/// declaration, repeats included: a relative signal).
pub(crate) fn writable(at: usize, len: usize) -> Vec<(usize, usize)> {
    if !any() || len == 0 {
        return vec![(at, len)];
    }
    let ranges = RANGES.read().unwrap_or_else(|e| e.into_inner());
    let parts = subtract(&ranges, at, at.saturating_add(len));
    drop(ranges);
    let kept: usize = parts.iter().map(|p| p.1).sum();
    if kept < len {
        TRIMMED[0].fetch_add(1, Relaxed);
        TRIMMED[1].fetch_add((len - kept) as u64, Relaxed);
    }
    parts
}

/// Adds `[a, b)` to `ranges`, merging what it overlaps or touches.
fn insert(ranges: &mut Vec<(usize, usize)>, a: usize, b: usize) {
    if a >= b {
        return;
    }
    // The first that ends at or after `a`, and the first that starts after `b`.
    let i = ranges.partition_point(|r| r.1 < a);
    let j = ranges.partition_point(|r| r.0 <= b);
    let (mut a, mut b) = (a, b);
    if i < j {
        a = a.min(ranges[i].0);
        b = b.max(ranges[j - 1].1);
    }
    ranges.splice(i..j, [(a, b)]);
}

/// Takes `[a, b)` out of `ranges`, splitting what it cuts.
fn remove(ranges: &mut Vec<(usize, usize)>, a: usize, b: usize) {
    if a >= b {
        return;
    }
    let i = ranges.partition_point(|r| r.1 <= a);
    let j = ranges.partition_point(|r| r.0 < b);
    if i >= j {
        return;
    }
    let mut kept = Vec::with_capacity(2);
    if ranges[i].0 < a {
        kept.push((ranges[i].0, a));
    }
    if ranges[j - 1].1 > b {
        kept.push((b, ranges[j - 1].1));
    }
    ranges.splice(i..j, kept);
}

/// `[a, b)` without `ranges`, as `(at, len)` parts.
fn subtract(ranges: &[(usize, usize)], a: usize, b: usize) -> Vec<(usize, usize)> {
    let mut parts = Vec::new();
    let mut at = a;
    let i = ranges.partition_point(|r| r.1 <= a);
    for &(start, end) in &ranges[i..] {
        if start >= b {
            break;
        }
        if start > at {
            parts.push((at, start - at));
        }
        at = at.max(end);
    }
    if at < b {
        parts.push((at, b - at));
    }
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_only_is_cpu_read_write_gpu_read_and_no_gpu_write() {
        for p in [0x8404, 0x1004, 0x9004] {
            assert!(read_only(p), "{p:#x}");
        }
        for p in [0x2004, 0x2404, 0x2_2004, 0x4_2404, 0x1_0404, 0x1, 0x801, 0x04, 0x02, 0x1002, 0x3004] {
            assert!(!read_only(p), "{p:#x}");
        }
    }

    #[test]
    fn ranges_merge_split_and_subtract() {
        let mut r = Vec::new();
        insert(&mut r, 10, 20);
        insert(&mut r, 30, 40);
        insert(&mut r, 20, 25); // touches: merged
        assert_eq!(r, [(10, 25), (30, 40)]);
        insert(&mut r, 24, 31);
        assert_eq!(r, [(10, 40)]);
        remove(&mut r, 15, 18);
        assert_eq!(r, [(10, 15), (18, 40)]);
        remove(&mut r, 0, 12);
        remove(&mut r, 38, 100);
        assert_eq!(r, [(12, 15), (18, 38)]);
        remove(&mut r, 15, 18); // nothing there
        assert_eq!(r, [(12, 15), (18, 38)]);
        assert_eq!(subtract(&r, 0, 50), [(0, 12), (15, 3), (38, 12)]);
        assert_eq!(subtract(&r, 13, 14), []);
        assert_eq!(subtract(&r, 14, 20), [(15, 3)]);
        assert_eq!(subtract(&[], 5, 9), [(5, 4)]);
    }

    /// Off (the default), nothing is kept and every declaration stands whole.
    #[test]
    fn off_keeps_nothing() {
        noted(1 << 40, 1 << 20, 0x8404);
        assert_eq!(writable(1 << 40, 4096), [(1 << 40, 4096)]);
    }

    /// On: a read-only reservation is cut from what overlaps it, until a
    /// commit over part of it asks for GPU writes, or it is forgotten.
    #[test]
    fn a_read_only_reservation_is_cut_until_noted_again_or_forgotten() {
        const AT: usize = 3 << 40;
        ON_IN_TEST.set(true);
        noted(AT, 0x10000, 0x8404);
        assert_eq!(writable(AT - 0x100, 0x200), [(AT - 0x100, 0x100)]);
        assert_eq!(writable(AT + 0x100, 0x100), []);
        noted(AT + 0x4000, 0x1000, 0x2404); // the GPU may write this part
        assert_eq!(writable(AT + 0x3000, 0x3000), [(AT + 0x4000, 0x1000)]);
        forgotten(AT, 0x8000);
        assert_eq!(writable(AT + 0x7000, 0x2000), [(AT + 0x7000, 0x1000)]);
        forgotten(AT, 0x10000);
        assert_eq!(writable(AT + 0x8000, 0x100), [(AT + 0x8000, 0x100)]);
        ON_IN_TEST.set(false);
    }
}
