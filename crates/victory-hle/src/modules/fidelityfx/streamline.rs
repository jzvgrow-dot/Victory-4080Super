//! Streamline DLSS Super Resolution as an alternative to the direct-NGX
//! path in `dlss.rs`. The loader and the per-frame evaluation live in
//! `victory_gpu::streamline`; this module is the HLE side: starting it
//! from the run's quality mode and routing the title's upscaling
//! dispatch to it.
//!
//! The dispatch shape mirrors `dlss::dispatch`: the same four required
//! textures, the same refusal codes, and the same fallback — if an
//! evaluation fails, Streamline is shut down and the dispatch falls
//! through to the FSR host (which `run.rs` starts as a standby, as it
//! does for direct NGX).

use std::ffi::c_void;
use std::path::Path;

use victory_gpu::object::Object;
use victory_gpu::streamline::{SrInputs, SrResource};

use super::{
    DISPATCH_UPSCALE, DispatchUpscale, Header, NO_PROVIDER, OK, PARAMETER,
    UNKNOWN_TYPE, dispatch_on_host,
};

/// Whether Streamline DLSS serves the title's upscaler.
pub(super) fn active() -> bool {
    victory_gpu::streamline::active()
}

/// Start Streamline DLSS SR. `dir` is the Streamline SDK folder when
/// the run configured one; otherwise the `VICTORY_STREAMLINE_DIR`
/// environment variable is read. `quality` is 0 performance, 1
/// balanced, 2 quality — the same values `FsrPreset::dlss_quality`
/// returns. `fg` is true when the run also wants frame generation
/// (a `fg-dlssg` build with `VICTORY_FRAMEGEN=1`): the FG features
/// load with SR so `start_fg` can arm them later, at swap-chain time.
pub(super) fn start(dir: Option<&Path>, quality: i32, fg: bool) -> Result<String, String> {
    if victory_gpu::streamline::active() {
        return Err("Streamline DLSS already initialized".into());
    }
    if let Some(dir) = dir {
        victory_gpu::streamline::set_dir(dir);
    }
    victory_gpu::streamline::start_sr(quality, fg)
}

/// Stop Streamline DLSS SR and frame generation. The title's upscaler
/// falls back after this.
pub(super) fn shut_down() {
    victory_gpu::streamline::shutdown_fg();
    victory_gpu::streamline::shutdown_sr();
}

pub(super) fn dispatch(context: *mut *mut c_void, desc: *mut Header) -> u32 {
    if desc.is_null() {
        return PARAMETER;
    }
    // SAFETY: the title passes a description.
    let kind = unsafe { (*desc).kind };
    if kind != DISPATCH_UPSCALE {
        once!(
            warn,
            kind = format_args!("{kind:#x}"),
            "Streamline: only upscaling runs here; a dispatch was refused"
        );
        return UNKNOWN_TYPE;
    }
    if context.is_null() {
        once!(warn, "Streamline dispatch arrived without a context");
        return PARAMETER;
    }
    // SAFETY: an upscaling, by its type.
    let dispatch = unsafe { desc.cast::<DispatchUpscale>().read() };
    if let Some(index) = [0, 1, 2, 6]
        .into_iter()
        .find(|&i| dispatch.resources[i].resource.is_null())
    {
        once!(warn, index, "Streamline: the dispatch is missing a required texture");
        return PARAMETER;
    }
    let one_if_zero = |v: f32| if v == 0.0 { 1.0 } else { v };
    let inputs = SrInputs {
        list: dispatch.list,
        resources: std::array::from_fn(|i| SrResource {
            ptr: dispatch.resources[i].resource,
            state: dispatch.resources[i].state,
        }),
        jitter: dispatch.jitter,
        motion_scale: dispatch.motion_scale.map(one_if_zero),
        render_size: dispatch.render_size,
        upscale_size: dispatch.upscale_size,
        pre_exposure: one_if_zero(f32::from_bits(dispatch.settings[3])),
        reset: dispatch.settings[4] & 0xff != 0,
        camera: std::array::from_fn(|i| f32::from_bits(dispatch.settings[5 + i])),
    };
    let list = dispatch.list.cast::<Object>().cast_const();
    match victory_gpu::external::record(list, |_| {
        victory_gpu::streamline::evaluate_sr(&inputs)
    }) {
        Some(Ok(())) => OK,
        Some(Err(why)) => {
            tracing::warn!(%why, "Streamline: DLSS evaluation failed; falling back");
            victory_gpu::streamline::shutdown_sr();
            super::HOST
                .get()
                .map_or(NO_PROVIDER, |host| dispatch_on_host(host, context, desc))
        }
        None => {
            once!(warn, "Streamline: could not record to the title's command list");
            PARAMETER
        }
    }
}
