//! Texture and VRAM policies for the resource, pool, texture, tiles and
//! residency paths: switch reads, rescaled thresholds and the pure
//! decisions those paths consult. Every value is read once. Switches that
//! trade picture quality are off unless set; switches marked evaluation
//! are off unless set; correctness policies are on unless set to `0`.

use std::sync::OnceLock;

fn env_on(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| v != "0")
}

fn env_on_unless_zero(name: &str) -> bool {
    std::env::var_os(name).is_none_or(|v| v != "0")
}

fn env_u64(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

macro_rules! flag {
    ($name:ident, $env:literal) => {
        pub(crate) fn $name() -> bool {
            static ON: OnceLock<bool> = OnceLock::new();
            *ON.get_or_init(|| env_on($env))
        }
    };
    ($name:ident, $env:literal, default_on) => {
        pub(crate) fn $name() -> bool {
            static ON: OnceLock<bool> = OnceLock::new();
            *ON.get_or_init(|| env_on_unless_zero($env))
        }
    };
}

macro_rules! value {
    ($name:ident, $env:literal, $default:expr) => {
        pub(crate) fn $name() -> u64 {
            static V: OnceLock<u64> = OnceLock::new();
            *V.get_or_init(|| env_u64($env, $default))
        }
    };
}

// --- Correctness policies (on unless switched off) -------------------------

// Bytes in the emulated mesh draw output slot. At 8 MiB, mesh groups
// past the slot were silently dropped (the slot holds a few hundred
// groups; the title asks for over a thousand), so models vanished. The
// slot is 32 MiB unless `VICTORY_MESH_SLOT_MB` says otherwise.
value!(mesh_slot_mb, "VICTORY_MESH_SLOT_MB", 32);
pub(crate) fn mesh_slot_bytes() -> u64 {
    mesh_slot_mb().max(1) << 20
}

// Frames within which a partially mapped texture that read as zeros is
// re-looked, so phone, skin and face textures do not stick corrupted or
// missing (`VICTORY_ZERO_RELOOK_FRAMES`, 0 turns the re-look off).
value!(zero_relook_frames, "VICTORY_ZERO_RELOOK_FRAMES", 2);
pub(crate) fn zero_relook_due(frames_since_map: u64) -> bool {
    let n = zero_relook_frames();
    n > 0 && frames_since_map <= n
}

// A slot is never made from a texture copy whose first upload has not
// run, and a slot may show a substitute only for a bounded time
// (`VICTORY_TEXTURE_SUBSTITUTE_MS`).
flag!(texture_safe_show, "VICTORY_TEXTURE_SAFE_SHOW", default_on);
value!(texture_substitute_ms, "VICTORY_TEXTURE_SUBSTITUTE_MS", 250);

// Present-level fallback for partially paged placed textures: the first
// level whose bytes were all present is the level shown from.
// `VICTORY_FILLED_LEVELS=0` turns the fallback off.
flag!(filled_levels, "VICTORY_FILLED_LEVELS", default_on);

/// The level a partially paged texture is shown from: the first level
/// whose bytes were all present, or `None` when no level is whole (the
/// neutral stand-in's case, a different policy).
pub(crate) fn shown_from_level(levels_present: &[bool]) -> Option<usize> {
    if !filled_levels() {
        return None;
    }
    levels_present.iter().position(|&present| present)
}

/// Frames between re-reads of a texture shown from a coarser level than
/// its finest, until more levels arrive.
pub(crate) const FILLED_RECHECK_FRAMES: u64 = 8;
pub(crate) fn filled_recheck_due(frames_since_read: u64) -> bool {
    filled_levels() && frames_since_read >= FILLED_RECHECK_FRAMES
}

/// Bake draws sampling a missing texture take their source from the full
/// bake set (`VICTORY_BAKE_SOURCES=full`; any other value, or `0`, off).
pub(crate) fn bake_sources_full() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_BAKE_SOURCES").is_ok_and(|v| v == "full"))
}

