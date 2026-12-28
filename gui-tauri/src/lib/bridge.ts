import { convertFileSrc, invoke as tauriInvoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { open as openDialog, save as saveDialog } from "@tauri-apps/plugin-dialog";
import type { HashWorkMode } from "@/lib/cryptoSpec";
import type { SmartSuggestionItem, SmartSuggestionPlan } from "@/lib/smartSuggest";
import {
  PAGE_LABELS,
  type DiscExistingSummary,
  type EngineInfo,
  type EngineReply,
  type PageId,
  type PathInfo,
} from "@/types/app";
import { isBrowser, isFunction, isNil, isNotNil, isNull, isPlainObject, isString, isUndefined } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

export interface StartTaskPayload {
  args: string[];
  workingDir?: string | null;
  stdinText?: string | null;
  partialArchive?: string | null;
  cleanupFiles?: string[] | null;
}

export interface StartTaskPipelinePayload {
  steps: string[][];
  workingDir?: string | null;
  partialOutput?: string | null;
  cleanupFiles?: string[] | null;
}

export interface TaskEventPayload {
  taskId: string;
  kind: "log" | "progress" | "done";
  time?: string | null;
  message?: string | null;
  percent?: number | null;
  detail?: string | null;
  reply?: EngineReply | null;
}

export interface NativeDropEvent {
  type: "enter" | "over" | "drop" | "leave";
  paths: string[];
  /** 拖放光标在 WebView 视口内的逻辑 CSS 坐标（px） */
  position?: { x: number; y: number };
}

export interface LaunchIntentPayload {
  pageId?: string | null;
  hashMode?: string | null;
  paths: string[];
}

interface RegisteredDropZone {
  id: string;
  getRect: () => DOMRect | null;
  onHoverChange: (hovering: boolean) => void;
  onDrop: (paths: string[]) => void;
}

const registeredDropZones: RegisteredDropZone[] = [];

/** 注册局部原生文件拖放区域（命中时优先于整窗全局拖放遮罩，常用于水印 Logo 拖放框） */
export function registerNativeDropZone(zone: RegisteredDropZone): () => void {
  registeredDropZones.push(zone);
  return () => {
    const idx = registeredDropZones.findIndex((item) => item.id === zone.id);
    if (idx >= 0) {
      registeredDropZones.splice(idx, 1);
    }
  };
}

/** 尝试将原生拖放事件路由给命中的局部拖放区；返回 true 表示已被局部区域接管 */
export function dispatchScopedNativeDrop(event: NativeDropEvent): boolean {
  if (registeredDropZones.length === 0) {
    return false;
  }
  if (event.type === "leave") {
    for (const zone of registeredDropZones) {
      zone.onHoverChange(false);
    }
    return false;
  }
  const pos = event.position;
  let matched: RegisteredDropZone | null = null;
  if (pos) {
    for (let idx = registeredDropZones.length - 1; idx >= 0; idx -= 1) {
      const zone = registeredDropZones[idx];
      const rect = zone.getRect();
      if (
        rect &&
        rect.width > 0 &&
        rect.height > 0 &&
        pos.x >= rect.left &&
        pos.x <= rect.right &&
        pos.y >= rect.top &&
        pos.y <= rect.bottom
      ) {
        matched = zone;
        break;
      }
    }
  }
  const isHoveringEvent = event.type === "enter" || event.type === "over";
  for (const zone of registeredDropZones) {
    zone.onHoverChange(!isNull(matched) && zone.id === matched.id && isHoveringEvent);
  }
  if (!matched) {
    return false;
  }
  if (event.type === "drop" && event.paths.length > 0) {
    matched.onDrop(event.paths);
  }
  return true;
}

interface KylinWindowGlobal extends Window {
  __ZPACK_KYLIN_TOKEN__?: string;
}

function getKylinBridgeToken(): string | null {
  if (!isBrowser()) {
    return null;
  }
  const token = (window as KylinWindowGlobal).__ZPACK_KYLIN_TOKEN__;
  return isString(token) && token.length > 0 ? token : null;
}

function isTauriWebview(): boolean {
  return isBrowser() && "__TAURI_INTERNALS__" in window;
}

/** 是否运行在银河麒麟本地回环桌面桥接模式（`zpack-kylin` + 系统浏览器 `--app=` 独立窗） */
export function isKylinBridgeRuntime(): boolean {
  return !isTauriWebview() && !isNull(getKylinBridgeToken());
}

/** 是否连接了本地原生后端（Tauri 2 桌面壳或 Kylin 本地桥接服务） */
export function isTauriRuntime(): boolean {
  return isTauriWebview() || isKylinBridgeRuntime();
}

const BINARY_RESPONSE_COMMANDS = new Set(["read_image_preview_bytes", "read_pdf_range"]);

async function invoke<T>(
  command: string,
  args?: Record<string, unknown> | Uint8Array,
  options?: { headers?: Record<string, string> },
): Promise<T> {
  if (isTauriWebview()) {
    return tauriInvoke<T>(
      command,
      args,
      options?.headers ? { headers: options.headers } : undefined,
    );
  }
  const token = getKylinBridgeToken();
  if (!token) {
    throw new Error("当前未连接到本地 zpack 后端");
  }
  const headers: Record<string, string> = {
    "X-Zpack-Token": token,
    ...(defaultTo(options?.headers, {})),
  };
  let body: BodyInit;
  if (args instanceof Uint8Array) {
    headers["Content-Type"] = "application/octet-stream";
    const copy = new Uint8Array(args.byteLength);
    copy.set(args);
    body = copy.buffer;
  } else {
    headers["Content-Type"] = "application/json";
    body = JSON.stringify(defaultTo(args, {}));
  }
  const response = await fetch(`/api/invoke/${encodeURIComponent(command)}`, {
    method: "POST",
    headers,
    body,
  });
  if (!response.ok) {
    let message = `后端调用 ${command} 失败（HTTP ${response.status}）`;
    try {
      const parsed = (await response.json()) as { error?: string };
      if (isString(parsed.error) && parsed.error.trim().length > 0) {
        message = parsed.error;
      }
    } catch {
      // 保留默认错误文案
    }
    throw new Error(message);
  }
  if (BINARY_RESPONSE_COMMANDS.has(command)) {
    return (await response.arrayBuffer()) as unknown as T;
  }
  return (await response.json()) as T;
}

let sharedKylinEventSource: EventSource | null = null;
let sharedKylinSubscriberCount = 0;

function acquireKylinEventSource(): EventSource | null {
  const token = getKylinBridgeToken();
  if (!token || (!isBrowser() || !isFunction((window as unknown as Record<string, unknown>).EventSource))) {
    return null;
  }
  if (!sharedKylinEventSource) {
    sharedKylinEventSource = new EventSource(`/api/events?token=${encodeURIComponent(token)}`);
  }
  sharedKylinSubscriberCount += 1;
  return sharedKylinEventSource;
}

function releaseKylinEventSource(): void {
  sharedKylinSubscriberCount = Math.max(0, sharedKylinSubscriberCount - 1);
  if (sharedKylinSubscriberCount === 0 && sharedKylinEventSource) {
    sharedKylinEventSource.close();
    sharedKylinEventSource = null;
  }
}

export async function fetchEngineInfo(): Promise<EngineInfo> {
  if (!isTauriRuntime()) {
    return {
      path: null,
      version: null,
      error: "当前处于纯浏览器预览模式（未连接 Tauri 后端）",
      os: "browser",
      arch: "web",
    };
  }
  return invoke<EngineInfo>("engine_info");
}

export interface StorageLocationInfo {
  hasNetwork: boolean;
  rootFallbackToDesktop: boolean;
  defaultOutIsNetwork: boolean;
  defaultOutDir: string;
  desktopDir: string;
}

export async function measurePaths(paths: string[], deep: boolean): Promise<PathInfo[]> {
  if (!isTauriRuntime() || paths.length === 0) {
    return [];
  }
  return invoke<PathInfo[]>("measure_paths", { paths, deep });
}

export interface CollectedFilesResult {
  files: string[];
  expandedDirCount: number;
  truncated: boolean;
}

/** 展开路径列表：普通文件原样保留，文件夹递归展开内部全部普通文件（跳过系统垃圾文件与符号链接） */
export async function collectFilesFromPaths(
  paths: string[],
  recursive = true,
): Promise<CollectedFilesResult> {
  if (!isTauriRuntime() || paths.length === 0) {
    return { files: [], expandedDirCount: 0, truncated: false };
  }
  return invoke<CollectedFilesResult>("collect_files_from_paths", { paths, recursive });
}

/** 获取并确保排障日志 Debug 目录存在（与 CLI debuglog 落点完全一致） */
export async function resolveDebugDir(): Promise<string> {
  if (!isTauriRuntime()) {
    return "";
  }
  return invoke<string>("resolve_debug_dir");
}

export interface FileMetaEntry {
  path: string;
  exists: boolean;
  isDir: boolean;
  size: number | null;
  createdMs: number | null;
  modifiedMs: number | null;
  accessedMs: number | null;
  readonly: boolean;
  hidden: boolean | null;
  supportsSetCreated: boolean;
  supportsSetHidden: boolean;
  error: string | null;
}

export interface FileMetaUndoSnapshot {
  path: string;
  createdMs: number | null;
  modifiedMs: number | null;
  accessedMs: number | null;
  readonly: boolean;
  hidden: boolean | null;
}

export interface FileMetaApplyPlan {
  paths: string[];
  recursive: boolean;
  timeMode: "exact" | "sync" | "offset" | "none";
  createdMs: number | null;
  modifiedMs: number | null;
  accessedMs: number | null;
  syncSource: "modified" | "created" | "accessed";
  offsetMs: number;
  applyCreated: boolean;
  applyModified: boolean;
  applyAccessed: boolean;
  readonly: boolean | null;
  hidden: boolean | null;
}

export interface FileMetaFailure {
  path: string;
  reason: string;
}

export interface FileMetaApplyReport {
  updatedCount: number;
  totalCount: number;
  failures: FileMetaFailure[];
  undoSnapshots: FileMetaUndoSnapshot[];
}

export async function inspectFileMeta(paths: string[]): Promise<FileMetaEntry[]> {
  if (!isTauriRuntime() || paths.length === 0) {
    return [];
  }
  return invoke<FileMetaEntry[]>("inspect_file_meta", { paths });
}

export async function applyFileMeta(plan: FileMetaApplyPlan): Promise<FileMetaApplyReport> {
  if (!isTauriRuntime()) {
    throw new Error("当前未运行在 Tauri 桌面环境中");
  }
  return invoke<FileMetaApplyReport>("apply_file_meta", { plan });
}

export async function restoreFileMeta(
  snapshots: FileMetaUndoSnapshot[],
): Promise<FileMetaApplyReport> {
  if (!isTauriRuntime()) {
    throw new Error("当前未运行在 Tauri 桌面环境中");
  }
  return invoke<FileMetaApplyReport>("restore_file_meta", { snapshots });
}

export async function inspectStorageLocation(paths: string[]): Promise<StorageLocationInfo> {
  if (!isTauriRuntime() || paths.length === 0) {
    return {
      hasNetwork: false,
      rootFallbackToDesktop: false,
      defaultOutIsNetwork: false,
      defaultOutDir: "",
      desktopDir: "",
    };
  }
  return invoke<StorageLocationInfo>("inspect_storage_location", { paths });
}

export async function inspectDiscMedia(
  devicePath: string,
  status: string,
): Promise<DiscExistingSummary> {
  if (!isTauriRuntime() || status === "no-media" || status === "blank") {
    return {
      hasContent: false,
      volumeLabel: "",
      filesystem: "",
      entries: [],
      totalCount: 0,
    };
  }
  return invoke<DiscExistingSummary>("inspect_disc_media", { devicePath, status });
}

export async function computeCompressOutput(
  inputs: string[],
  suffix: string,
  nameOverride: string,
  outDirOverride: string,
): Promise<string | null> {
  if (!isTauriRuntime() || inputs.length === 0) {
    return null;
  }
  return invoke<string | null>("compute_compress_output", {
    inputs,
    suffix,
    nameOverride,
    outDirOverride,
  });
}

export async function computeNamedOutput(
  anchorPath: string,
  targetName: string,
  outDirOverride: string,
): Promise<string | null> {
  if (!isTauriRuntime() || !anchorPath || !targetName) {
    return null;
  }
  return invoke<string | null>("compute_named_output", {
    anchorPath,
    targetName,
    outDirOverride,
  });
}

export async function computeSuffixedOutput(
  sourcePath: string,
  suffix: string,
  outDirOverride: string,
): Promise<string | null> {
  if (!isTauriRuntime() || !sourcePath) {
    return null;
  }
  return invoke<string | null>("compute_suffixed_output", {
    sourcePath,
    suffix,
    outDirOverride,
  });
}

export async function computeBatchSuffixedOutputs(
  sources: string[],
  suffixes: string[],
  outDirOverride: string,
): Promise<string[]> {
  if (!isTauriRuntime() || sources.length === 0) {
    return [];
  }
  return invoke<string[]>("compute_batch_suffixed_outputs", {
    sources,
    suffixes,
    outDirOverride,
  });
}

export async function computeDirOutput(
  sourcePath: string,
  folderSuffix: string,
  outDirOverride: string,
): Promise<string | null> {
  if (!isTauriRuntime() || !sourcePath) {
    return null;
  }
  return invoke<string | null>("compute_dir_output", {
    sourcePath,
    folderSuffix,
    outDirOverride,
  });
}

export async function computeMultiProfileOutputs(
  sourcePath: string,
  suffixes: string[],
  outDirOverride: string,
): Promise<string[]> {
  if (!isTauriRuntime() || !sourcePath || suffixes.length === 0) {
    return [];
  }
  return invoke<string[]>("compute_multi_profile_outputs", {
    sourcePath,
    suffixes,
    outDirOverride,
  });
}

export async function saveRenderedBinaryFile(
  outputDir: string,
  fileName: string,
  bytes: Uint8Array,
): Promise<string> {
  if (!isTauriRuntime()) {
    throw new Error("当前未运行在 Tauri 桌面环境中");
  }
  return invoke<string>("save_rendered_binary_file", {
    outputDir,
    fileNameRaw: fileName,
    bytes: Array.from(bytes),
  });
}

export async function createTransientBakeTarget(
  sourcePath: string,
  anchorPath: string,
): Promise<string> {
  if (!isTauriRuntime()) {
    throw new Error("当前未运行在 Tauri 桌面环境中");
  }
  return invoke<string>("create_transient_bake_target", {
    sourcePath,
    anchorPath,
  });
}

export async function createTransientPngBeside(
  anchorPath: string,
  pngBytes: Uint8Array,
): Promise<string> {
  if (!isTauriRuntime()) {
    throw new Error("当前未运行在 Tauri 桌面环境中");
  }
  return invoke<string>("create_transient_png_beside", {
    anchorPath,
    pngBytes: Array.from(pngBytes),
  });
}

export interface ClipboardImageResult {
  path: string;
  size: number;
  isTemp: boolean;
}

export async function saveClipboardImageTemp(
  imageBytes: Uint8Array,
  ext = "png",
): Promise<ClipboardImageResult> {
  if (!isTauriRuntime()) {
    throw new Error("当前未运行在 Tauri 桌面环境中");
  }
  return invoke<ClipboardImageResult>("save_clipboard_image_temp", {
    imageBytes: Array.from(imageBytes),
    ext,
  });
}

export async function cleanupClipboardImageTemp(path: string): Promise<void> {
  if (!isTauriRuntime() || !path) {
    return;
  }
  try {
    await invoke("cleanup_clipboard_image_temp", { path });
  } catch {
    // 忽略清理异常
  }
}

export async function cleanupTransientDropPaths(paths: string[]): Promise<void> {
  if (!isKylinBridgeRuntime() || paths.length === 0) {
    return;
  }
  const dropPaths = paths.filter((item) => item.includes(".zpack-drop-cache"));
  if (dropPaths.length === 0) {
    return;
  }
  try {
    await invoke("cleanup_drop_cache_paths", { paths: dropPaths });
  } catch {
    // 忽略清理异常
  }
}

export async function readOsClipboardImageTemp(): Promise<ClipboardImageResult | null> {
  if (!isTauriRuntime()) {
    return null;
  }
  return invoke<ClipboardImageResult | null>("read_os_clipboard_image_temp");
}

export async function computeNewImageOutput(
  name: string,
  outDirOverride: string,
): Promise<string> {
  if (!isTauriRuntime()) {
    return "";
  }
  return invoke<string>("compute_new_image_output", { name, outDirOverride });
}

export interface KeypairPlan {
  prefix: string;
  public_path: string;
  private_path: string;
  conflict_path: string | null;
}

export async function computeKeypairPlan(
  name: string,
  outDirOverride: string,
): Promise<KeypairPlan | null> {
  if (!isTauriRuntime()) {
    return null;
  }
  return invoke<KeypairPlan>("compute_keypair_plan", { name, outDirOverride });
}

export async function computeCipherOutput(
  source: string,
  direction: "encrypt" | "decrypt",
  outDirOverride: string,
): Promise<string | null> {
  if (!isTauriRuntime() || !source) {
    return null;
  }
  return invoke<string | null>("compute_cipher_output", {
    source,
    direction,
    outDirOverride,
  });
}

export async function computeBase64Output(
  source: string,
  direction: "encode" | "decode",
  outDirOverride: string,
): Promise<string | null> {
  if (!isTauriRuntime() || !source) {
    return null;
  }
  return invoke<string | null>("compute_base64_output", {
    source,
    direction,
    outDirOverride,
  });
}

export async function countArchiveVolumes(path: string): Promise<number> {
  if (!isTauriRuntime() || !path) {
    return 1;
  }
  return invoke<number>("count_archive_volumes", { path });
}

export async function validateVolumeSize(raw: string): Promise<string> {
  if (!isTauriRuntime()) {
    return "";
  }
  return invoke<string>("validate_volume_size", { raw });
}

export async function validatePagesSpecRemote(raw: string, required: boolean): Promise<string> {
  if (!isTauriRuntime()) {
    return "";
  }
  return invoke<string>("validate_pages_spec", { raw, required });
}

export async function validatePageDimensionRemote(raw: string, side: string): Promise<string> {
  if (!isTauriRuntime()) {
    return "";
  }
  return invoke<string>("validate_page_dimension", { raw, side });
}

export type MediaValidationKind =
  | "media-target"
  | "bitrate"
  | "sample-rate"
  | "image-target"
  | "image-size"
  | "image-color"
  | "image-ppi"
  | "blank-image-name"
  | "hex-hash";

export async function validateMediaFieldRemote(
  kind: MediaValidationKind,
  value: string,
  extra?: string,
): Promise<string> {
  if (!isTauriRuntime()) {
    return "";
  }
  return invoke<string>("validate_media_field", {
    kind,
    value,
    extra: defaultTo(extra, null),
  });
}

export async function resolveParentDir(path: string): Promise<string> {
  if (!isTauriRuntime()) {
    return ".";
  }
  return invoke<string>("resolve_parent_dir", { path });
}

export async function resolveDesktopDir(): Promise<string> {
  if (!isTauriRuntime()) {
    return "";
  }
  return invoke<string>("resolve_desktop_dir");
}

export async function readImagePreviewBytes(path: string): Promise<Uint8Array> {
  if (!isTauriRuntime() || !path) {
    return new Uint8Array();
  }
  const buffer = await invoke<ArrayBuffer>("read_image_preview_bytes", { path });
  return new Uint8Array(buffer);
}

export async function runBriefCommand(
  args: string[],
  options?: { stdinText?: string; workingDir?: string },
): Promise<EngineReply> {
  if (!isTauriRuntime()) {
    throw new Error("当前未运行在 Tauri 桌面环境中");
  }
  return invoke<EngineReply>("run_brief_command", {
    args,
    stdinText: defaultTo(options?.stdinText, null),
    workingDir: defaultTo(options?.workingDir, null),
  });
}

export async function startEngineTask(payload: StartTaskPayload): Promise<string> {
  if (!isTauriRuntime()) {
    throw new Error("当前未运行在 Tauri 桌面环境中");
  }
  return invoke<string>("start_task", { request: payload });
}

export async function startEngineTaskPipeline(
  payload: StartTaskPipelinePayload,
): Promise<string> {
  if (!isTauriRuntime()) {
    throw new Error("当前未运行在 Tauri 桌面环境中");
  }
  return invoke<string>("start_task_pipeline", { request: payload });
}

export async function cancelEngineTask(taskId: string): Promise<boolean> {
  if (!isTauriRuntime()) {
    return false;
  }
  return invoke<boolean>("cancel_task", { taskId });
}

export interface PdfStreamInfo {
  handle: string;
  size: number;
}

export async function openPdfStream(path: string): Promise<PdfStreamInfo> {
  if (!isTauriRuntime()) {
    throw new Error("当前未运行在 Tauri 桌面环境中");
  }
  return invoke<PdfStreamInfo>("open_pdf_stream", { path });
}

export async function readPdfRange(
  handle: string,
  offset: number,
  length: number,
): Promise<Uint8Array> {
  if (!isTauriRuntime()) {
    throw new Error("当前未运行在 Tauri 桌面环境中");
  }
  const buffer = await invoke<ArrayBuffer>("read_pdf_range", { handle, offset, length });
  return new Uint8Array(buffer);
}

export async function closePdfStream(handle: string): Promise<void> {
  if (!isTauriRuntime() || !handle) {
    return;
  }
  try {
    await invoke("close_pdf_stream", { handle });
  } catch {
    // 忽略已关闭句柄
  }
}

export interface MediaStreamSession {
  handle: string;
  url: string;
  size: number;
}

export async function openMediaStreamUrl(path: string): Promise<MediaStreamSession | null> {
  if (!isTauriRuntime() || !path.trim()) {
    return null;
  }
  const info = await invoke<{ handle: string; size: number }>("open_media_stream", { path });
  const kylinToken = getKylinBridgeToken();
  const url =
    !isTauriWebview() && kylinToken
      ? `/api/media/${encodeURIComponent(info.handle)}?token=${encodeURIComponent(kylinToken)}`
      : convertFileSrc(info.handle, "zmedia");
  return {
    handle: info.handle,
    url,
    size: info.size,
  };
}

export async function closeMediaStream(handle: string): Promise<void> {
  if (!isTauriRuntime() || !handle) {
    return;
  }
  try {
    await invoke("close_media_stream", { handle });
  } catch {
    // 忽略已关闭句柄
  }
}

/**
 * 经 `zpack ffmpeg` 纯内存管道（`pipe:1` MJPEG）抓取视频指定秒数的一帧 DataURL：
 * 全程零磁盘临时文件，既用于剪映风格时间轴胶片缩略图条，也用作 WebView 无法硬解冷门封装时的实时画面预览。
 */
export async function grabVideoFrameDataUrl(
  sourcePath: string,
  timeSeconds: number,
  maxWidth: number,
): Promise<string | null> {
  if (!isTauriRuntime() || !sourcePath.trim()) {
    return null;
  }
  const clampedSec = Math.max(0, Number.isFinite(timeSeconds) ? timeSeconds : 0);
  const reply = await runBriefCommand([
    "ffmpeg",
    "-hide_banner",
    "-loglevel",
    "error",
    "-ss",
    clampedSec.toFixed(3),
    "-i",
    sourcePath,
    "-frames:v",
    "1",
    "-vf",
    `scale='min(${Math.max(96, Math.round(maxWidth))},iw)':-2`,
    "-f",
    "image2pipe",
    "-vcodec",
    "mjpeg",
    "-q:v",
    "5",
    "pipe:1",
  ]);
  if (reply.exit_code === 0 && reply.stdout_base64) {
    return `data:image/jpeg;base64,${reply.stdout_base64}`;
  }
  return null;
}

/** 将 `EngineReply` 中的原始 stdout（Base64 或合法 UTF-8 文本）无损还原为字节数组 */
function extractReplyStdoutBytes(reply: EngineReply): Uint8Array | null {
  if (reply.stdout_base64) {
    const binary = atob(reply.stdout_base64);
    const bytes = new Uint8Array(binary.length);
    for (let idx = 0; idx < binary.length; idx += 1) {
      bytes[idx] = binary.charCodeAt(idx);
    }
    return bytes;
  }
  if (reply.stdout) {
    return new TextEncoder().encode(reply.stdout);
  }
  return null;
}

/**
 * 经 `zpack ffmpeg` 纯内存管道提取整段音频的归一化包络峰值数组（`0.04..=1.0`，零磁盘临时文件）：
 * 按总时长自适应下采样率（总采样恒定在 ~24k–180k 点以内），几秒短音频与数小时长录音均可毫秒级出波形。
 */
export interface AudioWaveformEnvelope {
  /** 每槽归一化瞬态峰值（`0.0..=1.0`） */
  peaks: number[];
  /** 每槽归一化响度 RMS 主体（`0.0..=1.0`，恒 `<= peaks`） */
  rms: number[];
}

/**
 * 提取整段音频/视频音轨的全频段双层波形包络（`peaks` + `rms`，零临时文件）：
 * - 标准 PCM WAV 由 Rust 侧直接分桶采样（2GB 数小时录音毫秒级出波形）；
 * - MP3 / M4A / FLAC / 视频等走 8kHz 流式解码，完整保留人声与音乐主体频段。
 */
export async function extractAudioWaveformPeaks(
  sourcePath: string,
  _durationSeconds: number,
  barCount: number,
): Promise<AudioWaveformEnvelope | null> {
  if (!isTauriRuntime() || !sourcePath.trim() || barCount <= 0) {
    return null;
  }
  try {
    return await invoke<AudioWaveformEnvelope>("extract_audio_waveform", {
      path: sourcePath,
      buckets: barCount,
    });
  } catch {
    return null;
  }
}

/** 反转义 FFmpeg `;FFMETADATA1` 文本中的 `\=`、`\;`、`\#`、`\\` */
function unescapeFfmetadataSegment(text: string): string {
  let out = "";
  for (let idx = 0; idx < text.length; idx += 1) {
    const ch = text[idx];
    if (ch === "\\" && idx + 1 < text.length) {
      out += text[idx + 1];
      idx += 1;
    } else {
      out += ch;
    }
  }
  return out;
}

/** 解析 `;FFMETADATA1` 全局容器标签段（遇到 `[CHAPTER]` / `[STREAM]` 段即结束全局区） */
function parseFfmetadataGlobalTags(rawText: string): Record<string, string> {
  const normalized = rawText.replace(/\r\n/g, "\n");
  const rawLines = normalized.split("\n");
  const logicalLines: string[] = [];

  for (let idx = 0; idx < rawLines.length; idx += 1) {
    let current = rawLines[idx];
    if (idx === 0 && current.startsWith(";FFMETADATA")) {
      continue;
    }
    // 行尾奇数个反斜杠代表折行续行
    while (idx + 1 < rawLines.length) {
      let trailingSlashes = 0;
      for (let pos = current.length - 1; pos >= 0 && current[pos] === "\\"; pos -= 1) {
        trailingSlashes += 1;
      }
      if (trailingSlashes % 2 === 1) {
        current = `${current.slice(0, -1)}\n${rawLines[idx + 1]}`;
        idx += 1;
      } else {
        break;
      }
    }
    logicalLines.push(current);
  }

  const tags: Record<string, string> = {};
  for (const line of logicalLines) {
    if (!line || line.startsWith(";") || line.startsWith("#")) {
      continue;
    }
    if (line.startsWith("[")) {
      break;
    }
    // 查找首个未转义的 `=`
    let eqPos = -1;
    for (let idx = 0; idx < line.length; idx += 1) {
      if (line[idx] === "\\") {
        idx += 1;
        continue;
      }
      if (line[idx] === "=") {
        eqPos = idx;
        break;
      }
    }
    if (eqPos <= 0) {
      continue;
    }
    const key = unescapeFfmetadataSegment(line.slice(0, eqPos)).trim();
    const val = unescapeFfmetadataSegment(line.slice(eqPos + 1)).trim();
    if (key) {
      tags[key] = val;
    }
  }
  return tags;
}

// 流级内部技术标签（非用户媒体元数据，合并流标签时跳过）
const IGNORED_STREAM_TAG_KEYS = new Set([
  "handler_name",
  "vendor_id",
  "timecode",
]);

/**
 * 经 `zpack __ffprobe` 纯内存读取媒体文件真实的容器与流元数据键值对（零临时文件，
 * 不走 `ffmpeg -f ffmetadata` 以免 libavformat 封装器伪造 `encoder=Lavf...` 覆盖真实标签）。
 */
export async function probeMediaMetadataTags(
  sourcePath: string,
): Promise<Record<string, string>> {
  if (!isTauriRuntime() || !sourcePath.trim()) {
    return {};
  }
  try {
    const probeReply = await runBriefCommand([
      "__ffprobe",
      "-v",
      "error",
      "-print_format",
      "json",
      "-show_entries",
      "format_tags:stream_tags",
      "-i",
      sourcePath,
    ]);
    const probeBytes = extractReplyStdoutBytes(probeReply);
    if (probeReply.exit_code === 0 && probeBytes && probeBytes.byteLength > 0) {
      const parsed = JSON.parse(
        new TextDecoder("utf-8", { fatal: false }).decode(probeBytes),
      ) as {
        format?: { tags?: Record<string, unknown> };
        streams?: Array<{ tags?: Record<string, unknown> }>;
      };
      const merged: Record<string, string> = {};
      const seenLower = new Set<string>();
      const formatTags = parsed.format?.tags;
      if (isPlainObject(formatTags)) {
        for (const [rawKey, rawVal] of Object.entries(formatTags)) {
          if (isNil(rawVal)) {
            continue;
          }
          const textVal = String(rawVal).trim();
          if (textVal) {
            merged[rawKey] = textVal;
            seenLower.add(rawKey.toLowerCase());
          }
        }
      }
      if (Array.isArray(parsed.streams)) {
        for (const stream of parsed.streams) {
          const streamTags = stream?.tags;
          if (!isPlainObject(streamTags)) {
            continue;
          }
          for (const [rawKey, rawVal] of Object.entries(streamTags)) {
            if (isNil(rawVal)) {
              continue;
            }
            const lower = rawKey.toLowerCase();
            const textVal = String(rawVal).trim();
            if (
              !textVal ||
              seenLower.has(lower) ||
              IGNORED_STREAM_TAG_KEYS.has(lower) ||
              (lower === "language" && textVal.toLowerCase() === "und")
            ) {
              continue;
            }
            merged[rawKey] = textVal;
            seenLower.add(lower);
          }
        }
      }
      return merged;
    }
  } catch {
    // __ffprobe 不可用或解析异常时回落到 bitexact ffmetadata
  }

  try {
    const reply = await runBriefCommand([
      "ffmpeg",
      "-hide_banner",
      "-loglevel",
      "error",
      "-i",
      sourcePath,
      "-fflags",
      "+bitexact",
      "-f",
      "ffmetadata",
      "pipe:1",
    ]);
    const bytes = extractReplyStdoutBytes(reply);
    if (!bytes || bytes.byteLength === 0) {
      return {};
    }
    const text = new TextDecoder("utf-8", { fatal: false }).decode(bytes);
    return parseFfmetadataGlobalTags(text);
  } catch {
    return {};
  }
}

export interface SystemFontEntry {
  family: string;
  displayName: string;
  isCjk: boolean;
}

/** 枚举本机已安装的系统字体家族列表（后端 `OnceLock` 缓存） */
export async function fetchSystemFonts(): Promise<SystemFontEntry[]> {
  if (!isTauriRuntime()) {
    return [
      { family: "MiSans Z", displayName: "MiSans（内置）", isCjk: true },
      { family: "sans-serif", displayName: "系统无衬线", isCjk: true },
      { family: "serif", displayName: "系统衬线体", isCjk: true },
    ];
  }
  return invoke<SystemFontEntry[]>("list_system_fonts");
}

export interface BeginGifEncodeOptions {
  outputPath: string;
  width: number;
  height: number;
  fps: number;
  maxColors?: number;
  transparentBg: boolean;
}

export interface GifEncodeFinishReport {
  outputPath: string;
  sizeBytes: number;
}

export async function beginGifEncodeSession(
  options: BeginGifEncodeOptions,
): Promise<string> {
  if (!isTauriRuntime()) {
    throw new Error("当前未运行在 Tauri 桌面环境中");
  }
  return invoke<string>("begin_gif_encode", {
    outputPath: options.outputPath,
    width: Math.round(options.width),
    height: Math.round(options.height),
    fps: options.fps,
    maxColors: !isUndefined(options.maxColors) ? Math.round(options.maxColors) : 256,
    transparentBg: options.transparentBg,
  });
}

/** 推送一帧或多帧连续 RGBA 原始像素缓冲（零 JSON 数组序列化） */
export async function pushGifEncodeRgbaChunk(
  sessionId: string,
  rgbaBytes: Uint8Array,
): Promise<number> {
  if (!isTauriRuntime()) {
    throw new Error("当前未运行在 Tauri 桌面环境中");
  }
  return invoke<number>("push_gif_encode_chunk", rgbaBytes, {
    headers: {
      "x-gif-session": sessionId,
    },
  });
}

export async function finishGifEncodeSession(
  sessionId: string,
): Promise<GifEncodeFinishReport> {
  if (!isTauriRuntime()) {
    throw new Error("当前未运行在 Tauri 桌面环境中");
  }
  return invoke<GifEncodeFinishReport>("finish_gif_encode", { sessionId });
}

export async function abortGifEncodeSession(sessionId: string): Promise<void> {
  if (!isTauriRuntime() || !sessionId) {
    return;
  }
  try {
    await invoke("abort_gif_encode", { sessionId });
  } catch {
    // 会话已结束时忽略
  }
}

/**
 * 冷门音频封装（如 WMA / AC3 / DTS / AMR / WV）在 WebView `<audio>` 无法原生硬解时的纯内存试听回退：
 * 经 `zpack ffmpeg` 转码为 128kbps MP3 字节流并返回内存 ObjectURL，全程零磁盘落盘。
 */
export async function transcodeAudioPreviewBlobUrl(sourcePath: string): Promise<string | null> {
  if (!isTauriRuntime() || !sourcePath.trim()) {
    return null;
  }
  const reply = await runBriefCommand([
    "ffmpeg",
    "-hide_banner",
    "-loglevel",
    "error",
    "-i",
    sourcePath,
    "-vn",
    "-ac",
    "2",
    "-ar",
    "44100",
    "-c:a",
    "libmp3lame",
    "-b:a",
    "128k",
    "-f",
    "mp3",
    "pipe:1",
  ]);
  if (reply.exit_code !== 0) {
    return null;
  }
  const rawBytes = extractReplyStdoutBytes(reply);
  if (!rawBytes || rawBytes.byteLength === 0) {
    return null;
  }
  const copy = new Uint8Array(rawBytes.byteLength);
  copy.set(rawBytes);
  return URL.createObjectURL(new Blob([copy], { type: "audio/mpeg" }));
}

export async function revealPathInExplorer(path: string): Promise<void> {
  if (!isTauriRuntime()) {
    return;
  }
  await invoke("reveal_path", { path });
}

export async function openFolderInExplorer(path: string): Promise<void> {
  if (!isTauriRuntime()) {
    return;
  }
  await invoke("open_folder", { path });
}

export interface FileDialogFilter {
  name: string;
  extensions: string[];
}

interface BrowserEyeDropper {
  open: () => Promise<{ sRGBHex?: string }>;
}

/**
 * 跨平台全屏吸管取色（可取软件窗口外的任意屏幕像素，返回 `#RRGGBB` 或取消时返回 `null`）：
 * - Windows WebView2 优先调 Chromium 原生高清圆镜 `EyeDropper`，不可用时回退 Rust Win32 GDI；
 * - macOS 直接调 Rust 原生 AppKit `NSColorSampler`（系统级放大镜）；
 * - Linux 走 Rust XDG Desktop Portal `PickColor`。
 */
export async function pickScreenColor(): Promise<string | null> {
  if (isBrowser()) {
    const EyeDropperCtor = (
      window as Window & { EyeDropper?: new () => BrowserEyeDropper }
    ).EyeDropper;
    if (isFunction(EyeDropperCtor)) {
      try {
        const picked = await new EyeDropperCtor().open();
        if (picked?.sRGBHex) {
          return picked.sRGBHex.toUpperCase();
        }
        return null;
      } catch (err) {
        if (err instanceof DOMException && err.name === "AbortError") {
          return null;
        }
        // 非用户主动取消时回退 Rust 原生屏幕取色
      }
    }
  }
  if (!isTauriRuntime()) {
    return null;
  }
  const hex = await invoke<string | null>("pick_screen_color");
  return isString(hex) && hex.trim().length > 0 ? hex.trim().toUpperCase() : null;
}

export async function writeTextFile(path: string, content: string): Promise<string> {
  if (!isTauriRuntime()) {
    throw new Error("当前未运行在 Tauri 桌面环境中");
  }
  return invoke<string>("write_text_file", { path, content });
}

export async function writeBinaryFile(path: string, bytes: Uint8Array): Promise<string> {
  if (!isTauriRuntime()) {
    throw new Error("当前未运行在 Tauri 桌面环境中");
  }
  return invoke<string>("write_binary_file", { path, bytes: Array.from(bytes) });
}

export async function exportQrSheetPdf(options: {
  pngPages: Uint8Array[];
  outputPdf: string;
  cols: number;
  rows: number;
  cutLines: boolean;
  fitPage?: boolean;
}): Promise<string> {
  if (!isTauriRuntime()) {
    throw new Error("当前未运行在 Tauri 桌面环境中");
  }
  return invoke<string>("export_qr_sheet_pdf", {
    pngPages: options.pngPages.map((page) => Array.from(page)),
    outputPdf: options.outputPdf,
    cols: options.cols,
    rows: options.rows,
    cutLines: options.cutLines,
    fitPage: options.fitPage === true,
  });
}

export async function openExternalUrl(url: string): Promise<void> {
  if (!isTauriRuntime()) {
    window.open(url, "_blank", "noopener,noreferrer");
    return;
  }
  await invoke("open_external_url", { url });
}

export async function takePendingLaunchIntent(): Promise<LaunchIntentPayload | null> {
  if (!isTauriRuntime()) {
    return null;
  }
  return invoke<LaunchIntentPayload | null>("take_pending_launch_intent");
}

export async function subscribeLaunchIntent(
  handler: (intent: LaunchIntentPayload) => void,
): Promise<UnlistenFn> {
  if (isTauriWebview()) {
    return listen<LaunchIntentPayload>("zpack://launch-intent", (event) => {
      handler(event.payload);
    });
  }
  const source = acquireKylinEventSource();
  if (!source) {
    return () => {};
  }
  const listener = (event: MessageEvent) => {
    try {
      handler(JSON.parse(String(event.data)) as LaunchIntentPayload);
    } catch {
      // 忽略畸形事件
    }
  };
  source.addEventListener("zpack-launch", listener as EventListener);
  return () => {
    source.removeEventListener("zpack-launch", listener as EventListener);
    releaseKylinEventSource();
  };
}

interface RawSuggestAction {
  page_id?: string;
  title?: string;
  description?: string;
  badge?: string;
  hash_mode?: string;
  mode?: string;
  cli_args?: unknown;
}

interface RawSuggestPlan {
  kind_label?: string;
  headline?: string;
  primary?: RawSuggestAction[];
  more?: RawSuggestAction[];
  universal?: RawSuggestAction[];
}

function isKnownPageId(candidate: string): candidate is PageId {
  return Object.prototype.hasOwnProperty.call(PAGE_LABELS, candidate);
}

function mapRawSuggestActions(rawItems?: RawSuggestAction[]): SmartSuggestionItem[] {
  if (!Array.isArray(rawItems)) {
    return [];
  }
  const mapped: SmartSuggestionItem[] = [];
  for (const item of rawItems) {
    if (!isString(item.page_id) || !isKnownPageId(item.page_id)) {
      continue;
    }
    const hashMode: HashWorkMode | undefined =
      item.hash_mode === "manifest" || item.hash_mode === "compute"
        ? item.hash_mode
        : undefined;
    const mode = item.mode === "direct" || item.mode === "gui" ? item.mode : undefined;
    const cliArgs = Array.isArray(item.cli_args)
      ? item.cli_args.filter((arg): arg is string => isString(arg))
      : undefined;
    mapped.push({
      pageId: item.page_id,
      title: isString(item.title) ? item.title : PAGE_LABELS[item.page_id],
      description: isString(item.description) ? item.description : "",
      badge: isString(item.badge) ? item.badge : undefined,
      hashMode,
      mode,
      cliArgs,
    });
  }
  return mapped;
}

/** 调用 `zpack suggest`（与系统右键菜单共享的 Rust 引擎单一规则源，含文件头魔数嗅探） */
export async function suggestForPaths(
  paths: string[],
  options?: { noProbe?: boolean },
): Promise<SmartSuggestionPlan | null> {
  if (!isTauriRuntime() || paths.length === 0) {
    return null;
  }
  const args = ["suggest"];
  if (options?.noProbe) {
    args.push("--no-probe");
  }
  args.push("--", ...paths);
  try {
    const reply = await runBriefCommand(args);
    if (reply.exit_code !== 0 || !reply.data) {
      return null;
    }
    const parsed = JSON.parse(reply.data) as RawSuggestPlan;
    if (!isString(parsed.kind_label) || !isString(parsed.headline)) {
      return null;
    }
    return {
      kindLabel: parsed.kind_label,
      headline: parsed.headline,
      primary: mapRawSuggestActions(parsed.primary),
      more: mapRawSuggestActions(parsed.more),
      universal: mapRawSuggestActions(parsed.universal),
    };
  } catch {
    return null;
  }
}

export async function pickSaveFile(options: {
  title?: string;
  defaultPath?: string;
  filters?: FileDialogFilter[];
}): Promise<string | null> {
  if (isTauriWebview()) {
    const picked = await saveDialog({
      title: options.title,
      defaultPath: options.defaultPath,
      filters: options.filters,
    });
    return isString(picked) && picked.trim().length > 0 ? picked : null;
  }
  const token = getKylinBridgeToken();
  if (!token) {
    return null;
  }
  const response = await fetch("/api/dialog/save", {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      "X-Zpack-Token": token,
    },
    body: JSON.stringify(options),
  });
  if (!response.ok) {
    return null;
  }
  const parsed = (await response.json()) as { path?: string | null };
  return isString(parsed.path) && parsed.path.trim().length > 0 ? parsed.path : null;
}

