//! zpack Tauri 2 桌面壳后端：零业务逻辑，只做引擎子进程桥接、文件系统只读查询与原生系统动作。
//!
//! 严格遵守分层铁律：不链接 `rust-core`，一切业务经 `zpack` CLI 子进程 + stdout JSON 信封完成。

use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_opener::OpenerExt;

use zpack_gui_engine::engine::{Event, Reply, Tasks};
use zpack_gui_engine::paths::{
    self, PathInfo, StorageLocationInfo, desktop_dir, file_name, is_volume_root,
    normalize_input_path, numbered_path, parent_dir, remove_archive_and_volumes, resolve_beside,
    trim_trailing_separator,
};
use zpack_gui_engine::validate;

/// 推送任务实时日志、进度与终态的事件通道名
const TASK_EVENT_NAME: &str = "zpack://task-event";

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

/// 全局引擎进程管理器、单调递增序号、多步流水线取消标记与只读 PDF 内存预览句柄表
struct EngineState {
    tasks: Tasks,
    next_id: AtomicU64,
    pdf_streams: Mutex<HashMap<String, (u64, PathBuf)>>,
    pipeline_cancels: Mutex<HashMap<String, Arc<AtomicBool>>>,
}

impl EngineState {
    fn new() -> Self {
        Self {
            tasks: Tasks::new(),
            next_id: AtomicU64::new(1),
            pdf_streams: Mutex::new(HashMap::new()),
            pipeline_cancels: Mutex::new(HashMap::new()),
        }
    }

    fn alloc_id(&self, prefix: &str) -> String {
        let serial = self.next_id.fetch_add(1, Ordering::Relaxed);
        format!("{prefix}{serial}")
    }
}

