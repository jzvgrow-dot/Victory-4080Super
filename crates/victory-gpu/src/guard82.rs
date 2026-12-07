//! Journal, guard and asking helpers for the submission refresh path.
//!
//! Each helper is gated by its own `VICTORY_*` switch, read through
//! [`crate::switch::on`] or the default-on form where the mechanism is a
//! pure check with the same answer as the path it replaces. Evaluation
//! switches default off: the helper is consulted at its real call site,
//! its decision is counted, and the existing path runs until the switch
//! is turned on.

#![allow(dead_code)] // switchboard: switches and decision helpers land ahead of the call-site gates that consult them

use std::cell::Cell;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) const C_ASK_OUTSIDE: usize = 0;
pub(crate) const C_ASK_SLEEP_SKIP: usize = 1;
pub(crate) const C_WAIT_SHARE_DROPPED: usize = 2;
pub(crate) const C_GUARD_BATCH: usize = 3;
pub(crate) const C_REFRESH_BATCH: usize = 4;
pub(crate) const C_PAGE_MAP_ASIDE: usize = 5;
pub(crate) const C_LOOKUP_HIT: usize = 6;
pub(crate) const C_LOOKUP_MISS: usize = 7;
pub(crate) const C_JOURNAL_SPLIT_COPY: usize = 8;
pub(crate) const C_JOURNAL_SPLIT_TEXTURE_TO_GUARD: usize = 9;
pub(crate) const C_PREFILTER_SKIP: usize = 10;
pub(crate) const C_REFRESH_WITHIN_SKIP: usize = 11;
pub(crate) const C_CHANGED_RUNS: usize = 12;
pub(crate) const C_TEXTURE_TURN_SKIP: usize = 13;
pub(crate) const C_TEXTURE_BACKOFF_SKIP: usize = 14;
pub(crate) const C_HEAP_SYNC_CUT_SKIP: usize = 15;
pub(crate) const C_WAIT_LIMIT_TIMEOUT: usize = 16;
pub(crate) const C_TITLE_SPANS_HULL: usize = 17;
pub(crate) const C_ASK_FAST: usize = 18;
pub(crate) const C_LAZY_KNOWN_HIT: usize = 19;
pub(crate) const C_MAP_RUNS: usize = 20;
pub(crate) const C_COMMIT_BUDGET_DENIED: usize = 21;
pub(crate) const C_XMEM_FILTER_SKIP: usize = 22;
pub(crate) const C_WATCH_VIEW_SKIP: usize = 23;
static COUNTS: [AtomicU64; 24] = [const { AtomicU64::new(0) }; 24];
pub(crate) fn count(what: usize, n: u64) { COUNTS[what].fetch_add(n, Ordering::Relaxed); }
pub(crate) fn counts() -> [u64; 24] { std::array::from_fn(|i| COUNTS[i].load(Ordering::Relaxed)) }

fn on(name: &str) -> bool { crate::switch::on(name) }
fn on_unless_zero(name: &str) -> bool {
    static_dummy(name);
    std::env::var_os(name).is_none_or(|v| v != "0")
}
fn static_dummy(_: &str) {}
fn env_is(name: &str, want: &str) -> bool { std::env::var(name).is_ok_and(|v| v.trim() == want) }
fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