export async function pickFiles(options: {
  title?: string;
  multiple?: boolean;
  directory?: boolean;
  filters?: FileDialogFilter[];
}): Promise<string[]> {
  if (isTauriWebview()) {
    const picked = await openDialog({
      title: options.title,
      multiple: defaultTo(options.multiple, false),
      directory: defaultTo(options.directory, false),
      filters: options.filters,
    });
    if (!picked) {
      return [];
    }
    return Array.isArray(picked) ? picked : [picked];
  }
  const token = getKylinBridgeToken();
  if (!token) {
    return [];
  }
  const response = await fetch("/api/dialog/open", {
    method: "POST",
    headers: {
      "Content-Type": "application/json",
      "X-Zpack-Token": token,
    },
    body: JSON.stringify(options),
  });
  if (!response.ok) {
    return [];
  }
  const parsed = (await response.json()) as { paths?: string[] };
  return Array.isArray(parsed.paths) ? parsed.paths : [];
}

export async function minimizeWindow(): Promise<void> {
  if (!isTauriWebview()) {
    return;
  }
  await getCurrentWindow().minimize();
}

export async function toggleMaximizeWindow(): Promise<void> {
  if (!isTauriWebview()) {
    return;
  }
  await getCurrentWindow().toggleMaximize();
}

