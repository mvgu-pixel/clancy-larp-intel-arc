//! Intel XeSS Super Resolution in place of the title's FidelityFX upscaler:
//! the fourth answer of [`crate::dlss`], beside DLSS, FSR and DittoSR.
//!
//! The title's FidelityFX descriptions carry what XeSS takes (colour, depth,
//! motion vectors, an optional 1x1 exposure texture, the output, the jitter,
//! the motion vectors' scale, the render size and a reset), so a dispatch is
//! an `xessD3D12Execute` recorded into the title's host list where the
//! dispatch stands, as a DLSS evaluation is; the jitter and phase-count
//! queries are answered as FSR answers them ([`crate::dlss::query`]).
//!
//! An XeSS context is made for an output size, a quality setting and the
//! initialisation flags, and initialised once (a blocking call that builds
//! its pipelines). A title context keeps the XeSS context made for the sizes
//! and inputs its dispatches ask; when they change, a new one is made and the
//! old one is released once every host list that recorded it has run
//! ([`crate::host::HostList::hold`]), never re-initialised while a list may
//! still use it. The quality setting is the one whose range of input sizes
//! (`xessGetOptimalInputResolution`) holds the render size the layer asks the
//! title for ([`crate::dlss::render_size`]); the input size of each dispatch
//! is the title's render size.
//!
//! `libxess.dll` is Intel's (the XeSS SDK, signed by Intel), loaded from
//! `CLANCY_XESS_PATH` or the `xess` folder beside `clancy.exe`, by function
//! pointer: nothing of Intel's is part of this program. XeSS runs on any
//! card with Shader Model 6.4; on Intel Arc it uses the XMX units.

use std::ffi::{CStr, c_void};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

use windows::core::Interface;

use crate::object::This;

// `xess.h`.
const SUCCESS: i32 = 0;
const QUALITY_ULTRA_PERFORMANCE: i32 = 100;
const QUALITY_PERFORMANCE: i32 = 101;
const QUALITY_BALANCED: i32 = 102;
const QUALITY_QUALITY: i32 = 103;
const QUALITY_ULTRA_QUALITY: i32 = 104;
const QUALITY_ULTRA_QUALITY_PLUS: i32 = 105;
const QUALITY_AA: i32 = 106;
const INIT_HIGH_RES_MV: u32 = 1 << 0;
const INIT_INVERTED_DEPTH: u32 = 1 << 1;
const INIT_EXPOSURE_SCALE_TEXTURE: u32 = 1 << 2;
const INIT_LDR_INPUT_COLOR: u32 = 1 << 6;
const INIT_JITTERED_MV: u32 = 1 << 7;
const INIT_ENABLE_AUTOEXPOSURE: u32 = 1 << 8;

// FidelityFX create flags the title's context carries (`ffx_upscale.h`).
const FFX_HDR: u32 = 1 << 0;
const FFX_DISPLAY_RESOLUTION_MV: u32 = 1 << 1;
const FFX_MV_JITTERED: u32 = 1 << 2;
const FFX_DEPTH_INVERTED: u32 = 1 << 3;
const FFX_AUTO_EXPOSURE: u32 = 1 << 5;
const FFX_OK: u32 = 0;
const FFX_ERROR: u32 = 1;

/// `xess_2d_t`.
#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct Size {
    x: u32,
    y: u32,
}

/// `xess_version_t`.
#[repr(C)]
#[derive(Default)]
struct Version {
    major: u16,
    minor: u16,
    patch: u16,
    reserved: u16,
}

/// `xess_d3d12_init_params_t` (packed to 8, as the natural layout).
#[repr(C)]
struct InitParams {
    output: Size,
    quality: i32,
    flags: u32,
    creation_node_mask: u32,
    visible_node_mask: u32,
    temp_buffer_heap: *mut c_void,
    buffer_heap_offset: u64,
    temp_texture_heap: *mut c_void,
    texture_heap_offset: u64,
    pipeline_library: *mut c_void,
}

