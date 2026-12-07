//! Copy-back lane policies: how card-written bytes are compared, merged,
//! staged, pooled and brought back into title memory.
//!
//! Each mechanism here is a small, separately switched piece of the
//! copy-back path. The pure planning and byte work lives in this module;
//! the call sites in `shadow`, `host`, `texback`, `texture` and
//! `resource` decide when a piece applies. Switches follow the tree's
//! pattern: `VICTORY_*` environment variables read once, `0` always
//! turns a switch off.

#![cfg_attr(not(feature = "diagnostics"), allow(dead_code))]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

/// Whether `name` is on, with `default` when it is unset.
pub(crate) fn on(name: &str, default: bool) -> bool {
    match std::env::var_os(name) {
        None => default,
        Some(v) => v != "0",
    }
}

fn cached(name: &'static str, default: bool) -> bool {
    // One slot per distinct switch is overkill; the callers each keep
    // their own `OnceLock` where the read is hot. This helper is for
    // cold paths.
    on(name, default)
}

/// A numeric switch: `name` parsed as `u64`, `default` when unset or
/// unparsable.
pub(crate) fn value(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(default)
}

/// Counters for this lane, logged by the call sites that own a line.
#[derive(Default)]
pub(crate) struct Counters {
    pub landed_from_bar: AtomicU64,
    pub masked_patches: AtomicU64,
    #[allow(dead_code)] // switchboard helper: consulted when its switch is on
    pub masked_patch_bytes_saved: AtomicU64,
    #[allow(dead_code)] // switchboard counter: read by the counter dump when its mechanism runs
    pub readback_pool_hits: AtomicU64,
    #[allow(dead_code)] // switchboard counter: read by the counter dump when its mechanism runs
    pub readback_pool_misses: AtomicU64,
    pub zero_staging_skips: AtomicU64,
    pub hash_backoff_skips: AtomicU64,
    pub diff_pages_sent: AtomicU64,
    #[allow(dead_code)] // switchboard counter: read by the counter dump when its mechanism runs
    pub diff_pages_skipped: AtomicU64,
    pub fetch_guard_waits: AtomicU64,
    #[allow(dead_code)] // switchboard counter: read by the counter dump when its mechanism runs
    pub scoped_flush_hits: AtomicU64,
    pub texback_card_direct: AtomicU64,
    pub gpu_resident_faults: AtomicU64,
    pub gpu_resident_demotions: AtomicU64,
    pub late_land_kept: AtomicU64,
}

pub(crate) static COUNTERS: Counters = Counters {
    landed_from_bar: AtomicU64::new(0),
    masked_patches: AtomicU64::new(0),
    masked_patch_bytes_saved: AtomicU64::new(0),
    readback_pool_hits: AtomicU64::new(0),
    readback_pool_misses: AtomicU64::new(0),
    zero_staging_skips: AtomicU64::new(0),
    hash_backoff_skips: AtomicU64::new(0),
    diff_pages_sent: AtomicU64::new(0),
    diff_pages_skipped: AtomicU64::new(0),
    fetch_guard_waits: AtomicU64::new(0),
    scoped_flush_hits: AtomicU64::new(0),
    texback_card_direct: AtomicU64::new(0),
    gpu_resident_faults: AtomicU64::new(0),
    gpu_resident_demotions: AtomicU64::new(0),
    late_land_kept: AtomicU64::new(0),
};

// ---------------------------------------------------------------------
// Wide byte work for the CPU merge/compare path.
//
// The merge and the difference scans run over the same three slices the
// serial code always used; the wide forms walk 32-byte lanes so the
// compiler emits vector compares and masks on every target, and fall
// back to the identical byte loop for the tail. Results are byte-for-
// byte the serial semantics.

/// Whether the wide byte work is used (`VICTORY_SIMD_COPYBACK`, on
/// unless `0`).
pub(crate) fn simd_copyback() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_SIMD_COPYBACK", true))
}

const LANE: usize = 32;

/// `merge_piece` semantics, wide: every byte the card changed (`now`
/// differs from `held`) goes into `title` and into `held`; returns
/// whether `title` changed.
pub(crate) fn merge_piece_wide(now: &[u8], held: &mut [u8], title: &mut [u8]) -> bool {
    let n = now.len().min(held.len()).min(title.len());
    let (now, held, title) = (&now[..n], &mut held[..n], &mut title[..n]);
    let mut differs = 0u8;
    let lanes = n / LANE;
    for i in 0..lanes {
        let at = i * LANE;
        let lane_now: [u8; LANE] = now[at..at + LANE].try_into().unwrap();
        let lane_held: [u8; LANE] = held[at..at + LANE].try_into().unwrap();
        let lane_title: [u8; LANE] = title[at..at + LANE].try_into().unwrap();
        let mut out_title = [0u8; LANE];
        let mut out_held = [0u8; LANE];
        for j in 0..LANE {
            let wrote = if lane_now[j] != lane_held[j] { 0xffu8 } else { 0 };
            let merged = (lane_title[j] & !wrote) | (lane_now[j] & wrote);
            differs |= merged ^ lane_title[j];
            out_title[j] = merged;
            out_held[j] = (lane_held[j] & !wrote) | (lane_now[j] & wrote);
        }
        title[at..at + LANE].copy_from_slice(&out_title);
        held[at..at + LANE].copy_from_slice(&out_held);
    }
    for i in lanes * LANE..n {
        let wrote = if now[i] != held[i] { 0xffu8 } else { 0 };
        let merged = (title[i] & !wrote) | (now[i] & wrote);
        differs |= merged ^ title[i];
        title[i] = merged;
        held[i] = (held[i] & !wrote) | (now[i] & wrote);
    }
    differs != 0
}