export async function closeWindow(): Promise<void> {
  if (!isTauriWebview()) {
    return;
  }
  await getCurrentWindow().close();
}

export async function isWindowMaximized(): Promise<boolean> {
  if (!isTauriWebview()) {
    return false;
  }
  try {
    return await getCurrentWindow().isMaximized();
  } catch {
    return false;
  }
}

export async function subscribeWindowMaximized(
  handler: (maximized: boolean) => void,
): Promise<UnlistenFn> {
  if (!isTauriWebview()) {
    return () => {};
  }
  const appWindow = getCurrentWindow();
  return appWindow.onResized(() => {
    void appWindow
      .isMaximized()
      .then((value) => handler(value))
      .catch(() => {});
  });
}

export async function applyWebviewZoom(factor: number): Promise<void> {
  if (isTauriWebview()) {
    try {
      await getCurrentWebview().setZoom(factor);
      return;
    } catch {
      // 回落到 CSS 缩放
    }
  }
  document.documentElement.style.zoom = String(factor);
}

export async function subscribeTaskEvents(
  handler: (payload: TaskEventPayload) => void,
): Promise<UnlistenFn> {
  if (isTauriWebview()) {
    return listen<TaskEventPayload>("zpack://task-event", (event) => {
      handler(event.payload);
    });
  }
  const source = acquireKylinEventSource();
  if (!source) {
    return () => {};
  }
  const listener = (event: MessageEvent) => {
    try {
      handler(JSON.parse(String(event.data)) as TaskEventPayload);
    } catch {
      // 忽略畸形事件
    }
  };
  source.addEventListener("zpack-task", listener as EventListener);
  return () => {
    source.removeEventListener("zpack-task", listener as EventListener);
    releaseKylinEventSource();
  };
}

