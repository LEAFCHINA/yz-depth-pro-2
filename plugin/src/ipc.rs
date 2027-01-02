//! Framed TCP IPC client for the persistent local Depth Pro 2 daemon.
//! Matches `protocol.md` v1 / v1.1 / v1.2 (v0.1.3 data-dir alignment) byte-for-byte.

use std::collections::HashSet;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::i18n::Lang;
use crate::log;
use crate::shm::SharedBuffer;
use crate::ui::{ConfirmResult, DownloadProgressWindow, EnvMissingAction, ProgressSnapshot};

const MAX_PAYLOAD_BYTES: usize = 16 * 1024 * 1024;
const STARTUP_WAIT: Duration = Duration::from_secs(20);
const SPAWN_COOLDOWN: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_millis(500);
const MAX_WAIT_WITH_PROGRESS: Duration = Duration::from_secs(9 * 60 + 30);
const MAX_WAIT_SILENT: Duration = Duration::from_secs(120);

static REQ_COUNTER: AtomicU64 = AtomicU64::new(1);

fn last_spawn_failure() -> &'static Mutex<Option<(Instant, String)>> {
    static STATE: OnceLock<Mutex<Option<(Instant, String)>>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(None))
}

#[derive(Default)]
struct DownloadConsent {
    approved_tiers: HashSet<String>,
    declined_tiers: HashSet<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PrecheckDecision {
    Proceed { allow_download: bool },
    Declined,
}

fn required_tiers(tier: &str, fov_mode: &str) -> Vec<String> {
    if fov_mode == "manual" {
        vec![tier.to_owned()]
    } else {
        vec![tier.to_owned(), "FoV".to_owned()]
    }
}

fn has_local_weights(models_dir: &Path, tiers: &[String]) -> bool {
    tiers.iter().all(|tier| {
        let Some(filename) = crate::ui::model_filename_for_tier(tier) else {
            return false;
        };
        std::fs::metadata(models_dir.join(filename))
            .map(|m| m.is_file() && m.len() > 0)
            .unwrap_or(false)
    })
}

impl DownloadConsent {
    fn precheck(&mut self, required: &[String], models_dir: &Path) -> PrecheckDecision {
        let has_declined = required.iter().any(|t| self.declined_tiers.contains(t));
        if has_declined {
            // If the user manually placed all required weight files after cancelling, auto-clear.
            if has_local_weights(models_dir, required) {
                for t in required {
                    self.declined_tiers.remove(t);
                }
            } else {
                return PrecheckDecision::Declined;
            }
        }
        let allow_download = required.iter().all(|t| self.approved_tiers.contains(t));
        PrecheckDecision::Proceed { allow_download }
    }

    fn mark_approved(&mut self, tiers: &[String]) {
        for t in tiers {
            self.declined_tiers.remove(t);
            self.approved_tiers.insert(t.clone());
        }
    }

    fn mark_declined(&mut self, tiers: &[String]) {
        for t in tiers {
            self.approved_tiers.remove(t);
            self.declined_tiers.insert(t.clone());
        }
    }

    fn clear_declined(&mut self) -> usize {
        let n = self.declined_tiers.len();
        self.declined_tiers.clear();
        n
    }
}

fn consent_state() -> &'static Mutex<DownloadConsent> {
    static STATE: OnceLock<Mutex<DownloadConsent>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(DownloadConsent::default()))
}

fn confirm_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

pub fn is_tier_declined(tier: &str) -> bool {
    consent_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .declined_tiers
        .contains(tier)
}

/// Clears cancelled/declined tier flags so automatic download prompts are re-enabled.
pub fn clear_declined_downloads() -> usize {
    consent_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear_declined()
}

fn is_headless_no_prompt() -> bool {
    std::env::var_os("CI").is_some() || std::env::var_os("YZ_DEPTHPRO2_NO_PROMPT").is_some()
}

/// Process-wide once-per-session gate for the missing Python environment dialog.
struct EnvPromptGate {
    shown: AtomicBool,
}

impl EnvPromptGate {
    const fn new() -> Self {
        Self {
            shown: AtomicBool::new(false),
        }
    }

    fn claim(&self) -> bool {
        !self.shown.swap(true, Ordering::SeqCst)
    }

    fn reset(&self) {
        self.shown.store(false, Ordering::SeqCst);
    }
}

static ENV_PROMPT_SHOWN: EnvPromptGate = EnvPromptGate::new();

pub fn reset_env_prompt() {
    ENV_PROMPT_SHOWN.reset();
}

pub fn find_worker_dir() -> Option<PathBuf> {
    locate_worker_dir(read_config().as_ref()).ok()
}

#[derive(Clone, Debug, Deserialize)]
struct DaemonState {
    #[allow(dead_code)]
    version: u32,
    #[allow(dead_code)]
    pid: u32,
    host: String,
    port: u16,
    token: String,
}

#[derive(Clone, Debug, Deserialize)]
struct PluginConfig {
    worker_dir: Option<String>,
    models_dir: Option<String>,
}

#[derive(Clone, Debug)]
pub struct DaemonSummary {
    pub gpu: String,
    pub vram_free_mb: u64,
    pub loaded_tier: String,
}

#[derive(Debug, Serialize)]
struct PingRequest<'a> {
    cmd: &'static str,
    token: &'a str,
}

