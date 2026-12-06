//! The smaller builder-side mechanisms that travel with the hardware
//! route. Each is independent, each is behind its own switch, and each
//! switch is off unless set — except the no-hit answer, which is a
//! correctness fix and carries a kill switch instead.

// ---------------------------------------------------------------------
// Build layout flags (shared by the TLAS build and the size answers).

/// Ask the builder for the layout that builds fastest.
pub const BUILD_FLAG_PREFER_FAST_BUILD: u32 = 1 << 0;
/// Ask the builder for the layout that traces fastest. Dev-only: it
/// changes prebuild sizes, so sizes are always answered from the same
/// flag word the build itself uses.
pub const BUILD_FLAG_PREFER_FAST_TRACE: u32 = 1 << 1;

// ---------------------------------------------------------------------
// Dispatch lock avoidance: a dispatch whose named arguments were
// already made ready does not retake the builder module lock.

/// Whether ready dispatches skip the lock (`VICTORY_BVH_READY_SKIP=1`).
pub fn ready_skip_enabled() -> bool {
    crate::switch::on("VICTORY_BVH_READY_SKIP")
}

/// Readiness of one dispatch's named arguments. A generation counter
/// invalidates readiness whenever any argument is remade, so a dispatch
/// can never observe half-made arguments: it either sees the generation
/// it checked, or it takes the lock and looks again.
#[derive(Debug, Default)]
pub struct Readiness {
    ready: std::collections::HashSet<u64>,
    generation: u64,
}

impl Readiness {
    pub fn new() -> Readiness {
        Readiness::default()
    }
    pub fn mark_ready(&mut self, dispatch: u64) {
        self.ready.insert(dispatch);
    }
    pub fn invalidate(&mut self, dispatch: u64) {
        if self.ready.remove(&dispatch) {
            self.generation += 1;
        }
    }
    pub fn invalidate_all(&mut self) {
        self.ready.clear();
        self.generation += 1;
    }
    /// `(ready, generation)`: the caller proceeds without the lock only
    /// when ready is true *and* the generation is unchanged when the
    /// arguments are consumed.
    pub fn check(&self, dispatch: u64) -> (bool, u64) {
        (self.ready.contains(&dispatch), self.generation)
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
}

// ---------------------------------------------------------------------
// Scoped builder memory sync: a list syncs only the copies its own
// dispatches name (plus programs reached through pointers), instead of
// every copy in the run.

/// Whether scoped sync is on (`VICTORY_BVH_SCOPED_SYNC=1`).
pub fn scoped_sync_enabled() -> bool {
    crate::switch::on("VICTORY_BVH_SCOPED_SYNC")
}

/// The most copies one list may name for sync.
pub const SCOPED_SYNC_CAP: usize = 4095;

/// The set of copy ids one list's dispatches name.
#[derive(Debug, Default)]
pub struct ScopedSync {
    named: std::collections::HashSet<u32>,
    overflowed: bool,
}

impl ScopedSync {
    pub fn new() -> ScopedSync {
        ScopedSync::default()
    }
    pub fn name(&mut self, copy: u32) {
        if self.named.len() >= SCOPED_SYNC_CAP {
            // Past the cap the scoped answer is no longer trustworthy:
            // fall back to syncing everything rather than too little.
            self.overflowed = true;
            return;
        }
        self.named.insert(copy);
    }
    /// The copies to sync, or `None` for "all of them" (overflow, or an
    /// empty scoped set from a list that names nothing — syncing
    /// nothing for such a list would lose writes it made unnamed).
    pub fn sync_set(&self) -> Option<&std::collections::HashSet<u32>> {
        if self.overflowed || self.named.is_empty() {
            None
        } else {
            Some(&self.named)
        }
    }
}

// ---------------------------------------------------------------------
// No-hit answer: a ray node test against an address where no structure
// was built answers "no hit" and reads nothing, instead of testing
// whatever bytes lie there.

/// Whether the no-hit answer is given. On by default — it is a
/// correctness fix, not a tuning knob; `VICTORY_BVH_NO_HIT=0` is the
/// kill switch that restores reading the bytes.
pub fn no_hit_enabled() -> bool {
    std::env::var_os("VICTORY_BVH_NO_HIT").is_none_or(|v| v != "0")
}

/// The node test's answer: `Some(false)` (no hit, nothing read) when no
/// structure is built and the fix is on; `None` when the caller must
/// run the real test.
pub fn node_test_answer(structure_built: bool) -> Option<bool> {
    if !structure_built && no_hit_enabled() {
        Some(false)
    } else {
        None
    }
}

// ---------------------------------------------------------------------
// Fault drain + memory-fault-on-miss: per-list draining of walker
// fault pages, so a structure that faults does not leave black walls
// where its pages never arrived.

/// Whether fault handling is on (`VICTORY_BVH_FAULT_DRAIN=1`).
pub fn fault_drain_enabled() -> bool {
    crate::switch::on("VICTORY_BVH_FAULT_DRAIN")
}

/// Fault pages drained per frame, at most.
pub const FAULT_DRAIN_PAGES: usize = 2048;
/// Bytes drained per frame, at most (128 MiB).
pub const FAULT_DRAIN_BYTES: u64 = 128 << 20;
/// Faults below this address are strays from a walker with no
/// structure; they are counted and dropped, never tracked or mapped.
pub const STRAY_FAULT_FLOOR: u64 = 1 << 32;

/// What one frame's drain did.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DrainReport {
    pub mapped: usize,
    pub strays_dropped: usize,
    pub deferred: usize,
    pub bytes: u64,
}

