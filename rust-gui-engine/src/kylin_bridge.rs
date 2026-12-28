//! zpack Kylin 版纯 Rust 本地回环桌面桥接服务（零 Tauri / 零 WebKitGTK / 零第三方网络库）。
//!
//! 专为银河麒麟 V10 SP1（Ubuntu 20.04 / glibc 2.31 / 无 webkit2gtk-4.1 / 预装奇安信可信浏览器与 PyQt5）设计：
//! - 直接复用 `zpack-gui-engine` 的全部引擎桥、路径推导、校验、元数据、波形、字体与 GIF 管线；
//! - 仅监听 `127.0.0.1:<随机端口>` + 启动期一次性随机令牌，托管现成 `gui-tauri/dist` 全部 50+ 工具页；
//! - 经 SSE（`/api/events`）实时推送任务进度与日志，经 HTTP 206 Range（`/api/media/<id>`）流式播放音视频；
//! - 文件/目录/保存对话框调用同级 `kylin_dialog.py`（Python 3.8 + 系统预装 PyQt5，搜狗/fcitx 中文与 GVFS SMB 零障碍）；
//! - 浏览器窗口全部关闭且无运行中任务后，8 秒优雅自退不留僵尸进程。

use std::backtrace::Backtrace;
use std::collections::{HashMap, HashSet};
use std::env;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::panic::{self, PanicHookInfo};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use zpack_gui_engine::disc::{self, DiscExistingSummary};
use zpack_gui_engine::engine::{Event, Reply, Tasks};
use zpack_gui_engine::filemeta::{self, FileMetaApplyPlan, FileMetaUndoSnapshot};
use zpack_gui_engine::fonts;
use zpack_gui_engine::gifpipe::{GifEncodeFinishReport, GifEncodeSession};
use zpack_gui_engine::paths::{
    self, DROP_CACHE_DIR_NAME, PathInfo, desktop_dir, file_name, is_transient_drop_cache_path,
    is_volume_root, normalize_input_path, numbered_path, parent_dir, remove_partial_task_outputs,
    trim_trailing_separator,
};
use zpack_gui_engine::validate;
use zpack_gui_engine::waveform;

/// 单次常规 JSON HTTP 请求体上限（64 MiB，满足 GIF 帧块与二维码高清 PNG 导出）
const MAX_REQUEST_BODY_BYTES: usize = 64 * 1024 * 1024;

/// 浏览器窗口文件拖放流式落盘单文件上限（16 GiB，全流式写盘零大内存驻留，覆盖双层 DVD / BD 大文件）
const MAX_DROP_STREAM_BYTES: u64 = 16 * 1024 * 1024 * 1024;

/// 流式拖放读写缓冲区字节数（256 KiB）
const DROP_STREAM_CHUNK_BYTES: usize = 256 * 1024;

/// 浏览器原生图片预览字节上限（24 MiB）
const IMAGE_PREVIEW_MAX_BYTES: u64 = 24 * 1024 * 1024;

/// 单次 PDF Range 读取上限（4 MiB）
const PDF_MAX_RANGE_BYTES: usize = 4 * 1024 * 1024;

/// 开放式 Range 单次分块大小（2 MiB）
const MEDIA_OPEN_CHUNK_BYTES: usize = 2 * 1024 * 1024;

/// 显式区间 Range 单次上限（8 MiB）
const MEDIA_MAX_EXPLICIT_RANGE_BYTES: usize = 8 * 1024 * 1024;

/// 未带 Range 头时的直返上限（16 MiB）
const MEDIA_MAX_UNRANGED_BYTES: u64 = 16 * 1024 * 1024;

/// 预览流句柄表容量上限
const STREAM_HANDLE_CAPACITY: usize = 64;

/// 浏览器窗口关闭后无新连接时的自动退出宽限时长（配合 3 秒心跳，关窗约 8～11 秒内优雅自退）
const AUTO_EXIT_GRACE_SECS: u64 = 5;

/// SSE 保活心跳周期（秒）：及时感知浏览器应用窗关闭断连
const SSE_KEEPALIVE_SECS: u64 = 3;

/// `--app=` 模式打开后若超过该秒数仍未收到任何 `/` 请求，自动回退普通窗口模式再打开一次
const APP_WINDOW_FALLBACK_SECS: u64 = 6;

/// `--open` 启动后若超过该秒数仍未建立 SSE 连接，自动向 `Debug/` 写出启动诊断报告
const STARTUP_SSE_TIMEOUT_SECS: u64 = 15;

/// 显式指定 Debug 报告目录的环境变量
const DEBUG_DIR_ENV: &str = "ZPACK_DEBUG_DIR";

/// 关闭 Debug 自动落盘的环境变量
const DISABLE_DEBUG_LOG_ENV: &str = "ZPACK_NO_DEBUG_LOG";

/// 默认 Debug 目录名
const DEBUG_DIR_NAME: &str = "Debug";

/// Debug 目录最多保留的报告份数
const MAX_KEPT_DEBUG_REPORTS: usize = 50;

/// 单次桥接会话最多自动落盘的非 panic 错误报告数（防止前端死循环刷盘）
const MAX_SESSION_DEBUG_REPORTS: usize = 24;

/// 启动期记录的最近 HTTP 请求轨迹上限
const MAX_RECORDED_BOOT_REQUESTS: usize = 32;

/// 读取浏览器子进程 stderr 的字节上限
const MAX_BROWSER_STDERR_BYTES: usize = 8192;

/// 强制 Chromium / 奇安信浏览器对本地回环地址绕过政企内网 HTTP 代理
const LOCAL_PROXY_BYPASS_ARG: &str = "--proxy-bypass-list=127.0.0.1;localhost;<local>";

/// 默认优先复用的本地回环端口区间（固定浏览器 Origin，确保 `localStorage` 与窗口缩放在重启间天然保留）
const PREFERRED_LOOPBACK_PORTS: std::ops::RangeInclusive<u16> = 37845..=37854;

/// 跨端口 / 跨会话用户界面偏好持久化文件名（保存缩放比例、深浅主题、并发数等 `zpack.pref.*` 键值）
const PREFS_FILE_NAME: &str = "preferences.json";

/// 允许落盘的最大偏好键数量
const MAX_PREFS_ENTRIES: usize = 48;

/// 单个偏好值的最大字节上限（16 KiB）
const MAX_PREF_VALUE_BYTES: usize = 16 * 1024;

/// 内嵌前端二进制资源包魔数头（与 `rust-gui-engine/build.rs` 保持一致）
const EMBEDDED_DIST_MAGIC: &[u8; 8] = b"ZPDIST01";

#[cfg(has_embedded_dist)]
static EMBEDDED_DIST_BLOB: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/embedded_dist.bin"));

/// 问引擎版本时使用的旗标
const VERSION_FLAG: &str = "--version";

/// 分卷首卷后缀
const FIRST_VOLUME_SUFFIX: &str = ".001";

/// 新建图片缺省文件名
const DEFAULT_BLANK_IMAGE_NAME: &str = "空白图.png";

/// 密钥对缺省文件名前缀
const DEFAULT_KEYPAIR_PREFIX: &str = "keypair";

/// RSA 私钥后缀
const PRIVATE_KEY_SUFFIX: &str = "_private.pem";

/// RSA 公钥后缀
const PUBLIC_KEY_SUFFIX: &str = "_public.pem";

/// 加密产物后缀
const CIPHER_ENCRYPTED_SUFFIX: &str = ".enc";

/// 解密产物兜底后缀
const CIPHER_DECRYPTED_SUFFIX: &str = ".dec";

/// Base64 编码产物后缀
const BASE64_ENCODED_SUFFIX: &str = ".b64.txt";