/// 打开只读 PDF 预览流返回的元信息（仅句柄与总字节数，全程不写磁盘）
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PdfStreamInfo {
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
        let path_text = located.as_ref().map(|item| item.to_string_lossy().into_owned());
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

/// 按与引擎一致的规则推导压缩输出路径（自动处理同名编号 `name 2.zip`）
#[tauri::command]
async fn compute_compress_output(
    inputs: Vec<String>,
    suffix: String,
    name_override: String,
    out_dir_override: String,
) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        compute_output_path(&inputs, &suffix, &name_override, &out_dir_override, |path| {
            path.exists()
        })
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
            let resolved = compute_suffixed_output_path(
                source,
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
        "media-target" => validate::visible_issue(&validate::validate_media_target(&value), &value).to_owned(),
        "bitrate" => validate::validate_bitrate(&value),
        "sample-rate" => validate::validate_sample_rate(&value),
        "image-target" => validate::visible_issue(&validate::validate_byte_size(&value, 0), &value).to_owned(),
        "image-size" => validate::visible_issue(&validate::validate_image_size(&value), &value).to_owned(),
        "image-color" => validate::validate_image_color(&value),
        "image-ppi" => validate::validate_ppi(&value),
        "blank-image-name" => {
            let color = extra.as_deref().unwrap_or("");
            validate::visible_issue(&validate::validate_blank_image(&value, color), &value).to_owned()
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
        let meta = std::fs::metadata(&target).map_err(|err| format!("读取图片元信息失败：{err}"))?;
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
    let work_dir = working_dir
        .map(|raw| raw.trim().to_owned())
        .filter(|raw| !raw.is_empty())
        .map(PathBuf::from);
    tauri::async_runtime::spawn_blocking(move || {
        let task = tasks.start_with_input(
            &task_id,
            &args,
            work_dir.as_deref(),
            Arc::new(|_| {}),
            stdin_bytes,
        )?;
        Ok(task.wait())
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

    let work_dir = request
        .working_dir
        .as_deref()
        .map(str::trim)
        .filter(|raw| !raw.is_empty())
        .map(PathBuf::from);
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

    // 在后台阻塞线程等待子进程收尾；取消时补清半成品归档及其分卷，并清理瞬态中间文件（如水印图）
    tauri::async_runtime::spawn_blocking(move || {
        let reply = spawned.wait();
        if reply.cancelled
            && let Some(archive) = partial_archive
        {
            remove_archive_and_volumes(&archive);
        }
        for temp_path in cleanup_files {
            let _ = std::fs::remove_file(&temp_path);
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

    let work_dir = request
        .working_dir
        .as_deref()
        .map(str::trim)
        .filter(|raw| !raw.is_empty())
        .map(PathBuf::from);
    let partial_output = request
        .partial_output
        .as_deref()
        .map(str::trim)
        .filter(|raw| !raw.is_empty())
        .map(PathBuf::from);
    let steps = request.steps;
    let total_steps = steps.len();
    let run_id = task_id.clone();
    let emit_app = app.clone();

    tauri::async_runtime::spawn_blocking(move || {
        let mut final_reply: Option<Reply> = None;
        let mut failed_or_cancelled = false;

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

            let spawned = match tasks.start_with_input(
                &run_id,
                step_args,
                work_dir.as_deref(),
                sink,
                None,
            ) {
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

        if failed_or_cancelled
            && let Some(output_path) = partial_output
        {
            let _ = std::fs::remove_file(&output_path);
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
    let metadata = std::fs::metadata(&target)
        .map_err(|io_err| format!("无法读取 PDF 元信息：{io_err}"))?;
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
    let bytes = tauri::async_runtime::spawn_blocking(move || read_file_range(&target, offset, capped))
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
        compute_dir_output_path(&source_path, &folder_suffix, &out_dir_override, |candidate| {
            candidate.exists()
        })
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
        let final_path = numbered_path(&dir_path.join(cleaned_name), |candidate| candidate.exists());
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

/// 在系统文件管理器中定位并高亮目标文件 / 目录
#[tauri::command]
fn reveal_path(app: AppHandle, path: String) -> Result<(), String> {
    app.opener()
        .reveal_item_in_dir(Path::new(&path))
        .map_err(|open_err| format!("无法在文件管理器中显示路径：{open_err}"))
}

/// 在系统文件管理器中打开目录
#[tauri::command]
fn open_folder(app: AppHandle, path: String) -> Result<(), String> {
    app.opener()
        .open_path(path, None::<&str>)
        .map_err(|open_err| format!("无法打开目录：{open_err}"))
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
        normalize_input_path(cleaned_dir.trim())
            .unwrap_or_else(|_| cleaned_dir.trim().to_owned())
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
        normalize_input_path(cleaned_dir.trim())
            .unwrap_or_else(|_| cleaned_dir.trim().to_owned())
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

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(EngineState::new())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|_app| {
            #[cfg(target_os = "macos")]
            if let Some(window) = _app.get_webview_window("main") {
                let _ = window.set_decorations(true);
                let _ = window.set_title_bar_style(tauri::TitleBarStyle::Overlay);
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            engine_info,
            measure_paths,
            inspect_storage_location,
            compute_compress_output,
            compute_named_output,
            compute_suffixed_output,
            compute_batch_suffixed_outputs,
            compute_dir_output,
            compute_multi_profile_outputs,
            save_rendered_binary_file,
            create_transient_png_beside,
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
            reveal_path,
            open_folder,
        ])
        .build(tauri::generate_context!())
        .expect("构建 zpack Tauri 2 应用失败")
        .run(|app_handle, event| {
            if matches!(
                event,
                tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit
            ) && let Some(state) = app_handle.try_state::<EngineState>()
            {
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
        assert_eq!(out_unc_sub, PathBuf::from(r"\\nas\share").join("quarter.zip"));

        let unc_root = vec![r"\\nas\share\".to_owned()];
        let out_unc_root =
            compute_output_path(&unc_root, ".zip", "", "", free).expect("UNC 共享根回退桌面");
        assert_eq!(out_unc_root, desktop_dir().join("share.zip"));

        let drive_root = vec![r"D:\".to_owned()];
        let out_drive_root =
            compute_output_path(&drive_root, ".zip", "", "", free).expect("盘符根回退桌面");
        assert_eq!(out_drive_root, desktop_dir().join("archive.zip"));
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
        let scratch_dir = std::env::temp_dir().join(format!(
            "zpack-tauri-range-test-{}",
            std::process::id()
        ));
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
            Some(desktop.join("keypair_private.pem").to_string_lossy().as_ref())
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
}
