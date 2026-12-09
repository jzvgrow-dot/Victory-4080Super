//! Submission-lane mechanisms: switches, counters and the small pieces of
//! shared state the recording, pipeline and indirect paths consult.
//!
//! Every mechanism here is either a correctness fix that is on unless its
//! switch says `0`, or a performance experiment that is off unless its
//! switch says `1` (or names a value). Nothing in this module decides what
//! a submission computes; it decides where and when the work runs, and
//! what may be skipped because it was already done.

#![allow(dead_code)] // switchboard: switches and decision helpers land ahead of the call-site gates that consult them

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Whether `name` is set to a value other than `0`.
pub(crate) fn on(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| v != "0")
}

/// Whether `name` is on, with `default` when it is unset.
pub(crate) fn on_or(name: &str, default: bool) -> bool {
    match std::env::var_os(name) {
        None => default,
        Some(v) => v != "0",
    }
}

/// The integer value of `name`, or `default`.
pub(crate) fn value(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(default)
}

fn cached_on(name: &'static str, default: bool) -> bool {
    static CACHE: OnceLock<Mutex<HashMap<&'static str, bool>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    *cache.entry(name).or_insert_with(|| on_or(name, default))
}

fn cached_value(name: &'static str, default: u64) -> u64 {
    static CACHE: OnceLock<Mutex<HashMap<&'static str, u64>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    *cache.entry(name).or_insert_with(|| value(name, default))
}

// ---------------------------------------------------------------------------
// Counters

static COUNTERS: [AtomicU64; 28] = [const { AtomicU64::new(0) }; 28];

pub(crate) mod counter {
    pub(crate) const MERGED_BATCHES: usize = 0;
    pub(crate) const JOIN_CAPPED: usize = 1;
    pub(crate) const KEEP_PER_LIST_SKIPS: usize = 2;
    pub(crate) const BARRIERS_ELIDED: usize = 3;
    pub(crate) const BARRIERS_TARGETED: usize = 4;
    pub(crate) const RELEASE_ASIDE: usize = 5;
    pub(crate) const HEAP_WORKER_JOBS: usize = 6;
    pub(crate) const INDIRECT_BOUNDED_ARMED: usize = 7;
    pub(crate) const CLAMP_GONE_STRAIGHT: usize = 8;
    pub(crate) const CLAMP_SCOPED: usize = 9;
    pub(crate) const TABLE_MEMO_SKIPS: usize = 10;
    pub(crate) const TABLE_NAMED_SKIPS: usize = 11;
    pub(crate) const LIST_HOLD_SKIPS: usize = 12;
    pub(crate) const FRONT_FAST: usize = 13;
    pub(crate) const FILLS_PLAIN: usize = 14;
    pub(crate) const REFRESH_CHUNKED: usize = 15;
    pub(crate) const KEYED_FLIGHT_WAITS: usize = 16;
    pub(crate) const CONSERVATIVE_RETRIES: usize = 17;
    pub(crate) const CULL_FIRST_WAITS: usize = 18;
    pub(crate) const VRS_PASSES: usize = 19;
    pub(crate) const LAZY_COMPARE_RANGES: usize = 20;
    pub(crate) const PREP_PARALLEL: usize = 21;
    pub(crate) const SHARED_POOL_HITS: usize = 22;
    pub(crate) const AVX512_KERNELS: usize = 23;
    pub(crate) const LIST_VIEWS_MAKES: usize = 24;
    pub(crate) const LIST_VIEWS_HITS: usize = 25;
    pub(crate) const LIST_VIEWS_RESETS: usize = 26;
    pub(crate) const LIST_VIEWS_MAKE_US: usize = 27;
}

pub(crate) fn count(which: usize) {
    COUNTERS[which].fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn count_by(which: usize, by: u64) {
    COUNTERS[which].fetch_add(by, Ordering::Relaxed);
}

pub(crate) fn counted(which: usize) -> u64 {
    COUNTERS[which].load(Ordering::Relaxed)
}

// ---------------------------------------------------------------------------
// Switches of the lane, one place.

/// Submissions of consecutive parts go to the queue in one call
/// (`VICTORY_MERGE_SUBMISSIONS=0`: a call per part, as before).
pub(crate) fn merge_submissions() -> bool {
    cached_on("VICTORY_MERGE_SUBMISSIONS", true)
}

/// Joined parts are capped at four (`VICTORY_JOIN_FEWER`).
pub(crate) fn join_fewer() -> bool {
    cached_on("VICTORY_JOIN_FEWER", false)
}

/// The most parts joined when [`join_fewer`] is on.
pub(crate) fn join_fewer_cap() -> usize {
    cached_value("VICTORY_JOIN_FEWER_PARTS", 4) as usize
}

/// Small fills are copied in place instead of queued (`VICTORY_FILLS_PLAIN`).
pub(crate) fn fills_plain() -> bool {
    cached_on("VICTORY_FILLS_PLAIN", false)
}

/// The front refresh pass runs longest-first with batched claiming
/// (`VICTORY_FRONT_FAST`).
pub(crate) fn front_fast() -> bool {
    cached_on("VICTORY_FRONT_FAST", false)
}

/// Pre-submit refreshes are shared out in chunks of this many
/// (`VICTORY_REFRESH_CHUNK`, 0: unchunked, as before).
pub(crate) fn refresh_chunk() -> usize {
    cached_value("VICTORY_REFRESH_CHUNK", 0) as usize
}

/// Preparation work runs beside the submitting thread where a mechanism
/// offers it (`VICTORY_PREP_PARALLEL` bundle master switch).
pub(crate) fn prep_parallel() -> bool {
    cached_on("VICTORY_PREP_PARALLEL", false)
}

// ---------------------------------------------------------------------------
// Barriers: what a list still owes a wait for.

/// What kind of barrier a piece of work needs before it can be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BarrierNeed {
    /// Nothing is outstanding: no barrier at all.
    None,
    /// A read-after-write or write-after-write hazard on one resource.
    RawOrWaw,
    /// A write-after-read hazard, or work whose accesses are not known.
    WarOrUnknown,
}