function isValidSmbOrCifsUrl(candidate: string): boolean {
  try {
    const parsed = new URL(candidate);
    return (
      (parsed.protocol === "smb:" || parsed.protocol === "cifs:") &&
      parsed.hostname.length > 0
    );
  } catch {
    return false;
  }
}

function tryDecodeFileUrlToPosixPath(candidate: string): string | null {
  try {
    const parsed = new URL(candidate);
    if (parsed.protocol !== "file:") {
      return null;
    }
    if (parsed.hostname.length > 0 && parsed.hostname !== "localhost") {
      return null;
    }
    const decoded = decodeURIComponent(parsed.pathname);
    return decoded.startsWith("/") ? decoded : null;
  } catch {
    return null;
  }
}

function extractDroppedSmbUris(transfer: DataTransfer | null): string[] {
  if (!transfer) {
    return [];
  }
  const rawList = transfer.getData("text/uri-list") || transfer.getData("text/plain") || "";
  if (!rawList) {
    return [];
  }
  return rawList
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0 && !line.startsWith("#") && isValidSmbOrCifsUrl(line));
}

function extractKylinDropPathCandidates(transfer: DataTransfer | null): string[] {
  if (!transfer) {
    return [];
  }
  const combined = `${transfer.getData("text/uri-list") || ""}\n${transfer.getData("text/plain") || ""}`;
  const out: string[] = [];
  for (const rawLine of combined.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line || line.startsWith("#")) {
      continue;
    }
    if (isValidSmbOrCifsUrl(line) || line.startsWith("/")) {
      out.push(line);
      continue;
    }
    const posixFromFile = tryDecodeFileUrlToPosixPath(line);
    if (isString(posixFromFile)) {
      out.push(posixFromFile);
    }
  }
  return out;
}

