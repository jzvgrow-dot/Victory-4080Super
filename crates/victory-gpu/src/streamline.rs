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
use std::sync::atomic::{AtomicU32, Ordering};

use windows::Win32::Graphics::Direct3D12::{ID3D12Device, ID3D12Resource};
// Only `present_fg` (fg-dlssg) names the swap chain or an HRESULT.
#[cfg(feature = "fg-dlssg")]
use windows::Win32::Graphics::Dxgi::{DXGI_PRESENT, IDXGISwapChain3};
use windows::core::Interface;
#[cfg(feature = "fg-dlssg")]
use windows::core::HRESULT;
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
    LoadLibraryExW,
};

// Streamline 2.14.16: (2 << 48) | (14 << 32) | (16 << 16) | 0xfedc.
const SDK_VERSION: u64 = (2 << 48) | (14 << 32) | (16 << 16) | 0xfedc;
// `sl::kFeatureDLSS` / `sl::kFeatureDLSS_G` (sl_core_types.h).
const FEATURE_DLSS: u32 = 0;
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
// `sl::PreferenceFlags` (sl_core_types.h): disable CL state tracking, and
// frame-based resource tagging (tags are set per frame with
// slSetTagForFrame). Allow OTA and load downloaded plugins only when asked
// for ([`preference_flags`]).
const PREFERENCE_FLAGS: u64 = (1 << 0) | (1 << 7);
const PREFERENCE_ALLOW_OTA: u64 = 1 << 3;
const PREFERENCE_LOAD_DOWNLOADED_PLUGINS: u64 = 1 << 6;

/// Streamline's preferences: the runtime the build package carries, and
/// nothing downloaded (NVIDIA's over-the-air plugin updates) unless `ota`
/// (`VICTORY_STREAMLINE_OTA=1`) asks for it.
fn preference_flags(ota: bool) -> u64 {
    if ota { PREFERENCE_FLAGS | PREFERENCE_ALLOW_OTA | PREFERENCE_LOAD_DOWNLOADED_PLUGINS } else { PREFERENCE_FLAGS }
}
// `sl::LogLevel::eDefault` = 1; `sl::RenderAPI::eD3D12` = 1;
// `sl::EngineType::eCustom` = 0.
const LOG_LEVEL_DEFAULT: u32 = 1;
const RENDER_API_D3D12: u32 = 1;
const ENGINE_CUSTOM: u32 = 0;
// `sl::INVALID_FLOAT` (3.402823466e38), used for unknown camera values.
const INVALID_FLOAT: f32 = f32::MAX;

static DIR: OnceLock<PathBuf> = OnceLock::new();
/// The loaded `sl.interposer.dll` (an `HMODULE`), kept by `load_api`.
static INTERPOSER: OnceLock<usize> = OnceLock::new();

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

// Step 6: DLSS-G frame generation + Reflex (sl_dlss_g.h, sl_reflex.h,
// sl_pcl.h). All three features resolve lazily in `start_fg`, never in
// `load_api`, so a folder without the FG plugins still serves SR.

/// `sl::kFeatureReflex` / `sl::kFeaturePCL` (sl_core_types.h).
/// Ungated like `FEATURE_DLSS` / `FEATURE_DLSS_G`: `ensure_init` names
/// them in its `fg` branch, which must compile in every build.
const FEATURE_REFLEX: u32 = 3;
const FEATURE_PCL: u32 = 4;

/// `sl::ReflexMode::eLowLatency` = 1 (eOff = 0, eLowLatencyWithBoost = 2).
#[cfg(feature = "fg-dlssg")]
const REFLEX_MODE_LOW_LATENCY: u32 = 1;
/// `sl::DLSSGMode::eOn` = 1 (eOff = 0, eAuto = 2, eDynamic = 3).
#[cfg(feature = "fg-dlssg")]
const DLSSG_MODE_ON: u32 = 1;
/// `sl::DLSSGMode::eOff` = 0: the options are set with it when the menu
/// turns frame generation off in a run that started with it.
#[cfg(feature = "fg-dlssg")]
const DLSSG_MODE_OFF: u32 = 0;
/// `sl::PCLMarker` (sl_pcl.h): eSimulationStart = 0, eSimulationEnd = 1,
/// eRenderSubmitStart = 2, eRenderSubmitEnd = 3, ePresentStart = 4,
/// ePresentEnd = 5.
#[cfg(feature = "fg-dlssg")]
const PCL_SIMULATION_START: u32 = 0;
#[cfg(feature = "fg-dlssg")]
const PCL_SIMULATION_END: u32 = 1;
#[cfg(feature = "fg-dlssg")]
const PCL_RENDER_SUBMIT_START: u32 = 2;
#[cfg(feature = "fg-dlssg")]
const PCL_RENDER_SUBMIT_END: u32 = 3;
#[cfg(feature = "fg-dlssg")]
const PCL_PRESENT_START: u32 = 4;
#[cfg(feature = "fg-dlssg")]
const PCL_PRESENT_END: u32 = 5;
/// `sl::DLSSGStatus::eFailReflexNotDetectedAtRuntime` = 1 << 1.
#[cfg(feature = "fg-dlssg")]
const DLSSG_STATUS_FAIL_REFLEX: u32 = 1 << 1;

#[cfg(feature = "fg-dlssg")]
const REFLEX_OPTIONS_GUID: StructType = StructType {
    data1: 0xf03af81a,
    data2: 0x6d0b,
    data3: 0x4902,
    data4: [0xa6, 0x51, 0xc4, 0x96, 0x5e, 0x21, 0x54, 0x34],
};

/// `sl::ReflexOptions`, version 1 (sl_reflex.h). Only low-latency mode
/// is used: no frame cap (`frame_limit_us` 0), no marker optimisation,
/// no hot-key, no PCL-stats thread.
#[repr(C)]
#[cfg(feature = "fg-dlssg")]
struct ReflexOptions {
    base: Base,
    mode: u32,
    frame_limit_us: u32,
    use_markers_to_optimize: bool,
    virtual_key: u16,
    id_thread: u32,
}

#[cfg(feature = "fg-dlssg")]
const DLSSG_OPTIONS_GUID: StructType = StructType {
    data1: 0xfac5f1cb,
    data2: 0x2dfd,
    data3: 0x4f36,
    data4: [0xa1, 0xe6, 0x3a, 0x9e, 0x86, 0x52, 0x56, 0xc5],
};

/// `sl::DLSSGOptions`, version 5 (sl_dlss_g.h). Field order is the
/// header's; `#[repr(C)]` supplies the same padding. The queue
/// parallelism stays `eBlockPresentingClientQueue` (0), the only mode
/// D3D supports — the client never has to wait on the FG fence itself.
/// `on_error_callback` stays null: API errors surface through
/// `DLSSGState::status` instead.
#[repr(C)]
#[cfg(feature = "fg-dlssg")]
struct DlssGOptions {
    base: Base,
    mode: u32,
    num_frames_to_generate: u32,
    flags: u32,
    dynamic_res_width: u32,
    dynamic_res_height: u32,
    num_back_buffers: u32,
    mvec_depth_width: u32,
    mvec_depth_height: u32,
    color_width: u32,
    color_height: u32,
    color_buffer_format: u32,
    mvec_buffer_format: u32,
    depth_buffer_format: u32,
    hud_less_buffer_format: u32,
    ui_buffer_format: u32,
    on_error_callback: *const c_void,
    b_reserved15: u8,
    queue_parallelism_mode: u32,
    enable_user_interface_recomposition: u8,
    dynamic_target_frame_rate: f32,
}

