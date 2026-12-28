//! zpack Tauri 2 桌面壳后端：零业务逻辑，只做引擎子进程桥接、文件系统只读查询与原生系统动作。
//!
//! 严格遵守分层铁律：不链接 `rust-core`，一切业务经 `zpack` CLI 子进程 + stdout JSON 信封完成。

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs::OpenOptions;
#[cfg(debug_assertions)]
use std::io::Write;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
#[cfg(debug_assertions)]
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
#[cfg(debug_assertions)]
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
#[cfg(not(windows))]
use tauri_plugin_opener::OpenerExt;

use zpack_gui_engine::disc::{self, DiscExistingSummary};
use zpack_gui_engine::engine::{Event, Reply, Tasks};
use zpack_gui_engine::filemeta::{
    self, FileMetaApplyPlan, FileMetaApplyReport, FileMetaEntry, FileMetaUndoSnapshot,
};
use zpack_gui_engine::fonts::{self, SystemFontEntry};
use zpack_gui_engine::gifpipe::{GifEncodeFinishReport, GifEncodeSession};
use zpack_gui_engine::paths::{
    self, CollectedFiles, DEFAULT_COLLECT_MAX_FILES, PathInfo, StorageLocationInfo, desktop_dir,
    file_name, is_volume_root, normalize_input_path, numbered_path, parent_dir,
    remove_partial_task_outputs, resolve_beside, resolve_debug_dir_for_engine,
    trim_trailing_separator,
};
use zpack_gui_engine::validate;

/// 推送任务实时日志、进度与终态的事件通道名
const TASK_EVENT_NAME: &str = "zpack://task-event";

/// 右键菜单 / 命令行 `--page` / 系统“打开方式”唤起主窗口的事件通道名
const LAUNCH_INTENT_EVENT_NAME: &str = "zpack://launch-intent";

/// 右键菜单跨进程冷/热移交意图的收件箱文件名（落在应用数据目录 `app_data_dir()` 下，绝不写 `/tmp/`）
const LAUNCH_INTENT_INBOX_FILE: &str = "pending-launch-intent.json";

/// 问引擎版本时使用的旗标
const VERSION_FLAG: &str = "--version";

/// 短命令任务 ID 前缀
const BRIEF_TASK_PREFIX: &str = "brief-";

/// 长期任务 ID 前缀
const JOB_TASK_PREFIX: &str = "task-";

/// 分卷首卷后缀
const FIRST_VOLUME_SUFFIX: &str = ".001";

/// PDF 只读预览流句柄前缀
const PDF_STREAM_PREFIX: &str = "pdf-";

/// 单次 PDF Range 读取上限（4 MiB，防前端异常请求吃爆内存）
const PDF_MAX_RANGE_BYTES: usize = 4 * 1024 * 1024;

/// 最多同时登记的只读 PDF 预览句柄数（超出时淘汰最旧句柄）
const PDF_STREAM_CAPACITY: usize = 64;

/// 音视频只读流式预览句柄前缀（供 `zmedia://` HTTP Range 协议按块读取）
const MEDIA_STREAM_PREFIX: &str = "media-";

/// GIF 流式编码会话句柄前缀
const GIF_ENCODE_PREFIX: &str = "gifenc-";

/// 最多同时登记的音视频只读流句柄数
const MEDIA_STREAM_CAPACITY: usize = 64;

/// 开放式 Range（`bytes=N-`）单次分块大小（2 MiB，兼顾 4K 拖动响应与极低内存占用）
const MEDIA_OPEN_CHUNK_BYTES: usize = 2 * 1024 * 1024;

/// 显式区间 Range（`bytes=N-M`）单次上限（8 MiB）
const MEDIA_MAX_EXPLICIT_RANGE_BYTES: usize = 8 * 1024 * 1024;

/// 未带 Range 头时的直返上限（16 MiB；超大文件自动切 206 分块，绝不整文件读入内存）
const MEDIA_MAX_UNRANGED_BYTES: u64 = 16 * 1024 * 1024;

/// 纯内存图片预览读取上限（24 MiB，防超大原图卡顿 WebView）
const IMAGE_PREVIEW_MAX_BYTES: u64 = 24 * 1024 * 1024;

/// 新建图片缺省文件名
const DEFAULT_BLANK_IMAGE_NAME: &str = "空白图.png";

/// 密钥对缺省文件名前缀
const DEFAULT_KEYPAIR_PREFIX: &str = "keypair";

/// RSA 密钥对后缀（与 `zpack crypto genkey --output` 一致）
const PRIVATE_KEY_SUFFIX: &str = "_private.pem";

/// RSA 公钥后缀（与 `zpack crypto genkey --output` 一致）
const PUBLIC_KEY_SUFFIX: &str = "_public.pem";

/// 加密产物缺省后缀
const CIPHER_ENCRYPTED_SUFFIX: &str = ".enc";

/// 解密产物兜底后缀
const CIPHER_DECRYPTED_SUFFIX: &str = ".dec";

/// Base64 编码文件缺省后缀
const BASE64_ENCODED_SUFFIX: &str = ".b64.txt";

/// Base64 解码文件兜底后缀
const BASE64_DECODED_SUFFIX: &str = ".bin";

/// 脱敏格式化引擎 CLI 参数（日志绝不落盘 `--password` / `-p` 明文）
fn format_redacted_args(args: &[String]) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(args.len());
    let mut redact_next = false;
    for arg in args {
        if redact_next {
            parts.push("***".to_owned());
            redact_next = false;
            continue;
        }
        if arg == "--password" || arg == "-p" {
            parts.push(arg.clone());
            redact_next = true;
            continue;
        }
        if let Some(prefix) = arg.strip_prefix("--password=").map(|_| "--password=") {
            parts.push(format!("{prefix}***"));
            continue;
        }
        parts.push(arg.clone());
    }
    parts.join(" ")
}

/// 开发模式日志文件路径：向上定位仓库根并写入已 gitignore 的 `dev_temp/zpack-dev.log`（绝不写系统临时目录）
#[cfg(debug_assertions)]
fn dev_log_file_path() -> Option<&'static PathBuf> {
    static DEV_LOG_PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    DEV_LOG_PATH
        .get_or_init(|| {
            let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
            let repo_root = manifest_dir
                .ancestors()
                .find(|ancestor| ancestor.join(".git").exists())
                .or_else(|| manifest_dir.parent().and_then(Path::parent))?;
            let dev_temp_dir = repo_root.join("dev_temp");
            std::fs::create_dir_all(&dev_temp_dir).ok()?;
            Some(dev_temp_dir.join("zpack-dev.log"))
        })
        .as_ref()
}

/// 开发模式运行日志：同时输出到 stderr（`pnpm tauri dev` 终端实时可见）与 `dev_temp/zpack-dev.log`；release 构建零开销
#[cfg(debug_assertions)]
fn dev_log(scope: &str, message: impl AsRef<str>) {
    static DEV_LOG_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let total_secs = elapsed.as_secs();
    let secs_of_day = total_secs % 86_400;
    let hours = secs_of_day / 3_600;
    let minutes = (secs_of_day % 3_600) / 60;
    let seconds = secs_of_day % 60;
    let millis = elapsed.subsec_millis();
    let line = format!(
        "[UTC {:02}:{:02}:{:02}.{:03}] [{scope}] {}",
        hours,
        minutes,
        seconds,
        millis,
        message.as_ref()
    );
    eprintln!("{line}");
    if let Some(log_path) = dev_log_file_path() {
        let lock = DEV_LOG_LOCK.get_or_init(|| Mutex::new(()));
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(log_path) {
            let _ = writeln!(file, "{line}");
        }
    }
}

#[cfg(not(debug_assertions))]
fn dev_log(_scope: &str, _message: impl AsRef<str>) {}

/// 把调用方传入的工作目录解析为「已存在的目录」（尚未创建的输出子目录自动回溯至最近已存在祖先目录，避免子进程 spawn 报目录无效）
fn resolve_existing_working_dir(raw: Option<&str>) -> Option<PathBuf> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let normalized = normalize_input_path(trimmed)
        .unwrap_or_else(|_| trim_trailing_separator(trimmed).to_owned());
    if normalized.is_empty() {
        return None;
    }
    let candidate = PathBuf::from(&normalized);
    for ancestor in candidate.ancestors() {
        if !ancestor.as_os_str().is_empty() && ancestor.is_dir() {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

/// 推导文件管理器定位目标：先归一化 `smb://` / 尾斜杠；若主文件不存在则顺检分卷首卷 `.001`；仍不存在则带完整路径返回明确原因
fn resolve_reveal_target(raw_path: &str) -> Result<PathBuf, String> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err("无法在文件管理器中显示路径：路径为空".to_owned());
    }
    let normalized = normalize_input_path(trimmed)
        .unwrap_or_else(|_| trim_trailing_separator(trimmed).to_owned());
    let candidate = PathBuf::from(&normalized);
    if candidate.exists() {
        return Ok(candidate);
    }
    let mut first_volume_os = OsString::from(candidate.as_os_str());
    first_volume_os.push(FIRST_VOLUME_SUFFIX);
    let first_volume = PathBuf::from(first_volume_os);
    if first_volume.exists() {
        return Ok(first_volume);
    }
    Err(format!(
        "无法在文件管理器中显示路径（文件或目录不存在）：{}",
        candidate.display()
    ))
}

/// 右键菜单 / CLI `--page <id> -- <路径...>` / 系统打开文件传入的启动意图
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LaunchIntent {
    #[serde(default)]
    page_id: Option<String>,
    #[serde(default)]
    hash_mode: Option<String>,
    #[serde(default)]
    paths: Vec<String>,
}

/// 从应用数据目录原子认领并删除右键宿主写入的 `pending-launch-intent.json`（冷启动与热唤起统一入口）
fn consume_inbox_launch_intent(app_data_dir: &Path) -> Option<LaunchIntent> {
    let inbox_path = app_data_dir.join(LAUNCH_INTENT_INBOX_FILE);
    if !inbox_path.is_file() {
        return None;
    }
    let claim_path = app_data_dir.join(format!(
        ".{LAUNCH_INTENT_INBOX_FILE}.{}.claim",
        std::process::id()
    ));
    if std::fs::rename(&inbox_path, &claim_path).is_err() {
        return None;
    }
    let raw = std::fs::read_to_string(&claim_path).ok();
    let _ = std::fs::remove_file(&claim_path);
    let parsed: LaunchIntent = serde_json::from_str(&raw?).ok()?;
    let page_id = parsed
        .page_id
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty());
    let hash_mode = parsed
        .hash_mode
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty());
    let paths: Vec<String> = parsed
        .paths
        .into_iter()
        .map(|raw_path| {
            normalize_input_path(&raw_path)
                .unwrap_or_else(|_| trim_trailing_separator(&raw_path).to_owned())
        })
        .filter(|item| !item.is_empty())
        .collect();
    if page_id.is_none() && paths.is_empty() {
        return None;
    }
    Some(LaunchIntent {
        page_id,
        hash_mode,
        paths,
    })
}

/// 解析进程启动参数（不含 argv[0]）：支持 `--page <id>`、`--page=<id>`、`--hash-mode <mode>`、
/// `--`（其后全部按路径收）以及裸路径（默认进万能入口 `home`）；自动忽略 macOS Finder 的 `-psn_*`
fn parse_launch_intent_from_args(raw_args: &[String]) -> Option<LaunchIntent> {
    let mut page_id: Option<String> = None;
    let mut hash_mode: Option<String> = None;
    let mut paths: Vec<String> = Vec::new();
    let mut after_double_dash = false;
    let mut arg_idx = 0;

    while arg_idx < raw_args.len() {
        let token = raw_args[arg_idx].as_str();
        if !after_double_dash {
            if token == "--" {
                after_double_dash = true;
                arg_idx += 1;
                continue;
            }
            if token == "--page" {
                if let Some(next_value) = raw_args.get(arg_idx + 1)
                    && !next_value.starts_with('-')
                    && !next_value.trim().is_empty()
                {
                    page_id = Some(next_value.trim().to_owned());
                    arg_idx += 2;
                    continue;
                }
                arg_idx += 1;
                continue;
            }
            if let Some(inline_page) = token.strip_prefix("--page=") {
                if !inline_page.trim().is_empty() {
                    page_id = Some(inline_page.trim().to_owned());
                }
                arg_idx += 1;
                continue;
            }
            if token == "--hash-mode" {
                if let Some(next_value) = raw_args.get(arg_idx + 1)
                    && !next_value.starts_with('-')
                    && !next_value.trim().is_empty()
                {
                    hash_mode = Some(next_value.trim().to_owned());
                    arg_idx += 2;
                    continue;
                }
                arg_idx += 1;
                continue;
            }
            if let Some(inline_mode) = token.strip_prefix("--hash-mode=") {
                if !inline_mode.trim().is_empty() {
                    hash_mode = Some(inline_mode.trim().to_owned());
                }
                arg_idx += 1;
                continue;
            }
            if token.starts_with('-') {
                // 忽略 macOS Finder `-psn_*` 或未识别的宿主启动参数
                arg_idx += 1;
                continue;
            }
        }
        let normalized = normalize_input_path(token)
            .unwrap_or_else(|_| trim_trailing_separator(token).to_owned());
        if !normalized.is_empty() {
            paths.push(normalized);
        }
        arg_idx += 1;
    }

    if page_id.is_none() && paths.is_empty() {
        return None;
    }
    Some(LaunchIntent {
        page_id,
        hash_mode,
        paths,
    })
}

/// 全局引擎进程管理器、单调递增序号、多步流水线取消标记与只读预览句柄表
struct EngineState {
    tasks: Tasks,
    next_id: AtomicU64,
    pdf_streams: Mutex<HashMap<String, (u64, PathBuf)>>,
    media_streams: Mutex<HashMap<String, (u64, PathBuf)>>,
    pipeline_cancels: Mutex<HashMap<String, Arc<AtomicBool>>>,
    gif_sessions: Mutex<HashMap<String, Arc<Mutex<Option<GifEncodeSession>>>>>,
    clipboard_temp_files: Mutex<Vec<PathBuf>>,
    pending_launch_intent: Mutex<Option<LaunchIntent>>,
}

impl EngineState {
    fn new() -> Self {
        let cli_args: Vec<String> = std::env::args_os()
            .skip(1)
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        let initial_intent = parse_launch_intent_from_args(&cli_args);
        Self {
            tasks: Tasks::new(),
            next_id: AtomicU64::new(1),
            pdf_streams: Mutex::new(HashMap::new()),
            media_streams: Mutex::new(HashMap::new()),
            pipeline_cancels: Mutex::new(HashMap::new()),
            gif_sessions: Mutex::new(HashMap::new()),
            clipboard_temp_files: Mutex::new(Vec::new()),
            pending_launch_intent: Mutex::new(initial_intent),
        }
    }

    fn alloc_id(&self, prefix: &str) -> String {
        let serial = self.next_id.fetch_add(1, Ordering::Relaxed);
        format!("{prefix}{serial}")
    }
}

/// 打开只读 PDF / 媒体预览流返回的元信息（仅句柄与总字节数，全程不写磁盘）
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PdfStreamInfo {
    handle: String,
    size: u64,
}

/// 打开只读音视频预览流返回的元信息
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct MediaStreamHandleInfo {
    handle: String,
    size: u64,
}

/// 引擎定位与版本信息（设置页展示）
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct EngineInfo {
    path: Option<String>,
    version: Option<String>,
    error: Option<String>,
    os: String,
    arch: String,
}

