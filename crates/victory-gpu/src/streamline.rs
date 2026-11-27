//! Optional NVIDIA Streamline DLSS Super Resolution, loaded at runtime.
//!
//! The ABI is hand-defined from the public Streamline headers
//! (NVIDIA-RTX/Streamline 2.14.16, MIT): `sl.h`, `sl_consts.h`,
//! `sl_core_types.h`, `sl_core_api.h`, `sl_dlss.h` and the DLSS
//! programming guide. No SDK is vendored — nothing here includes a
//! Streamline header, and no Streamline DLL ships in the repo. The user
//! points `VICTORY_STREAMLINE_DIR` at a folder with `sl.interposer.dll`,
//! `sl.common.dll` and `sl.dlss.dll` (from NVIDIA's Streamline SDK), and
//! this module loads only the interposer; the interposer loads the
//! plugins from the same folder.
//!
//! Frame generation stays OFF in this step: only DLSS Super Resolution
//! is wired, as an alternative to the direct-NGX path in
//! `victory-hle::fidelityfx::dlss`. The loader follows the same
//! `LoadLibraryExW` + `GetProcAddress` pattern as `framegen.rs`.
//!
//! Known limitation, stated plainly: Streamline's per-frame `Constants`
//! wants five camera matrices the title's upscaling dispatch does not
//! carry (the dispatch gives jitter, motion-vector scale, sizes, frame
//! time, pre-exposure, reset and a 4-float camera — exactly what NGX
//! DLSS takes, and no matrices). This step builds `Constants` from the
//! dispatch-available data and identity matrices, and the desktop
//! recorded-video A/B against direct NGX decides whether that is
//! visually correct. If it ghosts, the matrices must be sourced from
//! the title's constant buffers before this ships as an option.

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::ID3D12Device;
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
    LoadLibraryExW,
};

// Streamline 2.14.16: (2 << 48) | (14 << 32) | (16 << 16) | 0xfedc.
const SDK_VERSION: u64 = (2 << 48) | (14 << 32) | (16 << 16) | 0xfedc;
// `sl::kFeatureDLSS` / `sl::kFeatureDLSS_G` (sl_core_types.h).
const FEATURE_DLSS: u32 = 0;
#[allow(dead_code)]
const FEATURE_DLSS_G: u32 = 1000;
// `sl::Result::eOk` is the first enumerator.
const RESULT_OK: u32 = 0;
// Buffer types (sl_core_types.h).
const BUFFER_DEPTH: u32 = 0;
const BUFFER_MOTION_VECTORS: u32 = 1;
const BUFFER_SCALING_INPUT_COLOR: u32 = 3;
const BUFFER_SCALING_OUTPUT_COLOR: u32 = 4;
// `sl::DLSSMode`.
const DLSS_MODE_MAX_PERFORMANCE: u32 = 1;
const DLSS_MODE_BALANCED: u32 = 2;
const DLSS_MODE_MAX_QUALITY: u32 = 3;
// `sl::Boolean` is a 1-byte enum: eFalse = 0, eTrue = 1, eInvalid = 2.
const BOOLEAN_FALSE: u8 = 0;
const BOOLEAN_TRUE: u8 = 1;
const BOOLEAN_INVALID: u8 = 2;
// `sl::ResourceLifecycle`: eOnlyValidNow = 0, eValidUntilPresent = 1.
const LIFECYCLE_ONLY_VALID_NOW: u32 = 0;
// `sl::PreferenceFlags` defaults (sl_core_types.h): disable CL state
// tracking | allow OTA | load downloaded plugins, plus frame-based
// resource tagging (this step tags per frame with slSetTagForFrame).
const PREFERENCE_FLAGS: u64 = (1 << 0) | (1 << 3) | (1 << 6) | (1 << 7);
// `sl::LogLevel::eDefault` = 1; `sl::RenderAPI::eD3D12` = 1;
// `sl::EngineType::eCustom` = 0.
const LOG_LEVEL_DEFAULT: u32 = 1;
const RENDER_API_D3D12: u32 = 1;
const ENGINE_CUSTOM: u32 = 0;
// `sl::INVALID_FLOAT` (3.402823466e38), used for unknown camera values.
const INVALID_FLOAT: f32 = 3.4028234663852886e38;

static DIR: OnceLock<PathBuf> = OnceLock::new();

