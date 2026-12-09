//! D3D12.X on host D3D12.
//!
//! D3D12.X records commands from code inlined into the title, which writes
//! packets into the command list while its put pointer is below a limit and
//! calls the list's method otherwise. Our lists keep the limits at zero, so
//! every command arrives here as a call, to be run on host D3D12. The
//! title's GPU addresses are CPU addresses (console memory is unified).
//!
//! [`device`] is the device object titles create, [`dxgi`] its adapter side,
//! [`resource`] heaps and resources, [`fence`] fences, [`queue`] command
//! queues, [`list`] command allocators and lists, [`descriptor`]
//! descriptor heaps, [`root`] root signatures, [`query`] query heaps,
//! [`signature`] command signatures, [`pipeline`] pipeline states,
//! [`frame`] frame pacing, [`object`] what all console graphics objects
//! share, [`console`] which console model the title sees. Planned:
//! `present` (swap chain).

// The Windows global allocator lives in copystat: its Counting allocator
// is compiled into every Windows build and forwards to this same backend
// when the feature is enabled (it only counts in diagnostics builds).
// This one serves the other platforms, where copystat is not compiled.
#[cfg(all(feature = "mimalloc", not(windows)))]
#[global_allocator]
static HEAP: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(windows)]
mod ambient;
#[cfg(windows)]
mod copyback;
#[cfg(windows)]
mod lightprobe;
#[cfg(windows)]
mod texlate;
#[cfg(windows)]
mod texstore;
#[cfg(windows)]
// Diagnostics tooling compiled into normal builds for the panel's
// handful of reads (copystat::peek, replay::record::unrecorded); the
// rest of the module is intentionally unused without the feature, and
// clippy's -D warnings would otherwise fail the build on it.
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
mod capture;
/// Calls to our objects counted by kind and slot (`VICTORY_SLOT_CENSUS=1`).
mod census;
#[cfg(windows)]
mod compose;
pub mod console;
#[cfg(windows)]
// Same as `capture` above: only copystat::peek (and its C enum) is read
// by the panel in a normal build.
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
mod copystat;
#[cfg(all(windows, feature = "diagnostics"))]
mod faultbook;
#[cfg(windows)]
mod cores;
pub mod descriptor;
pub mod device;
#[cfg(windows)]
mod draw;
pub mod dxgi;
#[cfg(windows)]
pub mod external;
pub mod fence;
pub mod frame;
#[cfg(windows)]
pub mod framegen;
#[cfg(windows)]
pub mod streamline;
pub mod hwrt;
pub mod menu;
#[cfg(windows)]
pub mod tail;
#[cfg(windows)]
pub use menu::{menu_items_json, menu_open, set_menu_open};
/// No menu off Windows: the title never sees one, so input is never
/// suppressed there.
#[cfg(not(windows))]
pub fn menu_open() -> bool {
    false
}
#[cfg(not(windows))]
pub fn set_menu_open(_open: bool) {}
#[cfg(all(windows, feature = "diagnostics"))]
mod book;
#[cfg(windows)]
mod host;
#[cfg(windows)]
mod indirect;
#[cfg(windows)]
mod inplace;
#[cfg(windows)]
mod port;
#[cfg(windows)]
mod port_cbv;
#[cfg(windows)]
mod heap_twin;
#[cfg(windows)]
pub mod port_descriptors;
#[cfg(windows)]
mod port_journal;
#[cfg(windows)]
mod land;
#[cfg(all(test, windows))]
mod loadprobe;
pub mod list;
pub mod object;
pub mod pipeline;
#[cfg(windows)]
mod picked;
#[cfg(windows)]
mod pool;
#[cfg(all(windows, feature = "diagnostics"))]
mod popwatch;
#[cfg(windows)]
mod primitive;
pub mod query;
pub mod queue;
#[cfg(windows)]
// Same as `capture` above: only replay::record::unrecorded is read by
// the panel in a normal build.
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
pub mod replay;
#[cfg(windows)]
mod residency;
pub mod resource;
pub mod root;
#[cfg(windows)]
mod safecopy;
#[cfg(windows)]
mod sampler;
#[cfg(windows)]
pub mod shader_cache;