/// 启动后台长任务的入参
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartTaskRequest {
    args: Vec<String>,
    working_dir: Option<String>,
    stdin_text: Option<String>,
    partial_archive: Option<String>,
    cleanup_files: Option<Vec<String>>,
}

/// 启动串行多步引擎任务（例如 PDF 编辑同时包含删页 + 多方向旋转 + 尺寸统一）
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StartTaskPipelineRequest {
    steps: Vec<Vec<String>>,
    working_dir: Option<String>,
    partial_output: Option<String>,
    cleanup_files: Option<Vec<String>>,
}

/// 推送给前端的任务事件载荷
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct TaskEventPayload {
    task_id: String,
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reply: Option<Reply>,
}

/// 查询引擎路径、版本与宿主平台
#[tauri::command]
async fn engine_info(state: State<'_, EngineState>) -> Result<EngineInfo, String> {
    let tasks = state.tasks.clone();
    let probe_id = state.alloc_id("version-");
    tauri::async_runtime::spawn_blocking(move || {
        let located = tasks.engine_path();
        let path_text = located
            .as_ref()
            .map(|item| item.to_string_lossy().into_owned());
        let (version, error) = match located {
            None => (None, Some("未找到 zpack 引擎二进制".to_owned())),
            Some(_) => match tasks.run(&probe_id, &[VERSION_FLAG.to_owned()], None) {
                Ok(reply) if reply.is_ok() => {
                    let text = reply
                        .stdout
                        .as_deref()
                        .or(reply.data.as_deref())
                        .map(str::trim)
                        .filter(|line| !line.is_empty())
                        .map(str::to_owned);
                    (text, None)
                }
                Ok(reply) => (None, reply.error_info),
                Err(reason) => (None, Some(reason)),
            },
        };
        EngineInfo {
            path: path_text,
            version,
            error,
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
        }
    })
    .await
    .map_err(|join_err| format!("查询引擎信息线程失败：{join_err}"))
}

/// 量取一批路径的元信息（shallow = 只 stat；deep = 递归统计目录字节数；自动解析 `smb://` / `cifs://` 路径）
#[tauri::command]
async fn measure_paths(paths: Vec<String>, deep: bool) -> Result<Vec<PathInfo>, String> {
    let filtered: Vec<String> = paths
        .into_iter()
        .map(|raw| raw.trim().to_owned())
        .filter(|item| !item.is_empty())
        .collect();
    tauri::async_runtime::spawn_blocking(move || paths::measure(&filtered, deep))
        .await
        .map_err(|join_err| format!("量取路径大小线程失败：{join_err}"))
}

/// 探测输入路径集合是否位于 SMB / NFS 等网络共享，并计算安全的默认输出目录（含共享根回退本机桌面）
#[tauri::command]
async fn inspect_storage_location(paths: Vec<String>) -> Result<StorageLocationInfo, String> {
    tauri::async_runtime::spawn_blocking(move || paths::inspect_storage_location(&paths))
        .await
        .map_err(|join_err| format!("检测路径存储位置线程失败：{join_err}"))
}

/// 只读探测指定刻录机当前光盘中的已有内容（顶层文件/文件夹清单、卷标、文件系统与容量；空白或无盘直接返回空摘要）
#[tauri::command]
async fn inspect_disc_media(
    device_path: String,
    status: String,
) -> Result<DiscExistingSummary, String> {
    dev_log(
        "disc",
        format!("inspect_disc_media path={device_path:?} status={status:?}"),
    );
    tauri::async_runtime::spawn_blocking(move || {
        let summary = disc::inspect_disc_existing_content(&device_path, &status);
        dev_log(
            "disc",
            format!(
                "inspect_disc_media done has_content={} label={:?} fs={:?} total_count={}",
                summary.has_content, summary.volume_label, summary.filesystem, summary.total_count
            ),
        );
        summary
    })
    .await
    .map_err(|join_err| format!("读取光盘已有内容线程失败：{join_err}"))
}

/// 按与引擎一致的规则推导压缩输出路径（自动处理同名编号 `name 2.zip`）
#[tauri::command]
async fn compute_compress_output(
    inputs: Vec<String>,
    suffix: String,
    name_override: String,
    out_dir_override: String,
) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        compute_output_path(
            &inputs,
            &suffix,
            &name_override,
            &out_dir_override,
            |path| path.exists(),
        )
        .map(|path| path.to_string_lossy().into_owned())
    })
    .await
    .map_err(|join_err| format!("计算输出路径失败：{join_err}"))
}

/// 统计 `.001` 分卷集的连续卷数（非分卷返回 1）
#[tauri::command]
async fn count_archive_volumes(path: String) -> Result<usize, String> {
    tauri::async_runtime::spawn_blocking(move || count_volumes(&path))
        .await
        .map_err(|join_err| format!("统计分卷数失败：{join_err}"))
}

/// 复用引擎同源规则校验自定义分卷大小（返回空串表示合法）
#[tauri::command]
fn validate_volume_size(raw: String) -> String {
    validate::validate_byte_size(&raw, validate::VOLUME_MIN_BYTES)
}

/// 复用引擎同源规则校验 PDF 页码区间（如 `1-3,5,8-`；返回空串表示合法）
#[tauri::command]
fn validate_pages_spec(raw: String, required: bool) -> String {
    validate::validate_pages_spec(&raw, required)
}

/// 复用引擎同源规则校验 PDF 自定义页面宽 / 高（毫米正数；返回空串表示合法）
#[tauri::command]
fn validate_page_dimension(raw: String, side: String) -> String {
    validate::validate_page_dimension(&raw, &side)
}

/// 按锚点文件所在目录（或自定义输出目录）推导指定文件名的自动编号输出路径（如 `合并文档.pdf` / `report.docx`）
#[tauri::command]
async fn compute_named_output(
    anchor_path: String,
    target_name: String,
    out_dir_override: String,
) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        compute_named_output_path(&anchor_path, &target_name, &out_dir_override, |path| {
            path.exists()
        })
        .map(|path| path.to_string_lossy().into_owned())
    })
    .await
    .map_err(|join_err| format!("计算命名输出路径失败：{join_err}"))
}

/// 按源文件名 + 固定后缀推导自动编号输出路径（如 `<基名>-extract.pdf` / `-rotated.pdf` / `-resized.pdf`）
#[tauri::command]
async fn compute_suffixed_output(
    source_path: String,
    suffix: String,
    out_dir_override: String,
) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        compute_suffixed_output_path(&source_path, &suffix, &out_dir_override, |path| {
            path.exists()
        })
        .map(|path| path.to_string_lossy().into_owned())
    })
    .await
    .map_err(|join_err| format!("计算后缀输出路径失败：{join_err}"))
}

/// 获取指定路径的父目录（跨平台处理 `smb://`、Windows UNC 共享根、盘符根与 POSIX 根）
#[tauri::command]
fn resolve_parent_dir(path: String) -> String {
    let normalized =
        normalize_input_path(&path).unwrap_or_else(|_| trim_trailing_separator(&path).to_owned());
    parent_dir(&normalized)
}

/// 获取系统桌面目录（新建图片等无源文件的默认保存目录）
#[tauri::command]
fn resolve_desktop_dir() -> String {
    desktop_dir().to_string_lossy().into_owned()
}

/// 推导新建图片的输出路径（默认落在系统桌面，同名自动编号不覆盖）
#[tauri::command]
async fn compute_new_image_output(
    name: String,
    out_dir_override: String,
) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let desktop = desktop_dir();
        let trimmed_name = name.replace(['\n', '\r'], "");
        let cleaned_name = file_name(trimmed_name.trim());
        let final_name = if cleaned_name.is_empty() {
            DEFAULT_BLANK_IMAGE_NAME.to_owned()
        } else {
            cleaned_name.to_owned()
        };
        let cleaned_dir = out_dir_override.replace(['\n', '\r'], "");
        let target_dir = if cleaned_dir.trim().is_empty() {
            desktop
        } else {
            PathBuf::from(resolve_beside(
                cleaned_dir.trim(),
                &desktop.to_string_lossy(),
            ))
        };
        let wanted = target_dir.join(final_name);
        numbered_path(&wanted, |candidate| candidate.exists())
            .to_string_lossy()
            .into_owned()
    })
    .await
    .map_err(|join_err| format!("计算新建图片输出路径失败：{join_err}"))
}

/// 批量推导 `<源基名><后缀>` 输出路径（批内与盘上同时去重编号，避免同目录撞名）
#[tauri::command]
async fn compute_batch_suffixed_outputs(
    sources: Vec<String>,
    suffixes: Vec<String>,
    out_dir_override: String,
) -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut planned: HashSet<PathBuf> = HashSet::new();
        let mut outputs: Vec<String> = Vec::with_capacity(sources.len());
        for (idx, source) in sources.iter().enumerate() {
            let suffix = suffixes.get(idx).map(String::as_str).unwrap_or("");
            let resolved =
                compute_suffixed_output_path(source, suffix, &out_dir_override, |candidate| {
                    candidate.exists() || planned.contains(candidate)
                });
            if let Some(product) = resolved {
                planned.insert(product.clone());
                outputs.push(product.to_string_lossy().into_owned());
            } else {
                outputs.push(String::new());
            }
        }
        outputs
    })
    .await
    .map_err(|join_err| format!("批量计算输出路径失败：{join_err}"))
}

/// 密钥对落盘计划（前缀 + 公私钥目标路径 + 撞名冲突路径）
#[derive(Serialize)]
struct KeypairPlan {
    prefix: String,
    public_path: String,
    private_path: String,
    conflict_path: Option<String>,
}

/// 计算 RSA 密钥对落盘路径并提前检测是否与已有密钥撞名（引擎拒绝覆盖旧密钥）
#[tauri::command]
async fn compute_keypair_plan(
    name: String,
    out_dir_override: String,
) -> Result<KeypairPlan, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let desktop = desktop_dir();
        Ok(plan_keypair_paths(
            &name,
            &out_dir_override,
            &desktop,
            |candidate| candidate.exists(),
        ))
    })
    .await
    .map_err(|join_err| format!("计算密钥路径失败：{join_err}"))?
}

/// 推导文件加密 / 解密的输出路径（自动编号防覆盖，绝不与输入撞名）
#[tauri::command]
async fn compute_cipher_output(
    source: String,
    direction: String,
    out_dir_override: String,
) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        compute_cipher_output_path(&source, &direction, &out_dir_override, |candidate| {
            candidate.exists()
        })
        .map(|path| path.to_string_lossy().into_owned())
    })
    .await
    .map_err(|join_err| format!("计算加解密输出路径失败：{join_err}"))
}

/// 推导文件 Base64 编码 / 解码的输出路径（自动编号防覆盖）
#[tauri::command]
async fn compute_base64_output(
    source: String,
    direction: String,
    out_dir_override: String,
) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        compute_base64_output_path(&source, &direction, &out_dir_override, |candidate| {
            candidate.exists()
        })
        .map(|path| path.to_string_lossy().into_owned())
    })
    .await
    .map_err(|join_err| format!("计算 Base64 输出路径失败：{join_err}"))
}

/// 复用引擎同源规则校验音视频、图片与哈希表单字段（空串表示合法）
#[tauri::command]
fn validate_media_field(kind: String, value: String, extra: Option<String>) -> String {
    match kind.as_str() {
        "media-target" => {
            validate::visible_issue(&validate::validate_media_target(&value), &value).to_owned()
        }
        "bitrate" => validate::validate_bitrate(&value),
        "sample-rate" => validate::validate_sample_rate(&value),
        "image-target" => {
            validate::visible_issue(&validate::validate_byte_size(&value, 0), &value).to_owned()
        }
        "image-size" => {
            validate::visible_issue(&validate::validate_image_size(&value), &value).to_owned()
        }
        "image-color" => validate::validate_image_color(&value),
        "image-ppi" => validate::validate_ppi(&value),
        "blank-image-name" => {
            let color = extra.as_deref().unwrap_or("");
            validate::visible_issue(&validate::validate_blank_image(&value, color), &value)
                .to_owned()
        }
        "hex-hash" => {
            let algorithm = extra.as_deref().unwrap_or("sha256");
            validate::validate_hex_hash(&value, algorithm)
        }
        _ => String::new(),
    }
}

/// 纯内存读取浏览器可直接绘制的栅格图原始字节（不超过 24 MiB，全程零临时文件落盘）
#[tauri::command]
async fn read_image_preview_bytes(path: String) -> Result<tauri::ipc::Response, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let target = PathBuf::from(&path);
        let meta =
            std::fs::metadata(&target).map_err(|err| format!("读取图片元信息失败：{err}"))?;
        if !meta.is_file() || meta.len() == 0 || meta.len() > IMAGE_PREVIEW_MAX_BYTES {
            return Ok(Vec::new());
        }
        let bytes = std::fs::read(&target).map_err(|err| format!("读取图片字节失败：{err}"))?;
        if !is_browser_renderable_image(&bytes) {
            return Ok(Vec::new());
        }
        Ok(bytes)
    })
    .await
    .map_err(|join_err| format!("读取图片预览线程失败：{join_err}"))?
    .map(tauri::ipc::Response::new)
}