/// `xess_d3d12_execute_params_t`.
#[repr(C)]
struct ExecuteParams {
    color: *mut c_void,
    velocity: *mut c_void,
    depth: *mut c_void,
    exposure_scale: *mut c_void,
    responsive_mask: *mut c_void,
    output: *mut c_void,
    jitter: [f32; 2],
    exposure_scale_value: f32,
    reset_history: u32,
    input: Size,
    color_base: Size,
    motion_vector_base: Size,
    depth_base: Size,
    responsive_mask_base: Size,
    reserved0: Size,
    output_base: Size,
    descriptor_heap: *mut c_void,
    descriptor_heap_offset: u32,
}

type Handle = *mut c_void;

/// The SDK's exports this module calls.
struct Api {
    create: unsafe extern "C" fn(device: *mut c_void, out: *mut Handle) -> i32,
    init: unsafe extern "C" fn(h: Handle, params: *const InitParams) -> i32,
    execute: unsafe extern "C" fn(h: Handle, list: *mut c_void, params: *const ExecuteParams) -> i32,
    destroy: unsafe extern "C" fn(h: Handle) -> i32,
    optimal: unsafe extern "C" fn(h: Handle, output: *const Size, quality: i32, optimal: *mut Size, min: *mut Size, max: *mut Size) -> i32,
    set_velocity_scale: unsafe extern "C" fn(h: Handle, x: f32, y: f32) -> i32,
}

static API: OnceLock<Api> = OnceLock::new();
static VERSION: OnceLock<String> = OnceLock::new();
/// `CLANCY_XESS_JITTER=negate`: the jitter passed with its sign turned.
static NEGATE_JITTER: AtomicBool = AtomicBool::new(false);

/// One call into the SDK at a time.
fn lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether XeSS can answer in this run ([`prepare`] said it is ready).
pub fn ready() -> bool {
    API.get().is_some()
}

/// The SDK's version, once loaded.
pub(crate) fn version() -> Option<String> {
    VERSION.get().cloned()
}

/// The folder `libxess.dll` is looked for in.
fn folder() -> Option<std::path::PathBuf> {
    if let Ok(dir) = std::env::var("CLANCY_XESS_PATH")
        && !dir.trim().is_empty()
    {
        return Some(std::path::PathBuf::from(dir.trim()));
    }
    std::env::current_exe().ok()?.parent().map(|p| p.join("xess"))
}

/// What an SDK result code means (`xess.h`).
fn result_text(code: i32) -> &'static str {
    match code {
        1 => "warning: nonexisting folder",
        2 => "warning: old driver",
        0 => "success",
        -1 => "unsupported device",
        -2 => "unsupported driver",
        -3 => "uninitialized",
        -4 => "invalid argument",
        -5 => "device out of memory",
        -6 => "device error",
        -7 => "not implemented",
        -8 => "invalid context",
        -9 => "operation in progress",
        -10 => "unsupported",
        -11 => "cannot load library",
        -12 => "wrong call order",
        _ => "unknown error",
    }
}