/// Per-list tracking of outstanding unordered and general GPU work, used
/// to elide the global barrier a buffer barrier would otherwise push, and
/// to pick a targeted barrier where one resource is named.
#[derive(Default)]
pub(crate) struct BarrierTracker {
    uav_dirty: bool,
    work_dirty: bool,
    by_resource: HashMap<usize, BarrierNeed>,
}

impl BarrierTracker {
    pub(crate) fn mark_uav_dirty(&mut self, resource: usize) {
        self.uav_dirty = true;
        self.by_resource.insert(resource, BarrierNeed::RawOrWaw);
    }

    pub(crate) fn mark_gpu_work(&mut self, resource: usize) {
        self.work_dirty = true;
        self.by_resource
            .entry(resource)
            .or_insert(BarrierNeed::WarOrUnknown);
    }

    /// The barrier the next global wait on this list needs; taking it
    /// clears the tracked dirt.
    pub(crate) fn take_global(&mut self) -> BarrierNeed {
        let need = if self.uav_dirty {
            BarrierNeed::RawOrWaw
        } else if self.work_dirty {
            BarrierNeed::WarOrUnknown
        } else {
            BarrierNeed::None
        };
        self.uav_dirty = false;
        self.work_dirty = false;
        need
    }

    /// The barrier one resource needs, without clearing the rest.
    pub(crate) fn need_for(&self, resource: usize) -> BarrierNeed {
        self.by_resource
            .get(&resource)
            .copied()
            .unwrap_or(BarrierNeed::None)
    }

    pub(crate) fn clear_resource(&mut self, resource: usize) {
        self.by_resource.remove(&resource);
    }
}

static BARRIER_TRACKERS: Mutex<Option<HashMap<usize, BarrierTracker>>> = Mutex::new(None);

fn with_tracker<R>(list: usize, f: impl FnOnce(&mut BarrierTracker) -> R) -> R {
    let mut all = BARRIER_TRACKERS.lock().unwrap_or_else(|e| e.into_inner());
    let all = all.get_or_insert_with(HashMap::new);
    f(all.entry(list).or_default())
}

/// A shader store through an unordered view happened on `list`.
pub(crate) fn mark_uav_dirty(list: usize, resource: usize) {
    with_tracker(list, |t| t.mark_uav_dirty(resource));
}

/// Other GPU work (a copy, a clear) happened on `list`.
pub(crate) fn mark_gpu_work(list: usize, resource: usize) {
    with_tracker(list, |t| t.mark_gpu_work(resource));
}

/// Whether targeted native barriers are on (`VICTORY_NATIVE_BARRIERS=targeted`).
pub(crate) fn native_barriers_targeted() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("VICTORY_NATIVE_BARRIERS").is_ok_and(|v| v.trim() == "targeted")
    })
}

/// Whether precise barrier tracking is on (`VICTORY_PRECISE_BARRIERS`).
pub(crate) fn precise_barriers() -> bool {
    cached_on("VICTORY_PRECISE_BARRIERS", false)
}

/// Whether per-list barrier merging is on (`VICTORY_BARRIER_MERGE`).
pub(crate) fn barrier_merge() -> bool {
    cached_on("VICTORY_BARRIER_MERGE", false)
}

/// Takes the global barrier need of `list`: with precise barriers or
/// barrier merging on, a list with nothing outstanding needs none.
pub(crate) fn take_global_barrier(list: usize) -> BarrierNeed {
    if !precise_barriers() && !barrier_merge() && !native_barriers_targeted() {
        return BarrierNeed::WarOrUnknown;
    }
    let need = with_tracker(list, |t| t.take_global());
    if need == BarrierNeed::None {
        count(counter::BARRIERS_ELIDED);
    } else if native_barriers_targeted() {
        count(counter::BARRIERS_TARGETED);
    }
    need
}

// ---------------------------------------------------------------------------
// A two-level bitmap allocator for descriptor slots.

/// Slots taken, as two levels of 64-bit words: the summary word of a
/// block is set while any of its slots is taken, so a search for a free
/// run skips full blocks without reading them.
pub(crate) struct SlotsBitmap {
    summary: Vec<u64>,
    words: Vec<u64>,
    len: usize,
}

impl SlotsBitmap {
    pub(crate) fn new(len: usize) -> Self {
        let words = vec![0u64; len.div_ceil(64)];
        let summary = vec![0u64; words.len().div_ceil(64)];
        Self { summary, words, len }
    }

    fn sync_summary(&mut self, word: usize) {
        let taken = self.words[word] != 0;
        let (block, bit) = (word / 64, word % 64);
        if taken {
            self.summary[block] |= 1u64 << bit;
        } else {
            self.summary[block] &= !(1u64 << bit);
        }
    }

    pub(crate) fn take(&mut self, at: usize) -> bool {
        if at >= self.len || self.words[at / 64] >> (at % 64) & 1 == 1 {
            return false;
        }
        self.words[at / 64] |= 1u64 << (at % 64);
        self.sync_summary(at / 64);
        true
    }

    pub(crate) fn give(&mut self, at: usize) {
        if at >= self.len {
            return;
        }
        self.words[at / 64] &= !(1u64 << (at % 64));
        self.sync_summary(at / 64);
    }