/// 魔数判断是否为浏览器原生可直接渲染的图片（PNG / JPEG / WebP / GIF / BMP）
fn is_browser_renderable_image(bytes: &[u8]) -> bool {
    let is_png = bytes.len() >= 8 && bytes[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let is_jpeg = bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF;
    let is_gif = bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a");
    let is_webp = bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP";
    let is_bmp = bytes.len() >= 2 && &bytes[..2] == b"BM";
    is_png || is_jpeg || is_gif || is_webp || is_bmp
}

/// 运行不进处理台看板的短命令（如 `info`、`burn devices`）
#[tauri::command]
async fn run_brief_command(
    state: State<'_, EngineState>,
    args: Vec<String>,
    stdin_text: Option<String>,
    working_dir: Option<String>,
) -> Result<Reply, String> {
    let tasks = state.tasks.clone();
    let task_id = state.alloc_id(BRIEF_TASK_PREFIX);
    let stdin_bytes = stdin_text.map(String::into_bytes);
    let work_dir = resolve_existing_working_dir(working_dir.as_deref());
    let redacted = format_redacted_args(&args);
    dev_log(
        "brief",
        format!("start id={task_id} cwd={work_dir:?} args=[{redacted}]"),
    );
    tauri::async_runtime::spawn_blocking(move || {
        let task = tasks.start_with_input(
            &task_id,
            &args,
            work_dir.as_deref(),
            Arc::new(|_| {}),
            stdin_bytes,
        )?;
        let reply = task.wait();
        dev_log(
            "brief",
            format!(
                "done id={task_id} exit={} err={:?}",
                reply.exit_code, reply.error_info
            ),
        );
        Ok(reply)
    })
    .await
    .map_err(|join_err| format!("执行短命令线程失败：{join_err}"))?
}

/// 启动进入处理台的长任务，并把 stderr 日志 / 进度 / 终态通过事件流推送给前端
#[tauri::command]
async fn start_task(
    app: AppHandle,
    state: State<'_, EngineState>,
    request: StartTaskRequest,
) -> Result<String, String> {
    let task_id = state.alloc_id(JOB_TASK_PREFIX);
    let tasks = state.tasks.clone();
    let emit_app = app.clone();
    let emit_id = task_id.clone();

    let sink: zpack_gui_engine::engine::Sink = Arc::new(move |event| {
        let payload = match event {
            Event::Log { time, message } => TaskEventPayload {
                task_id: emit_id.clone(),
                kind: "log",
                time,
                message: Some(message),
                percent: None,
                detail: None,
                reply: None,
            },
            Event::Progress(progress) => TaskEventPayload {
                task_id: emit_id.clone(),
                kind: "progress",
                time: None,
                message: None,
                percent: progress.percent,
                detail: Some(progress.detail),
                reply: None,
            },
            Event::Done(reply) => TaskEventPayload {
                task_id: emit_id.clone(),
                kind: "done",
                time: None,
                message: None,
                percent: None,
                detail: None,
                reply: Some((*reply).clone()),
            },
        };
        let _ = emit_app.emit(TASK_EVENT_NAME, payload);
    });

    let work_dir = resolve_existing_working_dir(request.working_dir.as_deref());
    let redacted = format_redacted_args(&request.args);
    dev_log(
        "task",
        format!(
            "start id={task_id} cwd={work_dir:?} raw_cwd={:?} args=[{redacted}]",
            request.working_dir
        ),
    );
    let stdin_bytes = request.stdin_text.map(String::into_bytes);
    let partial_archive = request
        .partial_archive
        .as_deref()
        .map(str::trim)
        .filter(|raw| !raw.is_empty())
        .map(PathBuf::from);
    let cleanup_files: Vec<PathBuf> = request
        .cleanup_files
        .unwrap_or_default()
        .into_iter()
        .map(|raw| raw.trim().to_owned())
        .filter(|raw| !raw.is_empty())
        .map(PathBuf::from)
        .collect();

    let spawned = tasks.start_with_input(
        &task_id,
        &request.args,
        work_dir.as_deref(),
        sink,
        stdin_bytes,
    )?;
    let spawned_pid = spawned.pid();

    // 在后台阻塞线程等待子进程收尾；取消时补清半成品输出文件、分卷及 7z 临时文件，并清理瞬态中间文件（如水印图）
    let done_id = task_id.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let reply = spawned.wait();
        dev_log(
            "task",
            format!(
                "done id={done_id} pid={spawned_pid} exit={} cancelled={} err={:?} data={:?}",
                reply.exit_code, reply.cancelled, reply.error_info, reply.data
            ),
        );
        if reply.cancelled
            && let Some(archive) = partial_archive
        {
            remove_partial_task_outputs(&archive, Some(spawned_pid));
        }
        for temp_path in cleanup_files {
            remove_transient_cleanup_file(&temp_path);
        }
    });

    Ok(task_id)
}

/// 启动进入处理台的串行多步长任务（严格经 `zpack` CLI 子进程契约逐步执行，任一步失败或取消自动清理半成品输出）
#[tauri::command]
async fn start_task_pipeline(
    app: AppHandle,
    state: State<'_, EngineState>,
    request: StartTaskPipelineRequest,
) -> Result<String, String> {
    if request.steps.is_empty() {
        return Err("任务步骤为空".to_owned());
    }
    if state.tasks.engine_path().is_none() {
        return Err("找不到引擎 zpack".to_owned());
    }

    let task_id = state.alloc_id(JOB_TASK_PREFIX);
    let tasks = state.tasks.clone();
    let cancel_flag = Arc::new(AtomicBool::new(false));
    {
        let mut table = state
            .pipeline_cancels
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        table.insert(task_id.clone(), Arc::clone(&cancel_flag));
    }

    let work_dir = resolve_existing_working_dir(request.working_dir.as_deref());
    dev_log(
        "pipeline",
        format!(
            "start id={task_id} steps={} cwd={work_dir:?}",
            request.steps.len()
        ),
    );
    let partial_output = request
        .partial_output
        .as_deref()
        .map(str::trim)
        .filter(|raw| !raw.is_empty())
        .map(PathBuf::from);
    let cleanup_files: Vec<PathBuf> = request
        .cleanup_files
        .unwrap_or_default()
        .into_iter()
        .map(|raw| raw.trim().to_owned())
        .filter(|raw| !raw.is_empty())
        .map(PathBuf::from)
        .collect();
    let steps = request.steps;
    let total_steps = steps.len();
    let run_id = task_id.clone();
    let emit_app = app.clone();

    tauri::async_runtime::spawn_blocking(move || {
        let mut final_reply: Option<Reply> = None;
        let mut failed_or_cancelled = false;
        let mut last_pid: Option<u32> = None;

        for (step_idx, step_args) in steps.iter().enumerate() {
            if cancel_flag.load(Ordering::SeqCst) {
                failed_or_cancelled = true;
                final_reply = Some(cancelled_pipeline_reply());
                break;
            }
            if total_steps > 1 {
                let percent = (step_idx as f64 / total_steps as f64) * 100.0;
                let _ = emit_app.emit(
                    TASK_EVENT_NAME,
                    TaskEventPayload {
                        task_id: run_id.clone(),
                        kind: "progress",
                        time: None,
                        message: None,
                        percent: Some(percent),
                        detail: Some(format!("步骤 {}/{total_steps}…", step_idx + 1)),
                        reply: None,
                    },
                );
            }

            let step_app = emit_app.clone();
            let step_emit_id = run_id.clone();
            let sink: zpack_gui_engine::engine::Sink = Arc::new(move |event| {
                let payload = match event {
                    Event::Log { time, message } => TaskEventPayload {
                        task_id: step_emit_id.clone(),
                        kind: "log",
                        time,
                        message: Some(message),
                        percent: None,
                        detail: None,
                        reply: None,
                    },
                    Event::Progress(progress) => TaskEventPayload {
                        task_id: step_emit_id.clone(),
                        kind: "progress",
                        time: None,
                        message: None,
                        percent: if total_steps > 1 {
                            None
                        } else {
                            progress.percent
                        },
                        detail: Some(if total_steps > 1 {
                            format!("步骤 {}/{total_steps} · {}", step_idx + 1, progress.detail)
                        } else {
                            progress.detail
                        }),
                        reply: None,
                    },
                    // 中间步骤不提前发 done，由流水线循环统一收尾
                    Event::Done(_) => return,
                };
                let _ = step_app.emit(TASK_EVENT_NAME, payload);
            });

            let spawned =
                match tasks.start_with_input(&run_id, step_args, work_dir.as_deref(), sink, None) {
                    Ok(task) => task,
                    Err(spawn_err) => {
                        failed_or_cancelled = true;
                        final_reply = Some(Reply {
                            exit_code: 1,
                            data: None,
                            error_info: Some(spawn_err),
                            stdout: None,
                            stdout_base64: None,
                            cancelled: false,
                        });
                        break;
                    }
                };

            last_pid = Some(spawned.pid());
            let reply = spawned.wait();
            if reply.cancelled || cancel_flag.load(Ordering::SeqCst) {
                failed_or_cancelled = true;
                final_reply = Some(Reply {
                    cancelled: true,
                    ..reply
                });
                break;
            }
            if reply.exit_code != 0 {
                failed_or_cancelled = true;
                final_reply = Some(reply);
                break;
            }
            final_reply = Some(reply);
        }

        if failed_or_cancelled && let Some(output_path) = partial_output {
            remove_partial_task_outputs(&output_path, last_pid);
        }
        for temp_path in cleanup_files {
            remove_transient_cleanup_file(&temp_path);
        }

        if let Some(state_ref) = emit_app.try_state::<EngineState>() {
            let mut table = state_ref
                .pipeline_cancels
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            table.remove(&run_id);
        }

        let done_reply = final_reply.unwrap_or_else(cancelled_pipeline_reply);
        let _ = emit_app.emit(
            TASK_EVENT_NAME,
            TaskEventPayload {
                task_id: run_id,
                kind: "done",
                time: None,
                message: None,
                percent: None,
                detail: None,
                reply: Some(done_reply),
            },
        );
    });

    Ok(task_id)
}

fn cancelled_pipeline_reply() -> Reply {
    Reply {
        exit_code: 1,
        data: None,
        error_info: Some("操作已被用户取消".to_owned()),
        stdout: None,
        stdout_base64: None,
        cancelled: true,
    }
}

/// 取消正在运行的任务
#[tauri::command]
fn cancel_task(state: State<'_, EngineState>, task_id: String) -> bool {
    let flagged = {
        let table = state
            .pipeline_cancels
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(flag) = table.get(&task_id) {
            flag.store(true, Ordering::SeqCst);
            true
        } else {
            false
        }
    };
    let killed = state.tasks.cancel(&task_id);
    flagged || killed
}

/// 登记只读 PDF 预览句柄（零落盘、不持有长时文件锁）
#[tauri::command]
fn open_pdf_stream(state: State<'_, EngineState>, path: String) -> Result<PdfStreamInfo, String> {
    let target = PathBuf::from(trim_trailing_separator(&path));
    let metadata =
        std::fs::metadata(&target).map_err(|io_err| format!("无法读取 PDF 元信息：{io_err}"))?;
    if !metadata.is_file() {
        return Err("预览目标不是普通文件".to_owned());
    }
    let serial = state.next_id.fetch_add(1, Ordering::Relaxed);
    let handle = format!("{PDF_STREAM_PREFIX}{serial}");
    let mut table = state
        .pdf_streams
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if table.len() >= PDF_STREAM_CAPACITY
        && let Some(oldest_key) = table
            .iter()
            .min_by_key(|(_, (stamp, _))| *stamp)
            .map(|(key, _)| key.clone())
    {
        table.remove(&oldest_key);
    }
    table.insert(handle.clone(), (serial, target));
    Ok(PdfStreamInfo {
        handle,
        size: metadata.len(),
    })
}

/// 按字节区间读取只读 PDF 原始二进制块（经 `tauri::ipc::Response` 零 Base64 直传内存 ArrayBuffer）
#[tauri::command]
async fn read_pdf_range(
    state: State<'_, EngineState>,
    handle: String,
    offset: u64,
    length: usize,
) -> Result<tauri::ipc::Response, String> {
    let target = {
        let table = state
            .pdf_streams
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        table
            .get(&handle)
            .map(|(_, path)| path.clone())
            .ok_or_else(|| "PDF 预览句柄无效或已关闭".to_owned())?
    };
    let capped = length.min(PDF_MAX_RANGE_BYTES);
    let bytes =
        tauri::async_runtime::spawn_blocking(move || read_file_range(&target, offset, capped))
            .await
            .map_err(|join_err| format!("读取 PDF 字节块线程失败：{join_err}"))??;
    Ok(tauri::ipc::Response::new(bytes))
}

/// 注销只读 PDF 预览句柄
#[tauri::command]
fn close_pdf_stream(state: State<'_, EngineState>, handle: String) {
    let mut table = state
        .pdf_streams
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    table.remove(&handle);
}

/// 登记只读音视频流式预览句柄（供 `<video>` 经 `zmedia` HTTP Range 协议零拷贝按块播放与拖动定位）
#[tauri::command]
fn open_media_stream(
    state: State<'_, EngineState>,
    path: String,
) -> Result<MediaStreamHandleInfo, String> {
    let normalized =
        normalize_input_path(&path).unwrap_or_else(|_| trim_trailing_separator(&path).to_owned());
    let target = PathBuf::from(normalized);
    let metadata =
        std::fs::metadata(&target).map_err(|io_err| format!("无法读取媒体文件元信息：{io_err}"))?;
    if !metadata.is_file() {
        return Err("媒体预览目标不是普通文件".to_owned());
    }
    let serial = state.next_id.fetch_add(1, Ordering::Relaxed);
    let handle = format!("{MEDIA_STREAM_PREFIX}{serial}");
    let mut table = state
        .media_streams
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if table.len() >= MEDIA_STREAM_CAPACITY
        && let Some(oldest_key) = table
            .iter()
            .min_by_key(|(_, (stamp, _))| *stamp)
            .map(|(key, _)| key.clone())
    {
        table.remove(&oldest_key);
    }
    table.insert(handle.clone(), (serial, target));
    Ok(MediaStreamHandleInfo {
        handle,
        size: metadata.len(),
    })
}

/// 注销只读音视频预览句柄
#[tauri::command]
fn close_media_stream(state: State<'_, EngineState>, handle: String) {
    let mut table = state
        .media_streams
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    table.remove(&handle);
}

/// 提取音频/视频音轨的全频段双层波形包络（外层峰值 + 内层 RMS；标准 PCM WAV 毫秒直读，零临时文件）
#[tauri::command]
async fn extract_audio_waveform(
    path: String,
    buckets: Option<usize>,
) -> Result<zpack_gui_engine::waveform::WaveformEnvelope, String> {
    let target = PathBuf::from(path);
    let requested = buckets.unwrap_or(480);
    tauri::async_runtime::spawn_blocking(move || {
        zpack_gui_engine::waveform::extract_waveform(&target, requested)
    })
    .await
    .map_err(|err| format!("等待波形提取任务失败: {err}"))?
}

/// 枚举本机已安装的所有系统字体家族（纯 Rust 标准库解析，进程级缓存）
#[tauri::command]
async fn list_system_fonts() -> Result<Vec<SystemFontEntry>, String> {
    tauri::async_runtime::spawn_blocking(fonts::list_system_fonts)
        .await
        .map_err(|join_err| format!("扫描系统字体线程失败：{join_err}"))
}

/// 开启流式 RGBA 原始帧 → 双遍最优调色板 GIF 编码会话，返回会话 ID
#[tauri::command]
async fn begin_gif_encode(
    state: State<'_, EngineState>,
    output_path: String,
    width: u32,
    height: u32,
    fps: f64,
    max_colors: Option<u32>,
    transparent_bg: bool,
) -> Result<String, String> {
    let tasks = state.tasks.clone();
    let session_id = state.alloc_id(GIF_ENCODE_PREFIX);
    let normalized = normalize_input_path(&output_path)
        .unwrap_or_else(|_| trim_trailing_separator(&output_path).to_owned());
    let target = PathBuf::from(normalized);
    let palette_colors = max_colors.unwrap_or(256).clamp(4, 256);

    let session = tauri::async_runtime::spawn_blocking(move || {
        GifEncodeSession::start(
            &tasks,
            width,
            height,
            fps,
            palette_colors,
            transparent_bg,
            target,
        )
    })
    .await
    .map_err(|join_err| format!("启动 GIF 编码线程失败：{join_err}"))??;

    let mut table = state
        .gif_sessions
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    table.insert(session_id.clone(), Arc::new(Mutex::new(Some(session))));
    Ok(session_id)
}

/// 向活跃 GIF 编码会话写入一帧或连续多帧原始 RGBA 二进制块（经 `InvokeBody::Raw` 零 JSON 开销直传）
#[tauri::command]
async fn push_gif_encode_chunk(
    state: State<'_, EngineState>,
    request: tauri::ipc::Request<'_>,
) -> Result<u32, String> {
    let session_id = request
        .headers()
        .get("x-gif-session")
        .or_else(|| request.headers().get("X-Gif-Session"))
        .and_then(|val| val.to_str().ok())
        .map(str::trim)
        .filter(|val| !val.is_empty())
        .ok_or_else(|| "缺少 x-gif-session 请求头".to_owned())?
        .to_owned();

    let raw_bytes: Vec<u8> = match request.body() {
        tauri::ipc::InvokeBody::Raw(bytes) => bytes.clone(),
        tauri::ipc::InvokeBody::Json(_) => {
            return Err("push_gif_encode_chunk 仅接收原始二进制 RGBA 帧缓冲".to_owned());
        }
    };

    let slot = {
        let table = state
            .gif_sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        table
            .get(&session_id)
            .cloned()
            .ok_or_else(|| "GIF 编码会话不存在或已结束".to_owned())?
    };

    tauri::async_runtime::spawn_blocking(move || {
        let mut guard = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let session = guard
            .as_mut()
            .ok_or_else(|| "GIF 编码会话已关闭".to_owned())?;
        session.push_rgba_bytes(&raw_bytes)
    })
    .await
    .map_err(|join_err| format!("写入 GIF 帧块线程失败：{join_err}"))?
}