/// Base64 解码兜底后缀
const BASE64_DECODED_SUFFIX: &str = ".bin";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EngineInfo {
    path: Option<String>,
    version: Option<String>,
    error: Option<String>,
    os: String,
    arch: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct TaskEventPayload {
    task_id: String,
    kind: &'static str,
    time: Option<String>,
    message: Option<String>,
    percent: Option<f64>,
    detail: Option<String>,
    reply: Option<Reply>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartTaskRequest {
    args: Vec<String>,
    working_dir: Option<String>,
    stdin_text: Option<String>,
    partial_archive: Option<String>,
    cleanup_files: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartTaskPipelineRequest {
    steps: Vec<Vec<String>>,
    working_dir: Option<String>,
    partial_output: Option<String>,
    cleanup_files: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LaunchIntent {
    #[serde(default)]
    page_id: Option<String>,
    #[serde(default)]
    hash_mode: Option<String>,
    #[serde(default)]
    paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
struct KeypairPlan {
    prefix: String,
    public_path: String,
    private_path: String,
    conflict_path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ClipboardImageResult {
    path: String,
    size: u64,
    is_temp: bool,
}

#[derive(Debug, Clone, Serialize)]
struct PdfStreamInfo {
    handle: String,
    size: u64,
}

#[derive(Debug, Clone, Serialize)]
struct MediaStreamInfo {
    handle: String,
    size: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClientErrorPayload {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    message: String,
    #[serde(default)]
    detail: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    user_agent: String,
}

#[derive(Debug, Clone)]
struct SseMessage {
    event_name: &'static str,
    data_json: String,
}

struct BridgeState {
    token: String,
    dist_dir: PathBuf,
    prefer_disk_dist: bool,
    embedded_assets: HashMap<&'static str, &'static [u8]>,
    exe_dir: PathBuf,
    tasks: Tasks,
    next_id: AtomicU64,
    active_task_count: AtomicUsize,
    sse_client_count: AtomicUsize,
    ever_had_sse_client: AtomicBool,
    index_serve_count: AtomicUsize,
    debug_report_count: AtomicUsize,
    last_sse_disconnect: Mutex<Option<Instant>>,
    sse_subscribers: Mutex<Vec<Sender<SseMessage>>>,
    pdf_streams: Mutex<HashMap<String, (u64, PathBuf)>>,
    media_streams: Mutex<HashMap<String, (u64, PathBuf)>>,
    pipeline_cancels: Mutex<HashMap<String, Arc<AtomicBool>>>,
    gif_sessions: Mutex<HashMap<String, Arc<Mutex<Option<GifEncodeSession>>>>>,
    clipboard_temp_files: Mutex<Vec<PathBuf>>,
    pending_launch_intent: Mutex<Option<LaunchIntent>>,
    cached_engine_info: Mutex<Option<EngineInfo>>,
    persisted_prefs: Mutex<HashMap<String, String>>,
    last_user_agent: Mutex<Option<String>>,
    boot_request_trace: Mutex<Vec<String>>,
    launched_browser: Mutex<Option<String>>,
    shutdown: AtomicBool,
}

impl BridgeState {
    fn new(
        token: String,
        dist_dir: PathBuf,
        prefer_disk_dist: bool,
        embedded_assets: HashMap<&'static str, &'static [u8]>,
        exe_dir: PathBuf,
        initial_intent: Option<LaunchIntent>,
        initial_prefs: HashMap<String, String>,
    ) -> Self {
        Self {
            token,
            dist_dir,
            prefer_disk_dist,
            embedded_assets,
            exe_dir,
            tasks: Tasks::new(),
            next_id: AtomicU64::new(1),
            active_task_count: AtomicUsize::new(0),
            sse_client_count: AtomicUsize::new(0),
            ever_had_sse_client: AtomicBool::new(false),
            index_serve_count: AtomicUsize::new(0),
            debug_report_count: AtomicUsize::new(0),
            last_sse_disconnect: Mutex::new(None),
            sse_subscribers: Mutex::new(Vec::new()),
            pdf_streams: Mutex::new(HashMap::new()),
            media_streams: Mutex::new(HashMap::new()),
            pipeline_cancels: Mutex::new(HashMap::new()),
            gif_sessions: Mutex::new(HashMap::new()),
            clipboard_temp_files: Mutex::new(Vec::new()),
            pending_launch_intent: Mutex::new(initial_intent),
            cached_engine_info: Mutex::new(None),
            persisted_prefs: Mutex::new(initial_prefs),
            last_user_agent: Mutex::new(None),
            boot_request_trace: Mutex::new(Vec::new()),
            launched_browser: Mutex::new(None),
            shutdown: AtomicBool::new(false),
        }
    }

    fn record_http_trace(&self, method: &str, path: &str, user_agent: Option<&str>) {
        if let Some(ua_text) = user_agent.filter(|val| !val.trim().is_empty()) {
            let mut ua_slot = self
                .last_user_agent
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if ua_slot.is_none() {
                *ua_slot = Some(ua_text.trim().to_owned());
            }
        }
        let mut trace = self
            .boot_request_trace
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if trace.len() < MAX_RECORDED_BOOT_REQUESTS {
            trace.push(format!("{method} {path}"));
        }
    }

    fn record_session_bug(&self, slug: &str, summary: &str, sections: &[(&str, &str)]) {
        let prev = self.debug_report_count.fetch_add(1, Ordering::Relaxed);
        if prev >= MAX_SESSION_DEBUG_REPORTS {
            return;
        }
        let _ = write_kylin_debug_report(&self.exe_dir, false, slug, summary, sections);
    }

    fn alloc_id(&self, prefix: &str) -> String {
        let serial = self.next_id.fetch_add(1, Ordering::Relaxed);
        format!("{prefix}{serial}")
    }

    fn broadcast_sse(&self, event_name: &'static str, data_json: String) {
        let message = SseMessage {
            event_name,
            data_json,
        };
        let mut subscribers = self
            .sse_subscribers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        subscribers.retain(|sender| sender.send(message.clone()).is_ok());
    }

    fn emit_task_event(&self, payload: &TaskEventPayload) {
        if let Ok(json_text) = serde_json::to_string(payload) {
            self.broadcast_sse("zpack-task", json_text);
        }
    }

    fn cleanup_all(&self) {
        let gif_slots: Vec<Arc<Mutex<Option<GifEncodeSession>>>> = {
            let mut table = self
                .gif_sessions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            table.drain().map(|(_, slot)| slot).collect()
        };
        for slot in gif_slots {
            if let Some(session) = slot
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .take()
            {
                session.abort();
            }
        }
        let clip_files: Vec<PathBuf> = {
            let mut table = self
                .clipboard_temp_files
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            std::mem::take(&mut *table)
        };
        for clip_path in clip_files {
            let _ = fs::remove_file(clip_path);
        }
        cleanup_own_drop_cache_dirs(&self.exe_dir, std::process::id());
        let cancels: Vec<Arc<AtomicBool>> = {
            let table = self
                .pipeline_cancels
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            table.values().cloned().collect()
        };
        for flag in cancels {
            flag.store(true, Ordering::SeqCst);
        }
        self.tasks.cancel_all();
    }
}

struct CliConfig {
    port: u16,
    dist_override: Option<PathBuf>,
    open_browser: bool,
    auto_exit: bool,
    initial_intent: Option<LaunchIntent>,
}

fn parse_cli_config(raw_args: &[String]) -> CliConfig {
    let mut port: u16 = 0;
    let mut dist_override: Option<PathBuf> = None;
    let mut open_browser = false;
    let mut auto_exit = true;
    let mut page_id: Option<String> = None;
    let mut hash_mode: Option<String> = None;
    let mut paths: Vec<String> = Vec::new();
    let mut after_double_dash = false;
    let mut idx = 0;

    while idx < raw_args.len() {
        let token = raw_args[idx].as_str();
        if !after_double_dash {
            match token {
                "--" => {
                    after_double_dash = true;
                    idx += 1;
                    continue;
                }
                "--open" => {
                    open_browser = true;
                    idx += 1;
                    continue;
                }
                "--no-auto-exit" => {
                    auto_exit = false;
                    idx += 1;
                    continue;
                }
                "--port" => {
                    if let Some(next_val) = raw_args.get(idx + 1)
                        && let Ok(parsed) = next_val.parse::<u16>()
                    {
                        port = parsed;
                        idx += 2;
                        continue;
                    }
                    idx += 1;
                    continue;
                }
                "--dist" => {
                    if let Some(next_val) = raw_args.get(idx + 1) {
                        dist_override = Some(PathBuf::from(next_val));
                        idx += 2;
                        continue;
                    }
                    idx += 1;
                    continue;
                }
                "--page" => {
                    if let Some(next_val) = raw_args.get(idx + 1)
                        && !next_val.trim().is_empty()
                    {
                        page_id = Some(next_val.trim().to_owned());
                        idx += 2;
                        continue;
                    }
                    idx += 1;
                    continue;
                }
                "--hash-mode" => {
                    if let Some(next_val) = raw_args.get(idx + 1)
                        && !next_val.trim().is_empty()
                    {
                        hash_mode = Some(next_val.trim().to_owned());
                        idx += 2;
                        continue;
                    }
                    idx += 1;
                    continue;
                }
                _ if token.starts_with('-') => {
                    idx += 1;
                    continue;
                }
                _ => {}
            }
        }
        let normalized = normalize_input_path(token)
            .unwrap_or_else(|_| trim_trailing_separator(token).to_owned());
        if !normalized.is_empty() {
            paths.push(normalized);
        }
        idx += 1;
    }

    let initial_intent = if page_id.is_some() || !paths.is_empty() {
        Some(LaunchIntent {
            page_id,
            hash_mode,
            paths,
        })
    } else {
        None
    };

    CliConfig {
        port,
        dist_override,
        open_browser,
        auto_exit,
        initial_intent,
    }
}

fn generate_session_token() -> String {
    let mut raw = [0u8; 24];
    if let Ok(mut urandom) = File::open("/dev/urandom")
        && urandom.read_exact(&mut raw).is_ok()
    {
        return hex_encode(&raw);
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let pid = u128::from(std::process::id());
    format!(
        "{:032x}{:016x}",
        nanos ^ (pid << 64),
        pid.wrapping_mul(0x9E37_79B9_7F4A_7C15)
    )
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn parse_embedded_dist_blob(blob: &[u8]) -> HashMap<&str, &[u8]> {
    let mut table = HashMap::new();
    if blob.len() < 12 || &blob[..8] != EMBEDDED_DIST_MAGIC {
        return table;
    }
    let count = u32::from_le_bytes([blob[8], blob[9], blob[10], blob[11]]) as usize;
    let mut offset = 12usize;
    for _ in 0..count {
        if offset + 4 > blob.len() {
            break;
        }
        let path_len = u32::from_le_bytes([
            blob[offset],
            blob[offset + 1],
            blob[offset + 2],
            blob[offset + 3],
        ]) as usize;
        offset += 4;
        if offset + path_len + 16 > blob.len() {
            break;
        }
        let path_slice = &blob[offset..offset + path_len];
        offset += path_len;
        let data_offset = u64::from_le_bytes([
            blob[offset],
            blob[offset + 1],
            blob[offset + 2],
            blob[offset + 3],
            blob[offset + 4],
            blob[offset + 5],
            blob[offset + 6],
            blob[offset + 7],
        ]) as usize;
        offset += 8;
        let data_len = u64::from_le_bytes([
            blob[offset],
            blob[offset + 1],
            blob[offset + 2],
            blob[offset + 3],
            blob[offset + 4],
            blob[offset + 5],
            blob[offset + 6],
            blob[offset + 7],
        ]) as usize;
        offset += 8;
        if let Ok(web_path) = std::str::from_utf8(path_slice)
            && let Some(end) = data_offset.checked_add(data_len)
            && end <= blob.len()
        {
            table.insert(web_path, &blob[data_offset..end]);
        }
    }
    table
}

fn load_embedded_dist_assets() -> HashMap<&'static str, &'static [u8]> {
    #[cfg(has_embedded_dist)]
    {
        parse_embedded_dist_blob(EMBEDDED_DIST_BLOB)
    }
    #[cfg(not(has_embedded_dist))]
    {
        HashMap::new()
    }
}

fn resolve_dist_dir(override_dir: Option<&Path>, exe_dir: &Path) -> PathBuf {
    if let Some(dir) = override_dir
        && dir.join("index.html").is_file()
    {
        return dir.to_path_buf();
    }
    let beside = exe_dir.join("dist");
    if beside.join("index.html").is_file() {
        return beside;
    }
    if let Ok(cwd) = env::current_dir() {
        for candidate in [cwd.join("dist"), cwd.join("gui-tauri").join("dist")] {
            if candidate.join("index.html").is_file() {
                return candidate;
            }
        }
    }
    beside
}

const CHROMIUM_BROWSER_CANDIDATES: &[&str] = &[
    "qaxbrowser-safe",
    "qaxbrowser",
    "chromium-browser",
    "chromium",
    "google-chrome",
    "microsoft-edge",
];

fn spawn_monitored_browser_command(
    program: &str,
    args: &[String],
    state: &Arc<BridgeState>,
    mode_label: &str,
) -> bool {
    let mut child = match Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(spawned) => spawned,
        Err(_) => return false,
    };

    *state
        .launched_browser
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) =
        Some(format!("{program} ({mode_label})"));

    let monitor_state = Arc::clone(state);
    let program_name = program.to_owned();
    let mode_text = mode_label.to_owned();
    thread::spawn(move || {
        let mut stderr_buf = Vec::new();
        if let Some(stderr_pipe) = child.stderr.take() {
            let _ = stderr_pipe
                .take(MAX_BROWSER_STDERR_BYTES as u64)
                .read_to_end(&mut stderr_buf);
        }
        if let Ok(exit_status) = child.wait()
            && !exit_status.success()
        {
            let stderr_text = String::from_utf8_lossy(&stderr_buf).trim().to_owned();
            let status_desc =
                format!("浏览器进程 `{program_name}`（{mode_text}）异常退出：{exit_status}");
            monitor_state.record_session_bug(
                "browser",
                &status_desc,
                &[("浏览器 stderr", &stderr_text)],
            );
        }
    });
    true
}

fn launch_kylin_browser(url: &str, state: &Arc<BridgeState>) {
    // 优先麒麟预装奇安信可信浏览器独立应用窗口模式（无地址栏、原生 UKUI 标题栏、100% 搜狗/fcitx 中文输入）
    let app_args = vec![
        LOCAL_PROXY_BYPASS_ARG.to_owned(),
        "--no-first-run".to_owned(),
        "--no-default-browser-check".to_owned(),
        format!("--app={url}"),
    ];
    for candidate in CHROMIUM_BROWSER_CANDIDATES {
        if spawn_monitored_browser_command(candidate, &app_args, state, "--app 独立窗") {
            return;
        }
    }
    if launch_kylin_browser_standard_window(url, state) {
        return;
    }
    state.record_session_bug(
        "browser",
        "未能启动任何本地浏览器（qaxbrowser-safe / chromium / xdg-open 均不可用）",
        &[],
    );
}

fn launch_kylin_browser_standard_window(url: &str, state: &Arc<BridgeState>) -> bool {
    let normal_args = vec![
        LOCAL_PROXY_BYPASS_ARG.to_owned(),
        "--no-first-run".to_owned(),
        "--no-default-browser-check".to_owned(),
        "--new-window".to_owned(),
        url.to_owned(),
    ];
    for candidate in CHROMIUM_BROWSER_CANDIDATES {
        if spawn_monitored_browser_command(candidate, &normal_args, state, "标准窗口回退") {
            return true;
        }
    }
    #[cfg(target_os = "macos")]
    {
        if Command::new("/usr/bin/open").arg(url).spawn().is_ok() {
            return true;
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if Command::new("xdg-open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
        {
            return true;
        }
    }
    false
}

fn install_kylin_panic_hook(exe_dir: PathBuf) {
    let previous_hook = panic::take_hook();
    panic::set_hook(Box::new(move |info: &PanicHookInfo<'_>| {
        let message = if let Some(str_payload) = info.payload().downcast_ref::<&str>() {
            (*str_payload).to_owned()
        } else if let Some(string_payload) = info.payload().downcast_ref::<String>() {
            string_payload.clone()
        } else {
            "unknown panic payload".to_owned()
        };
        let location_text = info
            .location()
            .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()))
            .unwrap_or_else(|| "<unknown location>".to_owned());
        let backtrace = Backtrace::force_capture();
        let detail =
            format!("panic at {location_text}: {message}\n\nstack backtrace:\n{backtrace}");
        let _ = write_kylin_debug_report(
            &exe_dir,
            true,
            "bridge-panic",
            "zpack-kylin 发生未捕获 Panic",
            &[("Panic 与调用栈", &detail)],
        );
        previous_hook(info);
    }));
}

fn bind_loopback_listener(requested_port: u16) -> std::io::Result<TcpListener> {
    if requested_port != 0 {
        return TcpListener::bind(("127.0.0.1", requested_port));
    }
    for candidate_port in PREFERRED_LOOPBACK_PORTS {
        if let Ok(bound) = TcpListener::bind(("127.0.0.1", candidate_port)) {
            return Ok(bound);
        }
    }
    TcpListener::bind(("127.0.0.1", 0))
}

fn main() {
    let raw_args: Vec<String> = env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    if raw_args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!(
            "zpack-kylin — 银河麒麟 V10 SP1 本地回环桌面桥接服务\n\n用法:\n  zpack-kylin [--port N] [--dist 目录] [--open] [--no-auto-exit] [--page 页面ID] [-- 路径...]"
        );
        return;
    }

    let config = parse_cli_config(&raw_args);
    let exe_dir = env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from("."));
    install_kylin_panic_hook(exe_dir.clone());

    let dist_dir = resolve_dist_dir(config.dist_override.as_deref(), &exe_dir);
    let prefer_disk_dist = config
        .dist_override
        .as_deref()
        .is_some_and(|dir| dir.join("index.html").is_file());
    let embedded_assets = load_embedded_dist_assets();
    let initial_prefs = load_persisted_kylin_prefs(&exe_dir);
    let token = generate_session_token();

    let listener = match bind_loopback_listener(config.port) {
        Ok(bound) => bound,
        Err(err) => {
            let bind_msg = format!("zpack-kylin 无法监听 127.0.0.1:{}: {err}", config.port);
            let _ = write_kylin_debug_report(&exe_dir, false, "bind", &bind_msg, &[]);
            eprintln!("✗ {bind_msg}");
            std::process::exit(1);
        }
    };
    let actual_port = listener
        .local_addr()
        .map(|addr| addr.port())
        .unwrap_or(config.port);
    let url = format!("http://127.0.0.1:{actual_port}/?token={token}");

    let state = Arc::new(BridgeState::new(
        token,
        dist_dir,
        prefer_disk_dist,
        embedded_assets,
        exe_dir,
        config.initial_intent,
        initial_prefs,
    ));

    // 后台并发预热 `zpack --version` 并清理历史僵尸拖放缓存，使浏览器窗口与首屏 `engine_info` 零等待秒开
    {
        let bg_state = Arc::clone(&state);
        thread::spawn(move || {
            let _ = compute_or_get_engine_info(&bg_state);
            sweep_stale_drop_cache_dirs(&bg_state.exe_dir);
        });
    }

    println!("ZPACK_KYLIN_URL={url}");
    let _ = std::io::stdout().flush();

    if config.open_browser {
        launch_kylin_browser(&url, &state);
        let watchdog_state = Arc::clone(&state);
        let fallback_url = url.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(APP_WINDOW_FALLBACK_SECS));
            if watchdog_state.shutdown.load(Ordering::SeqCst) {
                return;
            }
            // 若 `--app=` 模式因信创安全浏览器策略打开空壳未请求 `/`，自动回退标准窗口打开一次
            let mut triggered_fallback = false;
            if watchdog_state.index_serve_count.load(Ordering::SeqCst) == 0 {
                triggered_fallback =
                    launch_kylin_browser_standard_window(&fallback_url, &watchdog_state);
            }

            let remaining_secs = STARTUP_SSE_TIMEOUT_SECS.saturating_sub(APP_WINDOW_FALLBACK_SECS);
            thread::sleep(Duration::from_secs(remaining_secs));
            if watchdog_state.shutdown.load(Ordering::SeqCst)
                || watchdog_state.ever_had_sse_client.load(Ordering::SeqCst)
            {
                return;
            }
            let browser_info = watchdog_state
                .launched_browser
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
                .unwrap_or_else(|| "<未记录>".to_owned());
            let ua_info = watchdog_state
                .last_user_agent
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
                .unwrap_or_else(|| "<未收到任何浏览器请求>".to_owned());
            let requests_joined = watchdog_state
                .boot_request_trace
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .join("\n");
            let index_hits = watchdog_state.index_serve_count.load(Ordering::SeqCst);
            let diag_summary = format!(
                "启动 {STARTUP_SSE_TIMEOUT_SECS} 秒后前端仍未建立 `/api/events` 连接（首页访问次数={index_hits}，标准窗口回退={triggered_fallback}）"
            );
            let meta_block = format!("浏览器进程: {browser_info}\nUser-Agent: {ua_info}");
            watchdog_state.record_session_bug(
                "startup",
                &diag_summary,
                &[
                    ("浏览器与环境信息", &meta_block),
                    ("已收到的 HTTP 请求轨迹", &requests_joined),
                ],
            );
        });
    }

    if config.auto_exit {
        let monitor_state = Arc::clone(&state);
        thread::spawn(move || {
            loop {
                thread::sleep(Duration::from_secs(1));
                if monitor_state.shutdown.load(Ordering::SeqCst) {
                    break;
                }
                if !monitor_state.ever_had_sse_client.load(Ordering::SeqCst) {
                    continue;
                }
                if monitor_state.sse_client_count.load(Ordering::SeqCst) > 0 {
                    continue;
                }
                if monitor_state.active_task_count.load(Ordering::SeqCst) > 0 {
                    continue;
                }
                let expired = monitor_state
                    .last_sse_disconnect
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .is_some_and(|when| {
                        when.elapsed() >= Duration::from_secs(AUTO_EXIT_GRACE_SECS)
                    });
                if expired {
                    monitor_state.shutdown.store(true, Ordering::SeqCst);
                    monitor_state.cleanup_all();
                    std::process::exit(0);
                }
            }
        });
    }

    for stream_result in listener.incoming() {
        if state.shutdown.load(Ordering::SeqCst) {
            break;
        }
        let Ok(stream) = stream_result else {
            continue;
        };
        let conn_state = Arc::clone(&state);
        thread::spawn(move || {
            handle_connection(stream, &conn_state);
        });
    }
    state.cleanup_all();
}

// ── 轻量纯标准库 HTTP/1.1 解析与路由 ──

struct HttpRequestHead {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    content_length: u64,
}

struct HttpRequest {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn read_http_head(reader: &mut BufReader<&TcpStream>) -> Result<HttpRequestHead, String> {
    let mut request_line = String::new();
    let line_bytes = reader
        .read_line(&mut request_line)
        .map_err(|err| format!("读取请求行失败：{err}"))?;
    if line_bytes == 0 {
        return Err("连接已关闭".to_owned());
    }
    let mut parts = request_line
        .trim_end_matches(['\r', '\n'])
        .split_whitespace();
    let method = parts.next().unwrap_or("GET").to_ascii_uppercase();
    let raw_target = parts.next().unwrap_or("/");
    let (raw_path, raw_query) = match raw_target.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (raw_target, None),
    };
    let path = percent_decode(raw_path);
    let query = raw_query.map(parse_query_string).unwrap_or_default();

    let mut headers = HashMap::new();
    loop {
        let mut header_line = String::new();
        let read_len = reader
            .read_line(&mut header_line)
            .map_err(|err| format!("读取请求头失败：{err}"))?;
        if read_len == 0 {
            break;
        }
        let trimmed = header_line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }

    let content_length = headers
        .get("content-length")
        .and_then(|val| val.parse::<u64>().ok())
        .unwrap_or(0);

    Ok(HttpRequestHead {
        method,
        path,
        query,
        headers,
        content_length,
    })
}

fn read_http_body(
    head: HttpRequestHead,
    reader: &mut BufReader<&TcpStream>,
) -> Result<HttpRequest, String> {
    if head.content_length > MAX_REQUEST_BODY_BYTES as u64 {
        return Err("请求体超过 64 MiB 上限".to_owned());
    }
    let len = head.content_length as usize;
    let mut body = vec![0u8; len];
    if len > 0 {
        reader
            .read_exact(&mut body)
            .map_err(|err| format!("读取请求体失败：{err}"))?;
    }
    Ok(HttpRequest {
        method: head.method,
        path: head.path,
        query: head.query,
        headers: head.headers,
        body,
    })
}

fn parse_query_string(raw: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        match pair.split_once('=') {
            Some((key, value)) => {
                map.insert(percent_decode(key), percent_decode(value));
            }
            None => {
                map.insert(percent_decode(pair), String::new());
            }
        }
    }
    map
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'%' && idx + 2 < bytes.len() {
            if let (Some(high), Some(low)) =
                (hex_nibble(bytes[idx + 1]), hex_nibble(bytes[idx + 2]))
            {
                out.push((high << 4) | low);
                idx += 3;
                continue;
            }
        } else if bytes[idx] == b'+' {
            out.push(b' ');
            idx += 1;
            continue;
        }
        out.push(bytes[idx]);
        idx += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn is_head_authorized(
    headers: &HashMap<String, String>,
    query: &HashMap<String, String>,
    expected_token: &str,
) -> bool {
    if let Some(header_token) = headers.get("x-zpack-token")
        && header_token == expected_token
    {
        return true;
    }
    query
        .get("token")
        .is_some_and(|query_token| query_token == expected_token)
}

fn is_authorized(req: &HttpRequest, expected_token: &str) -> bool {
    is_head_authorized(&req.headers, &req.query, expected_token)
}

fn write_http_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    extra_headers: &[(&str, String)],
    body: &[u8],
) {
    let mut head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n",
        body.len()
    );
    for (name, value) in extra_headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    if !body.is_empty() {
        let _ = stream.write_all(body);
    }
    let _ = stream.flush();
}

