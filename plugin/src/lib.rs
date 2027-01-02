//! YZ Depth pro2 (`YZ Tools`) effect plug-in (`DepthPro2.aex`).
//! Clean-room Rust implementation built on `after-effects-sys = "=0.4.0"`.

#![allow(clippy::unnecessary_cast)]

pub mod i18n;
pub mod ipc;
mod log;
pub mod macos_pipl;
mod params;
mod postprocess;
mod shm;
pub mod ui;

use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use after_effects_sys as ae;

use crate::params::{PARAM_CLEAR_CACHE, PARAM_HELP_MODELS, Params};
use crate::postprocess::{BitDepth, CACHE_CAPACITY, CacheKey, CachedDepth, DepthLruCache};

const fn pack_ae_version(major: u32, minor: u32, bug: u32, stage: u32, build: u32) -> u32 {
    (major << 19) | (minor << 15) | (bug << 11) | (stage << 9) | build
}

// Must match plugin/build.rs and plugin/src/macos_pipl.rs identically!
pub(crate) const EFFECT_VERSION: u32 = pack_ae_version(0, 1, 4, 3, 1);
// PF_OutFlag_I_DO_DIALOG enables Header "Options..." / "选项..." button.
// PF_OutFlag_SEND_DO_DIALOG is intentionally OMITTED so it never auto-opens on apply.
pub(crate) const OUT_FLAGS: ae::PF_OutFlags = (ae::PF_OutFlag_I_DO_DIALOG
    | ae::PF_OutFlag_DISPLAY_ERROR_MESSAGE
    | ae::PF_OutFlag_DEEP_COLOR_AWARE) as ae::PF_OutFlags;
// PF_OutFlag2_SUPPORTS_THREADED_RENDERING is intentionally UNSET (0) so BAE uses
// a single runner per effect (avoiding KV-cache / GPU context races).
pub(crate) const OUT_FLAGS2: ae::PF_OutFlags2 = (ae::PF_OutFlag2_SUPPORTS_SMART_RENDER
    | ae::PF_OutFlag2_FLOAT_COLOR_AWARE) as ae::PF_OutFlags2;

const CHECKOUT_ID_PROBE: ae::A_long = 1;
const CHECKOUT_ID_FULL: ae::A_long = 2;
static NEXT_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);

fn cache() -> &'static Mutex<DepthLruCache> {
    static CACHE: OnceLock<Mutex<DepthLruCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(DepthLruCache::new(CACHE_CAPACITY)))
}

fn write_return_msg(out_data: &mut ae::PF_OutData, msg: &str) {
    let bytes = msg.as_bytes();
    let n = bytes.len().min(out_data.return_msg.len() - 1);
    for (i, &b) in bytes[..n].iter().enumerate() {
        out_data.return_msg[i] = b as ae::A_char;
    }
    out_data.return_msg[n] = 0;
}

fn session_id_for(in_data: &ae::PF_InData, width: u32, height: u32) -> String {
    if !in_data.sequence_data.is_null() {
        format!("dp2-seq-{:x}-{width}x{height}", in_data.sequence_data as usize)
    } else if !in_data.effect_ref.is_null() {
        format!("dp2-ref-{:x}-{width}x{height}", in_data.effect_ref as usize)
    } else {
        format!("dp2-default-{width}x{height}")
    }
}

fn frame_index_for(in_data: &ae::PF_InData) -> i64 {
    let step = i64::from(in_data.time_step.max(1));
    (i64::from(in_data.current_time) / step).max(0)
}

unsafe fn check_abort(in_data: &ae::PF_InData) -> bool {
    if let Some(abort_fn) = in_data.inter.abort {
        // SAFETY: Calling host abort callback with active effect_ref.
        unsafe { abort_fn(in_data.effect_ref) != 0 }
    } else {
        false
    }
}

unsafe fn report_progress(in_data: &ae::PF_InData, cur: i32, total: i32) {
    if let Some(prog_fn) = in_data.inter.progress {
        // SAFETY: Calling host progress callback with active effect_ref.
        let _ = unsafe { prog_fn(in_data.effect_ref, cur, total) };
    }
}

enum FetchDepth {
    Ready(CachedDepth),
    Declined,
    HostAborted,
}