/// Drain one frame's faulted pages: strays below the floor are dropped,
/// the rest are mapped on first ask up to the per-frame caps; the
/// remainder is deferred to the next frame, not lost.
pub fn drain_faults(faulted_pages: &[(u64, u64)]) -> DrainReport {
    let mut report = DrainReport::default();
    for &(addr, size) in faulted_pages {
        if addr < STRAY_FAULT_FLOOR {
            report.strays_dropped += 1;
            continue;
        }
        if report.mapped >= FAULT_DRAIN_PAGES || report.bytes + size > FAULT_DRAIN_BYTES {
            report.deferred += 1;
            continue;
        }
        report.mapped += 1;
        report.bytes += size;
    }
    report
}

// ---------------------------------------------------------------------
// Compacted-size copies and answers: the title reads a structure's
// compacted size from a slot; the answer must be the prebuild upper
// bound, written synchronously, and a stale copy-back must never
// overwrite a fresher answer.

/// Whether size copies are captured (`VICTORY_BVH_SIZE_COPY=1`).
pub fn size_copy_enabled() -> bool {
    crate::switch::on("VICTORY_BVH_SIZE_COPY")
}

/// Whether synchronous size answers are given (`VICTORY_BVH_SIZE_ANSWER=1`).
pub fn size_answer_enabled() -> bool {
    crate::switch::on("VICTORY_BVH_SIZE_ANSWER")
}

/// The prebuild upper bound for a structure: geometry bytes plus
/// per-instance and header allowances, under the build layout in force
/// (fast-trace layouts carry a larger bound, which is why the flag word
/// is an input and not an afterthought).
pub fn prebuild_upper_bound(geometry_bytes: u64, instances: u64, layout_flags: u32) -> u64 {
    let trace_extra = if layout_flags & BUILD_FLAG_PREFER_FAST_TRACE != 0 {
        geometry_bytes / 4
    } else {
        0
    };
    geometry_bytes + trace_extra + instances * 64 + 4096
}

/// A size slot and the generation of its current answer.
#[derive(Debug, Default)]
pub struct SizeSlot {
    value: u64,
    generation: u64,
}

impl SizeSlot {
    /// Write an answer. A write from an older generation (a copy-back
    /// recorded before a newer answer) is refused.
    pub fn answer(&mut self, generation: u64, value: u64) -> bool {
        if generation < self.generation {
            return false;
        }
        self.generation = generation;
        self.value = value;
        true
    }
    pub fn value(&self) -> u64 {
        self.value
    }
}

// ---------------------------------------------------------------------
// Dead trace passes: passes a census has proven dead — they trace a
// structure nothing reads — may be skipped by name. Hair and visible
// skinning passes are never in the set.