    /// The first free slot at or after `from`.
    pub(crate) fn first_free(&self, from: usize) -> Option<usize> {
        let mut word = from / 64;
        while word < self.words.len() {
            let block = word / 64;
            if self.summary[block] >> (word % 64) & 1 == 0 && !word.is_multiple_of(64) {
                // A whole summary block with nothing taken: its first
                // word is free at its start.
                let at = word * 64;
                return (at < self.len).then_some(at);
            }
            let taken = if word == from / 64 {
                self.words[word] | ((1u64 << (from % 64)) - 1)
            } else {
                self.words[word]
            };
            if taken != u64::MAX {
                let at = word * 64 + taken.trailing_ones() as usize;
                return (at < self.len).then_some(at);
            }
            word += 1;
        }
        None
    }

    pub(crate) fn taken(&self, at: usize) -> bool {
        at < self.len && self.words[at / 64] >> (at % 64) & 1 == 1
    }
}

/// Whether the two-level bitmap backs dynamic slot allocation
/// (`VICTORY_SLOTS_BITMAP`).
pub(crate) fn slots_bitmap() -> bool {
    cached_on("VICTORY_SLOTS_BITMAP", false)
}

// ---------------------------------------------------------------------------
// Workers beside the submitting thread: releases and heap jobs.

struct Worker {
    sender: std::sync::mpsc::Sender<Box<dyn FnOnce() + Send>>,
}

fn worker(name: &'static str) -> &'static Worker {
    static WORKERS: OnceLock<Mutex<HashMap<&'static str, &'static Worker>>> = OnceLock::new();
    let workers = WORKERS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut workers = workers.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(w) = workers.get(name) {
        return w;
    }
    let (sender, receiver) = std::sync::mpsc::channel::<Box<dyn FnOnce() + Send>>();
    let spawned = std::thread::Builder::new().name(name.to_owned()).spawn(move || {
        while let Ok(job) = receiver.recv() {
            job();
        }
    });
    match spawned {
        Ok(_) => {
            let w: &'static Worker = Box::leak(Box::new(Worker { sender }));
            workers.insert(name, w);
            w
        }
        Err(e) => {
            tracing::warn!(error = %e, name, "no worker thread; work stays where it was");
            // A sender with no receiver: jobs sent to it are dropped by
            // the caller falling back to running them itself.
            let (sender, _receiver) = std::sync::mpsc::channel::<Box<dyn FnOnce() + Send>>();
            let w: &'static Worker = Box::leak(Box::new(Worker { sender }));
            workers.insert(name, w);
            w
        }
    }
}

/// Drops `object` on the release thread when deferred release is on;
/// otherwise drops it here. The retired values this is used for already
/// cross threads in the tree's own retired queue (they are boxed and
/// dropped by whichever thread drains it), so the move is the same one
/// that queue makes.
pub(crate) fn defer_release_any<T: 'static>(object: T) {
    struct Move<T>(Option<T>);
    // SAFETY: as above — the values handed here are the retired queue's
    // own, which it already drops on other threads.
    unsafe impl<T> Send for Move<T> {}
    impl<T> Move<T> {
        fn drop_it(mut self) {
            drop(self.0.take());
        }
    }
    let object = Move(Some(object));
    defer_release(move || object.drop_it());
}

/// Runs `job` on the release thread when deferred release is on
/// (`VICTORY_RELEASE_THREAD`); otherwise runs it here.
pub(crate) fn defer_release(job: impl FnOnce() + Send + 'static) {
    if !cached_on("VICTORY_RELEASE_THREAD", false) {
        job();
        return;
    }
    let w = worker("victory-release");
    match w.sender.send(Box::new(job)) {
        Ok(()) => count(counter::RELEASE_ASIDE),
        Err(e) => (e.0)(),
    }
}

/// Whether the once-a-second sweep's frees run aside
/// (`VICTORY_SWEEP_FREE_ASIDE`), and the hot sweep's folds too
/// (`VICTORY_HOT_SWEEP_ASIDE`).
pub(crate) fn sweep_free_aside() -> bool {
    cached_on("VICTORY_SWEEP_FREE_ASIDE", false)
}

pub(crate) fn hot_sweep_aside() -> bool {
    cached_on("VICTORY_HOT_SWEEP_ASIDE", false)
}

/// Runs `job` on the sweep thread when either aside switch is on.
pub(crate) fn run_sweep_aside(job: impl FnOnce() + Send + 'static) {
    if !sweep_free_aside() && !hot_sweep_aside() {
        job();
        return;
    }
    let w = worker("victory-sweep");
    match w.sender.send(Box::new(job)) {
        Ok(()) => count(counter::RELEASE_ASIDE),
        Err(e) => (e.0)(),
    }
}

/// Whether the heap walk runs on its own worker
/// (`VICTORY_HEAP_WORKER` / `VICTORY_HEAP_WALK_THREAD`).
pub(crate) fn heap_worker() -> bool {
    cached_on("VICTORY_HEAP_WORKER", false)
}

pub(crate) fn heap_walk_thread() -> bool {
    cached_on("VICTORY_HEAP_WALK_THREAD", false)
}

/// Whether deferred releases run on the release thread
/// (`VICTORY_RELEASE_THREAD`).
pub(crate) fn release_thread() -> bool {
    cached_on("VICTORY_RELEASE_THREAD", false)
}

/// Whether lists hold more of their scratch across a reset
/// (`VICTORY_LIST_HOLDS_MORE`).
pub(crate) fn list_holds_more() -> bool {
    cached_on("VICTORY_LIST_HOLDS_MORE", false)
}