fn infer_or_cached(
    in_data: &ae::PF_InData,
    input: &ae::PF_EffectWorld,
    depth: BitDepth,
    params: &Params,
) -> Result<FetchDepth, String> {
    let width = input.width.max(0) as u32;
    let height = input.height.max(0) as u32;
    if width == 0 || height == 0 || input.data.is_null() {
        return Err("empty input layer".into());
    }
    // SAFETY: Valid input world memory described by host.
    let rgb = unsafe {
        postprocess::unpack_rgb_f32(
            input.data.cast::<u8>(),
            input.rowbytes as isize,
            width,
            height,
            depth,
            params.input_colorspace,
        )
    };
    let session = session_id_for(in_data, width, height);
    let frame_idx = frame_index_for(in_data);
    let key = CacheKey::build(&rgb, width, height, params, &session, frame_idx);

    if let Some(hit) = cache().lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return Ok(FetchDepth::Ready(hit));
    }

    let lang = i18n::detect_language(in_data.pica_basicP);
    let spec = ipc::InferSpec {
        width,
        height,
        tier: params.tier.as_str(),
        max_long_side: params.max_long_side,
        temporal_mode: params.temporal_mode.as_str(),
        session_id: &session,
        frame_index: frame_idx,
        cache_size: params.kv_cache_frames,
        fov_mode: params.fov_mode.as_str(),
        manual_focal_px: params.manual_focal_px,
        lang,
    };
    let mut abort_cb = || unsafe { check_abort(in_data) };
    let mut progress_cb = |cur: i32, total: i32, msg: &str| {
        log::log_line(&format!("progress {cur}/{total}: {msg}"));
        unsafe { report_progress(in_data, cur, total) };
    };
    let res = match ipc::infer(&spec, &rgb, &mut abort_cb, &mut progress_cb)? {
        ipc::InferOutcome::Ready(r) => r,
        ipc::InferOutcome::Declined | ipc::InferOutcome::EnvMissing => {
            return Ok(FetchDepth::Declined);
        }
        ipc::InferOutcome::HostAborted => return Ok(FetchDepth::HostAborted),
    };
    log::log_line(&format!(
        "inferred {}x{} tier={} mode={} f={:.1}px ms={:.1} reset={}",
        width,
        height,
        spec.tier,
        spec.temporal_mode,
        res.focal_length_px,
        res.infer_ms,
        res.cache_reset
    ));
    let entry = CachedDepth {
        inverse_depth: res.inverse_depth,
        focal_length_px: res.focal_length_px,
        width,
        height,
    };
    cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, entry.clone());
    Ok(FetchDepth::Ready(entry))
}