#[cfg(feature = "fg-dlssg")]
const DLSSG_STATE_GUID: StructType = StructType {
    data1: 0xcc8ac8e1,
    data2: 0xa179,
    data3: 0x44f5,
    data4: [0x97, 0xfa, 0xe7, 0x41, 0x12, 0xf9, 0xbc, 0x61],
};

/// `sl::DLSSGState`, version 4 (sl_dlss_g.h). Read on the present
/// thread after Present: `status` carries the Reflex failure bit,
/// `num_frames_to_generate_max` carries the 2x cap (1 on Ada, 5 on
/// RTX 50), `num_frames_actually_presented` is the FG telemetry.
#[repr(C)]
#[cfg(feature = "fg-dlssg")]
struct DlssGState {
    base: Base,
    estimated_vram_usage_in_bytes: u64,
    status: u32,
    min_width_or_height: u32,
    num_frames_actually_presented: u32,
    num_frames_to_generate_max: u32,
    b_reserved4: u8,
    b_is_vsync_support_available: u8,
    inputs_processing_completion_fence: *mut c_void,
    last_present_inputs_processing_completion_fence_value: u64,
    b_is_dynamic_mfg_supported: u8,
}

#[cfg(feature = "fg-dlssg")]
type SlDlssGGetState = unsafe extern "C" fn(
    *const ViewportHandle,
    *mut DlssGState,
    *const DlssGOptions,
) -> u32;
#[cfg(feature = "fg-dlssg")]
type SlDlssGSetOptions =
    unsafe extern "C" fn(*const ViewportHandle, *const DlssGOptions) -> u32;
#[cfg(feature = "fg-dlssg")]
type SlReflexSetOptions = unsafe extern "C" fn(*const ReflexOptions) -> u32;
#[cfg(feature = "fg-dlssg")]
type SlReflexSleep = unsafe extern "C" fn(*const c_void) -> u32;
#[cfg(feature = "fg-dlssg")]
type SlPclSetMarker = unsafe extern "C" fn(u32, *const c_void) -> u32;

/// The frame-generation entry points, resolved in `start_fg` after the
/// FG features are loaded. Resolving them in `load_api` would fail an
/// SR-only run whose folder has no FG plugins.
#[cfg(feature = "fg-dlssg")]
struct FgApi {
    dlss_g_get_state: SlDlssGGetState,
    dlss_g_set_options: SlDlssGSetOptions,
    reflex_set_options: SlReflexSetOptions,
    reflex_sleep: SlReflexSleep,
    pcl_set_marker: SlPclSetMarker,
}

/// The frame DLSS-G and Reflex are told of now: its Streamline token
/// (`slGetNewFrameToken` with our own index), its index, and whether its
/// render submission was marked begun. The constants, the tags and every
/// marker of a frame carry this one token. Made at the end of the previous
/// present ([`next_frame`]), or by the first that needs it.
#[cfg(feature = "fg-dlssg")]
struct FrameMark {
    token: usize,
    index: u32,
}

#[cfg(feature = "fg-dlssg")]
static FRAME: std::sync::Mutex<Option<FrameMark>> = std::sync::Mutex::new(None);
/// Whether this frame's render submission was marked begun (the lane's
/// look, without the lock).
#[cfg(feature = "fg-dlssg")]
static SUBMITTING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// The presented frame rate frame generation aims at
/// (`VICTORY_FG_TARGET`, frames shown a second; 0: no cap). Default 120:
/// DLSS-G 2x on a rendered 60.
#[cfg(feature = "fg-dlssg")]
fn fg_target() -> u32 {
    static TARGET: OnceLock<u32> = OnceLock::new();
    *TARGET.get_or_init(|| {
        std::env::var("VICTORY_FG_TARGET").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(120)
    })
}

/// Reflex's frame limit, in microseconds a rendered frame, for a
/// presented target `target` with `shown` frames shown for each one
/// rendered: 120 shown at 2x is a rendered frame every 16,666 us. 0: none.
/// The limit holds the rendered rate there, so the shown rate is steady
/// at the target once the rendered rate can reach it; below that it does
/// nothing.
#[cfg(any(test, feature = "fg-dlssg"))]
fn frame_limit_us(target: u32, shown: u32) -> u32 {
    if target == 0 || shown == 0 {
        return 0;
    }
    (1_000_000u64 * u64::from(shown) / u64::from(target)).min(u64::from(u32::MAX)) as u32
}

/// The token of the frame now ([`FrameMark`]), made if there is none
/// yet. `None` without frame generation.
#[cfg(feature = "fg-dlssg")]
fn frame_token() -> Option<*mut c_void> {
    frame_now().map(|(token, _)| token)
}

/// The token and index of the frame now ([`frame_token`]).
#[cfg(feature = "fg-dlssg")]
fn frame_now() -> Option<(*mut c_void, u32)> {
    if !fg_active() {
        return None;
    }
    let mut frame = FRAME.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(mark) = frame.as_ref() {
        return Some((mark.token as *mut c_void, mark.index));
    }
    let (token, index) = new_token(1)?;
    *frame = Some(FrameMark { token: token as usize, index });
    Some((token, index))
}

/// A token for frame `index`.
#[cfg(feature = "fg-dlssg")]
fn new_token(index: u32) -> Option<(*mut c_void, u32)> {
    let api = api()?;
    let mut token = null_mut();
    // SAFETY: the token is written by the call; the index is ours.
    let result = unsafe { (api.get_new_frame_token)(&mut token, &index) };
    (result == RESULT_OK && !token.is_null()).then_some((token, index))
}

/// The present of a frame is done: the next frame begins. Reflex paces
/// here (and holds the frame limit, [`frame_limit_us`]), at the start of
/// the frame before the title's next one is let go, and the simulation's
/// start is marked with the new frame's token.
#[cfg(feature = "fg-dlssg")]
fn next_frame(fg_api: &FgApi) {
    let index = FRAME.lock().unwrap_or_else(|e| e.into_inner()).as_ref().map_or(1, |m| m.index.wrapping_add(1).max(1));
    let Some((token, index)) = new_token(index) else {
        return;
    };
    // SAFETY: a token of the loaded interposer, for this frame.
    unsafe {
        let _ = (fg_api.reflex_sleep)(token);
        let _ = (fg_api.pcl_set_marker)(PCL_SIMULATION_START, token);
    }
    *FRAME.lock().unwrap_or_else(|e| e.into_inner()) = Some(FrameMark { token: token as usize, index });
    SUBMITTING.store(false, Ordering::Release);
}

/// The host submits title work: the first time in a frame, the
/// simulation's end and the render submission's start are marked
/// (`Host::submit`). A load and nothing else without frame generation,
/// or once marked.
#[cfg(feature = "fg-dlssg")]
pub(crate) fn render_submitting() {
    if SUBMITTING.load(Ordering::Acquire) || SUBMITTING.swap(true, Ordering::AcqRel) {
        return;
    }
    let (Some(fg_api), Some(token)) = (fg_api(), frame_token()) else {
        return;
    };
    // SAFETY: the frame's token.
    unsafe {
        let _ = (fg_api.pcl_set_marker)(PCL_SIMULATION_END, token);
        let _ = (fg_api.pcl_set_marker)(PCL_RENDER_SUBMIT_START, token);
    }
}