/// Whether the exact-copy table's idle sweep runs only at size
/// doublings (`VICTORY_EXACT_SCAN_ON_DOUBLE`, on by default).
pub(crate) fn exact_scan_on_double() -> bool {
    cached_on("VICTORY_EXACT_SCAN_ON_DOUBLE", true)
}

/// Runs `job` on the heap worker when it is on (`VICTORY_HEAP_WORKER`,
/// also spelled `VICTORY_HEAP_WALK_THREAD`); otherwise runs it here.
/// Jobs run in the order they are given.
pub(crate) fn heap_job(job: impl FnOnce() + Send + 'static) {
    if !cached_on("VICTORY_HEAP_WORKER", false) && !cached_on("VICTORY_HEAP_WALK_THREAD", false) {
        job();
        return;
    }
    let w = worker("victory-heap");
    match w.sender.send(Box::new(job)) {
        Ok(()) => count(counter::HEAP_WORKER_JOBS),
        Err(e) => (e.0)(),
    }
}

// ---------------------------------------------------------------------------
// Indirect arguments: arming, grouping, scoped clamps, straight reads.

static INDIRECT_ARMED: AtomicBool = AtomicBool::new(false);

/// A dispatch was dropped: from here on, indirect arguments are bounded
/// before they are read, however the execution is reached
/// (`VICTORY_INDIRECT_GUARD`; the executions this tree records are
/// clamped already, so arming adds the check and the count).
pub(crate) fn note_dispatch_dropped() {
    if cached_on("VICTORY_INDIRECT_GUARD", false) && !INDIRECT_ARMED.swap(true, Ordering::AcqRel) {
        tracing::warn!("a dispatch was dropped; indirect arguments are bounded before every read from here on");
    }
}

pub(crate) fn indirect_armed() -> bool {
    INDIRECT_ARMED.load(Ordering::Acquire)
}

/// Records that an execution's arguments went through the bounding pass.
pub(crate) fn note_indirect_bounded() {
    if indirect_armed() {
        count(counter::INDIRECT_BOUNDED_ARMED);
    }
}

/// How many argument buffers one clamp group pass handles
/// (`VICTORY_GROUP_SOURCES`, 16: one pass for sixteen sources).
pub(crate) fn group_sources() -> usize {
    cached_value("VICTORY_GROUP_SOURCES", 16).max(1) as usize
}

pub(crate) fn group_sources_16() -> bool {
    group_sources() >= 16
}

/// Whether clamp barriers are scoped to the argument and count buffers
/// (`VICTORY_CLAMP_SCOPED`).
pub(crate) fn clamp_scoped() -> bool {
    cached_on("VICTORY_CLAMP_SCOPED", false)
}

/// The gate a straight (in-place) indirect read must pass: no host
/// pipeline has been making for the quiet window, and none is making
/// now. `making` is the caller's count of pipelines being made.
pub(crate) struct ClampGate {
    last_making: Mutex<Option<Instant>>,
}

static CLAMP_GATE: ClampGate = ClampGate { last_making: Mutex::new(None) };

/// The quiet window after the last pipeline finished making.
pub(crate) fn clamp_quiet_window() -> Duration {
    Duration::from_secs(cached_value("VICTORY_CLAMP_GONE_QUIET_S", 20))
}

/// Whether a straight read is allowed now, given how many pipelines are
/// making. Callers call this every submission, so the quiet window is
/// measured from the last call that saw one making.
pub(crate) fn clamp_gone_allowed(making: u64) -> bool {
    let mut last = CLAMP_GATE.last_making.lock().unwrap_or_else(|e| e.into_inner());
    if making > 0 {
        *last = Some(Instant::now());
        return false;
    }
    match *last {
        None => true,
        Some(at) => at.elapsed() >= clamp_quiet_window(),
    }
}

/// Whether straight reads are switched on at all
/// (`VICTORY_CLAMP_GONE`; the `_CARRY` and `_RANGE` spellings name the
/// same family and are read as one).
pub(crate) fn clamp_gone() -> bool {
    cached_on("VICTORY_CLAMP_GONE", false)
        || cached_on("VICTORY_CLAMP_GONE_CARRY", false)
        || cached_on("VICTORY_CLAMP_GONE_RANGE", false)
}

// ---------------------------------------------------------------------------
// Pipelines: culling chain, budgets, single-flight builds.

/// Whether a program belongs to the title's culling chain, by name.
pub(crate) fn is_cull_chain(name: &str) -> bool {
    const NEEDLES: [&str; 7] = [
        "DepthPyramid",
        "depth_pyramid",
        "BatchCull",
        "CS_Visibility",
        "CullMaskPass",
        "CountReset",
        "count_reset",
    ];
    NEEDLES.iter().any(|n| name.contains(n))
}

/// Whether culling-chain pipelines are always waited for and never
/// skipped (`VICTORY_CULL_FIRST=0`: as before).
pub(crate) fn cull_first() -> bool {
    cached_on("VICTORY_CULL_FIRST", true)
}

/// Frames a graphics pipeline wait keeps its floor at the start
/// (`VICTORY_PIPELINE_WARMUP_FRAMES`).
pub(crate) fn pipeline_warmup_frames() -> u64 {
    cached_value("VICTORY_PIPELINE_WARMUP_FRAMES", 300)
}

static PSO_BUDGET_SKIPS: AtomicU64 = AtomicU64::new(0);