#[derive(Debug, Serialize)]
struct InferRequest<'a> {
    cmd: &'static str,
    token: &'a str,
    shm_name: &'a str,
    shm_size: usize,
    width: u32,
    height: u32,
    in_offset: usize,
    out_offset: usize,
    tier: &'a str,
    max_long_side: u32,
    temporal_mode: &'a str,
    session_id: &'a str,
    frame_index: i64,
    cache_size: u32,
    fov_mode: &'a str,
    manual_focal_px: f32,
    allow_download: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct MissingCheckpoint {
    pub tier: String,
    pub filename: String,
    #[serde(default)]
    pub expected_bytes: u64,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub sha256: String,
}

#[derive(Debug, Serialize)]
struct ClearCacheRequest<'a> {
    cmd: &'static str,
    token: &'a str,
    session_id: Option<&'a str>,
}

#[derive(Debug, Deserialize)]
struct DaemonReply {
    ok: bool,
    #[serde(default)]
    status: String,
    #[serde(default)]
    stage: Option<String>,
    #[serde(default)]
    pct: i32,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    focal_length_px: f32,
    #[serde(default)]
    infer_ms: f64,
    #[serde(default)]
    cache_reset: bool,
    // Additive v1 enriched download progress fields:
    #[serde(default)]
    downloaded_bytes: u64,
    #[serde(default)]
    total_bytes: u64,
    #[serde(default)]
    speed_bps: f64,
    #[serde(default)]
    tier: Option<String>,
    #[serde(default)]
    filename: Option<String>,
    #[serde(default)]
    models_dir: Option<String>,
    // Additive v1.2 download consent metadata:
    #[serde(default)]
    missing: Vec<MissingCheckpoint>,
    // Additive ping summary fields (daemon returns `"loaded_tier": null` before first infer):
    #[serde(default)]
    gpu: Option<String>,
    #[serde(default)]
    vram_free_mb: u64,
    #[serde(default)]
    loaded_tier: Option<String>,
}

#[derive(Clone, Debug)]
pub struct InferSpec<'a> {
    pub width: u32,
    pub height: u32,
    pub tier: &'a str,
    pub max_long_side: u32,
    pub temporal_mode: &'a str,
    pub session_id: &'a str,
    pub frame_index: i64,
    pub cache_size: u32,
    pub fov_mode: &'a str,
    pub manual_focal_px: f32,
    pub lang: Lang,
}

pub struct InferResult {
    pub inverse_depth: Vec<f32>,
    pub focal_length_px: f32,
    pub infer_ms: f64,
    pub cache_reset: bool,
}

pub enum InferOutcome {
    Ready(InferResult),
    Declined,
    EnvMissing,
    HostAborted,
}

enum DaemonStartError {
    EnvMissing,
    Aborted,
    Failed(String),
}

enum AttemptOutcome {
    Ready(InferResult),
    DownloadRequired {
        missing: Vec<MissingCheckpoint>,
        models_dir: PathBuf,
    },
    Declined,
    HostAborted,
}

fn daemon_json_path() -> Result<PathBuf, String> {
    log::app_data_dir()
        .map(|d| d.join("daemon.json"))
        .ok_or_else(|| "app data directory is not set".into())
}