/// A Streamline struct GUID: `{u32, u16, u16, [u8; 8]}`.
#[repr(C)]
#[derive(Clone, Copy)]
struct StructType {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

/// The head of every Streamline struct: `next`, GUID, version (u64).
#[repr(C)]
struct Base {
    next: *const c_void,
    struct_type: StructType,
    struct_version: u64,
}

impl Base {
    const fn new(guid: StructType, version: u64) -> Self {
        Self {
            next: null(),
            struct_type: guid,
            struct_version: version,
        }
    }
}

const PREFERENCES_GUID: StructType = StructType {
    data1: 0x1ca10965,
    data2: 0xbf8e,
    data3: 0x432b,
    data4: [0x8d, 0xa1, 0x67, 0x16, 0xd8, 0x79, 0xfb, 0x14],
};

/// `sl::Preferences`, version 1. Only the fields this step sets are
/// named; the rest stay at their header defaults (see sl_core_types.h).
#[repr(C)]
struct Preferences {
    base: Base,
    show_console: bool,
    log_level: u32,
    paths_to_plugins: *const *const u16,
    num_paths_to_plugins: u32,
    path_to_logs_and_data: *const u16,
    allocate_callback: *const c_void,
    release_callback: *const c_void,
    log_message_callback: *const c_void,
    flags: u64,
    features_to_load: *const u32,
    num_features_to_load: u32,
    application_id: u32,
    engine: u32,
    engine_version: *const u8,
    project_id: *const u8,
    render_api: u32,
}

const DLSS_OPTIONS_GUID: StructType = StructType {
    data1: 0x6ac826e4,
    data2: 0x4c61,
    data3: 0x4101,
    data4: [0xa9, 0x2d, 0x63, 0x8d, 0x42, 0x10, 0x57, 0xb8],
};

/// `sl::DLSSOptions`, version 3 (sl_dlss.h). Presets stay `eDefault`
/// (0) so the DLL picks its model, matching the direct-NGX path.
#[repr(C)]
struct DlssOptions {
    base: Base,
    mode: u32,
    output_width: u32,
    output_height: u32,
    sharpness: f32,
    pre_exposure: f32,
    exposure_scale: f32,
    color_buffers_hdr: u8,
    indicator_invert_axis_x: u8,
    indicator_invert_axis_y: u8,
    // `sl::DLSSPreset`, one per mode; 0 is eDefault.
    dlaa_preset: u32,
    quality_preset: u32,
    balanced_preset: u32,
    performance_preset: u32,
    ultra_performance_preset: u32,
    ultra_quality_preset: u32,
    use_auto_exposure: u8,
    alpha_upscaling_enabled: u8,
}

const DLSS_OPTIMAL_SETTINGS_GUID: StructType = StructType {
    data1: 0xef1d0957,
    data2: 0xfd58,
    data3: 0x4df7,
    data4: [0xb5, 0x04, 0x8b, 0x69, 0xd8, 0xaa, 0x6b, 0x76],
};

/// `sl::DLSSOptimalSettings`, version 1 (sl_dlss.h).
#[repr(C)]
struct DlssOptimalSettings {
    base: Base,
    optimal_render_width: u32,
    optimal_render_height: u32,
    optimal_sharpness: f32,
    render_width_min: u32,
    render_height_min: u32,
    render_width_max: u32,
    render_height_max: u32,
}

/// A 4x4 row-major matrix: `[f32; 16]`, the identity by default.
type Matrix4x4 = [f32; 16];

const IDENTITY_MATRIX: Matrix4x4 = [
    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];

const CONSTANTS_GUID: StructType = StructType {
    data1: 0xdcd35ad7,
    data2: 0x4e4a,
    data3: 0x4bad,
    data4: [0xa9, 0x0c, 0xe0, 0xc4, 0x9e, 0xb2, 0x3a, 0xfe],
};

/// `sl::Constants`, version 2 (sl_consts.h). The matrices are identity
/// here — see the module doc: the dispatch does not carry them, and the
/// desktop A/B decides whether that is visually correct.
#[repr(C)]
struct Constants {
    base: Base,
    camera_view_to_clip: Matrix4x4,
    clip_to_camera_view: Matrix4x4,
    clip_to_lens_clip: Matrix4x4,
    clip_to_prev_clip: Matrix4x4,
    prev_clip_to_clip: Matrix4x4,
    jitter_offset: [f32; 2],
    mvec_scale: [f32; 2],
    camera_pinhole_offset: [f32; 2],
    camera_pos: [f32; 3],
    camera_up: [f32; 3],
    camera_right: [f32; 3],
    camera_fwd: [f32; 3],
    camera_near: f32,
    camera_far: f32,
    camera_fov: f32,
    camera_aspect_ratio: f32,
    motion_vectors_invalid_value: f32,
    depth_inverted: u8,
    camera_motion_included: u8,
    motion_vectors_3d: u8,
    reset: u8,
    orthographic_projection: u8,
    motion_vectors_dilated: u8,
    motion_vectors_jittered: u8,
    min_relative_linear_depth_object_separation: f32,
}

/// A tagged resource's area; all zeros means the whole resource.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Extent {
    top: u32,
    left: u32,
    width: u32,
    height: u32,
}