/// Where `a` and `b` first differ within their common length, wide.
pub(crate) fn first_difference_wide(a: &[u8], b: &[u8]) -> Option<usize> {
    let len = a.len().min(b.len());
    let (a, b) = (&a[..len], &b[..len]);
    let lanes = len / LANE;
    for i in 0..lanes {
        let at = i * LANE;
        if a[at..at + LANE] != b[at..at + LANE] {
            return a[at..at + LANE]
                .iter()
                .zip(&b[at..at + LANE])
                .position(|(x, y)| x != y)
                .map(|j| at + j);
        }
    }
    a[lanes * LANE..].iter().zip(&b[lanes * LANE..]).position(|(x, y)| x != y).map(|j| lanes * LANE + j)
}

/// Where `a` and `b` last differ within their common length, wide.
pub(crate) fn last_difference_wide(a: &[u8], b: &[u8]) -> Option<usize> {
    let len = a.len().min(b.len());
    let (a, b) = (&a[..len], &b[..len]);
    if let Some(j) = a[len / LANE * LANE..]
        .iter()
        .zip(&b[len / LANE * LANE..])
        .rposition(|(x, y)| x != y)
    {
        return Some(len / LANE * LANE + j);
    }
    for i in (0..len / LANE).rev() {
        let at = i * LANE;
        if a[at..at + LANE] != b[at..at + LANE] {
            return a[at..at + LANE]
                .iter()
                .zip(&b[at..at + LANE])
                .rposition(|(x, y)| x != y)
                .map(|j| at + j);
        }
    }
    None
}

// ---------------------------------------------------------------------
// Two-phase parallel copy planning for large buffers: the plan (which
// chunks, in which order) is made once, then the chunks are handed out
// lock-free. Chunk size is 256 KiB.

pub(crate) const PARALLEL_CHUNK: usize = 256 << 10;

/// The chunk plan for a copy of `len` bytes: `(offset, len)` chunks in
/// order. Empty for a zero-length copy.
pub(crate) fn parallel_copy_plan(len: usize) -> Vec<(usize, usize)> {
    let mut plan = Vec::with_capacity(len.div_ceil(PARALLEL_CHUNK));
    let mut at = 0;
    while at < len {
        let n = PARALLEL_CHUNK.min(len - at);
        plan.push((at, n));
        at += n;
    }
    plan
}

/// Whether a copy of `len` bytes is large enough to plan in chunks
/// (`VICTORY_PARALLEL_COPY`, on unless `0`; threshold 1 MiB).
pub(crate) fn parallel_copy(len: usize) -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_PARALLEL_COPY", true)) && len >= 1 << 20
}

// ---------------------------------------------------------------------
// Changed-page diffing: compare two sides 4 KiB at a time and report
// only the pages that differ. Used for unwatched title memory (no
// write watch, no guards) and for copy diffs that must not re-send
// bytes already copied back.

pub(crate) const PAGE: usize = 4096;

/// The page indices of `[0, len)` whose bytes differ between `a` and
/// `b` (compared over their common length; a page past the shorter
/// side counts as differing when the other side has bytes there).
pub(crate) fn differing_pages(a: &[u8], b: &[u8]) -> Vec<usize> {
    let len = a.len().max(b.len());
    let mut out = Vec::new();
    let mut at = 0;
    while at < len {
        let n = PAGE.min(len - at);
        let (x, y) = (&a[at.min(a.len())..(at + n).min(a.len())], &b[at.min(b.len())..(at + n).min(b.len())]);
        if x.len() != y.len() || x != y {
            out.push(at / PAGE);
        }
        at += n;
    }
    out
}

/// Whether unwatched-memory diffing is on (`VICTORY_UNWATCHED_DIFF`,
/// off unless `1`): a card copy with no write watch is compared 4 KiB
/// at a time and only differing pages are uploaded.
pub(crate) fn unwatched_diff() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_UNWATCHED_DIFF", false))
}

/// Whether the unwatched diff runs as a single pass that both finds
/// and sends differing pages (`VICTORY_UNWATCHED_ONEPASS`, off unless
/// `1`); when off, the plan is made first and then executed.
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn unwatched_onepass() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_UNWATCHED_ONEPASS", false))
}

/// Whether copy diffs are on (`VICTORY_COPY_DIFF`, off unless `1`):
/// only changed 4 KiB blocks of a copy are sent up.
pub(crate) fn copy_diff() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_COPY_DIFF", false))
}

/// Whether bytes already copied back are kept out of later sends of
/// the same range (`VICTORY_COPYBACK_KEEP_COPIED`, off unless `1`).
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn copyback_keep_copied() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_COPYBACK_KEEP_COPIED", false))
}

// ---------------------------------------------------------------------
// Masked patches: a page whose changed runs outnumber the merge cap
// goes back as a masked patch — one record per differing dword with
// its byte mask — instead of a full copy of the page.

/// One masked-patch record: at `offset`, the bytes selected by `mask`
/// take `value`'s bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MaskRecord {
    pub offset: u32,
    pub mask: u8,
    pub value: u32,
}

/// The merge cap: a page with more changed dwords than this is cheaper
/// as a full copy again; at or under it, a masked patch wins.
pub(crate) const MASK_MERGE_CAP: usize = 256;

/// Build the masked patch that turns `before` into `now` over one
/// page, or `None` when a full copy is the cheaper form (too many
/// changed dwords, or nothing changed — the caller tells those apart
/// by comparing the inputs).
pub(crate) fn masked_patch(before: &[u8], now: &[u8]) -> Option<Vec<MaskRecord>> {
    let len = before.len().min(now.len()) / 4 * 4;
    let mut records = Vec::new();
    for at in (0..len).step_by(4) {
        let (x, y) = (&before[at..at + 4], &now[at..at + 4]);
        if x == y {
            continue;
        }
        let mut mask = 0u8;
        for j in 0..4 {
            if x[j] != y[j] {
                mask |= 1 << j;
            }
        }
        records.push(MaskRecord {
            offset: at as u32,
            mask,
            value: u32::from_le_bytes(y.try_into().unwrap()),
        });
        if records.len() > MASK_MERGE_CAP {
            return None;
        }
    }
    Some(records)
}

