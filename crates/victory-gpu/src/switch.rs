//! The `VICTORY_*` on/off switches (`VICTORY_D3D12_DEBUG=1` and its siblings).

use std::ffi::OsStr;

/// Whether a switch's value turns it on: it is set, and is not `0`.
///
/// A switch used to be on whenever its variable existed, so `VICTORY_D3D12_WARP=0` (typed to switch it off, or left
/// over from comparing two runs) still selected the software adapter. Any other value keeps the old meaning.
fn value_is_on(value: Option<&OsStr>) -> bool {
    value.is_some_and(|v| v != "0")
}

/// Whether the environment variable `name` switches something on.
pub(crate) fn on(name: &str) -> bool {
    value_is_on(std::env::var_os(name).as_deref())
}

/// A switch that is on unless its variable is `0`, read once; with
/// `VICTORY_AB` naming it (diagnostics builds, `crate::ab`), on and off while
/// the title runs.
#[cfg(windows)]
#[macro_export]
#[doc(hidden)]
macro_rules! toggled {
    ($name:literal) => {{
        #[cfg(feature = "diagnostics")]
        {
            static BIT: std::sync::OnceLock<Result<bool, u32>> = std::sync::OnceLock::new();
            match BIT.get_or_init(|| match $crate::ab::bit($name) {
                Some(bit) => Err(bit),
                None => Ok(std::env::var_os($name).is_none_or(|v| v != "0")),
            }) {
                Ok(on) => *on,
                Err(bit) => $crate::ab::on(*bit),
            }
        }
        #[cfg(not(feature = "diagnostics"))]
        {
            static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            *ON.get_or_init(|| std::env::var_os($name).is_none_or(|v| v != "0"))
        }
    }};
}

/// The lane that declares a switch nothing consults ([`UNCONSULTED`]).
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lane {
    /// Brief 81's submission lane (`submission.rs`).
    Submission,
    /// Brief 80's copy-back lane (`copyback.rs`).
    Copyback,
    /// Brief 82's journal and guard lane (`guard82.rs`).
    Guard,
    /// Brief 84's texture lane (`texabsorb.rs`).
    Texabsorb,
}

/// Switches the absorption lanes declare that nothing in this build
/// consults (Brief 122, the verified remainder of Briefs 80, 81, 82 and
/// 84): no call site reads the helper that reads them, directly or through
/// another helper, and no other source reads the variable. Setting one
/// changes nothing, so a play run that sets one is not testing it. Kept by
/// hand: a piece wired to a call site leaves this list in the same commit
/// (the test below holds every name to its lane's source).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) const UNCONSULTED: &[(&str, Lane)] = &[
    // Brief 81 (submission.rs)
    ("VICTORY_AVX512_KERNELS", Lane::Submission),
    ("VICTORY_BIND_FAST_HASH", Lane::Submission),
    ("VICTORY_BUFFERS_ONCE", Lane::Submission),
    ("VICTORY_DUAL_CCD", Lane::Submission),
    ("VICTORY_FENCE_NO_SETTLE", Lane::Submission),
    ("VICTORY_GPU_DESC_RELOC", Lane::Submission),
    ("VICTORY_HEAP_HOOKS", Lane::Submission),
    ("VICTORY_HEAP_PASS_LITE", Lane::Submission),
    ("VICTORY_HEAP_PRUNE_SLICE", Lane::Submission),
    ("VICTORY_HEAP_SYNC_DRAWS", Lane::Submission),
    ("VICTORY_LATE_FENCE", Lane::Submission),
    ("VICTORY_LAZY_COMPARE_MB", Lane::Submission),
    ("VICTORY_LAZY_NARROW", Lane::Submission),
    ("VICTORY_MERGE_REFRESH", Lane::Submission),
    ("VICTORY_OWN_NO_HEAPS", Lane::Submission),
    ("VICTORY_PREALLOCATED_LISTS", Lane::Submission),
    ("VICTORY_PRECOMPILE_AOT", Lane::Submission),
    ("VICTORY_PREP_PARALLEL", Lane::Submission),
    ("VICTORY_PRESENT_LAG", Lane::Submission),
    ("VICTORY_QUEUE2", Lane::Submission),
    ("VICTORY_QUICK_WINDOWS", Lane::Submission),
    ("VICTORY_RECORD_FAST", Lane::Submission),
    ("VICTORY_ROOT_CACHE", Lane::Submission),
    ("VICTORY_SCRATCH_CARD", Lane::Submission),
    ("VICTORY_SHARED_POOL", Lane::Submission),
    ("VICTORY_SINGLE_SUBMISSION_OWNER", Lane::Submission),
    ("VICTORY_TABLE_VIEWS_ONCE", Lane::Submission),
    ("VICTORY_THIN_SPLIT", Lane::Submission),
    ("VICTORY_TWIN_EXACT", Lane::Submission),
    ("VICTORY_WORLD_ACTIVE", Lane::Submission),
    // Brief 80 (copyback.rs)
    ("VICTORY_ALIAS_DIRECT", Lane::Copyback),
    ("VICTORY_BAKE_DELTA", Lane::Copyback),
    ("VICTORY_BAKE_WAIT_SERIALS", Lane::Copyback),
    ("VICTORY_CARD_GATHER_LOCAL", Lane::Copyback),
    ("VICTORY_COPYBACK_KEEP_COPIED", Lane::Copyback),
    ("VICTORY_COPY_AFTER_LANDING", Lane::Copyback),
    ("VICTORY_COPY_AHEAD", Lane::Copyback),
    ("VICTORY_COVERED_REFRESH", Lane::Copyback),
    ("VICTORY_LAND_SPARES_SLOTS", Lane::Copyback),
    ("VICTORY_NEAR_MB", Lane::Copyback),
    ("VICTORY_ORDER_EPOCHS", Lane::Copyback),
    ("VICTORY_PAGE_BUFFERS", Lane::Copyback),
    ("VICTORY_PARTIAL_DELTA", Lane::Copyback),
    ("VICTORY_PC_MEMORY_BAR_COPIED", Lane::Copyback),
    ("VICTORY_PC_MEMORY_BAR_FIRST", Lane::Copyback),
    ("VICTORY_SCOPED_FLUSH", Lane::Copyback),
    ("VICTORY_SCRATCH_PLACED", Lane::Copyback),
    ("VICTORY_SEND_RUNS", Lane::Copyback),
    ("VICTORY_UAV_POOL", Lane::Copyback),
    ("VICTORY_UNWATCHED_ONEPASS", Lane::Copyback),
    // Brief 82 (guard82.rs)
    ("VICTORY_ASK_SLEEP", Lane::Guard),
    ("VICTORY_DS_ZERO_BYPASS", Lane::Guard),
    ("VICTORY_HOST_COMMIT_BUDGET_MB", Lane::Guard),
    ("VICTORY_JOURNAL_DIRECT", Lane::Guard),
    ("VICTORY_JOURNAL_MIRROR", Lane::Guard),
    ("VICTORY_LAZY_KNOWN", Lane::Guard),
    ("VICTORY_MAP_RUNS", Lane::Guard),
    ("VICTORY_MAP_SAME", Lane::Guard),
    ("VICTORY_REFRESH_BATCH", Lane::Guard),
    ("VICTORY_REFRESH_PREFILTER", Lane::Guard),
    ("VICTORY_REFRESH_WITHIN", Lane::Guard),
    ("VICTORY_SECTION_MB", Lane::Guard),
    ("VICTORY_TITLE_AFFINITY", Lane::Guard),
    ("VICTORY_TITLE_HIGHEST", Lane::Guard),
    ("VICTORY_UNGUARD_RUNS", Lane::Guard),
    ("VICTORY_WATCH_WORDS", Lane::Guard),
    // Brief 84 (texabsorb.rs)
    ("VICTORY_BAKE_SOURCES", Lane::Texabsorb),
    ("VICTORY_NO_NEUTRAL", Lane::Texabsorb),
    ("VICTORY_XMEM_USED", Lane::Texabsorb),
];