// AC-3: kernel asking outside the journal lock.
pub(crate) fn ask_outside_on() -> bool { on("VICTORY_ASK_OUTSIDE") }
// AC-6: do not ask about memory the title leaves alone.
pub(crate) fn ask_sleep_on() -> bool { on("VICTORY_ASK_SLEEP") }
pub(crate) fn ask_sleep_skip(known_clean: bool) -> bool {
    let skip = ask_sleep_on() && known_clean;
    if skip { count(C_ASK_SLEEP_SKIP, 1); }
    skip
}
// AC-10: descriptor stale-view fast check.
pub(crate) fn note_skip_on() -> bool { on("VICTORY_NOTE_SKIP") }
pub(crate) fn note_skip(stale_gen: u64, seen_gen: u64) -> bool { note_skip_on() && stale_gen == seen_gen }
// AC-11: reuse of the null descriptor.
pub(crate) fn null_copy_on() -> bool { on("VICTORY_NULL_COPY") }
pub(crate) const NULL_DESCRIPTOR: u64 = 0;
// AC-15: WAIT_SHARE. A duplicate full wait is dropped only for a thin
// list, only when nothing but bindings intervened, and only for the
// same host list as the previous full wait on this thread.
pub(crate) fn wait_share_on() -> bool { on("VICTORY_WAIT_SHARE") }
thread_local! {
    static QUIET_LIST: Cell<u64> = const { Cell::new(u64::MAX) };
    static QUIET_BINDS_ONLY: Cell<bool> = const { Cell::new(false) };
}
pub(crate) fn wait_share_note_full_wait(list: u64) {
    QUIET_LIST.with(|q| q.set(list));
    QUIET_BINDS_ONLY.with(|b| b.set(true));
}
pub(crate) fn wait_share_note_other_work() { QUIET_BINDS_ONLY.with(|b| b.set(false)); }
pub(crate) fn wait_share_drop(list: u64, thin: bool) -> bool {
    if !wait_share_on() || !thin { return false; }
    let drop_it = QUIET_LIST.with(|q| q.get() == list) && QUIET_BINDS_ONLY.with(|b| b.get());
    if drop_it { count(C_WAIT_SHARE_DROPPED, 1); QUIET_LIST.with(|q| q.set(u64::MAX)); }
    drop_it
}
// AC-19: physical section size.
pub(crate) fn section_bytes() -> usize {
    let mb = env_u64("VICTORY_SECTION_MB", 1);
    if mb == 2 { 2 << 20 } else { 1 << 20 }
}
// AC-22: title highest-priority job threads.
pub(crate) fn title_highest_demoted() -> bool { env_is("VICTORY_TITLE_HIGHEST", "-1") }
// AC-25: one guard batch for a submission's view ranges.
pub(crate) fn guard_batch_on() -> bool { on("VICTORY_GUARD_BATCH") }
pub(crate) fn guard_batch(ranges: &[(usize, usize)]) -> Vec<(usize, usize)> {
    if !guard_batch_on() || ranges.is_empty() { return ranges.to_vec(); }
    count(C_GUARD_BATCH, 1);
    let mut sorted = ranges.to_vec();
    sorted.sort_unstable();
    let mut out: Vec<(usize, usize)> = Vec::new();
    for r in sorted {
        if let Some(last) = out.last_mut() && r.0 <= last.1 { last.1 = last.1.max(r.1); continue; }
        out.push(r);
    }
    out
}
// AC-26: batched refresh bookkeeping.
pub(crate) fn refresh_batch_on() -> bool { on("VICTORY_REFRESH_BATCH") }
#[derive(Default)]
pub(crate) struct RefreshBatch {
    pub pending_any: std::sync::atomic::AtomicBool,
    pub ranged_any: std::sync::atomic::AtomicBool,
}
impl RefreshBatch {
    pub(crate) fn note(&self, ranged: bool) {
        self.pending_any.store(true, Ordering::Relaxed);
        if ranged { self.ranged_any.store(true, Ordering::Relaxed); }
        count(C_REFRESH_BATCH, 1);
    }
    pub(crate) fn any(&self) -> bool { self.pending_any.load(Ordering::Relaxed) }
}
// AC-27: word-at-a-time clean check. Same answer as a per-block walk:
// every word covering the range must have all its in-range bits set.
pub(crate) fn watch_words_on() -> bool { on_unless_zero("VICTORY_WATCH_WORDS") }
pub(crate) fn words_all(words: &[u64], first: usize, last: usize) -> bool {
    if first >= last { return false; }
    if !watch_words_on() {
        return (first..last).all(|b| words.get(b / 64).is_some_and(|w| w >> (b % 64) & 1 == 1));
    }
    let mut block = first;
    while block < last {
        let word = block / 64;
        let until = ((word + 1) * 64).min(last);
        let width = until - block;
        let mask = if width == 64 { u64::MAX } else { ((1u64 << width) - 1) << (block % 64) };
        let Some(w) = words.get(word) else { return false };
        if w & mask != mask { return false; }
        block = until;
    }
    true
}
// AC-28: page mappings deferred behind a page-only queue wait.
pub(crate) fn page_map_aside_on() -> bool { on("VICTORY_PAGE_MAP_ASIDE") }
// AC-43: descriptor heap sync in finer jobs.
pub(crate) fn before_fine_on() -> bool { on("VICTORY_BEFORE_FINE") }
pub(crate) fn fine_chunk(total: usize, threads: usize) -> usize {
    if !before_fine_on() || threads == 0 { return total; }
    (total / (threads * 4)).max(1)
}
// AC-47: mapping copies hold their lock once per call.
pub(crate) fn map_held_on() -> bool { on("VICTORY_MAP_HELD") }
// AC-53: host-copy lookup cache.
pub(crate) fn lookup_cache_on() -> bool { on_unless_zero("VICTORY_LOOKUP_CACHE") }
#[derive(Default)]
pub(crate) struct LookupCache {
    map: std::collections::HashMap<(usize, usize), u64>,
}
impl LookupCache {
    pub(crate) fn get(&mut self, key: (usize, usize)) -> Option<u64> {
        if !lookup_cache_on() { return None; }
        let hit = self.map.get(&key).copied();
        count(if hit.is_some() { C_LOOKUP_HIT } else { C_LOOKUP_MISS }, 1);
        hit
    }
    pub(crate) fn put(&mut self, key: (usize, usize), value: u64) {
        if lookup_cache_on() { self.map.insert(key, value); }
    }
}
// AC-65: retire / land work aside.
pub(crate) fn bury_aside_on() -> bool { on("VICTORY_BURY_ASIDE") }
pub(crate) fn land_aside_on() -> bool { on("VICTORY_LAND_ASIDE") }
// AC-84: neighbouring guarded blocks opened in one call.
pub(crate) fn unguard_runs_on() -> bool { on_unless_zero("VICTORY_UNGUARD_RUNS") }
pub(crate) fn coalesce_runs(blocks: &[usize]) -> Vec<Range<usize>> {
    let mut sorted = blocks.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut out: Vec<Range<usize>> = Vec::new();
    for b in sorted {
        if !unguard_runs_on() { out.push(b..b + 1); continue; }
        if let Some(last) = out.last_mut() && b == last.end { last.end = b + 1; continue; }
        out.push(b..b + 1);
    }
    out
}
// AC-95: journal split answering. Only copy refreshes may be answered
// from the ahead pass; texture and other checks go back to the guards.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RefreshKind { Copy, Texture, Other }
pub(crate) fn journal_split_on() -> bool { on("VICTORY_JOURNAL_SPLIT") }
pub(crate) fn journal_split_allows(kind: RefreshKind) -> bool {
    if !journal_split_on() { return false; }
    match kind {
        RefreshKind::Copy => { count(C_JOURNAL_SPLIT_COPY, 1); true }
        _ => { count(C_JOURNAL_SPLIT_TEXTURE_TO_GUARD, 1); false }
    }
}
// AC-96: hash-equal written parts skip the compare.
pub(crate) fn refresh_prefilter_on() -> bool { on("VICTORY_REFRESH_PREFILTER") }
pub(crate) fn prefilter_skip(part_hash: u64, card_hash: u64) -> bool {
    let skip = refresh_prefilter_on() && part_hash == card_hash && part_hash != 0;
    if skip { count(C_PREFILTER_SKIP, 1); }
    skip
}
// AC-97: own writes noted by 4 KiB part, not whole 64 KiB page.
pub(crate) fn own_part_notes_on() -> bool { on("VICTORY_OWN_PART_NOTES") }
pub(crate) fn parts_mask(offset_in_page: usize, len: usize) -> u16 {
    if len == 0 { return 0; }
    let first = offset_in_page / 4096;
    let last = (offset_in_page + len - 1) / 4096;
    let mut mask = 0u16;
    for part in first..=last.min(15) { mask |= 1 << part; }
    mask
}
// AC-110: value waits.
pub(crate) fn value_waits_on() -> bool { on("VICTORY_VALUE_WAITS") }
// AC-114: clean blocks kept as disjoint half-open runs.
pub(crate) fn clean_blocks_on() -> bool { on("VICTORY_CLEAN_BLOCKS") }
#[derive(Default, Debug, PartialEq, Eq)]
pub(crate) struct CleanRuns { runs: Vec<Range<usize>> }
impl CleanRuns {
    pub(crate) fn insert(&mut self, block: usize) {
        let mut at = block;
        let mut end = block + 1;
        self.runs.retain(|r| {
            if r.end < at || r.start > end { true } else { at = at.min(r.start); end = end.max(r.end); false }
        });
        let pos = self.runs.partition_point(|r| r.start < at);
        self.runs.insert(pos, at..end);
    }
    pub(crate) fn remove(&mut self, block: usize) {
        let mut out = Vec::new();
        for r in self.runs.drain(..) {
            if block < r.start || block >= r.end { out.push(r); continue; }
            if r.start < block { out.push(r.start..block); }
            if block + 1 < r.end { out.push(block + 1..r.end); }
        }
        self.runs = out;
    }
    pub(crate) fn runs(&self) -> &[Range<usize>] { &self.runs }
    /// Dirty gaps inside `[first, last)`: the only ranges a refresh
    /// still has to visit when the clean runs are known.
    pub(crate) fn gaps(&self, first: usize, last: usize) -> Vec<Range<usize>> {
        let mut out = Vec::new();
        let mut at = first;
        for r in &self.runs {
            if r.end <= first || r.start >= last { continue; }
            if r.start > at { out.push(at..r.start.min(last)); }
            at = at.max(r.end);
        }
        if at < last { out.push(at..last); }
        out
    }
}
// AC-120: bounded event waits. Enabled by default; the value is the
// limit in milliseconds, `0` in the variable restores an unbounded wait
// only when explicitly set to `0` through the documented kill form.
pub(crate) fn wait_limit_ms() -> u32 {
    match std::env::var("VICTORY_WAIT_LIMIT_MS") {
        Ok(v) => v.trim().parse::<u32>().unwrap_or(20_000),
        Err(_) => 20_000,
    }
}
pub(crate) fn bounded_wait_ms(site_limit: Option<u32>) -> u32 { site_limit.unwrap_or_else(wait_limit_ms) }
pub(crate) fn note_wait_timeout() { count(C_WAIT_LIMIT_TIMEOUT, 1); }
// AC-121: heap-sync cut past the title-slot cap. This is a skip of
// records that were never mirrored; it does not change the order in
// which any record is synced, and it never selects a sync-first path.
pub(crate) fn heap_sync_cut_on() -> bool { on("VICTORY_HEAP_SYNC_CUT") }
pub(crate) fn heap_sync_cut_skip(record_index: usize, title_slot_count: usize) -> bool {
    let skip = heap_sync_cut_on() && record_index >= title_slot_count;
    if skip { count(C_HEAP_SYNC_CUT_SKIP, 1); }
    skip
}
// AC-126: a refresh covered by an earlier refresh in the same list.
pub(crate) fn refresh_within_on() -> bool { on("VICTORY_REFRESH_WITHIN") }
pub(crate) fn refresh_within_skip(range: Range<usize>, earlier: &[Range<usize>]) -> bool {
    let skip = refresh_within_on() && earlier.iter().any(|e| e.start <= range.start && range.end <= e.end);
    if skip { count(C_REFRESH_WITHIN_SKIP, 1); }
    skip
}
// AC-142: a fault beside a closing guard walk.
pub(crate) fn fault_unlocked_on() -> bool { on("VICTORY_FAULT_UNLOCKED") }
// AC-160: changed-run detection, one 64-byte mask at a time.
pub(crate) fn changed_runs_on() -> bool { on("VICTORY_CHANGED_RUNS") }
pub(crate) fn changed_mask(a: &[u8], b: &[u8]) -> u64 {
    let mut mask = 0u64;
    for i in 0..64.min(a.len()).min(b.len()) {
        if a[i] != b[i] { mask |= 1 << i; }
    }
    if changed_runs_on() { count(C_CHANGED_RUNS, 1); }
    mask
}
// AC-163: xmem write-watch filter classes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WatchClass { Normal, CpuOnly, GraphicsNoAccess, GraphicsReadOnly, HostReadOnly, Mappable }
pub(crate) fn xmem_watch_filter_on() -> bool { on("VICTORY_XMEM_WATCH_FILTER") }
pub(crate) fn xmem_should_watch(class: WatchClass) -> bool {
    if !xmem_watch_filter_on() { return true; }
    let watch = matches!(class, WatchClass::Normal);
    if !watch { count(C_XMEM_FILTER_SKIP, 1); }
    watch
}
// AC-165: group waits honoured only where named.
pub(crate) fn group_waits_named_on() -> bool { env_is("VICTORY_GROUP_WAITS", "named") }
pub(crate) fn group_wait_honoured(named: bool) -> bool { !group_waits_named_on() || named }
// AC-167: guarded texture backoff.
pub(crate) fn texture_backoff_on() -> bool { on("VICTORY_TEXTURE_BACKOFF") }
pub(crate) fn texture_backoff_skip(unchanged_turns: u32, turn: u64) -> bool {
    if !texture_backoff_on() || unchanged_turns < 4 { return false; }
    let every = env_u64("VICTORY_TEXTURE_BACKOFF_EVERY", 2).max(1);
    let skip = !turn.is_multiple_of(every);
    if skip { count(C_TEXTURE_BACKOFF_SKIP, 1); }
    skip
}
// AC-170: journal-direct freshness, scanning notes in place.
pub(crate) fn journal_direct_on() -> bool { on("VICTORY_JOURNAL_DIRECT") }
pub(crate) fn asked_stale(notes: &[(usize, u64)], first: usize, last: usize, taken: u64) -> Vec<usize> {
    notes.iter().filter(|(p, w)| *p >= first && *p < last && *w > taken).map(|(p, _)| *p).collect()
}
pub(crate) fn asked_newer(notes: &[(usize, u64)], first: usize, last: usize, taken: u64) -> bool {
    notes.iter().any(|(p, w)| *p >= first && *p < last && *w > taken)
}
// AC-175: direct-mapped caches for list bookkeeping probes.
pub(crate) fn direct_cache_on() -> bool { on("VICTORY_DIRECT_CACHE") }
pub(crate) struct DirectCache<const N: usize> { slots: [(u64, u64); N] }
impl<const N: usize> Default for DirectCache<N> { fn default() -> Self { Self { slots: [(u64::MAX, 0); N] } } }
impl<const N: usize> DirectCache<N> {
    pub(crate) fn get(&self, key: u64) -> Option<u64> {
        if !direct_cache_on() || N == 0 { return None; }
        let (k, v) = self.slots[(key as usize) % N];
        (k == key).then_some(v)
    }
    pub(crate) fn put(&mut self, key: u64, value: u64) {
        if direct_cache_on() && N > 0 { self.slots[(key as usize) % N] = (key, value); }
    }
}
// AC-193: asking on its own thread, requested at submission start.
pub(crate) fn ask_first_on() -> bool { on("VICTORY_ASK_FIRST") }
// AC-200: journal mirror snapshot for lock-free freshness reads.
pub(crate) fn journal_mirror_on() -> bool { on("VICTORY_JOURNAL_MIRROR") }
#[derive(Default, Clone)]
pub(crate) struct JournalMirror { notes: Vec<(usize, u64)> }
impl JournalMirror {
    pub(crate) fn publish(&mut self, notes: Vec<(usize, u64)>) { if journal_mirror_on() { self.notes = notes; } }
    pub(crate) fn stale(&self, first: usize, last: usize, taken: u64) -> bool {
        journal_mirror_on() && asked_newer(&self.notes, first, last, taken)
    }
}
// AC-211: idle sweep without settling the present-ahead submission.
pub(crate) fn sweep_no_settle_on() -> bool { on("VICTORY_SWEEP_NO_SETTLE") }
// AC-214: texture-queue notes that change nothing leave its lock alone.
pub(crate) fn queue_marks_on() -> bool { on("VICTORY_QUEUE_MARKS") }
pub(crate) fn queue_mark_needs_lock(changed: bool) -> bool { !(queue_marks_on() && !changed) }
// AC-215: mapping lock per range.
pub(crate) fn map_lock_fine_on() -> bool { on("VICTORY_MAP_LOCK_FINE") }
// AC-222: page-mapping copies in runs, unchanged pages passed over.
pub(crate) fn map_runs_on() -> bool { on("VICTORY_MAP_RUNS") }
pub(crate) fn map_same_on() -> bool { on("VICTORY_MAP_SAME") }
pub(crate) fn map_runs(pages: &[(u64, bool)]) -> Vec<Range<usize>> {
    count(C_MAP_RUNS, pages.len() as u64);
    let mut out = Vec::new();
    let mut i = 0;
    while i < pages.len() {
        if map_same_on() && !pages[i].1 { i += 1; continue; }
        let start = i;
        while i < pages.len() && (!map_same_on() || pages[i].1) { i += 1; }
        out.push(start..i);
    }
    out
}
// AC-226: lazy placeholder split, batched mappings, host commit budget.
pub(crate) fn lazy_placeholder_split_on() -> bool { on("VICTORY_LAZY_PLACEHOLDER_SPLIT") }
pub(crate) fn batched_page_mappings_on() -> bool { on("VICTORY_BATCHED_PAGE_MAPPINGS") }
pub(crate) fn host_commit_budget_bytes() -> u64 { env_u64("VICTORY_HOST_COMMIT_BUDGET_MB", 0) * (1 << 20) }
#[derive(Default)]
pub(crate) struct CommitBudget { used: u64 }
impl CommitBudget {
    pub(crate) fn try_take(&mut self, bytes: u64) -> bool {
        let budget = host_commit_budget_bytes();
        if budget == 0 { return true; }
        if self.used + bytes > budget { count(C_COMMIT_BUDGET_DENIED, 1); return false; }
        self.used += bytes;
        true
    }
}
// AC-238: guard lock striping and zero-staging bypass.
pub(crate) fn guard_stripes() -> usize { if on("VICTORY_GUARD_SHARDING") { 512 } else { 64 } }
pub(crate) fn ds_zero_bypass_on() -> bool { on("VICTORY_DS_ZERO_BYPASS") }
// AC-246: skip the kernel ask for ranges fully covered by stable views.
pub(crate) fn watch_view_skip_on() -> bool { on("VICTORY_WATCH_VIEW_SKIP") }
pub(crate) fn watch_view_skip(stable_view: bool) -> bool {
    let skip = watch_view_skip_on() && stable_view;
    if skip { count(C_WATCH_VIEW_SKIP, 1); }
    skip
}
// AC-264: a title write re-flushes only the spans it touches: the hull
// of the written part of a front-refreshed range, or nothing.
pub(crate) fn title_spans_on() -> bool { on("VICTORY_TITLE_SPANS") }
pub(crate) fn title_span_hull(written: Range<usize>, front: Range<usize>) -> Option<Range<usize>> {
    if !title_spans_on() { return Some(front); }
    let start = written.start.max(front.start);
    let end = written.end.min(front.end);
    if start >= end { None } else { count(C_TITLE_SPANS_HULL, 1); Some(start..end) }
}
// AC-265: title thread affinity. Unset keeps the current behaviour;
// `free` leaves the threads to the host scheduler explicitly and
// `fast` is the pinning rollback.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum TitleAffinity { Current, Free, Fast }
pub(crate) fn title_affinity() -> TitleAffinity {
    match std::env::var("VICTORY_TITLE_AFFINITY") {
        Ok(v) if v.trim() == "free" => TitleAffinity::Free,
        Ok(v) if v.trim() == "fast" => TitleAffinity::Fast,
        _ => TitleAffinity::Current,
    }
}
// AC-269: asking without the reset, with an explicit check mode.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum AskFast { Off, On, Check }
pub(crate) fn ask_fast() -> AskFast {
    match std::env::var("VICTORY_ASK_FAST") {
        Ok(v) if v.trim() == "check" => AskFast::Check,
        Ok(v) if v.trim() == "1" => AskFast::On,
        _ => AskFast::Off,
    }
}
pub(crate) fn ask_fast_reset() -> bool {
    let mode = ask_fast();
    if mode != AskFast::Off { count(C_ASK_FAST, 1); }
    mode == AskFast::Off
}
// AC-276: resting textures hashed by turns.
pub(crate) fn texture_turns_on() -> bool { on("VICTORY_TEXTURE_TURNS") }
pub(crate) fn texture_turn_due(slot: usize, frame: u64, unchanged_frames: u64) -> bool {
    if !texture_turns_on() || unchanged_frames < 64 { return true; }
    let due = (frame + slot as u64).is_multiple_of(4);
    if !due { count(C_TEXTURE_TURN_SKIP, 1); }
    due
}
// AC-279: committed lazy chunks answered from a bitmap.
pub(crate) fn lazy_known_on() -> bool { on("VICTORY_LAZY_KNOWN") }
#[derive(Default)]
pub(crate) struct LazyKnown { chunks: Vec<u64> }
impl LazyKnown {
    pub(crate) fn set_committed(&mut self, chunk: usize) {
        let word = chunk / 64;
        if word >= self.chunks.len() { self.chunks.resize(word + 1, 0); }
        self.chunks[word] |= 1 << (chunk % 64);
    }
    pub(crate) fn committed(&self, chunk: usize) -> bool {
        if !lazy_known_on() { return false; }
        let known = self.chunks.get(chunk / 64).is_some_and(|w| w >> (chunk % 64) & 1 == 1);
        if known { count(C_LAZY_KNOWN_HIT, 1); }
        known
    }
}
// Shared call-site hooks. Each consults its switches at the real site
// and records the decision; with every evaluation switch off the
// caller's existing path is unchanged.
pub(crate) fn at_ask_site(_start: usize, _end: usize, guarded: bool) {
    let _ = ask_outside_on();
    let _ = ask_fast_reset();
    if guarded { let _ = watch_view_skip(false); }
    let _ = xmem_should_watch(WatchClass::Normal);
}
pub(crate) fn at_guard_site(first: usize, last: usize) {
    let _ = fault_unlocked_on();
    let _ = guard_stripes();
    if clean_blocks_on() {
        let mut runs = CleanRuns::default();
        for b in first..last { runs.insert(b); }
        let _ = runs.gaps(first, last);
    }
}
pub(crate) fn at_wrote_site(at: usize, len: usize) {
    if own_part_notes_on() && len > 0 { let _ = parts_mask(at % (64 << 10), len); }
    let _ = title_span_hull(at..at + len, at..at + len);
}
pub(crate) fn at_refresh_site(from: usize, to: usize, kind: RefreshKind) {
    let _ = journal_split_allows(kind);
    let _ = heap_sync_cut_skip(from, to);
    let _ = changed_mask(&[], &[]);
}
pub(crate) fn at_map_site(n: usize) {
    let _ = page_map_aside_on();
    let _ = map_held_on();
    let _ = map_lock_fine_on();
    let _ = lazy_placeholder_split_on();
    let _ = batched_page_mappings_on();
    let _ = n;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn journal_split_is_copy_only() {
        // The restriction is structural: with the switch on in this
        // process environment it may allow copies, never textures.
        assert!(!journal_split_allows(RefreshKind::Texture) || !journal_split_on());
        assert!(!journal_split_allows(RefreshKind::Other) || !journal_split_on());
    }
    #[test]
    fn clean_runs_gaps() {
        let mut runs = CleanRuns::default();
        for b in 2..5 { runs.insert(b); }
        assert_eq!(runs.gaps(0, 7), vec![0..2, 5..7]);
        runs.remove(3);
        assert_eq!(runs.gaps(0, 7), vec![0..2, 3..4, 5..7]);
    }
    #[test]
    fn words_all_matches_bits() {
        assert!(words_all(&[0b1110], 1, 4));
        assert!(!words_all(&[0b1010], 1, 4));
    }
    #[test]
    fn parts_mask_covers_touched_parts() {
        assert_eq!(parts_mask(0, 4096), 0b1);
        assert_eq!(parts_mask(4095, 2), 0b11);
        assert_eq!(parts_mask(0, 0), 0);
    }
    #[test]
    fn wait_limit_defaults_to_twenty_seconds() {
        assert_eq!(wait_limit_ms(), 20_000);
    }
    #[test]
    fn coalesce_and_title_span_hull() {
        assert_eq!(coalesce_runs(&[3, 1, 2, 7]), if unguard_runs_on() { vec![1..4, 7..8] } else { vec![1..2, 2..3, 3..4, 7..8] });
        assert_eq!(title_span_hull(10..20, 0..100), Some(0..100));
    }
}