/// Apply a masked patch to `dst`.
pub(crate) fn apply_masked_patch(dst: &mut [u8], records: &[MaskRecord]) {
    for record in records {
        let at = record.offset as usize;
        if at + 4 > dst.len() {
            continue;
        }
        let value = record.value.to_le_bytes();
        for j in 0..4 {
            if record.mask & (1 << j) != 0 {
                dst[at + j] = value[j];
            }
        }
    }
}

/// Whether masked patches are on (`VICTORY_MASKED_PATCH`, off unless
/// `1`).
pub(crate) fn masked_patch_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_MASKED_PATCH", false))
}

// ---------------------------------------------------------------------
// Placement of creation-time CPU-only copies in card memory the CPU
// maps (a resizable BAR window).
//
// Eligibility is narrow by construction: a buffer counts only when it
// was created without unordered-access permission, so nothing the card
// can write is ever placed here. The refresh and copy paths are the
// ordinary ones — the copy is a normal host copy whose bytes happen to
// lie in card memory — and a copy made this way is expected never to
// be landed from, which the lane counter watches.

/// Whether BAR placement is on (`VICTORY_PC_MEMORY`, off unless `1`).
pub(crate) fn pc_memory() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_PC_MEMORY", false))
}

/// The BAR placement budget in bytes (`VICTORY_PC_MEMORY_BAR_MB`,
/// default 2048 MiB).
pub(crate) fn bar_budget() -> u64 {
    static BUDGET: OnceLock<u64> = OnceLock::new();
    *BUDGET.get_or_init(|| value("VICTORY_PC_MEMORY_BAR_MB", 2048) << 20)
}

/// Whether copied (copy-filled) buffers are preferred for BAR
/// placement (`VICTORY_PC_MEMORY_BAR_COPIED`, on unless `0` when the
/// lane is on) and whether BAR room is tried before other placement
/// (`VICTORY_PC_MEMORY_BAR_FIRST`, off unless `1`).
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn bar_copied() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_PC_MEMORY_BAR_COPIED", true))
}

#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn bar_first() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_PC_MEMORY_BAR_FIRST", false))
}

static BAR_USED: AtomicU64 = AtomicU64::new(0);
static BAR_PLACED: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());

/// Creation-time eligibility, recorded by buffer address range: only
/// buffers created without unordered access are noted.
static NO_UAV_AT_CREATION: std::sync::Mutex<Vec<(u64, u64)>> = std::sync::Mutex::new(Vec::new());

/// Note a buffer's creation-time unordered-access permission.
pub(crate) fn note_creation(start: u64, len: u64, unordered_access: bool) {
    if unordered_access {
        return;
    }
    let mut noted = NO_UAV_AT_CREATION.lock().unwrap_or_else(|e| e.into_inner());
    noted.push((start, start.saturating_add(len)));
}

/// Whether `[start, start+len)` was created without unordered access.
pub(crate) fn no_uav_at_creation(start: u64, len: u64) -> bool {
    let end = start.saturating_add(len);
    NO_UAV_AT_CREATION
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|&(a, b)| a <= start && end <= b)
}

/// Forget creation notes for a released buffer.
pub(crate) fn forget_creation(start: u64) {
    NO_UAV_AT_CREATION.lock().unwrap_or_else(|e| e.into_inner()).retain(|&(a, _)| a != start);
}

/// Try to take `size` bytes of the BAR budget; returns whether the
/// placement fits.
pub(crate) fn bar_take(size: u64) -> bool {
    let budget = bar_budget();
    let mut used = BAR_USED.load(Ordering::Relaxed);
    loop {
        if used.saturating_add(size) > budget {
            return false;
        }
        match BAR_USED.compare_exchange_weak(used, used + size, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return true,
            Err(now) => used = now,
        }
    }
}

/// Note that the copy at `data` was BAR-placed, so a landing from it
/// is counted (it is expected to stay at zero).
pub(crate) fn note_bar_placed(data: usize) {
    BAR_PLACED.lock().unwrap_or_else(|e| e.into_inner()).push(data);
}

/// Whether the copy at `data` was BAR-placed.
pub(crate) fn is_bar_placed(data: usize) -> bool {
    BAR_PLACED.lock().unwrap_or_else(|e| e.into_inner()).contains(&data)
}

/// Count a landing from a BAR-placed copy (the copy-back entry point
/// calls this whenever it writes title memory for such a copy).
pub(crate) fn landed_from_bar() {
    let n = COUNTERS.landed_from_bar.fetch_add(1, Ordering::Relaxed) + 1;
    if n == 1 || n.is_power_of_two() {
        tracing::warn!(landings = n, "a copy placed in card memory was landed from");
    }
}

// ---------------------------------------------------------------------
// Copy admission: which buffers earn a card copy.
//
// The minimum-size test runs against the buffer's logical length, not
// its padded allocation size, and a slice of the copy quota is held
// back for large buffers so a flood of tiny buffers cannot spend the
// whole quota before a large, repeatedly read buffer arrives.

/// The card-copy minimum, in bytes.
pub(crate) const CARD_COPY_MIN: u64 = 64 << 10;
/// Large-buffer threshold for the quota reserve.
pub(crate) const LARGE_BUFFER: u64 = 16 << 20;

/// Whether a buffer of logical length `logical` may take a card copy,
/// given the quota already used and the quota total. Up to an eighth
/// of the quota (capped at 64 MiB) is reserved for buffers of at least
/// [`LARGE_BUFFER`] while any quota remains.
pub(crate) fn admit_card_copy(logical: u64, used: u64, quota: u64) -> bool {
    if logical < CARD_COPY_MIN {
        return false;
    }
    if quota == 0 {
        return true;
    }
    let reserve = (quota / 8).min(64 << 20);
    if logical >= LARGE_BUFFER {
        used.saturating_add(logical) <= quota
    } else {
        used.saturating_add(logical) <= quota.saturating_sub(reserve)
    }
}