fn write_json_ok(stream: &mut TcpStream, value: &impl Serialize) {
    match serde_json::to_vec(value) {
        Ok(bytes) => write_http_response(
            stream,
            "200 OK",
            "application/json; charset=utf-8",
            &[],
            &bytes,
        ),
        Err(err) => write_json_error(
            stream,
            "500 Internal Server Error",
            &format!("JSON 序列化失败：{err}"),
        ),
    }
}

fn write_json_error(stream: &mut TcpStream, status: &str, message: &str) {
    let body = serde_json::to_vec(&json!({ "error": message })).unwrap_or_default();
    write_http_response(
        stream,
        status,
        "application/json; charset=utf-8",
        &[],
        &body,
    );
}

fn handle_connection(mut stream: TcpStream, state: &Arc<BridgeState>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let req_opt = {
        let mut reader = BufReader::new(&stream);
        let Ok(parsed_head) = read_http_head(&mut reader) else {
            return;
        };
        if parsed_head.path == "/api/drop/stage" {
            let _ = stream.set_read_timeout(None);
            state.record_http_trace(
                &parsed_head.method,
                &parsed_head.path,
                parsed_head.headers.get("user-agent").map(String::as_str),
            );
            let outcome =
                if !is_head_authorized(&parsed_head.headers, &parsed_head.query, &state.token) {
                    Err(("403 Forbidden", "会话令牌无效".to_owned()))
                } else {
                    stream_drop_stage_to_disk(&parsed_head, &mut reader, state)
                        .map_err(|msg| ("400 Bad Request", msg))
                };
            drop(reader);
            match outcome {
                Ok(staged_top_path) => {
                    write_json_ok(&mut stream, &json!({ "topPath": staged_top_path }));
                }
                Err((status, err_msg)) => {
                    write_json_error(&mut stream, status, &err_msg);
                }
            }
            return;
        }
        read_http_body(parsed_head, &mut reader).ok()
    };
    let Some(req) = req_opt else {
        return;
    };
    let _ = stream.set_read_timeout(None);
    state.record_http_trace(
        &req.method,
        &req.path,
        req.headers.get("user-agent").map(String::as_str),
    );

    if req.method == "OPTIONS" {
        write_http_response(&mut stream, "204 No Content", "text/plain", &[], &[]);
        return;
    }

    if req.path == "/api/drop/resolve" {
        if !is_authorized(&req, &state.token) {
            write_json_error(&mut stream, "403 Forbidden", "会话令牌无效");
            return;
        }
        handle_drop_resolve(&mut stream, &req);
        return;
    }

    if req.path == "/api/prefs" {
        if !is_authorized(&req, &state.token) {
            write_json_error(&mut stream, "403 Forbidden", "会话令牌无效");
            return;
        }
        handle_kylin_prefs(&mut stream, &req, state);
        return;
    }

    if req.path == "/api/client-error" {
        if !is_authorized(&req, &state.token) {
            write_json_error(&mut stream, "403 Forbidden", "会话令牌无效");
            return;
        }
        handle_client_error(&mut stream, &req, state);
        return;
    }

    if req.path == "/api/events" {
        if !is_authorized(&req, &state.token) {
            write_json_error(&mut stream, "403 Forbidden", "会话令牌无效");
            return;
        }
        handle_sse_stream(stream, Arc::clone(state));
        return;
    }

    if let Some(handle) = req.path.strip_prefix("/api/media/") {
        if !is_authorized(&req, &state.token) {
            write_json_error(&mut stream, "403 Forbidden", "会话令牌无效");
            return;
        }
        handle_media_range(&mut stream, &req, state, handle);
        return;
    }

    if req.path == "/api/dialog/open" || req.path == "/api/dialog/save" {
        if !is_authorized(&req, &state.token) {
            write_json_error(&mut stream, "403 Forbidden", "会话令牌无效");
            return;
        }
        handle_native_dialog(&mut stream, &req, state);
        return;
    }

    if let Some(command_name) = req.path.strip_prefix("/api/invoke/") {
        if !is_authorized(&req, &state.token) {
            write_json_error(&mut stream, "403 Forbidden", "会话令牌无效");
            return;
        }
        handle_invoke(&mut stream, &req, state, command_name);
        return;
    }

    // 静态前端资源（`/` 必须校验启动令牌并注入 `window.__ZPACK_KYLIN_TOKEN__`）
    if req.path == "/" || req.path == "/index.html" {
        if !is_authorized(&req, &state.token) {
            write_http_response(
                &mut stream,
                "403 Forbidden",
                "text/plain; charset=utf-8",
                &[],
                "请通过 zpack 桌面图标或 start-zpack.sh 启动应用".as_bytes(),
            );
            return;
        }
        serve_index_html(&mut stream, state);
        return;
    }

    serve_static_asset(&mut stream, state, &req.path);
}

fn load_dist_asset(state: &BridgeState, web_path: &str) -> Option<Vec<u8>> {
    // 1. 若命令行显式传了 `--dist <有效目录>`，优先读取磁盘目录（方便开发期热替）
    if !state.prefer_disk_dist
        && let Some(embedded) = state.embedded_assets.get(web_path)
    {
        return Some((*embedded).to_vec());
    }
    // 2. 磁盘目录读取（带路径穿越防护）
    if let Ok(root_canon) = state.dist_dir.canonicalize() {
        let mut candidate = root_canon.clone();
        for segment in web_path.split('/') {
            if segment.is_empty() || segment == "." || segment == ".." {
                continue;
            }
            candidate.push(segment);
        }
        if let Ok(canon) = candidate.canonicalize()
            && canon.starts_with(&root_canon)
            && canon.is_file()
            && let Ok(bytes) = fs::read(&canon)
        {
            return Some(bytes);
        }
    }
    // 3. 若显式目录缺某文件，仍兜底查内嵌资源
    state
        .embedded_assets
        .get(web_path)
        .map(|embedded| (*embedded).to_vec())
}

fn handle_client_error(stream: &mut TcpStream, req: &HttpRequest, state: &BridgeState) {
    let parsed: ClientErrorPayload =
        serde_json::from_slice(&req.body).unwrap_or(ClientErrorPayload {
            kind: "client-raw".to_owned(),
            message: String::from_utf8_lossy(&req.body).into_owned(),
            detail: String::new(),
            url: String::new(),
            user_agent: String::new(),
        });
    let ua_header = req.headers.get("user-agent").cloned().unwrap_or_default();
    let effective_ua = if !parsed.user_agent.trim().is_empty() {
        parsed.user_agent.trim().to_owned()
    } else {
        ua_header
    };
    let redacted_url = redact_token_in_text(&parsed.url, &state.token);
    let redacted_msg = redact_token_in_text(&parsed.message, &state.token);
    let redacted_detail = redact_token_in_text(&parsed.detail, &state.token);
    let kind_label = if parsed.kind.trim().is_empty() {
        "frontend-error"
    } else {
        parsed.kind.trim()
    };
    let summary = format!("前端异常 [{kind_label}]: {redacted_msg}");
    let env_section = format!("URL: {redacted_url}\nUser-Agent: {effective_ua}");
    state.record_session_bug(
        "ui",
        &summary,
        &[
            ("浏览器环境", &env_section),
            ("异常详情与堆栈", &redacted_detail),
        ],
    );
    write_json_ok(stream, &json!({ "recorded": true }));
}

/// 生成纯 ES5 首屏偏好预注入、异常兜底与白屏自检脚本：
/// - 首帧绘制前同步将磁盘持久化的 `zpack.pref.*`（缩放档位、深浅主题等）写回 `localStorage` 并预置 `zoom`；
/// - 拦截 `Storage.prototype.setItem / removeItem` 将后续 `zpack.pref.*` 变更实时落盘到 `preferences.json`；
/// - 捕获模块语法错误、静态资源加载失败、未处理 Promise 异常并回传 `Debug/`。
fn build_kylin_boot_guard_script(token: &str, prefs: &HashMap<String, String>) -> String {
    let token_json = serde_json::to_string(token).unwrap_or_else(|_| "\"\"".to_owned());
    let prefs_json = serde_json::to_string(prefs)
        .unwrap_or_else(|_| "{}".to_owned())
        .replace("</", "<\\/");
    format!(
        concat!(
            "<script>(function(){{",
            "window.__ZPACK_KYLIN_TOKEN__={token_json};",
            "if(!window.globalThis){{window.globalThis=window;}}",
            "function postPrefs(mapObj){{",
            "try{{",
            "var px=new XMLHttpRequest();",
            "px.open('POST','/api/prefs?token='+encodeURIComponent(window.__ZPACK_KYLIN_TOKEN__),true);",
            "px.setRequestHeader('Content-Type','application/json');",
            "px.setRequestHeader('X-Zpack-Token',window.__ZPACK_KYLIN_TOKEN__);",
            "px.send(JSON.stringify({{entries:mapObj}}));",
            "}}catch(_ignore){{}}",
            "}}",
            "try{{",
            "var initPrefs={prefs_json};",
            "var ls=window.localStorage;",
            "if(ls&&window.Storage&&window.Storage.prototype){{",
            "var origSet=window.Storage.prototype.setItem;",
            "var origRem=window.Storage.prototype.removeItem;",
            "for(var pk in initPrefs){{",
            "if(Object.prototype.hasOwnProperty.call(initPrefs,pk)){{",
            "origSet.call(ls,pk,String(initPrefs[pk]));",
            "}}",
            "}}",
            "var backfill={{}},hasBackfill=false;",
            "for(var li=0;li<ls.length;li+=1){{",
            "var lk=ls.key(li);",
            "if(lk&&lk.indexOf('zpack.pref.')===0&&!Object.prototype.hasOwnProperty.call(initPrefs,lk)){{",
            "var lv=ls.getItem(lk);",
            "if(lv!==null){{backfill[lk]=lv;hasBackfill=true;}}",
            "}}",
            "}}",
            "if(hasBackfill){{postPrefs(backfill);}}",
            "var rawScale=ls.getItem('zpack.pref.scale');",
            "var scaleMap={{'\"100\"':'1','\"115\"':'1.15','\"125\"':'1.25','\"140\"':'1.4'}};",
            "if(rawScale&&scaleMap[rawScale]){{document.documentElement.style.zoom=scaleMap[rawScale];}}",
            "window.Storage.prototype.setItem=function(k,v){{",
            "origSet.call(this,k,v);",
            "if(this===ls&&typeof k==='string'&&k.indexOf('zpack.pref.')===0){{",
            "var patch={{}};patch[k]=String(v);postPrefs(patch);",
            "}}",
            "}};",
            "window.Storage.prototype.removeItem=function(k){{",
            "origRem.call(this,k);",
            "if(this===ls&&typeof k==='string'&&k.indexOf('zpack.pref.')===0){{",
            "var patch={{}};patch[k]=null;postPrefs(patch);",
            "}}",
            "}};",
            "}}",
            "}}catch(_prefErr){{}}",
            "var sentCount=0,captured=[];",
            "function postErr(kind,msg,detail){{",
            "captured.push('['+kind+'] '+msg+(detail?'\\n'+detail:''));",
            "if(sentCount>=8){{return;}}sentCount+=1;",
            "try{{",
            "var xhr=new XMLHttpRequest();",
            "xhr.open('POST','/api/client-error?token='+encodeURIComponent(window.__ZPACK_KYLIN_TOKEN__),true);",
            "xhr.setRequestHeader('Content-Type','application/json');",
            "xhr.setRequestHeader('X-Zpack-Token',window.__ZPACK_KYLIN_TOKEN__);",
            "xhr.send(JSON.stringify({{kind:String(kind||'error'),message:String(msg||''),detail:String(detail||''),url:String(location.href||''),userAgent:String(navigator.userAgent||'')}}));",
            "}}catch(_ignore){{}}",
            "}}",
            "window.addEventListener('error',function(ev){{",
            "var target=ev&&(ev.target||ev.srcElement);",
            "if(target&&target!==window&&(target.src||target.href)){{",
            "postErr('resource-load-error','静态资源加载失败: '+(target.src||target.href),target.tagName||'');",
            "return;",
            "}}",
            "var msg=(ev&&ev.message)||'未捕获脚本错误';",
            "var loc=(ev&&ev.filename)?(ev.filename+':'+(ev.lineno||0)+':'+(ev.colno||0)):'';",
            "var stack=(ev&&ev.error&&ev.error.stack)?String(ev.error.stack):loc;",
            "postErr('window-onerror',msg,stack);",
            "}},true);",
            "window.addEventListener('unhandledrejection',function(ev){{",
            "var reason=ev?ev.reason:null;",
            "var msg=reason?(reason.message||String(reason)):'Promise 未捕获拒绝';",
            "var stack=(reason&&reason.stack)?String(reason.stack):'';",
            "postErr('unhandled-rejection',msg,stack);",
            "}});",
            "setTimeout(function(){{",
            "var root=document.getElementById('root');",
            "if(!root||root.children.length>0){{return;}}",
            "if(captured.length===0){{postErr('boot-watchdog-timeout','首屏 5 秒内未完成挂载',navigator.userAgent||'');}}",
            "var box=document.createElement('div');",
            "box.style.cssText='padding:32px;font-family:sans-serif;color:#27272a;background:#fafbfc;min-height:100vh;box-sizing:border-box;';",
            "var title=document.createElement('h2');",
            "title.style.cssText='margin:0 0 12px;font-size:17px;';",
            "title.textContent='zpack (Kylin版) 界面初始化遇到兼容性异常';",
            "var tip=document.createElement('p');",
            "tip.style.cssText='margin:0 0 14px;font-size:13px;color:#52525b;line-height:1.6;';",
            "tip.textContent='详细排障报告已自动写入软件安装目录下的 Debug 文件夹（bug-*.md），请将该文件复制反馈以完成适配。';",
            "var pre=document.createElement('pre');",
            "pre.style.cssText='padding:14px;background:#fff;border:1px solid #e4e4e7;border-radius:8px;font-size:12px;white-space:pre-wrap;word-break:break-all;max-height:320px;overflow:auto;';",
            "pre.textContent='User-Agent: '+(navigator.userAgent||'')+'\\n\\n'+(captured.join('\\n\\n')||'前端模块未能执行');",
            "var btn=document.createElement('button');",
            "btn.type='button';",
            "btn.textContent='重新加载';",
            "btn.style.cssText='margin-top:14px;padding:7px 16px;border:0;border-radius:6px;background:#376db5;color:#fff;font-size:13px;cursor:pointer;';",
            "btn.onclick=function(){{location.reload();}};",
            "box.appendChild(title);box.appendChild(tip);box.appendChild(pre);box.appendChild(btn);",
            "root.appendChild(box);",
            "}},5000);",
            "}})();</script>"
        ),
        token_json = token_json,
        prefs_json = prefs_json
    )
}

