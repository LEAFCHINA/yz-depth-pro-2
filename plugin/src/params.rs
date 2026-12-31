//! AE parameter definitions (stable disk IDs 1..=16) and typed checkout helpers.

use std::ffi::CStr;

use after_effects_sys as ae;

use crate::i18n::{Lang, ParamStrings};

pub const PARAM_MODEL_TIER: i32 = 1;
pub const PARAM_TEMPORAL_MODE: i32 = 2;
pub const PARAM_KV_CACHE_FRAMES: i32 = 3;
pub const PARAM_MAX_RESOLUTION: i32 = 4;
pub const PARAM_INPUT_COLORSPACE: i32 = 5;
pub const PARAM_FOV_MODE: i32 = 6;
pub const PARAM_MANUAL_FOCAL: i32 = 7;
pub const PARAM_OUTPUT_MODE: i32 = 8;
pub const PARAM_DEPTH_MAPPING: i32 = 9;
pub const PARAM_NEAR_CLIP: i32 = 10;
pub const PARAM_FAR_CLIP: i32 = 11;
pub const PARAM_GAMMA: i32 = 12;
pub const PARAM_INVERT: i32 = 13;
pub const PARAM_PRESERVE_ALPHA: i32 = 14;
pub const PARAM_CLEAR_CACHE: i32 = 15;
pub const PARAM_HELP_MODELS: i32 = 16;

pub const TOTAL_PARAMS: i32 = 17; // param 0 (input layer) + 1..=16

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelTier {
    Small,
    Base,
    Large,
    HugePlus,
}