// ---------------------------------------------------------------------
// Small read-back and staging policies.

/// The read-back pool's byte cap (`VICTORY_RECYCLE_READBACK_MB`,
/// default 32 MiB) and per-buffer cap (1 MiB): read-back buffers at or
/// under the per-buffer cap are recycled across submissions while the
/// pool's total stays under the cap.
pub(crate) fn recycle_readback_limits() -> (u64, u64) {
    (1 << 20, value("VICTORY_RECYCLE_READBACK_MB", 32) << 20)
}

/// Whether read-back recycling is on (`VICTORY_RECYCLE_READBACK`, off
/// unless `1`).
pub(crate) fn recycle_readback() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_RECYCLE_READBACK", false))
}

/// Whether a staging buffer whose bytes are all zero skips its upload
/// (`VICTORY_STAGING_ZERO_SKIP`, on unless `0`).
pub(crate) fn staging_zero_skip() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_STAGING_ZERO_SKIP", true))
}

/// Whether `bytes` are all zero, wide.
pub(crate) fn all_zero(bytes: &[u8]) -> bool {
    bytes.chunks(LANE).all(|chunk| chunk.iter().all(|&b| b == 0))
}

/// The texture-hash backoff factor (`VICTORY_TEXTURE_HASH_BACKOFF`,
/// default 16): a texture whose hash has been unchanged for a run of
/// checks is rehashed only every this-many checks.
pub(crate) fn texture_hash_backoff() -> u64 {
    static FACTOR: OnceLock<u64> = OnceLock::new();
    *FACTOR.get_or_init(|| value("VICTORY_TEXTURE_HASH_BACKOFF", 16).max(1))
}

/// Whether check number `unchanged_run` (the count of consecutive
/// unchanged hashes for one texture) is due a rehash under the
/// backoff: the first check always runs; after that, one in every
/// `backoff` checks.
pub(crate) fn hash_due(unchanged_run: u64) -> bool {
    let backoff = texture_hash_backoff();
    unchanged_run == 0 || unchanged_run.is_multiple_of(backoff)
}

/// Whether alias copies take the direct path (`VICTORY_ALIAS_DIRECT`,
/// on unless `0`): a copy between two views of one allocation is done
/// as one direct copy instead of through a staging buffer.
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn alias_direct() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_ALIAS_DIRECT", true))
}

// ---------------------------------------------------------------------
// Relay and flight policies on the copy-back lane.

/// Whether the landing thread tells waiters per flight, as soon as the
/// work ahead of a flight's own signal has landed, instead of after
/// everything the card finished (`VICTORY_RELAY_EACH`, off unless
/// `1`).
pub(crate) fn relay_each() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_RELAY_EACH", false))
}

/// Whether copies of card results are made only after their flight
/// lands (`VICTORY_COPY_AFTER_LANDING`, off unless `1`), with
/// ahead copies (`VICTORY_COPY_AHEAD`, count of flights, default 0)
/// let through only where a per-piece miss check follows them.
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn copy_after_landing() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_COPY_AFTER_LANDING", false))
}

#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn copy_ahead() -> u64 {
    static N: OnceLock<u64> = OnceLock::new();
    *N.get_or_init(|| value("VICTORY_COPY_AHEAD", 0))
}

/// Whether late landing is on (`VICTORY_LATE_LAND`, off unless `1`):
/// shader results of buffers at or over the keep threshold stay on the
/// card and are brought back only when the title touches them.
pub(crate) fn late_land() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_LATE_LAND", false))
}

/// The keep-on-card threshold in KiB (`VICTORY_LAND_NOT_KB`, default
/// 1024).
pub(crate) fn land_not_kb() -> u64 {
    static KB: OnceLock<u64> = OnceLock::new();
    *KB.get_or_init(|| value("VICTORY_LAND_NOT_KB", 1024))
}

/// Whether a buffer's results stay on the card under late landing.
pub(crate) fn stays_on_card(len: u64) -> bool {
    late_land() && len >= land_not_kb() << 10
}

/// Whether copy-queue fetches are guarded against in-flight
/// direct-queue writes to the same ranges (`VICTORY_FETCH_GUARD`, off
/// unless `1`): a fetch waits for the newest direct-queue flight that
/// declared any of the fetch's ranges.
pub(crate) fn fetch_guard() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_FETCH_GUARD", false))
}

/// Whether fetches run on a dedicated copy queue (`VICTORY_QUEUE2`;
/// `0`/unset: the ordinary queue, other values name how many copy
/// queues to keep).
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn queue2() -> u64 {
    static N: OnceLock<u64> = OnceLock::new();
    *N.get_or_init(|| value("VICTORY_QUEUE2", 0))
}

/// Whether a copy into title memory flushes only the pending
/// refreshes it overlaps (`VICTORY_SCOPED_FLUSH`, off unless `1`)
/// instead of every pending refresh.
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn scoped_flush() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_SCOPED_FLUSH", false))
}

/// The pending refreshes a copy of `[at, at+len)` must flush under
/// scoped flushing: those overlapping the copy's range.
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn flush_overlaps(
    pending: &[(usize, usize)],
    at: usize,
    len: usize,
) -> Vec<&(usize, usize)> {
    let end = at.saturating_add(len);
    pending.iter().filter(|&&(a, b)| a < end && at < b).collect()
}

// ---------------------------------------------------------------------
// Card-resident pieces of card-written title buffers.
//
// Pieces of a buffer the card writes stay authoritative in card
// memory; the CPU side is pulled back only when the CPU touches the
// piece. Repeated faults on one piece demote it back to the ordinary
// path (circuit breaker: 8 faults or 4 MiB of faulted bytes).