pub(crate) fn note_pso_budget_skip() {
    PSO_BUDGET_SKIPS.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn take_pso_budget_skips() -> u64 {
    PSO_BUDGET_SKIPS.swap(0, Ordering::Relaxed)
}

/// The per-frame budget for waiting on compute pipelines, shared by the
/// title's threads (`VICTORY_PIPELINE_COMPUTE_BUDGET_MS`; 0: no bound).
pub(crate) fn pipeline_compute_budget() -> Duration {
    Duration::from_millis(cached_value("VICTORY_PIPELINE_COMPUTE_BUDGET_MS", 3000))
}

/// One frame's share of the compute budget: what is left of it.
pub(crate) struct FrameBudget {
    frame: u64,
    spent: Duration,
    budget: Duration,
}

static COMPUTE_BUDGET: Mutex<Option<FrameBudget>> = Mutex::new(None);

/// Takes up to `want` of frame `frame`'s compute wait budget; returns
/// what is left to wait with (zero when the budget is spent: the frame
/// finishes while the workers keep compiling).
pub(crate) fn take_compute_budget(frame: u64, want: Duration) -> Duration {
    let budget = pipeline_compute_budget();
    if budget.is_zero() {
        return want;
    }
    let mut slot = COMPUTE_BUDGET.lock().unwrap_or_else(|e| e.into_inner());
    let slot = slot.get_or_insert(FrameBudget { frame, spent: Duration::ZERO, budget });
    if slot.frame != frame {
        *slot = FrameBudget { frame, spent: Duration::ZERO, budget };
    }
    let left = slot.budget.saturating_sub(slot.spent);
    let taken = left.min(want);
    slot.spent += taken;
    if taken < want {
        note_pso_budget_skip();
    }
    taken
}

/// Gives back the part of a taken budget that was not waited.
pub(crate) fn give_compute_budget(frame: u64, taken: Duration, waited: Duration) {
    let mut slot = COMPUTE_BUDGET.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(slot) = slot.as_mut().filter(|s| s.frame == frame) {
        slot.spent = slot.spent.saturating_sub(taken.saturating_sub(waited));
    }
}

/// Single-flight cold pipeline builds (`VICTORY_KEYED_FLIGHT`): one
/// caller builds a key; the others wait for its answer instead of
/// building the same pipeline again.
pub(crate) fn keyed_flight() -> bool {
    cached_on("VICTORY_KEYED_FLIGHT", false)
}

pub(crate) struct Flight {
    done: Mutex<Option<bool>>,
    ready: std::sync::Condvar,
}

static FLIGHTS: Mutex<Option<HashMap<String, std::sync::Arc<Flight>>>> = Mutex::new(None);

/// The leader/follower answer of [`flight_begin`].
pub(crate) enum FlightRole {
    /// This caller builds; it must call [`flight_end`].
    Leader,
    /// Another caller is building the same key; wait for it.
    Follower(std::sync::Arc<Flight>),
}

pub(crate) fn flight_begin(key: &str) -> FlightRole {
    let mut all = FLIGHTS.lock().unwrap_or_else(|e| e.into_inner());
    let all = all.get_or_insert_with(HashMap::new);
    match all.get(key) {
        Some(f) => {
            count(counter::KEYED_FLIGHT_WAITS);
            FlightRole::Follower(f.clone())
        }
        None => {
            let f = std::sync::Arc::new(Flight { done: Mutex::new(None), ready: std::sync::Condvar::new() });
            all.insert(key.to_owned(), f);
            FlightRole::Leader
        }
    }
}

/// Waits for a followed build; whether it made a pipeline.
pub(crate) fn flight_wait(f: &Flight) -> bool {
    let mut done = f.done.lock().unwrap_or_else(|e| e.into_inner());
    while done.is_none() {
        done = f.ready.wait(done).unwrap_or_else(|e| e.into_inner());
    }
    done.unwrap_or(false)
}

pub(crate) fn flight_end(key: &str, made: bool) {
    let f = {
        let mut all = FLIGHTS.lock().unwrap_or_else(|e| e.into_inner());
        all.as_mut().and_then(|all| all.remove(key))
    };
    if let Some(f) = f {
        *f.done.lock().unwrap_or_else(|e| e.into_inner()) = Some(made);
        f.ready.notify_all();
    }
}

// ---------------------------------------------------------------------------
// Refused pipelines: the conservative retry's give-up paths.

/// Why a conservative retry was not taken, or did not help.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConservativeGiveUp {
    /// The program has no conservative translation.
    NoConservativeForm,
    /// The conservative translation is the very code that was refused.
    IdenticalTranslation,
    /// The retry's root signature or bindings were refused.
    BindsOtherwise,
    /// The driver refused the conservative form too.
    RefusedAgain,
    /// The refusal was not of a kind the retry answers.
    NotApplicable,
}

/// Whether the conservative retry is on
/// (`VICTORY_CONSERVATIVE_RETRY=0`: a refusal is final, as before).
pub(crate) fn conservative_retry() -> bool {
    cached_on("VICTORY_CONSERVATIVE_RETRY", true)
}

/// Program hashes a test run refuses on purpose, once each
/// (`VICTORY_REFUSE_PIPELINES`, comma-separated hashes).
pub(crate) fn fake_refusal(hash: &str) -> bool {
    static FAKE: OnceLock<Vec<String>> = OnceLock::new();
    static USED: Mutex<Option<std::collections::HashSet<String>>> = Mutex::new(None);
    let list = FAKE.get_or_init(|| {
        std::env::var("VICTORY_REFUSE_PIPELINES")
            .unwrap_or_default()
            .split(',')
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect()
    });
    if !list.iter().any(|h| h == hash) {
        return false;
    }
    let mut used = USED.lock().unwrap_or_else(|e| e.into_inner());
    used.get_or_insert_with(Default::default).insert(hash.to_owned())
}

// ---------------------------------------------------------------------------
// Variable shading rate.

/// The shading rate for a pass: 0 names 1x1, 1 names 2x1, 2 names 2x2.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PassKind {
    /// A 3D pass with colour and depth targets.
    Depth,
    /// UI, HUD and post passes: always full rate.
    Full,
    /// Anything else: full rate.
    Other,
}