/// Loads `libxess.dll` and makes sure the host device takes XeSS (a context made and
/// destroyed), before the title runs. Ok: the line to print; Err: why XeSS is not used.
// (Each export goes to the field of its signature: the field names the type.)
#[allow(clippy::missing_transmute_annotations)]
pub fn prepare() -> Result<String, String> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW};
    let host = crate::host::host().ok_or("no host D3D12 device")?;
    let dir = folder().ok_or("no folder for libxess.dll")?;
    let path = dir.join("libxess.dll");
    if !path.is_file() {
        return Err(format!("no {}", path.display()));
    }
    let wide: Vec<u16> = path.as_os_str().to_string_lossy().encode_utf16().chain([0]).collect();
    // SAFETY: a terminated path.
    let module = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH) };
    if module.is_null() {
        return Err(format!("{} could not be loaded", path.display()));
    }
    let find = |name: &CStr| -> Result<usize, String> {
        // SAFETY: a loaded module and a terminated name.
        unsafe { GetProcAddress(module, name.as_ptr().cast()) }
            .map(|f| f as usize)
            .ok_or_else(|| format!("libxess.dll has no {}", name.to_string_lossy()))
    };
    macro_rules! f {
        ($n:literal) => {
            // SAFETY: the SDK's export of the field's signature (`xess.h`, `xess_d3d12.h`).
            unsafe { std::mem::transmute::<usize, _>(find($n)?) }
        };
    }
    let get_version: unsafe extern "C" fn(*mut Version) -> i32 = f!(c"xessGetVersion");
    let mut v = Version::default();
    // SAFETY: room for the answer.
    let version = if unsafe { get_version(&mut v) } == SUCCESS { format!("{}.{}.{}", v.major, v.minor, v.patch) } else { "unknown".to_owned() };
    let api = Api {
        create: f!(c"xessD3D12CreateContext"),
        init: f!(c"xessD3D12Init"),
        execute: f!(c"xessD3D12Execute"),
        destroy: f!(c"xessDestroyContext"),
        optimal: f!(c"xessGetOptimalInputResolution"),
        set_velocity_scale: f!(c"xessSetVelocityScale"),
    };
    // A context made and destroyed: the device and driver take XeSS.
    let mut probe: Handle = std::ptr::null_mut();
    // SAFETY: the live host device and an out pointer.
    let made = unsafe { (api.create)(host.device.as_raw(), &mut probe) };
    if made < SUCCESS || probe.is_null() {
        return Err(format!("XeSS {version} refuses this device ({})", result_text(made)));
    }
    // SAFETY: the context just made, used by nothing.
    unsafe { (api.destroy)(probe) };
    NEGATE_JITTER.store(
        std::env::var("CLANCY_XESS_JITTER").is_ok_and(|v| v.trim().eq_ignore_ascii_case("negate")),
        Relaxed,
    );
    let _ = VERSION.set(version.clone());
    let _ = API.set(api);
    Ok(format!(
        "XeSS {version} from {}{}{}",
        path.display(),
        if made > SUCCESS { format!(" ({})", result_text(made)) } else { String::new() },
        if NEGATE_JITTER.load(Relaxed) { ", jitter negated (CLANCY_XESS_JITTER=negate)" } else { "" }
    ))
}

/// What an XeSS context is made for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Key {
    output: Size,
    render: Size,
    flags: u32,
}

/// An XeSS context, initialised. Destroyed when the last share goes: the
/// title context's, and each host list's that recorded it, let go once it has run.
struct Made {
    handle: usize,
    key: Key,
    quality: i32,
}

impl Drop for Made {
    fn drop(&mut self) {
        let Some(api) = API.get() else { return };
        let _held = lock();
        // SAFETY: a context of the SDK's, used by nothing still to run.
        unsafe { (api.destroy)(self.handle as Handle) };
        RELEASED.fetch_add(1, Relaxed);
    }
}

/// A title context's XeSS side ([`crate::dlss`]'s `Context` holds it).
pub(crate) struct Context {
    current: Mutex<Option<Arc<Made>>>,
    /// What the last context that could not be made was asked for: not tried
    /// again as long as the title asks the same.
    refused: Mutex<Option<Key>>,
    /// Dispatches so far, and the one the current context's history follows
    /// (0: none): a dispatch that recorded nothing restarts the history.
    dispatches: AtomicU64,
    next: AtomicU64,
}

impl Context {
    pub(crate) fn new() -> Self {
        Self { current: Mutex::new(None), refused: Mutex::new(None), dispatches: AtomicU64::new(0), next: AtomicU64::new(0) }
    }
}

static CREATED: AtomicU64 = AtomicU64::new(0);
static RELEASED: AtomicU64 = AtomicU64::new(0);
static EXECUTED: AtomicU64 = AtomicU64::new(0);
static FAILED: AtomicU64 = AtomicU64::new(0);

