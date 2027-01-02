//! Native Win32 bilingual UI windows (pure `windows-sys`, zero extra crates):
//! 1. Modeless Download Progress Window (auto-opens on `stage == "downloading"`, Cancel button aborts).
//! 2. Modal Help / Version / Model Paths Dialog (wired to `PF_Cmd_DO_DIALOG` and Param #16).

use std::path::Path;
#[cfg(any(windows, target_os = "macos"))]
use std::sync::atomic::{AtomicBool, Ordering};

use crate::i18n::Lang;
use crate::ipc;

pub const VERSION_STR: &str = "0.1.4";
pub const PROJECT_URL: &str = "https://apple-aiml-research.github.io/ml-depth-pro-2/";
pub const GITHUB_URL: &str = "https://github.com/apple-aiml-research/ml-depth-pro-2";
pub const HF_URL: &str = "https://huggingface.co/apple/DepthPro2";
const CDN_BASE: &str = "https://ml-site.cdn-apple.com/models/depth-pro-2/";

pub struct ModelSpec {
    pub tier: &'static str,
    pub approx_zh: &'static str,
    pub approx_en: &'static str,
    pub filename: &'static str,
}

pub const MODELS: [ModelSpec; 5] = [
    ModelSpec {
        tier: "S",
        approx_zh: "约 93 MB",
        approx_en: "~93 MB",
        filename: "depthpro2-s-bgcc6f8bg3.pt",
    },
    ModelSpec {
        tier: "B",
        approx_zh: "约 368 MB",
        approx_en: "~368 MB",
        filename: "depthpro2-b-xb7m9egktw.pt",
    },
    ModelSpec {
        tier: "L",
        approx_zh: "约 1.3 GB",
        approx_en: "~1.3 GB",
        filename: "depthpro2-l-tegstu7fim.pt",
    },
    ModelSpec {
        tier: "H+",
        approx_zh: "约 3.5 GB",
        approx_en: "~3.5 GB",
        filename: "depthpro2-h-eivtm5w7m5.pt",
    },
    ModelSpec {
        tier: "FoV",
        approx_zh: "约 90 MB",
        approx_en: "~90 MB",
        filename: "depthpro2-fov-ew55zg4kq7.pt",
    },
];