fn serve_index_html(stream: &mut TcpStream, state: &BridgeState) {
    state.index_serve_count.fetch_add(1, Ordering::SeqCst);
    let Some(raw_bytes) = load_dist_asset(state, "index.html") else {
        let missing_msg = format!(
            "未找到前端构建产物（内嵌资源未启用且磁盘目录 {} 不存在 index.html）",
            state.dist_dir.display()
        );
        state.record_session_bug("missing-dist", &missing_msg, &[]);
        write_http_response(
            stream,
            "404 Not Found",
            "text/plain; charset=utf-8",
            &[],
            missing_msg.as_bytes(),
        );
        return;
    };
    let html = String::from_utf8_lossy(&raw_bytes);
    let prefs_snapshot = state
        .persisted_prefs
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let inject = build_kylin_boot_guard_script(&state.token, &prefs_snapshot);
    let patched = if let Some(pos) = html.find("<head>") {
        let mut out = String::with_capacity(html.len() + inject.len());
        out.push_str(&html[..pos + "<head>".len()]);
        out.push_str(&inject);
        out.push_str(&html[pos + "<head>".len()..]);
        out
    } else {
        format!("{inject}{html}")
    };
    write_http_response(
        stream,
        "200 OK",
        "text/html; charset=utf-8",
        &[],
        patched.as_bytes(),
    );
}

fn serve_static_asset(stream: &mut TcpStream, state: &BridgeState, req_path: &str) {
    let trimmed = req_path.trim_start_matches('/');
    if trimmed.is_empty() || trimmed.contains("..") {
        write_http_response(stream, "404 Not Found", "text/plain", &[], b"Not Found");
        return;
    }
    let Some(bytes) = load_dist_asset(state, trimmed) else {
        write_http_response(stream, "404 Not Found", "text/plain", &[], b"Not Found");
        return;
    };
    let mime = static_mime_type(Path::new(trimmed));
    write_http_response(stream, "200 OK", mime, &[], &bytes);
}

fn static_mime_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("wasm") => "application/wasm",
        _ => "application/octet-stream",
    }
}

fn handle_sse_stream(mut stream: TcpStream, state: Arc<BridgeState>) {
    let header = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: keep-alive\r\n\r\n: connected\n\n";
    if stream.write_all(header.as_bytes()).is_err() || stream.flush().is_err() {
        return;
    }

    let (sender, receiver) = mpsc::channel::<SseMessage>();
    {
        let mut subscribers = state
            .sse_subscribers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        subscribers.push(sender);
    }
    state.ever_had_sse_client.store(true, Ordering::SeqCst);
    state.sse_client_count.fetch_add(1, Ordering::SeqCst);

    loop {
        match receiver.recv_timeout(Duration::from_secs(SSE_KEEPALIVE_SECS)) {
            Ok(msg) => {
                let frame = format!("event: {}\ndata: {}\n\n", msg.event_name, msg.data_json);
                if stream.write_all(frame.as_bytes()).is_err() || stream.flush().is_err() {
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if stream.write_all(b": ping\n\n").is_err() || stream.flush().is_err() {
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    let remaining = state
        .sse_client_count
        .fetch_sub(1, Ordering::SeqCst)
        .saturating_sub(1);
    if remaining == 0 {
        *state
            .last_sse_disconnect
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Instant::now());
    }
}

// ── 音视频 HTTP 206 Range 流式预览 ──

fn handle_media_range(
    stream: &mut TcpStream,
    req: &HttpRequest,
    state: &BridgeState,
    handle: &str,
) {
    let target_path = {
        let table = state
            .media_streams
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        table.get(handle).map(|(_, path)| path.clone())
    };
    let Some(target_path) = target_path else {
        write_http_response(
            stream,
            "404 Not Found",
            "text/plain",
            &[],
            b"Media handle not found",
        );
        return;
    };
    let Ok(meta) = fs::metadata(&target_path) else {
        write_http_response(
            stream,
            "404 Not Found",
            "text/plain",
            &[],
            b"Media file missing",
        );
        return;
    };
    let file_size = meta.len();
    let content_type = media_mime_type(&target_path);

    if let Some(range_header) = req.headers.get("range") {
        let Some((start, end_inclusive)) = parse_http_byte_range(range_header, file_size) else {
            write_http_response(
                stream,
                "416 Range Not Satisfiable",
                "text/plain",
                &[("Content-Range", format!("bytes */{file_size}"))],
                &[],
            );
            return;
        };
        let requested_len = (end_inclusive.saturating_sub(start) + 1) as usize;
        match read_file_range(&target_path, start, requested_len) {
            Ok(bytes) => {
                let actual_end = start + (bytes.len() as u64).saturating_sub(1);
                write_http_response(
                    stream,
                    "206 Partial Content",
                    content_type,
                    &[
                        ("Accept-Ranges", "bytes".to_owned()),
                        (
                            "Content-Range",
                            format!("bytes {start}-{actual_end}/{file_size}"),
                        ),
                    ],
                    &bytes,
                );
            }
            Err(_) => {
                write_http_response(stream, "500 Internal Server Error", "text/plain", &[], &[])
            }
        }
        return;
    }

    if file_size <= MEDIA_MAX_UNRANGED_BYTES {
        match read_file_range(&target_path, 0, file_size as usize) {
            Ok(bytes) => write_http_response(
                stream,
                "200 OK",
                content_type,
                &[("Accept-Ranges", "bytes".to_owned())],
                &bytes,
            ),
            Err(_) => {
                write_http_response(stream, "500 Internal Server Error", "text/plain", &[], &[])
            }
        }
    } else {
        let chunk_len = MEDIA_OPEN_CHUNK_BYTES.min(file_size as usize);
        match read_file_range(&target_path, 0, chunk_len) {
            Ok(bytes) => {
                let actual_end = (bytes.len() as u64).saturating_sub(1);
                write_http_response(
                    stream,
                    "206 Partial Content",
                    content_type,
                    &[
                        ("Accept-Ranges", "bytes".to_owned()),
                        ("Content-Range", format!("bytes 0-{actual_end}/{file_size}")),
                    ],
                    &bytes,
                );
            }
            Err(_) => {
                write_http_response(stream, "500 Internal Server Error", "text/plain", &[], &[])
            }
        }
    }
}

fn parse_http_byte_range(header: &str, file_size: u64) -> Option<(u64, u64)> {
    if file_size == 0 {
        return None;
    }
    let spec = header
        .trim()
        .strip_prefix("bytes=")?
        .split(',')
        .next()?
        .trim();
    let (start_str, end_str) = spec.split_once('-')?;
    if start_str.is_empty() {
        let suffix: u64 = end_str.trim().parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let clamped = suffix
            .min(file_size)
            .min(MEDIA_MAX_EXPLICIT_RANGE_BYTES as u64);
        return Some((file_size.saturating_sub(clamped), file_size - 1));
    }
    let start: u64 = start_str.trim().parse().ok()?;
    if start >= file_size {
        return None;
    }
    let end_inclusive = if end_str.trim().is_empty() {
        let max_end = start.saturating_add(MEDIA_OPEN_CHUNK_BYTES as u64 - 1);
        max_end.min(file_size - 1)
    } else {
        let parsed_end: u64 = end_str.trim().parse().ok()?;
        if parsed_end < start {
            return None;
        }
        let max_end = start.saturating_add(MEDIA_MAX_EXPLICIT_RANGE_BYTES as u64 - 1);
        parsed_end.min(max_end).min(file_size - 1)
    };
    Some((start, end_inclusive))
}

fn read_file_range(path: &Path, offset: u64, length: usize) -> Result<Vec<u8>, String> {
    let mut file = File::open(path).map_err(|err| format!("打开文件失败：{err}"))?;
    file.seek(SeekFrom::Start(offset))
        .map_err(|err| format!("定位文件失败：{err}"))?;
    let mut buf = vec![0u8; length];
    let mut total_read = 0;
    while total_read < length {
        let n = file
            .read(&mut buf[total_read..])
            .map_err(|err| format!("读取文件失败：{err}"))?;
        if n == 0 {
            break;
        }
        total_read += n;
    }
    buf.truncate(total_read);
    Ok(buf)
}

fn media_mime_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("mp4" | "m4v") => "video/mp4",
        Some("mov") => "video/quicktime",
        Some("webm") => "video/webm",
        Some("mkv") => "video/x-matroska",
        Some("avi") => "video/x-msvideo",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("flac") => "audio/flac",
        Some("ogg" | "opus") => "audio/ogg",
        Some("m4a" | "aac") => "audio/mp4",
        _ => "application/octet-stream",
    }
}

// ── 原生 PyQt5 / Zenity 文件对话框 ──

fn handle_native_dialog(stream: &mut TcpStream, req: &HttpRequest, state: &BridgeState) {
    let mode = if req.path.ends_with("/save") {
        "save"
    } else {
        "open"
    };
    let helper = resolve_dialog_helper(&state.exe_dir);
    let Some(script_path) = helper else {
        let msg = "未找到 kylin_dialog.py 原生文件对话框脚本";
        state.record_session_bug("dialog", msg, &[]);
        write_json_error(stream, "500 Internal Server Error", msg);
        return;
    };

    let mut child = match Command::new("python3")
        .arg(&script_path)
        .arg(mode)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(proc_child) => proc_child,
        Err(err) => {
            let msg = format!("启动原生文件框失败：{err}");
            state.record_session_bug("dialog", &msg, &[]);
            write_json_error(stream, "500 Internal Server Error", &msg);
            return;
        }
    };

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(&req.body);
    }
    let output = match child.wait_with_output() {
        Ok(out) => out,
        Err(err) => {
            let msg = format!("等待文件框返回失败：{err}");
            state.record_session_bug("dialog", &msg, &[]);
            write_json_error(stream, "500 Internal Server Error", &msg);
            return;
        }
    };
    if !output.status.success() {
        let stderr_text = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let err_msg = if stderr_text.is_empty() {
            "文件框进程异常退出"
        } else {
            &stderr_text
        };
        state.record_session_bug(
            "dialog",
            "kylin_dialog.py 返回非零退出码",
            &[("stderr", err_msg)],
        );
        write_json_error(stream, "500 Internal Server Error", err_msg);
        return;
    }
    let normalized_body = normalize_dialog_response_json(&output.stdout);
    write_http_response(
        stream,
        "200 OK",
        "application/json; charset=utf-8",
        &[],
        &normalized_body,
    );
}

/// 将文件对话框返回的 `smb://` / `cifs://` URI 或本地路径统一规范化为宿主可直接读写的路径
fn normalize_dialog_response_json(raw_stdout: &[u8]) -> Vec<u8> {
    let Ok(mut val) = serde_json::from_slice::<Value>(raw_stdout) else {
        return raw_stdout.to_vec();
    };
    if let Some(paths_arr) = val.get_mut("paths").and_then(Value::as_array_mut) {
        let mut cleaned = Vec::with_capacity(paths_arr.len());
        for entry in paths_arr.iter() {
            if let Some(raw_str) = entry.as_str() {
                let mapped = normalize_input_path(raw_str)
                    .unwrap_or_else(|_| trim_trailing_separator(raw_str).to_owned());
                if !mapped.is_empty() {
                    cleaned.push(Value::String(mapped));
                }
            }
        }
        *paths_arr = cleaned;
    } else if let Some(single_str) = val.get("path").and_then(Value::as_str).map(str::to_owned) {
        let mapped = normalize_input_path(&single_str)
            .unwrap_or_else(|_| trim_trailing_separator(&single_str).to_owned());
        if let Some(obj) = val.as_object_mut() {
            obj.insert(
                "path".to_owned(),
                if mapped.is_empty() {
                    Value::Null
                } else {
                    Value::String(mapped)
                },
            );
        }
    }
    serde_json::to_vec(&val).unwrap_or_else(|_| raw_stdout.to_vec())
}

// ── 麒麟浏览器窗口文件与文件夹拖放（URI 直解 + 大文件流式零内存暂存）──

fn resolve_drop_cache_base_dir(exe_dir: &Path) -> PathBuf {
    let beside = exe_dir.join(DROP_CACHE_DIR_NAME);
    if ensure_writable_debug_dir(&beside) {
        return beside;
    }
    env::temp_dir().join(format!("zpack-{DROP_CACHE_DIR_NAME}"))
}

fn cleanup_own_drop_cache_dirs(exe_dir: &Path, pid: u32) {
    let prefix = format!("{pid}-");
    for root in [
        exe_dir.join(DROP_CACHE_DIR_NAME),
        env::temp_dir().join(format!("zpack-{DROP_CACHE_DIR_NAME}")),
    ] {
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(&prefix))
            {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
        let _ = fs::remove_dir(&root);
    }
}

fn cleanup_drop_cache_paths_impl(exe_dir: &Path, raw_paths: &[String]) {
    let allowed_roots: Vec<PathBuf> = [
        exe_dir.join(DROP_CACHE_DIR_NAME),
        env::temp_dir().join(format!("zpack-{DROP_CACHE_DIR_NAME}")),
    ]
    .into_iter()
    .filter_map(|root| root.canonicalize().ok().or(Some(root)))
    .collect();

    for raw in raw_paths {
        if !is_transient_drop_cache_path(raw) {
            continue;
        }
        let target = PathBuf::from(raw);
        let check_target = target.canonicalize().unwrap_or_else(|_| target.clone());
        if !allowed_roots
            .iter()
            .any(|root| check_target.starts_with(root) && check_target != *root)
        {
            continue;
        }
        if check_target.is_dir() {
            let _ = fs::remove_dir_all(&check_target);
        } else {
            let _ = fs::remove_file(&check_target);
        }
        if let Some(batch_parent) = check_target.parent()
            && allowed_roots
                .iter()
                .any(|root| batch_parent.starts_with(root) && batch_parent != *root)
        {
            let _ = fs::remove_dir(batch_parent);
        }
    }
}

fn is_allowed_pref_key(key: &str) -> bool {
    (key.starts_with("zpack.pref.") || key == "zpack.tauri.settings.v1") && key.len() <= 96
}

fn resolve_kylin_prefs_path(exe_dir: &Path) -> Option<PathBuf> {
    if !is_inside_macos_app_bundle(exe_dir) && ensure_writable_debug_dir(exe_dir) {
        return Some(exe_dir.join(PREFS_FILE_NAME));
    }
    let config_dir = if let Some(xdg) = env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        PathBuf::from(xdg).join("zpack")
    } else {
        let home = env::var_os("HOME")?;
        PathBuf::from(home).join(".config").join("zpack")
    };
    ensure_writable_debug_dir(&config_dir).then(|| config_dir.join(PREFS_FILE_NAME))
}

fn load_persisted_kylin_prefs(exe_dir: &Path) -> HashMap<String, String> {
    let Some(prefs_path) = resolve_kylin_prefs_path(exe_dir) else {
        return HashMap::new();
    };
    let Ok(raw_text) = fs::read_to_string(prefs_path) else {
        return HashMap::new();
    };
    let Ok(parsed) = serde_json::from_str::<HashMap<String, String>>(&raw_text) else {
        return HashMap::new();
    };
    parsed
        .into_iter()
        .filter(|(k, v)| is_allowed_pref_key(k) && v.len() <= MAX_PREF_VALUE_BYTES)
        .take(MAX_PREFS_ENTRIES)
        .collect()
}

fn save_persisted_kylin_prefs(exe_dir: &Path, prefs: &HashMap<String, String>) {
    let Some(prefs_path) = resolve_kylin_prefs_path(exe_dir) else {
        return;
    };
    if let Ok(bytes) = serde_json::to_vec_pretty(prefs) {
        let _ = atomic_write_bytes(&prefs_path, &bytes);
    }
}

