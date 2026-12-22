import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import type { EngineInfo, EngineReply, PathInfo } from "@/types/app";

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
}

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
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
    extra: extra ?? null,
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
    stdinText: options?.stdinText ?? null,
    workingDir: options?.workingDir ?? null,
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

export async function pickFiles(options: {
  title?: string;
  multiple?: boolean;
  directory?: boolean;
  filters?: FileDialogFilter[];
}): Promise<string[]> {
  if (!isTauriRuntime()) {
    return [];
  }
  const picked = await openDialog({
    title: options.title,
    multiple: options.multiple ?? false,
    directory: options.directory ?? false,
    filters: options.filters,
  });
  if (!picked) {
    return [];
  }
  return Array.isArray(picked) ? picked : [picked];
}

export async function minimizeWindow(): Promise<void> {
  if (!isTauriRuntime()) {
    return;
  }
  await getCurrentWindow().minimize();
}

export async function toggleMaximizeWindow(): Promise<void> {
  if (!isTauriRuntime()) {
    return;
  }
  await getCurrentWindow().toggleMaximize();
}

export async function closeWindow(): Promise<void> {
  if (!isTauriRuntime()) {
    return;
  }
  await getCurrentWindow().close();
}

export async function isWindowMaximized(): Promise<boolean> {
  if (!isTauriRuntime()) {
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
  if (!isTauriRuntime()) {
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
  if (isTauriRuntime()) {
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
  if (!isTauriRuntime()) {
    return () => {};
  }
  return listen<TaskEventPayload>("zpack://task-event", (event) => {
    handler(event.payload);
  });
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

export async function subscribeNativeDrop(
  handler: (event: NativeDropEvent) => void,
): Promise<UnlistenFn> {
  // WebView HTML5 URI 拖放兜底：仅接管非本地 Files 的 `smb://` / `cifs://` 链接拖入（如 Linux 文件管理器地址栏/KDE/访达服务器链接），不干扰 Tauri 原生文件拖放与 @dnd-kit Pointer 排序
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

  if (typeof window !== "undefined") {
    window.addEventListener("dragover", handleWindowDragOver);
    window.addEventListener("drop", handleWindowDrop);
  }

  const detachHtmlDrop = () => {
    if (typeof window !== "undefined") {
      window.removeEventListener("dragover", handleWindowDragOver);
      window.removeEventListener("drop", handleWindowDrop);
    }
  };

  if (!isTauriRuntime()) {
    return detachHtmlDrop;
  }

  const unlistenTauri = await getCurrentWebview().onDragDropEvent((event) => {
    const payload = event.payload;
    if (payload.type === "enter") {
      handler({ type: "enter", paths: payload.paths });
    } else if (payload.type === "over") {
      handler({ type: "over", paths: [] });
    } else if (payload.type === "drop") {
      handler({ type: "drop", paths: payload.paths });
    } else {
      handler({ type: "leave", paths: [] });
    }
  });

  return () => {
    detachHtmlDrop();
    unlistenTauri();
  };
}