pub fn model_filename_for_tier(tier: &str) -> Option<&'static str> {
    MODELS.iter().find(|m| m.tier == tier).map(|m| m.filename)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfirmResult {
    Approved,
    Declined,
    Aborted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnvMissingAction {
    Close,
    OpenHelp,
    Aborted,
}

#[derive(Clone, Debug, Default)]
pub struct ProgressSnapshot {
    pub pct: i32,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub speed_bps: f64,
    pub tier: String,
    pub filename: String,
    pub models_dir: String,
    pub message: String,
}

fn format_bytes(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MB", b / MIB)
    } else if b >= 1024.0 {
        format!("{:.0} KB", b / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn format_eta(seconds: f64, lang: Lang) -> String {
    let s = seconds.round().max(0.0) as u64;
    if s >= 3600 {
        match lang {
            Lang::ZhCn => format!("剩余 {}小时{}分", s / 3600, (s % 3600) / 60),
            Lang::En => format!("ETA {}h {}m", s / 3600, (s % 3600) / 60),
        }
    } else if s >= 60 {
        match lang {
            Lang::ZhCn => format!("剩余 {}分{}秒", s / 60, s % 60),
            Lang::En => format!("ETA {}m {}s", s / 60, s % 60),
        }
    } else {
        match lang {
            Lang::ZhCn => format!("剩余 {s}秒"),
            Lang::En => format!("ETA {s}s"),
        }
    }
}

fn format_stats_line(snap: &ProgressSnapshot, lang: Lang) -> String {
    let mut parts = Vec::new();
    if snap.total_bytes > 0 {
        let pct_f = (snap.downloaded_bytes as f64 / snap.total_bytes as f64 * 100.0).clamp(0.0, 100.0);
        parts.push(format!(
            "{} / {} ({pct_f:.1}%)",
            format_bytes(snap.downloaded_bytes),
            format_bytes(snap.total_bytes)
        ));
    } else if snap.downloaded_bytes > 0 {
        parts.push(match lang {
            Lang::ZhCn => format!("已下载 {}", format_bytes(snap.downloaded_bytes)),
            Lang::En => format!("Downloaded {}", format_bytes(snap.downloaded_bytes)),
        });
    } else {
        parts.push(format!("{}%", snap.pct.clamp(0, 100)));
    }
    if snap.speed_bps > 1.0 {
        parts.push(format!("{}/s", format_bytes(snap.speed_bps as u64)));
        if snap.total_bytes > snap.downloaded_bytes {
            let rem = (snap.total_bytes - snap.downloaded_bytes) as f64 / snap.speed_bps;
            parts.push(format_eta(rem, lang));
        }
    }
    parts.join("   |   ")
}

fn build_models_status_text(models_dir: &Path, lang: Lang) -> String {
    let mut out = String::new();
    for m in &MODELS {
        let path = models_dir.join(m.filename);
        let status = match std::fs::metadata(&path) {
            Ok(meta) if meta.is_file() && meta.len() > 0 => match lang {
                Lang::ZhCn => format!("[已下载 {}]", format_bytes(meta.len())),
                Lang::En => format!("[Installed {}]", format_bytes(meta.len())),
            },
            _ if ipc::is_tier_declined(m.tier) => match lang {
                Lang::ZhCn => "[已取消，清理缓存可重试]".to_owned(),
                Lang::En => "[Cancelled -- Clear Cache to retry]".to_owned(),
            },
            _ => match lang {
                Lang::ZhCn => "[未下载]".to_owned(),
                Lang::En => "[Not downloaded]".to_owned(),
            },
        };
        let approx = match lang {
            Lang::ZhCn => m.approx_zh,
            Lang::En => m.approx_en,
        };
        out.push_str(&format!(
            "{:<4} ({approx:<8})  {:<28}  {status}\r\n",
            m.tier, m.filename
        ));
    }
    out
}

fn build_urls_text(models_dir: &Path, lang: Lang) -> String {
    let mut lines = Vec::new();
    match lang {
        Lang::ZhCn => {
            lines.push("【官方页面】".to_owned());
            lines.push(format!("项目主页: {PROJECT_URL}"));
            lines.push(format!("GitHub 仓库: {GITHUB_URL}"));
            lines.push(format!("HuggingFace: {HF_URL}"));
            lines.push(String::new());
            lines.push("【Apple CDN 权重直链（下载后保留原文件名放入上方模型目录）】".to_owned());
            for m in &MODELS {
                lines.push(format!("{:<4} ({}): {CDN_BASE}{}", m.tier, m.approx_zh, m.filename));
            }
            lines.push(String::new());
            lines.push(format!("目标目录: {}", models_dir.display()));
            lines.push(String::new());
            lines.push("【手动放置说明】".to_owned());
            lines.push("1. 从上方链接下载对应 .pt 文件（首次使用自动估计焦距需同时准备 FoV 权重）。".to_owned());
            lines.push("2. 保持原文件名直接放入目标目录即可，无需重启 BAE（加载与下载均自动校验 SHA-256）。".to_owned());
            let cache_path = if cfg!(target_os = "macos") {
                "~/Library/Caches/BAE/aex-plugins.json"
            } else {
                "%LOCALAPPDATA%\\BAE\\Cache\\aex-plugins.json"
            };
            lines.push(format!("3. 若切换了 BAE 界面语言，删除 {cache_path} 后重启可刷新参数语言缓存。"));
            lines.push("4. 若曾在下载确认或下载途中取消，点击参数「清理缓存」可重新启用自动下载。".to_owned());
            lines.push(String::new());
            lines.push("【许可提示】".to_owned());
            lines.push("插件代码采用 MIT 许可；Apple Depth Pro 2 模型权重受 Apple Machine Learning Research Model License Agreement 约束，仅限非商业研究与学术用途。".to_owned());
        }
        Lang::En => {
            lines.push("[Official Pages]".to_owned());
            lines.push(format!("Project Page: {PROJECT_URL}"));
            lines.push(format!("GitHub: {GITHUB_URL}"));
            lines.push(format!("HuggingFace: {HF_URL}"));
            lines.push(String::new());
            lines.push("[Direct Apple CDN Checkpoints (keep original filenames)]".to_owned());
            for m in &MODELS {
                lines.push(format!("{:<4} ({}): {CDN_BASE}{}", m.tier, m.approx_en, m.filename));
            }
            lines.push(String::new());
            lines.push(format!("Target Folder: {}", models_dir.display()));
            lines.push(String::new());
            lines.push("[Manual Placement]".to_owned());
            lines.push("1. Download the desired .pt file(s) above (auto FoV also uses the FoV file).".to_owned());
            lines.push("2. Place them into the Target Folder with their exact original filenames (SHA-256 is verified automatically).".to_owned());
            let cache_path = if cfg!(target_os = "macos") {
                "~/Library/Caches/BAE/aex-plugins.json"
            } else {
                "%LOCALAPPDATA%\\BAE\\Cache\\aex-plugins.json"
            };
            lines.push(format!("3. After changing BAE's UI language, delete {cache_path} and restart to refresh cached param names."));
            lines.push("4. If a download was cancelled, click \"Clear Cache\" in the effect controls to re-enable auto-download.".to_owned());
            lines.push(String::new());
            lines.push("[License Notice]".to_owned());
            lines.push("Plug-in code: MIT. Apple Depth Pro 2 weights are governed by the Apple Machine Learning Research Model License Agreement (non-commercial research and academic use only).".to_owned());
        }
    }
    lines.join("\r\n")
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::ffi::c_void;
    use std::path::PathBuf;
    use std::ptr;
    use std::sync::atomic::AtomicIsize;
    use std::sync::{Arc, Mutex, Once, mpsc};
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{GlobalFree, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        COLOR_BTNFACE, CreateFontW, DEFAULT_CHARSET, DeleteObject, FW_BOLD, FW_NORMAL, GetDC,
        GetDeviceCaps, HBRUSH, HFONT, HGDIOBJ, LOGPIXELSY, ReleaseDC, UpdateWindow,
    };
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows_sys::Win32::System::Ole::CF_UNICODETEXT;
    use windows_sys::Win32::UI::Controls::{
        ICC_PROGRESS_CLASS, INITCOMMONCONTROLSEX, InitCommonControlsEx, PBM_SETPOS, PBM_SETRANGE32,
        PROGRESS_CLASSW,
    };
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CreateWindowExW, DefWindowProcW, DestroyWindow,
        DispatchMessageW, ES_AUTOHSCROLL, ES_AUTOVSCROLL, ES_MULTILINE, ES_READONLY,
        GWLP_USERDATA, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, IDC_ARROW, LoadCursorW,
        MSG, PostMessageW, PostQuitMessage, RegisterClassExW, SM_CXSCREEN, SM_CYSCREEN, SW_SHOW,
        SendMessageW, SetTimer, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow,
        TranslateMessage, WM_APP, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_SETFONT, WM_TIMER,
        WNDCLASSEXW, WS_BORDER, WS_CAPTION, WS_CHILD, WS_EX_TOPMOST, WS_OVERLAPPED, WS_SYSMENU,
        WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
    };

    const SS_LEFT: u32 = 0x0000_0000;
    const SS_NOPREFIX: u32 = 0x0000_0080;
    const SS_PATHELLIPSIS: u32 = 0x0000_8000;

    const WM_APP_UPDATE: u32 = WM_APP + 1;
    const WM_APP_CLOSE: u32 = WM_APP + 2;
    const TIMER_AUTO_CLOSE: usize = 9001;
    const PBS_SMOOTH: u32 = 0x01;
    const VK_ESCAPE: usize = 0x1B;

    const ID_CANCEL: isize = 1001;
    const ID_OPEN_DIR: isize = 2001;
    const ID_OPEN_URL: isize = 2002;
    const ID_COPY_URLS: isize = 2003;
    const ID_CLOSE: isize = 2004;
    const ID_AGREE: isize = 3001;
    const ID_CONFIRM_CANCEL: isize = 3002;
    const ID_ENV_HELP: isize = 4001;
    const ID_ENV_CLOSE: isize = 4002;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn scale(val: i32, dpi: u32) -> i32 {
        (val as i64 * dpi as i64 / 96) as i32
    }

    fn system_dpi() -> u32 {
        // SAFETY: Querying desktop DC vertical DPI.
        unsafe {
            let dc = GetDC(ptr::null_mut());
            if dc.is_null() {
                return 96;
            }
            let dpi = GetDeviceCaps(dc, LOGPIXELSY as i32).max(96) as u32;
            ReleaseDC(ptr::null_mut(), dc);
            dpi
        }
    }

    fn window_dpi(hwnd: HWND) -> u32 {
        // SAFETY: Calling Win10+ GetDpiForWindow with valid HWND.
        let dpi = unsafe { GetDpiForWindow(hwnd) };
        if dpi >= 96 { dpi } else { system_dpi() }
    }

    fn make_font(lang: Lang, dpi: u32, pt: i32, bold: bool) -> HFONT {
        let face = match lang {
            Lang::ZhCn => wide("Microsoft YaHei UI"),
            Lang::En => wide("Segoe UI"),
        };
        let height = -((pt * dpi as i32) / 72);
        let weight = if bold { FW_BOLD as i32 } else { FW_NORMAL as i32 };
        // SAFETY: Valid font creation parameters; caller deletes via DeleteObject.
        unsafe {
            CreateFontW(
                height,
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                0,
                0,
                0,
                0,
                face.as_ptr(),
            )
        }
    }

    fn set_font(hwnd: HWND, font: HFONT) {
        if !font.is_null() {
            // SAFETY: Valid child window handle and HFONT.
            unsafe {
                SendMessageW(hwnd, WM_SETFONT, font as WPARAM, 1);
            }
        }
    }

    fn set_text(hwnd: HWND, text: &str) {
        let w = wide(text);
        // SAFETY: Valid window handle and NUL-terminated UTF-16 string.
        unsafe {
            SetWindowTextW(hwnd, w.as_ptr());
        }
    }

    fn init_common_controls() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            let icc = INITCOMMONCONTROLSEX {
                dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_PROGRESS_CLASS,
            };
            // SAFETY: Initializing standard progress bar control class.
            unsafe {
                InitCommonControlsEx(&icc);
            }
        });
    }

    fn copy_to_clipboard(hwnd: HWND, text: &str) -> bool {
        let utf16 = wide(text);
        let byte_len = utf16.len() * 2;
        // SAFETY: Standard Win32 CF_UNICODETEXT clipboard protocol.
        unsafe {
            if OpenClipboard(hwnd) == 0 {
                return false;
            }
            EmptyClipboard();
            let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
            if hmem.is_null() {
                CloseClipboard();
                return false;
            }
            let ptr = GlobalLock(hmem).cast::<u8>();
            if ptr.is_null() {
                let _ = GlobalFree(hmem);
                CloseClipboard();
                return false;
            }
            ptr::copy_nonoverlapping(utf16.as_ptr().cast::<u8>(), ptr, byte_len);
            GlobalUnlock(hmem);
            let ok = !SetClipboardData(CF_UNICODETEXT as u32, hmem).is_null();
            if !ok {
                // Only free hmem on failure; Windows owns it after SetClipboardData succeeds.
                let _ = GlobalFree(hmem);
            }
            CloseClipboard();
            ok
        }
    }

    fn shell_open(target: &str) {
        let op = wide("open");
        let tgt = wide(target);
        // SAFETY: ShellExecuteW opens folder or HTTPS URL with system default handler.
        unsafe {
            ShellExecuteW(
                ptr::null_mut(),
                op.as_ptr(),
                tgt.as_ptr(),
                ptr::null(),
                ptr::null(),
                SW_SHOW,
            );
        }
    }

    fn center_rect(w: i32, h: i32) -> (i32, i32) {
        // SAFETY: Querying primary screen dimensions.
        unsafe {
            let sw = GetSystemMetrics(SM_CXSCREEN);
            let sh = GetSystemMetrics(SM_CYSCREEN);
            (((sw - w) / 2).max(0), ((sh - h) / 2).max(0))
        }
    }

    fn create_child(
        class: &str,
        text: &str,
        style: u32,
        rect: (i32, i32, i32, i32),
        parent: HWND,
        id: isize,
        hinst: HINSTANCE,
    ) -> HWND {
        let cls = wide(class);
        let txt = wide(text);
        // SAFETY: Valid parent window and UTF-16 buffers.
        unsafe {
            CreateWindowExW(
                0,
                cls.as_ptr(),
                txt.as_ptr(),
                WS_CHILD | WS_VISIBLE | style,
                rect.0,
                rect.1,
                rect.2,
                rect.3,
                parent,
                id as *mut c_void,
                hinst,
                ptr::null(),
            )
        }
    }

    // ------------------------------------------------------------------
    // Modeless Download Progress Window
    // ------------------------------------------------------------------

    struct ProgressUiState {
        lang: Lang,
        snapshot: Arc<Mutex<ProgressSnapshot>>,
        cancelled: Arc<AtomicBool>,
        hwnd_heading: HWND,
        hwnd_bar: HWND,
        hwnd_stats: HWND,
        hwnd_file: HWND,
        hwnd_dir: HWND,
        hwnd_cancel: HWND,
        font_normal: HFONT,
        font_bold: HFONT,
    }

    unsafe fn apply_progress_state(st: &ProgressUiState) {
        let snap = st.snapshot.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let heading = if !snap.tier.is_empty() {
            match st.lang {
                Lang::ZhCn => format!("正在下载 Depth Pro 2 {} 模型...", snap.tier),
                Lang::En => format!("Downloading Depth Pro 2 {} Model...", snap.tier),
            }
        } else {
            match st.lang {
                Lang::ZhCn => "正在下载 Depth Pro 2 模型...".to_owned(),
                Lang::En => "Downloading Depth Pro 2 Model...".to_owned(),
            }
        };
        set_text(st.hwnd_heading, &heading);

        let bar_pos = if snap.total_bytes > 0 {
            ((snap.downloaded_bytes as f64 / snap.total_bytes as f64) * 1000.0)
                .round()
                .clamp(0.0, 1000.0) as isize
        } else {
            (snap.pct.clamp(0, 100) * 10) as isize
        };
        // SAFETY: Valid progress bar HWND.
        unsafe {
            SendMessageW(st.hwnd_bar, PBM_SETPOS, bar_pos as WPARAM, 0);
        }
        set_text(st.hwnd_stats, &format_stats_line(&snap, st.lang));
        if !snap.filename.is_empty() {
            let line = match st.lang {
                Lang::ZhCn => format!("文件: {}", snap.filename),
                Lang::En => format!("File: {}", snap.filename),
            };
            set_text(st.hwnd_file, &line);
        }
        if !snap.models_dir.is_empty() {
            let line = match st.lang {
                Lang::ZhCn => format!("位置: {}", snap.models_dir),
                Lang::En => format!("Folder: {}", snap.models_dir),
            };
            set_text(st.hwnd_dir, &line);
        }
    }

    unsafe extern "system" fn progress_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        // SAFETY: Pointer stored in GWLP_USERDATA lives until after WM_DESTROY loop exits.
        unsafe {
            let st_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ProgressUiState;
            match msg {
                WM_APP_UPDATE => {
                    if let Some(st) = st_ptr.as_ref() {
                        apply_progress_state(st);
                    }
                    0
                }
                WM_APP_CLOSE => {
                    DestroyWindow(hwnd);
                    0
                }
                WM_COMMAND => {
                    if (wparam & 0xFFFF) as isize == ID_CANCEL
                        && let Some(st) = st_ptr.as_ref()
                    {
                        st.cancelled.store(true, Ordering::Release);
                        let cancelling = match st.lang {
                            Lang::ZhCn => "正在取消...",
                            Lang::En => "Cancelling...",
                        };
                        set_text(st.hwnd_cancel, cancelling);
                        EnableWindow(st.hwnd_cancel, 0);
                    }
                    0
                }
                WM_CLOSE => {
                    if let Some(st) = st_ptr.as_ref() {
                        st.cancelled.store(true, Ordering::Release);
                    }
                    DestroyWindow(hwnd);
                    0
                }
                WM_TIMER if wparam == TIMER_AUTO_CLOSE => {
                    DestroyWindow(hwnd);
                    0
                }
                WM_DESTROY => {
                    if let Some(st) = st_ptr.as_ref() {
                        if !st.font_normal.is_null() {
                            DeleteObject(st.font_normal as HGDIOBJ);
                        }
                        if !st.font_bold.is_null() {
                            DeleteObject(st.font_bold as HGDIOBJ);
                        }
                    }
                    PostQuitMessage(0);
                    0
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
    }

    fn register_progress_class(hinst: HINSTANCE) {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            let cls = wide("YZDepthPro2ProgressWnd");
            // SAFETY: Registering static window class once per DLL instance.
            unsafe {
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    style: 0,
                    lpfnWndProc: Some(progress_wnd_proc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: hinst,
                    hIcon: ptr::null_mut(),
                    hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
                    hbrBackground: (COLOR_BTNFACE + 1) as HBRUSH,
                    lpszMenuName: ptr::null(),
                    lpszClassName: cls.as_ptr(),
                    hIconSm: ptr::null_mut(),
                };
                RegisterClassExW(&wc);
            }
        });
    }

    pub struct DownloadProgressWindow {
        hwnd: isize,
        snapshot: Arc<Mutex<ProgressSnapshot>>,
        cancelled: Arc<AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl DownloadProgressWindow {
        pub fn open(lang: Lang, initial: ProgressSnapshot, auto_close_ms: Option<u64>) -> Self {
            init_common_controls();
            let snapshot = Arc::new(Mutex::new(initial));
            let cancelled = Arc::new(AtomicBool::new(false));
            let snap_bg = Arc::clone(&snapshot);
            let cancel_bg = Arc::clone(&cancelled);
            let (tx, rx) = mpsc::sync_channel::<isize>(1);

            let thread = std::thread::Builder::new()
                .name("yz-dp2-progress".into())
                .spawn(move || {
                    // SAFETY: Dedicated Win32 GUI thread owns its HWND and message loop.
                    unsafe {
                        let hinst = GetModuleHandleW(ptr::null());
                        register_progress_class(hinst);
                        let dpi = system_dpi();
                        let cw = scale(540, dpi);
                        let ch = scale(186, dpi);
                        let (x, y) = center_rect(cw, ch);
                        let cls = wide("YZDepthPro2ProgressWnd");
                        let title = match lang {
                            Lang::ZhCn => wide("YZ Depth pro2 — 正在下载模型"),
                            Lang::En => wide("YZ Depth pro2 — Downloading Model"),
                        };
                        let hwnd = CreateWindowExW(
                            WS_EX_TOPMOST,
                            cls.as_ptr(),
                            title.as_ptr(),
                            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
                            x,
                            y,
                            cw + scale(16, dpi),
                            ch + scale(39, dpi),
                            ptr::null_mut(),
                            ptr::null_mut(),
                            hinst,
                            ptr::null(),
                        );
                        if hwnd.is_null() {
                            let _ = tx.send(0);
                            return;
                        }
                        let dpi = window_dpi(hwnd);
                        let cw = scale(540, dpi);
                        let ch = scale(186, dpi);
                        let (x, y) = center_rect(cw, ch);
                        SetWindowPos(
                            hwnd,
                            ptr::null_mut(),
                            x,
                            y,
                            cw + scale(16, dpi),
                            ch + scale(39, dpi),
                            0,
                        );
                        let font_normal = make_font(lang, dpi, 9, false);
                        let font_bold = make_font(lang, dpi, 10, true);
                        let pad = scale(18, dpi);
                        let inner_w = cw - pad * 2;

                        let heading = create_child(
                            "STATIC",
                            "",
                            SS_LEFT | SS_NOPREFIX,
                            (pad, scale(14, dpi), inner_w, scale(22, dpi)),
                            hwnd,
                            0,
                            hinst,
                        );
                        set_font(heading, font_bold);

                        let bar_cls = PROGRESS_CLASSW;
                        let bar = CreateWindowExW(
                            0,
                            bar_cls,
                            ptr::null(),
                            WS_CHILD | WS_VISIBLE | PBS_SMOOTH,
                            pad,
                            scale(44, dpi),
                            inner_w,
                            scale(22, dpi),
                            hwnd,
                            ptr::null_mut(),
                            hinst,
                            ptr::null(),
                        );
                        SendMessageW(bar, PBM_SETRANGE32, 0, 1000);

                        let stats = create_child(
                            "STATIC",
                            "",
                            SS_LEFT | SS_NOPREFIX,
                            (pad, scale(74, dpi), inner_w, scale(20, dpi)),
                            hwnd,
                            0,
                            hinst,
                        );
                        set_font(stats, font_normal);

                        let file = create_child(
                            "STATIC",
                            "",
                            SS_LEFT | SS_NOPREFIX | SS_PATHELLIPSIS,
                            (pad, scale(98, dpi), inner_w, scale(18, dpi)),
                            hwnd,
                            0,
                            hinst,
                        );
                        set_font(file, font_normal);

                        let dir = create_child(
                            "STATIC",
                            "",
                            SS_LEFT | SS_NOPREFIX | SS_PATHELLIPSIS,
                            (pad, scale(118, dpi), inner_w, scale(18, dpi)),
                            hwnd,
                            0,
                            hinst,
                        );
                        set_font(dir, font_normal);

                        let cancel_txt = match lang {
                            Lang::ZhCn => "取消",
                            Lang::En => "Cancel",
                        };
                        let btn_w = scale(96, dpi);
                        let btn_h = scale(28, dpi);
                        let btn = create_child(
                            "BUTTON",
                            cancel_txt,
                            BS_PUSHBUTTON as u32 | WS_TABSTOP,
                            (cw - pad - btn_w, scale(146, dpi), btn_w, btn_h),
                            hwnd,
                            ID_CANCEL,
                            hinst,
                        );
                        set_font(btn, font_normal);

                        let mut state = Box::new(ProgressUiState {
                            lang,
                            snapshot: snap_bg,
                            cancelled: cancel_bg,
                            hwnd_heading: heading,
                            hwnd_bar: bar,
                            hwnd_stats: stats,
                            hwnd_file: file,
                            hwnd_dir: dir,
                            hwnd_cancel: btn,
                            font_normal,
                            font_bold,
                        });
                        apply_progress_state(&state);
                        SetWindowLongPtrW(
                            hwnd,
                            GWLP_USERDATA,
                            std::ptr::from_mut(state.as_mut()) as isize,
                        );
                        ShowWindow(hwnd, SW_SHOW);
                        UpdateWindow(hwnd);
                        if let Some(ms) = auto_close_ms {
                            SetTimer(hwnd, TIMER_AUTO_CLOSE, ms as u32, None);
                        }
                        let _ = tx.send(hwnd as isize);

                        let mut msg: MSG = std::mem::zeroed();
                        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                            TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                        drop(state);
                    }
                })
                .ok();

            let hwnd = rx.recv_timeout(Duration::from_secs(2)).unwrap_or(0);
            Self {
                hwnd,
                snapshot,
                cancelled,
                thread,
            }
        }

        pub fn update(&self, snap: ProgressSnapshot) {
            *self.snapshot.lock().unwrap_or_else(|e| e.into_inner()) = snap;
            if self.hwnd != 0 {
                // SAFETY: Posting WM_APP_UPDATE wakes the progress thread safely.
                unsafe {
                    PostMessageW(self.hwnd as HWND, WM_APP_UPDATE, 0, 0);
                }
            }
        }

        pub fn is_cancelled(&self) -> bool {
            self.cancelled.load(Ordering::Acquire)
        }

        pub fn join(mut self) {
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    impl Drop for DownloadProgressWindow {
        fn drop(&mut self) {
            if self.hwnd != 0 {
                // SAFETY: Signals the modeless window to destroy itself and exit its loop.
                unsafe {
                    PostMessageW(self.hwnd as HWND, WM_APP_CLOSE, 0, 0);
                }
                self.hwnd = 0;
            }
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    // ------------------------------------------------------------------
    // Modal Help / Version / Models Dialog
    // ------------------------------------------------------------------

    struct HelpDialogState {
        lang: Lang,
        models_dir: PathBuf,
        urls_text: String,
        hwnd_copy: HWND,
        font_normal: HFONT,
        font_bold: HFONT,
        font_title: HFONT,
        font_mono: HFONT,
    }

    unsafe extern "system" fn help_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        // SAFETY: GWLP_USERDATA points to HelpDialogState living for the whole message loop.
        unsafe {
            let st_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HelpDialogState;
            match msg {
                WM_COMMAND => {
                    let id = (wparam & 0xFFFF) as isize;
                    if let Some(st) = st_ptr.as_ref() {
                        match id {
                            ID_OPEN_DIR => {
                                let _ = std::fs::create_dir_all(&st.models_dir);
                                shell_open(&st.models_dir.to_string_lossy());
                            }
                            ID_OPEN_URL => {
                                shell_open(HF_URL);
                            }
                            ID_COPY_URLS => {
                                let copied = copy_to_clipboard(hwnd, &st.urls_text);
                                let label = match (st.lang, copied) {
                                    (Lang::ZhCn, true) => "已复制链接",
                                    (Lang::En, true) => "Copied!",
                                    (Lang::ZhCn, false) => "复制失败",
                                    (Lang::En, false) => "Copy failed",
                                };
                                set_text(st.hwnd_copy, label);
                            }
                            ID_CLOSE => {
                                DestroyWindow(hwnd);
                            }
                            _ => {}
                        }
                    }
                    0
                }
                WM_CLOSE => {
                    DestroyWindow(hwnd);
                    0
                }
                WM_TIMER if wparam == TIMER_AUTO_CLOSE => {
                    DestroyWindow(hwnd);
                    0
                }
                WM_DESTROY => {
                    if let Some(st) = st_ptr.as_ref() {
                        for f in [st.font_normal, st.font_bold, st.font_title, st.font_mono] {
                            if !f.is_null() {
                                DeleteObject(f as HGDIOBJ);
                            }
                        }
                    }
                    PostQuitMessage(0);
                    0
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
    }

    fn register_help_class(hinst: HINSTANCE) {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            let cls = wide("YZDepthPro2HelpWnd");
            // SAFETY: Registering static dialog window class once.
            unsafe {
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    style: 0,
                    lpfnWndProc: Some(help_wnd_proc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: hinst,
                    hIcon: ptr::null_mut(),
                    hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
                    hbrBackground: (COLOR_BTNFACE + 1) as HBRUSH,
                    lpszMenuName: ptr::null(),
                    lpszClassName: cls.as_ptr(),
                    hIconSm: ptr::null_mut(),
                };
                RegisterClassExW(&wc);
            }
        });
    }

    pub fn show_help_dialog_with_timeout(lang: Lang, auto_close_ms: Option<u64>) {
        let models_dir = ipc::resolve_models_dir();
        let status_summary = match ipc::quick_ping_summary() {
            Some(s) => {
                let loaded = if s.loaded_tier.is_empty() {
                    match lang {
                        Lang::ZhCn => "未加载".to_owned(),
                        Lang::En => "none".to_owned(),
                    }
                } else {
                    s.loaded_tier
                };
                match lang {
                    Lang::ZhCn => format!(
                        "守护进程: 运行中   |   设备: {}   |   可用显存: {} MB   |   已加载档位: {loaded}",
                        s.gpu, s.vram_free_mb
                    ),
                    Lang::En => format!(
                        "Daemon: Running   |   GPU: {}   |   Free VRAM: {} MB   |   Loaded Tier: {loaded}",
                        s.gpu, s.vram_free_mb
                    ),
                }
            }
            None => match lang {
                Lang::ZhCn => "守护进程: 未启动（渲染第一帧时自动后台启动，空闲 30 分钟自动退出）".to_owned(),
                Lang::En => "Daemon: Idle (auto-starts on first render; exits after 30 min idle)".to_owned(),
            },
        };
        let models_status = build_models_status_text(&models_dir, lang);
        let urls_text = build_urls_text(&models_dir, lang);
        let env_summary = build_env_status_line(lang);

        // SAFETY: Standard Win32 dialog window creation and modal message pump.
        unsafe {
            let hinst = GetModuleHandleW(ptr::null());
            register_help_class(hinst);
            let dpi = system_dpi();
            let cw = scale(690, dpi);
            let ch = scale(574, dpi);
            let (x, y) = center_rect(cw, ch);
            let cls = wide("YZDepthPro2HelpWnd");
            let title = match lang {
                Lang::ZhCn => wide("YZ Depth pro2 — 版本与模型下载"),
                Lang::En => wide("YZ Depth pro2 — Version & Models"),
            };
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST,
                cls.as_ptr(),
                title.as_ptr(),
                WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
                x,
                y,
                cw + scale(16, dpi),
                ch + scale(39, dpi),
                ptr::null_mut(),
                ptr::null_mut(),
                hinst,
                ptr::null(),
            );
            if hwnd.is_null() {
                return;
            }
            let dpi = window_dpi(hwnd);
            let cw = scale(690, dpi);
            let ch = scale(574, dpi);
            let (x, y) = center_rect(cw, ch);
            SetWindowPos(
                hwnd,
                ptr::null_mut(),
                x,
                y,
                cw + scale(16, dpi),
                ch + scale(39, dpi),
                0,
            );

            let font_normal = make_font(lang, dpi, 9, false);
            let font_bold = make_font(lang, dpi, 9, true);
            let font_title = make_font(lang, dpi, 14, true);
            let font_mono = {
                let face = wide("Consolas");
                CreateFontW(
                    -((9 * dpi as i32) / 72),
                    0,
                    0,
                    0,
                    FW_NORMAL as i32,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET as u32,
                    0,
                    0,
                    0,
                    0,
                    face.as_ptr(),
                )
            };

            let pad = scale(18, dpi);
            let inner_w = cw - pad * 2;
            let mut cur_y = scale(14, dpi);

            let title_lbl = create_child(
                "STATIC",
                &format!("YZ Depth pro2  v{VERSION_STR}"),
                SS_LEFT | SS_NOPREFIX,
                (pad, cur_y, inner_w, scale(28, dpi)),
                hwnd,
                0,
                hinst,
            );
            set_font(title_lbl, font_title);
            cur_y += scale(28, dpi);

            let sub_txt = match lang {
                Lang::ZhCn => "YZ Tools  ·  插件代码 MIT 许可  ·  权重由用户按需下载（仅限非商业研究用途）",
                Lang::En => "YZ Tools  ·  Plug-in Code: MIT License  ·  BYO Weights (Non-Commercial Research Only)",
            };
            let sub_lbl = create_child(
                "STATIC",
                sub_txt,
                SS_LEFT | SS_NOPREFIX,
                (pad, cur_y, inner_w, scale(20, dpi)),
                hwnd,
                0,
                hinst,
            );
            set_font(sub_lbl, font_normal);
            cur_y += scale(24, dpi);

            let status_lbl = create_child(
                "STATIC",
                &status_summary,
                SS_LEFT | SS_NOPREFIX,
                (pad, cur_y, inner_w, scale(32, dpi)),
                hwnd,
                0,
                hinst,
            );
            set_font(status_lbl, font_normal);
            cur_y += scale(34, dpi);

            let env_lbl = create_child(
                "STATIC",
                &env_summary,
                SS_LEFT | SS_NOPREFIX | SS_PATHELLIPSIS,
                (pad, cur_y, inner_w, scale(19, dpi)),
                hwnd,
                0,
                hinst,
            );
            set_font(env_lbl, font_normal);
            cur_y += scale(26, dpi);

            let dir_hdr_txt = match lang {
                Lang::ZhCn => "模型存放目录（放到这里，保持原文件名）：",
                Lang::En => "Models Directory (place .pt files here with original filenames):",
            };
            let dir_hdr = create_child(
                "STATIC",
                dir_hdr_txt,
                SS_LEFT | SS_NOPREFIX,
                (pad, cur_y, inner_w, scale(18, dpi)),
                hwnd,
                0,
                hinst,
            );
            set_font(dir_hdr, font_bold);
            cur_y += scale(20, dpi);

            let dir_edit = create_child(
                "EDIT",
                &models_dir.to_string_lossy(),
                WS_BORDER | WS_TABSTOP | ES_READONLY as u32 | ES_AUTOHSCROLL as u32,
                (pad, cur_y, inner_w, scale(24, dpi)),
                hwnd,
                0,
                hinst,
            );
            set_font(dir_edit, font_normal);
            cur_y += scale(32, dpi);

            let inv_hdr_txt = match lang {
                Lang::ZhCn => "本地模型状态：",
                Lang::En => "Local Model Status:",
            };
            let inv_hdr = create_child(
                "STATIC",
                inv_hdr_txt,
                SS_LEFT | SS_NOPREFIX,
                (pad, cur_y, inner_w, scale(18, dpi)),
                hwnd,
                0,
                hinst,
            );
            set_font(inv_hdr, font_bold);
            cur_y += scale(20, dpi);

            let inv_edit = create_child(
                "EDIT",
                &models_status,
                WS_BORDER | ES_MULTILINE as u32 | ES_READONLY as u32,
                (pad, cur_y, inner_w, scale(96, dpi)),
                hwnd,
                0,
                hinst,
            );
            set_font(inv_edit, font_mono);
            cur_y += scale(106, dpi);

            let urls_hdr_txt = match lang {
                Lang::ZhCn => "官方下载地址与说明（可选中复制）：",
                Lang::En => "Official Download URLs & Notes (selectable):",
            };
            let urls_hdr = create_child(
                "STATIC",
                urls_hdr_txt,
                SS_LEFT | SS_NOPREFIX,
                (pad, cur_y, inner_w, scale(18, dpi)),
                hwnd,
                0,
                hinst,
            );
            set_font(urls_hdr, font_bold);
            cur_y += scale(20, dpi);

            let btn_h = scale(32, dpi);
            let urls_h = (ch - cur_y - btn_h - scale(28, dpi)).max(scale(140, dpi));
            let urls_edit = create_child(
                "EDIT",
                &urls_text,
                WS_BORDER
                    | WS_VSCROLL
                    | WS_TABSTOP
                    | ES_MULTILINE as u32
                    | ES_READONLY as u32
                    | ES_AUTOVSCROLL as u32,
                (pad, cur_y, inner_w, urls_h),
                hwnd,
                0,
                hinst,
            );
            set_font(urls_edit, font_normal);

            let btn_y = ch - btn_h - scale(14, dpi);
            let gap = scale(10, dpi);
            let (open_dir_txt, open_url_txt, copy_txt, close_txt) = match lang {
                Lang::ZhCn => ("打开模型目录", "打开下载主页", "复制下载链接", "关闭"),
                Lang::En => ("Open Models Folder", "Open Download Page", "Copy URLs", "Close"),
            };
            let b1 = create_child(
                "BUTTON",
                open_dir_txt,
                BS_PUSHBUTTON as u32 | WS_TABSTOP,
                (pad, btn_y, scale(146, dpi), btn_h),
                hwnd,
                ID_OPEN_DIR,
                hinst,
            );
            let b2 = create_child(
                "BUTTON",
                open_url_txt,
                BS_PUSHBUTTON as u32 | WS_TABSTOP,
                (pad + scale(146, dpi) + gap, btn_y, scale(146, dpi), btn_h),
                hwnd,
                ID_OPEN_URL,
                hinst,
            );
            let b3 = create_child(
                "BUTTON",
                copy_txt,
                BS_PUSHBUTTON as u32 | WS_TABSTOP,
                (
                    pad + scale(292, dpi) + gap * 2,
                    btn_y,
                    scale(128, dpi),
                    btn_h,
                ),
                hwnd,
                ID_COPY_URLS,
                hinst,
            );
            let b4 = create_child(
                "BUTTON",
                close_txt,
                BS_DEFPUSHBUTTON as u32 | WS_TABSTOP,
                (cw - pad - scale(100, dpi), btn_y, scale(100, dpi), btn_h),
                hwnd,
                ID_CLOSE,
                hinst,
            );
            for b in [b1, b2, b3, b4] {
                set_font(b, font_normal);
            }

            let mut state = Box::new(HelpDialogState {
                lang,
                models_dir,
                urls_text,
                hwnd_copy: b3,
                font_normal,
                font_bold,
                font_title,
                font_mono,
            });
            SetWindowLongPtrW(
                hwnd,
                GWLP_USERDATA,
                std::ptr::from_mut(state.as_mut()) as isize,
            );
            ShowWindow(hwnd, SW_SHOW);
            UpdateWindow(hwnd);
            if let Some(ms) = auto_close_ms {
                SetTimer(hwnd, TIMER_AUTO_CLOSE, ms as u32, None);
            }

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                if msg.message == windows_sys::Win32::UI::WindowsAndMessaging::WM_KEYDOWN
                    && msg.wParam == VK_ESCAPE
                {
                    DestroyWindow(hwnd);
                    continue;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            drop(state);
        }
    }

    // ------------------------------------------------------------------
    // Modal First-Download Confirmation Dialog (Watchdog-Safe Thread)
    // ------------------------------------------------------------------

    struct ConfirmDialogState {
        result_tx: mpsc::Sender<ConfirmResult>,
        sent: bool,
        font_normal: HFONT,
        font_bold: HFONT,
        font_title: HFONT,
        font_mono: HFONT,
    }

    impl ConfirmDialogState {
        fn send_once(&mut self, res: ConfirmResult) {
            if !self.sent {
                self.sent = true;
                let _ = self.result_tx.send(res);
            }
        }
    }

    unsafe extern "system" fn confirm_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        // SAFETY: GWLP_USERDATA points to ConfirmDialogState living for the whole message loop.
        unsafe {
            let st_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut ConfirmDialogState;
            match msg {
                WM_COMMAND => {
                    let id = (wparam & 0xFFFF) as isize;
                    if let Some(st) = st_ptr.as_mut() {
                        match id {
                            ID_AGREE => {
                                st.send_once(ConfirmResult::Approved);
                                DestroyWindow(hwnd);
                            }
                            ID_CONFIRM_CANCEL => {
                                st.send_once(ConfirmResult::Declined);
                                DestroyWindow(hwnd);
                            }
                            _ => {}
                        }
                    }
                    0
                }
                WM_APP_CLOSE => {
                    if let Some(st) = st_ptr.as_mut() {
                        st.send_once(ConfirmResult::Aborted);
                    }
                    DestroyWindow(hwnd);
                    0
                }
                WM_CLOSE => {
                    if let Some(st) = st_ptr.as_mut() {
                        st.send_once(ConfirmResult::Declined);
                    }
                    DestroyWindow(hwnd);
                    0
                }
                WM_TIMER if wparam == TIMER_AUTO_CLOSE => {
                    if let Some(st) = st_ptr.as_mut() {
                        st.send_once(ConfirmResult::Declined);
                    }
                    DestroyWindow(hwnd);
                    0
                }
                WM_DESTROY => {
                    if let Some(st) = st_ptr.as_mut() {
                        st.send_once(ConfirmResult::Declined);
                        for f in [st.font_normal, st.font_bold, st.font_title, st.font_mono] {
                            if !f.is_null() {
                                DeleteObject(f as HGDIOBJ);
                            }
                        }
                    }
                    PostQuitMessage(0);
                    0
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
    }

    fn register_confirm_class(hinst: HINSTANCE) {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            let cls = wide("YZDepthPro2ConfirmWnd");
            // SAFETY: Registering static confirmation dialog window class once.
            unsafe {
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    style: 0,
                    lpfnWndProc: Some(confirm_wnd_proc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: hinst,
                    hIcon: ptr::null_mut(),
                    hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
                    hbrBackground: (COLOR_BTNFACE + 1) as HBRUSH,
                    lpszMenuName: ptr::null(),
                    lpszClassName: cls.as_ptr(),
                    hIconSm: ptr::null_mut(),
                };
                RegisterClassExW(&wc);
            }
        });
    }

    pub fn confirm_model_download_with_timeout(
        lang: Lang,
        missing: &[ipc::MissingCheckpoint],
        models_dir: &Path,
        auto_close_ms: Option<u64>,
        abort_check: &mut dyn FnMut() -> bool,
        keepalive: &mut dyn FnMut(),
    ) -> ConfirmResult {
        let copy = build_confirm_copy(lang, missing, models_dir);
        let (tx, rx) = mpsc::channel::<ConfirmResult>();
        let hwnd_slot = Arc::new(AtomicIsize::new(0));
        let abort_flag = Arc::new(AtomicBool::new(false));
        let hwnd_thread = Arc::clone(&hwnd_slot);
        let abort_thread = Arc::clone(&abort_flag);

        // Run the Win32 message loop on a dedicated thread so the render thread can keep
        // polling PF_ABORT and emitting lightweight keepalive pulses (Patience::FRAME safety).
        let join = std::thread::spawn(move || {
            // SAFETY: Standard Win32 dialog window creation and modal message pump.
            unsafe {
                let hinst = GetModuleHandleW(ptr::null());
                register_confirm_class(hinst);
                let dpi = system_dpi();
                let cw = scale(640, dpi);
                let ch = scale(428, dpi);
                let (x, y) = center_rect(cw, ch);
                let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU;
                let cls_w = wide("YZDepthPro2ConfirmWnd");
                let title_w = wide(&copy.title);
                let hwnd = CreateWindowExW(
                    WS_EX_TOPMOST,
                    cls_w.as_ptr(),
                    title_w.as_ptr(),
                    style,
                    x,
                    y,
                    cw + scale(16, dpi),
                    ch + scale(39, dpi),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    hinst,
                    ptr::null(),
                );
                if hwnd.is_null() {
                    let _ = tx.send(ConfirmResult::Declined);
                    return;
                }
                hwnd_thread.store(hwnd as isize, Ordering::SeqCst);
                if abort_thread.load(Ordering::SeqCst) {
                    let _ = tx.send(ConfirmResult::Aborted);
                    DestroyWindow(hwnd);
                    return;
                }

                let dpi = window_dpi(hwnd);
                let cw = scale(640, dpi);
                let ch = scale(428, dpi);
                let (x, y) = center_rect(cw, ch);
                SetWindowPos(
                    hwnd,
                    ptr::null_mut(),
                    x,
                    y,
                    cw + scale(16, dpi),
                    ch + scale(39, dpi),
                    0,
                );
                let font_normal = make_font(lang, dpi, 9, false);
                let font_bold = make_font(lang, dpi, 9, true);
                let font_title = make_font(lang, dpi, 12, true);
                let font_mono = {
                    let face = wide("Consolas");
                    CreateFontW(
                        -((9 * dpi as i32) / 72),
                        0,
                        0,
                        0,
                        FW_NORMAL as i32,
                        0,
                        0,
                        0,
                        DEFAULT_CHARSET as u32,
                        0,
                        0,
                        0,
                        0,
                        face.as_ptr(),
                    )
                };

                let pad = scale(18, dpi);
                let inner_w = cw - pad * 2;
                let mut cur_y = scale(14, dpi);

                let heading = create_child(
                    "STATIC",
                    &copy.heading,
                    SS_LEFT | SS_NOPREFIX,
                    (pad, cur_y, inner_w, scale(26, dpi)),
                    hwnd,
                    0,
                    hinst,
                );
                set_font(heading, font_title);
                cur_y += scale(28, dpi);

                let sub = create_child(
                    "STATIC",
                    &copy.subtitle,
                    SS_LEFT | SS_NOPREFIX,
                    (pad, cur_y, inner_w, scale(20, dpi)),
                    hwnd,
                    0,
                    hinst,
                );
                set_font(sub, font_normal);
                cur_y += scale(24, dpi);

                let files_edit = create_child(
                    "EDIT",
                    &copy.files_block,
                    WS_BORDER
                        | WS_VSCROLL
                        | ES_MULTILINE as u32
                        | ES_READONLY as u32
                        | ES_AUTOVSCROLL as u32,
                    (pad, cur_y, inner_w, scale(108, dpi)),
                    hwnd,
                    0,
                    hinst,
                );
                set_font(files_edit, font_mono);
                cur_y += scale(116, dpi);

                let src_lbl = create_child(
                    "STATIC",
                    &copy.source_line,
                    SS_LEFT | SS_NOPREFIX,
                    (pad, cur_y, inner_w, scale(19, dpi)),
                    hwnd,
                    0,
                    hinst,
                );
                set_font(src_lbl, font_normal);
                cur_y += scale(20, dpi);

                let dir_lbl = create_child(
                    "STATIC",
                    &copy.dir_line,
                    SS_LEFT | SS_NOPREFIX | SS_PATHELLIPSIS,
                    (pad, cur_y, inner_w, scale(19, dpi)),
                    hwnd,
                    0,
                    hinst,
                );
                set_font(dir_lbl, font_normal);
                cur_y += scale(24, dpi);

                let lic_hdr = create_child(
                    "STATIC",
                    &copy.license_heading,
                    SS_LEFT | SS_NOPREFIX,
                    (pad, cur_y, inner_w, scale(20, dpi)),
                    hwnd,
                    0,
                    hinst,
                );
                set_font(lic_hdr, font_bold);
                cur_y += scale(22, dpi);

                let lic_edit = create_child(
                    "EDIT",
                    &copy.license_body,
                    WS_BORDER | ES_MULTILINE as u32 | ES_READONLY as u32,
                    (pad, cur_y, inner_w, scale(66, dpi)),
                    hwnd,
                    0,
                    hinst,
                );
                set_font(lic_edit, font_normal);
                cur_y += scale(74, dpi);

                let footer = create_child(
                    "STATIC",
                    &copy.footer_note,
                    SS_LEFT | SS_NOPREFIX,
                    (pad, cur_y, inner_w, scale(36, dpi)),
                    hwnd,
                    0,
                    hinst,
                );
                set_font(footer, font_normal);

                let btn_h = scale(32, dpi);
                let btn_y = ch - btn_h - scale(14, dpi);
                let cancel_w = scale(96, dpi);
                let agree_w = scale(146, dpi);
                let gap = scale(10, dpi);
                let right_x = pad + inner_w;

                let btn_cancel = create_child(
                    "BUTTON",
                    copy.btn_cancel,
                    BS_PUSHBUTTON as u32 | WS_TABSTOP,
                    (right_x - cancel_w, btn_y, cancel_w, btn_h),
                    hwnd,
                    ID_CONFIRM_CANCEL,
                    hinst,
                );
                let btn_agree_win = copy.btn_agree.replace('&', "&&");
                let btn_agree = create_child(
                    "BUTTON",
                    &btn_agree_win,
                    BS_DEFPUSHBUTTON as u32 | WS_TABSTOP,
                    (right_x - cancel_w - gap - agree_w, btn_y, agree_w, btn_h),
                    hwnd,
                    ID_AGREE,
                    hinst,
                );
                set_font(btn_agree, font_bold);
                set_font(btn_cancel, font_normal);

                let mut state = Box::new(ConfirmDialogState {
                    result_tx: tx,
                    sent: false,
                    font_normal,
                    font_bold,
                    font_title,
                    font_mono,
                });
                SetWindowLongPtrW(
                    hwnd,
                    GWLP_USERDATA,
                    std::ptr::from_mut(state.as_mut()) as isize,
                );
                ShowWindow(hwnd, SW_SHOW);
                UpdateWindow(hwnd);
                if let Some(ms) = auto_close_ms {
                    SetTimer(hwnd, TIMER_AUTO_CLOSE, ms as u32, None);
                }

                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                    if msg.message == windows_sys::Win32::UI::WindowsAndMessaging::WM_KEYDOWN
                        && msg.wParam == VK_ESCAPE
                    {
                        state.send_once(ConfirmResult::Declined);
                        DestroyWindow(hwnd);
                        continue;
                    }
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                hwnd_thread.store(0, Ordering::SeqCst);
                drop(state);
            }
        });

        let result = loop {
            match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(res) => break res,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if abort_check() {
                        abort_flag.store(true, Ordering::SeqCst);
                        let raw = hwnd_slot.load(Ordering::SeqCst);
                        if raw != 0 {
                            // SAFETY: Valid active dialog window handle posted from caller thread.
                            unsafe { PostMessageW(raw as HWND, WM_APP_CLOSE, 0, 0) };
                        }
                        break ConfirmResult::Aborted;
                    }
                    keepalive();
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break ConfirmResult::Declined,
            }
        };
        let _ = join.join();
        result
    }

    // ------------------------------------------------------------------
    // Modal Missing-Environment Guidance Dialog (Once per Session)
    // ------------------------------------------------------------------

    struct EnvDialogState {
        result_tx: mpsc::Sender<EnvMissingAction>,
        sent: bool,
        font_normal: HFONT,
        font_bold: HFONT,
        font_title: HFONT,
    }

    impl EnvDialogState {
        fn send_once(&mut self, act: EnvMissingAction) {
            if !self.sent {
                self.sent = true;
                let _ = self.result_tx.send(act);
            }
        }
    }

    unsafe extern "system" fn env_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        // SAFETY: GWLP_USERDATA points to EnvDialogState living for the whole message loop.
        unsafe {
            let st_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut EnvDialogState;
            match msg {
                WM_COMMAND => {
                    let id = (wparam & 0xFFFF) as isize;
                    if let Some(st) = st_ptr.as_mut() {
                        match id {
                            ID_ENV_HELP => {
                                st.send_once(EnvMissingAction::OpenHelp);
                                DestroyWindow(hwnd);
                            }
                            ID_ENV_CLOSE => {
                                st.send_once(EnvMissingAction::Close);
                                DestroyWindow(hwnd);
                            }
                            _ => {}
                        }
                    }
                    0
                }
                WM_APP_CLOSE => {
                    if let Some(st) = st_ptr.as_mut() {
                        st.send_once(EnvMissingAction::Aborted);
                    }
                    DestroyWindow(hwnd);
                    0
                }
                WM_CLOSE => {
                    if let Some(st) = st_ptr.as_mut() {
                        st.send_once(EnvMissingAction::Close);
                    }
                    DestroyWindow(hwnd);
                    0
                }
                WM_TIMER if wparam == TIMER_AUTO_CLOSE => {
                    if let Some(st) = st_ptr.as_mut() {
                        st.send_once(EnvMissingAction::Close);
                    }
                    DestroyWindow(hwnd);
                    0
                }
                WM_DESTROY => {
                    if let Some(st) = st_ptr.as_ref() {
                        for f in [st.font_normal, st.font_bold, st.font_title] {
                            if !f.is_null() {
                                DeleteObject(f as HGDIOBJ);
                            }
                        }
                    }
                    if let Some(st) = st_ptr.as_mut() {
                        st.send_once(EnvMissingAction::Close);
                    }
                    PostQuitMessage(0);
                    0
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
    }

    fn register_env_class(hinst: HINSTANCE) {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            let cls = wide("YZDepthPro2EnvWnd");
            // SAFETY: Registering static guidance dialog window class once.
            unsafe {
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    style: 0,
                    lpfnWndProc: Some(env_wnd_proc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: hinst,
                    hIcon: ptr::null_mut(),
                    hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
                    hbrBackground: (COLOR_BTNFACE + 1) as HBRUSH,
                    lpszMenuName: ptr::null(),
                    lpszClassName: cls.as_ptr(),
                    hIconSm: ptr::null_mut(),
                };
                RegisterClassExW(&wc);
            }
        });
    }

    pub fn show_env_missing_dialog_with_timeout(
        lang: Lang,
        auto_close_ms: Option<u64>,
        abort_check: &mut dyn FnMut() -> bool,
        keepalive: &mut dyn FnMut(),
    ) -> EnvMissingAction {
        let copy = build_env_missing_copy(lang);
        let (tx, rx) = mpsc::channel::<EnvMissingAction>();
        let hwnd_slot = Arc::new(AtomicIsize::new(0));
        let abort_flag = Arc::new(AtomicBool::new(false));
        let hwnd_thread = Arc::clone(&hwnd_slot);
        let abort_thread = Arc::clone(&abort_flag);

        let join = std::thread::spawn(move || {
            // SAFETY: Standard Win32 dialog window creation and modal message pump.
            unsafe {
                let hinst = GetModuleHandleW(ptr::null());
                register_env_class(hinst);
                let dpi = system_dpi();
                let cw = scale(540, dpi);
                let ch = scale(286, dpi);
                let (x, y) = center_rect(cw, ch);
                let cls_w = wide("YZDepthPro2EnvWnd");
                let title_w = wide(&copy.title);
                let hwnd = CreateWindowExW(
                    WS_EX_TOPMOST,
                    cls_w.as_ptr(),
                    title_w.as_ptr(),
                    WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
                    x,
                    y,
                    cw + scale(16, dpi),
                    ch + scale(39, dpi),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    hinst,
                    ptr::null(),
                );
                if hwnd.is_null() {
                    let _ = tx.send(EnvMissingAction::Close);
                    return;
                }
                hwnd_thread.store(hwnd as isize, Ordering::SeqCst);
                if abort_thread.load(Ordering::SeqCst) {
                    let _ = tx.send(EnvMissingAction::Aborted);
                    DestroyWindow(hwnd);
                    return;
                }

                let dpi = window_dpi(hwnd);
                let cw = scale(540, dpi);
                let ch = scale(286, dpi);
                let (x, y) = center_rect(cw, ch);
                SetWindowPos(
                    hwnd,
                    ptr::null_mut(),
                    x,
                    y,
                    cw + scale(16, dpi),
                    ch + scale(39, dpi),
                    0,
                );
                let font_normal = make_font(lang, dpi, 9, false);
                let font_bold = make_font(lang, dpi, 9, true);
                let font_title = make_font(lang, dpi, 12, true);

                let pad = scale(18, dpi);
                let inner_w = cw - pad * 2;
                let mut cur_y = scale(16, dpi);

                let heading = create_child(
                    "STATIC",
                    &copy.heading,
                    SS_LEFT | SS_NOPREFIX,
                    (pad, cur_y, inner_w, scale(26, dpi)),
                    hwnd,
                    0,
                    hinst,
                );
                set_font(heading, font_title);
                cur_y += scale(32, dpi);

                let body_edit = create_child(
                    "EDIT",
                    &copy.body_win,
                    WS_BORDER | ES_MULTILINE as u32 | ES_READONLY as u32,
                    (pad, cur_y, inner_w, scale(138, dpi)),
                    hwnd,
                    0,
                    hinst,
                );
                set_font(body_edit, font_normal);
                cur_y += scale(148, dpi);

                let note_lbl = create_child(
                    "STATIC",
                    copy.note,
                    SS_LEFT | SS_NOPREFIX,
                    (pad, cur_y, inner_w, scale(28, dpi)),
                    hwnd,
                    0,
                    hinst,
                );
                set_font(note_lbl, font_normal);

                let btn_h = scale(32, dpi);
                let btn_y = ch - btn_h - scale(14, dpi);
                let close_w = scale(92, dpi);
                let help_w = scale(164, dpi);
                let gap = scale(10, dpi);
                let right_x = pad + inner_w;

                let btn_close = create_child(
                    "BUTTON",
                    copy.btn_close,
                    BS_DEFPUSHBUTTON as u32 | WS_TABSTOP,
                    (right_x - close_w, btn_y, close_w, btn_h),
                    hwnd,
                    ID_ENV_CLOSE,
                    hinst,
                );
                let btn_help_txt = copy.btn_help.replace('&', "&&");
                let btn_help = create_child(
                    "BUTTON",
                    &btn_help_txt,
                    BS_PUSHBUTTON as u32 | WS_TABSTOP,
                    (right_x - close_w - gap - help_w, btn_y, help_w, btn_h),
                    hwnd,
                    ID_ENV_HELP,
                    hinst,
                );
                set_font(btn_help, font_bold);
                set_font(btn_close, font_normal);

                let mut state = Box::new(EnvDialogState {
                    result_tx: tx,
                    sent: false,
                    font_normal,
                    font_bold,
                    font_title,
                });
                SetWindowLongPtrW(
                    hwnd,
                    GWLP_USERDATA,
                    std::ptr::from_mut(state.as_mut()) as isize,
                );
                ShowWindow(hwnd, SW_SHOW);
                UpdateWindow(hwnd);
                if let Some(ms) = auto_close_ms {
                    SetTimer(hwnd, TIMER_AUTO_CLOSE, ms as u32, None);
                }

                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                    if msg.message == windows_sys::Win32::UI::WindowsAndMessaging::WM_KEYDOWN
                        && msg.wParam == VK_ESCAPE
                    {
                        state.send_once(EnvMissingAction::Close);
                        DestroyWindow(hwnd);
                        continue;
                    }
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                hwnd_thread.store(0, Ordering::SeqCst);
                drop(state);
            }
        });

        let result = loop {
            match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(act) => break act,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if abort_check() {
                        abort_flag.store(true, Ordering::SeqCst);
                        let raw = hwnd_slot.load(Ordering::SeqCst);
                        if raw != 0 {
                            // SAFETY: Valid active dialog window handle posted from caller thread.
                            unsafe { PostMessageW(raw as HWND, WM_APP_CLOSE, 0, 0) };
                        }
                        break EnvMissingAction::Aborted;
                    }
                    keepalive();
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break EnvMissingAction::Close,
            }
        };
        let _ = join.join();
        result
    }
}

#[cfg(windows)]
pub use win::{
    DownloadProgressWindow, confirm_model_download_with_timeout,
    show_env_missing_dialog_with_timeout, show_help_dialog_with_timeout,
};

fn build_env_status_line(lang: Lang) -> String {
    match ipc::find_worker_dir() {
        Some(dir) => match lang {
            Lang::ZhCn => format!("Python 环境: 已就绪 ({})", dir.display()),
            Lang::En => format!("Python Runtime: Ready ({})", dir.display()),
        },
        None => {
            let launcher = if cfg!(target_os = "macos") {
                "Install.command"
            } else {
                "Install.bat"
            };
            match lang {
                Lang::ZhCn => format!("Python 环境: 未安装（请关闭 BAE 并双击安装包里的 {launcher}）"),
                Lang::En => format!("Python Runtime: Not installed (close BAE and run {launcher})"),
            }
        }
    }
}

struct EnvMissingCopy {
    title: String,
    heading: String,
    body_win: String,
    note: &'static str,
    btn_help: &'static str,
    btn_close: &'static str,
}

fn build_env_missing_copy(lang: Lang) -> EnvMissingCopy {
    let launcher = if cfg!(target_os = "macos") {
        "Install.command"
    } else {
        "Install.bat"
    };
    match lang {
        Lang::ZhCn => EnvMissingCopy {
            title: format!("YZ Depth pro2 v{VERSION_STR} -- 缺少推理环境"),
            heading: "尚未安装 Depth Pro 2 Python 推理环境".to_owned(),
            body_win: format!(
                "检测到您可能只复制了插件文件，尚未完成首次环境配置。\r\n\r\n解决步骤：\r\n1. 先完全关闭 BAE；\r\n2. 打开下载的发布包解压目录，双击运行 {launcher}；\r\n3. 安装完成后可安全删除压缩包与解压目录，再重新打开 BAE。"
            ),
            note: "提示：本弹窗在当前会话内仅提醒一次；如需重新检测，可点击参数中的「清理缓存」。",
            btn_help: "打开帮助与模型",
            btn_close: "关闭",
        },
        Lang::En => EnvMissingCopy {
            title: format!("YZ Depth pro2 v{VERSION_STR} -- Runtime Not Installed"),
            heading: "Depth Pro 2 Python Runtime Not Found".to_owned(),
            body_win: format!(
                "It looks like the plug-in binary was copied without running first-time setup.\r\n\r\nHow to fix:\r\n1. Close BAE completely;\r\n2. Open the extracted release folder and double-click {launcher};\r\n3. Once finished, you may safely delete the downloaded folder and relaunch BAE."
            ),
            note: "Note: This notice shows once per session. Click \"Clear Cache\" to re-check.",
            btn_help: "Open Help & Models",
            btn_close: "Close",
        },
    }
}

struct ConfirmCopy {
    title: String,
    heading: String,
    subtitle: String,
    files_block: String,
    source_line: String,
    dir_line: String,
    license_heading: String,
    license_body: String,
    footer_note: String,
    btn_agree: &'static str,
    btn_cancel: &'static str,
}

fn build_confirm_copy(
    lang: Lang,
    missing: &[ipc::MissingCheckpoint],
    models_dir: &Path,
) -> ConfirmCopy {
    let mut total: u64 = 0;
    let mut file_lines = Vec::new();
    for m in missing {
        total = total.saturating_add(m.expected_bytes);
        let size_str = if m.expected_bytes > 0 {
            format_bytes(m.expected_bytes)
        } else {
            match lang {
                Lang::ZhCn => "未知大小".to_owned(),
                Lang::En => "unknown size".to_owned(),
            }
        };
        let sha_short = if m.sha256.len() >= 12 {
            format!("  sha256:{}...", &m.sha256[..12])
        } else {
            String::new()
        };
        file_lines.push(format!(
            "• {:<4}  {:<28}  ({size_str}){sha_short}",
            m.tier, m.filename
        ));
    }
    if total > 0 {
        file_lines.push(String::new());
        file_lines.push(match lang {
            Lang::ZhCn => format!("合计下载大小：约 {}", format_bytes(total)),
            Lang::En => format!("Total download size: ~{}", format_bytes(total)),
        });
    }
    let files_block = file_lines.join("\r\n");

    match lang {
        Lang::ZhCn => ConfirmCopy {
            title: format!("YZ Depth pro2 v{VERSION_STR} -- 首次下载模型确认"),
            heading: "需要下载 Depth Pro 2 模型权重".to_owned(),
            subtitle: "插件不包含模型权重。首次使用当前档位需下载以下官方文件：".to_owned(),
            files_block,
            source_line: "来源：Apple 官方 CDN (ml-site.cdn-apple.com)，下载完成后自动核对 SHA-256。".to_owned(),
            dir_line: format!("存放目录：{}", models_dir.display()),
            license_heading: "许可声明（重要）".to_owned(),
            license_body: "Depth Pro 2 模型权重遵循 Apple Machine Learning Research Model License Agreement (LICENSE_MODEL)，仅限非商业研究与学术用途（不可用于商业产品或商用服务）。点击「同意并下载」即表示您已知晓并接受该条款。".to_owned(),
            footer_note: "点击「取消」后不会在刷新画面时自动重试下载；如需重新启用，请点击效果参数中的「清理缓存」，或打开「帮助与模型」手动下载放入目录。".to_owned(),
            btn_agree: "同意并下载",
            btn_cancel: "取消",
        },
        Lang::En => ConfirmCopy {
            title: format!("YZ Depth pro2 v{VERSION_STR} -- Confirm Model Download"),
            heading: "Depth Pro 2 Model Weights Required".to_owned(),
            subtitle: "Weights are not bundled. First render requires downloading:".to_owned(),
            files_block,
            source_line: "Source: Official Apple CDN (ml-site.cdn-apple.com), SHA-256 verified.".to_owned(),
            dir_line: format!("Destination: {}", models_dir.display()),
            license_heading: "License Notice (Important)".to_owned(),
            license_body: "Depth Pro 2 model weights are governed by the Apple Machine Learning Research Model License Agreement (LICENSE_MODEL), strictly for non-commercial research and academic use (not for commercial products or services). Clicking \"Agree & Download\" acknowledges these terms.".to_owned(),
            footer_note: "After clicking Cancel, downloads will not auto-retry on frame refresh. Click \"Clear Cache\" in the effect controls to re-enable, or download manually via \"Help & Models\".".to_owned(),
            btn_agree: "Agree & Download",
            btn_cancel: "Cancel",
        },
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use super::*;
    use std::io::{Read, Write};
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::AtomicI32;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    fn applescript_quote(input: &str) -> String {
        let normalized = input.replace("\r\n", "\n").replace('\r', "\n");
        let mut expr_parts = Vec::new();
        for seg in normalized.split('\n') {
            let escaped = seg.replace('\\', "\\\\").replace('"', "\\\"");
            expr_parts.push(format!("\"{escaped}\""));
        }
        expr_parts.join(" & linefeed & ")
    }

    fn run_osascript(script: &str) -> Option<String> {
        let mut child = Command::new("osascript")
            .arg("-")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(script.as_bytes());
        }
        let out = child.wait_with_output().ok()?;
        if out.status.success() {
            Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())
        } else {
            None
        }
    }

    fn post_notification(title: &str, body: &str) {
        let script = format!(
            "display notification {} with title {}\n",
            applescript_quote(body),
            applescript_quote(title)
        );
        std::thread::spawn(move || {
            let _ = run_osascript(&script);
        });
    }

    pub struct DownloadProgressWindow {
        lang: Lang,
        tier: String,
        last_bucket: AtomicI32,
        finished: AtomicBool,
        cancelled: Arc<AtomicBool>,
        cancel_child: Arc<Mutex<Option<Child>>>,
    }

    impl DownloadProgressWindow {
        fn dismiss_cancel_dialog(&self) {
            if let Some(mut child) = self
                .cancel_child
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                let _ = child.kill();
                let _ = child.wait();
            }
        }

        fn spawn_cancel_dialog(
            lang: Lang,
            tier: &str,
            snap: &ProgressSnapshot,
            cancelled: Arc<AtomicBool>,
            cancel_child: Arc<Mutex<Option<Child>>>,
        ) {
            if std::env::var_os("CI").is_some() || std::env::var_os("YZ_DEPTHPRO2_NO_PROMPT").is_some()
            {
                return;
            }
            let title = match lang {
                Lang::ZhCn => format!("YZ Depth pro2 v{VERSION_STR} -- 正在下载 {tier} 模型"),
                Lang::En => format!("YZ Depth pro2 v{VERSION_STR} -- Downloading {tier} Model"),
            };
            let size_line = if snap.total_bytes > 0 {
                match lang {
                    Lang::ZhCn => format!("大小：约 {}", format_bytes(snap.total_bytes)),
                    Lang::En => format!("Size: ~{}", format_bytes(snap.total_bytes)),
                }
            } else {
                String::new()
            };
            let body = match lang {
                Lang::ZhCn => format!(
                    "正在后台下载 {} 模型文件：{}\n{}\n存放目录：{}\n\n下载完成后本窗口会自动关闭；点击下方按钮可立即中止并删除未完成的临时文件。",
                    tier, snap.filename, size_line, snap.models_dir
                ),
                Lang::En => format!(
                    "Downloading {} model file: {}\n{}\nDestination: {}\n\nThis window closes automatically when done. Click below to abort and remove the partial file.",
                    tier, snap.filename, size_line, snap.models_dir
                ),
            };
            let btn_cancel = match lang {
                Lang::ZhCn => "取消下载",
                Lang::En => "Cancel Download",
            };
            let script = format!(
                "display dialog {} with title {} buttons {{{}}} default button {}\n",
                applescript_quote(&body),
                applescript_quote(&title),
                applescript_quote(btn_cancel),
                applescript_quote(btn_cancel),
            );
            let Ok(mut child) = Command::new("osascript")
                .arg("-")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
            else {
                return;
            };
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(script.as_bytes());
            }
            *cancel_child.lock().unwrap_or_else(|e| e.into_inner()) = Some(child);

            let btn_match = btn_cancel.to_owned();
            std::thread::spawn(move || {
                loop {
                    let outcome = {
                        let mut guard = cancel_child.lock().unwrap_or_else(|e| e.into_inner());
                        let Some(ch) = guard.as_mut() else {
                            return;
                        };
                        match ch.try_wait() {
                            Ok(Some(status)) => {
                                let finished_child = guard.take();
                                Some((status, finished_child))
                            }
                            Ok(None) => None,
                            Err(_) => {
                                let _ = guard.take();
                                return;
                            }
                        }
                    };
                    if let Some((status, Some(mut finished_child))) = outcome {
                        if status.success() {
                            let mut stdout = String::new();
                            if let Some(mut out) = finished_child.stdout.take() {
                                let _ = out.read_to_string(&mut stdout);
                            }
                            if stdout.contains(&btn_match) {
                                cancelled.store(true, Ordering::SeqCst);
                            }
                        }
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            });
        }

        pub fn open(lang: Lang, snap: ProgressSnapshot, _parent: Option<()>) -> Self {
            let tier = if snap.tier.is_empty() {
                "B".to_owned()
            } else {
                snap.tier.clone()
            };
            let title = match lang {
                Lang::ZhCn => format!("YZ Depth pro2 -- 正在下载 {tier} 模型"),
                Lang::En => format!("YZ Depth pro2 -- Downloading {tier} Model"),
            };
            let body = format_stats_line(&snap, lang);
            crate::log::log_line(&format!("macOS notify [start]: {title} | {body}"));
            post_notification(&title, &body);

            let cancelled = Arc::new(AtomicBool::new(false));
            let cancel_child = Arc::new(Mutex::new(None));
            Self::spawn_cancel_dialog(
                lang,
                &tier,
                &snap,
                Arc::clone(&cancelled),
                Arc::clone(&cancel_child),
            );
            Self {
                lang,
                tier,
                last_bucket: AtomicI32::new(0),
                finished: AtomicBool::new(false),
                cancelled,
                cancel_child,
            }
        }

        pub fn update(&self, snap: ProgressSnapshot) {
            let pct = snap.pct.clamp(0, 100);
            let bucket = if pct >= 75 {
                75
            } else if pct >= 50 {
                50
            } else if pct >= 25 {
                25
            } else {
                0
            };
            let prev = self.last_bucket.load(Ordering::Relaxed);
            if bucket > prev
                && self
                    .last_bucket
                    .compare_exchange(prev, bucket, Ordering::SeqCst, Ordering::Relaxed)
                    .is_ok()
            {
                let title = match self.lang {
                    Lang::ZhCn => format!("YZ Depth pro2 -- 模型下载 {bucket}%"),
                    Lang::En => format!("YZ Depth pro2 -- Model Download {bucket}%"),
                };
                let body = format_stats_line(&snap, self.lang);
                crate::log::log_line(&format!("macOS notify [{bucket}%]: {body}"));
                post_notification(&title, &body);
            }
        }

        pub fn is_cancelled(&self) -> bool {
            self.cancelled.load(Ordering::SeqCst)
        }

        pub fn finish(&self) {
            self.dismiss_cancel_dialog();
            if self.finished.swap(true, Ordering::SeqCst) {
                return;
            }
            let title = match self.lang {
                Lang::ZhCn => format!("YZ Depth pro2 -- {} 模型下载完成", self.tier),
                Lang::En => format!("YZ Depth pro2 -- {} Model Downloaded", self.tier),
            };
            let body = match self.lang {
                Lang::ZhCn => "正在加载模型并继续渲染...".to_owned(),
                Lang::En => "Loading model to continue render...".to_owned(),
            };
            crate::log::log_line(&format!("macOS notify [done]: {title}"));
            post_notification(&title, &body);
        }
    }

    impl Drop for DownloadProgressWindow {
        fn drop(&mut self) {
            self.dismiss_cancel_dialog();
        }
    }

    pub fn show_help_dialog(lang: Lang) {
        let models_dir = ipc::resolve_models_dir();
        let daemon_line = match ipc::quick_ping_summary() {
            Some(s) => {
                let loaded = if s.loaded_tier.is_empty() {
                    match lang {
                        Lang::ZhCn => "空闲（未加载）".to_owned(),
                        Lang::En => "idle (not loaded)".to_owned(),
                    }
                } else {
                    s.loaded_tier
                };
                let mem_suffix = if s.vram_free_mb > 0 {
                    match lang {
                        Lang::ZhCn => format!("  |  可用显存: {} MB", s.vram_free_mb),
                        Lang::En => format!("  |  Free VRAM: {} MB", s.vram_free_mb),
                    }
                } else {
                    String::new()
                };
                match lang {
                    Lang::ZhCn => {
                        format!("守护进程: 运行中  |  设备: {}{mem_suffix}  |  模型: {loaded}", s.gpu)
                    }
                    Lang::En => {
                        format!("Daemon: running  |  Device: {}{mem_suffix}  |  Loaded: {loaded}", s.gpu)
                    }
                }
            }
            None => match lang {
                Lang::ZhCn => "守护进程: 未启动（首次渲染时自动拉起）".to_owned(),
                Lang::En => "Daemon: not running (auto-starts on first render)".to_owned(),
            },
        };

        let models_text = build_models_status_text(&models_dir, lang).replace("\r\n", "\n");
        let urls_text = build_urls_text(&models_dir, lang).replace("\r\n", "\n");
        let env_line = build_env_status_line(lang);
        let title = match lang {
            Lang::ZhCn => format!("YZ Depth pro2 v{VERSION_STR} -- 版本与模型"),
            Lang::En => format!("YZ Depth pro2 v{VERSION_STR} -- Version & Models"),
        };
        let body = format!(
            "YZ Tools / YZ Depth pro2 v{VERSION_STR}\n{daemon_line}\n{env_line}\n\n{}\n{models_text}\n{urls_text}",
            match lang {
                Lang::ZhCn => "【本地模型状态】",
                Lang::En => "[Local Model Status]",
            }
        );

        let (btn_open, btn_copy, btn_close) = match lang {
            Lang::ZhCn => ("打开模型目录", "复制下载链接", "关闭"),
            Lang::En => ("Open Models Folder", "Copy Download URLs", "Close"),
        };
        let script = format!(
            "display dialog {} with title {} buttons {{{}, {}, {}}} default button {} cancel button {}\n",
            applescript_quote(&body),
            applescript_quote(&title),
            applescript_quote(btn_open),
            applescript_quote(btn_copy),
            applescript_quote(btn_close),
            applescript_quote(btn_close),
            applescript_quote(btn_close),
        );

        let Some(reply) = run_osascript(&script) else {
            return;
        };
        if reply.contains(btn_open) {
            let _ = std::fs::create_dir_all(&models_dir);
            let _ = Command::new("open").arg(&models_dir).spawn();
        } else if reply.contains(btn_copy)
            && let Ok(mut child) = Command::new("pbcopy").stdin(Stdio::piped()).spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(urls_text.as_bytes());
            }
            let _ = child.wait();
        }
    }

    fn run_polled_osascript(
        script: &str,
        abort_check: &mut dyn FnMut() -> bool,
        keepalive: &mut dyn FnMut(),
    ) -> Result<Option<String>, ()> {
        let Ok(mut child) = Command::new("osascript")
            .arg("-")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            return Ok(None);
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(script.as_bytes());
        }
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    if !status.success() {
                        return Ok(None);
                    }
                    let mut stdout = String::new();
                    if let Some(mut out) = child.stdout.take() {
                        let _ = out.read_to_string(&mut stdout);
                    }
                    return Ok(Some(stdout));
                }
                Ok(None) => {
                    if abort_check() {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(());
                    }
                    keepalive();
                    std::thread::sleep(Duration::from_millis(250));
                }
                Err(_) => return Ok(None),
            }
        }
    }

    pub fn confirm_model_download(
        lang: Lang,
        missing: &[ipc::MissingCheckpoint],
        models_dir: &Path,
        abort_check: &mut dyn FnMut() -> bool,
        keepalive: &mut dyn FnMut(),
    ) -> ConfirmResult {
        let copy = build_confirm_copy(lang, missing, models_dir);
        let body = format!(
            "{}\n{}\n\n{}\n{}\n{}\n\n{}\n{}\n\n{}",
            copy.heading,
            copy.subtitle,
            copy.files_block.replace("\r\n", "\n"),
            copy.source_line,
            copy.dir_line,
            copy.license_heading,
            copy.license_body,
            copy.footer_note
        );
        let script = format!(
            "display dialog {} with title {} buttons {{{}, {}}} default button {} cancel button {}\n",
            applescript_quote(&body),
            applescript_quote(&copy.title),
            applescript_quote(copy.btn_cancel),
            applescript_quote(copy.btn_agree),
            applescript_quote(copy.btn_agree),
            applescript_quote(copy.btn_cancel),
        );
        match run_polled_osascript(&script, abort_check, keepalive) {
            Ok(Some(reply)) if reply.contains(copy.btn_agree) => ConfirmResult::Approved,
            Ok(_) => ConfirmResult::Declined,
            Err(()) => ConfirmResult::Aborted,
        }
    }

    pub fn show_env_missing_dialog(
        lang: Lang,
        abort_check: &mut dyn FnMut() -> bool,
        keepalive: &mut dyn FnMut(),
    ) -> EnvMissingAction {
        let copy = build_env_missing_copy(lang);
        let body = format!(
            "{}\n\n{}\n\n{}",
            copy.heading,
            copy.body_win.replace("\r\n", "\n"),
            copy.note
        );
        let script = format!(
            "display dialog {} with title {} buttons {{{}, {}}} default button {} cancel button {}\n",
            applescript_quote(&body),
            applescript_quote(&copy.title),
            applescript_quote(copy.btn_help),
            applescript_quote(copy.btn_close),
            applescript_quote(copy.btn_close),
            applescript_quote(copy.btn_close),
        );
        match run_polled_osascript(&script, abort_check, keepalive) {
            Ok(Some(reply)) if reply.contains(copy.btn_help) => EnvMissingAction::OpenHelp,
            Ok(_) => EnvMissingAction::Close,
            Err(()) => EnvMissingAction::Aborted,
        }
    }
}