/// Clamp the frames to generate to the device cap: 2x means at most one
/// generated frame per real frame, and a device that reports a max of 0
/// generates none. Pure, so the unit test pins it.
#[cfg(feature = "fg-dlssg")]
fn clamp_frames(requested: u32, max: u32) -> u32 {
    requested.min(1).min(max)
}

struct Api {
    init: SlInit,
    shutdown: SlShutdown,
    is_feature_supported: SlIsFeatureSupported,
    set_feature_loaded: SlSetFeatureLoaded,
    evaluate_feature: SlEvaluateFeature,
    set_tag_for_frame: SlSetTagForFrame,
    set_constants: SlSetConstants,
    /// Read by step 6 (DLSS-G entry-point resolution); step 5 only
    /// stores it after resolving the DLSS functions once at load.
    #[allow(dead_code)]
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

/// Starts CUDA itself before the title runs, so the DLSS CUDA
/// reservation lands outside the title's address space
/// (`VICTORY_CUDA_PRELOAD=1`). With `VICTORY_FENCE_DLSS_START=1` and
/// CUDA unavailable, a large address-space reservation is held instead
/// while DLSS starts.
fn preload_cuda() {
    if !crate::tail::cuda_preload() { return; }
    static DONE: std::sync::Once = std::sync::Once::new();
    DONE.call_once(|| {
        // SAFETY: a plain system library load by name.
        let module = unsafe { LoadLibraryExW("nvcuda.dll".encode_utf16().chain([0]).collect::<Vec<_>>().as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        if module.is_null() {
            tracing::warn!("CUDA preload: nvcuda.dll not loaded");
            if crate::tail::fence_dlss_start() {
                use windows_sys::Win32::System::Memory::{MEM_RESERVE, PAGE_NOACCESS, VirtualAlloc};
                // SAFETY: a reservation only; no pages are committed.
                let held = unsafe { VirtualAlloc(null_mut(), 52usize << 30, MEM_RESERVE, PAGE_NOACCESS) };
                if held.is_null() { tracing::warn!("CUDA preload: address-space fence reservation failed"); }
                else { tracing::info!("CUDA preload: holding a 52 GiB address-space fence for DLSS start"); }
            }
            return;
        }
        // SAFETY: the driver library is loaded; cuInit is its documented entry.
        if let Some(init) = unsafe { GetProcAddress(module, c"cuInit".as_ptr().cast()) } {
            let init: unsafe extern "system" fn(u32) -> i32 = unsafe { std::mem::transmute(init) };
            // SAFETY: as above, with the driver's zero flags word.
            let rc = unsafe { init(0) };
            tracing::info!(rc, "CUDA preload: cuInit before the title");
        }
    });
}

/// Prepares DLSS at boot instead of in the first world frame
/// (`VICTORY_DLSS_WARM=1`).
pub fn warm_dlss() {
    if crate::tail::dlss_warm() { let _ = api(); }
}

fn load_api() -> Result<Api, String> {
    preload_cuda();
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
    let _ = INTERPOSER.set(module as usize);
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

/// `CreateDXGIFactory2` as `sl.interposer.dll` exports it.
#[cfg(feature = "fg-dlssg")]
type CreateFactory2 = unsafe extern "system" fn(u32, *const windows::core::GUID, *mut *mut c_void) -> HRESULT;

/// A DXGI factory made by the interposer, not by the system: the swap
/// chains it makes are Streamline's, so its Present is the one DLSS-G
/// generates frames in. A swap chain made by the system's factory (as the
/// presenter makes its plain one) is never seen by Streamline: with the
/// interposer loaded by hand rather than linked, only what is made through
/// its own `CreateDXGIFactory*` exports is managed (Streamline programming
/// guide, the sample that loads `sl.interposer.dll`). The device is told
/// with `slSetD3DDevice` ([`ensure_init`]).
#[cfg(feature = "fg-dlssg")]
pub(crate) fn proxy_factory() -> Result<windows::Win32::Graphics::Dxgi::IDXGIFactory2, String> {
    use windows::Win32::Graphics::Dxgi::IDXGIFactory2;
    api().ok_or("Streamline loader unavailable")?;
    let module = *INTERPOSER.get().ok_or("sl.interposer.dll is not loaded")?;
    // SAFETY: the interposer stays loaded for the run; a NUL-terminated
    // export name.
    let create = unsafe { GetProcAddress(module as _, c"CreateDXGIFactory2".as_ptr().cast()) }
        .ok_or("sl.interposer.dll is missing CreateDXGIFactory2")?;
    // SAFETY: the export has the system function's signature.
    let create = unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, CreateFactory2>(create) };
    let mut out = null_mut();
    // SAFETY: a plain factory creation; `out` receives an owned reference.
    let result = unsafe { create(0, &IDXGIFactory2::IID, &mut out) };
    if result.is_err() || out.is_null() {
        return Err(format!("the interposer's CreateDXGIFactory2 failed: {result:?}"));
    }
    // SAFETY: an owned IDXGIFactory2 the call returned.
    Ok(unsafe { IDXGIFactory2::from_raw(out) })
}

/// Configure the Streamline folder before the first use.
pub fn set_dir(dir: &Path) {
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
#[derive(Clone, Copy)]
pub struct SrResource {
    pub ptr: *mut c_void,
    pub state: u32,
}

/// Everything one DLSS SR evaluation needs, built from the title's
/// upscaling dispatch by the HLE. Resource order is the dispatch's:
/// 0 colour, 1 depth, 2 motion vectors, 3 exposure, 4 reactive mask,
/// 5 transparency mask, 6 output. Only 0, 1, 2, 3 and 6 are tagged —
/// the guide lists those five for DLSS; the reactive and transparency
/// masks are optional (the NGX path has the same opt-out behind
/// `VICTORY_DLSS_REACTIVE=0`).
pub struct SrInputs {
    pub list: *mut c_void,
    pub resources: [SrResource; 7],
    pub jitter: [f32; 2],
    pub motion_scale: [f32; 2],
    pub render_size: [u32; 2],
    pub upscale_size: [u32; 2],
    pub pre_exposure: f32,
    pub reset: bool,
    pub camera: [f32; 4],
}

struct SrState {
    mode: u32,
    /// (output size, mode) the options were last set for.
    options_set_for: Option<([u32; 2], u32)>,
}

/// The dispatch-to-present handoff for frame generation: the last SR
/// dispatch's Streamline frame token (it carries the frame index the
/// Reflex markers and the constants must agree on), its resources, and
/// its sizes. Written by `evaluate_sr` on every successful dispatch,
/// read by `present_fg`. The resources are title resources alive for
/// the frame; the tags built from them at present time are fresh.
#[cfg(feature = "fg-dlssg")]
#[derive(Clone, Copy)]
struct LastDispatch {
    token: *mut c_void,
    /// The frame it was tagged for ([`frame_now`]): a present of another
    /// frame (one without an upscaling dispatch) generates nothing.
    frame: u32,
    render_size: [u32; 2],
    /// The tagged depth, motion vectors and HUD-less colour's formats
    /// ([`TaggedResources::formats`]), for the DLSS-G options.
    formats: [u32; 3],
}

// SAFETY: the token and the resource pointers are opaque handles the
// title hands Streamline — our code never dereferences them, only
// passes them back to Streamline entry points — and the `LAST` mutex
// serializes the dispatch-to-present handoff. The struct still has to
// be Send + Sync for the static mutex to exist at all. Gated like the
// struct itself: the default build has no LastDispatch to impl for.
#[cfg(feature = "fg-dlssg")]
unsafe impl Send for LastDispatch {}
#[cfg(feature = "fg-dlssg")]
unsafe impl Sync for LastDispatch {}

#[cfg(feature = "fg-dlssg")]
static LAST: std::sync::Mutex<Option<LastDispatch>> = std::sync::Mutex::new(None);

/// Frame-generation state, armed by `start_fg`.
#[cfg(feature = "fg-dlssg")]
struct FgState {
    /// (colour size, motion-vector size, mode) the DLSS-G options were
    /// last set for.
    options_set_for: Option<([u32; 2], [u32; 2], u32)>,
    /// Frames DLSS-G actually presented since the last state read.
    frames_generated: u64,
    /// Whether the Reflex failure bit has been logged once already.
    reflex_failure_logged: bool,
    /// Whether a tagging failure has been logged once already.
    tag_failure_logged: bool,
}

#[cfg(feature = "fg-dlssg")]
static FG: std::sync::Mutex<Option<FgState>> = std::sync::Mutex::new(None);

/// Whether Streamline frame generation is armed (the present hook
/// routes here then).
#[cfg(feature = "fg-dlssg")]
pub(crate) fn fg_active() -> bool {
    FG.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// The frame generation the menu asks for now, as frames shown for
/// each one rendered: 0 (off) or 2 (2x, the only multiplier the
/// providers here generate). `u32::MAX`: the menu has not spoken yet,
/// and the start's own choice stands ([`fg_wanted`]).
static FG_WANTED: AtomicU32 = AtomicU32::new(u32::MAX);

/// Frames shown for each one rendered, as DLSS-G's state reported them
/// after the last present; 0 until it reports.
#[cfg(feature = "fg-dlssg")]
static FG_PER: AtomicU32 = AtomicU32::new(0);

/// What frame generation is asked for now: the menu's word once it has
/// spoken, else the start's (the launcher's `VICTORY_MENU_FRAMEGEN`
/// when it set one; `VICTORY_FRAMEGEN=1` on its own always meant 2x).
pub(crate) fn fg_wanted() -> u32 {
    match FG_WANTED.load(Ordering::Relaxed) {
        u32::MAX => match std::env::var("VICTORY_MENU_FRAMEGEN").as_deref() {
            Ok("0") => 0,
            Ok(_) => 2,
            Err(_) => {
                if crate::framegen::requested() {
                    2
                } else {
                    0
                }
            }
        },
        wanted => wanted,
    }
}

/// The menu's change of the frame generation: off, or 2x (asked for
/// more, 2x is what is generated: the providers here make one frame).
pub(crate) fn set_framegen(times: u32) {
    let times = if times == 0 { 0 } else { 2 };
    if FG_WANTED.swap(times, Ordering::Relaxed) != times {
        tracing::info!(times, "frame generation: the menu set the frames shown for each one rendered");
    }
}

/// Whether a change of the frame generation in the menu shows at once:
/// the provider is armed and presenting (it was asked for at the
/// start, so its swap chain and state are there to change).
pub(crate) fn framegen_live() -> bool {
    // DLSS-G: never at once. Its swap chain must be torn down and made
    // again whenever generation is switched on or off (DLSS-G programming
    // guide), which the presenter does not do in a run; the menu's change
    // is saved and applies at the next start.
    #[cfg(feature = "fg-dlssg")]
    {
        false
    }
    #[cfg(all(feature = "fg-ffx", not(feature = "fg-dlssg")))]
    {
        crate::framegen::proxy_live()
    }
    #[cfg(all(not(feature = "fg-ffx"), not(feature = "fg-dlssg")))]
    {
        false
    }
}

/// The frames shown for each one rendered, as the provider reports
/// them; 1 while it generates none or has not said yet.
pub(crate) fn shown_per_frame() -> u32 {
    if fg_wanted() == 0 {
        return 1;
    }
    #[cfg(feature = "fg-dlssg")]
    if fg_active() {
        return FG_PER.load(Ordering::Relaxed).max(1);
    }
    #[cfg(all(feature = "fg-ffx", not(feature = "fg-dlssg")))]
    if let Some((rendered, presented)) = crate::framegen::frame_rates()
        && rendered > 0.0
    {
        return (presented / rendered).round().max(1.0) as u32;
    }
    1
}

/// Whether `slInit` ran, and with the frame-generation features or
/// not. `slInit` runs once per process: the first caller fixes the
/// feature set, so a later caller that needs FG when init ran without
/// it fails instead of silently running without Reflex.
static INIT: std::sync::Mutex<Option<bool>> = std::sync::Mutex::new(None);

/// Run `slInit` (once) and register the D3D12 device. `fg` adds
/// DLSS-G, Reflex and PCL to the features to load; without it only
/// DLSS loads. Called by `start_sr` and by `start_fg`, whichever
/// runs first — the startup order is `start_sr` first (run.rs picks
/// the upscaler before the first swap chain), so the flag comes from
/// there in the normal flow.
fn ensure_init(fg: bool) -> Result<(), String> {
    let mut init = INIT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(with_fg) = *init {
        if fg && !with_fg {
            return Err(
                "Streamline was started without frame generation; restart with VICTORY_FRAMEGEN=1".into(),
            );
        }
        return Ok(());
    }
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
    let features: &[u32] = if fg {
        &[FEATURE_DLSS, FEATURE_DLSS_G, FEATURE_REFLEX, FEATURE_PCL]
    } else {
        &[FEATURE_DLSS]
    };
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
        flags: preference_flags(std::env::var_os("VICTORY_STREAMLINE_OTA").is_some_and(|v| v == "1")),
        features_to_load: features.as_ptr(),
        num_features_to_load: features.len() as u32,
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
    let result = unsafe { (api.set_d3d_device)(device.as_raw()) };
    if result != RESULT_OK {
        return Err(format!("slSetD3DDevice failed: {result}"));
    }
    *init = Some(fg);
    Ok(())
}

/// `slShutdown`, once, shared by the SR and FG shutdown paths: the
/// first one to run does the shutdown, the other just drops its state.
static SL_SHUT_DOWN: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn shutdown_sl() {
    if !SL_SHUT_DOWN.swap(true, std::sync::atomic::Ordering::AcqRel) && let Some(api) = api() {
        // SAFETY: Streamline was started by `ensure_init`.
        let _ = unsafe { (api.shutdown)() };
    }
}

static SR: std::sync::Mutex<Option<SrState>> = std::sync::Mutex::new(None);

/// Whether Streamline SR has started (the dispatch routes here then).
pub fn active() -> bool {
    SR.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

/// Start Streamline DLSS SR: `slInit` with DLSS as the only feature to
/// load (plus DLSS-G, Reflex and PCL when `fg` is true), register the
/// device, check support against the adapter LUID, and load the
/// feature. `quality` is the run's DLSS quality (0 performance, 1
/// balanced, 2 quality — the same values `FsrPreset::dlss_quality`
/// returns). Frame generation itself is armed by `start_fg`, called
/// from the swap-chain creation once a swap chain exists.
pub fn start_sr(quality: i32, fg: bool) -> Result<String, String> {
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
    ensure_init(fg)?;
    let device = crate::external::host_device().ok_or("there is no host GPU")?;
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

/// Stop Streamline SR: drop the state and `slShutdown` (once — the FG
/// path shares it). DLSS SR stops serving the title's upscaler after
/// this; the HLE falls back.
pub fn shutdown_sr() {
    let was_started = SR
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .is_some();
    if was_started {
        shutdown_sl();
    }
}

/// Resolve the frame-generation entry points after the FG features are
/// loaded. Runs once; a failure means the FG plugins are missing and
/// frame generation stays off (SR is unaffected).
#[cfg(feature = "fg-dlssg")]
fn fg_api() -> Option<&'static FgApi> {
    static FG_API: OnceLock<Option<FgApi>> = OnceLock::new();
    FG_API
        .get_or_init(|| {
            let api = api()?;
            let mut get_state = null_mut();
            let mut set_options = null_mut();
            let mut reflex_set_options = null_mut();
            let mut reflex_sleep = null_mut();
            let mut pcl_set_marker = null_mut();
            let resolve = |feature: u32, name: &std::ffi::CStr, out: &mut *mut c_void| unsafe {
                (api.get_feature_function)(feature, name.as_ptr(), out) == RESULT_OK
                    && !out.is_null()
            };
            // SAFETY: the feature functions are resolved from the loaded
            // interposer, and their signatures are the header's
            // (sl_dlss_g.h, sl_reflex.h, sl_pcl.h).
            unsafe {
                if !resolve(FEATURE_DLSS_G, c"slDLSSGGetState", &mut get_state)
                    || !resolve(FEATURE_DLSS_G, c"slDLSSGSetOptions", &mut set_options)
                    || !resolve(FEATURE_REFLEX, c"slReflexSetOptions", &mut reflex_set_options)
                    || !resolve(FEATURE_REFLEX, c"slReflexSleep", &mut reflex_sleep)
                    || !resolve(FEATURE_PCL, c"slPCLSetMarker", &mut pcl_set_marker)
                {
                    tracing::warn!(
                        "Streamline: a frame-generation entry point is missing; FG stays off"
                    );
                    return None;
                }
                Some(FgApi {
                    dlss_g_get_state: std::mem::transmute::<*const c_void, SlDlssGGetState>(
                        get_state,
                    ),
                    dlss_g_set_options: std::mem::transmute::<
                        *const c_void,
                        SlDlssGSetOptions,
                    >(set_options),
                    reflex_set_options: std::mem::transmute::<
                        *const c_void,
                        SlReflexSetOptions,
                    >(reflex_set_options),
                    reflex_sleep: std::mem::transmute::<*const c_void, SlReflexSleep>(
                        reflex_sleep,
                    ),
                    pcl_set_marker: std::mem::transmute::<*const c_void, SlPclSetMarker>(
                        pcl_set_marker,
                    ),
                })
            }
        })
        .as_ref()
}

/// Arm Streamline frame generation: `slInit` with the FG features (a
/// no-op when `start_sr` already ran with `fg`), load DLSS-G, Reflex
/// and PCL, and turn Reflex low-latency mode on. Called from the
/// swap-chain creation, once a swap chain exists. The DLSS-G options
/// themselves are set lazily on the first present, when the last
/// dispatch's sizes are known.
#[cfg(feature = "fg-dlssg")]
pub(crate) fn start_fg() -> Result<String, String> {
    if FG.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
        return Err("Streamline frame generation already started".into());
    }
    let api = api().ok_or("Streamline loader unavailable")?;
    ensure_init(true)?;
    for (feature, name) in [
        (FEATURE_DLSS_G, "DLSS-G"),
        (FEATURE_REFLEX, "Reflex"),
        (FEATURE_PCL, "PCL"),
    ] {
        // SAFETY: the feature is supported once its plugin loaded.
        let result = unsafe { (api.set_feature_loaded)(feature, true) };
        if result != RESULT_OK {
            return Err(format!("slSetFeatureLoaded({name}) failed: {result}"));
        }
    }
    let fg = fg_api().ok_or("Streamline frame-generation entry points unavailable")?;
    let limit = set_reflex(fg, true)?;
    *FG.lock().unwrap_or_else(|e| e.into_inner()) = Some(FgState {
        options_set_for: None,
        frames_generated: 0,
        reflex_failure_logged: false,
        tag_failure_logged: false,
    });
    Ok(match limit {
        0 => "Streamline DLSS-G 2x (Reflex low-latency, no frame limit)".into(),
        limit => format!(
            "Streamline DLSS-G 2x (Reflex low-latency; rendered frames held at {limit} us, {:.1} a second, for {} shown)",
            1e6 / f64::from(limit),
            fg_target()
        ),
    })
}

/// Reflex low-latency, with the frame limit for the presented target while
/// generating: the rendered rate is held at target / 2 (2x is all that is
/// generated here, [`clamp_frames`]). Not generating (the menu's off), no
/// limit: the rendered rate is the native one. The limit set, in us.
#[cfg(feature = "fg-dlssg")]
fn set_reflex(fg: &FgApi, generating: bool) -> Result<u32, String> {
    let limit = if generating { frame_limit_us(fg_target(), 2) } else { 0 };
    let options = ReflexOptions {
        base: Base::new(REFLEX_OPTIONS_GUID, 1),
        mode: REFLEX_MODE_LOW_LATENCY,
        frame_limit_us: limit,
        use_markers_to_optimize: false,
        virtual_key: 0,
        id_thread: 0,
    };
    // SAFETY: the options are complete; Reflex is loaded.
    let result = unsafe { (fg.reflex_set_options)(&options) };
    if result != RESULT_OK {
        return Err(format!("slReflexSetOptions failed: {result}"));
    }
    Ok(limit)
}

/// Stop Streamline frame generation: drop the FG state. `slShutdown`
/// runs here only when SR never started — otherwise the SR shutdown
/// owns it.
#[cfg(feature = "fg-dlssg")]
pub fn shutdown_fg() {
    let was_started = FG
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
        .is_some();
    if was_started && !active() {
        shutdown_sl();
    }
}

/// No frame generation in this build: the HLE shutdown call is a
/// no-op here.
#[cfg(not(feature = "fg-dlssg"))]
pub fn shutdown_fg() {}

/// Present one frame through Streamline DLSS-G, called from
/// `framegen::present` in a `fg-dlssg` build. The presenter's own
/// `frame`/`token` are not used: the Streamline frame identity is the
/// last dispatch's token from `LAST`, which is also the token the
/// constants were set with, so the Reflex markers carry the frame
/// index the constants expect. A present with no dispatch since the
/// previous present reuses the same tags — the same frame re-presented
/// (occlusion/resize), not a new frame. The menu's off/on
/// ([`fg_wanted`]) is read at each present: off sets the DLSS-G
/// options with the mode off and presents plain until on is asked
/// again.
///
/// Order per the DLSS-G guide: the frame's inputs were tagged on its
/// upscaling dispatch's list; mark the submission's end and PresentStart,
/// Present, mark PresentEnd, read the DLSS-G state for the status and
/// the generated-frame count, then start the next frame (`slReflexSleep`
/// paces there). Any step failing falls back to a plain
/// Present for that frame; a failed `slDLSSGSetOptions` disables FG
/// for the run. `slReflexSleep` failing is best-effort pacing and
/// never blocks the present. The FG state is locked only for short
/// reads and writes, never across a Streamline call, so no path
/// re-locks it while holding it.
#[cfg(feature = "fg-dlssg")]
pub(crate) fn present_fg(
    swap_chain: &IDXGISwapChain3,
    _frame: u64,
    _token: Option<u64>,
    allow_generation: bool,
) -> HRESULT {
    let status = present_frame(swap_chain, allow_generation);
    // Every present ends the frame, generated or plain, so the next one
    // starts with its own token, paced (`next_frame`).
    if fg_active()
        && let Some(fg_api) = fg_api()
    {
        next_frame(fg_api);
    }
    status
}

/// [`present_fg`]'s present of the frame now.
#[cfg(feature = "fg-dlssg")]
fn present_frame(swap_chain: &IDXGISwapChain3, allow_generation: bool) -> HRESULT {
    // SAFETY: the caller holds the presenter and has submitted the back
    // buffer; this is the same call the direct path makes.
    let plain = || unsafe { swap_chain.Present(0, DXGI_PRESENT(0)) };
    if !allow_generation || !fg_active() {
        return plain();
    }
    let Some(fg_api) = fg_api() else {
        return plain();
    };
    let Some(last) = LAST
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .copied()
    else {
        return plain();
    };
    let viewport = ViewportHandle {
        base: Base::new(VIEWPORT_GUID, 1),
        value: 0,
    };
    // The swap chain's own description: back-buffer size, count, format.
    // SAFETY: a live swap chain. A failed query means FG cannot set its
    // options, so the frame goes out plain instead.
    let Ok(desc) = (unsafe { swap_chain.GetDesc() }) else {
        return plain();
    };
    let color_size = [desc.BufferDesc.Width, desc.BufferDesc.Height];
    // The frame's inputs were tagged on its upscaling dispatch's list, with
    // its token ([`evaluate_sr`], [`frame_inputs`]): nothing is tagged here.
    // A frame without that dispatch (a load screen, a menu the title does
    // not upscale) has no inputs, and goes out plain.
    if frame_now().map(|(_, frame)| frame) != Some(last.frame) {
        let mut fg = FG.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(fg) = fg.as_mut()
            && !fg.tag_failure_logged
        {
            fg.tag_failure_logged = true;
            tracing::info!("Streamline FG: a frame without an upscaling dispatch is presented plain");
        }
        return plain();
    }
    // The menu's word for this present: on (2x) or off, changed while
    // the title runs. The options are set again when it (or the sizes)
    // changes, with the mode it asks for.
    let mode = if fg_wanted() == 0 { DLSSG_MODE_OFF } else { DLSSG_MODE_ON };
    let options_set_for = FG
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|fg| fg.options_set_for);
    if options_set_for != Some((color_size, last.render_size, mode)) {
        let mut state = DlssGState {
            base: Base::new(DLSSG_STATE_GUID, 4),
            estimated_vram_usage_in_bytes: 0,
            status: 0,
            min_width_or_height: 0,
            num_frames_actually_presented: 0,
            num_frames_to_generate_max: 0,
            b_reserved4: BOOLEAN_INVALID,
            b_is_vsync_support_available: BOOLEAN_INVALID,
            inputs_processing_completion_fence: null_mut(),
            last_present_inputs_processing_completion_fence_value: 0,
            b_is_dynamic_mfg_supported: BOOLEAN_INVALID,
        };
        // SAFETY: the state is written by the call; the options are
        // null for a pure state read, as the header allows.
        let result = unsafe { (fg_api.dlss_g_get_state)(&viewport, &mut state, null()) };
        if result != RESULT_OK {
            tracing::warn!("Streamline FG: slDLSSGGetState failed: {result}; FG off");
            *FG.lock().unwrap_or_else(|e| e.into_inner()) = None;
            return plain();
        }
        let frames = clamp_frames(1, state.num_frames_to_generate_max);
        if mode == DLSSG_MODE_ON && frames == 0 {
            tracing::warn!("Streamline FG: this device reports numFramesToGenerateMax 0; FG off");
            *FG.lock().unwrap_or_else(|e| e.into_inner()) = None;
            return plain();
        }
        let options = DlssGOptions {
            base: Base::new(DLSSG_OPTIONS_GUID, 5),
            mode,
            num_frames_to_generate: if mode == DLSSG_MODE_ON { frames } else { 0 },
            flags: 0,
            dynamic_res_width: 0,
            dynamic_res_height: 0,
            num_back_buffers: desc.BufferCount,
            mvec_depth_width: last.render_size[0],
            mvec_depth_height: last.render_size[1],
            color_width: color_size[0],
            color_height: color_size[1],
            color_buffer_format: desc.BufferDesc.Format.0 as u32,
            mvec_buffer_format: last.formats[1],
            depth_buffer_format: last.formats[0],
            hud_less_buffer_format: last.formats[2],
            ui_buffer_format: 0,
            on_error_callback: null(),
            b_reserved15: BOOLEAN_INVALID,
            queue_parallelism_mode: 0,
            enable_user_interface_recomposition: BOOLEAN_FALSE,
            dynamic_target_frame_rate: 0.0,
        };
        // SAFETY: the options are complete for this viewport.
        let result = unsafe { (fg_api.dlss_g_set_options)(&viewport, &options) };
        if result != RESULT_OK {
            tracing::warn!("Streamline FG: slDLSSGSetOptions failed: {result}; FG off");
            *FG.lock().unwrap_or_else(|e| e.into_inner()) = None;
            return plain();
        }
        let max = state.num_frames_to_generate_max;
        if let Some(fg) = FG
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
        {
            fg.options_set_for = Some((color_size, last.render_size, mode));
        }
        // The frame limit only holds while generating: off, the rendered
        // rate is the native one, unheld.
        if let Err(reason) = set_reflex(fg_api, mode == DLSSG_MODE_ON) {
            tracing::warn!(%reason, "Streamline FG: the Reflex frame limit was not changed");
        }
        if mode == DLSSG_MODE_ON {
            tracing::info!(
                "Streamline FG: DLSS-G on, generating {frames} frame(s) per real frame (device max {max})"
            );
        } else {
            tracing::info!("Streamline FG: DLSS-G off (asked with the menu)");
        }
    }
    if mode == DLSSG_MODE_OFF {
        return plain();
    }
    // (Reflex paces at the start of each frame, [`next_frame`], not here
    // before the present, where a wait would only add latency.)
    // The frame's submission, then its present, all with its token (a
    // frame whose submissions the lane never marked is marked here first,
    // so the sequence stays whole).
    if !SUBMITTING.swap(true, Ordering::AcqRel) {
        // SAFETY: the token is the dispatch's, alive for this frame.
        unsafe {
            let _ = (fg_api.pcl_set_marker)(PCL_SIMULATION_END, last.token);
            let _ = (fg_api.pcl_set_marker)(PCL_RENDER_SUBMIT_START, last.token);
        }
    }
    // SAFETY: the token is the dispatch's, alive for this frame.
    unsafe {
        let _ = (fg_api.pcl_set_marker)(PCL_RENDER_SUBMIT_END, last.token);
        let _ = (fg_api.pcl_set_marker)(PCL_PRESENT_START, last.token);
    }
    let status = plain();
    // SAFETY: the token is the dispatch's, alive for this frame.
    let _ = unsafe { (fg_api.pcl_set_marker)(PCL_PRESENT_END, last.token) };
    let mut state = DlssGState {
        base: Base::new(DLSSG_STATE_GUID, 4),
        estimated_vram_usage_in_bytes: 0,
        status: 0,
        min_width_or_height: 0,
        num_frames_actually_presented: 0,
        num_frames_to_generate_max: 0,
        b_reserved4: BOOLEAN_INVALID,
        b_is_vsync_support_available: BOOLEAN_INVALID,
        inputs_processing_completion_fence: null_mut(),
        last_present_inputs_processing_completion_fence_value: 0,
        b_is_dynamic_mfg_supported: BOOLEAN_INVALID,
    };
    // SAFETY: the state is written by the call.
    if unsafe { (fg_api.dlss_g_get_state)(&viewport, &mut state, null()) } == RESULT_OK
        && let Some(fg) = FG
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
    {
        fg.frames_generated += state.num_frames_actually_presented as u64;
        FG_PER.store(state.num_frames_actually_presented.max(1), Ordering::Relaxed);
        if state.status & DLSSG_STATUS_FAIL_REFLEX != 0 && !fg.reflex_failure_logged {
            fg.reflex_failure_logged = true;
            tracing::warn!("Streamline FG: DLSS-G reports Reflex not detected at runtime");
        }
    }
    status
}

/// A frame's constants from the title's upscaling dispatch. The matrices
/// are identity — see the module doc. The vectors come from the dispatch's
/// 4-float camera (position in the first three); the rest is unknown and
/// marked so.
fn constants_of(jitter: [f32; 2], motion_scale: [f32; 2], reset: bool, camera: [f32; 4]) -> Constants {
    Constants {
        base: Base::new(CONSTANTS_GUID, 2),
        camera_view_to_clip: IDENTITY_MATRIX,
        clip_to_camera_view: IDENTITY_MATRIX,
        clip_to_lens_clip: IDENTITY_MATRIX,
        clip_to_prev_clip: IDENTITY_MATRIX,
        prev_clip_to_clip: IDENTITY_MATRIX,
        jitter_offset: jitter,
        mvec_scale: motion_scale,
        camera_pinhole_offset: [0.0, 0.0],
        camera_pos: [camera[0], camera[1], camera[2]],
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
        reset: if reset { BOOLEAN_TRUE } else { BOOLEAN_FALSE },
        orthographic_projection: BOOLEAN_FALSE,
        motion_vectors_dilated: BOOLEAN_FALSE,
        motion_vectors_jittered: BOOLEAN_FALSE,
        min_relative_linear_depth_object_separation: 40.0,
    }
}

/// DLSS-G's inputs from the title's upscaling dispatch when Streamline
/// DLSS SR does not serve it: FSR on the host, or the title's own
/// FidelityFX upscaler observed (`victory-hle` `record_framegen`, through
/// `framegen::prepare`). Frame generation then needs no DLSS SR, and runs
/// on the title's own rendering at the title's own resolution. The frame's
/// constants are set with its token ([`frame_token`]); depth and motion
/// vectors are kept for the present's tags ([`present_fg`]). With
/// Streamline SR serving, its evaluation does this ([`evaluate_sr`]).
#[cfg(feature = "fg-dlssg")]
#[allow(clippy::too_many_arguments)]
pub(crate) fn frame_inputs(
    list: *mut c_void,
    depth: SrResource,
    motion: SrResource,
    jitter: [f32; 2],
    motion_scale: [f32; 2],
    render_size: [u32; 2],
    reset: bool,
    camera: [f32; 4],
) {
    if !fg_active() || active() || list.is_null() || depth.ptr.is_null() || motion.ptr.is_null() {
        return;
    }
    let (Some(api), Some((token, frame))) = (api(), frame_now()) else {
        return;
    };
    let viewport = ViewportHandle {
        base: Base::new(VIEWPORT_GUID, 1),
        value: 0,
    };
    let one_if_zero = |v: f32| if v == 0.0 { 1.0 } else { v };
    let constants = constants_of(jitter, motion_scale.map(one_if_zero), reset, camera);
    // SAFETY: the constants are complete for this frame and viewport.
    let result = unsafe { (api.set_constants)(&constants, token, &viewport) };
    if result != RESULT_OK {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| tracing::warn!("Streamline FG: slSetConstants failed: {result}; this frame is presented plain"));
        return;
    }
    let tagged = match build_fg_tags(depth, motion) {
        Ok(tagged) => tagged,
        Err(reason) => {
            static SAID: std::sync::Once = std::sync::Once::new();
            SAID.call_once(|| tracing::warn!(%reason, "Streamline FG: tagging failed; frames are presented plain"));
            return;
        }
    };
    // SAFETY: the tags describe the dispatch's resources in their states
    // on `list`, open for recording; Streamline copies them on it.
    let result = unsafe {
        (api.set_tag_for_frame)(token, &viewport, tagged.tags.as_ptr(), tagged.tags.len() as u32, list)
    };
    if result != RESULT_OK {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| tracing::warn!("Streamline FG: slSetTagForFrame failed: {result}; frames are presented plain"));
        return;
    }
    static FIRST: std::sync::Once = std::sync::Once::new();
    FIRST.call_once(|| {
        tracing::info!(?render_size, "Streamline FG: DLSS-G takes depth and motion vectors from the title's upscaling, without DLSS SR")
    });
    *LAST.lock().unwrap_or_else(|e| e.into_inner()) =
        Some(LastDispatch { token, frame, render_size, formats: tagged.formats });
}

/// Build a Streamline `Resource` for a title resource. The description
/// comes from the resource itself (`GetDesc`), not the dispatch's
/// compact description, so width, height and format are authoritative.
fn to_resource(ptr: *mut c_void, state: u32) -> Result<Resource, String> {
    if ptr.is_null() {
        return Err("a tagged resource is null".into());
    }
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
pub fn evaluate_sr(inputs: &SrInputs) -> Result<(), String> {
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
    // The frame's token; the same token is used by the constants, the
    // tags and the evaluation below. With frame generation, the frame's
    // own (its Reflex markers carry it too, [`frame_token`]); else a
    // fresh one for this dispatch.
    #[cfg(feature = "fg-dlssg")]
    let framed = frame_token();
    #[cfg(not(feature = "fg-dlssg"))]
    let framed: Option<*mut c_void> = None;
    let token = match framed {
        Some(token) => token,
        None => {
            let mut token: *mut c_void = null_mut();
            // SAFETY: the token is written by the call.
            let result = unsafe { (api.get_new_frame_token)(&mut token, null()) };
            if result != RESULT_OK {
                return Err(format!("slGetNewFrameToken failed: {result}"));
            }
            token
        }
    };
    let constants = constants_of(inputs.jitter, inputs.motion_scale, inputs.reset, inputs.camera);
    // SAFETY: the constants are complete for this frame and viewport.
    let result = unsafe { (api.set_constants)(&constants, token, &viewport) };
    if result != RESULT_OK {
        return Err(format!("slSetConstants failed: {result}"));
    }
    // The five tags, in the guide's order and lifecycles. The resources
    // live in a Box so the tags' pointers into them stay valid when the
    // struct moves — building the tags over a stack array and returning
    // both would leave dangling pointers after the move.
    let tagged = build_tags(&inputs.resources)?;
    // SAFETY: the tags describe the dispatch's own resources, alive
    // for the evaluation; the token and viewport match the constants.
    let result = unsafe {
        (api.set_tag_for_frame)(
            token,
            &viewport,
            tagged.tags.as_ptr(),
            tagged.tags.len() as u32,
            inputs.list,
        )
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
    // The dispatch-to-present handoff for frame generation: the frame's
    // token, its tags already set on this list (no present-time tags: a
    // volatile tag needs the list it is valid on), and their formats for
    // the DLSS-G options. Step 6 reads it in `present_fg`.
    // Only a `fg-dlssg` build keeps it — other builds never present
    // through Streamline.
    #[cfg(feature = "fg-dlssg")]
    {
        if let Some((now, frame)) = frame_now()
            && now == token
        {
            *LAST.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(LastDispatch { token, frame, render_size: inputs.render_size, formats: tagged.formats });
        }
    }
    Ok(())
}

/// The five DLSS tags in the guide's order and lifecycles, built from
/// the dispatch's resources: colour in, colour out, depth (held until
/// present), motion vectors, exposure (a 1x1 extent). Shared by the SR
/// evaluation and the frame-generation present, so both tag the same
/// resources the same way. The resources live in a `Box`: the tags hold
/// raw pointers into them, and moving the box never moves the heap
/// array, so the pointers stay valid for the struct's lifetime.
struct TaggedResources {
    // Owns the heap array the tags point into; never read, only kept
    // alive for the tags' lifetime (the formats are copied out first).
    #[allow(dead_code)]
    resources: Box<[Resource]>,
    tags: Vec<ResourceTag>,
    /// The tagged depth, motion vectors and HUD-less colour's formats, for
    /// the DLSS-G options; 0 where nothing is tagged.
    #[cfg_attr(not(feature = "fg-dlssg"), allow(dead_code))]
    formats: [u32; 3],
}

/// Depth's lifecycle in the DLSS tags: held until the present for DLSS SR
/// alone; volatile with frame generation, which reads it at the present,
/// when its state is not the one tagged on the dispatch's list.
fn depth_lifecycle() -> u32 {
    #[cfg(feature = "fg-dlssg")]
    if fg_active() {
        return LIFECYCLE_ONLY_VALID_NOW;
    }
    LIFECYCLE_VALID_UNTIL_PRESENT
}

fn build_tags(src: &[SrResource; 7]) -> Result<TaggedResources, String> {
    let mut built = [None, None, None, None, None, None, None];
    for (i, slot) in built.iter_mut().enumerate() {
        *slot = Some(to_resource(src[i].ptr, src[i].state)?);
    }
    let resources: Box<[Resource]> = Box::new(built.map(|r| r.unwrap()));
    let tags = vec![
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
            lifecycle: depth_lifecycle(),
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
    let formats = [resources[1].native_format, resources[2].native_format, resources[0].native_format];
    Ok(TaggedResources { resources, tags, formats })
}

/// DLSS-G's own tags when no DLSS SR evaluation tagged the frame
/// ([`frame_inputs`]): depth and motion vectors, the two it requires, both
/// volatile — tagged on the dispatch's list in their states there, and
/// copied by Streamline, since their states at the present are not known.
#[cfg(feature = "fg-dlssg")]
fn build_fg_tags(depth: SrResource, motion: SrResource) -> Result<TaggedResources, String> {
    let resources: Box<[Resource]> = Box::new([to_resource(depth.ptr, depth.state)?, to_resource(motion.ptr, motion.state)?]);
    let tag = |i: usize, buffer_type: u32| ResourceTag {
        base: Base::new(RESOURCE_TAG_GUID, 1),
        resource: &resources[i] as *const Resource as *mut Resource,
        buffer_type,
        lifecycle: LIFECYCLE_ONLY_VALID_NOW,
        extent: Extent::default(),
    };
    let tags = vec![tag(0, BUFFER_DEPTH), tag(1, BUFFER_MOTION_VECTORS)];
    let formats = [resources[0].native_format, resources[1].native_format, 0];
    Ok(TaggedResources { resources, tags, formats })
}

#[cfg(test)]
mod preference_tests {
    use super::*;

    #[test]
    fn nothing_is_downloaded_unless_asked_for() {
        let packaged = preference_flags(false);
        assert_eq!(packaged & (PREFERENCE_ALLOW_OTA | PREFERENCE_LOAD_DOWNLOADED_PLUGINS), 0);
        assert_eq!(packaged & (1 << 7), 1 << 7, "frame-based tagging stays on");
        assert_eq!(packaged & 1, 1, "command-list state tracking stays off");
        assert_eq!(preference_flags(true), packaged | (1 << 3) | (1 << 6));
    }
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
        let error = start_sr(3, false).unwrap_err();
        assert!(error.contains("quality 3"), "{error}");
    }

    #[test]
    #[cfg(feature = "fg-dlssg")]
    fn clamp_frames_caps_at_two_x_and_zero() {
        // 2x means at most one generated frame per real frame; a device
        // that reports a max of 0 generates none.
        assert_eq!(clamp_frames(1, 1), 1);
        assert_eq!(clamp_frames(1, 5), 1);
        assert_eq!(clamp_frames(3, 1), 1);
        assert_eq!(clamp_frames(1, 0), 0);
        assert_eq!(clamp_frames(0, 5), 0);
    }

    #[test]
    #[cfg(feature = "fg-dlssg")]
    fn fg_struct_layout_matches_the_headers() {
        // The Streamline headers pin the field order; `#[repr(C)]`
        // supplies the padding. These offsets are the C++ layout, so a
        // wrong field order fails here instead of silently misbehaving
        // on the desktop.
        assert_eq!(std::mem::offset_of!(ReflexOptions, mode), 32);
        assert_eq!(std::mem::offset_of!(ReflexOptions, frame_limit_us), 36);
        assert_eq!(std::mem::offset_of!(ReflexOptions, virtual_key), 42);
        assert_eq!(std::mem::offset_of!(ReflexOptions, id_thread), 44);
        assert_eq!(std::mem::offset_of!(DlssGOptions, mode), 32);
        assert_eq!(std::mem::offset_of!(DlssGOptions, num_frames_to_generate), 36);
        assert_eq!(std::mem::offset_of!(DlssGOptions, color_width), 64);
        assert_eq!(std::mem::offset_of!(DlssGOptions, ui_buffer_format), 88);
        assert_eq!(std::mem::offset_of!(DlssGOptions, on_error_callback), 96);
        assert_eq!(
            std::mem::offset_of!(DlssGOptions, dynamic_target_frame_rate),
            116
        );
        assert_eq!(std::mem::size_of::<DlssGOptions>(), 120);
        assert_eq!(
            std::mem::offset_of!(DlssGState, estimated_vram_usage_in_bytes),
            32
        );
        assert_eq!(std::mem::offset_of!(DlssGState, status), 40);
        assert_eq!(
            std::mem::offset_of!(DlssGState, num_frames_to_generate_max),
            52
        );
        assert_eq!(
            std::mem::offset_of!(DlssGState, inputs_processing_completion_fence),
            64
        );
        assert_eq!(
            std::mem::offset_of!(DlssGState, b_is_dynamic_mfg_supported),
            80
        );
        assert_eq!(std::mem::size_of::<DlssGState>(), 88);
    }

    #[test]
    fn a_generated_120_holds_rendered_frames_at_60() {
        assert_eq!(frame_limit_us(120, 2), 16_666);
        assert_eq!(frame_limit_us(144, 2), 13_888);
        assert_eq!(frame_limit_us(0, 2), 0, "no cap");
        assert_eq!(frame_limit_us(120, 0), 0);
        assert_eq!(frame_limit_us(1, 2), 2_000_000);
    }

    #[test]
    #[cfg(feature = "fg-dlssg")]
    fn the_dlss_g_toggle_applies_at_the_next_start() {
        // Switching DLSS-G on or off needs its swap chain made again;
        // the menu saves the change instead of applying it in the run,
        // and the interface stays in the frame DLSS-G presents.
        assert!(!framegen_live());
        assert!(!crate::framegen::separate_ui());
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