// --- Aliasing, views and slots ---------------------------------------------

// Textures seen in two formats are kept once: views in a cast-compatible
// format share the one texture instead of copying it per format.
flag!(alias_cast, "VICTORY_ALIAS_CAST");

// A texture slot read through a table takes the texture queue's lock
// only when the texture is actually queued.
flag!(tabled_bits, "VICTORY_TABLED_BITS");

/// Host slots reserved for translated dynamic descriptors on a host
/// whose view heap is capped: the dynamic count plus half again
/// (393,216 at the standing dynamic count), instead of the dynamic count
/// alone, which dropped draws during streaming.
pub(crate) const CAPPED_DYNAMIC_RESERVE: u32 = 393_216;
pub(crate) fn capped_dynamic_reserve(dynamic: u32) -> u32 {
    dynamic.saturating_add(dynamic / 2)
}

// A slot of the title's tables that now holds a buffer's or CBV's view
// leaves the texture queue on a full card instead of being held back as
// a texture without room.
flag!(noroom_non_textures, "VICTORY_NOROOM_NON_TEXTURES");

// A texture picked by index whose memory has no write watch is not
// re-looked every frame once a look finds it unchanged; it moves to the
// later look cadence (12, 40, 120, 400 frames).
flag!(vram_tex_no_fp, "VICTORY_VRAM_TEX_NO_FP");
pub(crate) fn no_fp_look_cadence(unchanged_looks: u64) -> u64 {
    match unchanged_looks {
        0 => 1,
        1 => 12,
        2 => 40,
        3 => 120,
        _ => 400,
    }
}

// Shared-address textures are re-checked every 120 frames instead of
// being dropped after five looks.
flag!(recheck_shared, "VICTORY_RECHECK_SHARED");
pub(crate) const RECHECK_SHARED_FRAMES: u64 = 120;

// --- Eviction, trimming and residency ---------------------------------------

// Host slots and textures only shown by slots a draw recreates are
// evicted, excluding recently table-shown textures; the look runs aside
// off the submitting thread.
flag!(slot_evict, "VICTORY_SLOT_EVICT");
flag!(slot_evict_aside, "VICTORY_SLOT_EVICT_ASIDE", default_on);

// Idle time after which idle pooled command lists are destroyed with
// their allocators, oldest first; UAV spares recycle on the same trim.
flag!(allocator_trim, "VICTORY_ALLOCATOR_TRIM");
value!(allocator_trim_idle_ms, "VICTORY_ALLOCATOR_TRIM_MS", 5_000);

// Submitted command lists release their host list until the next reset.
flag!(lazy_lists, "VICTORY_LAZY_LISTS");

// Full-res overflow textures park in system RAM instead of being
// mip-downgraded or going black when VRAM fills; when the park cap is
// hit, further parks defer instead of storming resource creation.
flag!(tex_park, "VICTORY_TEX_PARK");
pub(crate) fn tex_park_deferred(parked_bytes: u64, cap_bytes: u64) -> bool {
    tex_park() && parked_bytes >= cap_bytes
}

// Texture slots waiting this many frames without mapped memory are
// trimmed so fresh streaming does not stall behind dead slots.
value!(texture_queue_age_frames, "VICTORY_TEXTURE_QUEUE_AGE", 1_800);
pub(crate) fn queue_age_trim_due(waited_frames: u64) -> bool {
    waited_frames >= texture_queue_age_frames()
}

// Pressure uploads are admitted only against contiguous free pool room,
// so fragmentation cannot allocate past the card budget.
flag!(pressure_contiguous, "VICTORY_PRESSURE_CONTIGUOUS", default_on);
pub(crate) fn pressure_budget_ok(contiguous_room: u64, wanted: u64, budget: u64, used: u64) -> bool {
    if !pressure_contiguous() {
        return used.saturating_add(wanted) <= budget;
    }
    contiguous_room >= wanted && used.saturating_add(wanted) <= budget
}