fn handle_kylin_prefs(stream: &mut TcpStream, req: &HttpRequest, state: &BridgeState) {
    if req.method == "GET" {
        let snapshot = state
            .persisted_prefs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        write_json_ok(stream, &json!({ "entries": snapshot }));
        return;
    }

    let parsed: Value = match serde_json::from_slice(&req.body) {
        Ok(val) => val,
        Err(err) => {
            write_json_error(stream, "400 Bad Request", &format!("偏好 JSON 无效：{err}"));
            return;
        }
    };
    let Some(entries_obj) = parsed.get("entries").and_then(Value::as_object) else {
        write_json_error(stream, "400 Bad Request", "缺少 entries 字段");
        return;
    };

    let snapshot = {
        let mut prefs = state
            .persisted_prefs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for (key, val) in entries_obj {
            if !is_allowed_pref_key(key) {
                continue;
            }
            if val.is_null() {
                prefs.remove(key);
            } else if let Some(text) = val.as_str()
                && text.len() <= MAX_PREF_VALUE_BYTES
                && (prefs.contains_key(key) || prefs.len() < MAX_PREFS_ENTRIES)
            {
                prefs.insert(key.clone(), text.to_owned());
            }
        }
        prefs.clone()
    };
    save_persisted_kylin_prefs(&state.exe_dir, &snapshot);
    write_json_ok(stream, &json!({ "saved": true }));
}

fn compute_or_get_engine_info(state: &BridgeState) -> EngineInfo {
    if let Some(cached) = state
        .cached_engine_info
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
        && cached.version.is_some()
    {
        return cached;
    }

    let located = state.tasks.engine_path();
    let path_text = located
        .as_ref()
        .map(|item| item.to_string_lossy().into_owned());
    let (version, error) = match located {
        Some(_) => {
            let probe_id = state.alloc_id("version-");
            match state.tasks.run(&probe_id, &[VERSION_FLAG.to_owned()], None) {
                Ok(reply) if reply.exit_code == 0 => {
                    let text = reply
                        .stdout
                        .as_deref()
                        .or(reply.data.as_deref())
                        .unwrap_or("")
                        .trim()
                        .to_owned();
                    (Some(text), None)
                }
                Ok(reply) => (
                    None,
                    Some(
                        reply
                            .error_info
                            .unwrap_or_else(|| "无法查询引擎版本".to_owned()),
                    ),
                ),
                Err(err) => (None, Some(err)),
            }
        }
        None => (None, Some("未找到 zpack 引擎二进制".to_owned())),
    };
    let info = EngineInfo {
        path: path_text,
        version,
        error,
        os: env::consts::OS.to_owned(),
        arch: env::consts::ARCH.to_owned(),
    };
    if info.version.is_some() {
        *state
            .cached_engine_info
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(info.clone());
    }
    info
}

fn sweep_stale_drop_cache_dirs(exe_dir: &Path) {
    let current_pid = std::process::id();
    for root in [
        exe_dir.join(DROP_CACHE_DIR_NAME),
        env::temp_dir().join(format!("zpack-{DROP_CACHE_DIR_NAME}")),
    ] {
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let Some((pid_str, _)) = name.split_once('-') else {
                continue;
            };
            let Ok(owner_pid) = pid_str.parse::<u32>() else {
                continue;
            };
            if owner_pid != current_pid && !is_pid_alive(owner_pid) {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
        let _ = fs::remove_dir(&root);
    }
}

fn is_pid_alive(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        Path::new("/proc").join(pid.to_string()).exists()
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        // SAFETY: `kill(pid, 0)` 只探测进程是否存在，不发送实际信号
        unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

fn handle_drop_resolve(stream: &mut TcpStream, req: &HttpRequest) {
    let parsed: Value = serde_json::from_slice(&req.body).unwrap_or_else(|_| json!({}));
    let candidates = str_vec_arg(&parsed, "candidates");
    let mut resolved_paths: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for raw in candidates {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(mapped) = normalize_input_path(trimmed) else {
            continue;
        };
        if !mapped.is_empty() && Path::new(&mapped).exists() && seen.insert(mapped.clone()) {
            resolved_paths.push(mapped);
        }
    }
    write_json_ok(stream, &json!({ "paths": resolved_paths }));
}

fn stream_drop_stage_to_disk(
    head: &HttpRequestHead,
    reader: &mut BufReader<&TcpStream>,
    state: &BridgeState,
) -> Result<String, String> {
    if head.content_length > MAX_DROP_STREAM_BYTES {
        return Err("拖放单文件超过 16 GiB 上限".to_owned());
    }
    let raw_batch = head
        .headers
        .get("x-zpack-drop-batch")
        .map(String::as_str)
        .unwrap_or("default");
    let safe_batch: String = raw_batch
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '_' || *ch == '-')
        .take(36)
        .collect();
    if safe_batch.is_empty() {
        return Err("缺少有效的拖放批次标识".to_owned());
    }

    let encoded_rel = head
        .headers
        .get("x-zpack-drop-relpath")
        .ok_or_else(|| "缺少 X-Zpack-Drop-Relpath 请求头".to_owned())?;
    let decoded_rel = percent_decode_raw(encoded_rel);
    let mut clean_segments: Vec<String> = Vec::new();
    for seg in decoded_rel.split(['/', '\\']) {
        let trimmed = seg.trim();
        if trimmed.is_empty() || trimmed == "." {
            continue;
        }
        if trimmed == ".." || trimmed.contains('\0') {
            return Err("非法的拖放相对路径".to_owned());
        }
        clean_segments.push(trimmed.to_owned());
    }
    if clean_segments.is_empty() {
        return Err("拖放相对路径为空".to_owned());
    }

    let cache_base = resolve_drop_cache_base_dir(&state.exe_dir);
    let batch_dir = cache_base.join(format!("{}-{safe_batch}", std::process::id()));
    let top_entry_path = batch_dir.join(&clean_segments[0]);

    let mut target_path = batch_dir;
    for seg in &clean_segments {
        target_path.push(seg);
    }

    let is_dir_only = head
        .headers
        .get("x-zpack-drop-dir")
        .is_some_and(|val| val == "1" || val.eq_ignore_ascii_case("true"));

    if is_dir_only {
        fs::create_dir_all(&target_path).map_err(|err| format!("创建拖放目录失败：{err}"))?;
        if head.content_length > 0 {
            let _ = std::io::copy(&mut reader.take(head.content_length), &mut std::io::sink());
        }
        return Ok(top_entry_path.to_string_lossy().into_owned());
    }

    if let Some(parent) = target_path.parent() {
        fs::create_dir_all(parent).map_err(|err| format!("创建拖放父目录失败：{err}"))?;
    }

    let mut out_file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&target_path)
        .map_err(|err| format!("创建拖放暂存文件失败：{err}"))?;

    let mut remaining = head.content_length;
    let mut chunk = vec![0u8; DROP_STREAM_CHUNK_BYTES];
    while remaining > 0 {
        let to_read = (remaining as usize).min(chunk.len());
        let read_n = reader
            .read(&mut chunk[..to_read])
            .map_err(|err| format!("读取拖放文件流失败：{err}"))?;
        if read_n == 0 {
            let _ = fs::remove_file(&target_path);
            return Err("拖放上传流提前中断".to_owned());
        }
        out_file
            .write_all(&chunk[..read_n])
            .map_err(|err| format!("写入拖放暂存文件失败：{err}"))?;
        remaining -= read_n as u64;
    }
    out_file
        .flush()
        .map_err(|err| format!("刷新拖放暂存文件失败：{err}"))?;

    Ok(top_entry_path.to_string_lossy().into_owned())
}

/// 纯标准百分号解码（不将 `+` 替换为空格，确保文件名中的 `+` 号如 `DVD+RW.txt` 原样保留）
fn percent_decode_raw(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'%'
            && idx + 2 < bytes.len()
            && let (Some(high), Some(low)) =
                (hex_nibble(bytes[idx + 1]), hex_nibble(bytes[idx + 2]))
        {
            out.push((high << 4) | low);
            idx += 3;
            continue;
        }
        out.push(bytes[idx]);
        idx += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn resolve_dialog_helper(exe_dir: &Path) -> Option<PathBuf> {
    let beside = exe_dir.join("kylin_dialog.py");
    if beside.is_file() {
        return Some(beside);
    }
    if let Ok(cwd) = env::current_dir() {
        let from_repo = cwd.join("gui-kylin").join("kylin_dialog.py");
        if from_repo.is_file() {
            return Some(from_repo);
        }
    }
    None
}

// ── 全部 47 项桌面桥接命令分派（与 gui-tauri/src-tauri/src/lib.rs 协议完全一致）──

fn handle_invoke(
    stream: &mut TcpStream,
    req: &HttpRequest,
    state: &Arc<BridgeState>,
    command_name: &str,
) {
    // 二进制直传通道：GIF RGBA 帧块推送
    if command_name == "push_gif_encode_chunk" {
        let Some(session_id) = req.headers.get("x-gif-session") else {
            write_json_error(stream, "400 Bad Request", "缺少 X-Gif-Session 请求头");
            return;
        };
        let slot = {
            let table = state
                .gif_sessions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            table.get(session_id).cloned()
        };
        let Some(slot) = slot else {
            write_json_error(stream, "404 Not Found", "GIF 编码会话不存在或已结束");
            return;
        };
        let mut guard = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(session) = guard.as_mut() else {
            write_json_error(stream, "404 Not Found", "GIF 编码会话已结束");
            return;
        };
        match session.push_rgba_bytes(&req.body) {
            Ok(frames) => write_json_ok(stream, &frames),
            Err(err) => write_json_error(stream, "500 Internal Server Error", &err),
        }
        return;
    }

    let args: Value = if req.body.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice(&req.body) {
            Ok(parsed) => parsed,
            Err(err) => {
                write_json_error(stream, "400 Bad Request", &format!("请求 JSON 无效：{err}"));
                return;
            }
        }
    };

    // 返回原始二进制字节的两个读取通道
    if command_name == "read_image_preview_bytes" {
        let path_str = args.get("path").and_then(Value::as_str).unwrap_or("");
        match read_image_preview_bytes_impl(path_str) {
            Ok(bytes) => {
                write_http_response(stream, "200 OK", "application/octet-stream", &[], &bytes)
            }
            Err(err) => write_json_error(stream, "500 Internal Server Error", &err),
        }
        return;
    }
    if command_name == "read_pdf_range" {
        let handle = args.get("handle").and_then(Value::as_str).unwrap_or("");
        let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0);
        let length = args.get("length").and_then(Value::as_u64).unwrap_or(0) as usize;
        match read_pdf_range_impl(state, handle, offset, length) {
            Ok(bytes) => {
                write_http_response(stream, "200 OK", "application/octet-stream", &[], &bytes)
            }
            Err(err) => write_json_error(stream, "500 Internal Server Error", &err),
        }
        return;
    }

    match dispatch_json_command(state, command_name, &args) {
        Ok(value) => write_json_ok(stream, &value),
        Err(err) => {
            let summary = format!("桥接命令 `{command_name}` 执行失败：{err}");
            state.record_session_bug("api", &summary, &[]);
            write_json_error(stream, "500 Internal Server Error", &err);
        }
    }
}

fn str_arg<'a>(args: &'a Value, key: &str) -> &'a str {
    args.get(key).and_then(Value::as_str).unwrap_or("")
}

fn opt_str_arg(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn str_vec_arg(args: &Value, key: &str) -> Vec<String> {
    args.get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn bytes_arg(args: &Value, key: &str) -> Vec<u8> {
    args.get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_u64().map(|num| num as u8))
                .collect()
        })
        .unwrap_or_default()
}

