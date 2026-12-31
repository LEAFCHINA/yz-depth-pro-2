//! Automatic Chinese / English localization matching BAE's UI language.
//! Precedence:
//! 1. `YZ_DEPTHPRO2_LANG` env override (`zh` / `en`)
//! 2. BAE preferences (`%APPDATA%\BAE\preferences.json` or `~/Library/Application Support/BAE/preferences.json`) -> `appearance.language`
//! 3. `BAE_LANG` -> `LC_ALL` -> `LC_MESSAGES` -> `LANG`
//! 4. Optional host `PFAppSuite::PF_AppGetLanguage` (helps real Adobe hosts; BAE effects return `en_US`)
//! 5. OS locale (`GetUserDefaultLocaleName` on Windows, `defaults read -g AppleLanguages` on macOS)

use std::ffi::CStr;
use std::fs;
use std::path::PathBuf;

use after_effects_sys as ae;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    ZhCn,
    En,
}

impl Lang {
    pub fn parse_tag(tag: &str) -> Option<Self> {
        let low = tag.trim().to_ascii_lowercase();
        if low.starts_with("zh") {
            Some(Self::ZhCn)
        } else if low.starts_with("en") {
            Some(Self::En)
        } else {
            None
        }
    }
}

pub struct ParamStrings {
    pub tier_name: &'static str,
    pub tier_choices: &'static CStr,
    pub temporal_name: &'static str,
    pub temporal_choices: &'static CStr,
    pub kv_cache_name: &'static str,
    pub max_res_name: &'static str,
    pub max_res_choices: &'static CStr,
    pub colorspace_name: &'static str,
    pub colorspace_choices: &'static CStr,
    pub fov_mode_name: &'static str,
    pub fov_mode_choices: &'static CStr,
    pub manual_focal_name: &'static str,
    pub output_mode_name: &'static str,
    pub output_mode_choices: &'static CStr,
    pub depth_mapping_name: &'static str,
    pub depth_mapping_choices: &'static CStr,
    pub near_clip_name: &'static str,
    pub far_clip_name: &'static str,
    pub gamma_name: &'static str,
    pub invert_name: &'static str,
    pub invert_label: &'static CStr,
    pub preserve_alpha_name: &'static str,
    pub preserve_alpha_label: &'static CStr,
    pub clear_cache_name: &'static str,
    pub clear_cache_label: &'static CStr,
    pub help_name: &'static str,
    pub help_label: &'static CStr,
}