interface WebkitFileEntryLike {
  readonly isFile: boolean;
  readonly isDirectory: boolean;
  readonly name: string;
  file?: (success: (file: File) => void, error?: (err: unknown) => void) => void;
  createReader?: () => {
    readEntries: (
      success: (entries: WebkitFileEntryLike[]) => void,
      error?: (err: unknown) => void,
    ) => void;
  };
}

function getWebkitEntryFromItem(item: DataTransferItem): WebkitFileEntryLike | null {
  const fn = (item as unknown as { webkitGetAsEntry?: () => WebkitFileEntryLike | null })
    .webkitGetAsEntry;
  return isFunction(fn) ? fn.call(item) : null;
}

async function resolveKylinBackendCandidates(
  token: string,
  candidates: string[],
): Promise<string[]> {
  if (candidates.length === 0) {
    return [];
  }
  try {
    const resp = await fetch("/api/drop/resolve", {
      method: "POST",
      headers: {
        "Content-Type": "application/json",
        "X-Zpack-Token": token,
      },
      body: JSON.stringify({ candidates }),
    });
    if (!resp.ok) {
      return [];
    }
    const parsed = (await resp.json()) as { paths?: unknown };
    return Array.isArray(parsed.paths)
      ? parsed.paths.filter((item): item is string => isString(item) && item.length > 0)
      : [];
  } catch {
    return [];
  }
}

