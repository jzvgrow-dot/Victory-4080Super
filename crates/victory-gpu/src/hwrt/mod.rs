//! Hardware ray tracing: native top-level structures built from the
//! title's own instance arrays, GPU-side instance remapping, and the
//! smaller builder-side mechanisms that travel with them.
//!
//! Every mechanism here is behind its own `VICTORY_*` switch, read the
//! same way as the rest of the tree ([`crate::switch::on`]), and every
//! switch is off unless set — with two deliberate exceptions, both
//! correctness-only: the no-hit answer for a structure that was never
//! built ([`lanes::no_hit_enabled`], on unless `=0`), and nothing else.
//! With every switch off, no code in this module runs during a frame and
//! the existing software walk is the only traversal path; that path is
//! never removed, only bypassed per program when the route is on.
//!
//! All native-structure memory (top-level structures, scratch, remap
//! tables, aliasing leases) is accounted against the one arena budget
//! the tree already has, `VICTORY_RT_ARENA_MB` — see [`tlas::Arena`].
//! There is no second budget.

pub mod lanes;
pub mod remap;
pub mod tlas;

pub use lanes::*;
pub use remap::*;
pub use tlas::*;

/// Master route switch (`VICTORY_HW_RT=1`): lifted programs may trace
/// against the native structures. Requires the TLAS switch; on its own
/// it enables nothing.
pub fn hw_rt_enabled() -> bool {
    crate::switch::on("VICTORY_HW_RT") && tlas_enabled()
}

/// Step 1 switch (`VICTORY_HW_RT_TLAS=1`): build native top-level
/// structures from the title's instance arrays. Building consumes
/// nothing; frame output is unchanged until the master route is on.
pub fn tlas_enabled() -> bool {
    crate::switch::on("VICTORY_HW_RT_TLAS")
}

/// Step 2 switches. Each requires the TLAS switch and is independent of
/// the other, so the two can be measured separately.
pub fn remap_enabled() -> bool {
    crate::switch::on("VICTORY_HW_RT_REMAP") && tlas_enabled()
}

pub fn quant24_enabled() -> bool {
    crate::switch::on("VICTORY_HW_RT_QUANT24") && tlas_enabled()
}

/// Whether an update request for existing geometry is refit in place.
///
/// Off by default: an update is built whole. Refit keeps the previous
/// structure's shape, and skinned geometry was observed keeping an older
/// pose's lighting and self-shadowing under refits while a whole build
/// of the same update was correct, at no measured frame cost.
/// `VICTORY_HW_RT_REFIT=1` re-enables refits (topology changes always
/// force a whole build either way — see [`tlas::Refit::decide`]).
pub fn refit_enabled() -> bool {
    crate::switch::on("VICTORY_HW_RT_REFIT")
}

/// Whether native builds ask for the fast-trace layout instead of the
/// fast-build layout (dev-only; changes prebuild sizes too, which the
/// size accounting in [`lanes`] takes from the same choice so the two
/// never disagree). Only meaningful inside the hardware route.
pub fn fast_trace_enabled() -> bool {
    crate::switch::on("VICTORY_HW_RT_FAST_TRACE") && hw_rt_enabled()
}

/// The build-layout flag word a native build is recorded with.
pub fn build_layout_flags() -> u32 {
    if fast_trace_enabled() {
        lanes::BUILD_FLAG_PREFER_FAST_TRACE
    } else {
        lanes::BUILD_FLAG_PREFER_FAST_BUILD
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_default_off() {
        // The test environment does not set these; if it ever does, the
        // assertions below would be measuring the environment, not us.
        for name in [
            "VICTORY_HW_RT",
            "VICTORY_HW_RT_TLAS",
            "VICTORY_HW_RT_REMAP",
            "VICTORY_HW_RT_QUANT24",
            "VICTORY_HW_RT_REFIT",
            "VICTORY_HW_RT_FAST_TRACE",
        ] {
            assert!(std::env::var_os(name).is_none(), "{name} set in test env");
        }
        assert!(!hw_rt_enabled());
        assert!(!tlas_enabled());
        assert!(!remap_enabled());
        assert!(!quant24_enabled());
        assert!(!refit_enabled());
        assert!(!fast_trace_enabled());
        assert_eq!(build_layout_flags(), lanes::BUILD_FLAG_PREFER_FAST_BUILD);
    }
}
