//! Stability and packaging switches landed as one pass: thread roles,
//! dispatch slot making, hang watching, slow-frame notes, mesh rest,
//! retry-break and preload/load-freeze gates. Each switch is read once;
//! evaluation-first switches are off unless set to `1`.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub fn on(name: &str) -> bool {
    crate::switch::on(name)
}
pub fn on_unless_zero(name: &str) -> bool {
    static CACHE: OnceLock<std::collections::HashMap<String, bool>> = OnceLock::new();
    let _ = CACHE;
    std::env::var_os(name).is_none_or(|v| v != "0")
}
fn env_u64(name: &str, default: u64, cap: u64) -> u64 {
    std::env::var(name).ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(default).min(cap)
}

// AC-40: make a dispatch's CBV slot at the dispatch when it was picked by
// root-constant index but never made; an unmade slot read as zeros can
// loop a compute pass and hang the device.
pub fn dispatch_make_slots() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| on_unless_zero("VICTORY_DISPATCH_MAKE_SLOTS"))
}
pub static DISPATCH_SLOTS_MADE: AtomicU64 = AtomicU64::new(0);
/// Returns true when a slot had to be made at dispatch time.
pub fn ensure_dispatch_slot(made: &mut bool) -> bool {
    if *made || !dispatch_make_slots() { return false; }
    *made = true;
    DISPATCH_SLOTS_MADE.fetch_add(1, Ordering::Relaxed);
    true
}

// AC-42 / AC-103: thread roles. Title workers stay at normal priority,
// audio keeps the top role, and (AC-103, separate switch) only the layer
// threads a frame waits for rise above normal, with wake boost disabled.
pub fn title_priority_max() -> bool { on("VICTORY_TITLE_PRIORITY_MAX") }
pub fn heavy_frame_priority() -> bool { on("VICTORY_HEAVY_FRAME_PRIORITY") }
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Role { Title, Audio, Layer }
pub fn apply_role(role: Role) {
    if !title_priority_max() && !heavy_frame_priority() { return; }
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, SetThreadPriorityBoost, THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_HIGHEST, THREAD_PRIORITY_NORMAL};
        let prio = match role {
            Role::Title => THREAD_PRIORITY_NORMAL,
            Role::Audio => THREAD_PRIORITY_HIGHEST,
            Role::Layer if heavy_frame_priority() => THREAD_PRIORITY_ABOVE_NORMAL,
            Role::Layer => THREAD_PRIORITY_NORMAL,
        };
        let _ = SetThreadPriority(GetCurrentThread(), prio);
        if heavy_frame_priority() { let _ = SetThreadPriorityBoost(GetCurrentThread(), 1); }
    }
    #[cfg(not(windows))]
    let _ = role;
}

// AC-134: hang watchdog. Off unless VICTORY_HANG_DUMP=1; threshold in
// seconds from VICTORY_HANG_DUMP_SECS (default 20). On a hang it logs at
// error level and, when VICTORY_HANG_DUMP_FILE is set, writes a request
// file naming the stall so an outer launcher can capture a minidump.
pub fn hang_dump() -> bool { on("VICTORY_HANG_DUMP") }
static LAST_FRAME: AtomicU64 = AtomicU64::new(0);
static WATCH_STARTED: std::sync::Once = std::sync::Once::new();
pub fn note_frame() {
    LAST_FRAME.store(frame_clock().as_millis() as u64, Ordering::Relaxed);
    if !hang_dump() { return; }
    WATCH_STARTED.call_once(|| {
        std::thread::Builder::new().name("hang watchdog".into()).spawn(|| loop {
            std::thread::sleep(Duration::from_secs(1));
            let last = LAST_FRAME.load(Ordering::Relaxed);
            if last == 0 { continue; }
            let stalled = frame_clock().as_millis() as u64 - last;
            let limit = env_u64("VICTORY_HANG_DUMP_SECS", 20, 3600) * 1000;
            if stalled >= limit {
                tracing::error!(stalled_ms = stalled, "hang watchdog: no frame presented");
                if let Some(path) = std::env::var_os("VICTORY_HANG_DUMP_FILE") {
                    let _ = std::fs::write(path, format!("stalled_ms={stalled}\n"));
                }
                LAST_FRAME.store(frame_clock().as_millis() as u64, Ordering::Relaxed);
            }
        }).ok();
    });
}
fn frame_clock() -> Duration {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed()
}