fn dispatch_json_command(
    state: &Arc<BridgeState>,
    command_name: &str,
    args: &Value,
) -> Result<Value, String> {
    match command_name {
        "engine_info" => {
            serde_json::to_value(compute_or_get_engine_info(state)).map_err(|err| err.to_string())
        }
        "cleanup_drop_cache_paths" => {
            let paths = str_vec_arg(args, "paths");
            cleanup_drop_cache_paths_impl(&state.exe_dir, &paths);
            Ok(Value::Null)
        }
        "measure_paths" => {
            let paths: Vec<String> = str_vec_arg(args, "paths")
                .into_iter()
                .map(|raw| raw.trim().to_owned())
                .filter(|item| !item.is_empty())
                .collect();
            let deep = args.get("deep").and_then(Value::as_bool).unwrap_or(false);
            let measured: Vec<PathInfo> = paths::measure(&paths, deep);
            serde_json::to_value(measured).map_err(|err| err.to_string())
        }
        "collect_files_from_paths" => {
            let raw_paths = str_vec_arg(args, "paths");
            let recursive = args
                .get("recursive")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let collected = paths::collect_files_from_paths(
                &raw_paths,
                recursive,
                paths::DEFAULT_COLLECT_MAX_FILES,
            );
            serde_json::to_value(collected).map_err(|err| err.to_string())
        }
        "resolve_debug_dir" => {
            let debug_dir = resolve_kylin_debug_dir(&state.exe_dir)
                .ok_or_else(|| "无法定位或创建 Debug 日志目录".to_owned())?;
            Ok(Value::String(debug_dir.to_string_lossy().into_owned()))
        }
        "inspect_file_meta" => {
            let paths = str_vec_arg(args, "paths");
            serde_json::to_value(filemeta::inspect_file_meta(&paths)).map_err(|err| err.to_string())
        }
        "apply_file_meta" => {
            let plan: FileMetaApplyPlan =
                serde_json::from_value(args.get("plan").cloned().unwrap_or(Value::Null))
                    .map_err(|err| format!("解析文件属性计划失败：{err}"))?;
            let report = filemeta::apply_file_meta(&plan)?;
            serde_json::to_value(report).map_err(|err| err.to_string())
        }
        "restore_file_meta" => {
            let snapshots: Vec<FileMetaUndoSnapshot> =
                serde_json::from_value(args.get("snapshots").cloned().unwrap_or(Value::Null))
                    .map_err(|err| format!("解析撤销快照失败：{err}"))?;
            serde_json::to_value(filemeta::restore_file_meta_snapshots(&snapshots))
                .map_err(|err| err.to_string())
        }
        "inspect_storage_location" => {
            let paths = str_vec_arg(args, "paths");
            serde_json::to_value(paths::inspect_storage_location(&paths))
                .map_err(|err| err.to_string())
        }
        "inspect_disc_media" => {
            let device_path = str_arg(args, "devicePath");
            let status = str_arg(args, "status");
            let summary: DiscExistingSummary =
                disc::inspect_disc_existing_content(device_path, status);
            serde_json::to_value(summary).map_err(|err| err.to_string())
        }
        "compute_compress_output" => {
            let inputs = str_vec_arg(args, "inputs");
            let suffix = str_arg(args, "suffix");
            let name_override = str_arg(args, "nameOverride");
            let out_dir_override = str_arg(args, "outDirOverride");
            let result =
                compute_compress_output_impl(&inputs, suffix, name_override, out_dir_override);
            serde_json::to_value(result).map_err(|err| err.to_string())
        }
        "compute_named_output" => {
            let anchor = str_arg(args, "anchorPath");
            let target_name = str_arg(args, "targetName");
            let out_dir_override = str_arg(args, "outDirOverride");
            let result = compute_named_output_impl(anchor, target_name, out_dir_override);
            serde_json::to_value(result).map_err(|err| err.to_string())
        }
        "compute_suffixed_output" => {
            let source = str_arg(args, "sourcePath");
            let suffix = str_arg(args, "suffix");
            let out_dir_override = str_arg(args, "outDirOverride");
            let result = compute_suffixed_output_impl(source, suffix, out_dir_override);
            serde_json::to_value(result).map_err(|err| err.to_string())
        }
        "compute_batch_suffixed_outputs" => {
            let sources = str_vec_arg(args, "sources");
            let suffixes = str_vec_arg(args, "suffixes");
            let out_dir_override = str_arg(args, "outDirOverride");
            let result = compute_batch_suffixed_impl(&sources, &suffixes, out_dir_override);
            serde_json::to_value(result).map_err(|err| err.to_string())
        }
        "compute_dir_output" => {
            let source = str_arg(args, "sourcePath");
            let folder_suffix = str_arg(args, "folderSuffix");
            let out_dir_override = str_arg(args, "outDirOverride");
            let result = compute_dir_output_impl(source, folder_suffix, out_dir_override);
            serde_json::to_value(result).map_err(|err| err.to_string())
        }
        "compute_multi_profile_outputs" => {
            let source = str_arg(args, "sourcePath");
            let suffixes = str_vec_arg(args, "suffixes");
            let out_dir_override = str_arg(args, "outDirOverride");
            let result = compute_multi_profile_impl(source, &suffixes, out_dir_override);
            serde_json::to_value(result).map_err(|err| err.to_string())
        }
        "compute_new_image_output" => {
            let name = str_arg(args, "name");
            let out_dir_override = str_arg(args, "outDirOverride");
            let desktop = desktop_dir();
            let base_dir = choose_output_dir(out_dir_override, &desktop);
            let leaf = sanitize_leaf_name(name, DEFAULT_BLANK_IMAGE_NAME);
            let output = numbered_path(&base_dir.join(leaf), |path| path.exists());
            Ok(Value::String(output.to_string_lossy().into_owned()))
        }
        "compute_keypair_plan" => {
            let name = str_arg(args, "name");
            let out_dir_override = str_arg(args, "outDirOverride");
            let plan = compute_keypair_plan_impl(name, out_dir_override);
            serde_json::to_value(plan).map_err(|err| err.to_string())
        }
        "compute_cipher_output" => {
            let source = str_arg(args, "source");
            let direction = str_arg(args, "direction");
            let out_dir_override = str_arg(args, "outDirOverride");
            let result = compute_cipher_output_impl(source, direction, out_dir_override);
            serde_json::to_value(result).map_err(|err| err.to_string())
        }
        "compute_base64_output" => {
            let source = str_arg(args, "source");
            let direction = str_arg(args, "direction");
            let out_dir_override = str_arg(args, "outDirOverride");
            let result = compute_base64_output_impl(source, direction, out_dir_override);
            serde_json::to_value(result).map_err(|err| err.to_string())
        }
        "count_archive_volumes" => {
            let path = str_arg(args, "path");
            Ok(Value::from(count_volumes_impl(path)))
        }
        "validate_volume_size" => {
            let raw = str_arg(args, "raw");
            Ok(Value::String(validate::validate_byte_size(
                raw,
                validate::VOLUME_MIN_BYTES,
            )))
        }
        "validate_pages_spec" => {
            let raw = str_arg(args, "raw");
            let required = args
                .get("required")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Ok(Value::String(validate::validate_pages_spec(raw, required)))
        }
        "validate_page_dimension" => {
            let raw = str_arg(args, "raw");
            let side = str_arg(args, "side");
            Ok(Value::String(validate::validate_page_dimension(raw, side)))
        }
        "validate_media_field" => {
            let kind = str_arg(args, "kind");
            let value = str_arg(args, "value");
            let extra = opt_str_arg(args, "extra");
            let msg = match kind {
                "media-target" => {
                    validate::visible_issue(&validate::validate_media_target(value), value)
                        .to_owned()
                }
                "bitrate" => validate::validate_bitrate(value),
                "sample-rate" => validate::validate_sample_rate(value),
                "image-target" => {
                    validate::visible_issue(&validate::validate_byte_size(value, 0), value)
                        .to_owned()
                }
                "image-size" => {
                    validate::visible_issue(&validate::validate_image_size(value), value).to_owned()
                }
                "image-color" => validate::validate_image_color(value),
                "image-ppi" => validate::validate_ppi(value),
                "blank-image-name" => {
                    let color = extra.as_deref().unwrap_or("");
                    validate::visible_issue(&validate::validate_blank_image(value, color), value)
                        .to_owned()
                }
                "hex-hash" => {
                    let algorithm = extra.as_deref().unwrap_or("sha256");
                    validate::validate_hex_hash(value, algorithm)
                }
                _ => String::new(),
            };
            Ok(Value::String(msg))
        }
        "resolve_parent_dir" => {
            let raw = str_arg(args, "path");
            let normalized = normalize_input_path(raw)
                .unwrap_or_else(|_| trim_trailing_separator(raw).to_owned());
            Ok(Value::String(parent_dir(&normalized)))
        }
        "resolve_desktop_dir" => Ok(Value::String(desktop_dir().to_string_lossy().into_owned())),
        "run_brief_command" => {
            let cmd_args = str_vec_arg(args, "args");
            let stdin_bytes = opt_str_arg(args, "stdinText").map(String::into_bytes);
            let working_dir = opt_str_arg(args, "workingDir");
            let cwd = resolve_existing_working_dir(working_dir.as_deref());
            let task_id = state.alloc_id("brief-");
            let task = state.tasks.start_with_input(
                &task_id,
                &cmd_args,
                cwd.as_deref(),
                Arc::new(|_| {}),
                stdin_bytes,
            )?;
            let reply = task.wait();
            serde_json::to_value(reply).map_err(|err| err.to_string())
        }
        "start_task" => {
            let request: StartTaskRequest =
                serde_json::from_value(args.get("request").cloned().unwrap_or(Value::Null))
                    .map_err(|err| format!("解析任务请求失败：{err}"))?;
            let task_id = start_task_impl(state, request)?;
            Ok(Value::String(task_id))
        }
        "start_task_pipeline" => {
            let request: StartTaskPipelineRequest =
                serde_json::from_value(args.get("request").cloned().unwrap_or(Value::Null))
                    .map_err(|err| format!("解析流水线任务请求失败：{err}"))?;
            let task_id = start_task_pipeline_impl(state, request)?;
            Ok(Value::String(task_id))
        }
        "cancel_task" => {
            let task_id = str_arg(args, "taskId");
            if let Some(flag) = state
                .pipeline_cancels
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .get(task_id)
                .cloned()
            {
                flag.store(true, Ordering::SeqCst);
            }
            Ok(Value::Bool(state.tasks.cancel(task_id)))
        }
        "open_pdf_stream" => {
            let path_str = str_arg(args, "path");
            let target = PathBuf::from(path_str);
            let meta = fs::metadata(&target).map_err(|err| format!("读取 PDF 文件失败：{err}"))?;
            let handle = state.alloc_id("pdf-");
            let serial = state.next_id.fetch_add(1, Ordering::Relaxed);
            let mut table = state
                .pdf_streams
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if table.len() >= STREAM_HANDLE_CAPACITY
                && let Some(oldest) = table
                    .iter()
                    .min_by_key(|(_, (seq, _))| *seq)
                    .map(|(k, _)| k.clone())
            {
                table.remove(&oldest);
            }
            table.insert(handle.clone(), (serial, target));
            serde_json::to_value(PdfStreamInfo {
                handle,
                size: meta.len(),
            })
            .map_err(|err| err.to_string())
        }
        "close_pdf_stream" => {
            let handle = str_arg(args, "handle");
            state
                .pdf_streams
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(handle);
            Ok(Value::Null)
        }
        "open_media_stream" => {
            let path_str = str_arg(args, "path");
            let target = PathBuf::from(path_str);
            let meta = fs::metadata(&target).map_err(|err| format!("读取媒体文件失败：{err}"))?;
            let handle = state.alloc_id("media-");
            let serial = state.next_id.fetch_add(1, Ordering::Relaxed);
            let mut table = state
                .media_streams
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if table.len() >= STREAM_HANDLE_CAPACITY
                && let Some(oldest) = table
                    .iter()
                    .min_by_key(|(_, (seq, _))| *seq)
                    .map(|(k, _)| k.clone())
            {
                table.remove(&oldest);
            }
            table.insert(handle.clone(), (serial, target));
            serde_json::to_value(MediaStreamInfo {
                handle,
                size: meta.len(),
            })
            .map_err(|err| err.to_string())
        }
        "close_media_stream" => {
            let handle = str_arg(args, "handle");
            state
                .media_streams
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(handle);
            Ok(Value::Null)
        }
        "extract_audio_waveform" => {
            let path_str = str_arg(args, "path");
            let bars = args.get("bars").and_then(Value::as_u64).unwrap_or(160) as usize;
            let envelope = waveform::extract_waveform(Path::new(path_str), bars)?;
            serde_json::to_value(envelope).map_err(|err| err.to_string())
        }
        "list_system_fonts" => {
            serde_json::to_value(fonts::list_system_fonts()).map_err(|err| err.to_string())
        }
        "begin_gif_encode" => {
            let output_path = PathBuf::from(str_arg(args, "outputPath"));
            let width = args.get("width").and_then(Value::as_u64).unwrap_or(0) as u32;
            let height = args.get("height").and_then(Value::as_u64).unwrap_or(0) as u32;
            let fps = args.get("fps").and_then(Value::as_f64).unwrap_or(12.0);
            let max_colors = args.get("maxColors").and_then(Value::as_u64).unwrap_or(256) as u32;
            let transparent_bg = args
                .get("transparentBg")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let session = GifEncodeSession::start(
                &state.tasks,
                width,
                height,
                fps,
                max_colors,
                transparent_bg,
                output_path,
            )?;
            let session_id = state.alloc_id("gifenc-");
            state
                .gif_sessions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(session_id.clone(), Arc::new(Mutex::new(Some(session))));
            Ok(Value::String(session_id))
        }
        "finish_gif_encode" => {
            let session_id = str_arg(args, "sessionId");
            let slot = state
                .gif_sessions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(session_id)
                .ok_or_else(|| "GIF 编码会话不存在".to_owned())?;
            let mut guard = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let session = guard
                .take()
                .ok_or_else(|| "GIF 编码会话已结束".to_owned())?;
            let report: GifEncodeFinishReport = session.finish()?;
            serde_json::to_value(report).map_err(|err| err.to_string())
        }
        "abort_gif_encode" => {
            let session_id = str_arg(args, "sessionId");
            if let Some(slot) = state
                .gif_sessions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(session_id)
                && let Some(session) = slot
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .take()
            {
                session.abort();
            }
            Ok(Value::Null)
        }
        "save_rendered_binary_file" => {
            let output_dir = PathBuf::from(str_arg(args, "outputDir"));
            let file_name_raw = str_arg(args, "fileNameRaw");
            let bytes = bytes_arg(args, "bytes");
            fs::create_dir_all(&output_dir).map_err(|err| format!("创建输出目录失败：{err}"))?;
            let leaf = sanitize_leaf_name(file_name_raw, "output.bin");
            let target = numbered_path(&output_dir.join(leaf), |path| path.exists());
            atomic_write_bytes(&target, &bytes)?;
            Ok(Value::String(target.to_string_lossy().into_owned()))
        }
        "create_transient_bake_target" => {
            let source_path = str_arg(args, "sourcePath");
            let anchor_path = str_arg(args, "anchorPath");
            let base_dir = Path::new(anchor_path)
                .parent()
                .filter(|parent| parent.is_dir())
                .map(Path::to_path_buf)
                .unwrap_or_else(env::temp_dir);
            let serial = state.next_id.fetch_add(1, Ordering::Relaxed);
            let staging_dir = base_dir.join(format!(".zpack-bake-{}-{serial}", std::process::id()));
            fs::create_dir_all(&staging_dir).map_err(|err| format!("创建暂存目录失败：{err}"))?;
            let ext = Path::new(source_path)
                .extension()
                .and_then(|item| item.to_str())
                .filter(|item| !item.is_empty())
                .unwrap_or("mp4");
            let target = staging_dir.join(format!("baked.{ext}"));
            Ok(Value::String(target.to_string_lossy().into_owned()))
        }
        "create_transient_png_beside" => {
            let anchor_path = str_arg(args, "anchorPath");
            let png_bytes = bytes_arg(args, "pngBytes");
            let base_dir = Path::new(anchor_path)
                .parent()
                .filter(|parent| parent.is_dir())
                .map(Path::to_path_buf)
                .unwrap_or_else(env::temp_dir);
            let serial = state.next_id.fetch_add(1, Ordering::Relaxed);
            let target = base_dir.join(format!(".zpack-wm-{serial}.png"));
            atomic_write_bytes(&target, &png_bytes)?;
            Ok(Value::String(target.to_string_lossy().into_owned()))
        }
        "save_clipboard_image_temp" => {
            let image_bytes = bytes_arg(args, "imageBytes");
            let ext = str_arg(args, "ext");
            let safe_ext = if ext.is_empty() { "png" } else { ext };
            let serial = state.next_id.fetch_add(1, Ordering::Relaxed);
            let target = env::temp_dir().join(format!(
                "zpack-clip-{}-{serial}.{safe_ext}",
                std::process::id()
            ));
            atomic_write_bytes(&target, &image_bytes)?;
            let size = image_bytes.len() as u64;
            state
                .clipboard_temp_files
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(target.clone());
            serde_json::to_value(ClipboardImageResult {
                path: target.to_string_lossy().into_owned(),
                size,
                is_temp: true,
            })
            .map_err(|err| err.to_string())
        }
        "cleanup_clipboard_image_temp" => {
            let target = PathBuf::from(str_arg(args, "path"));
            let mut table = state
                .clipboard_temp_files
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(pos) = table.iter().position(|item| item == &target) {
                table.remove(pos);
                let _ = fs::remove_file(target);
            }
            Ok(Value::Null)
        }
        "read_os_clipboard_image_temp" => Ok(Value::Null),
        "pick_screen_color" => Ok(Value::Null),
        "write_text_file" => {
            let target = PathBuf::from(str_arg(args, "path"));
            let content = str_arg(args, "content");
            if let Some(parent) = target.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent).map_err(|err| format!("创建目录失败：{err}"))?;
            }
            atomic_write_bytes(&target, content.as_bytes())?;
            Ok(Value::String(target.to_string_lossy().into_owned()))
        }
        "write_binary_file" => {
            let target = PathBuf::from(str_arg(args, "path"));
            let bytes = bytes_arg(args, "bytes");
            if let Some(parent) = target.parent()
                && !parent.as_os_str().is_empty()
            {
                fs::create_dir_all(parent).map_err(|err| format!("创建目录失败：{err}"))?;
            }
            atomic_write_bytes(&target, &bytes)?;
            Ok(Value::String(target.to_string_lossy().into_owned()))
        }
        "export_qr_sheet_pdf" => {
            let output_pdf = str_arg(args, "outputPdf");
            let cols = args.get("cols").and_then(Value::as_u64).unwrap_or(2);
            let rows = args.get("rows").and_then(Value::as_u64).unwrap_or(3);
            let cut_lines = args
                .get("cutLines")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let fit_page = args
                .get("fitPage")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let pages_val = args
                .get("pngPages")
                .and_then(Value::as_array)
                .ok_or_else(|| "缺少 pngPages 数据".to_owned())?;
            let serial = state.next_id.fetch_add(1, Ordering::Relaxed);
            let scratch =
                env::temp_dir().join(format!("zpack-qrsheet-{}-{serial}", std::process::id()));
            fs::create_dir_all(&scratch).map_err(|err| format!("创建拼版暂存目录失败：{err}"))?;
            let mut png_paths = Vec::with_capacity(pages_val.len());
            for (idx, page_val) in pages_val.iter().enumerate() {
                let page_bytes: Vec<u8> = page_val
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_u64().map(|n| n as u8))
                            .collect()
                    })
                    .unwrap_or_default();
                let page_file = scratch.join(format!("qr_{idx:04}.png"));
                fs::write(&page_file, &page_bytes)
                    .map_err(|err| format!("写入拼版暂存图失败：{err}"))?;
                png_paths.push(page_file.to_string_lossy().into_owned());
            }
            let mut cli_args = vec!["qr".to_owned(), "sheet".to_owned()];
            cli_args.extend(png_paths);
            cli_args.push(output_pdf.to_owned());
            cli_args.push("--cols".to_owned());
            cli_args.push(cols.to_string());
            cli_args.push("--rows".to_owned());
            cli_args.push(rows.to_string());
            if cut_lines {
                cli_args.push("--cut-lines".to_owned());
            }
            if fit_page {
                cli_args.push("--fit-page".to_owned());
            }
            let task_id = state.alloc_id("brief-");
            let reply = state.tasks.run(&task_id, &cli_args, None)?;
            let _ = fs::remove_dir_all(&scratch);
            if reply.exit_code != 0 {
                return Err(reply
                    .error_info
                    .unwrap_or_else(|| "导出二维码 PDF 失败".to_owned()));
            }
            Ok(Value::String(output_pdf.to_owned()))
        }
        "reveal_path" => {
            let target = resolve_reveal_target(str_arg(args, "path"))?;
            reveal_in_file_manager(&target)?;
            Ok(Value::Null)
        }
        "open_folder" => {
            let raw = str_arg(args, "path");
            let normalized = normalize_input_path(raw)
                .unwrap_or_else(|_| trim_trailing_separator(raw).to_owned());
            let candidate = PathBuf::from(&normalized);
            let dir = if candidate.is_dir() {
                candidate
            } else if let Some(parent) = candidate.parent()
                && parent.is_dir()
            {
                parent.to_path_buf()
            } else {
                return Err(format!("目录不存在：{}", candidate.display()));
            };
            open_path_in_os(&dir)?;
            Ok(Value::Null)
        }
        "open_external_url" => {
            let url = str_arg(args, "url").trim();
            let lower = url.to_ascii_lowercase();
            if !(lower.starts_with("https://")
                || lower.starts_with("http://")
                || lower.starts_with("mailto:")
                || lower.starts_with("tel:"))
            {
                return Err("仅允许打开 http / https / mailto / tel 链接".to_owned());
            }
            #[cfg(target_os = "macos")]
            let _ = Command::new("/usr/bin/open").arg(url).spawn();
            #[cfg(all(unix, not(target_os = "macos")))]
            let _ = Command::new("xdg-open").arg(url).spawn();
            Ok(Value::Null)
        }
        "take_pending_launch_intent" => {
            let intent = state
                .pending_launch_intent
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .take();
            serde_json::to_value(intent).map_err(|err| err.to_string())
        }
        _ => Err(format!("Kylin 桥接暂未实现命令：{command_name}")),
    }
}