/// The quality setting whose input range holds `render` for `output` (XeSS 1.3+:
/// 1.0, 1.3, 1.5, 1.7, 2.0, 2.3, 3.0), asked of the SDK; by the ratio where none does.
fn quality_for(api: &Api, handle: Handle, output: Size, render: Size) -> i32 {
    let order = [
        QUALITY_AA,
        QUALITY_ULTRA_QUALITY_PLUS,
        QUALITY_ULTRA_QUALITY,
        QUALITY_QUALITY,
        QUALITY_BALANCED,
        QUALITY_PERFORMANCE,
        QUALITY_ULTRA_PERFORMANCE,
    ];
    let mut best: Option<(i32, u32)> = None;
    for quality in order {
        let (mut optimal, mut min, mut max) = (Size::default(), Size::default(), Size::default());
        // SAFETY: a live context and room for the answers.
        let r = unsafe { (api.optimal)(handle, &output, quality, &mut optimal, &mut min, &mut max) };
        if r != SUCCESS {
            continue;
        }
        if (min.x..=max.x).contains(&render.x) && (min.y..=max.y).contains(&render.y) {
            // Of the settings that take it, the one whose optimal size is nearest.
            let off = optimal.x.abs_diff(render.x);
            if best.is_none_or(|(_, b)| off < b) {
                best = Some((quality, off));
            }
        }
    }
    best.map_or_else(
        || match render.x as f32 / output.x.max(1) as f32 {
            r if r >= 0.98 => QUALITY_AA,
            r if r >= 0.74 => QUALITY_ULTRA_QUALITY_PLUS,
            r if r >= 0.64 => QUALITY_ULTRA_QUALITY,
            r if r >= 0.56 => QUALITY_QUALITY,
            r if r >= 0.47 => QUALITY_BALANCED,
            r if r >= 0.4 => QUALITY_PERFORMANCE,
            _ => QUALITY_ULTRA_PERFORMANCE,
        },
        |(q, _)| q,
    )
}

fn quality_name(q: i32) -> &'static str {
    match q {
        QUALITY_AA => "native AA",
        QUALITY_ULTRA_QUALITY_PLUS => "ultra quality plus",
        QUALITY_ULTRA_QUALITY => "ultra quality",
        QUALITY_QUALITY => "quality",
        QUALITY_BALANCED => "balanced",
        QUALITY_PERFORMANCE => "performance",
        _ => "ultra performance",
    }
}

/// An XeSS context made and initialised for `key` (blocking: it builds its pipelines).
fn make(api: &Api, key: Key) -> Result<Made, String> {
    let _zone = clancy_tracy::zone!("upscaler: make the XeSS context");
    let host = crate::host::host().ok_or("no host device")?;
    let mut handle: Handle = std::ptr::null_mut();
    let _held = lock();
    // SAFETY: the live host device and an out pointer.
    let r = unsafe { (api.create)(host.device.as_raw(), &mut handle) };
    if r < SUCCESS || handle.is_null() {
        return Err(format!("creating a context: {}", result_text(r)));
    }
    let quality = quality_for(api, handle, key.output, key.render);
    let params = InitParams {
        output: key.output,
        quality,
        flags: key.flags,
        creation_node_mask: 1,
        visible_node_mask: 1,
        temp_buffer_heap: std::ptr::null_mut(),
        buffer_heap_offset: 0,
        temp_texture_heap: std::ptr::null_mut(),
        texture_heap_offset: 0,
        pipeline_library: std::ptr::null_mut(),
    };
    let started = std::time::Instant::now();
    // SAFETY: a context just made and its parameters.
    let r = unsafe { (api.init)(handle, &params) };
    if r < SUCCESS {
        // SAFETY: the context made above, used by nothing.
        unsafe { (api.destroy)(handle) };
        return Err(format!("initialising for {}x{}: {}", key.output.x, key.output.y, result_text(r)));
    }
    CREATED.fetch_add(1, Relaxed);
    tracing::info!(
        output = format_args!("{}x{}", key.output.x, key.output.y),
        render = format_args!("{}x{}", key.render.x, key.render.y),
        quality = quality_name(quality),
        flags = format_args!("{:#x}", key.flags),
        ms = started.elapsed().as_millis(),
        "XeSS: context made"
    );
    Ok(Made { handle: handle as usize, key, quality })
}

/// What the title's dispatch asks ([`crate::dlss::dispatch`] reads it from the
/// FidelityFX description).
pub(crate) struct Dispatch {
    pub(crate) title_list: This,
    pub(crate) color: This,
    pub(crate) depth: This,
    pub(crate) vectors: This,
    pub(crate) exposure: This,
    pub(crate) output: This,
    pub(crate) jitter: [f32; 2],
    pub(crate) vectors_scale: [f32; 2],
    pub(crate) render: [u32; 2],
    pub(crate) upscale: [u32; 2],
    pub(crate) reset: bool,
    pub(crate) planes: [f32; 2],
    pub(crate) fov: f32,
}

fn once_failed(what: &str, why: &str) {
    FAILED.fetch_add(1, Relaxed);
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Relaxed) {
        tracing::error!(what, why, "XeSS: a call failed; the title's upscaled picture is not written (said once; counted)");
    }
}