fn read_daemon_state() -> Option<DaemonState> {
    let path = daemon_json_path().ok()?;
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn read_config() -> Option<PluginConfig> {
    let cfg_path = log::app_data_dir()?.join("config.json");
    let bytes = fs::read(cfg_path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn resolve_models_dir() -> PathBuf {
    if let Some(env_dir) = std::env::var_os("DEPTHPRO2_MODEL_DIR")
        && !env_dir.is_empty()
    {
        return PathBuf::from(env_dir);
    }
    if let Some(cfg) = read_config()
        && let Some(dir) = cfg.models_dir
        && !dir.trim().is_empty()
    {
        return PathBuf::from(dir);
    }
    log::app_data_dir()
        .map(|d| d.join("models"))
        .unwrap_or_else(|| PathBuf::from("models"))
}

#[cfg(windows)]
fn dll_dir() -> Option<PathBuf> {
    use windows_sys::Win32::Foundation::HMODULE;
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        GetModuleFileNameW, GetModuleHandleExW,
    };

    let mut module: HMODULE = std::ptr::null_mut();
    let anchor = dll_dir as *const () as *const u16;
    // SAFETY: Querying module handle of this loaded DLL with UNCHANGED_REFCOUNT.
    let ok = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            anchor,
            &mut module,
        )
    };
    if ok == 0 || module.is_null() {
        return None;
    }
    let mut buf = vec![0u16; 1024];
    // SAFETY: Valid module handle and buffer length.
    let len = unsafe { GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if len == 0 || len >= buf.len() {
        return None;
    }
    let path = PathBuf::from(String::from_utf16_lossy(&buf[..len]));
    path.parent().map(PathBuf::from)
}

#[cfg(target_os = "macos")]
fn dll_dir() -> Option<PathBuf> {
    use std::ffi::{CStr, c_void};
    use std::path::Path;

    let mut info = libc::Dl_info {
        dli_fname: std::ptr::null(),
        dli_fbase: std::ptr::null_mut(),
        dli_sname: std::ptr::null(),
        dli_saddr: std::ptr::null_mut(),
    };
    let anchor = dll_dir as *const () as *const c_void;
    // SAFETY: Querying the loaded dylib path containing this function symbol.
    if unsafe { libc::dladdr(anchor, &mut info) } == 0 || info.dli_fname.is_null() {
        return None;
    }
    // SAFETY: dli_fname is a valid NUL-terminated path supplied by dyld.
    let fname = unsafe { CStr::from_ptr(info.dli_fname) }.to_str().ok()?;
    Path::new(fname).parent().map(PathBuf::from)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn dll_dir() -> Option<PathBuf> {
    None
}

fn is_valid_worker_dir(dir: &std::path::Path) -> bool {
    #[cfg(windows)]
    {
        dir.join(".venv")
            .join("Scripts")
            .join("pythonw.exe")
            .is_file()
            && dir.join("start_worker.pyw").is_file()
    }
    #[cfg(not(windows))]
    {
        let py = dir.join(".venv").join("bin").join("python3");
        let py_alt = dir.join(".venv").join("bin").join("python");
        (py.is_file() || py_alt.is_file()) && dir.join("start_worker.py").is_file()
    }
}

fn locate_worker_dir(cfg: Option<&PluginConfig>) -> Result<PathBuf, String> {
    let mut candidates = Vec::new();
    if let Some(env_dir) = std::env::var_os("DEPTHPRO2_WORKER_DIR")
        && !env_dir.is_empty()
    {
        candidates.push(PathBuf::from(env_dir));
    }
    if let Some(dir) = cfg.and_then(|c| c.worker_dir.as_ref()) {
        candidates.push(PathBuf::from(dir));
    }
    if let Some(here) = dll_dir() {
        candidates.push(here.join("worker"));
        if let Some(parent) = here.parent() {
            candidates.push(parent.join("worker"));
            if let Some(gp) = parent.parent() {
                candidates.push(gp.join("worker"));
                if let Some(ggp) = gp.parent() {
                    candidates.push(ggp.join("worker"));
                }
            }
        }
    }
    for dir in candidates {
        if is_valid_worker_dir(&dir) {
            return Ok(dir);
        }
    }
    #[cfg(target_os = "macos")]
    {
        Err(
            "YZ Depth pro2 worker not found; run scripts/install.sh or set DEPTHPRO2_WORKER_DIR"
                .into(),
        )
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err(
            "YZ Depth pro2 worker not found; run scripts/install.ps1 or set DEPTHPRO2_WORKER_DIR"
                .into(),
        )
    }
}

fn connect(state: &DaemonState, timeout: Duration) -> Result<TcpStream, String> {
    let addr: SocketAddr = format!("{}:{}", state.host, state.port)
        .parse()
        .map_err(|e| format!("invalid daemon address: {e}"))?;
    let stream = TcpStream::connect_timeout(&addr, timeout)
        .map_err(|e| format!("connect daemon failed: {e}"))?;
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(POLL_INTERVAL));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    Ok(stream)
}

fn write_frame<T: Serialize>(stream: &mut TcpStream, msg: &T) -> Result<(), String> {
    let json = serde_json::to_vec(msg).map_err(|e| format!("encode request: {e}"))?;
    if json.len() > MAX_PAYLOAD_BYTES {
        return Err("IPC request exceeds 16 MiB limit".into());
    }
    let len = (json.len() as u32).to_be_bytes();
    stream
        .write_all(&len)
        .and_then(|()| stream.write_all(&json))
        .and_then(|()| stream.flush())
        .map_err(|e| format!("IPC write failed: {e}"))
}

/// Reads exactly one framed response, keeping BAE's 30 s idle-CPU watchdog
/// satisfied via a tiny busy-pulse ONLY while waiting for a live daemon reply.
fn read_frame(
    stream: &mut TcpStream,
    deadline: Instant,
    pulse_ms: u64,
    abort_check: &mut dyn FnMut() -> bool,
) -> Result<Option<DaemonReply>, String> {
    let mut len_buf = [0u8; 4];
    let mut filled = 0usize;
    while filled < 4 {
        if abort_check() {
            return Err("cancelled".into());
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        match stream.read(&mut len_buf[filled..]) {
            Ok(0) => return Err("daemon closed connection".into()),
            Ok(n) => filled += n,
            Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {
                busy_pulse(pulse_ms);
            }
            Err(e) => return Err(format!("IPC read failed: {e}")),
        }
    }
    let payload_len = u32::from_be_bytes(len_buf) as usize;
    if payload_len == 0 || payload_len > MAX_PAYLOAD_BYTES {
        return Err(format!("invalid IPC payload size: {payload_len}"));
    }
    let mut payload = vec![0u8; payload_len];
    let mut read = 0usize;
    while read < payload_len {
        if abort_check() {
            return Err("cancelled".into());
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        match stream.read(&mut payload[read..]) {
            Ok(0) => return Err("daemon closed connection mid-frame".into()),
            Ok(n) => read += n,
            Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {
                busy_pulse(pulse_ms);
            }
            Err(e) => return Err(format!("IPC read failed: {e}")),
        }
    }
    let reply: DaemonReply =
        serde_json::from_slice(&payload).map_err(|e| format!("decode reply: {e}"))?;
    Ok(Some(reply))
}

fn busy_pulse(ms: u64) {
    if ms == 0 {
        return;
    }
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        std::hint::spin_loop();
    }
}

fn ping_reply(state: &DaemonState, connect_timeout: Duration) -> Option<DaemonReply> {
    let mut stream = connect(state, connect_timeout).ok()?;
    let req = PingRequest {
        cmd: "ping",
        token: &state.token,
    };
    write_frame(&mut stream, &req).ok()?;
    let deadline = Instant::now() + Duration::from_millis(600);
    let mut never = || false;
    read_frame(&mut stream, deadline, 0, &mut never)
        .ok()
        .flatten()
        .filter(|r| r.ok)
}

fn ping_state(state: &DaemonState) -> bool {
    ping_reply(state, Duration::from_millis(400)).is_some()
}

/// Fast non-spawning ping for the Help/Version dialog (300 ms connect timeout).
pub fn quick_ping_summary() -> Option<DaemonSummary> {
    let state = read_daemon_state()?;
    let r = ping_reply(&state, Duration::from_millis(300))?;
    let default_gpu = if cfg!(target_os = "macos") {
        "Apple Silicon (MPS)"
    } else {
        "CUDA"
    };
    Some(DaemonSummary {
        gpu: r
            .gpu
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| default_gpu.to_owned()),
        vram_free_mb: r.vram_free_mb,
        loaded_tier: r.loaded_tier.unwrap_or_default(),
    })
}

#[cfg(windows)]
struct SpawnedProcess {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
impl SpawnedProcess {
    fn try_wait(&mut self) -> Option<u32> {
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};

        // SAFETY: Valid owned process handle queried with zero timeout.
        let waited = unsafe { WaitForSingleObject(self.handle, 0) };
        if waited != WAIT_OBJECT_0 {
            return None;
        }
        let mut code = 0u32;
        // SAFETY: Process has signaled exit; code points to valid u32.
        if unsafe { GetExitCodeProcess(self.handle, &mut code) } != 0 {
            Some(code)
        } else {
            Some(1)
        }
    }
}

#[cfg(windows)]
impl Drop for SpawnedProcess {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        if !self.handle.is_null() {
            // SAFETY: Process handle is owned exclusively and closed once.
            unsafe { CloseHandle(self.handle) };
            self.handle = std::ptr::null_mut();
        }
    }
}