unsafe fn render_into(
    in_data: &ae::PF_InData,
    out_data: &mut ae::PF_OutData,
    input: *const ae::PF_EffectWorld,
    output: *mut ae::PF_EffectWorld,
    depth: BitDepth,
    params: &Params,
) -> ae::PF_Err {
    let Some(out_w) = (unsafe { output.as_mut() }) else {
        return ae::PF_Err_NONE as ae::PF_Err;
    };
    if out_w.data.is_null() || out_w.width <= 0 || out_w.height <= 0 {
        return ae::PF_Err_NONE as ae::PF_Err;
    }
    let Some(in_w) = (unsafe { input.as_ref() }) else {
        // No input layer pixels available: clear output row-by-row (handles padded/negative stride).
        let row_bytes_used = out_w.width as usize * depth.bpp();
        for y in 0..out_w.height as usize {
            // SAFETY: Output row lies inside allocated output world.
            let row = unsafe { out_w.data.cast::<u8>().offset(y as isize * out_w.rowbytes as isize) };
            // SAFETY: Row holds at least out_w.width * depth.bpp() writable bytes.
            unsafe { std::ptr::write_bytes(row, 0, row_bytes_used) };
        }
        return ae::PF_Err_NONE as ae::PF_Err;
    };
    match infer_or_cached(in_data, in_w, depth, params) {
        Ok(FetchDepth::Ready(cached)) => {
            // SAFETY: Input and output worlds are valid for the duration of render.
            unsafe {
                postprocess::write_depth_output(
                    &cached,
                    params,
                    depth,
                    in_w.data.cast::<u8>(),
                    in_w.rowbytes as isize,
                    [in_w.origin_x, in_w.origin_y],
                    out_w.data.cast::<u8>(),
                    out_w.rowbytes as isize,
                    [out_w.origin_x, out_w.origin_y],
                    out_w.width as u32,
                    out_w.height as u32,
                );
            }
            ae::PF_Err_NONE as ae::PF_Err
        }
        Ok(FetchDepth::Declined) => {
            // User declined or cancelled model download; pass through source silently.
            unsafe {
                postprocess::copy_passthrough(
                    in_w.data.cast::<u8>(),
                    in_w.rowbytes as isize,
                    in_w.width.max(0) as u32,
                    in_w.height.max(0) as u32,
                    [in_w.origin_x, in_w.origin_y],
                    out_w.data.cast::<u8>(),
                    out_w.rowbytes as isize,
                    out_w.width.max(0) as u32,
                    out_w.height.max(0) as u32,
                    [out_w.origin_x, out_w.origin_y],
                    depth,
                );
            }
            ae::PF_Err_NONE as ae::PF_Err
        }
        Ok(FetchDepth::HostAborted) => {
            // BAE 0.2.16+ real PF_ABORT: signal PF_Interrupt_CANCEL so scrubbed preview
            // frames are cleanly superseded instead of flashing raw pass-through output.
            ae::PF_Interrupt_CANCEL as ae::PF_Err
        }
        Err(err) => {
            log::log_line(&format!("render error (passing through source): {err}"));
            write_return_msg(out_data, &format!("YZ Depth pro2: {err}"));
            // Graceful pass-through avoids crashing bae-aex-runner or killing frames.
            unsafe {
                postprocess::copy_passthrough(
                    in_w.data.cast::<u8>(),
                    in_w.rowbytes as isize,
                    in_w.width.max(0) as u32,
                    in_w.height.max(0) as u32,
                    [in_w.origin_x, in_w.origin_y],
                    out_w.data.cast::<u8>(),
                    out_w.rowbytes as isize,
                    out_w.width.max(0) as u32,
                    out_w.height.max(0) as u32,
                    [out_w.origin_x, out_w.origin_y],
                    depth,
                );
            }
            ae::PF_Err_NONE as ae::PF_Err
        }
    }
}

unsafe fn handle_pre_render(
    in_data: &ae::PF_InData,
    extra_ptr: *mut c_void,
) -> ae::PF_Err {
    // SAFETY: Host provides PF_PreRenderExtra for PF_Cmd_SMART_PRE_RENDER.
    let Some(extra) = (unsafe { extra_ptr.cast::<ae::PF_PreRenderExtra>().as_mut() }) else {
        return ae::PF_Err_BAD_CALLBACK_PARAM as ae::PF_Err;
    };
    let (Some(input), Some(output), Some(cb)) = (
        unsafe { extra.input.as_ref() },
        unsafe { extra.output.as_mut() },
        unsafe { extra.cb.as_ref() },
    ) else {
        return ae::PF_Err_BAD_CALLBACK_PARAM as ae::PF_Err;
    };
    let Some(checkout_layer) = cb.checkout_layer else {
        return ae::PF_Err_BAD_CALLBACK_PARAM as ae::PF_Err;
    };

    let mut req = input.output_request;
    let mut res: ae::PF_CheckoutResult = unsafe { std::mem::zeroed() };
    let mut chosen_id = CHECKOUT_ID_PROBE;
    let err = unsafe {
        checkout_layer(
            in_data.effect_ref,
            0,
            CHECKOUT_ID_PROBE,
            &req,
            in_data.current_time,
            in_data.time_step,
            in_data.time_scale,
            &mut res,
        )
    };
    if err != ae::PF_Err_NONE as ae::PF_Err {
        return err;
    }

    // Scene depth needs full-layer context even when the host requests a cropped ROI tile.
    let max_r = res.max_result_rect;
    let req_is_cropped = req.rect.left > max_r.left
        || req.rect.top > max_r.top
        || req.rect.right < max_r.right
        || req.rect.bottom < max_r.bottom;
    if req_is_cropped && max_r.right > max_r.left && max_r.bottom > max_r.top {
        req.rect = max_r;
        let mut full_res: ae::PF_CheckoutResult = unsafe { std::mem::zeroed() };
        let err2 = unsafe {
            checkout_layer(
                in_data.effect_ref,
                0,
                CHECKOUT_ID_FULL,
                &req,
                in_data.current_time,
                in_data.time_step,
                in_data.time_scale,
                &mut full_res,
            )
        };
        if err2 == ae::PF_Err_NONE as ae::PF_Err {
            res = full_res;
            chosen_id = CHECKOUT_ID_FULL;
        }
    }

    output.max_result_rect = res.max_result_rect;
    let out_req = input.output_request.rect;
    output.result_rect = ae::PF_LRect {
        left: res.result_rect.left.max(out_req.left),
        top: res.result_rect.top.max(out_req.top),
        right: res.result_rect.right.min(out_req.right),
        bottom: res.result_rect.bottom.min(out_req.bottom),
    };
    if output.result_rect.right < output.result_rect.left {
        output.result_rect.right = output.result_rect.left;
    }
    if output.result_rect.bottom < output.result_rect.top {
        output.result_rect.bottom = output.result_rect.top;
    }
    output.solid = 0;
    output.flags = 0;
    output.pre_render_data = chosen_id as usize as *mut c_void;
    output.delete_pre_render_data_func = None;
    ae::PF_Err_NONE as ae::PF_Err
}