impl ParamStrings {
    pub fn for_lang(lang: Lang) -> &'static Self {
        static ZH: ParamStrings = ParamStrings {
            tier_name: "模型档位",
            tier_choices: c"轻量 S (快, 97MB)|均衡 B (推荐, 386MB)|精细 L (高质, 1.3GB)|极致 H+ (最高, 3.5GB)",
            temporal_name: "时序模式",
            temporal_choices: c"单帧独立|视频防抖 (KV缓存)",
            kv_cache_name: "时序缓存帧数",
            max_res_name: "最大推理边长",
            max_res_choices: c"原始分辨率|1920 px|1280 px|960 px|640 px",
            colorspace_name: "输入色彩空间",
            colorspace_choices: c"自动 (32位线性 / 8-16位sRGB)|sRGB|线性 (Linear)",
            fov_mode_name: "焦距模式",
            fov_mode_choices: c"自动估计 (FoV)|手动焦距 (px)",
            manual_focal_name: "手动焦距 (px)",
            output_mode_name: "输出模式",
            output_mode_choices: c"归一化深度图 (Z-Depth)|原始逆深度 (F32)|真实米制深度 (Meters F32)|Turbo 伪彩预览",
            depth_mapping_name: "深度映射",
            depth_mapping_choices: c"逆深度 (近白远黑)|线性米制 (近/远裁切)",
            near_clip_name: "近裁切 (米)",
            far_clip_name: "远裁切 (米)",
            gamma_name: "伽马 (Gamma)",
            invert_name: "反相深度",
            invert_label: c"反转近远",
            preserve_alpha_name: "保留透明通道",
            preserve_alpha_label: c"保留 Alpha",
            clear_cache_name: "缓存管理",
            clear_cache_label: c"清理缓存",
            help_name: "帮助与模型",
            help_label: c"版本与模型下载...",
        };
        static EN: ParamStrings = ParamStrings {
            tier_name: "Model Tier",
            tier_choices: c"Small (Fast, 97MB)|Base (Balanced, 386MB)|Large (High, 1.3GB)|Huge+ (Max, 3.5GB)",
            temporal_name: "Temporal Mode",
            temporal_choices: c"Single Frame|Video Causal KV-Cache",
            kv_cache_name: "KV Cache Frames",
            max_res_name: "Max Resolution",
            max_res_choices: c"Native (Full)|1920 px|1280 px|960 px|640 px",
            colorspace_name: "Input Color Space",
            colorspace_choices: c"Auto (Linear 32f / sRGB 8-16)|sRGB|Linear",
            fov_mode_name: "FoV Mode",
            fov_mode_choices: c"Auto Estimate|Manual Focal Length (px)",
            manual_focal_name: "Manual Focal (px)",
            output_mode_name: "Output Mode",
            output_mode_choices: c"Normalized Z-Depth|Inverse Depth (Raw F32)|Metric Z Depth (Meters F32)|Turbo Colormap",
            depth_mapping_name: "Depth Mapping",
            depth_mapping_choices: c"Inverse Depth (Near=White)|Linear Metric Z (Near/Far)",
            near_clip_name: "Near Clip (m)",
            far_clip_name: "Far Clip (m)",
            gamma_name: "Gamma",
            invert_name: "Invert",
            invert_label: c"Invert Depth",
            preserve_alpha_name: "Preserve Alpha",
            preserve_alpha_label: c"Keep Source Alpha",
            clear_cache_name: "Cache",
            clear_cache_label: c"Clear Cache",
            help_name: "Help & Models",
            help_label: c"Version & Downloads...",
        };
        match lang {
            Lang::ZhCn => &ZH,
            Lang::En => &EN,
        }
    }

    pub fn all_names(&self) -> [&'static str; 16] {
        [
            self.tier_name,
            self.temporal_name,
            self.kv_cache_name,
            self.max_res_name,
            self.colorspace_name,
            self.fov_mode_name,
            self.manual_focal_name,
            self.output_mode_name,
            self.depth_mapping_name,
            self.near_clip_name,
            self.far_clip_name,
            self.gamma_name,
            self.invert_name,
            self.preserve_alpha_name,
            self.clear_cache_name,
            self.help_name,
        ]
    }
}

fn bae_prefs_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .map(|p| p.join("BAE").join("preferences.json"))
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(PathBuf::from).map(|home| {
            home.join("Library")
                .join("Application Support")
                .join("BAE")
                .join("preferences.json")
        })
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        None
    }
}

fn read_bae_pref_language() -> Option<Lang> {
    let path = bae_prefs_path()?;
    let bytes = fs::read(path).ok()?;
    let json: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let lang = json
        .get("appearance")
        .and_then(|a| a.get("language"))
        .and_then(|v| v.as_str())?;
    if lang.eq_ignore_ascii_case("system") {
        None
    } else {
        Lang::parse_tag(lang)
    }
}