#[cfg(windows)]
fn quote_win_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|c| matches!(c, ' ' | '\t' | '"')) {
        return arg.to_owned();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', backslashes));
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    out
}

#[cfg(windows)]
fn spawn_worker() -> Result<SpawnedProcess, String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CreateProcessW, PROCESS_INFORMATION,
        STARTUPINFOW,
    };

    let cfg = read_config();
    let worker_dir = locate_worker_dir(cfg.as_ref())?;
    let pythonw = worker_dir.join(".venv").join("Scripts").join("pythonw.exe");
    let script = worker_dir.join("start_worker.pyw");

    let mut args = vec![
        quote_win_arg(&pythonw.to_string_lossy()),
        quote_win_arg(&script.to_string_lossy()),
    ];
    if let Some(models_dir) = cfg
        .as_ref()
        .and_then(|c| c.models_dir.as_deref())
        .filter(|s| !s.trim().is_empty())
    {
        args.push("--models-dir".to_owned());
        args.push(quote_win_arg(models_dir));
    }
    let cmdline = args.join(" ");
    log::log_line(&format!("spawning daemon (no inherited handles): {cmdline}"));

    let app_w: Vec<u16> = pythonw
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut cmd_w: Vec<u16> = cmdline.encode_utf16().chain(std::iter::once(0)).collect();
    let cwd_w: Vec<u16> = worker_dir
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    // Zeroed STARTUPINFOW with dwFlags = 0 and bInheritHandles = 0 ensures the daemon
    // NEVER inherits bae-aex-runner's stdout/stderr/IPC pipes (preventing runner hangs).
    let si = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut pi = PROCESS_INFORMATION::default();
    let flags = CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP;
    // SAFETY: All UTF-16 buffers are NUL-terminated and live across CreateProcessW.
    // bInheritHandles = 0 guarantees zero leaked pipe handles.
    let ok = unsafe {
        CreateProcessW(
            app_w.as_ptr(),
            cmd_w.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0, // FALSE: do NOT inherit parent handles
            flags,
            std::ptr::null(),
            cwd_w.as_ptr(),
            &si,
            &mut pi,
        )
    };
    if ok == 0 {
        return Err(format!(
            "CreateProcessW failed for `{}`: {}",
            pythonw.display(),
            std::io::Error::last_os_error()
        ));
    }
    if !pi.hThread.is_null() {
        // SAFETY: We do not wait on the main thread handle.
        unsafe { CloseHandle(pi.hThread) };
    }
    Ok(SpawnedProcess {
        handle: pi.hProcess,
    })
}

#[cfg(target_os = "macos")]
struct SpawnedProcess {
    child: std::process::Child,
}

#[cfg(target_os = "macos")]
impl SpawnedProcess {
    fn try_wait(&mut self) -> Option<u32> {
        match self.child.try_wait() {
            Ok(Some(status)) => Some(status.code().unwrap_or(1) as u32),
            _ => None,
        }
    }
}

#[cfg(target_os = "macos")]
fn spawn_worker() -> Result<SpawnedProcess, String> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    let cfg = read_config();
    let worker_dir = locate_worker_dir(cfg.as_ref())?;
    let py3 = worker_dir.join(".venv").join("bin").join("python3");
    let python = if py3.is_file() {
        py3
    } else {
        worker_dir.join(".venv").join("bin").join("python")
    };
    let script = worker_dir.join("start_worker.py");

    let mut cmd = Command::new(&python);
    cmd.arg(&script)
        .current_dir(&worker_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(models_dir) = cfg
        .as_ref()
        .and_then(|c| c.models_dir.as_deref())
        .filter(|s| !s.trim().is_empty())
    {
        cmd.arg("--models-dir").arg(models_dir);
    }
    log::log_line(&format!(
        "spawning macOS daemon (detached, FD_CLOEXEC): {} {}",
        python.display(),
        script.display()
    ));

    // SAFETY: pre_exec only calls async-signal-safe libc::setsid and libc::fcntl.
    // Setting FD_CLOEXEC (instead of close) preserves Rust's internal CLOEXEC exec-error
    // pipe while guaranteeing zero inherited bae-aex-runner pipes survive execve.
    unsafe {
        cmd.pre_exec(|| {
            let _ = libc::setsid();
            for fd in 3..1024 {
                let _ = libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
            }
            Ok(())
        });
    }
    let child = cmd
        .spawn()
        .map_err(|e| format!("spawn `{}` failed: {e}", python.display()))?;
    Ok(SpawnedProcess { child })
}