/// `ffxDispatch` on a context made for XeSS: an `xessD3D12Execute` recorded where the
/// title's list stands. `flags` are the title context's FidelityFX create flags.
pub(crate) fn dispatch(ctx: &Context, flags: u32, d: &Dispatch) -> u32 {
    let _zone = clancy_tracy::zone!("upscaler: XeSS execute");
    let Some(api) = API.get() else { return FFX_ERROR };
    let dispatch = ctx.dispatches.fetch_add(1, Relaxed).wrapping_add(1);
    let mut code = FFX_ERROR;
    let mut ran = false;
    crate::list::with_state(d.title_list, |list, state| {
        ran = true;
        let input = |r: This| crate::dlss::input_resource(list, r).map(|r| r.as_raw());
        let found = (input(d.color), input(d.depth), input(d.vectors), crate::dlss::output_resource(list, d.output).map(|r| r.as_raw()));
        let (Some(color), Some(depth), Some(vectors), Some(out)) = found else {
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Relaxed) {
                tracing::warn!(
                    colour = found.0.is_some(),
                    depth = found.1.is_some(),
                    motion_vectors = found.2.is_some(),
                    output = found.3.is_some(),
                    "XeSS: a dispatch recorded nothing; a resource the title named has no host copy (false) (said once)"
                );
            }
            return;
        };
        let exposure = input(d.exposure);
        let mut init = 0;
        if flags & FFX_DISPLAY_RESOLUTION_MV != 0 {
            init |= INIT_HIGH_RES_MV;
        }
        if flags & FFX_DEPTH_INVERTED != 0 {
            init |= INIT_INVERTED_DEPTH;
        }
        if flags & FFX_MV_JITTERED != 0 {
            init |= INIT_JITTERED_MV;
        }
        if flags & FFX_HDR == 0 {
            init |= INIT_LDR_INPUT_COLOR;
        }
        if exposure.is_some() && flags & FFX_AUTO_EXPOSURE == 0 {
            init |= INIT_EXPOSURE_SCALE_TEXTURE;
        } else {
            init |= INIT_ENABLE_AUTOEXPOSURE;
        }
        // The context for the render size the layer asks of the title (the largest the
        // title renders at), not each dispatch's: a dynamic size stays in its range.
        let (rw, rh) = crate::dlss::render_size(d.upscale[0] as i32, d.upscale[1] as i32);
        let key = Key {
            output: Size { x: d.upscale[0], y: d.upscale[1] },
            render: Size { x: (rw as u32).max(d.render[0]), y: (rh as u32).max(d.render[1]) },
            flags: init,
        };
        let (made, old, made_here) = {
            let mut slot = ctx.current.lock().unwrap_or_else(|e| e.into_inner());
            if slot.as_ref().is_some_and(|m| m.key == key) {
                (slot.clone(), None, false)
            } else {
                let mut refused = ctx.refused.lock().unwrap_or_else(|e| e.into_inner());
                if *refused == Some(key) {
                    (None, slot.take(), false)
                } else {
                    let made = match make(api, key) {
                        Ok(m) => Some(Arc::new(m)),
                        Err(why) => {
                            once_failed("making the context", &why);
                            None
                        }
                    };
                    *refused = made.is_none().then_some(key);
                    let old = std::mem::replace(&mut *slot, made.clone());
                    (made, old, true)
                }
            }
        };
        // The title context's share of a context replaced goes outside the lock.
        drop(old);
        let Some(made) = made else { return };
        crate::cardzones::own(list, crate::dlss::CARD_UPSCALING);
        let jitter = if NEGATE_JITTER.load(Relaxed) { [-d.jitter[0], -d.jitter[1]] } else { d.jitter };
        let follows = ctx.next.load(Relaxed) == dispatch;
        let reset = d.reset || made_here || !follows;
        let params = ExecuteParams {
            color,
            velocity: vectors,
            depth,
            exposure_scale: if init & INIT_EXPOSURE_SCALE_TEXTURE != 0 { exposure.unwrap_or(std::ptr::null_mut()) } else { std::ptr::null_mut() },
            responsive_mask: std::ptr::null_mut(),
            output: out,
            jitter,
            exposure_scale_value: 1.0,
            reset_history: u32::from(reset),
            input: Size { x: d.render[0], y: d.render[1] },
            color_base: Size::default(),
            motion_vector_base: Size::default(),
            depth_base: Size::default(),
            responsive_mask_base: Size::default(),
            reserved0: Size::default(),
            output_base: Size::default(),
            descriptor_heap: std::ptr::null_mut(),
            descriptor_heap_offset: 0,
        };
        let result = {
            let _held = lock();
            let handle = made.handle as Handle;
            let scale = |s: f32| if s == 0.0 { 1.0 } else { s };
            // SAFETY: a live, initialised context.
            unsafe { (api.set_velocity_scale)(handle, scale(d.vectors_scale[0]), scale(d.vectors_scale[1])) };
            // SAFETY: an open host list, a live context and its parameters.
            unsafe { (api.execute)(handle, list.list.as_raw(), &params) }
        };
        // XeSS set heaps, a root signature and a pipeline of its own.
        state.after_foreign(list);
        crate::overlay::perf::note_upscale([d.render[0], d.render[1]], [0, 0]);
        // The list's run needs the context: released only after it.
        list.hold(Box::new(made.clone()));
        if result >= SUCCESS {
            EXECUTED.fetch_add(1, Relaxed);
            ctx.next.store(dispatch.wrapping_add(1), Relaxed);
            code = FFX_OK;
            crate::sharpen::record(list, state, out, flags & FFX_HDR != 0);
            crate::dlssfg::dispatched(
                list,
                d.title_list,
                &crate::dlssfg::Dispatched {
                    depth: d.depth,
                    vectors: d.vectors,
                    render: d.render,
                    upscale: d.upscale,
                    vectors_scale: d.vectors_scale,
                    jitter: d.jitter,
                    reset,
                    planes: d.planes,
                    fov: d.fov,
                    depth_inverted: flags & FFX_DEPTH_INVERTED != 0,
                    vectors_jittered: flags & FFX_MV_JITTERED != 0,
                    vectors_at_output: flags & FFX_DISPLAY_RESOLUTION_MV != 0,
                },
            );
        } else {
            ctx.next.store(0, Relaxed);
            once_failed("executing", result_text(result));
        }
        crate::cardzones::own(list, crate::cardzones::AFTER_UPSCALER);
        static FIRST: AtomicBool = AtomicBool::new(false);
        if !FIRST.swap(true, Relaxed) {
            tracing::info!(
                render = format_args!("{}x{}", d.render[0], d.render[1]),
                output = format_args!("{}x{}", d.upscale[0], d.upscale[1]),
                quality = quality_name(made.quality),
                result = result_text(result),
                exposure_texture = exposure.is_some(),
                "XeSS: the first execution"
            );
        }
    });
    if !ran {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::warn!("XeSS: a dispatch recorded nothing; the list the title named has no host list (said once)");
        }
    }
    code
}