/// Whether card-resident pieces are on (`VICTORY_GPU_RESIDENT`, off
/// unless `1`).
pub(crate) fn gpu_resident() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_GPU_RESIDENT", false))
}

pub(crate) const RESIDENT_FAULT_LIMIT: u64 = 8;
pub(crate) const RESIDENT_FAULT_BYTES: u64 = 4 << 20;

static RESIDENT_FAULTS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<usize, (u64, u64)>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

/// Record a CPU touch of a card-resident piece; returns whether the
/// piece stays resident (under the fault limits) or is demoted.
pub(crate) fn resident_touch(piece: usize, bytes: u64) -> bool {
    if !gpu_resident() {
        return false;
    }
    COUNTERS.gpu_resident_faults.fetch_add(1, Ordering::Relaxed);
    let mut faults = RESIDENT_FAULTS.lock().unwrap_or_else(|e| e.into_inner());
    let entry = faults.entry(piece).or_default();
    entry.0 += 1;
    entry.1 = entry.1.saturating_add(bytes);
    let stays = entry.0 < RESIDENT_FAULT_LIMIT && entry.1 < RESIDENT_FAULT_BYTES;
    if !stays && entry.0 == RESIDENT_FAULT_LIMIT {
        COUNTERS.gpu_resident_demotions.fetch_add(1, Ordering::Relaxed);
    }
    stays
}

// ---------------------------------------------------------------------
// Epoch-ordered in-place copies.
//
// A copy executed from an in-place buffer runs at its list position;
// copies that cross a shader write or a wait are ordered into epoch
// passes so a copy never reads bytes a later-named write has already
// replaced, nor writes bytes an earlier read still needs.

/// Whether epoch-ordered in-place copies are on
/// (`VICTORY_COPIES_FROM_PLACE`, off unless `1`) with epoch ordering
/// (`VICTORY_ORDER_EPOCHS`, on unless `0` when the lane is on).
pub(crate) fn copies_from_place() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_COPIES_FROM_PLACE", false))
}

#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn order_epochs() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_ORDER_EPOCHS", true))
}

/// The epoch of a copy at list position `position`, given the sorted
/// positions of the shader writes and waits it must not cross: the
/// epoch is the count of boundaries at or before the position.
pub(crate) fn epoch_of(position: usize, boundaries: &[usize]) -> usize {
    boundaries.partition_point(|&b| b <= position)
}

// ---------------------------------------------------------------------
// Title-page residency for card-written buffers: pages the card wrote
// stay in card memory, copies and fills over them run as card work,
// and a page comes back only on a CPU touch. This is the same
// residency decision as [`resident_touch`], keyed by page instead of
// piece and without the fault circuit breaker (a first touch is the
// normal path, not a fault).

static VRAM_PAGES: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<usize>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));

/// Whether title pages are kept in card memory (`VICTORY_TITLE_PAGES_VRAM`,
/// off unless `1`).
pub(crate) fn title_pages_vram() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_TITLE_PAGES_VRAM", false))
}

/// Note a page the card wrote; returns whether it is now tracked.
pub(crate) fn note_card_written_page(page: usize) -> bool {
    if !title_pages_vram() {
        return false;
    }
    VRAM_PAGES.lock().unwrap_or_else(|e| e.into_inner()).insert(page)
}

/// A CPU touch of a page: returns whether the page was card-resident
/// (and so must be copied back now), and stops tracking it.
pub(crate) fn take_card_written_page(page: usize) -> bool {
    VRAM_PAGES.lock().unwrap_or_else(|e| e.into_inner()).remove(&page)
}

// ---------------------------------------------------------------------
// Placed-buffer routing by address: a card-written buffer placed on
// title memory gets its own host buffer; views, root views and copies
// addressed inside it route there, and texture-to-buffer copies into
// it are stored into title memory from the read-back after the list
// runs (the ordinary texback landing).

static PLACED_WRITTEN: std::sync::Mutex<Vec<(u64, u64)>> = std::sync::Mutex::new(Vec::new());

/// Whether placed written buffers are routed by address
/// (`VICTORY_WRITTEN_BUFFERS`, off unless `1`).
pub(crate) fn written_buffers() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_WRITTEN_BUFFERS", false))
}

/// Note a card-written placed buffer's range.
pub(crate) fn note_written_buffer(start: u64, len: u64) {
    if !written_buffers() {
        return;
    }
    PLACED_WRITTEN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push((start, start.saturating_add(len)));
}

/// Whether `address` lies inside a noted card-written placed buffer.
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn routes_to_written_buffer(address: u64) -> bool {
    PLACED_WRITTEN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .any(|&(a, b)| a <= address && address < b)
}

// ---------------------------------------------------------------------
// Gather-local copies: the gather writes card-local memory instead of
// PC memory, and the copy engine then moves only the used slots.

/// Whether gather-local copies are on (`VICTORY_CARD_GATHER_LOCAL`,
/// off unless `1`).
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn card_gather_local() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_CARD_GATHER_LOCAL", false))
}

/// The used slots of a gather of `slots` slots whose used flags are
/// `used`: the ranges the copy engine must move, coalesced.
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn used_ranges(used: &[bool]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < used.len() {
        if !used[at] {
            at += 1;
            continue;
        }
        let start = at;
        while at < used.len() && used[at] {
            at += 1;
        }
        out.push((start, at - start));
    }
    out
}

// ---------------------------------------------------------------------
// Landing guards: a landing must not overwrite descriptor-heap slots
// the title wrote lately.

/// Whether landings spare lately written slots
/// (`VICTORY_LAND_SPARES_SLOTS`, off unless `1`).
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn land_spares_slots() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_LAND_SPARES_SLOTS", false))
}