// The remap queue bound: texture-history events are queued 8x deeper
// than the old 32,768 before any are lost.
value!(remap_limit, "VICTORY_REMAP_LIMIT", 262_144);

// Duplicate RAM pages of settled VRAM-resident BC textures are
// discarded after 576 stable frames.
flag!(vram_discard_textures, "VICTORY_VRAM_DISCARD_TEXTURES");
pub(crate) const DISCARD_STABLE_FRAMES: u64 = 576;
pub(crate) fn discard_due(stable_frames: u64) -> bool {
    vram_discard_textures() && stable_frames >= DISCARD_STABLE_FRAMES
}

/// The title is told its own memory use, not the whole process's
/// (`VICTORY_XMEM_USED=title`), and the streaming pool is bounded
/// separately.
pub(crate) fn xmem_used_title() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_XMEM_USED").is_ok_and(|v| v == "title"))
}
value!(stream_pool_mb, "VICTORY_STREAM_POOL_MB", 0);

// Title-only memory accounting from the working-set statistics.
flag!(title_memory_real, "VICTORY_TITLE_MEMORY_REAL");

/// A waiting texture slot shows a tiny detiled copy of its own smallest
/// level (at most 16 texels, its own colours) instead of the grey neutral
/// stand-in. Mode 2 is the detiled form.
pub(crate) fn no_neutral_detiled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("VICTORY_NO_NEUTRAL").is_ok_and(|v| v == "2"))
}

// Memory is resident at creation, removing create-time stalls.
flag!(resident_at_create, "VICTORY_RESIDENT_AT_CREATE");

// Unheld standard tiles are returned via retire under reserved mip
// streaming, and the reclaim may reach every held level.
flag!(levels_reclaim, "VICTORY_LEVELS_RECLAIM");
flag!(levels_all, "VICTORY_LEVELS_ALL");

// A rewritten texture slot keeps showing its old copy until the new
// upload lands. The first-viewed-level half of streamed reads is the
// standing levels-on-demand path; this is the swap half it lacks.
flag!(texture_swap_keep_old, "VICTORY_TEXTURE_SWAP");

// Snapshot buffers kept for reuse are capped (512 MiB by default
// instead of a hardcoded 2 GiB pool; 0 disables reuse), and the pool
// trims under RAM pressure along with the idle command-list pool.
value!(snapshot_pool_mib, "VICTORY_SNAPSHOT_POOL_MIB", 512);
flag!(list_pool_pressure_trim, "VICTORY_LIST_POOL_MOST");

// The decoded-stream cache grows only while RAM is actually available,
// never by commit or pagefile alone.
flag!(decoded_cache_ram_gated, "VICTORY_DECODED_CACHE_RAM_GATED", default_on);
pub(crate) fn decoded_cache_may_grow(free_ram: u64, wanted: u64) -> bool {
    !decoded_cache_ram_gated() || free_ram > wanted.saturating_mul(2)
}

// Exact pool trimming under OS commit pressure; allocations retry after
// trimming pools instead of failing out-of-memory.
flag!(exact_trim, "VICTORY_EXACT_TRIM");

// A pager caps the process working set (`VICTORY_WS_CAP_MB`, 0 = no
// cap). The cap is sized against the 16 GiB private budget, not a
// small-RAM fit target.
value!(ws_cap_mb, "VICTORY_WS_CAP_MB", 0);

// Percentage texture-retention cap with throttled texture sweeps,
// rescaled for a 16 GB card.
value!(texture_keep_percent, "VICTORY_TEXTURE_KEEP_PERCENT", 70);
pub(crate) fn keep_over_cap(kept: u64, total: u64) -> bool {
    total > 0 && kept.saturating_mul(100) > total.saturating_mul(texture_keep_percent())
}