impl ModelTier {
    pub fn from_popup(v: i32) -> Self {
        match v {
            1 => Self::Small,
            3 => Self::Large,
            4 => Self::HugePlus,
            _ => Self::Base,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Small => "S",
            Self::Base => "B",
            Self::Large => "L",
            Self::HugePlus => "H+",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TemporalMode {
    Single,
    Causal,
}

impl TemporalMode {
    pub fn from_popup(v: i32) -> Self {
        match v {
            2 => Self::Causal,
            _ => Self::Single,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Single => "single",
            Self::Causal => "causal",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputColorSpace {
    Auto,
    Srgb,
    Linear,
}

impl InputColorSpace {
    pub fn from_popup(v: i32) -> Self {
        match v {
            2 => Self::Srgb,
            3 => Self::Linear,
            _ => Self::Auto,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FovMode {
    Auto,
    Manual,
}

impl FovMode {
    pub fn from_popup(v: i32) -> Self {
        match v {
            2 => Self::Manual,
            _ => Self::Auto,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Manual => "manual",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputMode {
    Normalized,
    RawInverseF32,
    MetricMetersF32,
    Turbo,
}

impl OutputMode {
    pub fn from_popup(v: i32) -> Self {
        match v {
            2 => Self::RawInverseF32,
            3 => Self::MetricMetersF32,
            4 => Self::Turbo,
            _ => Self::Normalized,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DepthMapping {
    InverseNearWhite,
    LinearMetricZ,
}

impl DepthMapping {
    pub fn from_popup(v: i32) -> Self {
        match v {
            2 => Self::LinearMetricZ,
            _ => Self::InverseNearWhite,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Params {
    pub tier: ModelTier,
    pub temporal_mode: TemporalMode,
    pub kv_cache_frames: u32,
    pub max_long_side: u32,
    pub input_colorspace: InputColorSpace,
    pub fov_mode: FovMode,
    pub manual_focal_px: f32,
    pub output_mode: OutputMode,
    pub depth_mapping: DepthMapping,
    pub near_clip_m: f32,
    pub far_clip_m: f32,
    pub gamma: f32,
    pub invert: bool,
    pub preserve_alpha: bool,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            tier: ModelTier::Base,
            temporal_mode: TemporalMode::Single,
            kv_cache_frames: 8,
            max_long_side: 1280,
            input_colorspace: InputColorSpace::Auto,
            fov_mode: FovMode::Auto,
            manual_focal_px: 1000.0,
            output_mode: OutputMode::Normalized,
            depth_mapping: DepthMapping::InverseNearWhite,
            near_clip_m: 0.5,
            far_clip_m: 50.0,
            gamma: 1.0,
            invert: false,
            preserve_alpha: true,
        }
    }
}

pub fn max_res_from_popup(v: i32) -> u32 {
    match v {
        1 => 0,
        2 => 1920,
        4 => 960,
        5 => 640,
        _ => 1280,
    }
}

fn set_name(dst: &mut [ae::A_char; 32], name: &str) {
    let bytes = name.as_bytes();
    debug_assert!(bytes.len() <= 31, "param name `{name}` exceeds 31 UTF-8 bytes");
    let n = bytes.len().min(31);
    for (i, &b) in bytes[..n].iter().enumerate() {
        dst[i] = b as ae::A_char;
    }
    dst[n] = 0;
}

unsafe fn add_popup(
    in_data: &ae::PF_InData,
    id: i32,
    name: &str,
    num_choices: i16,
    default_1based: i16,
    choices: &'static CStr,
    flags: ae::PF_ParamFlags,
) -> ae::PF_Err {
    // SAFETY: Caller guarantees valid in_data with add_param during PARAMS_SETUP.
    unsafe {
        let mut def: ae::PF_ParamDef = std::mem::zeroed();
        def.uu.id = id;
        def.param_type = ae::PF_Param_POPUP as _;
        set_name(&mut def.name_do_not_use_directly, name);
        def.flags = flags;
        def.u.pd.num_choices = num_choices;
        def.u.pd.dephault = default_1based;
        def.u.pd.value = default_1based as _;
        def.u.pd.u.namesptr = choices.as_ptr();
        in_data.inter.add_param.expect("add_param")(in_data.effect_ref, -1, &mut def)
    }
}

unsafe fn add_int_slider(
    in_data: &ae::PF_InData,
    id: i32,
    name: &str,
    valid_min: i32,
    valid_max: i32,
    default: i32,
    flags: ae::PF_ParamFlags,
) -> ae::PF_Err {
    // SAFETY: Caller guarantees valid in_data during PARAMS_SETUP.
    unsafe {
        let mut def: ae::PF_ParamDef = std::mem::zeroed();
        def.uu.id = id;
        def.param_type = ae::PF_Param_SLIDER as _;
        set_name(&mut def.name_do_not_use_directly, name);
        def.flags = flags;
        def.u.sd.valid_min = valid_min;
        def.u.sd.valid_max = valid_max;
        def.u.sd.slider_min = valid_min;
        def.u.sd.slider_max = valid_max;
        def.u.sd.dephault = default;
        def.u.sd.value = default;
        in_data.inter.add_param.expect("add_param")(in_data.effect_ref, -1, &mut def)
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn add_float_slider(
    in_data: &ae::PF_InData,
    id: i32,
    name: &str,
    valid_min: f32,
    valid_max: f32,
    slider_min: f32,
    slider_max: f32,
    default: f32,
    precision: i16,
    flags: ae::PF_ParamFlags,
) -> ae::PF_Err {
    // SAFETY: Caller guarantees valid in_data during PARAMS_SETUP.
    unsafe {
        let mut def: ae::PF_ParamDef = std::mem::zeroed();
        def.uu.id = id;
        def.param_type = ae::PF_Param_FLOAT_SLIDER as _;
        set_name(&mut def.name_do_not_use_directly, name);
        def.flags = flags;
        def.u.fs_d.valid_min = valid_min;
        def.u.fs_d.valid_max = valid_max;
        def.u.fs_d.slider_min = slider_min;
        def.u.fs_d.slider_max = slider_max;
        def.u.fs_d.dephault = default;
        def.u.fs_d.value = f64::from(default);
        def.u.fs_d.precision = precision;
        def.u.fs_d.display_flags = ae::PF_ValueDisplayFlag_NONE as _;
        def.u.fs_d.fs_flags = ae::PF_FSliderFlag_NONE as _;
        def.u.fs_d.curve_tolerance = 0.0;
        in_data.inter.add_param.expect("add_param")(in_data.effect_ref, -1, &mut def)
    }
}

unsafe fn add_checkbox(
    in_data: &ae::PF_InData,
    id: i32,
    name: &str,
    label: &'static CStr,
    default: bool,
    flags: ae::PF_ParamFlags,
) -> ae::PF_Err {
    // SAFETY: Caller guarantees valid in_data during PARAMS_SETUP.
    unsafe {
        let mut def: ae::PF_ParamDef = std::mem::zeroed();
        def.uu.id = id;
        def.param_type = ae::PF_Param_CHECKBOX as _;
        set_name(&mut def.name_do_not_use_directly, name);
        def.flags = flags;
        def.u.bd.dephault = default as ae::PF_Boolean;
        def.u.bd.value = i32::from(default);
        def.u.bd.u.nameptr = label.as_ptr();
        in_data.inter.add_param.expect("add_param")(in_data.effect_ref, -1, &mut def)
    }
}

unsafe fn add_button(
    in_data: &ae::PF_InData,
    id: i32,
    name: &str,
    label: &'static CStr,
) -> ae::PF_Err {
    // SAFETY: Caller guarantees valid in_data during PARAMS_SETUP.
    unsafe {
        let mut def: ae::PF_ParamDef = std::mem::zeroed();
        def.uu.id = id;
        def.param_type = ae::PF_Param_BUTTON as _;
        set_name(&mut def.name_do_not_use_directly, name);
        def.flags = (ae::PF_ParamFlag_SUPERVISE | ae::PF_ParamFlag_CANNOT_TIME_VARY) as _;
        def.u.button_d.u.namesptr = label.as_ptr();
        in_data.inter.add_param.expect("add_param")(in_data.effect_ref, -1, &mut def)
    }
}

/// # Safety
/// Must be called only during `PF_Cmd_PARAMS_SETUP` with valid pointers.
pub unsafe fn setup_params(
    in_data: &ae::PF_InData,
    out_data: &mut ae::PF_OutData,
    lang: Lang,
) -> ae::PF_Err {
    let s = ParamStrings::for_lang(lang);
    let no_tv = ae::PF_ParamFlag_CANNOT_TIME_VARY as ae::PF_ParamFlags;
    // SAFETY: All calls forward directly to the host's add_param callback.
    unsafe {
        macro_rules! check {
            ($expr:expr) => {{
                let err = $expr;
                if err != ae::PF_Err_NONE as ae::PF_Err {
                    return err;
                }
            }};
        }
        check!(add_popup(
            in_data,
            PARAM_MODEL_TIER,
            s.tier_name,
            4,
            2,
            s.tier_choices,
            no_tv,
        ));
        check!(add_popup(
            in_data,
            PARAM_TEMPORAL_MODE,
            s.temporal_name,
            2,
            1,
            s.temporal_choices,
            no_tv,
        ));
        check!(add_int_slider(
            in_data,
            PARAM_KV_CACHE_FRAMES,
            s.kv_cache_name,
            2,
            16,
            8,
            no_tv,
        ));
        check!(add_popup(
            in_data,
            PARAM_MAX_RESOLUTION,
            s.max_res_name,
            5,
            3,
            s.max_res_choices,
            no_tv,
        ));
        check!(add_popup(
            in_data,
            PARAM_INPUT_COLORSPACE,
            s.colorspace_name,
            3,
            1,
            s.colorspace_choices,
            no_tv,
        ));
        check!(add_popup(
            in_data,
            PARAM_FOV_MODE,
            s.fov_mode_name,
            2,
            1,
            s.fov_mode_choices,
            0,
        ));
        check!(add_float_slider(
            in_data,
            PARAM_MANUAL_FOCAL,
            s.manual_focal_name,
            100.0,
            20000.0,
            100.0,
            5000.0,
            1000.0,
            1,
            0,
        ));
        check!(add_popup(
            in_data,
            PARAM_OUTPUT_MODE,
            s.output_mode_name,
            4,
            1,
            s.output_mode_choices,
            no_tv,
        ));
        check!(add_popup(
            in_data,
            PARAM_DEPTH_MAPPING,
            s.depth_mapping_name,
            2,
            1,
            s.depth_mapping_choices,
            no_tv,
        ));
        check!(add_float_slider(
            in_data,
            PARAM_NEAR_CLIP,
            s.near_clip_name,
            0.05,
            500.0,
            0.05,
            50.0,
            0.5,
            2,
            0,
        ));
        check!(add_float_slider(
            in_data,
            PARAM_FAR_CLIP,
            s.far_clip_name,
            0.1,
            5000.0,
            0.1,
            200.0,
            50.0,
            2,
            0,
        ));
        check!(add_float_slider(
            in_data,
            PARAM_GAMMA,
            s.gamma_name,
            0.1,
            5.0,
            0.2,
            3.0,
            1.0,
            2,
            0,
        ));
        check!(add_checkbox(
            in_data,
            PARAM_INVERT,
            s.invert_name,
            s.invert_label,
            false,
            0,
        ));
        check!(add_checkbox(
            in_data,
            PARAM_PRESERVE_ALPHA,
            s.preserve_alpha_name,
            s.preserve_alpha_label,
            true,
            0,
        ));
        check!(add_button(
            in_data,
            PARAM_CLEAR_CACHE,
            s.clear_cache_name,
            s.clear_cache_label,
        ));
        check!(add_button(
            in_data,
            PARAM_HELP_MODELS,
            s.help_name,
            s.help_label,
        ));
        out_data.num_params = TOTAL_PARAMS;
        ae::PF_Err_NONE as ae::PF_Err
    }
}

/// Checks out all parameters via `in_data.inter.checkout_param` (works in both
/// SmartFX and legacy render across BAE and compatible hosts).
///
/// # Safety
/// Caller must pass a valid `in_data` inside a render command.
pub unsafe fn checkout_all_params(in_data: &ae::PF_InData) -> Params {
    let mut p = Params::default();
    let (Some(checkout), Some(checkin)) =
        (in_data.inter.checkout_param, in_data.inter.checkin_param)
    else {
        return p;
    };
    let read_one = |idx: i32, apply: &mut dyn FnMut(&ae::PF_ParamDef)| {
        // SAFETY: Valid host checkout/checkin pair on a zero-initialized PF_ParamDef.
        unsafe {
            let mut def: ae::PF_ParamDef = std::mem::zeroed();
            let err = checkout(
                in_data.effect_ref,
                idx,
                in_data.current_time,
                in_data.time_step,
                in_data.time_scale,
                &mut def,
            );
            if err == ae::PF_Err_NONE as ae::PF_Err {
                apply(&def);
                let _ = checkin(in_data.effect_ref, &mut def);
            }
        }
    };
    // SAFETY: Union variant matches the param type registered at each index.
    unsafe {
        read_one(PARAM_MODEL_TIER, &mut |d| p.tier = ModelTier::from_popup(d.u.pd.value));
        read_one(PARAM_TEMPORAL_MODE, &mut |d| {
            p.temporal_mode = TemporalMode::from_popup(d.u.pd.value);
        });
        read_one(PARAM_KV_CACHE_FRAMES, &mut |d| {
            p.kv_cache_frames = d.u.sd.value.clamp(2, 16) as u32;
        });
        read_one(PARAM_MAX_RESOLUTION, &mut |d| {
            p.max_long_side = max_res_from_popup(d.u.pd.value);
        });
        read_one(PARAM_INPUT_COLORSPACE, &mut |d| {
            p.input_colorspace = InputColorSpace::from_popup(d.u.pd.value);
        });
        read_one(PARAM_FOV_MODE, &mut |d| {
            p.fov_mode = FovMode::from_popup(d.u.pd.value);
        });
        read_one(PARAM_MANUAL_FOCAL, &mut |d| {
            p.manual_focal_px = (d.u.fs_d.value as f32).clamp(100.0, 20000.0);
        });
        read_one(PARAM_OUTPUT_MODE, &mut |d| {
            p.output_mode = OutputMode::from_popup(d.u.pd.value);
        });
        read_one(PARAM_DEPTH_MAPPING, &mut |d| {
            p.depth_mapping = DepthMapping::from_popup(d.u.pd.value);
        });
        read_one(PARAM_NEAR_CLIP, &mut |d| {
            p.near_clip_m = (d.u.fs_d.value as f32).clamp(0.05, 500.0);
        });
        read_one(PARAM_FAR_CLIP, &mut |d| {
            p.far_clip_m = (d.u.fs_d.value as f32).clamp(0.1, 5000.0);
        });
        read_one(PARAM_GAMMA, &mut |d| {
            p.gamma = (d.u.fs_d.value as f32).clamp(0.1, 5.0);
        });
        read_one(PARAM_INVERT, &mut |d| p.invert = d.u.bd.value != 0);
        read_one(PARAM_PRESERVE_ALPHA, &mut |d| p.preserve_alpha = d.u.bd.value != 0);
    }
    p
}

/// Reads parameters from a populated `PF_ParamList` (used in legacy `PF_Cmd_RENDER`).
///
/// # Safety
/// `params` must hold at least `TOTAL_PARAMS` valid non-null entries.
pub unsafe fn read_params_from_list(params: ae::PF_ParamList) -> Params {
    let mut p = Params::default();
    if params.is_null() {
        return p;
    }
    // SAFETY: Caller guarantees valid param list populated by host on PF_Cmd_RENDER.
    unsafe {
        let get = |idx: i32| -> Option<&ae::PF_ParamDef> {
            let ptr = *params.offset(idx as isize);
            ptr.as_ref()
        };
        if let Some(d) = get(PARAM_MODEL_TIER) {
            p.tier = ModelTier::from_popup(d.u.pd.value);
        }
        if let Some(d) = get(PARAM_TEMPORAL_MODE) {
            p.temporal_mode = TemporalMode::from_popup(d.u.pd.value);
        }
        if let Some(d) = get(PARAM_KV_CACHE_FRAMES) {
            p.kv_cache_frames = d.u.sd.value.clamp(2, 16) as u32;
        }
        if let Some(d) = get(PARAM_MAX_RESOLUTION) {
            p.max_long_side = max_res_from_popup(d.u.pd.value);
        }
        if let Some(d) = get(PARAM_INPUT_COLORSPACE) {
            p.input_colorspace = InputColorSpace::from_popup(d.u.pd.value);
        }
        if let Some(d) = get(PARAM_FOV_MODE) {
            p.fov_mode = FovMode::from_popup(d.u.pd.value);
        }
        if let Some(d) = get(PARAM_MANUAL_FOCAL) {
            p.manual_focal_px = (d.u.fs_d.value as f32).clamp(100.0, 20000.0);
        }
        if let Some(d) = get(PARAM_OUTPUT_MODE) {
            p.output_mode = OutputMode::from_popup(d.u.pd.value);
        }
        if let Some(d) = get(PARAM_DEPTH_MAPPING) {
            p.depth_mapping = DepthMapping::from_popup(d.u.pd.value);
        }
        if let Some(d) = get(PARAM_NEAR_CLIP) {
            p.near_clip_m = (d.u.fs_d.value as f32).clamp(0.05, 500.0);
        }
        if let Some(d) = get(PARAM_FAR_CLIP) {
            p.far_clip_m = (d.u.fs_d.value as f32).clamp(0.1, 5000.0);
        }
        if let Some(d) = get(PARAM_GAMMA) {
            p.gamma = (d.u.fs_d.value as f32).clamp(0.1, 5.0);
        }
        if let Some(d) = get(PARAM_INVERT) {
            p.invert = d.u.bd.value != 0;
        }
        if let Some(d) = get(PARAM_PRESERVE_ALPHA) {
            p.preserve_alpha = d.u.bd.value != 0;
        }
    }
    p
}