const RESOURCE_GUID: StructType = StructType {
    data1: 0x3a9d70cf,
    data2: 0x2418,
    data3: 0x4b72,
    data4: [0x83, 0x91, 0x13, 0xf8, 0x72, 0x1c, 0x72, 0x61],
};

/// `sl::Resource`, version 1 (sl_core_types.h). `ResourceType` is a
/// 1-byte enum (`eTex2d` = 0); `native` is the `ID3D12Resource*`.
#[repr(C)]
struct Resource {
    base: Base,
    resource_type: u8,
    native: *mut c_void,
    memory: *mut c_void,
    view: *mut c_void,
    state: u32,
    width: u32,
    height: u32,
    native_format: u32,
    mip_levels: u32,
    array_layers: u32,
    gpu_virtual_address: u64,
    flags: u32,
    usage: u32,
    internal_flags: u16,
    reserved: u16,
}

const RESOURCE_TAG_GUID: StructType = StructType {
    data1: 0x4c6a5aad,
    data2: 0xb445,
    data3: 0x496c,
    data4: [0x87, 0xff, 0x1a, 0xf3, 0x84, 0x5b, 0xe6, 0x53],
};

/// `sl::ResourceTag`, version 1 (sl_core_types.h).
#[repr(C)]
struct ResourceTag {
    base: Base,
    resource: *mut Resource,
    buffer_type: u32,
    lifecycle: u32,
    extent: Extent,
}

const VIEWPORT_GUID: StructType = StructType {
    data1: 0x171b6435,
    data2: 0x9b3c,
    data3: 0x4fc8,
    data4: [0x99, 0x94, 0xfb, 0xe5, 0x25, 0x69, 0xaa, 0xa4],
};

/// `sl::ViewportHandle`, version 1: a single `u32` id; 0 is the only
/// viewport this layer uses. `UINT_MAX` is the default (unused here).
#[repr(C)]
struct ViewportHandle {
    base: Base,
    value: u32,
}

/// `sl::AdapterInfo`, version 1: the adapter LUID for the support check.
#[repr(C)]
struct AdapterInfo {
    base: Base,
    device_luid: *const u8,
    device_luid_size_in_bytes: u32,
    vk_physical_device: *const c_void,
}

const ADAPTER_INFO_GUID: StructType = StructType {
    data1: 0x0677315f,
    data2: 0xa746,
    data3: 0x4492,
    data4: [0x9f, 0x42, 0xcb, 0x61, 0x42, 0xc9, 0xc3, 0xd4],
};

type SlInit = unsafe extern "C" fn(*const Preferences, u64) -> u32;
type SlShutdown = unsafe extern "C" fn() -> u32;
type SlIsFeatureSupported =
    unsafe extern "C" fn(u32, *const AdapterInfo) -> u32;
type SlSetFeatureLoaded = unsafe extern "C" fn(u32, bool) -> u32;
type SlEvaluateFeature = unsafe extern "C" fn(
    u32,
    *const c_void,
    *const *const Base,
    u32,
    *mut c_void,
) -> u32;
type SlSetTagForFrame = unsafe extern "C" fn(
    *const c_void,
    *const ViewportHandle,
    *const ResourceTag,
    u32,
    *mut c_void,
) -> u32;
type SlSetConstants = unsafe extern "C" fn(
    *const Constants,
    *const c_void,
    *const ViewportHandle,
) -> u32;
type SlGetFeatureFunction =
    unsafe extern "C" fn(u32, *const std::ffi::c_char, *mut *mut c_void) -> u32;
type SlGetNewFrameToken =
    unsafe extern "C" fn(*mut *mut c_void, *const u32) -> u32;
type SlSetD3dDevice = unsafe extern "C" fn(*mut c_void) -> u32;
type SlDlssGetOptimalSettings =
    unsafe extern "C" fn(*const DlssOptions, *mut DlssOptimalSettings) -> u32;
type SlDlssSetOptions =
    unsafe extern "C" fn(*const ViewportHandle, *const DlssOptions) -> u32;