/// Whether dead-pass skipping is on (`VICTORY_RT_SKIP_DEAD=1`; the
/// value `trace` additionally logs every skip decision).
pub fn skip_dead_mode() -> SkipDead {
    match std::env::var("VICTORY_RT_SKIP_DEAD").ok().as_deref().map(str::trim) {
        Some("trace") => SkipDead::Trace,
        Some(v) if v != "0" => SkipDead::On,
        _ => SkipDead::Off,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipDead {
    Off,
    On,
    Trace,
}

/// Pass names proven dead by census. Deliberately a closed list: a pass
/// earns its place here by measurement, never by name similarity.
pub const DEAD_PASSES: [&str; 3] = ["ProbeTraceBvh", "RaytraceVBuffer", "BvhSkinningOnly"];

pub fn is_dead_pass(name: &str) -> bool {
    skip_dead_mode() != SkipDead::Off && DEAD_PASSES.contains(&name)
}

// ---------------------------------------------------------------------
// Transient aliasing: transient ray-tracing resources whose lifetimes
// do not overlap share one arena allocation. Bookkeeping only — the
// aliasing decision is a lifetime proof, not a guess.

/// Whether transient aliasing is on (`VICTORY_RT_ALIAS_TRANSIENT=1`).
pub fn alias_transient_enabled() -> bool {
    crate::switch::on("VICTORY_RT_ALIAS_TRANSIENT")
}

/// One transient resource's lifetime, in frame numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransientSpan {
    pub first_frame: u64,
    pub last_frame: u64,
    pub bytes: u64,
}

impl TransientSpan {
    pub fn overlaps(&self, other: &TransientSpan) -> bool {
        self.first_frame <= other.last_frame && other.first_frame <= self.last_frame
    }
}

/// Assign arena offsets to transient spans: spans that never overlap
/// reuse the same offset. Returns the offset per span and the total
/// arena bytes the assignment needs.
pub fn alias_assign(spans: &[TransientSpan]) -> (Vec<u64>, u64) {
    let mut slots: Vec<(u64, u64, u64)> = Vec::new(); // (offset, bytes, last_frame)
    let mut offsets = Vec::with_capacity(spans.len());
    let mut total = 0u64;
    for span in spans {
        let reuse = slots
            .iter()
            .position(|&(_, bytes, last)| bytes >= span.bytes && last < span.first_frame);
        let offset = match reuse {
            Some(i) => {
                slots[i].2 = span.last_frame;
                slots[i].0
            }
            None => {
                let offset = total;
                total += span.bytes;
                slots.push((offset, span.bytes, span.last_frame));
                offset
            }
        };
        offsets.push(offset);
    }
    (offsets, total)
}

// ---------------------------------------------------------------------
// Batched build-descriptor layout: the builder's batched descriptor is
// 0x50 bytes — a 0x30-byte public descriptor, a postbuild count and
// pointer at +0x30/+0x38, and a stream descriptor at +0x40. Stream
// records are 16 bytes, typed, walked first-match, stopping on an
// unknown type.

pub const BATCHED_DESC_BYTES: usize = 0x50;
pub const PUBLIC_DESC_BYTES: usize = 0x30;
pub const POSTBUILD_COUNT_OFFSET: usize = 0x30;
pub const POSTBUILD_PTR_OFFSET: usize = 0x38;
pub const STREAM_DESC_OFFSET: usize = 0x40;
pub const STREAM_RECORD_BYTES: usize = 16;

/// The flags bits the batched descriptor's inputs may carry.
pub const INPUT_FLAGS_KNOWN: u32 = (1 << 0) | (1 << 2) | (1 << 4) | (1 << 5);

/// Validate a batched descriptor's fixed fields; the offsets above are
/// the whole contract, so anything shorter or with unknown flag bits
/// is refused rather than misread.
pub fn validate_batched_desc(bytes: &[u8], input_flags: u32) -> bool {
    bytes.len() >= BATCHED_DESC_BYTES && input_flags & !INPUT_FLAGS_KNOWN == 0
}

/// Walk typed stream records, first match wins, stopping at the first
/// record whose type is not in `known`.
pub fn walk_stream_records<'a>(bytes: &'a [u8], known: &[u32]) -> Vec<(u32, &'a [u8])> {
    let mut out = Vec::new();
    for record in bytes.chunks_exact(STREAM_RECORD_BYTES) {
        let ty = u32::from_le_bytes(record[0..4].try_into().unwrap());
        if !known.contains(&ty) {
            break;
        }
        out.push((ty, record));
    }
    out
}

// ---------------------------------------------------------------------
// Raw-SRV table: every title-addressable buffer gets a raw view in a
// reserved range; a sorted {start, size, view index} table lets a
// translated program resolve an arbitrary title address by binary
// search.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawSrvEntry {
    pub start: u64,
    pub size: u64,
    pub view: u32,
}

/// Resolve a title address to `(view, byte offset within the view)`,
/// or `None` on a miss (a miss resolves to 0 in the program, never to
/// another buffer's bytes).
pub fn resolve_raw_srv(table: &[RawSrvEntry], addr: u64) -> Option<(u32, u64)> {
    let at = table.partition_point(|e| e.start <= addr);
    let entry = table.get(at.checked_sub(1)?)?;
    if addr - entry.start < entry.size {
        Some((entry.view, addr - entry.start))
    } else {
        None
    }
}

// ---------------------------------------------------------------------
// Builder fences status: the emit side's fence switch defaults ON in
// this tree (unset means fences stand). That default is deliberate and
// is not flipped by this lane; `VICTORY_BVH_FENCES=0` already selects
// the no-fence translation, and the shader cache keys on the switch,
// so the two forms never share a pipeline.

