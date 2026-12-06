//! Switches and pure decisions for the render-correctness tail: wave
//! uniformity, wave-size forms, and loop trip counts. Every switch here
//! is part of the translation, so the shader cache keys on the ones a
//! translation reads through [`super::translation_fingerprint`]'s switch
//! list (the build collects every `VICTORY_*` name in this crate).

use std::sync::OnceLock;

fn on(name: &str) -> bool {
    static CACHE: OnceLock<std::collections::HashMap<&'static str, bool>> = OnceLock::new();
    let _ = CACHE;
    std::env::var_os(name).is_some_and(|v| v == "1")
}

fn on_unless_off(name: &str) -> bool {
    std::env::var_os(name).is_none_or(|v| v != "0")
}

/// `VICTORY_UNIFORM_BRANCH=1`: where a branch's condition is uniform
/// across the whole wave (every lane computes the same value), the
/// lowering may mark the branch uniform so the host takes it as one
/// jump for the group instead of per-lane divergence. Off by default:
/// the uniformity proof is the structuriser's, and a wrong proof
/// changes values, so it is evaluation-first.
pub fn uniform_branch() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| on("VICTORY_UNIFORM_BRANCH"))
}

/// `VICTORY_WAVE_VOTE_EXACT=1`: exact wave-vote analysis — a wave-wide
/// branch decision is checked against the scalar state, stores and
/// barriers inside the branch region before a vote form is used, for
/// vertex and pixel programs as well as compute, with helper lanes
/// accounted. Off by default (evaluation-first): it only changes which
/// programs are refused, never a value.
pub fn wave_vote_exact() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| on("VICTORY_WAVE_VOTE_EXACT"))
}

/// `VICTORY_SAFE_SINGLE_WAVE=1`: natural-loop uniformity analysis
/// replaces the acyclic single-wave shortcut for 64-lane compute
/// programs, so a program whose loops are uniform in the natural sense
/// still lowers to the exact 32-lane host form. Off by default
/// (evaluation-first, picture check).
pub fn safe_single_wave() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| on("VICTORY_SAFE_SINGLE_WAVE"))
}

/// `VICTORY_EXACT_WAVE32=1`: compute programs that keep 64-lane waves
/// after lowering may use their exact 32-lane forms on 32-lane hosts
/// instead of being refused. Off by default (evaluation-first).
pub fn exact_wave32() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| on("VICTORY_EXACT_WAVE32"))
}

/// `VICTORY_PAIRED_LANES=1`: the paired wave64 lowering on 32-lane
/// hosts, capped by [`paired_lanes_vgpr_cap`] so a capped program is
/// refused rather than spilled. Off by default (evaluation-first).
pub fn paired_lanes() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| on("VICTORY_PAIRED_LANES"))
}

/// The VGPR ceiling of [`paired_lanes`]: `VICTORY_PAIRED_LANES_VGPRS`
/// (decimal), 120 unless it says otherwise.
pub fn paired_lanes_vgpr_cap() -> u32 {
    static CAP: OnceLock<u32> = OnceLock::new();
    *CAP.get_or_init(|| {
        std::env::var("VICTORY_PAIRED_LANES_VGPRS")
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .filter(|&n| n > 0)
            .unwrap_or(120)
    })
}

/// Whether a paired-lanes lowering estimated at `vgprs` registers may
/// proceed under [`paired_lanes`].
pub fn paired_lanes_allows(vgprs: u32) -> bool {
    paired_lanes() && vgprs <= paired_lanes_vgpr_cap()
}

/// `VICTORY_WAVE64_VGPR_CAP=1`: early Wave64 folding is capped — a
/// compute program whose folded form is estimated past the host's
/// 255-VGPR limit is not folded, so it is not doubled into register
/// spills. Off by default (evaluation-first).
pub fn wave64_vgpr_cap() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| on("VICTORY_WAVE64_VGPR_CAP"))
}

/// Whether early Wave64 folding of a program estimated at `vgprs`
/// host registers may proceed: with the cap on, an estimate past 255
/// refuses the fold (the unfolded form still lowers).
pub fn wave64_fold_allows(vgprs: u32) -> bool {
    !wave64_vgpr_cap() || vgprs <= 255
}

/// `VICTORY_FIXED_TRIP_UNCAP=0` turns this off; on unless `0`: a loop
/// whose trip count is fixed by constants runs whole past the stage
/// iteration cap, unless it is nested in another loop or its trip
/// count is at least 65,536. The console runs such a loop to its own
/// condition; cutting it changes values (a table built by the loop
/// comes out half-made).
pub fn fixed_trip_uncap() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| on_unless_off("VICTORY_FIXED_TRIP_UNCAP"))
}

/// The iteration cap for a loop: `stage_cap` raised to the fixed trip
/// count when [`fixed_trip_uncap`] applies to it.
pub fn loop_cap(stage_cap: u32, fixed_trip: Option<u32>, nested: bool) -> u32 {
    if !fixed_trip_uncap() || nested {
        return stage_cap;
    }
    match fixed_trip {
        Some(trip) if trip < 65_536 => stage_cap.max(trip),
        _ => stage_cap,
    }
}

/// `VICTORY_EARLY_DEPTH_SAFE=1`: early depth-stencil is granted only
/// to pixel programs whose sole stores are the slot-feedback stores
/// (in this tree: programs that store nothing at all qualify, and a
/// program with any other store does not). Off by default: the broad
/// form stays as `VICTORY_EARLY_DEPTH` left it until the safe form is
/// measured (evaluation-first).
pub fn early_depth_safe() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| on("VICTORY_EARLY_DEPTH_SAFE"))
}