#[cfg(target_os = "macos")]
pub use mac::DownloadProgressWindow;

pub fn show_env_missing_dialog(
    lang: Lang,
    abort_check: &mut dyn FnMut() -> bool,
    keepalive: &mut dyn FnMut(),
) -> EnvMissingAction {
    #[cfg(windows)]
    {
        win::show_env_missing_dialog_with_timeout(lang, None, abort_check, keepalive)
    }
    #[cfg(target_os = "macos")]
    {
        mac::show_env_missing_dialog(lang, abort_check, keepalive)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = (lang, abort_check, keepalive);
        EnvMissingAction::Close
    }
}

pub fn confirm_model_download(
    lang: Lang,
    missing: &[ipc::MissingCheckpoint],
    models_dir: &Path,
    abort_check: &mut dyn FnMut() -> bool,
    keepalive: &mut dyn FnMut(),
) -> ConfirmResult {
    #[cfg(windows)]
    {
        win::confirm_model_download_with_timeout(
            lang,
            missing,
            models_dir,
            None,
            abort_check,
            keepalive,
        )
    }
    #[cfg(target_os = "macos")]
    {
        mac::confirm_model_download(lang, missing, models_dir, abort_check, keepalive)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = (lang, missing, models_dir, abort_check, keepalive);
        ConfirmResult::Declined
    }
}

pub fn show_help_dialog(lang: Lang) {
    #[cfg(windows)]
    win::show_help_dialog_with_timeout(lang, None);
    #[cfg(target_os = "macos")]
    mac::show_help_dialog(lang);
    #[cfg(not(any(windows, target_os = "macos")))]
    let _ = lang;
}