/// Whether variable shading rate is switched on at all.
pub(crate) fn vrs_asked() -> bool {
    cached_value("VICTORY_VRS", 0) > 0
}

/// The rate `VICTORY_VRS` (1: 2x1, 2: 2x2) applies to a pass; 0 (full
/// rate) unless the switch is on, the card's tier allows it, and the
/// pass is a depth-target pass.
pub(crate) fn vrs_rate(kind: PassKind, tier: u32) -> u32 {
    if tier == 0 {
        return 0;
    }
    let asked = cached_value("VICTORY_VRS", 0);
    if asked == 0 || kind != PassKind::Depth {
        return 0;
    }
    let rate = asked.min(2) as u32;
    if rate > 0 {
        count(counter::VRS_PASSES);
    }
    rate
}

// ---------------------------------------------------------------------------
// Fences, presents, thread placement.

/// Whether a blocking fence wait ends when its own value lands
/// (`VICTORY_FENCE_NO_SETTLE`, on unless `0`).
pub(crate) fn fence_no_settle() -> bool {
    cached_on("VICTORY_FENCE_NO_SETTLE", true)
}

/// Whether a late fence may be skipped because in-flight work already
/// covers it (`VICTORY_LATE_FENCE`).
pub(crate) fn late_fence() -> bool {
    cached_on("VICTORY_LATE_FENCE", false)
}

/// The present-lag mode (`VICTORY_PRESENT_LAG`; only mode 2 is used:
/// the present waits for what was queued before it).
pub(crate) fn present_lag_mode() -> u64 {
    cached_value("VICTORY_PRESENT_LAG", 0)
}

/// Whether submission threads are placed on one cache die
/// (`VICTORY_DUAL_CCD`).
pub(crate) fn dual_ccd() -> bool {
    cached_on("VICTORY_DUAL_CCD", false)
}

/// Whether thin recording splits onto its own lane (`VICTORY_THIN_SPLIT`).
pub(crate) fn thin_split() -> bool {
    cached_on("VICTORY_THIN_SPLIT", false)
}

/// Whether the present's own submission skips the heaps round
/// (`VICTORY_OWN_NO_HEAPS`).
pub(crate) fn own_no_heaps() -> bool {
    cached_on("VICTORY_OWN_NO_HEAPS", false)
}

// ---------------------------------------------------------------------------
// Tables and lists, per recording.

/// Whether a table entry made ready in a list is not made again
/// (`VICTORY_TABLE_MEMO`).
pub(crate) fn table_memo() -> bool {
    cached_on("VICTORY_TABLE_MEMO", false)
}

/// Whether a new table gets only the slots its program can read
/// (`VICTORY_TABLE_NAMED_ONLY`).
pub(crate) fn table_named_only() -> bool {
    cached_on("VICTORY_TABLE_NAMED_ONLY", false)
}

/// Whether a view copied into a table is held once per list
/// (`VICTORY_LIST_HOLD`); the per-list hold of descriptor resources
/// (`VICTORY_LIST_HOLDS`) is the same family.
pub(crate) fn list_hold() -> bool {
    cached_on("VICTORY_LIST_HOLD", false) || cached_on("VICTORY_LIST_HOLDS", false)
}

/// Whether address lookups within one list are memoised
/// (`VICTORY_QUICK_WINDOWS`).
pub(crate) fn quick_windows() -> bool {
    cached_on("VICTORY_QUICK_WINDOWS", false)
}

/// Whether a buffer view is brought up to date once per list until it
/// writes title memory (`VICTORY_BUFFERS_ONCE`).
pub(crate) fn buffers_once() -> bool {
    cached_on("VICTORY_BUFFERS_ONCE", false)
}

/// Whether binds hash fast and table views are made once
/// (`VICTORY_BIND_FAST_HASH`, `VICTORY_TABLE_VIEWS_ONCE`).
pub(crate) fn bind_fast_hash() -> bool {
    cached_on("VICTORY_BIND_FAST_HASH", false)
}

pub(crate) fn table_views_once() -> bool {
    cached_on("VICTORY_TABLE_VIEWS_ONCE", false)
}

/// Whether a buffer view is made at once when the title writes into a
/// table slot a draw of this frame already read (`VICTORY_TABLE_WRITES`).
pub(crate) fn table_writes() -> bool {
    cached_on("VICTORY_TABLE_WRITES", false)
}

/// Whether refreshes of one buffer copy merge at record time
/// (`VICTORY_MERGE_REFRESH`).
pub(crate) fn merge_refresh() -> bool {
    cached_on("VICTORY_MERGE_REFRESH", false)
}

/// Whether only recently-written ranges of big card buffers are
/// compared, and card-step waits narrowed to them
/// (`VICTORY_LAZY_COMPARE_MB`, megabytes; 0: whole-buffer, as before).
pub(crate) fn lazy_compare_mb() -> u64 {
    cached_value("VICTORY_LAZY_COMPARE_MB", 0)
}

pub(crate) fn lazy_narrow() -> bool {
    cached_on("VICTORY_LAZY_NARROW", false)
}

/// Whether small title buffers are suballocated from shared slabs
/// (`VICTORY_SHARED_POOL`).
pub(crate) fn shared_pool() -> bool {
    cached_on("VICTORY_SHARED_POOL", false)
}

/// Whether list scratch lives in card memory (`VICTORY_SCRATCH_CARD`).
pub(crate) fn scratch_card() -> bool {
    cached_on("VICTORY_SCRATCH_CARD", false)
}