// Sparse texture blocks are emptied by remaking their textures in
// fuller blocks; the emptied blocks are given back. Spare blocks and
// the per-block cap bound the work.
flag!(pool_drain, "VICTORY_POOL_DRAIN");
flag!(pool_compact, "VICTORY_POOL_COMPACT");
value!(pool_spare_blocks, "VICTORY_POOL_SPARE_BLOCKS", 4);
value!(pool_max_kb, "VICTORY_POOL_MAX_KB", 0);

// Small textures are segregated into dedicated blocks so they stop
// punching holes in the large blocks.
flag!(pool_small_apart, "VICTORY_POOL_SMALL_APART");

// On over-budget drift, plain textures take a lower D3D12 residency
// priority than per-frame render targets and buffers, so Windows
// evicts textures to system RAM first.
flag!(residency_priority, "VICTORY_RESIDENCY_PRIORITY");

// The local VRAM segment is reserved with DXGI at device creation and
// every sweep, skipping changes under 64 MiB.
flag!(vram_reserve, "VICTORY_VRAM_RESERVE");
pub(crate) const VRAM_RESERVE_STEP: u64 = 64 << 20;

// Idle card-memory windows are released while they sit idle.
flag!(card_windows_idle, "VICTORY_CARD_WINDOWS_IDLE");

// Unasked pre-made graphics pipelines are dropped once the pipeline
// library holds them, and loaded back from the library on ask.
flag!(pipeline_release_unasked, "VICTORY_PIPELINE_RELEASE_UNASKED");

// The idle-texture-copy release fires on card pressure (70% of budget
// by default), not host-RAM pressure alone, so an always-RAM-short
// machine does not churn copies that sit on the card.
value!(pressure_card_percent, "VICTORY_PRESSURE_CARD_PERCENT", 70);
pub(crate) fn idle_release_due(card_used: u64, card_budget: u64) -> bool {
    card_budget > 0 && card_used.saturating_mul(100) >= card_budget.saturating_mul(pressure_card_percent())
}

// The idle-resources let-go walk is paged over the texture table
// instead of walking it whole on the sweep.
flag!(idle_walk_paged, "VICTORY_IDLE_WALK_PAGED");
value!(idle_walk_page, "VICTORY_IDLE_WALK_PAGE", 4_096);

// --- Whiteout and room accounting (thresholds rescaled to 16 GB) -----------

// Targets-reserve release: render-target room is released after this
// long above the reserve line. The source thresholds were tuned for
// 8 GiB cards; on a 16 GB card the reserve doubles.
value!(targets_reserve_mb, "VICTORY_TARGETS_RESERVE_MB", 1_536);
value!(targets_reserve_ms, "VICTORY_TARGETS_RESERVE_MS", 8_000);

// Only at-least-half-full and empty blocks count as queue room.
flag!(usable_room_only, "VICTORY_USABLE_ROOM_ONLY", default_on);
pub(crate) fn block_counts_as_room(block_used: u64, block_size: u64) -> bool {
    if !usable_room_only() {
        return block_size > 0;
    }
    block_used == 0 || block_used.saturating_mul(2) >= block_size
}

// First-upload allowance and the frame-time-scaled prefetch cap.
value!(first_upload_mb, "VICTORY_FIRST_UPLOAD_MB", 256);
value!(prefetch_cap_mb, "VICTORY_PREFETCH_CAP_MB", 512);

// Sampled-marked textures are evicted with the slot eviction pass.
flag!(sampled_evict, "VICTORY_SAMPLED_EVICT");

// How much intra-block free space counts as room for new textures,
// rescaled for a 16 GB card (the small-card value was 192 MB).
value!(block_room_mb, "VICTORY_BLOCK_ROOM_MB", 768);
pub(crate) fn counted_block_room(free_in_blocks: u64) -> u64 {
    free_in_blocks.min(block_room_mb() << 20)
}