/// 结束帧流写入，等待双遍调色板 GIF 编码收尾落盘并返回产物路径与字节大小
#[tauri::command]
async fn finish_gif_encode(
    state: State<'_, EngineState>,
    session_id: String,
) -> Result<GifEncodeFinishReport, String> {
    let slot = {
        let mut table = state
            .gif_sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        table
            .remove(&session_id)
            .ok_or_else(|| "GIF 编码会话不存在或已结束".to_owned())?
    };

    tauri::async_runtime::spawn_blocking(move || {
        let session_opt = {
            let mut guard = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.take()
        };
        let session = session_opt.ok_or_else(|| "GIF 编码会话已关闭".to_owned())?;
        session.finish()
    })
    .await
    .map_err(|join_err| format!("完成 GIF 编码线程失败：{join_err}"))?
}

/// 中途取消 GIF 编码会话并清理半成品文件
#[tauri::command]
async fn abort_gif_encode(state: State<'_, EngineState>, session_id: String) -> Result<(), String> {
    let slot_opt = {
        let mut table = state
            .gif_sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        table.remove(&session_id)
    };
    if let Some(slot) = slot_opt {
        let _ = tauri::async_runtime::spawn_blocking(move || {
            let session_opt = {
                let mut guard = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                guard.take()
            };
            if let Some(session) = session_opt {
                session.abort();
            }
        })
        .await;
    }
    Ok(())
}

/// 按标准库 `Path::extension` 推导音视频 HTTP 流响应 MIME 类型
fn infer_media_content_type(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|os_ext| os_ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "mkv" => "video/x-matroska",
        "ogv" => "video/ogg",
        "avi" => "video/x-msvideo",
        "ts" | "m2ts" | "mts" => "video/mp2t",
        "3gp" => "video/3gpp",
        "3g2" => "video/3gpp2",
        "flv" => "video/x-flv",
        "wmv" => "video/x-ms-wmv",
        "mpg" | "mpeg" | "vob" => "video/mpeg",
        "mp3" => "audio/mpeg",
        "m4a" | "m4r" => "audio/mp4",
        "aac" => "audio/aac",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "aiff" | "aif" => "audio/aiff",
        "caf" => "audio/x-caf",
        "wma" => "audio/x-ms-wma",
        _ => "application/octet-stream",
    }
}

/// 解析 RFC 9110 `Range: bytes=...` 请求头，支持 `START-`、`START-END` 与 `-SUFFIX` 三种字节区间
fn parse_http_byte_range(range_header: &str, file_size: u64) -> Option<Result<(u64, u64), ()>> {
    let trimmed = range_header.trim();
    if trimmed.len() <= 6 || !trimmed[..6].eq_ignore_ascii_case("bytes=") {
        return None;
    }
    let first_spec = trimmed[6..].split(',').next()?.trim();
    let (start_part, end_part) = first_spec.split_once('-')?;
    if file_size == 0 {
        return Some(Err(()));
    }
    let start_trimmed = start_part.trim();
    let end_trimmed = end_part.trim();
    if start_trimmed.is_empty() {
        let Ok(suffix_len) = end_trimmed.parse::<u64>() else {
            return Some(Err(()));
        };
        if suffix_len == 0 {
            return Some(Err(()));
        }
        let capped_suffix = suffix_len
            .min(file_size)
            .min(MEDIA_MAX_EXPLICIT_RANGE_BYTES as u64);
        return Some(Ok((file_size - capped_suffix, file_size - 1)));
    }
    let Ok(start) = start_trimmed.parse::<u64>() else {
        return Some(Err(()));
    };
    if start >= file_size {
        return Some(Err(()));
    }
    if end_trimmed.is_empty() {
        let end = start
            .saturating_add(MEDIA_OPEN_CHUNK_BYTES as u64 - 1)
            .min(file_size - 1);
        return Some(Ok((start, end)));
    }
    let Ok(requested_end) = end_trimmed.parse::<u64>() else {
        return Some(Err(()));
    };
    if requested_end < start {
        return Some(Err(()));
    }
    let end = requested_end
        .min(file_size - 1)
        .min(start.saturating_add(MEDIA_MAX_EXPLICIT_RANGE_BYTES as u64 - 1));
    Some(Ok((start, end)))
}

/// 构造 `zmedia` 自定义协议 HTTP 响应（零 `.unwrap()`）
fn build_media_http_response(
    status: u16,
    content_type: &'static str,
    content_range: Option<String>,
    content_length: u64,
    body: Vec<u8>,
) -> tauri::http::Response<Vec<u8>> {
    let mut builder = tauri::http::Response::builder()
        .status(status)
        .header("Content-Type", content_type)
        .header("Accept-Ranges", "bytes")
        .header("Content-Length", content_length.to_string())
        .header("Access-Control-Allow-Origin", "*")
        .header("Access-Control-Allow-Methods", "GET, HEAD, OPTIONS")
        .header("Access-Control-Allow-Headers", "Range, Content-Type")
        .header(
            "Access-Control-Expose-Headers",
            "Content-Range, Content-Length, Accept-Ranges",
        )
        .header("Cache-Control", "no-store");
    if let Some(range_value) = content_range {
        builder = builder.header("Content-Range", range_value);
    }
    builder
        .body(body)
        .unwrap_or_else(|_| tauri::http::Response::new(Vec::new()))
}

/// 跨平台只读分块读取：Windows 开共享模式（READ|WRITE|DELETE）且读完即关，绝不锁死用户文件
fn read_file_range(path: &Path, offset: u64, length: usize) -> Result<Vec<u8>, String> {
    if length == 0 {
        return Ok(Vec::new());
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ (1) | FILE_SHARE_WRITE (2) | FILE_SHARE_DELETE (4)
        options.share_mode(0x7);
    }
    let mut file = options
        .open(path)
        .map_err(|io_err| format!("无法打开 PDF 预览文件：{io_err}"))?;
    file.seek(SeekFrom::Start(offset))
        .map_err(|io_err| format!("定位 PDF 偏移失败：{io_err}"))?;
    let mut buffer = vec![0u8; length];
    let mut total_read = 0usize;
    while total_read < length {
        let chunk_len = file
            .read(&mut buffer[total_read..])
            .map_err(|io_err| format!("读取 PDF 字节失败：{io_err}"))?;
        if chunk_len == 0 {
            break;
        }
        total_read += chunk_len;
    }
    buffer.truncate(total_read);
    Ok(buffer)
}

/// 推导多产物命令的输出目录（如 `<父目录>/<源基名>-split` / `<自定义目录>/<源基名>-pages`），撞名自动编号
#[tauri::command]
async fn compute_dir_output(
    source_path: String,
    folder_suffix: String,
    out_dir_override: String,
) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        compute_dir_output_path(
            &source_path,
            &folder_suffix,
            &out_dir_override,
            |candidate| candidate.exists(),
        )
        .map(|path| path.to_string_lossy().into_owned())
    })
    .await
    .map_err(|join_err| format!("计算目录输出路径失败：{join_err}"))
}

/// 一源多配置（Multi-Profile）：为同一源文件一次推导多份互不撞名的目标路径
#[tauri::command]
async fn compute_multi_profile_outputs(
    source_path: String,
    suffixes: Vec<String>,
    out_dir_override: String,
) -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let mut planned: HashSet<PathBuf> = HashSet::new();
        let mut outputs: Vec<String> = Vec::with_capacity(suffixes.len());
        for suffix in &suffixes {
            let resolved = compute_suffixed_output_path(
                &source_path,
                suffix,
                &out_dir_override,
                |candidate| candidate.exists() || planned.contains(candidate),
            );
            if let Some(product) = resolved {
                planned.insert(product.clone());
                outputs.push(product.to_string_lossy().into_owned());
            } else {
                outputs.push(String::new());
            }
        }
        outputs
    })
    .await
    .map_err(|join_err| format!("计算多配置输出路径失败：{join_err}"))
}

/// 将前端内存渲染的二进制字节（如 PDF 转图片导出的 PNG/JPG/WebP）原子落盘到目标目录
#[tauri::command]
async fn save_rendered_binary_file(
    state: State<'_, EngineState>,
    output_dir: String,
    file_name_raw: String,
    bytes: Vec<u8>,
) -> Result<String, String> {
    let serial = state.next_id.fetch_add(1, Ordering::Relaxed);
    tauri::async_runtime::spawn_blocking(move || {
        let cleaned_dir = trim_trailing_separator(&output_dir).trim();
        let sanitized_name = file_name_raw.replace(['\n', '\r'], "");
        let cleaned_name = file_name(sanitized_name.trim());
        if cleaned_dir.is_empty() || cleaned_name.is_empty() {
            return Err("输出目录或文件名不能为空".to_owned());
        }
        let dir_path = PathBuf::from(cleaned_dir);
        std::fs::create_dir_all(&dir_path)
            .map_err(|io_err| format!("创建输出目录失败：{io_err}"))?;
        let final_path =
            numbered_path(&dir_path.join(cleaned_name), |candidate| candidate.exists());
        let temp_path = dir_path.join(format!(".zpack-render-{serial}.tmp"));
        if let Err(io_err) = std::fs::write(&temp_path, &bytes) {
            let _ = std::fs::remove_file(&temp_path);
            return Err(format!("写入临时文件失败：{io_err}"));
        }
        if let Err(io_err) = std::fs::rename(&temp_path, &final_path) {
            let _ = std::fs::remove_file(&temp_path);
            return Err(format!("落盘输出文件失败：{io_err}"));
        }
        Ok(final_path.to_string_lossy().into_owned())
    })
    .await
    .map_err(|join_err| format!("保存渲染文件线程失败：{join_err}"))?
}

/// 删除任务瞬态中间文件；若其父目录为 `.zpack-bake-*` 专属临时暂存夹且已排空，一并清理该空目录
fn remove_transient_cleanup_file(temp_path: &Path) {
    let _ = std::fs::remove_file(temp_path);
    if let Some(parent) = temp_path.parent()
        && parent
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(".zpack-bake-"))
    {
        let _ = std::fs::remove_dir(parent);
    }
}

/// 批量读取任意文件或文件夹的创建时间、修改时间、访问时间与只读/隐藏属性
#[tauri::command]
async fn inspect_file_meta(paths: Vec<String>) -> Result<Vec<FileMetaEntry>, String> {
    tauri::async_runtime::spawn_blocking(move || filemeta::inspect_file_meta(&paths))
        .await
        .map_err(|join_err| format!("读取文件时间属性线程失败：{join_err}"))
}

/// 批量修改文件或文件夹的时间戳与只读/隐藏属性（返回撤销快照）
#[tauri::command]
async fn apply_file_meta(plan: FileMetaApplyPlan) -> Result<FileMetaApplyReport, String> {
    tauri::async_runtime::spawn_blocking(move || filemeta::apply_file_meta(&plan))
        .await
        .map_err(|join_err| format!("写入文件时间属性线程失败：{join_err}"))?
}

/// 一键撤销上次文件时间与属性修改
#[tauri::command]
async fn restore_file_meta(
    snapshots: Vec<FileMetaUndoSnapshot>,
) -> Result<FileMetaApplyReport, String> {
    tauri::async_runtime::spawn_blocking(move || filemeta::restore_file_meta_snapshots(&snapshots))
        .await
        .map_err(|join_err| format!("撤销文件时间属性线程失败：{join_err}"))
}

/// 在输出锚点旁创建保留原文件名的瞬态烘焙暂存路径（供分割 / 拆流 / GIF / 截图先烘焙再处理，不落系统临时目录，任务结束即删）
#[tauri::command]
async fn create_transient_bake_target(
    state: State<'_, EngineState>,
    source_path: String,
    anchor_path: String,
) -> Result<String, String> {
    let serial = state.next_id.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    tauri::async_runtime::spawn_blocking(move || {
        let cleaned_source = trim_trailing_separator(&source_path).trim();
        let cleaned_anchor = trim_trailing_separator(&anchor_path).trim();
        if cleaned_source.is_empty() || cleaned_anchor.is_empty() {
            return Err("源路径或锚点路径为空".to_owned());
        }
        let base_dir = PathBuf::from(parent_dir(cleaned_anchor));
        let staging_dir = base_dir.join(format!(".zpack-bake-{pid}-{serial}"));
        std::fs::create_dir_all(&staging_dir)
            .map_err(|io_err| format!("创建烘焙暂存目录失败：{io_err}"))?;
        let leaf = file_name(cleaned_source);
        let safe_leaf = if leaf.is_empty() {
            "input.mp4".to_owned()
        } else if Path::new(leaf).extension().is_none() {
            format!("{leaf}.mp4")
        } else {
            leaf.to_owned()
        };
        Ok(staging_dir.join(safe_leaf).to_string_lossy().into_owned())
    })
    .await
    .map_err(|join_err| format!("创建烘焙暂存路径线程失败：{join_err}"))?
}

/// 剪贴板图片载入结果（含是否需要清理的瞬态文件标记）
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ClipboardImageResult {
    path: String,
    size: u64,
    is_temp: bool,
}

/// 解析应用专属剪贴板临时图片目录（应用缓存目录，退出或清空时自动移除，绝不污染系统 temp）
fn resolve_clipboard_cache_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let base = app
        .path()
        .app_cache_dir()
        .map_err(|err| format!("定位应用缓存目录失败：{err}"))?;
    let dir = base.join("clipboard");
    std::fs::create_dir_all(&dir).map_err(|err| format!("创建剪贴板缓存目录失败：{err}"))?;
    Ok(dir)
}

fn sanitize_clipboard_image_ext(raw_ext: Option<&str>) -> &'static str {
    match raw_ext
        .unwrap_or("png")
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase()
        .as_str()
    {
        "jpg" | "jpeg" => "jpg",
        "webp" => "webp",
        "bmp" => "bmp",
        "gif" => "gif",
        _ => "png",
    }
}

/// 将前端剪贴板捕获的图片字节落盘为应用缓存内瞬态文件，供识字/打码引擎直接读取（清空或退出自动删）
#[tauri::command]
async fn save_clipboard_image_temp(
    app: tauri::AppHandle,
    state: State<'_, EngineState>,
    image_bytes: Vec<u8>,
    ext: Option<String>,
) -> Result<ClipboardImageResult, String> {
    if image_bytes.is_empty() {
        return Err("剪贴板图片内容为空".to_owned());
    }
    if image_bytes.len() as u64 > IMAGE_PREVIEW_MAX_BYTES * 2 {
        return Err("剪贴板图片过大，请先保存为文件后再拖入".to_owned());
    }
    let dir = resolve_clipboard_cache_dir(&app)?;
    let serial = state.next_id.fetch_add(1, Ordering::Relaxed);
    let safe_ext = sanitize_clipboard_image_ext(ext.as_deref());
    let target = dir.join(format!("clip-{serial}.{safe_ext}"));
    let target_for_write = target.clone();
    let byte_len = image_bytes.len() as u64;
    tauri::async_runtime::spawn_blocking(move || {
        std::fs::write(&target_for_write, &image_bytes)
            .map_err(|err| format!("写入剪贴板临时图失败：{err}"))
    })
    .await
    .map_err(|err| format!("保存剪贴板临时图线程失败：{err}"))??;

    if let Ok(mut list) = state.clipboard_temp_files.lock() {
        list.push(target.clone());
    }
    Ok(ClipboardImageResult {
        path: target.to_string_lossy().into_owned(),
        size: byte_len,
        is_temp: true,
    })
}