fn start_task_impl(state: &Arc<BridgeState>, request: StartTaskRequest) -> Result<String, String> {
    let task_id = state.alloc_id("task-");
    let cwd = resolve_existing_working_dir(request.working_dir.as_deref());
    let state_clone = Arc::clone(state);
    let task_id_clone = task_id.clone();
    let partial_archive = request.partial_archive;
    let cleanup_files = request.cleanup_files.unwrap_or_default();
    let is_burn_task = request.args.first().map(String::as_str) == Some("burn");
    let burn_drop_inputs: Vec<String> = if is_burn_task {
        request
            .args
            .iter()
            .skip(1)
            .filter(|arg| is_transient_drop_cache_path(arg))
            .cloned()
            .collect()
    } else {
        Vec::new()
    };
    let engine_pid_slot = Arc::new(Mutex::new(None::<u32>));
    let engine_pid_for_sink = Arc::clone(&engine_pid_slot);

    state.active_task_count.fetch_add(1, Ordering::SeqCst);

    let sink: zpack_gui_engine::engine::Sink = Arc::new(move |event| {
        let payload = match event {
            Event::Log { time, message } => TaskEventPayload {
                task_id: task_id_clone.clone(),
                kind: "log",
                time,
                message: Some(message),
                percent: None,
                detail: None,
                reply: None,
            },
            Event::Progress(progress) => TaskEventPayload {
                task_id: task_id_clone.clone(),
                kind: "progress",
                time: None,
                message: None,
                percent: progress.percent,
                detail: Some(progress.detail),
                reply: None,
            },
            Event::Done(reply) => {
                if (reply.exit_code != 0 || reply.cancelled)
                    && let Some(partial) = partial_archive.as_deref()
                {
                    let pid = *engine_pid_for_sink
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    remove_partial_task_outputs(Path::new(partial), pid);
                }
                if reply.exit_code == 0 && !reply.cancelled && !burn_drop_inputs.is_empty() {
                    cleanup_drop_cache_paths_impl(&state_clone.exe_dir, &burn_drop_inputs);
                }
                for temp_file in &cleanup_files {
                    remove_transient_file(Path::new(temp_file));
                }
                state_clone.active_task_count.fetch_sub(1, Ordering::SeqCst);
                TaskEventPayload {
                    task_id: task_id_clone.clone(),
                    kind: "done",
                    time: None,
                    message: None,
                    percent: None,
                    detail: None,
                    reply: Some((*reply).clone()),
                }
            }
        };
        state_clone.emit_task_event(&payload);
    });

    let stdin_bytes = request.stdin_text.map(String::into_bytes);
    match state
        .tasks
        .start_with_input(&task_id, &request.args, cwd.as_deref(), sink, stdin_bytes)
    {
        Ok(running_task) => {
            *engine_pid_slot
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(running_task.pid());
            thread::spawn(move || {
                let _ = running_task.wait();
            });
            Ok(task_id)
        }
        Err(err) => {
            state.active_task_count.fetch_sub(1, Ordering::SeqCst);
            Err(err)
        }
    }
}

fn start_task_pipeline_impl(
    state: &Arc<BridgeState>,
    request: StartTaskPipelineRequest,
) -> Result<String, String> {
    if request.steps.is_empty() {
        return Err("流水线任务缺少执行步骤".to_owned());
    }
    let task_id = state.alloc_id("task-");
    let cancel_flag = Arc::new(AtomicBool::new(false));
    state
        .pipeline_cancels
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(task_id.clone(), Arc::clone(&cancel_flag));

    let state_clone = Arc::clone(state);
    let task_id_clone = task_id.clone();
    let cwd = resolve_existing_working_dir(request.working_dir.as_deref());
    let partial_output = request.partial_output;
    let cleanup_files = request.cleanup_files.unwrap_or_default();
    let steps = request.steps;

    state.active_task_count.fetch_add(1, Ordering::SeqCst);

    thread::spawn(move || {
        let total_steps = steps.len();
        let mut last_reply: Option<Reply> = None;
        let mut failed_or_cancelled = false;
        let mut last_pid: Option<u32> = None;

        for (step_idx, step_args) in steps.into_iter().enumerate() {
            if cancel_flag.load(Ordering::SeqCst) {
                failed_or_cancelled = true;
                last_reply = Some(Reply {
                    exit_code: 1,
                    data: None,
                    error_info: Some("任务已取消".to_owned()),
                    stdout: None,
                    stdout_base64: None,
                    cancelled: true,
                });
                break;
            }
            let step_state = Arc::clone(&state_clone);
            let step_task_id = task_id_clone.clone();
            let sink: zpack_gui_engine::engine::Sink = Arc::new(move |event| match event {
                Event::Log { time, message } => {
                    step_state.emit_task_event(&TaskEventPayload {
                        task_id: step_task_id.clone(),
                        kind: "log",
                        time,
                        message: Some(message),
                        percent: None,
                        detail: None,
                        reply: None,
                    });
                }
                Event::Progress(progress) => {
                    let step_pct = progress.percent.unwrap_or(0.0).clamp(0.0, 100.0);
                    let overall =
                        ((step_idx as f64) + (step_pct / 100.0)) / (total_steps as f64) * 100.0;
                    step_state.emit_task_event(&TaskEventPayload {
                        task_id: step_task_id.clone(),
                        kind: "progress",
                        time: None,
                        message: None,
                        percent: Some(overall),
                        detail: Some(format!(
                            "步骤 {}/{total_steps} · {}",
                            step_idx + 1,
                            progress.detail
                        )),
                        reply: None,
                    });
                }
                Event::Done(_) => {}
            });

            match state_clone
                .tasks
                .start(&task_id_clone, &step_args, cwd.as_deref(), sink)
            {
                Ok(running_task) => {
                    last_pid = Some(running_task.pid());
                    let reply = running_task.wait();
                    let bad = reply.exit_code != 0 || reply.cancelled;
                    last_reply = Some(reply);
                    if bad {
                        failed_or_cancelled = true;
                        break;
                    }
                }
                Err(err) => {
                    failed_or_cancelled = true;
                    last_reply = Some(Reply {
                        exit_code: 1,
                        data: None,
                        error_info: Some(err),
                        stdout: None,
                        stdout_base64: None,
                        cancelled: false,
                    });
                    break;
                }
            }
        }

        if failed_or_cancelled && let Some(partial) = partial_output.as_deref() {
            remove_partial_task_outputs(Path::new(partial), last_pid);
        }
        for temp_file in &cleanup_files {
            remove_transient_file(Path::new(temp_file));
        }
        state_clone
            .pipeline_cancels
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&task_id_clone);
        state_clone.active_task_count.fetch_sub(1, Ordering::SeqCst);

        let final_reply = last_reply.unwrap_or(Reply {
            exit_code: 0,
            data: None,
            error_info: None,
            stdout: None,
            stdout_base64: None,
            cancelled: false,
        });
        state_clone.emit_task_event(&TaskEventPayload {
            task_id: task_id_clone,
            kind: "done",
            time: None,
            message: None,
            percent: None,
            detail: None,
            reply: Some(final_reply),
        });
    });

    Ok(task_id)
}

// ── 路径推导与文件读写辅助 ──

fn choose_output_dir(out_dir_override: &str, fallback: &Path) -> PathBuf {
    let trimmed = out_dir_override.trim();
    if !trimmed.is_empty() {
        let normalized = normalize_input_path(trimmed)
            .unwrap_or_else(|_| trim_trailing_separator(trimmed).to_owned());
        if !normalized.is_empty() {
            return PathBuf::from(normalized);
        }
    }
    fallback.to_path_buf()
}

fn default_dir_beside(anchor_path: &str, out_dir_override: &str) -> PathBuf {
    let normalized = normalize_input_path(anchor_path)
        .unwrap_or_else(|_| trim_trailing_separator(anchor_path).to_owned());
    let fallback = if is_volume_root(&normalized) || is_transient_drop_cache_path(&normalized) {
        desktop_dir()
    } else {
        PathBuf::from(parent_dir(&normalized))
    };
    choose_output_dir(out_dir_override, &fallback)
}

fn sanitize_leaf_name(raw: &str, fallback: &str) -> String {
    let cleaned = raw.trim().replace(['/', '\\'], "_");
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        fallback.to_owned()
    } else {
        cleaned
    }
}

fn file_stem(path: &str) -> String {
    let cleaned = trim_trailing_separator(path);
    let name = file_name(cleaned);
    match name.rfind('.') {
        Some(dot) if dot > 0 => name[..dot].to_owned(),
        _ => name.to_owned(),
    }
}

fn compute_compress_output_impl(
    inputs: &[String],
    suffix: &str,
    name_override: &str,
    out_dir_override: &str,
) -> Option<String> {
    let first = inputs.first()?;
    let base_dir = default_dir_beside(first, out_dir_override);
    let stem = if !name_override.trim().is_empty() {
        sanitize_leaf_name(name_override, "archive")
    } else if inputs.len() == 1 {
        let norm = normalize_input_path(first).unwrap_or_else(|_| first.clone());
        if Path::new(&norm).is_dir() {
            file_name(trim_trailing_separator(&norm)).to_owned()
        } else {
            file_stem(&norm)
        }
    } else {
        let parent_name = base_dir
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .unwrap_or("archive");
        parent_name.to_owned()
    };
    let candidate = base_dir.join(format!("{stem}{suffix}"));
    let chosen = numbered_path(&candidate, |path| path.exists());
    Some(chosen.to_string_lossy().into_owned())
}

fn compute_named_output_impl(
    anchor_path: &str,
    target_name: &str,
    out_dir_override: &str,
) -> Option<String> {
    if anchor_path.trim().is_empty() || target_name.trim().is_empty() {
        return None;
    }
    let base_dir = default_dir_beside(anchor_path, out_dir_override);
    let leaf = sanitize_leaf_name(target_name, "output");
    let chosen = numbered_path(&base_dir.join(leaf), |path| path.exists());
    Some(chosen.to_string_lossy().into_owned())
}

fn compute_suffixed_output_impl(
    source_path: &str,
    suffix: &str,
    out_dir_override: &str,
) -> Option<String> {
    if source_path.trim().is_empty() {
        return None;
    }
    let base_dir = default_dir_beside(source_path, out_dir_override);
    let stem = file_stem(source_path);
    let chosen = numbered_path(&base_dir.join(format!("{stem}{suffix}")), |path| {
        path.exists()
    });
    Some(chosen.to_string_lossy().into_owned())
}

fn compute_batch_suffixed_impl(
    sources: &[String],
    suffixes: &[String],
    out_dir_override: &str,
) -> Vec<String> {
    let mut reserved = HashSet::<PathBuf>::new();
    let mut results = Vec::with_capacity(sources.len());
    for (idx, source) in sources.iter().enumerate() {
        let suffix = suffixes.get(idx).map(String::as_str).unwrap_or("");
        let base_dir = default_dir_beside(source, out_dir_override);
        let stem = file_stem(source);
        let candidate = base_dir.join(format!("{stem}{suffix}"));
        let chosen = numbered_path(&candidate, |path| path.exists() || reserved.contains(path));
        reserved.insert(chosen.clone());
        results.push(chosen.to_string_lossy().into_owned());
    }
    results
}

fn compute_dir_output_impl(
    source_path: &str,
    folder_suffix: &str,
    out_dir_override: &str,
) -> Option<String> {
    if source_path.trim().is_empty() {
        return None;
    }
    let base_dir = default_dir_beside(source_path, out_dir_override);
    let stem = file_stem(source_path);
    let chosen = numbered_path(&base_dir.join(format!("{stem}{folder_suffix}")), |path| {
        path.exists()
    });
    Some(chosen.to_string_lossy().into_owned())
}

fn compute_multi_profile_impl(
    source_path: &str,
    suffixes: &[String],
    out_dir_override: &str,
) -> Vec<String> {
    let mut reserved = HashSet::<PathBuf>::new();
    let base_dir = default_dir_beside(source_path, out_dir_override);
    let stem = file_stem(source_path);
    let mut results = Vec::with_capacity(suffixes.len());
    for suffix in suffixes {
        let candidate = base_dir.join(format!("{stem}{suffix}"));
        let chosen = numbered_path(&candidate, |path| path.exists() || reserved.contains(path));
        reserved.insert(chosen.clone());
        results.push(chosen.to_string_lossy().into_owned());
    }
    results
}

fn compute_keypair_plan_impl(name: &str, out_dir_override: &str) -> KeypairPlan {
    let desktop = desktop_dir();
    let base_dir = choose_output_dir(out_dir_override, &desktop);
    let stem = sanitize_leaf_name(name, DEFAULT_KEYPAIR_PREFIX);
    let prefix_path = base_dir.join(&stem);
    let private_path = base_dir.join(format!("{stem}{PRIVATE_KEY_SUFFIX}"));
    let public_path = base_dir.join(format!("{stem}{PUBLIC_KEY_SUFFIX}"));
    let conflict_path = if private_path.exists() {
        Some(private_path.to_string_lossy().into_owned())
    } else if public_path.exists() {
        Some(public_path.to_string_lossy().into_owned())
    } else {
        None
    };
    KeypairPlan {
        prefix: prefix_path.to_string_lossy().into_owned(),
        public_path: public_path.to_string_lossy().into_owned(),
        private_path: private_path.to_string_lossy().into_owned(),
        conflict_path,
    }
}

fn compute_cipher_output_impl(
    source: &str,
    direction: &str,
    out_dir_override: &str,
) -> Option<String> {
    if source.trim().is_empty() {
        return None;
    }
    let base_dir = default_dir_beside(source, out_dir_override);
    let leaf = file_name(trim_trailing_separator(source));
    let target_name = if direction == "encrypt" {
        format!("{leaf}{CIPHER_ENCRYPTED_SUFFIX}")
    } else if let Some(stripped) = leaf.strip_suffix(CIPHER_ENCRYPTED_SUFFIX)
        && !stripped.is_empty()
    {
        stripped.to_owned()
    } else {
        format!("{leaf}{CIPHER_DECRYPTED_SUFFIX}")
    };
    let chosen = numbered_path(&base_dir.join(target_name), |path| path.exists());
    Some(chosen.to_string_lossy().into_owned())
}

fn compute_base64_output_impl(
    source: &str,
    direction: &str,
    out_dir_override: &str,
) -> Option<String> {
    if source.trim().is_empty() {
        return None;
    }
    let base_dir = default_dir_beside(source, out_dir_override);
    let leaf = file_name(trim_trailing_separator(source));
    let target_name = if direction == "encode" {
        format!("{leaf}{BASE64_ENCODED_SUFFIX}")
    } else if let Some(stripped) = leaf.strip_suffix(BASE64_ENCODED_SUFFIX)
        && !stripped.is_empty()
    {
        stripped.to_owned()
    } else if let Some(stripped) = leaf.strip_suffix(".b64")
        && !stripped.is_empty()
    {
        stripped.to_owned()
    } else {
        format!("{leaf}{BASE64_DECODED_SUFFIX}")
    };
    let chosen = numbered_path(&base_dir.join(target_name), |path| path.exists());
    Some(chosen.to_string_lossy().into_owned())
}