// Texture streaming's VRAM footprint is bounded.
flag!(stream_bound, "VICTORY_STREAM_BOUND");
value!(stream_bound_mb, "VICTORY_STREAM_BOUND_MB", 2_048);

// Small buffers and UAVs (at most 256 KiB) pack into shared 4 MiB
// heaps instead of one committed resource each.
flag!(card_pool_packing, "VICTORY_CARD_POOL");
pub(crate) const CARD_POOL_MAX_ITEM: u64 = 256 << 10;
pub(crate) const CARD_POOL_HEAP: u64 = 4 << 20;
pub(crate) fn card_pool_packs(size: u64) -> bool {
    card_pool_packing() && size <= CARD_POOL_MAX_ITEM
}

// During a hold-burst window after a present gap, the texture-streaming
// pass span is capped so it stops stalling the recording thread.
value!(burst_span_ms, "VICTORY_BURST_SPAN_MS", 40);
value!(burst_gap_ms, "VICTORY_BURST_GAP_MS", 120);
value!(burst_window_ms, "VICTORY_BURST_WINDOW_MS", 500);
pub(crate) fn burst_span_cap(present_gap_ms: u64, since_gap_ms: u64) -> Option<u64> {
    if present_gap_ms >= burst_gap_ms() && since_gap_ms <= burst_window_ms() {
        Some(burst_span_ms())
    } else {
        None
    }
}

// Stutter pacing: large-queue recovery may use more bytes within
// budget while a burst cap holds.
flag!(stutter_pacing, "VICTORY_STUTTER_PACING");

// --- Preparation, pools and staging -----------------------------------------

// Guest memory the title does not touch is handed back to Windows when
// free RAM falls below the line, suppressed while pipelines compile.
flag!(guest_trim, "VICTORY_TRIM");
value!(trim_free_below_mb, "VICTORY_TRIM_MB", 1_200);
pub(crate) fn guest_trim_due(free_ram_mb: u64, compiling: bool) -> bool {
    guest_trim() && !compiling && free_ram_mb < trim_free_below_mb()
}

// Preparation workers start in slices gated on free RAM (at least a
// fifth, and at least 4 GB) and 8 GB of commit, below-normal priority.
flag!(prepare_ram_gated, "VICTORY_PREPARE_RAM_GATED", default_on);
pub(crate) fn prepare_worker_may_start(free_ram: u64, total_ram: u64, free_commit: u64) -> bool {
    if !prepare_ram_gated() {
        return true;
    }
    free_ram >= (total_ram / 5).max(4 << 30) && free_commit >= (8 << 30)
}

// One RAM/commit gate for every driver pipeline compile; a worker
// stops and in-flight work replays singly if memory runs short.
flag!(pipeline_prep_gate, "VICTORY_PIPELINE_PREP_GATE");

// Physical pages are file-backed where a directory is configured, so
// mapped-but-not-resident title pages stop eating the system commit
// limit the driver compiler checks.
flag!(file_backed_pages, "VICTORY_FILE_BACKED_PAGES");

// Small committed buffers are shrunk slightly and command-list buffers
// reused instead of allocated per frame, where a card counts a small
// committed buffer at several times its size.
flag!(clamp_pool, "VICTORY_CLAMP_POOL");
flag!(card_copy_trim, "VICTORY_CARD_COPY_TRIM");

// A Tier-2 tiled pool (2 MiB tiles) for texture residency, so unheld
// mip levels do not pin whole committed textures.
flag!(tiled_pool, "VICTORY_TILED_POOL");
pub(crate) const TILED_POOL_TILE: u64 = 2 << 20;

// Per-frame buffer pooling: card and upload buffers are pooled instead
// of made fresh every frame, each new page faulted in by the preparing
// thread.
flag!(frame_buffer_pool, "VICTORY_FRAME_BUFFER_POOL");