struct Api {
    init: SlInit,
    shutdown: SlShutdown,
    is_feature_supported: SlIsFeatureSupported,
    set_feature_loaded: SlSetFeatureLoaded,
    evaluate_feature: SlEvaluateFeature,
    set_tag_for_frame: SlSetTagForFrame,
    set_constants: SlSetConstants,
    get_feature_function: SlGetFeatureFunction,
    get_new_frame_token: SlGetNewFrameToken,
    set_d3d_device: SlSetD3dDevice,
    dlss_get_optimal_settings: SlDlssGetOptimalSettings,
    dlss_set_options: SlDlssSetOptions,
}

fn api() -> Option<&'static Api> {
    static API: OnceLock<Option<Api>> = OnceLock::new();
    API.get_or_init(|| match load_api() {
        Ok(api) => Some(api),
        Err(reason) => {
            tracing::warn!(%reason, "Streamline: loader unavailable");
            None
        }
    })
    .as_ref()
}

fn load_api() -> Result<Api, String> {
    let dir = DIR
        .get()
        .cloned()
        .or_else(|| {
            std::env::var_os("VICTORY_STREAMLINE_DIR")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        })
        .ok_or("set VICTORY_STREAMLINE_DIR to the Streamline SDK folder")?;
    let load = |name: &str| {
        let path = std::path::absolute(dir.join(name)).map_err(|e| e.to_string())?;
        let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: absolute NUL-terminated path. The interposer stays
        // loaded for the run; its plugins come from the same folder.
        let module = unsafe {
            LoadLibraryExW(
                wide.as_ptr(),
                null_mut(),
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if module.is_null() {
            Err(format!("could not load {}", path.display()))
        } else {
            Ok(module)
        }
    };
    let module = load("sl.interposer.dll")?;
    let find = |name: &std::ffi::CStr| {
        // SAFETY: a loaded module and a NUL-terminated export.
        unsafe { GetProcAddress(module, name.as_ptr().cast()) }
            .map(|f| f as *const c_void)
            .ok_or_else(|| format!("sl.interposer.dll is missing {}", name.to_string_lossy()))
    };
    // SAFETY: Streamline 2.14.16 C exports (sl_core_api.h, sl_dlss.h).
    unsafe {
        let get_feature_function =
            std::mem::transmute::<*const c_void, SlGetFeatureFunction>(find(
                c"slGetFeatureFunction",
            )?);
        let mut dlss_get_optimal_settings = null_mut();
        let mut dlss_set_options = null_mut();
        let result = get_feature_function(
            FEATURE_DLSS,
            c"slDLSSGetOptimalSettings".as_ptr(),
            &mut dlss_get_optimal_settings,
        );
        if result != RESULT_OK {
            return Err(format!(
                "slGetFeatureFunction(slDLSSGetOptimalSettings) failed: {result}"
            ));
        }
        let result = get_feature_function(
            FEATURE_DLSS,
            c"slDLSSSetOptions".as_ptr(),
            &mut dlss_set_options,
        );
        if result != RESULT_OK {
            return Err(format!(
                "slGetFeatureFunction(slDLSSSetOptions) failed: {result}"
            ));
        }
        Ok(Api {
            init: std::mem::transmute::<*const c_void, SlInit>(find(c"slInit")?),
            shutdown: std::mem::transmute::<*const c_void, SlShutdown>(find(
                c"slShutdown",
            )?),
            is_feature_supported: std::mem::transmute::<
                *const c_void,
                SlIsFeatureSupported,
            >(find(c"slIsFeatureSupported")?),
            set_feature_loaded: std::mem::transmute::<
                *const c_void,
                SlSetFeatureLoaded,
            >(find(c"slSetFeatureLoaded")?),
            evaluate_feature: std::mem::transmute::<
                *const c_void,
                SlEvaluateFeature,
            >(find(c"slEvaluateFeature")?),
            set_tag_for_frame: std::mem::transmute::<
                *const c_void,
                SlSetTagForFrame,
            >(find(c"slSetTagForFrame")?),
            set_constants: std::mem::transmute::<*const c_void, SlSetConstants>(find(
                c"slSetConstants",
            )?),
            get_feature_function,
            get_new_frame_token: std::mem::transmute::<
                *const c_void,
                SlGetNewFrameToken,
            >(find(c"slGetNewFrameToken")?),
            set_d3d_device: std::mem::transmute::<*const c_void, SlSetD3dDevice>(
                find(c"slSetD3DDevice")?,
            ),
            dlss_get_optimal_settings: std::mem::transmute::<
                *const c_void,
                SlDlssGetOptimalSettings,
            >(dlss_get_optimal_settings),
            dlss_set_options: std::mem::transmute::<
                *const c_void,
                SlDlssSetOptions,
            >(dlss_set_options),
        })
    }
}

/// The Streamline folder for this run, from `set_dir` or the env var.
/// `None` means Streamline SR was never configured.
pub(crate) fn dir() -> Option<PathBuf> {
    DIR.get().cloned().or_else(|| {
        std::env::var_os("VICTORY_STREAMLINE_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    })
}

/// Configure the Streamline folder before the first use.
pub(crate) fn set_dir(dir: &Path) {
    let _ = DIR.set(dir.to_path_buf());
}

/// The device's adapter LUID, for the `slIsFeatureSupported` check.
fn adapter_luid(device: &ID3D12Device) -> [u8; 8] {
    // SAFETY: a live D3D12 device.
    let luid = unsafe { device.GetAdapterLuid() };
    let mut bytes = [0u8; 8];
    bytes[..4].copy_from_slice(&luid.LowPart.to_ne_bytes());
    bytes[4..].copy_from_slice(&luid.HighPart.to_ne_bytes());
    bytes
}

// `sl::ResourceLifecycle::eValidUntilPresent` = 1 (depth is held until
// present; the other tags are `eOnlyValidNow` = 0).
const LIFECYCLE_VALID_UNTIL_PRESENT: u32 = 1;
// `sl::kBufferTypeExposure` = 13.
const BUFFER_EXPOSURE: u32 = 13;
// DXGI formats that mark the colour buffer HDR.
const FORMAT_R16G16B16A16_FLOAT: i32 = 10;
const FORMAT_R32G32B32A32_FLOAT: i32 = 2;

/// One title resource for an SR dispatch: the raw `ID3D12Resource*`
/// and its D3D12 state, exactly as the upscaling dispatch carries them.
pub(crate) struct SrResource {
    pub(crate) ptr: *mut c_void,
    pub(crate) state: u32,
}

/// Everything one DLSS SR evaluation needs, built from the title's
/// upscaling dispatch by the HLE. Resource order is the dispatch's:
/// 0 colour, 1 depth, 2 motion vectors, 3 exposure, 4 reactive mask,
/// 5 transparency mask, 6 output. Only 0, 1, 2, 3 and 6 are tagged —
/// the guide lists those five for DLSS; the reactive and transparency
/// masks are optional (the NGX path has the same opt-out behind
/// `VICTORY_DLSS_REACTIVE=0`).
pub(crate) struct SrInputs {
    pub(crate) list: *mut c_void,
    pub(crate) resources: [SrResource; 7],
    pub(crate) jitter: [f32; 2],
    pub(crate) motion_scale: [f32; 2],
    pub(crate) render_size: [u32; 2],
    pub(crate) upscale_size: [u32; 2],
    pub(crate) pre_exposure: f32,
    pub(crate) reset: bool,
    pub(crate) camera: [f32; 4],
}

struct SrState {
    mode: u32,
    /// (output size, mode) the options were last set for.
    options_set_for: Option<([u32; 2], u32)>,
}

static SR: std::sync::Mutex<Option<SrState>> = std::sync::Mutex::new(None);

/// Whether Streamline SR has started (the dispatch routes here then).
pub(crate) fn active() -> bool {
    SR.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// Start Streamline DLSS SR: load the interposer, `slInit` with DLSS
/// as the only feature to load, register the device, check support
/// against the adapter LUID, and load the feature. `quality` is the
/// run's DLSS quality (0 performance, 1 balanced, 2 quality — the same
/// values `FsrPreset::dlss_quality` returns). Frame generation is not
/// started here; that is step 6.
pub(crate) fn start_sr(quality: i32) -> Result<String, String> {
    if SR.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
        return Err("Streamline DLSS already initialized".into());
    }
    let mode = match quality {
        0 => DLSS_MODE_MAX_PERFORMANCE,
        1 => DLSS_MODE_BALANCED,
        2 => DLSS_MODE_MAX_QUALITY,
        _ => return Err(format!("Streamline DLSS quality {quality}: expected 0, 1 or 2")),
    };
    let api = api().ok_or("Streamline loader unavailable")?;
    let dir = dir().ok_or("set VICTORY_STREAMLINE_DIR to the Streamline SDK folder")?;
    let device = crate::external::host_device().ok_or("there is no host GPU")?;
    // The plugin search path: the folder itself, as wide strings.
    let wide: Vec<u16> = dir
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect();
    let paths = [wide.as_ptr()];
    let features = [FEATURE_DLSS];
    let prefs = Preferences {
        base: Base::new(PREFERENCES_GUID, 1),
        show_console: false,
        log_level: LOG_LEVEL_DEFAULT,
        paths_to_plugins: paths.as_ptr(),
        num_paths_to_plugins: 1,
        path_to_logs_and_data: null(),
        allocate_callback: null(),
        release_callback: null(),
        log_message_callback: null(),
        flags: PREFERENCE_FLAGS,
        features_to_load: features.as_ptr(),
        num_features_to_load: 1,
        application_id: 0,
        engine: ENGINE_CUSTOM,
        engine_version: null(),
        project_id: null(),
        render_api: RENDER_API_D3D12,
    };
    // SAFETY: a loaded interposer and a complete Preferences struct.
    let result = unsafe { (api.init)(&prefs, SDK_VERSION) };
    if result != RESULT_OK {
        return Err(format!("slInit failed: {result}"));
    }
    // SAFETY: a live D3D12 device.
    let result = unsafe { (api.set_d3d_device)(device.as_raw() as *mut c_void) };
    if result != RESULT_OK {
        return Err(format!("slSetD3DDevice failed: {result}"));
    }
    let luid = adapter_luid(&device);
    let adapter = AdapterInfo {
        base: Base::new(ADAPTER_INFO_GUID, 1),
        device_luid: luid.as_ptr(),
        device_luid_size_in_bytes: 8,
        vk_physical_device: null(),
    };
    // SAFETY: the LUID is the device's own, alive for the call.
    let result = unsafe { (api.is_feature_supported)(FEATURE_DLSS, &adapter) };
    if result != RESULT_OK {
        return Err(format!("slIsFeatureSupported(DLSS) failed: {result}"));
    }
    // SAFETY: the feature is supported on this adapter.
    let result = unsafe { (api.set_feature_loaded)(FEATURE_DLSS, true) };
    if result != RESULT_OK {
        return Err(format!("slSetFeatureLoaded(DLSS) failed: {result}"));
    }
    *SR.lock().unwrap_or_else(|e| e.into_inner()) = Some(SrState {
        mode,
        options_set_for: None,
    });
    Ok(format!(
        "Streamline DLSS SR (mode {mode}, dir {})",
        dir.display()
    ))
}

/// Stop Streamline SR: `slShutdown` and drop the state. DLSS SR stops
/// serving the title's upscaler after this; the HLE falls back.
pub(crate) fn shutdown_sr() {
    let was_started = SR
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .is_some();
    if was_started {
        if let Some(api) = api() {
            // SAFETY: Streamline was started by `start_sr`.
            let _ = unsafe { (api.shutdown)() };
        }
    }
}

/// Build a Streamline `Resource` for a title resource. The description
/// comes from the resource itself (`GetDesc`), not the dispatch's
/// compact description, so width, height and format are authoritative.
fn to_resource(ptr: *mut c_void, state: u32) -> Result<Resource, String> {
    if ptr.is_null() {
        return Err("a tagged resource is null".into());
    }
    use windows::core::Interface;
    // SAFETY: a live title resource, alive for the dispatch; the
    // ManuallyDrop means no reference is released through it.
    let resource = unsafe {
        std::mem::ManuallyDrop::new(ID3D12Resource::from_raw(ptr))
    };
    let desc = unsafe { resource.GetDesc() };
    Ok(Resource {
        base: Base::new(RESOURCE_GUID, 1),
        resource_type: 0, // `ResourceType::eTex2d`
        native: ptr,
        memory: null_mut(),
        view: null_mut(),
        state,
        width: desc.Width as u32,
        height: desc.Height,
        native_format: desc.Format.0 as u32,
        mip_levels: desc.MipLevels as u32,
        array_layers: desc.DepthOrArraySize as u32,
        gpu_virtual_address: unsafe { resource.GetGPUVirtualAddress() },
        flags: 0,
        usage: 0,
        internal_flags: 0,
        reserved: 0,
    })
}

fn is_hdr_format(format: i32) -> bool {
    format == FORMAT_R16G16B16A16_FLOAT || format == FORMAT_R32G32B32A32_FLOAT
}

/// Evaluate DLSS SR for one dispatch: set the options on the first
/// call (or when the output size or mode changes), then a fresh frame
/// token, the per-frame constants, the five resource tags, and the
/// feature evaluation on the title's command list.
pub(crate) fn evaluate_sr(inputs: &SrInputs) -> Result<(), String> {
    let mut state = SR.lock().unwrap_or_else(|e| e.into_inner());
    let Some(state) = state.as_mut() else {
        return Err("Streamline DLSS is not started".into());
    };
    let api = api().ok_or("Streamline loader unavailable")?;
    let mode = state.mode;
    let viewport = ViewportHandle {
        base: Base::new(VIEWPORT_GUID, 1),
        value: 0,
    };
    // Options first: the optimal render size for this output size, then
    // the options themselves, only when the size or mode changed.
    if state.options_set_for != Some((inputs.upscale_size, mode)) {
        let options = DlssOptions {
            base: Base::new(DLSS_OPTIONS_GUID, 3),
            mode,
            output_width: inputs.upscale_size[0],
            output_height: inputs.upscale_size[1],
            sharpness: 0.0,
            pre_exposure: inputs.pre_exposure,
            exposure_scale: 1.0,
            color_buffers_hdr: BOOLEAN_INVALID,
            indicator_invert_axis_x: BOOLEAN_FALSE,
            indicator_invert_axis_y: BOOLEAN_FALSE,
            dlaa_preset: 0,
            quality_preset: 0,
            balanced_preset: 0,
            performance_preset: 0,
            ultra_performance_preset: 0,
            ultra_quality_preset: 0,
            use_auto_exposure: BOOLEAN_FALSE,
            alpha_upscaling_enabled: BOOLEAN_FALSE,
        };
        let mut optimal = DlssOptimalSettings {
            base: Base::new(DLSS_OPTIMAL_SETTINGS_GUID, 1),
            optimal_render_width: 0,
            optimal_render_height: 0,
            optimal_sharpness: 0.0,
            render_width_min: 0,
            render_height_min: 0,
            render_width_max: 0,
            render_height_max: 0,
        };
        // SAFETY: the options are complete; the settings are written by
        // the call.
        let result =
            unsafe { (api.dlss_get_optimal_settings)(&options, &mut optimal) };
        if result != RESULT_OK {
            return Err(format!("slDLSSGetOptimalSettings failed: {result}"));
        }
        if inputs.render_size[0] < optimal.render_width_min
            || inputs.render_size[0] > optimal.render_width_max
            || inputs.render_size[1] < optimal.render_height_min
            || inputs.render_size[1] > optimal.render_height_max
        {
            return Err(format!(
                "render size {:?} outside DLSS optimal range {}x{}-{}x{}",
                inputs.render_size,
                optimal.render_width_min,
                optimal.render_height_min,
                optimal.render_width_max,
                optimal.render_height_max
            ));
        }
        let mut options = options;
        options.sharpness = optimal.optimal_sharpness;
        // HDR is read off the colour resource's own format.
        let color_format = {
            use windows::core::Interface;
            // SAFETY: as in `to_resource`.
            let resource = unsafe {
                std::mem::ManuallyDrop::new(ID3D12Resource::from_raw(
                    inputs.resources[0].ptr,
                ))
            };
            unsafe { resource.GetDesc() }.Format
        };
        options.color_buffers_hdr = if is_hdr_format(color_format.0) {
            BOOLEAN_TRUE
        } else {
            BOOLEAN_FALSE
        };
        // SAFETY: the options are complete for this viewport.
        let result = unsafe { (api.dlss_set_options)(&viewport, &options) };
        if result != RESULT_OK {
            return Err(format!("slDLSSSetOptions failed: {result}"));
        }
        state.options_set_for = Some((inputs.upscale_size, mode));
    }
    // A fresh frame token for this dispatch; the same token is used by
    // the constants, the tags and the evaluation below.
    let mut token: *mut c_void = null_mut();
    // SAFETY: the token is written by the call.
    let result = unsafe { (api.get_new_frame_token)(&mut token, null()) };
    if result != RESULT_OK {
        return Err(format!("slGetNewFrameToken failed: {result}"));
    }
    // Constants from the dispatch. The matrices are identity — see the
    // module doc. The vectors come from the dispatch's 4-float camera
    // (position in the first three); the rest is unknown and marked so.
    let constants = Constants {
        base: Base::new(CONSTANTS_GUID, 2),
        camera_view_to_clip: IDENTITY_MATRIX,
        clip_to_camera_view: IDENTITY_MATRIX,
        clip_to_lens_clip: IDENTITY_MATRIX,
        clip_to_prev_clip: IDENTITY_MATRIX,
        prev_clip_to_clip: IDENTITY_MATRIX,
        jitter_offset: inputs.jitter,
        mvec_scale: inputs.motion_scale,
        camera_pinhole_offset: [0.0, 0.0],
        camera_pos: [inputs.camera[0], inputs.camera[1], inputs.camera[2]],
        camera_up: [0.0, 1.0, 0.0],
        camera_right: [1.0, 0.0, 0.0],
        camera_fwd: [0.0, 0.0, 1.0],
        camera_near: INVALID_FLOAT,
        camera_far: INVALID_FLOAT,
        camera_fov: INVALID_FLOAT,
        camera_aspect_ratio: INVALID_FLOAT,
        motion_vectors_invalid_value: INVALID_FLOAT,
        depth_inverted: BOOLEAN_INVALID,
        camera_motion_included: BOOLEAN_INVALID,
        motion_vectors_3d: BOOLEAN_INVALID,
        reset: if inputs.reset {
            BOOLEAN_TRUE
        } else {
            BOOLEAN_FALSE
        },
        orthographic_projection: BOOLEAN_FALSE,
        motion_vectors_dilated: BOOLEAN_FALSE,
        motion_vectors_jittered: BOOLEAN_FALSE,
        min_relative_linear_depth_object_separation: 40.0,
    };
    // SAFETY: the constants are complete for this frame and viewport.
    let result = unsafe { (api.set_constants)(&constants, token, &viewport) };
    if result != RESULT_OK {
        return Err(format!("slSetConstants failed: {result}"));
    }
    // The five tags, in the guide's order and lifecycles.
    let mut resources = [None, None, None, None, None, None, None];
    for (i, slot) in resources.iter_mut().enumerate() {
        *slot = Some(to_resource(inputs.resources[i].ptr, inputs.resources[i].state)?);
    }
    let resources = resources.map(|r| r.unwrap());
    let tags = [
        ResourceTag {
            base: Base::new(RESOURCE_TAG_GUID, 1),
            resource: &resources[0] as *const Resource as *mut Resource,
            buffer_type: BUFFER_SCALING_INPUT_COLOR,
            lifecycle: LIFECYCLE_ONLY_VALID_NOW,
            extent: Extent::default(),
        },
        ResourceTag {
            base: Base::new(RESOURCE_TAG_GUID, 1),
            resource: &resources[6] as *const Resource as *mut Resource,
            buffer_type: BUFFER_SCALING_OUTPUT_COLOR,
            lifecycle: LIFECYCLE_ONLY_VALID_NOW,
            extent: Extent::default(),
        },
        ResourceTag {
            base: Base::new(RESOURCE_TAG_GUID, 1),
            resource: &resources[1] as *const Resource as *mut Resource,
            buffer_type: BUFFER_DEPTH,
            lifecycle: LIFECYCLE_VALID_UNTIL_PRESENT,
            extent: Extent::default(),
        },
        ResourceTag {
            base: Base::new(RESOURCE_TAG_GUID, 1),
            resource: &resources[2] as *const Resource as *mut Resource,
            buffer_type: BUFFER_MOTION_VECTORS,
            lifecycle: LIFECYCLE_ONLY_VALID_NOW,
            extent: Extent::default(),
        },
        ResourceTag {
            base: Base::new(RESOURCE_TAG_GUID, 1),
            resource: &resources[3] as *const Resource as *mut Resource,
            buffer_type: BUFFER_EXPOSURE,
            lifecycle: LIFECYCLE_ONLY_VALID_NOW,
            extent: Extent {
                top: 0,
                left: 0,
                width: 1,
                height: 1,
            },
        },
    ];
    // SAFETY: the tags describe the dispatch's own resources, alive
    // for the evaluation; the token and viewport match the constants.
    let result = unsafe {
        (api.set_tag_for_frame)(token, &viewport, tags.as_ptr(), tags.len() as u32, inputs.list)
    };
    if result != RESULT_OK {
        return Err(format!("slSetTagForFrame failed: {result}"));
    }
    // SAFETY: no separate inputs — the tags carry them; the token,
    // viewport and command list match the calls above.
    let result = unsafe {
        (api.evaluate_feature)(FEATURE_DLSS, token, null(), 0, inputs.list)
    };
    if result != RESULT_OK {
        return Err(format!("slEvaluateFeature(DLSS) failed: {result}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    fn empty_inputs() -> SrInputs {
        SrInputs {
            list: null_mut(),
            resources: std::array::from_fn(|_| SrResource {
                ptr: null_mut(),
                state: 0,
            }),
            jitter: [0.0, 0.0],
            motion_scale: [1.0, 1.0],
            render_size: [1280, 720],
            upscale_size: [1920, 1080],
            pre_exposure: 1.0,
            reset: false,
            camera: [0.0, 0.0, 0.0, 0.0],
        }
    }

    #[test]
    fn start_sr_rejects_an_unknown_quality() {
        // The quality check runs before the loader, so this needs no DLL.
        let error = start_sr(3).unwrap_err();
        assert!(error.contains("quality 3"), "{error}");
    }

    #[test]
    fn evaluate_sr_needs_a_start() {
        // The state check runs before the loader and before any resource
        // is touched, so the null pointers in the inputs are never read.
        let inputs = empty_inputs();
        let error = evaluate_sr(&inputs).unwrap_err();
        assert_eq!(error, "Streamline DLSS is not started");
    }
}