#[cfg(not(any(windows, target_os = "macos")))]
struct SpawnedProcess;

#[cfg(not(any(windows, target_os = "macos")))]
impl SpawnedProcess {
    fn try_wait(&mut self) -> Option<u32> {
        None
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn spawn_worker() -> Result<SpawnedProcess, String> {
    Err("worker auto-spawn is only supported on Windows and macOS".into())
}

fn ensure_daemon(abort_check: &mut dyn FnMut() -> bool) -> Result<DaemonState, DaemonStartError> {
    if let Some(state) = read_daemon_state()
        && ping_state(&state)
    {
        *last_spawn_failure().lock().unwrap_or_else(|e| e.into_inner()) = None;
        return Ok(state);
    }
    if find_worker_dir().is_none() {
        return Err(DaemonStartError::EnvMissing);
    }
    if let Some((at, msg)) = last_spawn_failure()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        && at.elapsed() < SPAWN_COOLDOWN
    {
        return Err(DaemonStartError::Failed(msg));
    }
    let mut child = match spawn_worker() {
        Ok(c) => c,
        Err(e) => {
            *last_spawn_failure().lock().unwrap_or_else(|e| e.into_inner()) =
                Some((Instant::now(), e.clone()));
            return Err(DaemonStartError::Failed(e));
        }
    };
    let deadline = Instant::now() + STARTUP_WAIT;
    while Instant::now() < deadline {
        if abort_check() {
            return Err(DaemonStartError::Aborted);
        }
        if let Some(state) = read_daemon_state()
            && ping_state(&state)
        {
            *last_spawn_failure().lock().unwrap_or_else(|e| e.into_inner()) = None;
            return Ok(state);
        }
        // Exit code 0 means a concurrent instance already holds the single-instance mutex;
        // keep polling daemon.json rather than failing spuriously.
        if let Some(code) = child.try_wait()
            && code != 0
        {
            let msg = format!("YZ Depth pro2 daemon exited immediately (exit code: {code})");
            *last_spawn_failure().lock().unwrap_or_else(|e| e.into_inner()) =
                Some((Instant::now(), msg.clone()));
            return Err(DaemonStartError::Failed(msg));
        }
        // Small pulse during wait keeps runner alive under BAE's idle watchdog.
        busy_pulse(8);
        std::thread::sleep(Duration::from_millis(250));
    }
    let msg = "timed out waiting for YZ Depth pro2 daemon to start".to_owned();
    *last_spawn_failure().lock().unwrap_or_else(|e| e.into_inner()) =
        Some((Instant::now(), msg.clone()));
    Err(DaemonStartError::Failed(msg))
}

pub fn clear_cache(session_id: Option<&str>) {
    let Some(state) = read_daemon_state() else {
        return;
    };
    let Ok(mut stream) = connect(&state, Duration::from_millis(500)) else {
        return;
    };
    let req = ClearCacheRequest {
        cmd: "clear_cache",
        token: &state.token,
        session_id,
    };
    if write_frame(&mut stream, &req).is_err() {
        return;
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut never = || false;
    let _ = read_frame(&mut stream, deadline, 0, &mut never);
}

#[allow(clippy::too_many_arguments)]
fn infer_attempt(
    state: &DaemonState,
    shm: &SharedBuffer,
    shm_name: &str,
    shm_size: usize,
    out_offset: usize,
    pixels: usize,
    spec: &InferSpec<'_>,
    required: &[String],
    allow_download: bool,
    abort_check: &mut dyn FnMut() -> bool,
    progress_cb: &mut dyn FnMut(i32, i32, &str),
) -> Result<AttemptOutcome, String> {
    let mut stream = connect(state, Duration::from_secs(5))?;
    let req = InferRequest {
        cmd: "infer",
        token: &state.token,
        shm_name,
        shm_size,
        width: spec.width,
        height: spec.height,
        in_offset: 0,
        out_offset,
        tier: spec.tier,
        max_long_side: spec.max_long_side,
        temporal_mode: spec.temporal_mode,
        session_id: spec.session_id,
        frame_index: spec.frame_index,
        cache_size: spec.cache_size,
        fov_mode: spec.fov_mode,
        manual_focal_px: spec.manual_focal_px,
        allow_download,
    };
    write_frame(&mut stream, &req)?;

    let started = Instant::now();
    let mut last_progress = started;
    let mut saw_progress = false;
    let mut active_download_tiers: Vec<String> = required.to_vec();
    // RAII guard ensures the Win32 progress bar closes (or macOS notification finishes) cleanly.
    #[cfg(any(windows, target_os = "macos"))]
    let mut progress_win: Option<DownloadProgressWindow> = None;

    loop {
        let user_cancelled_win = || {
            #[cfg(any(windows, target_os = "macos"))]
            {
                progress_win
                    .as_ref()
                    .is_some_and(DownloadProgressWindow::is_cancelled)
            }
            #[cfg(not(any(windows, target_os = "macos")))]
            {
                false
            }
        };
        if user_cancelled_win() {
            // Closing `stream` triggers daemon-side download abort + `.part` cleanup.
            drop(stream);
            consent_state()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .mark_declined(&active_download_tiers);
            log::log_line(&format!(
                "download cancelled by user for {:?}; auto-retry disabled until Clear Cache",
                active_download_tiers
            ));
            return Ok(AttemptOutcome::Declined);
        }
        if abort_check() {
            drop(stream);
            return Ok(AttemptOutcome::HostAborted);
        }
        let mut cancelled = || abort_check() || user_cancelled_win();
        let max_wait = if saw_progress {
            MAX_WAIT_WITH_PROGRESS
        } else {
            MAX_WAIT_SILENT
        };
        let deadline = (started + MAX_WAIT_WITH_PROGRESS).min(last_progress + max_wait);
        let reply = match read_frame(&mut stream, deadline, 8, &mut cancelled) {
            Ok(Some(r)) => r,
            Ok(None) => return Err("daemon inference timed out".into()),
            Err(e) => {
                if user_cancelled_win() {
                    drop(stream);
                    consent_state()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .mark_declined(&active_download_tiers);
                    log::log_line(&format!(
                        "download cancelled by user for {:?}; auto-retry disabled until Clear Cache",
                        active_download_tiers
                    ));
                    return Ok(AttemptOutcome::Declined);
                }
                if e == "cancelled" || abort_check() {
                    drop(stream);
                    return Ok(AttemptOutcome::HostAborted);
                }
                return Err(e);
            }
        };
        match reply.status.as_str() {
            "progress" => {
                saw_progress = true;
                last_progress = Instant::now();
                let pct = reply.pct.clamp(0, 100);
                let stage = reply.stage.as_deref().unwrap_or("");
                let msg = reply
                    .message
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(stage);
                progress_cb(pct, 100, msg);

                if stage == "downloading"
                    && let Some(t) = reply.tier.as_deref().filter(|s| !s.is_empty())
                    && !active_download_tiers.iter().any(|x| x == t)
                {
                    active_download_tiers.push(t.to_owned());
                }

                #[cfg(any(windows, target_os = "macos"))]
                {
                    if stage == "downloading" {
                        let snap = ProgressSnapshot {
                            pct,
                            downloaded_bytes: reply.downloaded_bytes,
                            total_bytes: reply.total_bytes,
                            speed_bps: reply.speed_bps,
                            tier: reply
                                .tier
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| spec.tier.to_owned()),
                            filename: reply.filename.unwrap_or_default(),
                            models_dir: reply
                                .models_dir
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| {
                                    resolve_models_dir().to_string_lossy().into_owned()
                                }),
                            message: msg.to_owned(),
                        };
                        match &progress_win {
                            Some(w) => w.update(snap),
                            None => {
                                progress_win =
                                    Some(DownloadProgressWindow::open(spec.lang, snap, None));
                            }
                        }
                    } else {
                        // Download finished; close progress bar / notify completion before load ends.
                        #[cfg(target_os = "macos")]
                        if let Some(w) = progress_win.take() {
                            w.finish();
                        }
                        #[cfg(windows)]
                        {
                            progress_win = None;
                        }
                    }
                }

                // Keep daemon wait alive during slow download/load progress updates.
                busy_pulse(12);
            }
            "download_required" => {
                let models_dir = reply
                    .models_dir
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
                    .unwrap_or_else(resolve_models_dir);
                return Ok(AttemptOutcome::DownloadRequired {
                    missing: reply.missing,
                    models_dir,
                });
            }
            "done" if reply.ok => {
                #[cfg(target_os = "macos")]
                if let Some(w) = progress_win.take() {
                    w.finish();
                }
                #[cfg(windows)]
                drop(progress_win.take());
                let mut inv = shm.read_f32(out_offset, pixels)?;
                for v in &mut inv {
                    if !v.is_finite() || *v < 0.0 {
                        *v = 0.0;
                    }
                }
                let focal = if reply.focal_length_px.is_finite() && reply.focal_length_px > 0.0 {
                    reply.focal_length_px
                } else {
                    spec.width.max(spec.height) as f32
                };
                return Ok(AttemptOutcome::Ready(InferResult {
                    inverse_depth: inv,
                    focal_length_px: focal,
                    infer_ms: reply.infer_ms,
                    cache_reset: reply.cache_reset,
                }));
            }
            "error" => {
                let err = reply
                    .error
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "daemon returned unspecified error".to_owned());
                return Err(err);
            }
            _ if !reply.ok => {
                return Err(reply
                    .error
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "daemon error".into()));
            }
            other => {
                log::log_line(&format!("unexpected daemon status `{other}`, continuing"));
            }
        }
    }
}