// Small UAV buffers share heaps instead of each costing a full card
// page however small the buffer.
flag!(small_uav_shared_heaps, "VICTORY_SMALL_UAV_HEAPS");

// ReBAR slab coalescing: adjacent cold slabs coalesce so large
// read windows can promote under full VRAM; unplaceable sizes are
// gated by slab and pool fit.
flag!(rebar_coalesce, "VICTORY_REBAR_COALESCE");

// Sampler-feedback recording is decimated to every Nth frame (8 by
// default when the switch is set), slowing mip-level learning in
// exchange for the per-frame recording cost.
value!(slot_feedback_every, "VICTORY_SLOT_FEEDBACK_EVERY", 0);
pub(crate) fn feedback_frame(frame: u64) -> bool {
    let n = slot_feedback_every();
    n <= 1 || frame.is_multiple_of(n)
}

// The texture queue is indexed by the frame the data is due, not by
// arrival order.
flag!(due_index, "VICTORY_DUE_INDEX");
pub(crate) fn due_before(a_due: u64, a_arrival: u64, b_due: u64, b_arrival: u64) -> bool {
    (a_due, a_arrival) < (b_due, b_arrival)
}

// --- Visual-cost policies (off unless set; never defaults) ------------------

// Top texture mips are dropped so more textures fit the same VRAM
// bytes. This costs sharpness: off unless set.
value!(texture_drop_mips, "VICTORY_TEXTURE_DROP_MIPS", 0);

// NaN texels are scrubbed from uploaded textures. Off unless set.
flag!(nan_scrub, "VICTORY_NAN_SCRUB");

// Smooth active global texture scaling: the texture cap is re-judged
// every second from card fill and held-back textures and moved in half
// steps. This trades texture sharpness for card room: off unless set,
// and judged on refusal counts at equal sharpness, never on frame rate.
flag!(sagts, "VICTORY_SAGTS");
value!(sagts_target_percent, "VICTORY_SAGTS_TARGET", 90);
value!(sagts_misses, "VICTORY_SAGTS_MISSES", 0);
pub(crate) fn sagts_step(current_tiles: u64, card_percent: u64, refusals: u64) -> u64 {
    if !sagts() {
        return current_tiles;
    }
    if card_percent > sagts_target_percent() || refusals > sagts_misses() {
        (current_tiles / 2).max(1)
    } else {
        current_tiles.saturating_mul(2).min(256)
    }
}

// --- GPU detiling -------------------------------------------------------------

// Texture detiling runs as compute on the GPU, with a dynamic ring
// trim and a lazy pooled CPU staging fallback.
flag!(gpu_detile, "VICTORY_GPU_DETILE");
flag!(gpu_detile_trim, "VICTORY_GPU_DETILE_TRIM");

// A full texture catch-up sweep runs when the backlog passes 256
// slots, instead of only the per-frame budget.
flag!(texture_catchup_full, "VICTORY_TEXTURE_CATCHUP_FULL");
pub(crate) const CATCHUP_FULL_SLOTS: u64 = 256;
pub(crate) fn catchup_full_due(backlog: u64) -> bool {
    texture_catchup_full() && backlog >= CATCHUP_FULL_SLOTS
}

// Live title-memory windows are reused instead of remapped.
flag!(window_within, "VICTORY_WINDOW_WITHIN");

// Idle textures a slot still shows are let go while the card is full
// or the texture queue is refused for room, after the idle interval.
flag!(idle_evict_card, "VICTORY_IDLE_EVICT_CARD");
value!(idle_evict_s, "VICTORY_IDLE_EVICT_S", 30);

// Transient render targets are aliased on shared physical pages, and a
// depth texture's colour twin is made at the first twin question so
// syncs are never skipped.
flag!(alias_rt, "VICTORY_ALIAS_RT");
flag!(alias_rt_eager_twin, "VICTORY_ALIAS_RT_EAGER_TWIN", default_on);