async function uploadSingleKylinDropNode(
  token: string,
  batchId: string,
  relPath: string,
  fileOrNullForDir: File | null,
): Promise<string | null> {
  const headers: Record<string, string> = {
    "Content-Type": "application/octet-stream",
    "X-Zpack-Token": token,
    "X-Zpack-Drop-Batch": batchId,
    "X-Zpack-Drop-Relpath": encodeURIComponent(relPath),
  };
  if (isNull(fileOrNullForDir)) {
    headers["X-Zpack-Drop-Dir"] = "1";
  }
  const resp = await fetch("/api/drop/stage", {
    method: "POST",
    headers,
    body: isNull(fileOrNullForDir) ? new Uint8Array(0) : fileOrNullForDir,
  });
  if (!resp.ok) {
    return null;
  }
  const parsed = (await resp.json()) as { topPath?: unknown };
  return isString(parsed.topPath) && parsed.topPath.length > 0 ? parsed.topPath : null;
}

async function readAllDirectoryEntries(entry: WebkitFileEntryLike): Promise<WebkitFileEntryLike[]> {
  if (!isFunction(entry.createReader)) {
    return [];
  }
  const reader = entry.createReader();
  const collected: WebkitFileEntryLike[] = [];
  for (;;) {
    const batch = await new Promise<WebkitFileEntryLike[]>((resolve) => {
      reader.readEntries(
        (items) => resolve(Array.isArray(items) ? items : []),
        () => resolve([]),
      );
    });
    if (batch.length === 0) {
      break;
    }
    collected.push(...batch);
  }
  return collected;
}