/// What `victory shaders` made of one shader that translates.
#[derive(Debug, PartialEq, Eq)]
pub enum Precompiled {
    /// Its entry was in the cache already.
    Cached,
    /// Translated now and written to the cache.
    Translated,
    /// Translated, but not on disk: why (a run would translate it again).
    NotCached(String),
}

#[cfg(windows)]
mod memory;
#[cfg(windows)]
mod shadow;
#[cfg(windows)]
pub(crate) mod submission;
#[cfg(windows)]
mod tiles;
pub mod signature;
mod switch;
#[cfg(all(windows, feature = "diagnostics"))]
mod ab;
#[cfg(windows)]
mod tdr;
#[cfg(windows)]
mod texture;
/// Texture and VRAM policies for the resource, pool, texture, tiles and
/// residency paths (switches, rescaled thresholds, pure decisions).
/// Consulted from those paths; the rest is the policy surface they read.
#[allow(dead_code)]
mod texabsorb;
pub mod timeline;
#[cfg(windows)]
pub mod titlewrite;
#[cfg(windows)]
mod upload;
#[cfg(windows)]
mod guard82;
#[cfg(windows)]
mod watch;
#[cfg(windows)]
mod gpuro;
#[cfg(windows)]
mod texback;

#[cfg(windows)]
pub use host::on_failure;

/// The process is ending in an orderly way (the title exits, or its window
/// was closed): the pictures the capture thread still has in its line
/// (`VICTORY_CAPTURE`) are written before this returns, or three seconds
/// have passed, which is logged. Does nothing without diagnostics.
#[cfg(windows)]
pub fn finish_captures() {
    #[cfg(feature = "diagnostics")]
    capture::finish();
}

/// Whether `switch` is on now, if it is one of those `VICTORY_AB` turns on and
/// off while the title runs (`ab`).
#[cfg(all(windows, feature = "diagnostics"))]
pub fn switched(switch: &str) -> Option<bool> {
    ab::pick(switch)
}

/// What the frame is at (`copystat::phase`), for the sampling profiler.
#[cfg(all(windows, feature = "diagnostics"))]
pub fn frame_phase() -> u32 {
    copystat::phase()
}

/// Frames the title has begun (its frame waits that ended), for logs.
pub fn frames_begun() -> u64 {
    frame::current()
}
#[cfg(windows)]
pub use inplace::{title_memory_freeing, title_memory_section, title_memory_section_gone, title_memory_view};

/// The title reserved or committed `[at, at + size)` asking for `protect`
/// (its own, console bits and all; `crate::gpuro`): with
/// `VICTORY_GPURO_SPLIT=1`, memory the GPU only reads is cut from the
/// shaders' declared writes. Nothing without the switch.
#[cfg(windows)]
pub fn title_memory_protection(at: usize, size: usize, protect: u32) {
    gpuro::noted(at, size, protect);
}
#[cfg(windows)]
pub use watch::{
    kernel_writing, title_memory_allocated, title_memory_freed, title_memory_placeholder, title_memory_reading,
    title_memory_remapped, title_memory_remapping, title_memory_splitting, title_memory_unmapping,
    title_memory_written, writing as kernel_will_write,
};

/// Bytes `[at, at + len)` have landed in title memory by a completed
/// DirectStorage write (Brief 46 texlate split): stamps only, makes
/// nothing due. See `descriptor::host::landed`.
#[cfg(windows)]
pub fn texture_bytes_landed(at: usize, len: usize) {
    descriptor::host::landed(at, len);
}

/// Tests that drive process-global state other tests share take turns on
/// this lock: the shadow tests move the shared `EXACT`/`LOOSE` tables and
/// their tick, and the timeline report test records through the shared
/// recorder, so a parallel test cannot move that state under one that is
/// mid-assertion. A poisoned lock only means a holder already failed; the
/// next test still needs its turn.
#[cfg(test)]
#[allow(dead_code)]
pub(crate) mod test_serial {
    use std::sync::{Mutex, MutexGuard};

    static SERIAL: Mutex<()> = Mutex::new(());

    pub(crate) fn turn() -> MutexGuard<'static, ()> {
        SERIAL.lock().unwrap_or_else(|e| e.into_inner())
    }
}