pub fn infer(
    spec: &InferSpec<'_>,
    rgb: &[f32],
    abort_check: &mut dyn FnMut() -> bool,
    progress_cb: &mut dyn FnMut(i32, i32, &str),
) -> Result<InferOutcome, String> {
    let pixels = (spec.width as usize)
        .checked_mul(spec.height as usize)
        .ok_or("frame pixel count overflow")?;
    if pixels == 0 || rgb.len() != pixels * 3 {
        return Err("invalid RGB input buffer size".into());
    }
    if spec.width > 8192 || spec.height > 8192 {
        return Err(format!(
            "image {}x{} exceeds daemon maximum 8192x8192",
            spec.width, spec.height
        ));
    }

    let required = required_tiers(spec.tier, spec.fov_mode);
    let local_models_dir = resolve_models_dir();
    let allow_download = match consent_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .precheck(&required, &local_models_dir)
    {
        PrecheckDecision::Declined => return Ok(InferOutcome::Declined),
        PrecheckDecision::Proceed { allow_download } => allow_download,
    };

    let state = match ensure_daemon(abort_check) {
        Ok(s) => s,
        Err(DaemonStartError::Aborted) => return Ok(InferOutcome::HostAborted),
        Err(DaemonStartError::EnvMissing) => {
            if !is_headless_no_prompt() && ENV_PROMPT_SHOWN.claim() {
                log::log_line("Python runtime missing; showing one-time guidance dialog");
                let mut keepalive = || busy_pulse(10);
                match crate::ui::show_env_missing_dialog(spec.lang, abort_check, &mut keepalive) {
                    EnvMissingAction::OpenHelp => {
                        // Spawn on a detached thread so SMART_RENDER returns immediately
                        // without triggering BAE's Patience::FRAME idle-CPU watchdog.
                        let lang = spec.lang;
                        std::thread::spawn(move || crate::ui::show_help_dialog(lang));
                    }
                    EnvMissingAction::Aborted => return Ok(InferOutcome::HostAborted),
                    EnvMissingAction::Close => {}
                }
            } else {
                log::log_line("Python runtime missing; passing through without repeating dialog");
            }
            return Ok(InferOutcome::EnvMissing);
        }
        Err(DaemonStartError::Failed(e)) => return Err(e),
    };
    let req_id = REQ_COUNTER.fetch_add(1, Ordering::Relaxed);
    let shm_name = crate::shm::alloc_shm_name(req_id);
    let in_bytes = pixels
        .checked_mul(12)
        .ok_or("input shared memory overflow")?;
    let out_offset = (in_bytes + 63) & !63;
    let out_bytes = pixels
        .checked_mul(4)
        .ok_or("output shared memory overflow")?;
    let shm_size = out_offset
        .checked_add(out_bytes)
        .ok_or("shared memory total overflow")?;

    let mut shm = SharedBuffer::create(&shm_name, shm_size)?;
    shm.write_f32(0, rgb)?;

    match infer_attempt(
        &state,
        &shm,
        &shm_name,
        shm_size,
        out_offset,
        pixels,
        spec,
        &required,
        allow_download,
        abort_check,
        progress_cb,
    )? {
        AttemptOutcome::Ready(r) => Ok(InferOutcome::Ready(r)),
        AttemptOutcome::Declined => Ok(InferOutcome::Declined),
        AttemptOutcome::HostAborted => Ok(InferOutcome::HostAborted),
        AttemptOutcome::DownloadRequired {
            missing,
            models_dir,
        } => {
            let missing_tiers: Vec<String> = if missing.is_empty() {
                required.clone()
            } else {
                missing.iter().map(|m| m.tier.clone()).collect()
            };
            let _guard = confirm_lock().lock().unwrap_or_else(|e| e.into_inner());
            let retry_now = {
                let st = consent_state().lock().unwrap_or_else(|e| e.into_inner());
                if missing_tiers.iter().any(|t| st.declined_tiers.contains(t)) {
                    return Ok(InferOutcome::Declined);
                }
                missing_tiers.iter().all(|t| st.approved_tiers.contains(t))
            };
            if !retry_now {
                if is_headless_no_prompt() {
                    consent_state()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .mark_declined(&missing_tiers);
                    log::log_line(&format!(
                        "headless mode: declined automatic download for {:?}",
                        missing_tiers
                    ));
                    return Ok(InferOutcome::Declined);
                }
                for m in &missing {
                    let sha_prefix = &m.sha256[..m.sha256.len().min(12)];
                    log::log_line(&format!(
                        "download_required: tier={} file={} bytes={} sha256={}... url={}",
                        m.tier, m.filename, m.expected_bytes, sha_prefix, m.url
                    ));
                }
                let mut keepalive = || busy_pulse(10);
                match crate::ui::confirm_model_download(
                    spec.lang,
                    &missing,
                    &models_dir,
                    abort_check,
                    &mut keepalive,
                ) {
                    ConfirmResult::Approved => {
                        consent_state()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .mark_approved(&missing_tiers);
                        log::log_line(&format!(
                            "user approved download for {:?}",
                            missing_tiers
                        ));
                    }
                    ConfirmResult::Declined => {
                        consent_state()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .mark_declined(&missing_tiers);
                        log::log_line(&format!(
                            "user declined download for {:?}; auto-retry disabled until Clear Cache",
                            missing_tiers
                        ));
                        return Ok(InferOutcome::Declined);
                    }
                    ConfirmResult::Aborted => {
                        return Ok(InferOutcome::HostAborted);
                    }
                }
            }

            match infer_attempt(
                &state,
                &shm,
                &shm_name,
                shm_size,
                out_offset,
                pixels,
                spec,
                &missing_tiers,
                true,
                abort_check,
                progress_cb,
            ) {
                Ok(AttemptOutcome::Ready(r)) => Ok(InferOutcome::Ready(r)),
                Ok(AttemptOutcome::Declined) => Ok(InferOutcome::Declined),
                Ok(AttemptOutcome::HostAborted) => Ok(InferOutcome::HostAborted),
                Ok(AttemptOutcome::DownloadRequired { .. }) => {
                    consent_state()
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .mark_declined(&missing_tiers);
                    Err("daemon still requested download after user approval".into())
                }
                Err(e) => {
                    // Prevent auto-retry storms after a failed/tampered download until Clear Cache.
                    consent_state()
                        .lock()
                        .unwrap_or_else(|err| err.into_inner())
                        .mark_declined(&missing_tiers);
                    log::log_line(&format!(
                        "download failed for {:?} ({e}); auto-retry disabled until Clear Cache",
                        missing_tiers
                    ));
                    Err(e)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cold_start_ping_with_null_loaded_tier_deserializes() {
        let json = r#"{
            "ok": true,
            "status": "done",
            "version": 1,
            "gpu": "NVIDIA GeForce RTX 5090 D",
            "device": "cuda",
            "vram_free_mb": 30185,
            "vram_total_mb": 32579,
            "loaded_tier": null,
            "available_tiers": ["S", "B", "L", "H+"],
            "downloaded_tiers": ["S", "B"],
            "fov_downloaded": true,
            "busy": false
        }"#;
        let reply: DaemonReply = serde_json::from_str(json).expect("cold-start ping must parse");
        assert!(reply.ok);
        assert_eq!(reply.status, "done");
        assert_eq!(reply.loaded_tier, None);
        assert_eq!(reply.gpu.as_deref(), Some("NVIDIA GeForce RTX 5090 D"));
        assert_eq!(reply.vram_free_mb, 30185);
    }

    #[test]
    fn download_progress_with_null_optional_strings_deserializes() {
        let json = r#"{
            "ok": true,
            "status": "progress",
            "stage": "downloading",
            "pct": 42,
            "message": null,
            "tier": "L",
            "filename": "depthpro2-l-tegstu7fim.pt",
            "models_dir": null,
            "downloaded_bytes": 546000000,
            "total_bytes": 1300000000,
            "speed_bps": 19500000.0
        }"#;
        let reply: DaemonReply = serde_json::from_str(json).expect("progress frame must parse");
        assert_eq!(reply.stage.as_deref(), Some("downloading"));
        assert_eq!(reply.message, None);
        assert_eq!(reply.models_dir, None);
        assert_eq!(reply.pct, 42);
    }

    #[test]
    fn download_required_reply_deserializes_missing_checkpoints() {
        let json = r#"{
            "ok": false,
            "status": "download_required",
            "missing": [
                {
                    "tier": "B",
                    "filename": "depthpro2-b-xb7m9egktw.pt",
                    "expected_bytes": 386000000,
                    "url": "https://ml-site.cdn-apple.com/models/depth-pro-2/depthpro2-b-xb7m9egktw.pt",
                    "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
                },
                {
                    "tier": "FoV",
                    "filename": "depthpro2-fov-ew55zg4kq7.pt",
                    "expected_bytes": 94000000,
                    "url": "https://ml-site.cdn-apple.com/models/depth-pro-2/depthpro2-fov-ew55zg4kq7.pt",
                    "sha256": "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210"
                }
            ],
            "models_dir": "/tmp/dp2-models",
            "error": "Model weights are not downloaded yet"
        }"#;
        let reply: DaemonReply =
            serde_json::from_str(json).expect("download_required must deserialize");
        assert!(!reply.ok);
        assert_eq!(reply.status, "download_required");
        assert_eq!(reply.models_dir.as_deref(), Some("/tmp/dp2-models"));
        assert_eq!(reply.missing.len(), 2);
        assert_eq!(reply.missing[0].tier, "B");
        assert_eq!(reply.missing[0].expected_bytes, 386_000_000);
        assert_eq!(reply.missing[1].tier, "FoV");
    }

    #[test]
    fn declined_tier_blocks_retry_without_blocking_other_tiers() {
        let mut st = DownloadConsent::default();
        let fake_dir = Path::new("nonexistent-dp2-models-dir");
        let b_manual = required_tiers("B", "manual");
        let l_manual = required_tiers("L", "manual");
        assert_eq!(
            st.precheck(&b_manual, fake_dir),
            PrecheckDecision::Proceed {
                allow_download: false
            }
        );
        st.mark_declined(&b_manual);
        assert_eq!(st.precheck(&b_manual, fake_dir), PrecheckDecision::Declined);
        assert_eq!(
            st.precheck(&l_manual, fake_dir),
            PrecheckDecision::Proceed {
                allow_download: false
            }
        );
        // Auto FoV with declined FoV blocks B+FoV too.
        let b_auto = required_tiers("B", "auto");
        assert_eq!(st.precheck(&b_auto, fake_dir), PrecheckDecision::Declined);
    }

    #[test]
    fn mid_download_cancel_moves_tier_from_approved_to_declined() {
        let mut st = DownloadConsent::default();
        let fake_dir = Path::new("nonexistent-dp2-models-dir");
        let tiers = required_tiers("L", "manual");
        st.mark_approved(&tiers);
        assert_eq!(
            st.precheck(&tiers, fake_dir),
            PrecheckDecision::Proceed {
                allow_download: true
            }
        );
        // Simulate mid-download cancellation.
        st.mark_declined(&tiers);
        assert!(!st.approved_tiers.contains("L"));
        assert!(st.declined_tiers.contains("L"));
        assert_eq!(st.precheck(&tiers, fake_dir), PrecheckDecision::Declined);
    }

    #[test]
    fn clear_declined_reenables_download_prompting() {
        let mut st = DownloadConsent::default();
        let fake_dir = Path::new("nonexistent-dp2-models-dir");
        let tiers = required_tiers("H+", "manual");
        st.mark_declined(&tiers);
        assert_eq!(st.precheck(&tiers, fake_dir), PrecheckDecision::Declined);
        assert_eq!(st.clear_declined(), 1);
        assert_eq!(
            st.precheck(&tiers, fake_dir),
            PrecheckDecision::Proceed {
                allow_download: false
            }
        );
    }

    #[test]
    fn env_prompt_gate_suppresses_repeats_until_reset() {
        let gate = EnvPromptGate::new();
        assert!(gate.claim(), "first missing-env check should show dialog");
        assert!(!gate.claim(), "subsequent frames must suppress repeat popup");
        assert!(!gate.claim(), "suppression must persist across renders");
        gate.reset();
        assert!(gate.claim(), "Clear Cache reset must allow showing once again");
        assert!(!gate.claim(), "must suppress again after re-shown");
    }
}