async function stageWebkitEntryRecursive(
  token: string,
  batchId: string,
  entry: WebkitFileEntryLike,
  relPrefix: string,
  topPathsOut: string[],
  seenTop: Set<string>,
): Promise<void> {
  const relPath = relPrefix ? `${relPrefix}/${entry.name}` : entry.name;
  if (entry.isFile && isFunction(entry.file)) {
    const fileObj = await new Promise<File | null>((resolve) => {
      entry.file?.(
        (f) => resolve(f),
        () => resolve(null),
      );
    });
    if (isNotNil(fileObj)) {
      const top = await uploadSingleKylinDropNode(token, batchId, relPath, fileObj);
      if (isString(top) && !seenTop.has(top)) {
        seenTop.add(top);
        topPathsOut.push(top);
      }
    }
    return;
  }
  if (entry.isDirectory) {
    const children = await readAllDirectoryEntries(entry);
    if (children.length === 0) {
      const top = await uploadSingleKylinDropNode(token, batchId, relPath, null);
      if (isString(top) && !seenTop.has(top)) {
        seenTop.add(top);
        topPathsOut.push(top);
      }
      return;
    }
    for (const child of children) {
      await stageWebkitEntryRecursive(token, batchId, child, relPath, topPathsOut, seenTop);
    }
  }
}