/// The slots of `[start, start+len)` a landing may write: those not in
/// `lately_written` (sorted slot indices).
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn landable_slots(start: usize, len: usize, lately_written: &[usize]) -> Vec<usize> {
    (start..start.saturating_add(len)).filter(|slot| lately_written.binary_search(slot).is_err()).collect()
}

// ---------------------------------------------------------------------
// Texture read-back straight into card memory: a texture the title
// reads back that lies in the card pools is tiled straight into card
// memory instead of being read through the CPU first.

/// Whether texture-due tracking is scoped to the submitted range
/// (`VICTORY_TEXTURE_DUE_SCOPED`, off unless `1`): a title write
/// forgets only the stagings it overlaps, instead of every staging
/// refreshed so far in the submission.
pub(crate) fn texture_due_scoped() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_TEXTURE_DUE_SCOPED", false))
}

/// Whether card-direct texture read-back is on
/// (`VICTORY_TEXBACK_CARD_DIRECT`, off unless `1`).
pub(crate) fn texback_card_direct() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_TEXBACK_CARD_DIRECT", false))
}

// ---------------------------------------------------------------------
// Scoped bake waits: a bake waits only for the uploads it names.

/// Whether bake waits are scoped to the serials a bake names
/// (`VICTORY_BAKE_WAIT_SERIALS`, off unless `1`) instead of a global
/// upload wait.
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn bake_wait_serials() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_BAKE_WAIT_SERIALS", false))
}

/// Whether pending news (sorted `(start, end)` ranges) touches any of
/// a bake's slots (sorted `(start, end)` ranges).
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn news_touches_slots(news: &[(u64, u64)], slots: &[(u64, u64)]) -> bool {
    news.iter().any(|&(a, b)| slots.iter().any(|&(c, d)| a < d && c < b))
}

// ---------------------------------------------------------------------
// Own-view back copies: shader-written bytes go back into title
// memory through the layer's own view of it, so the writing copy is
// not read in again.

/// Whether own-view back copies are on (`VICTORY_BACK_OWN_VIEW`, off
/// unless `1`).
pub(crate) fn back_own_view() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_BACK_OWN_VIEW", false))
}

// ---------------------------------------------------------------------
// Covered refresh and title spans: a refresh that meets ranges an
// earlier refresh in front already covered takes only the hull of
// what is left.

/// Whether covered refreshes are skipped (`VICTORY_COVERED_REFRESH`,
/// off unless `1`) and title spans tracked (`VICTORY_TITLE_SPANS`,
/// off unless `1`).
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn covered_refresh() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_COVERED_REFRESH", false))
}

#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn title_spans() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_TITLE_SPANS", false))
}

/// The part of `[at, end)` not covered by `covered` (sorted,
/// coalesced `(start, end)` ranges): the hull a later refresh still
/// has to take.
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn uncovered(at: usize, end: usize, covered: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut at = at;
    for &(a, b) in covered {
        if b <= at {
            continue;
        }
        if a >= end {
            break;
        }
        if a > at {
            out.push((at, a.min(end)));
        }
        at = at.max(b);
        if at >= end {
            return out;
        }
    }
    if at < end {
        out.push((at, end));
    }
    out
}

// ---------------------------------------------------------------------
// Memory classification for copy-back: allocations the title's own
// classification marks GPU-only skip copy-backs, refreshes and
// texture read-backs. A taking is per copy, not per allocation; an
// allocation must be three frames old before it can be taken, and
// our own writes forget its takings.

/// Whether readback-mode classification is on (`VICTORY_RECOMP_READBACK`,
/// off unless `1`).
pub(crate) fn recomp_readback() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_RECOMP_READBACK", false))
}

#[derive(Default)]
struct Takings {
    taken_at_frame: std::collections::HashMap<u64, u64>,
    born_frame: std::collections::HashMap<u64, u64>,
    /// Allocations whose heap gives the CPU no access: the only ones
    /// that may be taken.
    gpu_only_class: std::collections::HashSet<u64>,
}

static TAKINGS: std::sync::LazyLock<std::sync::Mutex<Takings>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(Takings::default()));

/// Note that `allocation`'s heap gives the CPU no access, so the
/// classification lane may take it once it is old enough.
pub(crate) fn note_gpu_only_class(allocation: u64) {
    TAKINGS.lock().unwrap_or_else(|e| e.into_inner()).gpu_only_class.insert(allocation);
}

static FRAME_TICK: AtomicU64 = AtomicU64::new(0);

/// Advance the lane's frame tick (called once per copy-back entry).
pub(crate) fn tick_frame() -> u64 {
    FRAME_TICK.fetch_add(1, Ordering::Relaxed) + 1
}

/// The current frame tick.
pub(crate) fn frame_tick() -> u64 {
    FRAME_TICK.load(Ordering::Relaxed)
}

/// Note an allocation's birth frame.
pub(crate) fn note_allocation_birth(allocation: u64, frame: u64) {
    TAKINGS.lock().unwrap_or_else(|e| e.into_inner()).born_frame.insert(allocation, frame);
}

/// Take `allocation` as GPU-only at `frame`, if it is old enough
/// (three frames) and the lane is on; returns whether it is taken.
pub(crate) fn take_gpu_only(allocation: u64, frame: u64) -> bool {
    if !recomp_readback() {
        return false;
    }
    let mut takings = TAKINGS.lock().unwrap_or_else(|e| e.into_inner());
    if !takings.gpu_only_class.contains(&allocation) {
        return false;
    }
    let born = takings.born_frame.get(&allocation).copied().unwrap_or(frame);
    if frame < born.saturating_add(3) {
        return false;
    }
    takings.taken_at_frame.insert(allocation, frame);
    true
}

/// Whether `allocation` is currently taken as GPU-only.
pub(crate) fn is_gpu_only(allocation: u64) -> bool {
    TAKINGS.lock().unwrap_or_else(|e| e.into_inner()).taken_at_frame.contains_key(&allocation)
}