/// Whether heap-made records are read through the striped fast path
/// (`VICTORY_RECORD_FAST`).
pub(crate) fn record_fast() -> bool {
    cached_on("VICTORY_RECORD_FAST", false)
}

/// Whether the draws' table records are left to the draws in the heap
/// pass (`VICTORY_HEAP_SYNC_DRAWS`).
pub(crate) fn heap_sync_draws() -> bool {
    cached_on("VICTORY_HEAP_SYNC_DRAWS", false)
}

/// Whether root signatures are cached by hash and pipeline compilation
/// throttled while the world is active (`VICTORY_ROOT_CACHE`,
/// `VICTORY_WORLD_ACTIVE`).
pub(crate) fn root_cache() -> bool {
    cached_on("VICTORY_ROOT_CACHE", false)
}

pub(crate) fn world_active_throttle() -> bool {
    cached_on("VICTORY_WORLD_ACTIVE", false)
}

/// Whether command-list translation is scheduled by priority
/// (`VICTORY_TRANSLATION_PRIORITY`).
pub(crate) fn translation_priority() -> bool {
    cached_on("VICTORY_TRANSLATION_PRIORITY", false)
}

/// Whether a dedicated copy queue pair is used (`VICTORY_QUEUE2`).
pub(crate) fn queue2() -> u64 {
    cached_value("VICTORY_QUEUE2", 0)
}

/// Whether preallocated lists and a single submission owner are used
/// (`VICTORY_PREALLOCATED_LISTS`, `VICTORY_SINGLE_SUBMISSION_OWNER`).
pub(crate) fn preallocated_lists() -> bool {
    cached_on("VICTORY_PREALLOCATED_LISTS", false)
}

pub(crate) fn single_submission_owner() -> bool {
    cached_on("VICTORY_SINGLE_SUBMISSION_OWNER", false)
}

/// Whether descriptor-heap writes carry store hooks
/// (`VICTORY_HEAP_HOOKS`).
pub(crate) fn heap_hooks() -> bool {
    cached_on("VICTORY_HEAP_HOOKS", false)
}

/// Whether a GPU descriptor relocator is used (`VICTORY_GPU_DESC_RELOC`).
pub(crate) fn gpu_desc_reloc() -> bool {
    cached_on("VICTORY_GPU_DESC_RELOC", false)
}

/// Whether heap pruning is sliced across frames
/// (`VICTORY_HEAP_PRUNE_SLICE`, sixteenths per frame; 0: whole pass).
pub(crate) fn heap_prune_slice() -> u64 {
    cached_value("VICTORY_HEAP_PRUNE_SLICE", 0)
}

/// Whether the heap pass runs incrementally over sweep ranges
/// (`VICTORY_HEAP_PASS_LITE`).
pub(crate) fn heap_pass_lite() -> bool {
    cached_on("VICTORY_HEAP_PASS_LITE", false)
}

/// Whether an exact placed twin must match before a raw twin is used
/// (`VICTORY_TWIN_EXACT`).
pub(crate) fn twin_exact() -> bool {
    cached_on("VICTORY_TWIN_EXACT", false)
}

/// Whether audio decode and reverb run off the mixer thread
/// (`VICTORY_APU_ASYNC`, `VICTORY_DSP_ASYNC`).
pub(crate) fn apu_async() -> bool {
    cached_on("VICTORY_APU_ASYNC", false)
}

pub(crate) fn dsp_async() -> bool {
    cached_on("VICTORY_DSP_ASYNC", false)
}

/// Whether a single indirect record that misses its window is gathered
/// into a scratch slot and clamped in one prelude pass
/// (`VICTORY_INDIRECT_GATHER`).
pub(crate) fn indirect_gather() -> bool {
    cached_on("VICTORY_INDIRECT_GATHER", false)
}

/// Whether AOT pipeline precompilation runs (`VICTORY_PRECOMPILE_AOT`).
pub(crate) fn precompile_aot() -> bool {
    cached_on("VICTORY_PRECOMPILE_AOT", false)
}

// ---------------------------------------------------------------------------
// Bounded wide kernels for spatial culling and descriptor clearing.
// Scalar fallbacks always exist; the wide paths are taken only when the
// running processor reports the feature and the switch is on
// (`VICTORY_AVX512_KERNELS`).

pub(crate) fn avx512_kernels() -> bool {
    cached_on("VICTORY_AVX512_KERNELS", false)
}

/// Keeps the segments whose bounds overlap `[lo, hi]` on every axis,
/// compacting `segments` (four lanes per segment: min xyz, max packed in
/// the following four) — here segments are `[f32; 8]` rows of
/// (minx, miny, minz, maxx, maxy, maxz, _, _). Returns how many were kept.
pub(crate) fn cull_segments(segments: &mut [[f32; 8]], lo: [f32; 3], hi: [f32; 3]) -> usize {
    #[cfg(target_arch = "x86_64")]
    if avx512_kernels() && std::is_x86_feature_detected!("avx512f") {
        count(counter::AVX512_KERNELS);
        // SAFETY: the feature was just detected on this processor.
        return unsafe { cull_segments_wide(segments, lo, hi) };
    }
    cull_segments_scalar(segments, lo, hi)
}

fn segment_kept(s: &[f32; 8], lo: [f32; 3], hi: [f32; 3]) -> bool {
    s[3] >= lo[0] && s[0] <= hi[0] && s[4] >= lo[1] && s[1] <= hi[1] && s[5] >= lo[2] && s[2] <= hi[2]
}

fn cull_segments_scalar(segments: &mut [[f32; 8]], lo: [f32; 3], hi: [f32; 3]) -> usize {
    let mut kept = 0;
    for i in 0..segments.len() {
        if segment_kept(&segments[i], lo, hi) {
            segments.swap(kept, i);
            kept += 1;
        }
    }
    kept
}