unsafe fn handle_smart_render(
    in_data: &ae::PF_InData,
    out_data: &mut ae::PF_OutData,
    extra_ptr: *mut c_void,
) -> ae::PF_Err {
    // SAFETY: Host provides PF_SmartRenderExtra for PF_Cmd_SMART_RENDER.
    let Some(extra) = (unsafe { extra_ptr.cast::<ae::PF_SmartRenderExtra>().as_mut() }) else {
        return ae::PF_Err_BAD_CALLBACK_PARAM as ae::PF_Err;
    };
    let (Some(input), Some(cb)) = (
        unsafe { extra.input.as_ref() },
        unsafe { extra.cb.as_ref() },
    ) else {
        return ae::PF_Err_BAD_CALLBACK_PARAM as ae::PF_Err;
    };
    let (Some(checkout_pixels), Some(checkin_pixels), Some(checkout_output)) = (
        cb.checkout_layer_pixels,
        cb.checkin_layer_pixels,
        cb.checkout_output,
    ) else {
        return ae::PF_Err_BAD_CALLBACK_PARAM as ae::PF_Err;
    };

    let mut out_world: *mut ae::PF_EffectWorld = std::ptr::null_mut();
    let err = unsafe { checkout_output(in_data.effect_ref, &mut out_world) };
    if err != ae::PF_Err_NONE as ae::PF_Err {
        return err;
    }

    let checkout_id = match input.pre_render_data as usize as ae::A_long {
        CHECKOUT_ID_FULL => CHECKOUT_ID_FULL,
        _ => CHECKOUT_ID_PROBE,
    };
    let mut in_world: *mut ae::PF_EffectWorld = std::ptr::null_mut();
    let in_err = unsafe { checkout_pixels(in_data.effect_ref, checkout_id, &mut in_world) };
    let depth = BitDepth::from_smart_bitdepth(input.bitdepth);
    let params = unsafe { params::checkout_all_params(in_data) };

    let render_err = if in_err == ae::PF_Err_NONE as ae::PF_Err {
        unsafe { render_into(in_data, out_data, in_world, out_world, depth, &params) }
    } else {
        unsafe { render_into(in_data, out_data, std::ptr::null(), out_world, depth, &params) }
    };

    if in_err == ae::PF_Err_NONE as ae::PF_Err {
        unsafe {
            let _ = checkin_pixels(in_data.effect_ref, checkout_id);
        }
    }
    render_err
}