/// Our own write into `allocation` forgets its takings.
pub(crate) fn forget_takings(allocation: u64) {
    TAKINGS.lock().unwrap_or_else(|e| e.into_inner()).taken_at_frame.remove(&allocation);
}

// ---------------------------------------------------------------------
// Page buffers, mode 3: windows are written straight into their
// tiles, one side only.

/// The page-buffer mode (`VICTORY_PAGE_BUFFERS`; unset: the tree's
/// existing behaviour, `3`: windows written straight into their
/// tiles).
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn page_buffers_mode() -> Option<u64> {
    static MODE: OnceLock<Option<u64>> = OnceLock::new();
    *MODE.get_or_init(|| std::env::var("VICTORY_PAGE_BUFFERS").ok().and_then(|v| v.trim().parse::<u64>().ok()))
}

/// Whether mode 3 is selected.
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn page_buffers_straight() -> bool {
    page_buffers_mode() == Some(3)
}

// ---------------------------------------------------------------------
// Scratch placed in pooled write-back scratch, and pooled staging for
// GPU detiling.

/// Whether pooled write-back scratch is on (`VICTORY_SCRATCH_PLACED`,
/// off unless `1`).
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn scratch_placed() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_SCRATCH_PLACED", false))
}

/// Whether GPU detile staging comes from the pooled staging allocator
/// (`VICTORY_DETILE_POOLED_STAGING`, off unless `1`).
pub(crate) fn detile_pooled_staging() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_DETILE_POOLED_STAGING", false))
}

// ---------------------------------------------------------------------
// Send runs: short runs of a send are batched into one pass per copy
// instead of one copy command each.

/// The send-run batching threshold in bytes (`VICTORY_SEND_RUNS`;
/// `0`/unset: no batching).
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn send_runs() -> u64 {
    static N: OnceLock<u64> = OnceLock::new();
    *N.get_or_init(|| value("VICTORY_SEND_RUNS", 0))
}

/// Batch `(offset, len)` send runs: consecutive runs whose gap is at
/// most `threshold` bytes merge into one run.
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn batch_send_runs(runs: &[(usize, usize)], threshold: usize) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::new();
    for &(at, len) in runs {
        if let Some(last) = out.last_mut() {
            let last_end = last.0.saturating_add(last.1);
            if at >= last.0 && at.saturating_sub(last_end) <= threshold {
                let end = last_end.max(at.saturating_add(len));
                last.1 = end - last.0;
                continue;
            }
        }
        out.push((at, len));
    }
    out
}

// ---------------------------------------------------------------------
// Partial deltas: unchanged texture levels are not uploaded again.

/// Whether partial texture deltas are on (`VICTORY_PARTIAL_DELTA`,
/// off unless `1`) and baked deltas likewise (`VICTORY_BAKE_DELTA`,
/// off unless `1`).
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn partial_delta() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_PARTIAL_DELTA", false))
}

#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn bake_delta() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_BAKE_DELTA", false))
}

/// The levels of a texture whose hashes changed, given the previous
/// and current per-level hashes.
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn changed_levels(before: &[u64], now: &[u64]) -> Vec<usize> {
    now.iter()
        .enumerate()
        .filter(|&(i, hash)| before.get(i) != Some(hash))
        .map(|(i, _)| i)
        .collect()
}

// ---------------------------------------------------------------------
// Upload-heap staging kinds: which CPU-write-only staging buffers go
// in card memory the CPU maps. Kinds are named in
// `VICTORY_REBAR_KINDS` (comma-separated; `all` for every kind), and
// the lane is off with `VICTORY_REBAR=0`.

/// Whether card-memory staging is on (`VICTORY_REBAR`, off unless
/// `1`).
pub(crate) fn rebar_staging() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_REBAR", false))
}

/// Whether staging kind `kind` ("texture", "sparse", "zero") goes in
/// card memory, subject to the adapter budget having room (`room`).
pub(crate) fn rebar_kind(kind: &str, room: bool) -> bool {
    static KINDS: OnceLock<Vec<String>> = OnceLock::new();
    if !rebar_staging() || !room {
        return false;
    }
    let kinds = KINDS.get_or_init(|| {
        std::env::var("VICTORY_REBAR_KINDS")
            .unwrap_or_else(|_| "all".into())
            .split(',')
            .map(|k| k.trim().to_ascii_lowercase())
            .collect()
    });
    kinds.iter().any(|k| k == "all" || k == kind)
}

// ---------------------------------------------------------------------
// Decoded-stream cache: streamed data the title asks for again is
// kept decoded, copies skip blocks that did not change, and the cache
// grows only while memory is actually available.

/// Whether the decoded-stream cache is on (`VICTORY_DECODED_CACHE`,
/// off unless `1`).
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn decoded_cache() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_DECODED_CACHE", false))
}

/// Whether a cache of `current` bytes may grow by `more`, given the
/// memory actually available (not commit or pagefile room).
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn decoded_cache_may_grow(current: u64, more: u64, available: u64) -> bool {
    decoded_cache() && more <= available && current.saturating_add(more) / 4 <= available
}

// ---------------------------------------------------------------------
// Transient scratch UAV pool: device-local scratch buffers are
// pooled and handed back only after the fence confirms the work that
// used them has finished.

/// Whether the scratch UAV pool is on (`VICTORY_UAV_POOL`, off unless
/// `1`).
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn uav_pool() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_UAV_POOL", false))
}

/// Whether a pooled scratch buffer whose last use was fenced at
/// `used_fence` may be handed out again at `completed_fence`.
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn uav_reusable(used_fence: u64, completed_fence: u64) -> bool {
    uav_pool() && completed_fence >= used_fence
}

// ---------------------------------------------------------------------
// Unchanged plane uploads: a single-level linear plane whose bytes
// hash to the same digest as the last upload of that staging is not
// uploaded again.