/// 跨平台系统级全屏屏幕取色器（支持任意显示器与外部窗口，返回 `#RRGGBB` 或取消时返回 `None`）：
/// - macOS：原生 AppKit `NSColorSampler`（系统级高清放大镜圆镜）；
/// - Windows：原生 Win32 GDI `GetCursorPos` + `GetDC(NULL)` + `GetPixel`（作为 WebView2 Chromium EyeDropper 的零依赖 Rust 兜底）；
/// - Linux：XDG Desktop Portal `org.freedesktop.portal.Screenshot.PickColor`。
#[tauri::command]
async fn pick_screen_color() -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<Option<String>, String> {
        #[cfg(target_os = "macos")]
        {
            let jxa = r#"ObjC.import('AppKit');
ObjC.import('Foundation');
const sampler = $.NSColorSampler.alloc.init;
let hex = '';
let done = false;
sampler.showSamplerWithSelectionHandler((color) => {
  if (color && !color.isNil()) {
    const srgb = color.colorUsingColorSpace($.NSColorSpace.sRGBColorSpace);
    if (srgb && !srgb.isNil()) {
      const toHex = (val) => Math.max(0, Math.min(255, Math.round(val * 255))).toString(16).padStart(2, '0').toUpperCase();
      hex = '#' + toHex(srgb.redComponent) + toHex(srgb.greenComponent) + toHex(srgb.blueComponent);
    }
  }
  done = true;
});
const deadline = $.NSDate.dateWithTimeIntervalSinceNow(60);
while (!done && $.NSDate.date.compare(deadline) < 0) {
  $.NSRunLoop.currentRunLoop.runModeBeforeDate($.NSDefaultRunLoopMode, $.NSDate.dateWithTimeIntervalSinceNow(0.05));
}
hex;"#;
            let output = std::process::Command::new("/usr/bin/osascript")
                .args(["-l", "JavaScript", "-e", jxa])
                .output()
                .map_err(|err| format!("调用 macOS 原生屏幕取色器失败：{err}"))?;
            if !output.status.success() {
                return Err(format!(
                    "macOS 屏幕取色器失败：{}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ));
            }
            let hex = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if hex.len() == 7 && hex.starts_with('#') {
                return Ok(Some(hex));
            }
            Ok(None)
        }

        #[cfg(windows)]
        {
            #[repr(C)]
            struct Point {
                x: i32,
                y: i32,
            }
            const VK_LBUTTON: i32 = 0x01;
            const VK_RBUTTON: i32 = 0x02;
            const VK_ESCAPE: i32 = 0x1B;
            const CLR_INVALID: u32 = 0xFFFF_FFFF;

            #[link(name = "user32")]
            unsafe extern "system" {
                fn GetCursorPos(lp_point: *mut Point) -> i32;
                fn GetDC(hwnd: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
                fn ReleaseDC(hwnd: *mut core::ffi::c_void, hdc: *mut core::ffi::c_void) -> i32;
                fn GetAsyncKeyState(vkey: i32) -> i16;
            }
            #[link(name = "gdi32")]
            unsafe extern "system" {
                fn GetPixel(hdc: *mut core::ffi::c_void, x: i32, y: i32) -> u32;
            }

            // 先等触发点击按钮的那一下左键松开
            let start = std::time::Instant::now();
            while start.elapsed() < std::time::Duration::from_secs(2) {
                let down = unsafe { (GetAsyncKeyState(VK_LBUTTON) as u16) & 0x8000 != 0 };
                if !down {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(16));
            }

            let wait_start = std::time::Instant::now();
            while wait_start.elapsed() < std::time::Duration::from_secs(60) {
                let esc = unsafe { (GetAsyncKeyState(VK_ESCAPE) as u16) & 0x8000 != 0 };
                let rbtn = unsafe { (GetAsyncKeyState(VK_RBUTTON) as u16) & 0x8000 != 0 };
                if esc || rbtn {
                    return Ok(None);
                }
                let lbtn = unsafe { (GetAsyncKeyState(VK_LBUTTON) as u16) & 0x8000 != 0 };
                if lbtn {
                    let mut pt = Point { x: 0, y: 0 };
                    let ok = unsafe { GetCursorPos(&mut pt) != 0 };
                    if !ok {
                        return Err("无法读取当前鼠标坐标".to_owned());
                    }
                    let hdc = unsafe { GetDC(core::ptr::null_mut()) };
                    if hdc.is_null() {
                        return Err("无法访问屏幕像素上下文".to_owned());
                    }
                    let color_ref = unsafe { GetPixel(hdc, pt.x, pt.y) };
                    unsafe {
                        ReleaseDC(core::ptr::null_mut(), hdc);
                    }
                    if color_ref == CLR_INVALID {
                        return Ok(None);
                    }
                    let red = (color_ref & 0xFF) as u8;
                    let green = ((color_ref >> 8) & 0xFF) as u8;
                    let blue = ((color_ref >> 16) & 0xFF) as u8;
                    return Ok(Some(format!("#{red:02X}{green:02X}{blue:02X}")));
                }
                std::thread::sleep(std::time::Duration::from_millis(12));
            }
            Ok(None)
        }

        #[cfg(target_os = "linux")]
        {
            let py_script = r##"import subprocess, re
out = subprocess.check_output([
    "gdbus", "call", "--session",
    "--dest", "org.freedesktop.portal.Desktop",
    "--object-path", "/org/freedesktop/portal/desktop",
    "--method", "org.freedesktop.portal.Screenshot.PickColor",
    "", "{}"
], text=True, timeout=60)
m = re.search(r"([0-9.]+),\s*([0-9.]+),\s*([0-9.]+)", out)
if m:
    rgb = [max(0, min(255, round(float(x) * 255))) for x in m.groups()]
    print("#%02X%02X%02X" % tuple(rgb))"##;
            let output = std::process::Command::new("python3")
                .args(["-c", py_script])
                .output()
                .map_err(|err| format!("调用 Linux 屏幕取色器失败：{err}"))?;
            if !output.status.success() {
                return Ok(None);
            }
            let hex = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if hex.len() == 7 && hex.starts_with('#') {
                return Ok(Some(hex));
            }
            Ok(None)
        }

        #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
        {
            Ok(None)
        }
    })
    .await
    .map_err(|join_err| format!("屏幕取色线程异常：{join_err}"))?
}

/// 将纯文本 UTF-8 内容原子写入用户指定的目标文件（用于 OCR 识别结果直接导出 TXT，免重复跑引擎）
#[tauri::command]
async fn write_text_file(
    state: State<'_, EngineState>,
    path: String,
    content: String,
) -> Result<String, String> {
    write_binary_file(state, path, content.into_bytes()).await
}

/// 将任意二进制字节原子写入用户指定的精确目标路径（供二维码 PNG / SVG 另存覆盖写入）
#[tauri::command]
async fn write_binary_file(
    state: State<'_, EngineState>,
    path: String,
    bytes: Vec<u8>,
) -> Result<String, String> {
    let trimmed = path.trim().to_owned();
    if trimmed.is_empty() {
        return Err("保存路径不能为空".to_owned());
    }
    let serial = state.next_id.fetch_add(1, Ordering::Relaxed);
    tauri::async_runtime::spawn_blocking(move || {
        let target = PathBuf::from(&trimmed);
        let parent = target
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .ok_or_else(|| "无法推导目标目录".to_owned())?;
        std::fs::create_dir_all(parent).map_err(|io_err| format!("创建目标目录失败：{io_err}"))?;
        let temp_path = parent.join(format!(".zpack-write-{serial}.tmp"));
        if let Err(io_err) = std::fs::write(&temp_path, &bytes) {
            let _ = std::fs::remove_file(&temp_path);
            return Err(format!("写入临时文件失败：{io_err}"));
        }
        if let Err(io_err) = std::fs::rename(&temp_path, &target) {
            let write_fallback = std::fs::write(&target, &bytes);
            let _ = std::fs::remove_file(&temp_path);
            write_fallback
                .map_err(|fallback_err| format!("保存文件失败：{io_err} / {fallback_err}"))?;
        }
        Ok(target.to_string_lossy().into_owned())
    })
    .await
    .map_err(|join_err| format!("保存文件线程失败：{join_err}"))?
}

/// 将一张或多张二维码 PNG 字节经应用缓存瞬态目录交由 `zpack qr sheet` 排版为 A4 打印 PDF（或单卡贴合 PDF），结束即刻清理暂存目录
#[tauri::command]
#[expect(
    clippy::too_many_arguments,
    reason = "Tauri command IPC 签名与前端 invoke 参数一一对应"
)]
async fn export_qr_sheet_pdf(
    app: tauri::AppHandle,
    state: State<'_, EngineState>,
    png_pages: Vec<Vec<u8>>,
    output_pdf: String,
    cols: u32,
    rows: u32,
    cut_lines: bool,
    fit_page: bool,
) -> Result<String, String> {
    if png_pages.is_empty() {
        return Err("至少需要一张二维码图片".to_owned());
    }
    let target_pdf = output_pdf.trim().to_owned();
    if target_pdf.is_empty() {
        return Err("输出 PDF 路径不能为空".to_owned());
    }
    let base_cache = app
        .path()
        .app_cache_dir()
        .map_err(|err| format!("定位应用缓存目录失败：{err}"))?;
    let serial = state.next_id.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let staging_dir = base_cache
        .join("qr-sheet")
        .join(format!("sheet-{pid}-{serial}"));
    let tasks = state.tasks.clone();
    let task_id = state.alloc_id(BRIEF_TASK_PREFIX);

    tauri::async_runtime::spawn_blocking(move || {
        struct CleanDir(PathBuf);
        impl Drop for CleanDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        std::fs::create_dir_all(&staging_dir)
            .map_err(|err| format!("创建拼版暂存目录失败：{err}"))?;
        let _guard = CleanDir(staging_dir.clone());

        let mut args: Vec<String> = Vec::with_capacity(png_pages.len() + 8);
        args.push("qr".to_owned());
        args.push("sheet".to_owned());
        for (idx, bytes) in png_pages.iter().enumerate() {
            let item_path = staging_dir.join(format!("item-{idx:04}.png"));
            std::fs::write(&item_path, bytes)
                .map_err(|err| format!("写入拼版暂存图失败：{err}"))?;
            args.push(item_path.to_string_lossy().into_owned());
        }
        args.push(target_pdf.clone());
        args.push("--cols".to_owned());
        args.push(cols.clamp(1, 8).to_string());
        args.push("--rows".to_owned());
        args.push(rows.clamp(1, 12).to_string());
        if cut_lines {
            args.push("--cut-lines".to_owned());
        }
        if fit_page {
            args.push("--fit-page".to_owned());
        }

        let work_dir = PathBuf::from(&target_pdf)
            .parent()
            .filter(|dir| dir.is_dir())
            .map(Path::to_path_buf);
        let spawned =
            tasks.start_with_input(&task_id, &args, work_dir.as_deref(), Arc::new(|_| {}), None)?;
        let reply = spawned.wait();
        if reply.exit_code != 0 {
            return Err(reply
                .error_info
                .unwrap_or_else(|| "导出二维码 PDF 失败".to_owned()));
        }
        Ok(target_pdf)
    })
    .await
    .map_err(|join_err| format!("导出二维码 PDF 线程失败：{join_err}"))?
}

/// 取出并清空冷启动时由右键菜单 / CLI `--page` / 系统打开方式带入的启动意图（避免前端挂载前丢失事件）
#[tauri::command]
fn take_pending_launch_intent(
    app: AppHandle,
    state: State<'_, EngineState>,
) -> Option<LaunchIntent> {
    let queued = state
        .pending_launch_intent
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    if queued.is_some() {
        return queued;
    }
    app.path()
        .app_data_dir()
        .ok()
        .and_then(|dir| consume_inbox_launch_intent(&dir))
}

/// 推入或实时推送启动意图到主窗口并前置窗口（供右键菜单收件箱热唤起与 macOS `RunEvent::Opened` 复用）
fn dispatch_live_launch_intent(app_handle: &tauri::AppHandle, intent: LaunchIntent) {
    if let Some(state) = app_handle.try_state::<EngineState>() {
        *state
            .pending_launch_intent
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(intent.clone());
    }
    let _ = app_handle.emit(LAUNCH_INTENT_EVENT_NAME, &intent);
    if let Some(window) = app_handle.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// 检查右键宿主写入的收件箱意图文件，若有新任务则即时派发给前端
fn poll_inbox_launch_intent(app_handle: &tauri::AppHandle) {
    let Ok(app_data_dir) = app_handle.path().app_data_dir() else {
        return;
    };
    if let Some(intent) = consume_inbox_launch_intent(&app_data_dir) {
        dispatch_live_launch_intent(app_handle, intent);
    }
}

/// 使用系统默认应用安全打开白名单协议链接（仅允许 http / https / mailto / tel）
#[tauri::command]
async fn open_external_url(url: String) -> Result<(), String> {
    let trimmed = url.trim().to_owned();
    let lower = trimmed.to_ascii_lowercase();
    let allowed = lower.starts_with("https://")
        || lower.starts_with("http://")
        || lower.starts_with("mailto:")
        || lower.starts_with("tel:");
    if !allowed {
        return Err("仅允许打开 http / https / mailto / tel 链接".to_owned());
    }
    tauri::async_runtime::spawn_blocking(move || -> Result<(), String> {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            std::process::Command::new("rundll32.exe")
                .args(["url.dll,FileProtocolHandler", &trimmed])
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .map_err(|err| format!("打开外部链接失败：{err}"))?;
            Ok(())
        }
        #[cfg(target_os = "macos")]
        {
            std::process::Command::new("/usr/bin/open")
                .arg(&trimmed)
                .spawn()
                .map_err(|err| format!("打开外部链接失败：{err}"))?;
            Ok(())
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            std::process::Command::new("xdg-open")
                .arg(&trimmed)
                .spawn()
                .map_err(|err| format!("打开外部链接失败：{err}"))?;
            Ok(())
        }
    })
    .await
    .map_err(|join_err| format!("打开外部链接线程失败：{join_err}"))?
}

/// 清理不再使用的剪贴板瞬态临时图（仅允许删除登记在案的缓存文件）
#[tauri::command]
async fn cleanup_clipboard_image_temp(
    state: State<'_, EngineState>,
    path: String,
) -> Result<(), String> {
    let target = PathBuf::from(path.trim());
    let tracked = {
        let mut list = state
            .clipboard_temp_files
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(pos) = list.iter().position(|item| item == &target) {
            list.remove(pos);
            true
        } else {
            false
        }
    };
    if tracked {
        let _ = std::fs::remove_file(&target);
    }
    Ok(())
}