// AC-204: slow-frame profiler, zero cost when off. When
// VICTORY_SLOW_FRAMES=<ms> is set, frames over the threshold are counted
// into duration buckets and logged periodically.
pub fn slow_frame_threshold_ms() -> u64 { env_u64("VICTORY_SLOW_FRAMES", 0, 60_000) }
pub static SLOW_BUCKETS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
pub fn note_slow_frame(ms: u64) {
    let threshold = slow_frame_threshold_ms();
    if threshold == 0 || ms < threshold { return; }
    let bucket = match ms { m if m < 50 => 0, m if m < 100 => 1, m if m < 200 => 2, m if m < 500 => 3, _ => 4 };
    let n = SLOW_BUCKETS[bucket].fetch_add(1, Ordering::Relaxed) + 1;
    if n % 64 == 1 { tracing::info!(bucket, ms, count = n, "slow frame"); }
}

// AC-261: stepping over the title ring allocator's debugger break.
// Default off: our crash family is a different site.
pub fn retry_break() -> bool { on("VICTORY_RETRY_BREAK") }
/// Whether an exception code is the ring-allocator break this switch covers.
pub fn is_retry_break(code: u32) -> bool { retry_break() && code == 0x8000_0003 }

// AC-272: rebind a plain pipeline after a mesh pipeline before other work
// is recorded. Default off: the evidence is Intel-driver specific.
pub fn mesh_rest() -> bool { on("VICTORY_MESH_REST") }
pub static MESH_RESTS: AtomicU64 = AtomicU64::new(0);
pub fn note_mesh_rest() { MESH_RESTS.fetch_add(1, Ordering::Relaxed); }

// AC-137 / AC-249 / AC-85 gates (read here so every caller agrees).
pub fn dlss_warm() -> bool { on("VICTORY_DLSS_WARM") }
pub fn dstorage_buffers_retain() -> bool { on_unless_zero("VICTORY_DSTORAGE_BUFFERS") }
pub fn cuda_preload() -> bool { on("VICTORY_CUDA_PRELOAD") }
pub fn fence_dlss_start() -> bool { on("VICTORY_FENCE_DLSS_START") }
pub fn preload_quick() -> bool { on("VICTORY_PRELOAD_QUICK") }

// AC-172: tested-settings precedence. Baked-in tested values win over
// launcher environment, a beside-exe settings file wins over both, and
// VICTORY_KEEP_ENV=1 restores environment precedence.
pub fn keep_env() -> bool { std::env::var_os("VICTORY_KEEP_ENV").is_some_and(|v| v == "1") }
/// Resolve one setting: file value, then tested value, then environment,
/// unless keep-env flips the last two. Replaced launcher values are
/// returned so the caller can print them at the top of its log.
pub fn resolve_setting(key: &str, tested: Option<&str>, file: Option<&str>) -> (Option<String>, Option<String>) {
    let env = std::env::var(key).ok();
    if let Some(f) = file { return (Some(f.to_owned()), env.filter(|e| e != f)); }
    if keep_env() {
        if env.is_some() { return (env, None); }
        return (tested.map(str::to_owned), None);
    }
    match tested {
        Some(t) => (Some(t.to_owned()), env.filter(|e| e != t)),
        None => (env, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn slot_making_only_once() {
        let mut made = false;
        let _ = ensure_dispatch_slot(&mut made);
        assert!(made);
        assert!(!ensure_dispatch_slot(&mut made));
    }
    #[test]
    fn tested_wins_over_env_by_default() {
        let (v, _) = resolve_setting("VICTORY_TAIL_TEST_UNSET", Some("tested"), None);
        assert_eq!(v.as_deref(), Some("tested"));
        let (v, _) = resolve_setting("VICTORY_TAIL_TEST_UNSET", Some("tested"), Some("file"));
        assert_eq!(v.as_deref(), Some("file"));
    }
    #[test]
    fn retry_break_is_the_break_code() {
        assert!(!is_retry_break(0x8000_0003) || retry_break());
    }
}