export async function subscribeNativeDrop(
  handler: (event: NativeDropEvent) => void,
): Promise<UnlistenFn> {
  // Kylin 浏览器桥接窗：完整接管系统文件管理器（Peony）与桌面拖入的文件、文件夹及 SMB 链接
  if (!isTauriWebview()) {
    const isExternalKylinDrag = (transfer: DataTransfer | null): boolean => {
      if (!transfer) {
        return false;
      }
      const types = Array.from(transfer.types);
      return types.includes("Files") || types.includes("text/uri-list");
    };

    const handleKylinDragEnterOrOver = (event: DragEvent) => {
      if (!isExternalKylinDrag(event.dataTransfer)) {
        return;
      }
      event.preventDefault();
      if (event.dataTransfer) {
        event.dataTransfer.dropEffect = "copy";
      }
      handler({
        type: event.type === "dragenter" ? "enter" : "over",
        paths: [],
        position: { x: event.clientX, y: event.clientY },
      });
    };

    const handleKylinDragLeave = (event: DragEvent) => {
      const related = event.relatedTarget as Node | null;
      if (isNull(related) || !document.documentElement.contains(related)) {
        handler({ type: "leave", paths: [] });
      }
    };

    const handleKylinDrop = (event: DragEvent) => {
      const dt = event.dataTransfer;
      if (!dt || (!isExternalKylinDrag(dt) && extractDroppedSmbUris(dt).length === 0)) {
        return;
      }
      event.preventDefault();
      const dropPos = { x: event.clientX, y: event.clientY };
      handler({ type: "leave", paths: [] });

      // 必须在同步 drop 帧内抓取 URI 列表、FileSystemEntry 与 File 快照（异步后浏览器会清空 DataTransfer）
      const pathCandidates = extractKylinDropPathCandidates(dt);
      const webkitEntries: WebkitFileEntryLike[] = [];
      if (dt.items) {
        for (let idx = 0; idx < dt.items.length; idx += 1) {
          const item = dt.items[idx];
          if (item.kind === "file") {
            const entry = getWebkitEntryFromItem(item);
            if (isNotNil(entry)) {
              webkitEntries.push(entry);
            }
          }
        }
      }
      const rawFiles = Array.from(dt.files);
      const token = getKylinBridgeToken();

      void (async () => {
        if (!token) {
          const smbOnly = extractDroppedSmbUris(dt);
          if (smbOnly.length > 0) {
            handler({ type: "drop", paths: smbOnly, position: dropPos });
          }
          return;
        }
        // 1. 若 X11 / Peony 暴露了本地 file:// 或 smb:// URI，优先走后端零拷贝直解
        const directPaths = await resolveKylinBackendCandidates(token, pathCandidates);
        if (directPaths.length > 0) {
          handler({ type: "drop", paths: directPaths, position: dropPos });
          return;
        }

        // 2. 标准 Chromium 沙盒拖放：流式递归落盘到本机 .zpack-drop-cache（支持文件夹嵌套与超大文件零内存驻留）
        const batchId = `${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 8)}`;
        const topPaths: string[] = [];
        const seenTop = new Set<string>();

        if (webkitEntries.length > 0) {
          for (const entry of webkitEntries) {
            await stageWebkitEntryRecursive(token, batchId, entry, "", topPaths, seenTop);
          }
        } else {
          for (const fileObj of rawFiles) {
            const top = await uploadSingleKylinDropNode(token, batchId, fileObj.name, fileObj);
            if (isString(top) && !seenTop.has(top)) {
              seenTop.add(top);
              topPaths.push(top);
            }
          }
        }

        if (topPaths.length > 0) {
          handler({ type: "drop", paths: topPaths, position: dropPos });
        }
      })();
    };

    if (isBrowser()) {
      window.addEventListener("dragenter", handleKylinDragEnterOrOver);
      window.addEventListener("dragover", handleKylinDragEnterOrOver);
      window.addEventListener("dragleave", handleKylinDragLeave);
      window.addEventListener("drop", handleKylinDrop);
    }

    return () => {
      if (isBrowser()) {
        window.removeEventListener("dragenter", handleKylinDragEnterOrOver);
        window.removeEventListener("dragover", handleKylinDragEnterOrOver);
        window.removeEventListener("dragleave", handleKylinDragLeave);
        window.removeEventListener("drop", handleKylinDrop);
      }
    };
  }

  // Tauri 原生桌面壳：仅用 HTML5 兜底非本地 Files 的 `smb://` / `cifs://` 链接拖入，不干扰 Tauri 原生文件拖放与 @dnd-kit Pointer 排序
  const isNonFileUriDrag = (transfer: DataTransfer | null): boolean => {
    if (!transfer) {
      return false;
    }
    const types = Array.from(transfer.types);
    return !types.includes("Files") && (types.includes("text/uri-list") || types.includes("text/plain"));
  };

  const handleWindowDragOver = (event: DragEvent) => {
    if (isNonFileUriDrag(event.dataTransfer)) {
      event.preventDefault();
    }
  };

  const handleWindowDrop = (event: DragEvent) => {
    if (!isNonFileUriDrag(event.dataTransfer)) {
      return;
    }
    const smbUris = extractDroppedSmbUris(event.dataTransfer);
    if (smbUris.length > 0) {
      event.preventDefault();
      handler({ type: "drop", paths: smbUris });
    }
  };

  if (isBrowser()) {
    window.addEventListener("dragover", handleWindowDragOver);
    window.addEventListener("drop", handleWindowDrop);
  }

  const detachHtmlDrop = () => {
    if (isBrowser()) {
      window.removeEventListener("dragover", handleWindowDragOver);
      window.removeEventListener("drop", handleWindowDrop);
    }
  };

  const unlistenTauri = await getCurrentWebview().onDragDropEvent((event) => {
    const payload = event.payload;
    const dpr =
      isBrowser() && window.devicePixelRatio > 0
        ? window.devicePixelRatio
        : 1;
    const toLogical = (pos?: { x: number; y: number }) =>
      pos ? { x: pos.x / dpr, y: pos.y / dpr } : undefined;
    if (payload.type === "enter") {
      handler({ type: "enter", paths: payload.paths, position: toLogical(payload.position) });
    } else if (payload.type === "over") {
      handler({ type: "over", paths: [], position: toLogical(payload.position) });
    } else if (payload.type === "drop") {
      handler({ type: "drop", paths: payload.paths, position: toLogical(payload.position) });
    } else {
      handler({ type: "leave", paths: [] });
    }
  });

  return () => {
    detachHtmlDrop();
    unlistenTauri();
  };
}
