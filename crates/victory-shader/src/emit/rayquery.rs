//! Lifting traversal loops to inline ray queries.
//!
//! A program whose traversal loop walks a structure in software can be
//! lifted to trace against the native structure instead — but only when
//! the whole loop is accounted for: the geometry test must be the
//! structure's own (each title geometry is its own native geometry, so
//! the material test reads no title memory), and anything the classifier
//! cannot prove is refused, per program, with the software walk kept as
//! that program's path. Refusal is the normal outcome for a program the
//! lift does not understand, never an error.
//!
//! Binding rule: lifted rays never cull back faces. A culled ray passes
//! through a wall, takes the sky's light, and washes the interior out
//! white — so the ray flags of a lifted query are always
//! [`RAY_FLAG_NONE`], and the cull bits are asserted absent in tests.

/// Ray flag: force opaque geometry.
pub const RAY_FLAG_FORCE_OPAQUE: u32 = 0x01;
/// Ray flag: cull back-facing triangles. Never set on a lifted ray.
pub const RAY_FLAG_CULL_BACK_FACING: u32 = 0x04;
/// Ray flag: cull front-facing triangles. Never set on a lifted ray.
pub const RAY_FLAG_CULL_FRONT_FACING: u32 = 0x08;
/// The flags every lifted query is emitted with.
pub const RAY_FLAG_NONE: u32 = 0;

/// The flags a lifted query is emitted with — always [`RAY_FLAG_NONE`],
/// so no culling of either face can occur.
pub fn lifted_ray_flags() -> u32 {
    RAY_FLAG_NONE
}

/// Whether the hardware route is on for translation
/// (`VICTORY_HW_RT=1`). Part of the translation: the shader cache keys
/// on it, so a lifted translation is never served to a route-off run.
pub fn hw_rt_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_HW_RT").is_some_and(|v| v != "0"))
}

/// Per-program route selection (`VICTORY_HW_RT_ROUTE`): unset or `off`
/// lifts nothing, `one` lifts only the first liftable program (the
/// staged first step), `all` lifts every liftable program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Off,
    One,
    All,
}

pub fn route() -> Route {
    static ROUTE: std::sync::OnceLock<Route> = std::sync::OnceLock::new();
    *ROUTE.get_or_init(|| {
        match std::env::var("VICTORY_HW_RT_ROUTE").ok().as_deref().map(str::trim) {
            Some("one") => Route::One,
            Some("all") => Route::All,
            _ => Route::Off,
        }
    })
}

/// What the classifier needs to know about one program.
#[derive(Debug, Clone, Copy)]
pub struct ProgramShape {
    /// The program contains a recognisable structure-traversal loop.
    pub has_traversal_loop: bool,
    /// Its material/geometry test reads title memory by address (such a
    /// test cannot run against the native structure, whose geometry is
    /// its own).
    pub material_reads_title_memory: bool,
    /// The loop's correctness depends on hitting back faces (most
    /// interior lighting does). Recorded for the log; never a refusal
    /// reason, because lifted rays do not cull.
    pub relies_on_back_faces: bool,
}

/// The lift decision for one program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lift {
    /// Emit the ray-query form, with [`lifted_ray_flags`].
    Lifted,
    /// Keep the software walk. The reason is for the log line.
    Fallback(&'static str),
}

/// Classify one program. The master switch and the route are the
/// caller's to apply; this is the per-program shape test.
pub fn classify(shape: &ProgramShape) -> Lift {
    if !shape.has_traversal_loop {
        return Lift::Fallback("no traversal loop recognised");
    }
    if shape.material_reads_title_memory {
        return Lift::Fallback("material test reads title memory");
    }
    Lift::Lifted
}

/// Applies the route to a run of programs: returns the per-program
/// decisions and the summary the run logs — "lifted N of M, fell back
/// K" — so a partial lift is visible rather than silent.
pub fn apply_route(shapes: &[ProgramShape], route: Route) -> (Vec<Lift>, String) {
    let mut decisions = Vec::with_capacity(shapes.len());
    let mut lifted = 0usize;
    for shape in shapes {
        let decision = match route {
            Route::Off => Lift::Fallback("route off"),
            Route::One if lifted >= 1 => Lift::Fallback("route lifts one program"),
            _ => classify(shape),
        };
        if decision == Lift::Lifted {
            lifted += 1;
        }
        decisions.push(decision);
    }
    let fell_back = shapes.len() - lifted;
    (
        decisions,
        format!("lifted {lifted} of {}, fell back {fell_back}", shapes.len()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(loop_: bool, reads: bool) -> ProgramShape {
        ProgramShape {
            has_traversal_loop: loop_,
            material_reads_title_memory: reads,
            relies_on_back_faces: true,
        }
    }

    #[test]
    fn lift_and_refuse_cases() {
        assert_eq!(classify(&shape(true, false)), Lift::Lifted);
        assert!(matches!(classify(&shape(false, false)), Lift::Fallback(_)));
        assert!(matches!(classify(&shape(true, true)), Lift::Fallback(_)));
    }

    #[test]
    fn lifted_rays_never_cull() {
        let flags = lifted_ray_flags();
        assert_eq!(flags & RAY_FLAG_CULL_BACK_FACING, 0);
        assert_eq!(flags & RAY_FLAG_CULL_FRONT_FACING, 0);
        assert_eq!(flags, RAY_FLAG_NONE);
    }

    #[test]
    fn route_one_lifts_exactly_one() {
        let shapes = [shape(true, false), shape(true, false), shape(false, false)];
        let (decisions, summary) = apply_route(&shapes, Route::One);
        assert_eq!(decisions.iter().filter(|d| **d == Lift::Lifted).count(), 1);
        assert_eq!(summary, "lifted 1 of 3, fell back 2");
        let (decisions, _) = apply_route(&shapes, Route::All);
        assert_eq!(decisions.iter().filter(|d| **d == Lift::Lifted).count(), 2);
        let (decisions, _) = apply_route(&shapes, Route::Off);
        assert_eq!(decisions.iter().filter(|d| **d == Lift::Lifted).count(), 0);
    }

    #[test]
    fn route_defaults_off() {
        // Unset in the test environment.
        assert!(std::env::var_os("VICTORY_HW_RT_ROUTE").is_none());
        assert_eq!(route(), Route::Off);
        assert!(!hw_rt_enabled());
    }

    #[test]
    fn builder_fences_default_stays_on() {
        // The fence switch's default in this tree is ON (unset means
        // fences stand); this lane verifies and does not flip it.
        if std::env::var_os("VICTORY_BVH_FENCES").is_none() {
            assert!(super::super::builder_fences());
        }
    }
}