/// The [`UNCONSULTED`] switches `set` turns on, in the list's order.
#[cfg_attr(not(windows), allow(dead_code))]
fn unconsulted_set(set: impl Fn(&str) -> bool) -> Vec<&'static str> {
    UNCONSULTED.iter().filter(|(name, _)| set(name)).map(|(name, _)| *name).collect()
}

/// Says once, at the device's creation, which set switches this build does
/// not consult: a run that sets them runs without them.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn warn_unconsulted() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let set = unconsulted_set(|name| std::env::var_os(name).is_some_and(|v| !v.is_empty()));
        if !set.is_empty() {
            tracing::warn!(
                switches = %set.join(" "),
                "set, but nothing in this build consults them: this run is the same without them"
            );
        }
    });
}

#[cfg(all(test, windows))]
mod unconsulted_tests {
    use super::{Lane, UNCONSULTED, unconsulted_set};

    fn source(lane: Lane) -> &'static str {
        match lane {
            Lane::Submission => include_str!("submission.rs"),
            Lane::Copyback => include_str!("copyback.rs"),
            Lane::Guard => include_str!("guard82.rs"),
            Lane::Texabsorb => include_str!("texabsorb.rs"),
        }
    }

    #[test]
    fn every_unconsulted_switch_is_still_declared_by_its_lane() {
        for (name, lane) in UNCONSULTED {
            assert!(source(*lane).contains(&format!("\"{name}\"")), "{name} is not in {lane:?}'s source");
        }
        let mut names: Vec<_> = UNCONSULTED.iter().map(|(n, _)| *n).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), UNCONSULTED.len(), "a switch is listed twice");
    }

    #[test]
    fn only_set_unconsulted_switches_are_named() {
        let set = unconsulted_set(|name| name == "VICTORY_THIN_SPLIT" || name == "VICTORY_THIN");
        assert_eq!(set, ["VICTORY_THIN_SPLIT"], "VICTORY_THIN is consulted");
        assert!(unconsulted_set(|_| false).is_empty());
    }
}

#[cfg(test)]
mod tests {
    use super::value_is_on;
    use std::ffi::OsStr;

    #[test]
    fn unset_is_off() {
        assert!(!value_is_on(None));
    }

    #[test]
    fn zero_is_off() {
        assert!(!value_is_on(Some(OsStr::new("0"))));
    }

    #[test]
    fn one_is_on() {
        assert!(value_is_on(Some(OsStr::new("1"))));
    }

    #[test]
    fn other_values_keep_their_old_meaning() {
        // Documented as `=1`; anything else that was on before stays on: only `0` is new.
        for value in ["", "true", "yes", "2", "00", " 0", "0 "] {
            assert!(value_is_on(Some(OsStr::new(value))), "{value:?}");
        }
    }
}