fn read_host_app_language(basic: *mut ae::SPBasicSuite) -> Option<Lang> {
    if basic.is_null() {
        return None;
    }
    // SAFETY: Standard PICA AcquireSuite / ReleaseSuite protocol when host supplies pica_basicP.
    unsafe {
        let suite_ref = basic.as_ref()?;
        let acquire = suite_ref.AcquireSuite?;
        let mut ptr: *const std::ffi::c_void = std::ptr::null();
        let err = acquire(
            ae::kPFAppSuite.as_ptr().cast(),
            ae::kPFAppSuiteVersion5 as i32,
            &mut ptr,
        );
        if err != 0 || ptr.is_null() {
            return None;
        }
        let app = ptr.cast::<ae::PFAppSuite5>().as_ref();
        let mut buf = [0 as ae::A_char; 16];
        let lang = app
            .and_then(|s| s.PF_AppGetLanguage)
            .filter(|f| f(buf.as_mut_ptr()) == 0)
            .and_then(|_| CStr::from_ptr(buf.as_ptr()).to_str().ok())
            .and_then(Lang::parse_tag);
        if let Some(release) = suite_ref.ReleaseSuite {
            let _ = release(
                ae::kPFAppSuite.as_ptr().cast(),
                ae::kPFAppSuiteVersion5 as i32,
            );
        }
        // Only treat "zh_CN" as decisive because BAE effects always report "en_US".
        lang.filter(|l| *l == Lang::ZhCn)
    }
}

#[cfg(target_os = "macos")]
fn read_system_locale() -> Lang {
    let Ok(out) = std::process::Command::new("defaults")
        .args(["read", "-g", "AppleLanguages"])
        .output()
    else {
        return Lang::En;
    };
    if !out.status.success() {
        return Lang::En;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        let trimmed = line.trim().trim_matches(|c| matches!(c, '(' | ')' | ',' | '"'));
        if trimmed.is_empty() {
            continue;
        }
        if let Some(lang) = Lang::parse_tag(trimmed) {
            return lang;
        }
        break;
    }
    Lang::En
}

#[cfg(windows)]
fn read_system_locale() -> Lang {
    use windows_sys::Win32::Globalization::GetUserDefaultLocaleName;

    let mut buf = [0u16; 85];
    // SAFETY: Valid buffer length passed to Win32 locale query.
    let len = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
    if len > 1 {
        let name = String::from_utf16_lossy(&buf[..(len as usize - 1)]);
        if let Some(lang) = Lang::parse_tag(&name) {
            return lang;
        }
    }
    Lang::En
}

#[cfg(not(any(windows, target_os = "macos")))]
fn read_system_locale() -> Lang {
    Lang::En
}

pub fn detect_language(pica_basic: *mut ae::SPBasicSuite) -> Lang {
    if let Ok(val) = std::env::var("YZ_DEPTHPRO2_LANG")
        && let Some(lang) = Lang::parse_tag(&val)
    {
        return lang;
    }
    if let Some(lang) = read_bae_pref_language() {
        return lang;
    }
    for key in ["BAE_LANG", "LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(val) = std::env::var(key)
            && let Some(lang) = Lang::parse_tag(&val)
        {
            return lang;
        }
    }
    if let Some(lang) = read_host_app_language(pica_basic) {
        return lang;
    }
    read_system_locale()
}

pub fn detect_language_no_host() -> Lang {
    detect_language(std::ptr::null_mut())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_param_names_fit_within_31_utf8_bytes() {
        for lang in [Lang::ZhCn, Lang::En] {
            for (idx, name) in ParamStrings::for_lang(lang).all_names().iter().enumerate() {
                assert!(
                    name.len() <= 31,
                    "{lang:?} param #{} `{name}` is {} bytes (> 31)",
                    idx + 1,
                    name.len()
                );
                assert!(!name.contains('\0'));
            }
        }
    }

    #[test]
    fn parse_tag_recognizes_zh_and_en() {
        assert_eq!(Lang::parse_tag("zh-CN"), Some(Lang::ZhCn));
        assert_eq!(Lang::parse_tag("zh_TW.UTF-8"), Some(Lang::ZhCn));
        assert_eq!(Lang::parse_tag("en"), Some(Lang::En));
        assert_eq!(Lang::parse_tag("en_US"), Some(Lang::En));
        assert_eq!(Lang::parse_tag("system"), None);
    }
}