/// 读取操作系统剪贴板中的截图位图或已复制的图片文件（用于点击「粘贴剪贴板图片」按钮或文件管理器复制图片兜底）
#[tauri::command]
async fn read_os_clipboard_image_temp(
    app: tauri::AppHandle,
    state: State<'_, EngineState>,
) -> Result<Option<ClipboardImageResult>, String> {
    let dir = resolve_clipboard_cache_dir(&app)?;
    let serial = state.next_id.fetch_add(1, Ordering::Relaxed);
    let temp_png = dir.join(format!("clip-{serial}.png"));
    let temp_png_worker = temp_png.clone();

    let fetched = tauri::async_runtime::spawn_blocking(move || -> Result<Option<(PathBuf, bool)>, String> {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let escaped = temp_png_worker.to_string_lossy().replace('\'', "''");
            let script = format!(
                r#"[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
if ([System.Windows.Forms.Clipboard]::ContainsImage()) {{
  $img = [System.Windows.Forms.Clipboard]::GetImage()
  if ($null -ne $img) {{
    try {{
      $img.Save('{escaped}', [System.Drawing.Imaging.ImageFormat]::Png)
      Write-Output 'IMAGE'
      exit 0
    }} finally {{
      $img.Dispose()
    }}
  }}
}}
if ([System.Windows.Forms.Clipboard]::ContainsFileDropList()) {{
  $files = [System.Windows.Forms.Clipboard]::GetFileDropList()
  foreach ($f in $files) {{
    $ext = [System.IO.Path]::GetExtension($f).ToLowerInvariant()
    if (@('.png','.jpg','.jpeg','.webp','.bmp','.gif','.tif','.tiff','.heic','.heif','.avif','.ico','.svg') -contains $ext) {{
      Write-Output ('FILE:' + $f)
      exit 0
    }}
  }}
}}
Write-Output 'NONE'"#
            );
            let output = std::process::Command::new("powershell.exe")
                .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", &script])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .map_err(|err| format!("读取系统剪贴板失败：{err}"))?;
            let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if text == "IMAGE" && temp_png_worker.is_file() {
                return Ok(Some((temp_png_worker, true)));
            }
            if let Some(file_path) = text.strip_prefix("FILE:").map(str::trim)
                && !file_path.is_empty()
            {
                let candidate = PathBuf::from(file_path);
                if candidate.is_file() {
                    return Ok(Some((candidate, false)));
                }
            }
            Ok(None)
        }

        #[cfg(target_os = "macos")]
        {
            let escaped = temp_png_worker
                .to_string_lossy()
                .replace('\\', "\\\\")
                .replace('"', "\\\"");
            let script = format!(
                r#"try
  set pngData to the clipboard as «class PNGf»
  set fRef to open for access POSIX file "{escaped}" with write permission
  set eof of fRef to 0
  write pngData to fRef
  close access fRef
  return "IMAGE"
on error
  try
    set tifData to the clipboard as TIFF picture
    set fRef to open for access POSIX file "{escaped}.tiff" with write permission
    set eof of fRef to 0
    write tifData to fRef
    close access fRef
    return "TIFF"
  on error
    try
      set fileAlias to the clipboard as «class furl»
      return "FILE:" & (POSIX path of fileAlias)
    on error
      return "NONE"
    end try
  end try
end try"#
            );
            let output = std::process::Command::new("/usr/bin/osascript")
                .args(["-e", &script])
                .output()
                .map_err(|err| format!("读取 macOS 剪贴板失败：{err}"))?;
            let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if text == "IMAGE" && temp_png_worker.is_file() {
                return Ok(Some((temp_png_worker, true)));
            }
            if text == "TIFF" {
                let mut tiff_os = temp_png_worker.as_os_str().to_os_string();
                tiff_os.push(".tiff");
                let tiff_path = PathBuf::from(tiff_os);
                if tiff_path.is_file() {
                    let _ = std::process::Command::new("/usr/bin/sips")
                        .args(["-s", "format", "png"])
                        .arg(&tiff_path)
                        .arg("--out")
                        .arg(&temp_png_worker)
                        .output();
                    let _ = std::fs::remove_file(&tiff_path);
                    if temp_png_worker.is_file() {
                        return Ok(Some((temp_png_worker, true)));
                    }
                }
            }
            if let Some(file_path) = text.strip_prefix("FILE:").map(str::trim)
                && !file_path.is_empty()
            {
                let candidate = PathBuf::from(file_path);
                if candidate.is_file() {
                    return Ok(Some((candidate, false)));
                }
            }
            Ok(None)
        }

        #[cfg(all(unix, not(target_os = "macos")))]
        {
            if let Ok(out) = std::process::Command::new("wl-paste")
                .args(["--no-newline", "--type", "image/png"])
                .output()
                && out.status.success()
                && !out.stdout.is_empty()
            {
                std::fs::write(&temp_png_worker, &out.stdout)
                    .map_err(|err| format!("写入剪贴板临时图失败：{err}"))?;
                return Ok(Some((temp_png_worker, true)));
            }
            if let Ok(out) = std::process::Command::new("xclip")
                .args(["-selection", "clipboard", "-t", "image/png", "-o"])
                .output()
                && out.status.success()
                && !out.stdout.is_empty()
            {
                std::fs::write(&temp_png_worker, &out.stdout)
                    .map_err(|err| format!("写入剪贴板临时图失败：{err}"))?;
                return Ok(Some((temp_png_worker, true)));
            }
            Ok(None)
        }
    })
    .await
    .map_err(|err| format!("读取剪贴板线程失败：{err}"))??;

    let Some((resolved_path, is_temp)) = fetched else {
        return Ok(None);
    };
    let size = std::fs::metadata(&resolved_path)
        .map(|meta| meta.len())
        .unwrap_or(0);
    if is_temp && let Ok(mut list) = state.clipboard_temp_files.lock() {
        list.push(resolved_path.clone());
    }
    Ok(Some(ClipboardImageResult {
        path: resolved_path.to_string_lossy().into_owned(),
        size,
        is_temp,
    }))
}

/// 在锚点文件同目录写入一张瞬态水印 PNG（配合 `StartTaskRequest.cleanup_files` 在子进程结束时即刻自动删除）
#[tauri::command]
async fn create_transient_png_beside(
    state: State<'_, EngineState>,
    anchor_path: String,
    png_bytes: Vec<u8>,
) -> Result<String, String> {
    let serial = state.next_id.fetch_add(1, Ordering::Relaxed);
    tauri::async_runtime::spawn_blocking(move || {
        let cleaned = trim_trailing_separator(&anchor_path).trim();
        if cleaned.is_empty() {
            return Err("锚点路径为空".to_owned());
        }
        let dir = PathBuf::from(parent_dir(cleaned));
        let target = dir.join(format!(".zpack-wm-{serial}.png"));
        std::fs::write(&target, &png_bytes)
            .map_err(|io_err| format!("写入临时水印图失败：{io_err}"))?;
        Ok(target.to_string_lossy().into_owned())
    })
    .await
    .map_err(|join_err| format!("创建临时水印图线程失败：{join_err}"))?
}

/// 推导目录产物路径（`<目录>/<基名><后缀>`，撞名自动编号）
fn compute_dir_output_path(
    source_path: &str,
    folder_suffix: &str,
    out_dir_override: &str,
    is_taken: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let cleaned_source = trim_trailing_separator(source_path).trim();
    if cleaned_source.is_empty() {
        return None;
    }
    let stem = file_stem(cleaned_source);
    let base = if stem.is_empty() {
        "output".to_owned()
    } else {
        stem
    };
    let cleaned_dir = out_dir_override.replace(['\n', '\r'], "");
    let parent = if !cleaned_dir.trim().is_empty() {
        cleaned_dir.trim().to_owned()
    } else {
        parent_dir(cleaned_source)
    };
    let wanted = PathBuf::from(parent).join(format!("{base}{folder_suffix}"));
    Some(numbered_path(&wanted, is_taken))
}

/// 允许即将被拉起的 Windows 资源管理器窗口获得前台焦点，避免被压在应用背后静默闪任务栏
#[cfg(windows)]
fn allow_explorer_foreground() {
    /// Win32 `ASFW_ANY`：授权任意子进程/壳窗口切换至前台
    const WIN32_ASFW_ANY: u32 = u32::MAX;
    unsafe extern "system" {
        fn AllowSetForegroundWindow(dw_process_id: u32) -> i32;
    }
    // SAFETY: `AllowSetForegroundWindow(ASFW_ANY)` 无指针参数，仅授予前台焦点权限
    let _ = unsafe { AllowSetForegroundWindow(WIN32_ASFW_ANY) };
}

/// 将任意 Windows 路径（含 `\\?\` / `\\?\UNC\` 扩展路径与正斜杠混写）经 `std::path::Component` 重组为资源管理器命令行兼容的标准路径
#[cfg(windows)]
fn explorer_friendly_path(path: &Path) -> PathBuf {
    use std::path::{Component, Prefix};

    let mut rebuilt = PathBuf::new();
    let mut has_unc_prefix = false;
    for comp in path.components() {
        match comp {
            Component::Prefix(prefix) => match prefix.kind() {
                Prefix::VerbatimDisk(letter) => {
                    rebuilt.push(format!("{}:", letter as char));
                }
                Prefix::Disk(letter) => {
                    rebuilt.push(format!("{}:", letter as char));
                }
                Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                    let mut unc = OsString::from(r"\\");
                    unc.push(server);
                    let mut unc_buf = PathBuf::from(unc);
                    unc_buf.push(share);
                    rebuilt = unc_buf;
                    has_unc_prefix = true;
                }
                _ => rebuilt.push(prefix.as_os_str()),
            },
            Component::RootDir => {
                if !has_unc_prefix {
                    rebuilt.push(comp.as_os_str());
                }
            }
            _ => rebuilt.push(comp.as_os_str()),
        }
    }
    if rebuilt.as_os_str().is_empty() {
        path.to_path_buf()
    } else {
        rebuilt
    }
}

/// Windows 原生在资源管理器中打开并高亮选中目标：
/// 规避 `tauri-plugin-opener` 内部 `SHOpenFolderAndSelectItems` 吞错、COM 套间冲突及复用后台窗口不置顶问题。
#[cfg(windows)]
fn windows_reveal_path(target: &Path, open_as_folder: bool) -> Result<(), String> {
    use std::os::windows::process::CommandExt;

    let clean_path = explorer_friendly_path(target);
    let path_text = clean_path.to_string_lossy();
    if path_text.contains('"') {
        return Err(format!("路径包含非法引号字符，无法定位：{path_text}"));
    }
    allow_explorer_foreground();
    let mut cmd = std::process::Command::new("explorer.exe");
    let raw_argument = if open_as_folder {
        format!("\"{path_text}\"")
    } else {
        format!("/select,\"{path_text}\"")
    };
    cmd.raw_arg(&raw_argument);
    let child = cmd
        .spawn()
        .map_err(|spawn_err| format!("启动资源管理器失败：{spawn_err}"))?;
    dev_log(
        if open_as_folder {
            "open_folder"
        } else {
            "reveal_path"
        },
        format!("spawned explorer.exe pid={} arg={raw_argument}", child.id()),
    );
    Ok(())
}

/// 在系统文件管理器中定位并高亮目标文件 / 目录（自动解析 `smb://`、支持 `.001` 分卷首卷与卷根直开）
#[tauri::command]
fn reveal_path(app: AppHandle, path: String) -> Result<(), String> {
    dev_log("reveal_path", format!("request={path:?}"));
    let target = match resolve_reveal_target(&path) {
        Ok(resolved) => resolved,
        Err(reason) => {
            dev_log("reveal_path", format!("missing: {reason}"));
            return Err(reason);
        }
    };
    let target_text = target.to_string_lossy().into_owned();
    let is_root = is_volume_root(&target_text);
    #[cfg(windows)]
    {
        let _ = app;
        windows_reveal_path(&target, is_root)
    }
    #[cfg(not(windows))]
    {
        let result = if is_root {
            app.opener().open_path(&target_text, None::<&str>)
        } else {
            app.opener().reveal_item_in_dir(&target)
        };
        result.map_err(|open_err| {
            let msg = format!(
                "无法在文件管理器中显示路径（{}）：{open_err}",
                target.display()
            );
            dev_log("reveal_path", &msg);
            msg
        })
    }
}

/// 展开用户拖入或选中的路径列表（文件原样保留、文件夹递归展开内部普通文件并过滤系统垃圾）
#[tauri::command]
async fn collect_files_from_paths(
    paths: Vec<String>,
    recursive: bool,
) -> Result<CollectedFiles, String> {
    tauri::async_runtime::spawn_blocking(move || {
        paths::collect_files_from_paths(&paths, recursive, DEFAULT_COLLECT_MAX_FILES)
    })
    .await
    .map_err(|join_err| format!("展开文件夹失败：{join_err}"))
}

/// 解析并确保排障日志 `Debug/` 目录存在（与 CLI `debuglog.rs` 完全同源）
#[tauri::command]
async fn resolve_debug_dir(state: State<'_, EngineState>) -> Result<String, String> {
    let tasks = state.tasks.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let located = tasks.engine_path();
        resolve_debug_dir_for_engine(located.as_deref())
            .map(|dir| dir.to_string_lossy().into_owned())
            .ok_or_else(|| "无法定位或创建 Debug 日志目录".to_owned())
    })
    .await
    .map_err(|join_err| format!("定位 Debug 目录失败：{join_err}"))?
}

/// 在系统文件管理器中打开目录（自动解析 `smb://`，若误传文件路径则打开其父目录）
#[tauri::command]
fn open_folder(app: AppHandle, path: String) -> Result<(), String> {
    dev_log("open_folder", format!("request={path:?}"));
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err("无法打开目录：路径为空".to_owned());
    }
    let normalized = normalize_input_path(trimmed)
        .unwrap_or_else(|_| trim_trailing_separator(trimmed).to_owned());
    let candidate = PathBuf::from(&normalized);
    let target = if candidate.is_dir() {
        candidate
    } else if candidate.exists()
        && let Some(parent) = candidate.parent()
        && parent.is_dir()
    {
        parent.to_path_buf()
    } else {
        let msg = format!("无法打开目录（目录不存在）：{}", candidate.display());
        dev_log("open_folder", &msg);
        return Err(msg);
    };
    #[cfg(windows)]
    {
        let _ = app;
        windows_reveal_path(&target, true)
    }
    #[cfg(not(windows))]
    {
        app.opener()
            .open_path(target.to_string_lossy().into_owned(), None::<&str>)
            .map_err(|open_err| {
                let msg = format!("无法打开目录（{}）：{open_err}", target.display());
                dev_log("open_folder", &msg);
                msg
            })
    }
}

/// 路径最后一段去掉最后一个扩展名
fn file_stem(path: &str) -> String {
    let cleaned = trim_trailing_separator(path);
    let name = file_name(cleaned);
    match name.rfind('.') {
        Some(dot) => name[..dot].to_owned(),
        None => name.to_owned(),
    }
}

/// 推导压缩产物路径（与 `rust-gui` `compress::plan::output_path` 同语义；对裸卷根 / UNC 共享根默认回退到本机桌面避免写进非法 `\\server` 或自包含写回根内）
fn compute_output_path(
    inputs: &[String],
    suffix: &str,
    name_override: &str,
    out_dir_override: &str,
    is_taken: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let first = inputs.first()?;
    let normalized_first =
        normalize_input_path(first).unwrap_or_else(|_| trim_trailing_separator(first).to_owned());
    let cleaned_first = trim_trailing_separator(&normalized_first);
    let mut base = file_stem(cleaned_first);
    let cleaned_name = name_override.replace(['\n', '\r'], "");
    if !cleaned_name.trim().is_empty() {
        let override_leaf = file_name(cleaned_name.trim());
        base = file_stem(override_leaf);
    }
    if base.is_empty() {
        base = "archive".to_owned();
    }
    let cleaned_dir = out_dir_override.replace(['\n', '\r'], "");
    let parent = if !cleaned_dir.trim().is_empty() {
        normalize_input_path(cleaned_dir.trim()).unwrap_or_else(|_| cleaned_dir.trim().to_owned())
    } else if is_volume_root(cleaned_first) {
        desktop_dir().to_string_lossy().into_owned()
    } else {
        parent_dir(cleaned_first)
    };
    let wanted = PathBuf::from(parent).join(format!("{base}{suffix}"));
    Some(numbered_path(&wanted, is_taken))
}