fn count_volumes_impl(path_str: &str) -> usize {
    let trimmed = path_str.trim();
    if trimmed.is_empty() {
        return 1;
    }
    let Some(base) = trimmed.strip_suffix(FIRST_VOLUME_SUFFIX) else {
        return 1;
    };
    let mut count = 0usize;
    for index in 1..=999usize {
        let candidate = PathBuf::from(format!("{base}.{index:03}"));
        if candidate.is_file() {
            count += 1;
        } else {
            break;
        }
    }
    count.max(1)
}

fn read_image_preview_bytes_impl(path_str: &str) -> Result<Vec<u8>, String> {
    let target = PathBuf::from(path_str);
    let meta = fs::metadata(&target).map_err(|err| format!("读取图片元信息失败：{err}"))?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > IMAGE_PREVIEW_MAX_BYTES {
        return Ok(Vec::new());
    }
    let bytes = fs::read(&target).map_err(|err| format!("读取图片字节失败：{err}"))?;
    let is_renderable = (bytes.len() >= 8
        && bytes[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
        || (bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF)
        || (bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a"))
        || (bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP")
        || (bytes.len() >= 2 && &bytes[..2] == b"BM");
    Ok(if is_renderable { bytes } else { Vec::new() })
}

fn read_pdf_range_impl(
    state: &BridgeState,
    handle: &str,
    offset: u64,
    length: usize,
) -> Result<Vec<u8>, String> {
    let clamped = length.min(PDF_MAX_RANGE_BYTES);
    let target_path = {
        let table = state
            .pdf_streams
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        table
            .get(handle)
            .map(|(_, path)| path.clone())
            .ok_or_else(|| "PDF 预览句柄无效".to_owned())?
    };
    read_file_range(&target_path, offset, clamped)
}

fn resolve_existing_working_dir(raw: Option<&str>) -> Option<PathBuf> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let normalized = normalize_input_path(trimmed)
        .unwrap_or_else(|_| trim_trailing_separator(trimmed).to_owned());
    let candidate = PathBuf::from(&normalized);
    for ancestor in candidate.ancestors() {
        if !ancestor.as_os_str().is_empty() && ancestor.is_dir() {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

fn resolve_reveal_target(raw_path: &str) -> Result<PathBuf, String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err("路径为空".to_owned());
    }
    let normalized = normalize_input_path(trimmed)
        .unwrap_or_else(|_| trim_trailing_separator(trimmed).to_owned());
    let candidate = PathBuf::from(&normalized);
    if candidate.exists() {
        return Ok(candidate);
    }
    let mut first_vol = OsString::from(candidate.as_os_str());
    first_vol.push(FIRST_VOLUME_SUFFIX);
    let vol_path = PathBuf::from(first_vol);
    if vol_path.exists() {
        return Ok(vol_path);
    }
    Err(format!("路径不存在：{}", candidate.display()))
}

fn reveal_in_file_manager(target: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        Command::new("/usr/bin/open")
            .args(["-R", &target.to_string_lossy()])
            .spawn()
            .map_err(|err| format!("打开 Finder 失败：{err}"))?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // 银河麒麟 UKUI 预装 Peony 文件管理器支持 `--show-items` 直接高亮定位目标文件
        if Command::new("peony")
            .arg("--show-items")
            .arg(target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
        {
            return Ok(());
        }
        let dir = if target.is_dir() {
            target
        } else {
            target.parent().unwrap_or(target)
        };
        open_path_in_os(dir)
    }
    #[cfg(windows)]
    {
        let _ = target;
        Ok(())
    }
}

fn open_path_in_os(dir: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        Command::new("/usr/bin/open")
            .arg(dir)
            .spawn()
            .map_err(|err| format!("打开目录失败：{err}"))?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Command::new("xdg-open")
            .arg(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| format!("打开目录失败：{err}"))?;
        Ok(())
    }
    #[cfg(windows)]
    {
        let _ = dir;
        Ok(())
    }
}

fn atomic_write_bytes(target: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let tmp = parent.join(format!(".zpack-write-{}.tmp", std::process::id()));
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&tmp)
        .map_err(|err| format!("创建临时文件失败：{err}"))?;
    file.write_all(bytes)
        .map_err(|err| format!("写入文件失败：{err}"))?;
    let _ = file.flush();
    drop(file);
    fs::rename(&tmp, target).map_err(|err| {
        let _ = fs::remove_file(&tmp);
        format!("落盘目标文件失败：{err}")
    })
}

fn remove_transient_file(path: &Path) {
    let _ = fs::remove_file(path);
    if let Some(parent) = path.parent()
        && parent
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(".zpack-bake-"))
    {
        let _ = fs::remove_dir(parent);
    }
}

// ── `Debug/` 自动排障报告落盘（与 `rust-cli/src/debuglog.rs` 目录策略一致）──

fn redact_token_in_text(raw: &str, token: &str) -> String {
    if token.is_empty() || !raw.contains(token) {
        return raw.to_owned();
    }
    raw.replace(token, "***")
}

fn is_debug_log_disabled() -> bool {
    let Ok(val) = env::var(DISABLE_DEBUG_LOG_ENV) else {
        return false;
    };
    matches!(
        val.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

fn is_inside_macos_app_bundle(dir: &Path) -> bool {
    let components: Vec<String> = dir
        .components()
        .filter_map(|component| match component {
            Component::Normal(segment) => Some(segment.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    for pair in components.windows(2) {
        if pair[0].ends_with(".app") && pair[1] == "Contents" {
            return true;
        }
    }
    false
}

fn ensure_writable_debug_dir(dir: &Path) -> bool {
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".zpack-kylin-probe-{}", std::process::id()));
    match File::create(&probe) {
        Ok(file) => {
            drop(file);
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn fallback_user_debug_dir() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let home = env::var_os("HOME")?;
        Some(
            PathBuf::from(home)
                .join("Library")
                .join("Logs")
                .join("zpack")
                .join(DEBUG_DIR_NAME),
        )
    }
    #[cfg(target_os = "windows")]
    {
        let base = env::var_os("LOCALAPPDATA").or_else(|| env::var_os("APPDATA"))?;
        Some(PathBuf::from(base).join("zpack").join(DEBUG_DIR_NAME))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(state_home) = env::var_os("XDG_STATE_HOME").filter(|val| !val.is_empty()) {
            return Some(PathBuf::from(state_home).join("zpack").join(DEBUG_DIR_NAME));
        }
        let home = env::var_os("HOME")?;
        Some(
            PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("zpack")
                .join(DEBUG_DIR_NAME),
        )
    }
}

fn resolve_kylin_debug_dir(exe_dir: &Path) -> Option<PathBuf> {
    if let Ok(explicit) = env::var(DEBUG_DIR_ENV) {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            let candidate = PathBuf::from(trimmed);
            return ensure_writable_debug_dir(&candidate).then_some(candidate);
        }
    }
    if !is_inside_macos_app_bundle(exe_dir) {
        let beside = exe_dir.join(DEBUG_DIR_NAME);
        if ensure_writable_debug_dir(&beside) {
            return Some(beside);
        }
    }
    let fallback = fallback_user_debug_dir()?;
    ensure_writable_debug_dir(&fallback).then_some(fallback)
}

fn prune_old_debug_reports(debug_dir: &Path) {
    let Ok(entries) = fs::read_dir(debug_dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    (name.starts_with("bug-") || name.starts_with("panic-"))
                        && name.ends_with(".md")
                })
        })
        .collect();
    if paths.len() <= MAX_KEPT_DEBUG_REPORTS {
        return;
    }
    paths.sort();
    let remove_count = paths.len().saturating_sub(MAX_KEPT_DEBUG_REPORTS);
    for stale in paths.into_iter().take(remove_count) {
        let _ = fs::remove_file(stale);
    }
}

fn utc_timestamp_compact() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|dur| dur.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = (shifted - era * 146_097) as u64;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = (year_of_era as i64) + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let march_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * march_month + 2) / 5 + 1;
    let month = if march_month < 10 {
        march_month + 3
    } else {
        march_month - 9
    };
    if month <= 2 {
        year += 1;
    }
    format!("{year:04}{month:02}{day:02}-{hour:02}{minute:02}{second:02}")
}

fn write_kylin_debug_report_to_dir(
    debug_dir: &Path,
    is_panic: bool,
    slug: &str,
    summary: &str,
    sections: &[(&str, &str)],
) -> Option<PathBuf> {
    let timestamp = utc_timestamp_compact();
    let nanos_suffix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|dur| dur.subsec_millis())
        .unwrap_or(0);
    let cleaned_slug: String = slug
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '-' || *ch == '_')
        .take(24)
        .collect();
    let effective_slug = if cleaned_slug.is_empty() {
        "kylin"
    } else {
        &cleaned_slug
    };
    let prefix = if is_panic { "panic" } else { "bug" };
    let file_name = format!(
        "{prefix}-{timestamp}-{nanos_suffix:03}-kylin-{effective_slug}-{}.md",
        std::process::id()
    );
    let report_path = debug_dir.join(file_name);

    let exe_text = env::current_exe()
        .map(|exe| exe.display().to_string())
        .unwrap_or_else(|_| "<unknown>".to_owned());
    let mut markdown = String::with_capacity(1536);
    markdown.push_str("# zpack (Kylin版) 自动排障报告（可直接整份粘贴反馈）\n\n");
    markdown.push_str(&format!("- **时间 (UTC)**: `{timestamp}`\n"));
    markdown.push_str(&format!(
        "- **平台**: `{}/{}`\n",
        env::consts::OS,
        env::consts::ARCH
    ));
    markdown.push_str(&format!("- **组件**: `zpack-kylin ({effective_slug})`\n"));
    markdown.push_str(&format!("- **可执行文件**: `{exe_text}`\n"));
    markdown.push_str(&format!("- **摘要**: {}\n", summary.trim()));

    for (heading, content) in sections {
        if content.trim().is_empty() {
            continue;
        }
        markdown.push_str(&format!(
            "\n## {heading}\n\n```text\n{}\n```\n",
            content.trim()
        ));
    }

    let mut file = File::create(&report_path).ok()?;
    file.write_all(markdown.as_bytes()).ok()?;
    let _ = file.flush();
    prune_old_debug_reports(debug_dir);
    Some(report_path)
}

fn write_kylin_debug_report(
    exe_dir: &Path,
    is_panic: bool,
    slug: &str,
    summary: &str,
    sections: &[(&str, &str)],
) -> Option<PathBuf> {
    if is_debug_log_disabled() {
        return None;
    }
    let debug_dir = resolve_kylin_debug_dir(exe_dir)?;
    write_kylin_debug_report_to_dir(&debug_dir, is_panic, slug, summary, sections)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_and_range_parsers_work_correctly() {
        let parsed =
            parse_query_string("token=abc123&path=%2Fhome%2Fkylin%2F%E6%B5%8B%E8%AF%95.pdf");
        assert_eq!(parsed.get("token").map(String::as_str), Some("abc123"));
        assert_eq!(
            parsed.get("path").map(String::as_str),
            Some("/home/kylin/测试.pdf")
        );

        assert_eq!(parse_http_byte_range("bytes=0-99", 500), Some((0, 99)));
        assert_eq!(parse_http_byte_range("bytes=-50", 500), Some((450, 499)));
        assert_eq!(parse_http_byte_range("bytes=500-600", 500), None);
    }

    #[test]
    fn cli_config_parses_kylin_flags_and_paths() {
        let args: Vec<String> = vec![
            "--port",
            "18080",
            "--open",
            "--no-auto-exit",
            "--page",
            "pdf-edit",
            "--",
            "/home/kylin/a.pdf",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let cfg = parse_cli_config(&args);
        assert_eq!(cfg.port, 18080);
        assert!(cfg.open_browser);
        assert!(!cfg.auto_exit);
        let intent = cfg.initial_intent.expect("应解析出启动意图");
        assert_eq!(intent.page_id.as_deref(), Some("pdf-edit"));
        assert_eq!(intent.paths, vec!["/home/kylin/a.pdf".to_owned()]);
    }

    #[test]
    fn embedded_dist_blob_roundtrips_paths_and_bytes() {
        let path_a = b"index.html";
        let body_a = b"<html><head></head><body>ok</body></html>";
        let path_b = b"assets/app.js";
        let body_b = b"console.log('zpack');";

        let header_len = 12 + (4 + path_a.len() + 16) + (4 + path_b.len() + 16);
        let mut blob = Vec::new();
        blob.extend_from_slice(EMBEDDED_DIST_MAGIC);
        blob.extend_from_slice(&2u32.to_le_bytes());

        blob.extend_from_slice(&(path_a.len() as u32).to_le_bytes());
        blob.extend_from_slice(path_a);
        blob.extend_from_slice(&(header_len as u64).to_le_bytes());
        blob.extend_from_slice(&(body_a.len() as u64).to_le_bytes());

        let offset_b = header_len + body_a.len();
        blob.extend_from_slice(&(path_b.len() as u32).to_le_bytes());
        blob.extend_from_slice(path_b);
        blob.extend_from_slice(&(offset_b as u64).to_le_bytes());
        blob.extend_from_slice(&(body_b.len() as u64).to_le_bytes());

        blob.extend_from_slice(body_a);
        blob.extend_from_slice(body_b);

        let parsed = parse_embedded_dist_blob(&blob);
        assert_eq!(parsed.get("index.html").copied(), Some(&body_a[..]));
        assert_eq!(parsed.get("assets/app.js").copied(), Some(&body_b[..]));
        assert_eq!(parsed.len(), 2);
    }

    #[test]
    fn boot_guard_and_debug_report_writer_redact_token_and_persist() {
        let token = "secret-session-token-987654";
        let mut init_prefs = HashMap::new();
        init_prefs.insert("zpack.pref.scale".to_owned(), "\"125\"".to_owned());
        let guard = build_kylin_boot_guard_script(token, &init_prefs);
        assert!(guard.contains(token));
        assert!(guard.contains("/api/client-error"));
        assert!(guard.contains("/api/prefs"));
        assert!(guard.contains("zpack.pref.scale"));
        assert!(!guard.contains("=>"));

        let redacted = redact_token_in_text(
            "http://127.0.0.1:18080/?token=secret-session-token-987654",
            token,
        );
        assert!(!redacted.contains(token));
        assert!(redacted.contains("token=***"));

        let scratch =
            env::temp_dir().join(format!("zpack-kylin-debug-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&scratch);
        fs::create_dir_all(&scratch).expect("创建临时测试目录");

        save_persisted_kylin_prefs(&scratch, &init_prefs);
        let reloaded = load_persisted_kylin_prefs(&scratch);
        assert_eq!(
            reloaded.get("zpack.pref.scale").map(String::as_str),
            Some("\"125\"")
        );

        let drop_batch = scratch
            .join(DROP_CACHE_DIR_NAME)
            .join(format!("{}-b1", std::process::id()));
        fs::create_dir_all(&drop_batch).expect("创建拖放暂存目录");
        let staged_file = drop_batch.join("demo.docx");
        fs::write(&staged_file, b"hello").expect("写暂存文件");
        cleanup_drop_cache_paths_impl(&scratch, &[staged_file.to_string_lossy().into_owned()]);
        assert!(!staged_file.exists());
        assert!(!drop_batch.exists());

        let report_path = write_kylin_debug_report_to_dir(
            &scratch,
            false,
            "ui",
            "前端异常 [window-onerror]: Unexpected token",
            &[("浏览器环境", "User-Agent: Chrome/86.0 Qaxbrowser")],
        )
        .expect("应成功写出 Debug 报告");
        let text = fs::read_to_string(&report_path).expect("读取 Debug 报告");
        assert!(text.contains("Unexpected token"));
        assert!(text.contains("Qaxbrowser"));

        let _ = fs::remove_dir_all(&scratch);
    }
}