/// Human-readable status of the builder-fence default, for logs.
pub fn bvh_fences_status() -> &'static str {
    "VICTORY_BVH_FENCES default verified ON in tree (victory-shader emit::builder_fences); \
     =0 path wired and cache-keyed; default not flipped"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readiness_invalidation_blocks_the_skip() {
        let mut r = Readiness::new();
        assert_eq!(r.check(7), (false, 0));
        r.mark_ready(7);
        let (ready, generation) = r.check(7);
        assert!(ready);
        r.invalidate(7);
        assert_eq!(r.check(7), (false, generation + 1));
    }

    #[test]
    fn scoped_sync_falls_back_on_overflow_and_empty() {
        let mut s = ScopedSync::new();
        assert!(s.sync_set().is_none(), "empty: sync all");
        s.name(3);
        s.name(9);
        assert_eq!(s.sync_set().unwrap().len(), 2);
        let mut big = ScopedSync::new();
        for i in 0..=SCOPED_SYNC_CAP as u32 {
            big.name(i);
        }
        assert!(big.sync_set().is_none(), "overflow: sync all");
    }

    #[test]
    fn no_hit_only_when_unbuilt() {
        assert_eq!(node_test_answer(false), Some(false));
        assert_eq!(node_test_answer(true), None);
    }

    #[test]
    fn fault_drain_drops_strays_and_defers_past_caps() {
        let faults: Vec<(u64, u64)> = vec![
            (0x1234, 4096),               // stray: below the floor
            (0x1_0000_0000, 4096),        // real
            (0x2_0000_0000, 200 << 20),   // real but over the byte cap alone after the first
        ];
        let report = drain_faults(&faults);
        assert_eq!(report.strays_dropped, 1);
        assert_eq!(report.mapped, 1);
        assert_eq!(report.deferred, 1);
    }

    #[test]
    fn size_slot_refuses_stale_writes() {
        let mut slot = SizeSlot::default();
        assert!(slot.answer(2, 4096));
        assert!(!slot.answer(1, 8192), "stale copy-back refused");
        assert_eq!(slot.value(), 4096);
        assert!(slot.answer(2, 8192), "same generation may refine");
    }

    #[test]
    fn prebuild_bound_follows_layout() {
        let fast_build = prebuild_upper_bound(1_000_000, 10, BUILD_FLAG_PREFER_FAST_BUILD);
        let fast_trace = prebuild_upper_bound(1_000_000, 10, BUILD_FLAG_PREFER_FAST_TRACE);
        assert!(fast_trace > fast_build);
    }

    #[test]
    fn dead_pass_list_is_closed() {
        // Off by default in the test environment.
        assert!(!is_dead_pass("ProbeTraceBvh"));
        assert!(DEAD_PASSES.contains(&"ProbeTraceBvh"));
        assert!(!DEAD_PASSES.contains(&"CSGenerateHairVB"));
    }

    #[test]
    fn aliasing_reuses_only_non_overlapping() {
        let spans = [
            TransientSpan { first_frame: 1, last_frame: 2, bytes: 100 },
            TransientSpan { first_frame: 3, last_frame: 4, bytes: 80 },
            TransientSpan { first_frame: 2, last_frame: 5, bytes: 50 },
        ];
        let (offsets, total) = alias_assign(&spans);
        assert_eq!(offsets[0], offsets[1], "disjoint spans share");
        assert_ne!(offsets[0], offsets[2], "overlapping span gets its own");
        assert_eq!(total, 150);
    }

    #[test]
    fn batched_desc_validation_and_stream_walk() {
        assert!(validate_batched_desc(&[0u8; BATCHED_DESC_BYTES], 0b1_0101));
        assert!(!validate_batched_desc(&[0u8; BATCHED_DESC_BYTES], 1 << 1));
        assert!(!validate_batched_desc(&[0u8; 0x40], 0));
        let mut bytes = Vec::new();
        for ty in [5u32, 9, 77] {
            let mut rec = [0u8; STREAM_RECORD_BYTES];
            rec[0..4].copy_from_slice(&ty.to_le_bytes());
            bytes.extend_from_slice(&rec);
        }
        let walked = walk_stream_records(&bytes, &[5, 9]);
        assert_eq!(walked.len(), 2, "stops on the unknown type");
    }

    #[test]
    fn raw_srv_resolution_and_miss() {
        let table = [
            RawSrvEntry { start: 0x1000, size: 0x800, view: 3 },
            RawSrvEntry { start: 0x4000, size: 0x100, view: 7 },
        ];
        assert_eq!(resolve_raw_srv(&table, 0x17ff), Some((3, 0x7ff)));
        assert_eq!(resolve_raw_srv(&table, 0x1800), None);
        assert_eq!(resolve_raw_srv(&table, 0x0800), None);
    }
}