/// 推导指定文件名的产物路径（同名自动编号 `name 2.pdf`，支持 `smb://` 输出目录覆盖）
fn compute_named_output_path(
    anchor_path: &str,
    target_name: &str,
    out_dir_override: &str,
    is_taken: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let normalized_anchor = normalize_input_path(anchor_path)
        .unwrap_or_else(|_| trim_trailing_separator(anchor_path).to_owned());
    let cleaned_anchor = trim_trailing_separator(&normalized_anchor).trim();
    let cleaned_target = file_name(target_name.replace(['\n', '\r'], "").trim()).to_owned();
    if cleaned_anchor.is_empty() || cleaned_target.is_empty() {
        return None;
    }
    let cleaned_dir = out_dir_override.replace(['\n', '\r'], "");
    let parent = if !cleaned_dir.trim().is_empty() {
        normalize_input_path(cleaned_dir.trim()).unwrap_or_else(|_| cleaned_dir.trim().to_owned())
    } else {
        parent_dir(cleaned_anchor)
    };
    let wanted = PathBuf::from(parent).join(cleaned_target);
    Some(numbered_path(&wanted, is_taken))
}

/// 推导 `<源基名><后缀>` 产物路径（同名自动编号）
fn compute_suffixed_output_path(
    source_path: &str,
    suffix: &str,
    out_dir_override: &str,
    is_taken: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let cleaned_source = trim_trailing_separator(source_path).trim();
    if cleaned_source.is_empty() {
        return None;
    }
    let stem = file_stem(cleaned_source);
    let base = if stem.is_empty() {
        "document".to_owned()
    } else {
        stem
    };
    compute_named_output_path(
        cleaned_source,
        &format!("{base}{suffix}"),
        out_dir_override,
        is_taken,
    )
}

/// 纯路径逻辑：推导 RSA 密钥对前缀与公私钥目标路径，检查撞名
fn plan_keypair_paths(
    name: &str,
    out_dir_override: &str,
    default_dir: &Path,
    is_taken: impl Fn(&Path) -> bool,
) -> KeypairPlan {
    let raw_name = name.replace(['\n', '\r'], "");
    let cleaned_name = file_name(raw_name.trim());
    let prefix_name = if cleaned_name.is_empty() {
        DEFAULT_KEYPAIR_PREFIX.to_owned()
    } else {
        cleaned_name.to_owned()
    };
    let cleaned_dir = out_dir_override.replace(['\n', '\r'], "");
    let target_dir = if cleaned_dir.trim().is_empty() {
        default_dir.to_path_buf()
    } else {
        PathBuf::from(resolve_beside(
            cleaned_dir.trim(),
            &default_dir.to_string_lossy(),
        ))
    };
    let prefix_path = target_dir.join(&prefix_name);
    let public_path = target_dir.join(format!("{prefix_name}{PUBLIC_KEY_SUFFIX}"));
    let private_path = target_dir.join(format!("{prefix_name}{PRIVATE_KEY_SUFFIX}"));
    let conflict_path = [&private_path, &public_path]
        .into_iter()
        .find(|candidate| is_taken(candidate))
        .map(|candidate| candidate.to_string_lossy().into_owned());
    KeypairPlan {
        prefix: prefix_path.to_string_lossy().into_owned(),
        public_path: public_path.to_string_lossy().into_owned(),
        private_path: private_path.to_string_lossy().into_owned(),
        conflict_path,
    }
}

/// 纯路径逻辑：推导加密 / 解密文件输出路径（解密剥离 `.enc` 并在同目录冲突时自动编号）
fn compute_cipher_output_path(
    source_path: &str,
    direction: &str,
    out_dir_override: &str,
    is_taken: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let cleaned_source = trim_trailing_separator(source_path).trim();
    if cleaned_source.is_empty() {
        return None;
    }
    let leaf = file_name(cleaned_source);
    if leaf.is_empty() {
        return None;
    }
    let target_name = if direction == "encrypt" {
        format!("{leaf}{CIPHER_ENCRYPTED_SUFFIX}")
    } else if leaf.len() > CIPHER_ENCRYPTED_SUFFIX.len()
        && leaf[leaf.len() - CIPHER_ENCRYPTED_SUFFIX.len()..]
            .eq_ignore_ascii_case(CIPHER_ENCRYPTED_SUFFIX)
    {
        leaf[..leaf.len() - CIPHER_ENCRYPTED_SUFFIX.len()].to_owned()
    } else {
        format!("{leaf}{CIPHER_DECRYPTED_SUFFIX}")
    };
    compute_named_output_path(cleaned_source, &target_name, out_dir_override, is_taken)
}

/// 纯路径逻辑：推导文件 Base64 编码 / 解码输出路径
fn compute_base64_output_path(
    source_path: &str,
    direction: &str,
    out_dir_override: &str,
    is_taken: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let cleaned_source = trim_trailing_separator(source_path).trim();
    if cleaned_source.is_empty() {
        return None;
    }
    let leaf = file_name(cleaned_source);
    if leaf.is_empty() {
        return None;
    }
    let target_name = if direction == "encode" {
        format!("{leaf}{BASE64_ENCODED_SUFFIX}")
    } else if leaf.len() > BASE64_ENCODED_SUFFIX.len()
        && leaf[leaf.len() - BASE64_ENCODED_SUFFIX.len()..]
            .eq_ignore_ascii_case(BASE64_ENCODED_SUFFIX)
    {
        leaf[..leaf.len() - BASE64_ENCODED_SUFFIX.len()].to_owned()
    } else if leaf.len() > 4 && leaf[leaf.len() - 4..].eq_ignore_ascii_case(".b64") {
        leaf[..leaf.len() - 4].to_owned()
    } else {
        format!("{leaf}{BASE64_DECODED_SUFFIX}")
    };
    compute_named_output_path(cleaned_source, &target_name, out_dir_override, is_taken)
}

/// 统计 `.001` 分卷集的连续卷数
fn count_volumes(path: &str) -> usize {
    let Some(base) = path.strip_suffix(FIRST_VOLUME_SUFFIX) else {
        return 1;
    };
    let dir = parent_dir(base);
    let stem = file_name(base);
    let mut volumes = 0;
    let mut index = 1;
    while Path::new(&dir).join(format!("{stem}.{index:03}")).exists() {
        volumes += 1;
        index += 1;
    }
    volumes.max(1)
}