#[cfg(target_arch = "x86_64")]
#[allow(clippy::incompatible_msrv)] // the AVX-512 intrinsics are stable since 1.89; the pinned toolchain is newer and the kernels are runtime-gated
#[target_feature(enable = "avx512f")]
unsafe fn cull_segments_wide(segments: &mut [[f32; 8]], lo: [f32; 3], hi: [f32; 3]) -> usize {
    use std::arch::x86_64::*;
    // Sixteen segments at a time: each field is gathered across the
    // chunk (eight floats apart), compared against the broadcast bounds,
    // and the resulting mask drives the compaction.
    let mut kept = 0usize;
    let mut i = 0usize;
    while i + 16 <= segments.len() {
        // SAFETY: sixteen whole segments are in bounds; the gathers read
        // one field of each.
        let (mask, base) = unsafe {
            let base = segments.as_ptr().add(i).cast::<f32>();
            let idx = _mm512_set_epi32(
                120, 112, 104, 96, 88, 80, 72, 64, 56, 48, 40, 32, 24, 16, 8, 0,
            );
            let field = |off: i32| {
                let idx = _mm512_add_epi32(idx, _mm512_set1_epi32(off));
                _mm512_i32gather_ps::<4>(idx, base)
            };
            // (No cmpge intrinsic: `a >= b` is `b <= a`.)
            let mask = _mm512_cmple_ps_mask(_mm512_set1_ps(lo[0]), field(3))
                & _mm512_cmple_ps_mask(field(0), _mm512_set1_ps(hi[0]))
                & _mm512_cmple_ps_mask(_mm512_set1_ps(lo[1]), field(4))
                & _mm512_cmple_ps_mask(field(1), _mm512_set1_ps(hi[1]))
                & _mm512_cmple_ps_mask(_mm512_set1_ps(lo[2]), field(5))
                & _mm512_cmple_ps_mask(field(2), _mm512_set1_ps(hi[2]));
            (mask, i)
        };
        let _ = base;
        let mut bits = mask as u32;
        while bits != 0 {
            let lane = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            segments.swap(kept, i + lane);
            kept += 1;
        }
        i += 16;
    }
    while i < segments.len() {
        if segment_kept(&segments[i], lo, hi) {
            segments.swap(kept, i);
            kept += 1;
        }
        i += 1;
    }
    kept
}

/// Clears `slots` (descriptor words) in place.
pub(crate) fn clear_slots(slots: &mut [u32]) {
    #[cfg(target_arch = "x86_64")]
    if avx512_kernels() && std::is_x86_feature_detected!("avx512f") {
        count(counter::AVX512_KERNELS);
        // SAFETY: the feature was just detected on this processor.
        unsafe { clear_slots_wide(slots) };
        return;
    }
    slots.fill(0);
}

#[cfg(target_arch = "x86_64")]
#[allow(clippy::incompatible_msrv)] // as above: runtime-gated AVX-512, pinned toolchain is newer than the MSRV
#[target_feature(enable = "avx512bw")]
unsafe fn clear_slots_wide(slots: &mut [u32]) {
    use std::arch::x86_64::*;
    let zero = _mm512_setzero_si512();
    let mut chunks = slots.chunks_exact_mut(16);
    for chunk in &mut chunks {
        // SAFETY: a whole sixteen-word chunk.
        unsafe { _mm512_storeu_si512(chunk.as_mut_ptr().cast(), zero) };
    }
    chunks.into_remainder().fill(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitmap_takes_and_finds() {
        let mut b = SlotsBitmap::new(130);
        assert_eq!(b.first_free(0), Some(0));
        assert!(b.take(0));
        assert!(!b.take(0));
        assert_eq!(b.first_free(0), Some(1));
        for at in 1..130 {
            assert!(b.take(at));
        }
        assert_eq!(b.first_free(0), None);
        b.give(65);
        assert_eq!(b.first_free(0), Some(65));
    }

    #[test]
    fn barrier_tracker_takes_and_clears() {
        let mut t = BarrierTracker::default();
        assert_eq!(t.take_global(), BarrierNeed::None);
        t.mark_gpu_work(7);
        assert_eq!(t.take_global(), BarrierNeed::WarOrUnknown);
        t.mark_uav_dirty(7);
        assert_eq!(t.need_for(7), BarrierNeed::RawOrWaw);
        assert_eq!(t.take_global(), BarrierNeed::RawOrWaw);
        assert_eq!(t.take_global(), BarrierNeed::None);
    }

    #[test]
    fn cull_chain_names() {
        assert!(is_cull_chain("CS_Visibility"));
        assert!(is_cull_chain("BatchCullCS"));
        assert!(!is_cull_chain("CS_Lighting"));
    }

    #[test]
    fn cull_keeps_overlapping_segments() {
        let mut segments = [
            [0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 0.0, 0.0],
            [10.0, 10.0, 10.0, 11.0, 11.0, 11.0, 0.0, 0.0],
            [0.5, 0.5, 0.5, 2.0, 2.0, 2.0, 0.0, 0.0],
        ];
        let kept = cull_segments(&mut segments, [0.0, 0.0, 0.0], [3.0, 3.0, 3.0]);
        assert_eq!(kept, 2);
    }

    #[test]
    fn clear_slots_zeroes() {
        let mut slots = [7u32; 40];
        clear_slots(&mut slots);
        assert!(slots.iter().all(|&s| s == 0));
    }

    #[test]
    fn vrs_only_on_depth_passes() {
        assert_eq!(vrs_rate(PassKind::Full, 1), 0);
        assert_eq!(vrs_rate(PassKind::Depth, 0), 0);
    }
}