/// For the report's line (diagnostics builds): contexts made and released, executions, failures.
#[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
pub(crate) fn report() -> String {
    format!(
        "XeSS {} executed, {} failed; {} contexts made, {} released",
        EXECUTED.swap(0, Relaxed),
        FAILED.swap(0, Relaxed),
        CREATED.load(Relaxed),
        RELEASED.load(Relaxed)
    )
}

#[cfg(test)]
mod tests {
    use super::{ExecuteParams, InitParams};

    /// The layouts of `xess_d3d12.h` (packed to 8) on a 64-bit target.
    #[test]
    fn the_sdk_structures_have_the_headers_layout() {
        assert_eq!(std::mem::size_of::<InitParams>(), 64);
        assert_eq!(std::mem::offset_of!(InitParams, temp_buffer_heap), 24);
        assert_eq!(std::mem::offset_of!(InitParams, pipeline_library), 56);
        assert_eq!(std::mem::offset_of!(ExecuteParams, jitter), 48);
        assert_eq!(std::mem::offset_of!(ExecuteParams, reset_history), 60);
        assert_eq!(std::mem::offset_of!(ExecuteParams, input), 64);
        assert_eq!(std::mem::offset_of!(ExecuteParams, output_base), 112);
        assert_eq!(std::mem::offset_of!(ExecuteParams, descriptor_heap), 120);
        assert_eq!(std::mem::size_of::<ExecuteParams>(), 136);
    }
}