#[cfg(all(debug_assertions, target_os = "macos"))]
/// 开发期 macOS 裸可执行文件缺少 `.app/Info.plist`，显式用 1024px PNG 写入 `NSApplication` 图标并刷新 `dockTile`，
/// 确保程序坞与 `⌘Tab` 稳定展示应用图标（`tauri build` 打包态由 `.app/Contents/Resources/icon.icns` 接管）。
fn apply_macos_dev_dock_icon() {
    use std::ffi::{c_char, c_void};

    /// 1024×1024 品牌 PNG 图标字节（仅 debug 态编译）
    const DEV_DOCK_ICON_PNG: &[u8] = include_bytes!("../icons/icon.png");

    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        fn objc_msgSend();
    }

    type MsgId = unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void;
    type MsgIdBytesLen =
        unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_void, usize) -> *mut c_void;
    type MsgIdArg = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void;
    type MsgVoid = unsafe extern "C" fn(*mut c_void, *mut c_void);
    type MsgVoidArg = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void);

    // SAFETY: 在主线程调用标准 AppKit/Foundation 非变参 ObjC 选择器，严格按签名转型 `objc_msgSend`
    unsafe {
        let send_id: MsgId = std::mem::transmute(objc_msgSend as *const ());
        let send_id_bytes_len: MsgIdBytesLen = std::mem::transmute(objc_msgSend as *const ());
        let send_id_arg: MsgIdArg = std::mem::transmute(objc_msgSend as *const ());
        let send_void: MsgVoid = std::mem::transmute(objc_msgSend as *const ());
        let send_void_arg: MsgVoidArg = std::mem::transmute(objc_msgSend as *const ());

        let ns_app_cls = objc_getClass(c"NSApplication".as_ptr());
        let ns_data_cls = objc_getClass(c"NSData".as_ptr());
        let ns_image_cls = objc_getClass(c"NSImage".as_ptr());
        if ns_app_cls.is_null() || ns_data_cls.is_null() || ns_image_cls.is_null() {
            return;
        }

        let shared_app = send_id(ns_app_cls, sel_registerName(c"sharedApplication".as_ptr()));
        if shared_app.is_null() {
            return;
        }

        let data = send_id_bytes_len(
            ns_data_cls,
            sel_registerName(c"dataWithBytes:length:".as_ptr()),
            DEV_DOCK_ICON_PNG.as_ptr().cast::<c_void>(),
            DEV_DOCK_ICON_PNG.len(),
        );
        if data.is_null() {
            return;
        }

        let alloc_img = send_id(ns_image_cls, sel_registerName(c"alloc".as_ptr()));
        let image = send_id_arg(alloc_img, sel_registerName(c"initWithData:".as_ptr()), data);
        if image.is_null() {
            return;
        }

        send_void_arg(
            shared_app,
            sel_registerName(c"setApplicationIconImage:".as_ptr()),
            image,
        );
        let dock_tile = send_id(shared_app, sel_registerName(c"dockTile".as_ptr()));
        if !dock_tile.is_null() {
            send_void(dock_tile, sel_registerName(c"display".as_ptr()));
        }
        send_void(image, sel_registerName(c"release".as_ptr()));
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(EngineState::new())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .register_asynchronous_uri_scheme_protocol("zmedia", |ctx, request, responder| {
            let method = request.method().as_str().to_ascii_uppercase();
            if method == "OPTIONS" {
                responder.respond(build_media_http_response(
                    204,
                    "text/plain",
                    None,
                    0,
                    Vec::new(),
                ));
                return;
            }
            let handle = request
                .uri()
                .path()
                .split('/')
                .find(|segment| !segment.is_empty())
                .unwrap_or("")
                .to_owned();
            let target_opt = {
                let state = ctx.app_handle().state::<EngineState>();
                let table = state
                    .media_streams
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                table.get(&handle).map(|(_, path)| path.clone())
            };
            let Some(target_path) = target_opt else {
                responder.respond(build_media_http_response(
                    404,
                    "text/plain; charset=utf-8",
                    None,
                    0,
                    Vec::new(),
                ));
                return;
            };
            let range_header = request
                .headers()
                .get("range")
                .or_else(|| request.headers().get("Range"))
                .and_then(|val| val.to_str().ok())
                .map(str::to_owned);
            let is_head = method == "HEAD";

            tauri::async_runtime::spawn_blocking(move || {
                let Ok(metadata) = std::fs::metadata(&target_path) else {
                    responder.respond(build_media_http_response(
                        404,
                        "text/plain; charset=utf-8",
                        None,
                        0,
                        Vec::new(),
                    ));
                    return;
                };
                let file_size = metadata.len();
                let content_type = infer_media_content_type(&target_path);

                if let Some(parsed_range) = range_header
                    .as_deref()
                    .and_then(|hdr| parse_http_byte_range(hdr, file_size))
                {
                    let Ok((start, end)) = parsed_range else {
                        responder.respond(build_media_http_response(
                            416,
                            content_type,
                            Some(format!("bytes */{file_size}")),
                            0,
                            Vec::new(),
                        ));
                        return;
                    };
                    let length_u64 = end - start + 1;
                    let content_range = Some(format!("bytes {start}-{end}/{file_size}"));
                    if is_head {
                        responder.respond(build_media_http_response(
                            206,
                            content_type,
                            content_range,
                            length_u64,
                            Vec::new(),
                        ));
                        return;
                    }
                    match read_file_range(&target_path, start, length_u64 as usize) {
                        Ok(bytes) => {
                            let actual_len = bytes.len() as u64;
                            let actual_end = if actual_len > 0 {
                                start + actual_len - 1
                            } else {
                                start
                            };
                            responder.respond(build_media_http_response(
                                206,
                                content_type,
                                Some(format!("bytes {start}-{actual_end}/{file_size}")),
                                actual_len,
                                bytes,
                            ));
                        }
                        Err(_) => {
                            responder.respond(build_media_http_response(
                                500,
                                "text/plain; charset=utf-8",
                                None,
                                0,
                                Vec::new(),
                            ));
                        }
                    }
                    return;
                }

                if is_head || file_size == 0 {
                    responder.respond(build_media_http_response(
                        200,
                        content_type,
                        None,
                        file_size,
                        Vec::new(),
                    ));
                    return;
                }

                if file_size <= MEDIA_MAX_UNRANGED_BYTES {
                    match read_file_range(&target_path, 0, file_size as usize) {
                        Ok(bytes) => {
                            let actual_len = bytes.len() as u64;
                            responder.respond(build_media_http_response(
                                200,
                                content_type,
                                None,
                                actual_len,
                                bytes,
                            ));
                        }
                        Err(_) => {
                            responder.respond(build_media_http_response(
                                500,
                                "text/plain; charset=utf-8",
                                None,
                                0,
                                Vec::new(),
                            ));
                        }
                    }
                } else {
                    let chunk_len = MEDIA_OPEN_CHUNK_BYTES.min(file_size as usize);
                    match read_file_range(&target_path, 0, chunk_len) {
                        Ok(bytes) => {
                            let actual_len = bytes.len() as u64;
                            let actual_end = actual_len.saturating_sub(1);
                            responder.respond(build_media_http_response(
                                206,
                                content_type,
                                Some(format!("bytes 0-{actual_end}/{file_size}")),
                                actual_len,
                                bytes,
                            ));
                        }
                        Err(_) => {
                            responder.respond(build_media_http_response(
                                500,
                                "text/plain; charset=utf-8",
                                None,
                                0,
                                Vec::new(),
                            ));
                        }
                    }
                }
            });
        })
        .setup(|app| {
            if let Ok(app_data_dir) = app.path().app_data_dir()
                && let Some(state) = app.try_state::<EngineState>()
            {
                let mut slot = state
                    .pending_launch_intent
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if slot.is_none() {
                    *slot = consume_inbox_launch_intent(&app_data_dir);
                }
            }
            #[cfg(target_os = "macos")]
            {
                app.set_activation_policy(tauri::ActivationPolicy::Regular);
                #[cfg(debug_assertions)]
                apply_macos_dev_dock_icon();
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.set_decorations(true);
                    let _ = window.set_title_bar_style(tauri::TitleBarStyle::Overlay);
                    // 触发 tao 立即重算并应用 `trafficLightPosition`（`decorations: false -> true` 切换不会自动触发重算）
                    let _ = window.set_title("zpack");
                }
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            engine_info,
            measure_paths,
            collect_files_from_paths,
            resolve_debug_dir,
            inspect_file_meta,
            apply_file_meta,
            restore_file_meta,
            inspect_storage_location,
            inspect_disc_media,
            compute_compress_output,
            compute_named_output,
            compute_suffixed_output,
            compute_batch_suffixed_outputs,
            compute_dir_output,
            compute_multi_profile_outputs,
            save_rendered_binary_file,
            pick_screen_color,
            write_text_file,
            write_binary_file,
            export_qr_sheet_pdf,
            open_external_url,
            take_pending_launch_intent,
            create_transient_bake_target,
            create_transient_png_beside,
            save_clipboard_image_temp,
            cleanup_clipboard_image_temp,
            read_os_clipboard_image_temp,
            compute_new_image_output,
            compute_keypair_plan,
            compute_cipher_output,
            compute_base64_output,
            count_archive_volumes,
            validate_volume_size,
            validate_pages_spec,
            validate_page_dimension,
            validate_media_field,
            resolve_parent_dir,
            resolve_desktop_dir,
            read_image_preview_bytes,
            run_brief_command,
            start_task,
            start_task_pipeline,
            cancel_task,
            open_pdf_stream,
            read_pdf_range,
            close_pdf_stream,
            open_media_stream,
            close_media_stream,
            extract_audio_waveform,
            list_system_fonts,
            begin_gif_encode,
            push_gif_encode_chunk,
            finish_gif_encode,
            abort_gif_encode,
            reveal_path,
            open_folder,
        ])
        .build(tauri::generate_context!())
        .expect("构建 zpack Tauri 2 应用失败")
        .run({
            #[cfg(all(debug_assertions, target_os = "macos"))]
            let dock_icon_refreshed = std::sync::atomic::AtomicBool::new(false);
            move |app_handle, event| {
                if let tauri::RunEvent::WindowEvent {
                    event: tauri::WindowEvent::Focused(true),
                    ..
                } = &event
                {
                    poll_inbox_launch_intent(app_handle);
                }
                #[cfg(target_os = "macos")]
                if let tauri::RunEvent::Reopen {
                    has_visible_windows,
                    ..
                } = &event
                {
                    if !has_visible_windows
                        && let Some(window) = app_handle.get_webview_window("main")
                    {
                        let _ = window.unminimize();
                        let _ = window.show();
                        let _ = window.set_focus();
                    }
                    poll_inbox_launch_intent(app_handle);
                }
                #[cfg(target_os = "macos")]
                if let tauri::RunEvent::Opened { urls } = &event {
                    let opened_paths: Vec<String> = urls
                        .iter()
                        .filter_map(|url| url.to_file_path().ok())
                        .map(|path| path.to_string_lossy().into_owned())
                        .filter(|path| !path.is_empty())
                        .collect();
                    if !opened_paths.is_empty() {
                        dispatch_live_launch_intent(
                            app_handle,
                            LaunchIntent {
                                page_id: None,
                                hash_mode: None,
                                paths: opened_paths,
                            },
                        );
                    }
                }
                #[cfg(all(debug_assertions, target_os = "macos"))]
                match event {
                    tauri::RunEvent::Ready => {
                        let _ = app_handle.set_activation_policy(tauri::ActivationPolicy::Regular);
                        apply_macos_dev_dock_icon();
                    }
                    tauri::RunEvent::MainEventsCleared
                        if !dock_icon_refreshed.swap(true, std::sync::atomic::Ordering::AcqRel) =>
                    {
                        apply_macos_dev_dock_icon();
                    }
                    _ => {}
                }
                if matches!(
                    event,
                    tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit
                ) && let Some(state) = app_handle.try_state::<EngineState>()
                {
                    let gif_slots: Vec<Arc<Mutex<Option<GifEncodeSession>>>> = {
                        let mut gif_table = state
                            .gif_sessions
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        gif_table.drain().map(|(_, slot)| slot).collect()
                    };
                    let clip_files: Vec<PathBuf> = {
                        let mut clip_table = state
                            .clipboard_temp_files
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        std::mem::take(&mut *clip_table)
                    };
                    for clip_path in clip_files {
                        let _ = std::fs::remove_file(clip_path);
                    }
                    for slot in gif_slots {
                        if let Some(session) = slot
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .take()
                        {
                            session.abort();
                        }
                    }
                    let table = state
                        .pipeline_cancels
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    for flag in table.values() {
                        flag.store(true, Ordering::SeqCst);
                    }
                    drop(table);
                    state.tasks.cancel_all();
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_output_path_handles_overrides_and_collisions() {
        let demo_dir = std::env::temp_dir().join("zpack-demo-dir");
        let export_dir = std::env::temp_dir().join("zpack-exports");
        let report_input = demo_dir.join("report.xlsx").to_string_lossy().into_owned();
        let inputs = vec![report_input];
        let free = |_: &Path| false;
        let out = compute_output_path(&inputs, ".zip", "", "", free).expect("应推导路径");
        assert_eq!(out, demo_dir.join("report.zip"));

        let out_custom = compute_output_path(
            &inputs,
            ".7z",
            "季度汇总.zip",
            &export_dir.to_string_lossy(),
            free,
        )
        .expect("应使用覆盖名与目录");
        assert_eq!(out_custom, export_dir.join("季度汇总.7z"));

        let taken_once = |candidate: &Path| {
            candidate
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name == "report.zip")
        };
        let numbered =
            compute_output_path(&inputs, ".zip", "", "", taken_once).expect("冲突应加序号");
        assert_eq!(numbered, demo_dir.join("report 2.zip"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_unc_and_drive_output_paths() {
        let free = |_: &Path| false;
        let unc_sub = vec![r"\\nas\share\quarter.xlsx".to_owned()];
        let out_unc_sub = compute_output_path(&unc_sub, ".zip", "", "", free).expect("UNC 子文件");
        assert_eq!(
            out_unc_sub,
            PathBuf::from(r"\\nas\share").join("quarter.zip")
        );

        let unc_root = vec![r"\\nas\share\".to_owned()];
        let out_unc_root =
            compute_output_path(&unc_root, ".zip", "", "", free).expect("UNC 共享根回退桌面");
        assert_eq!(out_unc_root, desktop_dir().join("share.zip"));

        let drive_root = vec![r"D:\".to_owned()];
        let out_drive_root =
            compute_output_path(&drive_root, ".zip", "", "", free).expect("盘符根回退桌面");
        assert_eq!(out_drive_root, desktop_dir().join("archive.zip"));

        assert_eq!(
            explorer_friendly_path(Path::new(r"\\?\D:\ProgramData\测试.zip")),
            PathBuf::from(r"D:\ProgramData\测试.zip")
        );
        assert_eq!(
            explorer_friendly_path(Path::new("D:/ProgramData/Bandicam/测试.zip")),
            PathBuf::from(r"D:\ProgramData\Bandicam\测试.zip")
        );
        assert_eq!(
            explorer_friendly_path(Path::new(r"\\?\UNC\nas\share\测试.zip")),
            PathBuf::from(r"\\nas\share\测试.zip")
        );
    }

    #[test]
    fn count_volumes_handles_non_split_paths() {
        let archive = std::env::temp_dir().join("demo.zip");
        assert_eq!(count_volumes(&archive.to_string_lossy()), 1);
    }

    #[test]
    fn named_and_suffixed_outputs_follow_parent_and_numbering() {
        let docs_dir = std::env::temp_dir().join("zpack-docs");
        let out_dir = std::env::temp_dir().join("zpack-out");
        let free = |_: &Path| false;
        let merged = compute_named_output_path(
            &docs_dir.join("chapter1.pdf").to_string_lossy(),
            "合并文档.pdf",
            "",
            free,
        )
        .expect("应生成合并路径");
        assert_eq!(merged, docs_dir.join("合并文档.pdf"));

        let extracted = compute_suffixed_output_path(
            &docs_dir.join("合同.pdf").to_string_lossy(),
            "-extract.pdf",
            &out_dir.to_string_lossy(),
            |candidate| {
                candidate
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name == "合同-extract.pdf")
            },
        )
        .expect("应自动编号避免覆盖");
        assert_eq!(extracted, out_dir.join("合同-extract 2.pdf"));
    }

    #[test]
    fn read_file_range_reads_middle_and_clamps_eof() {
        let scratch_dir =
            std::env::temp_dir().join(format!("zpack-tauri-range-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&scratch_dir);
        let sample = scratch_dir.join("sample.bin");
        std::fs::write(&sample, b"0123456789abcdef").expect("写测试样本");

        let middle = read_file_range(&sample, 4, 6).expect("读中间段");
        assert_eq!(middle, b"456789");

        let tail = read_file_range(&sample, 12, 100).expect("读越尾截断");
        assert_eq!(tail, b"cdef");

        let empty = read_file_range(&sample, 0, 0).expect("零长读");
        assert!(empty.is_empty());

        let _ = std::fs::remove_dir_all(&scratch_dir);
    }

    #[test]
    fn http_byte_range_parser_covers_open_explicit_and_suffix_ranges() {
        let total = 10 * 1024 * 1024_u64;
        assert_eq!(parse_http_byte_range("bytes=0-1", total), Some(Ok((0, 1))));
        assert_eq!(
            parse_http_byte_range("bytes=100-499", total),
            Some(Ok((100, 499)))
        );
        assert_eq!(
            parse_http_byte_range("bytes=0-", total),
            Some(Ok((0, MEDIA_OPEN_CHUNK_BYTES as u64 - 1)))
        );
        assert_eq!(
            parse_http_byte_range("bytes=-1024", total),
            Some(Ok((total - 1024, total - 1)))
        );
        assert_eq!(
            parse_http_byte_range(&format!("bytes={total}-"), total),
            Some(Err(()))
        );
        assert_eq!(parse_http_byte_range("bytes=500-200", total), Some(Err(())));
        assert_eq!(parse_http_byte_range("items=0-10", total), None);
    }

    #[test]
    fn keypair_cipher_and_base64_path_planners_avoid_collisions() {
        let desktop = std::env::temp_dir().join("zpack-desktop");
        let secrets_dir = std::env::temp_dir().join("zpack-secrets");
        let data_dir = std::env::temp_dir().join("zpack-data");
        let video_dir = std::env::temp_dir().join("zpack-video");

        let plan = plan_keypair_paths("", "", &desktop, |candidate| {
            candidate
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name == "keypair_private.pem")
        });
        assert_eq!(plan.prefix, desktop.join("keypair").to_string_lossy());
        assert_eq!(
            plan.conflict_path.as_deref(),
            Some(
                desktop
                    .join("keypair_private.pem")
                    .to_string_lossy()
                    .as_ref()
            )
        );

        let encrypted = compute_cipher_output_path(
            &secrets_dir.join("contract.pdf").to_string_lossy(),
            "encrypt",
            "",
            |_| false,
        )
        .expect("应生成 .enc 路径");
        assert_eq!(encrypted, secrets_dir.join("contract.pdf.enc"));

        let decrypted = compute_cipher_output_path(
            &secrets_dir.join("contract.pdf.enc").to_string_lossy(),
            "decrypt",
            "",
            |candidate| {
                candidate
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name == "contract.pdf")
            },
        )
        .expect("解密撞名应自动编号");
        assert_eq!(decrypted, secrets_dir.join("contract 2.pdf"));

        let decoded = compute_base64_output_path(
            &data_dir.join("logo.png.b64.txt").to_string_lossy(),
            "decode",
            "",
            |_| false,
        )
        .expect("解码应剥离 .b64.txt");
        assert_eq!(decoded, data_dir.join("logo.png"));

        let split_dir = compute_dir_output_path(
            &video_dir.join("demo.mp4").to_string_lossy(),
            "-split",
            "",
            |_| false,
        )
        .expect("应生成分片目录路径");
        assert_eq!(split_dir, video_dir.join("demo-split"));
    }

    #[test]
    fn reveal_target_working_dir_and_log_redaction() {
        let scratch =
            std::env::temp_dir().join(format!("zpack-tauri-reveal-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(&scratch).expect("建测试目录");

        let direct_file = scratch.join("done.pdf");
        std::fs::write(&direct_file, b"ok").expect("写直接文件");
        assert_eq!(
            resolve_reveal_target(&direct_file.to_string_lossy()).expect("应直接命中"),
            direct_file
        );

        let split_base = scratch.join("archive.zip");
        let split_first = scratch.join("archive.zip.001");
        std::fs::write(&split_first, b"vol1").expect("写分卷首卷");
        assert_eq!(
            resolve_reveal_target(&split_base.to_string_lossy()).expect("应回退到分卷首卷"),
            split_first
        );

        let missing = scratch.join("gone.zip");
        let err = resolve_reveal_target(&missing.to_string_lossy()).expect_err("不存在应报错");
        assert!(err.contains("gone.zip"), "报错应包含具体缺失路径：{err}");

        let future_subdir = scratch.join("not-created-yet").join("nested");
        assert_eq!(
            resolve_existing_working_dir(Some(&future_subdir.to_string_lossy())),
            Some(scratch.clone()),
            "尚未创建的工作目录应回溯至最近已存在祖先目录"
        );

        let redacted = format_redacted_args(&[
            "compress".to_owned(),
            "a.txt".to_owned(),
            "--password".to_owned(),
            "s3cr3t".to_owned(),
            "--password=inline".to_owned(),
        ]);
        assert!(!redacted.contains("s3cr3t") && !redacted.contains("inline"));
        assert!(redacted.contains("--password ***") && redacted.contains("--password=***"));

        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn launch_intent_arg_parsing_handles_page_hash_mode_and_double_dash() {
        assert_eq!(parse_launch_intent_from_args(&[]), None);
        assert_eq!(
            parse_launch_intent_from_args(&["-psn_0_12345".to_owned()]),
            None
        );

        let pdf_launch = parse_launch_intent_from_args(&[
            "--page".to_owned(),
            "pdf-edit".to_owned(),
            "--".to_owned(),
            "-odd.pdf".to_owned(),
        ])
        .expect("应解析出页面与路径");
        assert_eq!(pdf_launch.page_id.as_deref(), Some("pdf-edit"));
        assert_eq!(pdf_launch.hash_mode, None);
        assert_eq!(pdf_launch.paths, vec!["-odd.pdf".to_owned()]);

        let manifest_launch = parse_launch_intent_from_args(&[
            "--page=hash".to_owned(),
            "--hash-mode=manifest".to_owned(),
            "SHA256SUMS".to_owned(),
        ])
        .expect("应解析出内联参数");
        assert_eq!(manifest_launch.page_id.as_deref(), Some("hash"));
        assert_eq!(manifest_launch.hash_mode.as_deref(), Some("manifest"));
        assert_eq!(manifest_launch.paths, vec!["SHA256SUMS".to_owned()]);

        let bare_files =
            parse_launch_intent_from_args(&["-psn_0_98765".to_owned(), "demo.zip".to_owned()])
                .expect("裸路径应进万能入口");
        assert_eq!(bare_files.page_id, None);
        assert_eq!(bare_files.paths, vec!["demo.zip".to_owned()]);

        let scratch =
            std::env::temp_dir().join(format!("zpack-tauri-inbox-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(&scratch).expect("建收件箱测试目录");
        let inbox = scratch.join(LAUNCH_INTENT_INBOX_FILE);
        std::fs::write(
            &inbox,
            r#"{"pageId":"pdf-edit","hashMode":null,"paths":["/Users/test/a.pdf"]}"#,
        )
        .expect("写收件箱意图");
        let consumed = consume_inbox_launch_intent(&scratch).expect("首次应消费成功");
        assert_eq!(consumed.page_id.as_deref(), Some("pdf-edit"));
        assert_eq!(consumed.paths, vec!["/Users/test/a.pdf".to_owned()]);
        assert!(!inbox.exists(), "消费后收件箱文件应立即清理");
        assert_eq!(
            consume_inbox_launch_intent(&scratch),
            None,
            "二次消费必须为空"
        );
        let _ = std::fs::remove_dir_all(&scratch);
    }
}