/// Whether unchanged plane uploads are deduplicated
/// (`VICTORY_PLANE_SAME`, on unless `0`).
pub(crate) fn plane_same() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_PLANE_SAME", true))
}

static PLANE_DIGESTS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<usize, u128>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

/// Note a staging's plane digest; returns whether it is the same as
/// the one last noted for that staging.
pub(crate) fn plane_seen(staging: usize, digest: u128) -> bool {
    let mut digests = PLANE_DIGESTS.lock().unwrap_or_else(|e| e.into_inner());
    digests.insert(staging, digest) == Some(digest)
}

// ---------------------------------------------------------------------
// Hot windows: the title-memory windows the card reads most, by
// size-weighted use, are candidates for a copy in card memory. The
// tracker notes every window ask; promotion is decided against a
// budget of 5% of the card budget (`VICTORY_NEAR_MB` overrides).

/// Whether hot-window tracking is on (`VICTORY_NEAR`, off unless
/// `1`).
pub(crate) fn near() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_NEAR", false))
}

/// The hot-window budget in bytes.
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn near_budget() -> u64 {
    static BUDGET: OnceLock<u64> = OnceLock::new();
    *BUDGET.get_or_init(|| match std::env::var("VICTORY_NEAR_MB").ok().and_then(|v| v.trim().parse::<u64>().ok()) {
        Some(mb) => mb << 20,
        // 5% of a 16 GiB card budget.
        None => (16u64 << 30) / 20,
    })
}

static WINDOW_USE: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<u64, u64>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

/// Note a window ask of `len` bytes at `start` (size-weighted use).
pub(crate) fn note_window_use(start: u64, len: u64) {
    if !near() {
        return;
    }
    *WINDOW_USE.lock().unwrap_or_else(|e| e.into_inner()).entry(start).or_default() += len.max(1);
}

/// Whether the window at `start` is a promotion candidate: its
/// size-weighted use is at least 64 MiB of reads and the promoted
/// set is within budget. Promoted windows are noted so the budget
/// accounting holds.
#[allow(dead_code)] // switchboard helper: consulted when its switch is on
pub(crate) fn near_promoted(start: u64, len: u64) -> bool {
    static PROMOTED: std::sync::LazyLock<std::sync::Mutex<(u64, std::collections::HashSet<u64>)>> =
        std::sync::LazyLock::new(|| std::sync::Mutex::new((0, std::collections::HashSet::new())));
    if !near() {
        return false;
    }
    let used = WINDOW_USE.lock().unwrap_or_else(|e| e.into_inner()).get(&start).copied().unwrap_or(0);
    if used < 64 << 20 {
        return false;
    }
    let mut promoted = PROMOTED.lock().unwrap_or_else(|e| e.into_inner());
    if promoted.1.contains(&start) {
        return true;
    }
    if promoted.0.saturating_add(len) > near_budget() {
        return false;
    }
    promoted.0 += len;
    promoted.1.insert(start);
    true
}

// ---------------------------------------------------------------------
// Known-texture fast paths: a resolved host copy is reused from a
// per-thread note instead of re-locking the resource's made slot.

/// Whether known host copies are reused (`VICTORY_KNOWN_TEXTURE`, on
/// unless `0`).
pub(crate) fn known_texture() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| cached("VICTORY_KNOWN_TEXTURE", true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_merge_matches_the_byte_rule() {
        let now: Vec<u8> = (0..100u32).map(|i| (i * 7 % 251) as u8).collect();
        let mut held = vec![0u8; 100];
        let mut title: Vec<u8> = (0..100u32).map(|i| (i * 13 % 241) as u8).collect();
        let mut held2 = held.clone();
        let mut title2 = title.clone();
        // Serial reference.
        let mut differs = 0u8;
        for ((n, h), t) in now.iter().zip(held2.iter_mut()).zip(title2.iter_mut()) {
            let wrote = if *n != *h { 0xffu8 } else { 0 };
            let merged = (*t & !wrote) | (*n & wrote);
            differs |= merged ^ *t;
            *t = merged;
            *h = (*h & !wrote) | (*n & wrote);
        }
        assert_eq!(merge_piece_wide(&now, &mut held, &mut title), differs != 0);
        assert_eq!(held, held2);
        assert_eq!(title, title2);
    }

    #[test]
    fn masked_patch_round_trips() {
        let before = vec![0u8; PAGE];
        let mut now = before.clone();
        now[8] = 9;
        now[4000] = 3;
        let records = masked_patch(&before, &now).expect("few changes patch");
        assert_eq!(records.len(), 2);
        let mut dst = before.clone();
        apply_masked_patch(&mut dst, &records);
        assert_eq!(dst, now);
    }

    #[test]
    fn admission_reserves_room_for_large_buffers() {
        // The reserve is an eighth of the quota, capped at 64 MiB; an
        // eighth of 512 MiB is exactly the cap, so the assertions below
        // exercise the uncapped eighth at the cap boundary.
        let quota = 1 << 29;
        assert!(!admit_card_copy(32 << 10, 0, quota));
        assert!(admit_card_copy(1 << 20, 0, quota));
        // Small buffers may not spend the reserved eighth.
        assert!(!admit_card_copy(1 << 20, quota - (quota / 8), quota));
        // A large buffer may.
        assert!(admit_card_copy(LARGE_BUFFER, quota - LARGE_BUFFER, quota));
    }

    #[test]
    fn epochs_count_boundaries_at_or_before() {
        assert_eq!(epoch_of(5, &[2, 5, 9]), 2);
        assert_eq!(epoch_of(1, &[2, 5, 9]), 0);
    }

    #[test]
    fn uncovered_takes_the_hull() {
        assert_eq!(uncovered(0, 100, &[(10, 50), (60, 90)]), vec![(0, 10), (50, 60), (90, 100)]);
    }
}