unsafe fn dispatch(
    cmd: ae::PF_Cmd,
    in_data_ptr: *mut ae::PF_InData,
    out_data_ptr: *mut ae::PF_OutData,
    params: ae::PF_ParamList,
    output: *mut ae::PF_LayerDef,
    extra: *mut c_void,
) -> ae::PF_Err {
    let (Some(in_data), Some(out_data)) = (
        unsafe { in_data_ptr.as_ref() },
        unsafe { out_data_ptr.as_mut() },
    ) else {
        return ae::PF_Err_NONE as ae::PF_Err;
    };

    match cmd as u32 {
        c if c == ae::PF_Cmd_ABOUT as u32 => {
            write_return_msg(
                out_data,
                "YZ Depth pro2 v0.1.4 (YZ Tools)\rMonocular & causal video depth plug-in.\rPlug-in code: MIT. BYO Weights: Apple Research Model License (non-commercial).",
            );
            ae::PF_Err_NONE as ae::PF_Err
        }
        c if c == ae::PF_Cmd_GLOBAL_SETUP as u32 => {
            out_data.my_version = EFFECT_VERSION;
            out_data.out_flags = OUT_FLAGS;
            out_data.out_flags2 = OUT_FLAGS2;
            ae::PF_Err_NONE as ae::PF_Err
        }
        c if c == ae::PF_Cmd_PARAMS_SETUP as u32 => {
            let lang = i18n::detect_language(in_data.pica_basicP);
            unsafe { params::setup_params(in_data, out_data, lang) }
        }
        c if c == ae::PF_Cmd_DO_DIALOG as u32 => {
            let lang = i18n::detect_language(in_data.pica_basicP);
            ui::show_help_dialog(lang);
            ae::PF_Err_NONE as ae::PF_Err
        }
        c if c == ae::PF_Cmd_SEQUENCE_SETUP as u32 => {
            let _ = NEXT_INSTANCE_ID.fetch_add(1, Ordering::Relaxed);
            ae::PF_Err_NONE as ae::PF_Err
        }
        c if c == ae::PF_Cmd_USER_CHANGED_PARAM as u32 => {
            if let Some(u) = unsafe { extra.cast::<ae::PF_UserChangedParamExtra>().as_ref() } {
                if u.param_index == PARAM_CLEAR_CACHE {
                    cache().lock().unwrap_or_else(|e| e.into_inner()).clear();
                    ipc::clear_cache(None);
                    let reenabled = ipc::clear_declined_downloads();
                    ipc::reset_env_prompt();
                    out_data.out_flags |= ae::PF_OutFlag_FORCE_RERENDER as ae::PF_OutFlags;
                    log::log_line(&format!(
                        "cache cleared by user button (re-enabled {reenabled} declined download tier(s), reset env prompt)"
                    ));
                } else if u.param_index == PARAM_HELP_MODELS {
                    let lang = i18n::detect_language(in_data.pica_basicP);
                    ui::show_help_dialog(lang);
                }
            }
            ae::PF_Err_NONE as ae::PF_Err
        }
        c if c == ae::PF_Cmd_SMART_PRE_RENDER as u32 => unsafe { handle_pre_render(in_data, extra) },
        c if c == ae::PF_Cmd_SMART_RENDER as u32 => unsafe {
            handle_smart_render(in_data, out_data, extra)
        },
        c if c == ae::PF_Cmd_RENDER as u32 => {
            let input_ptr = if params.is_null() {
                std::ptr::null()
            } else if let Some(p0) = unsafe { (*params).as_ref() } {
                // SAFETY: param 0 is always the input layer PF_LayerDef on PF_Cmd_RENDER.
                unsafe { &p0.u.ld as *const ae::PF_LayerDef }
            } else {
                std::ptr::null()
            };
            let depth = if let Some(in_w) = unsafe { input_ptr.as_ref() } {
                BitDepth::from_world_flags(in_w.world_flags)
            } else {
                BitDepth::Eight
            };
            let p = unsafe { params::read_params_from_list(params) };
            unsafe { render_into(in_data, out_data, input_ptr, output, depth, &p) }
        }
        _ => ae::PF_Err_NONE as ae::PF_Err,
    }
}

/// Single exported effect entry point for BAE and compatible hosts.
///
/// # Safety
/// Called by the host with valid pointers for `cmd`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn EffectMain(
    cmd: ae::PF_Cmd,
    in_data: *mut ae::PF_InData,
    out_data: *mut ae::PF_OutData,
    params: ae::PF_ParamList,
    output: *mut ae::PF_LayerDef,
    extra: *mut c_void,
) -> ae::PF_Err {
    match catch_unwind(AssertUnwindSafe(|| unsafe {
        dispatch(cmd, in_data, out_data, params, output, extra)
    })) {
        Ok(err) => err,
        Err(_) => {
            log::log_line("caught panic at EffectMain FFI boundary");
            if let Some(o) = unsafe { out_data.as_mut() } {
                write_return_msg(o, "YZ Depth pro2: internal error (panic caught)");
            }
            ae::PF_Err_INTERNAL_STRUCT_DAMAGED as ae::PF_Err
        }
    }
}
