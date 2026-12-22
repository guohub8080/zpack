import { useAtom } from "jotai";
import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import {
  applyWebviewZoom,
  cancelEngineTask,
  countArchiveVolumes,
  fetchEngineInfo,
  measurePaths,
  openFolderInExplorer,
  resolveParentDir,
  runBriefCommand,
  startEngineTask,
  startEngineTaskPipeline,
  subscribeTaskEvents,
  type TaskEventPayload,
} from "@/lib/bridge";
import {
  buildArchiveArgs,
  parseArchiveCheck,
  parseArchiveListing,
  type ArchiveCheckState,
  type ArchiveListing,
} from "@/lib/archiveSpec";
import {
  isLikelyPemFile,
  type Base64Record,
  type Base64WorkMode,
  type CipherFileResult,
  type CipherInputMode,
  type CipherKeySource,
  type GeneratedKeypairResult,
  type HashAlgorithmId,
  type HashManifestCheckReport,
  type HashResultItem,
  type HashWorkMode,
  type KeySaveMode,
  type RandomCountPreset,
  type RsaKeyBits,
  type UuidFormatVariant,
} from "@/lib/cryptoSpec";
import { displayLeafName, humanSize } from "@/lib/format";
import {
  extractFileExtension,
  isLikelyVideoPath,
  parseMediaInfoReport,
  type AudioCompressMode,
  type AudioOutputChoice,
  type ImageCompressMode,
  type ImageCompressStrategy,
  type ImageFormatExt,
  type ImageTargetPreset,
  type MediaInfoReport,
  type NewImagePpiMode,
  type NewImagePresetCategory,
  type NewImageUnit,
  type VideoCodecOption,
  type VideoFormatExt,
  type VideoHwAccelMode,
  type VideoScreenPreset,
  type VideoTargetMode,
} from "@/lib/mediaSpec";
import {
  formatMmDimensions,
  inspectPdfDocument,
  matchKnownPaperName,
  resolvePageViewingMetrics,
  type PdfOrientation,
} from "@/lib/pdfSpec";
import {
  contentAlignAtom,
  donePolicyAtom,
  maxConcurrentTasksAtom,
  scaleAtom,
  TASK_HISTORY_STORAGE_KEY,
  themeAtom,
} from "@/store/preferences";
import {
  UI_SCALES,
  type AppSettings,
  type BurnDevice,
  type BurnWriteMode,
  type CompressFormat,
  type ContentAlign,
  type DonePolicy,
  type EngineInfo,
  type EngineReply,
  type ExtractInspect,
  type MaxConcurrentTasks,
  type OfficeEngine,
  type OfficeInstall,
  type PageId,
  type PdfInfoReport,
  type TaskItem,
  type TaskLogEntry,
  type TaskSummarizeKind,
  type ThemeMode,
  type ToastMessage,
  type TrackedEntry,
  type UiScaleKey,
} from "@/types/app";

const MAX_LOGS_PER_TASK = 300;
const MAX_PERSISTED_TASKS = 40;
const MAX_PERSISTED_LOGS_PER_TASK = 30;
const TOAST_TTL_MS = 4200;
/** 归档浏览输入密码后防抖重新列出清单的等待毫秒数 */
const ARCHIVE_RELIST_DEBOUNCE_MS = 350;

export interface LaunchTaskSpec {
  title: string;
  verb: string;
  summarizeKind: TaskSummarizeKind;
  summaryHint?: string;
  args: string[];
  workingDir?: string | null;
  stdinText?: string | null;
  folder?: string | null;
  product?: string | null;
  partialArchive?: string | null;
  cleanupFiles?: string[] | null;
  openAfterOverride?: DonePolicy;
  navigateToTasks?: boolean;
}

export interface LaunchTaskPipelineSpec {
  title: string;
  verb: string;
  summarizeKind: TaskSummarizeKind;
  summaryHint?: string;
  steps: string[][];
  workingDir?: string | null;
  folder?: string | null;
  product?: string | null;
  partialOutput?: string | null;
  openAfterOverride?: DonePolicy;
  navigateToTasks?: boolean;
}

export interface CompressPageState {
  entries: TrackedEntry[];
  format: CompressFormat;
  level: number;
  nameOverride: string;
  outDirOverride: string;
  volumeValue: string;
  customVolume: string;
  encryptEnabled: boolean;
  password: string;
  advancedOpen: boolean;
}

export interface ExtractPageState {
  archivePath: string;
  archiveSize: number | null;
  inspecting: boolean;
  inspect: ExtractInspect | null;
  outDir: string;
  password: string;
}

export interface ArchiveBrowsePageState {
  archivePath: string;
  archiveSize: number | null;
  volumes: number;
  listingLoading: boolean;
  listing: ArchiveListing | null;
  check: ArchiveCheckState;
  password: string;
  query: string;
}

export interface BurnPageState {
  entries: TrackedEntry[];
  devices: BurnDevice[];
  probing: boolean;
  probeFailed: boolean;
  probeError: string;
  selectedDeviceIndex: number;
  writeMode: BurnWriteMode;
  speedStep: number;
  volumeId: string;
  blankBeforeBurn: boolean;
  probedOnce: boolean;
}

export interface VideoStudioPageState {
  sourcePath: string;
  sourceSize: number | null;
  inspecting: boolean;
  info: MediaInfoReport | null;
  inspectError: string;
  /** 空串为自定义，非空为内置场景预设 ID（wechat / bilibili / douyin / youtube / ...） */
  presetId: string;
  format: VideoFormatExt;
  targetMode: VideoTargetMode;
  customTarget: string;
  screen: VideoScreenPreset;
  codec: VideoCodecOption;
  crf: string;
  twoPass: boolean;
  hwaccel: VideoHwAccelMode;
  /** 导出时是否单遍同步烘焙显示元数据（`--bake`：旋转 / SAR / VFR / HDR） */
  bakeMetadata: boolean;
  advancedOpen: boolean;
  outDirOverride: string;
}

export interface AudioStudioPageState {
  sourcePath: string;
  sourceSize: number | null;
  inspecting: boolean;
  info: MediaInfoReport | null;
  inspectError: string;
  outputChoice: AudioOutputChoice;
  compressMode: AudioCompressMode;
  bitrate: string;
  sampleRate: string;
  mono: boolean;
  advancedOpen: boolean;
  outDirOverride: string;
}

export interface ImageStudioEntry {
  path: string;
  size: number | null;
  isJpeg: boolean | null;
  format: string;
  width: number | null;
  height: number | null;
  colorModel: string;
  orientation: number;
  displayWidth: number | null;
  displayHeight: number | null;
  isLivePhoto: boolean;
  liveVideoPath: string;
  inspecting: boolean;
}

export interface ImageStudioPageState {
  entries: ImageStudioEntry[];
  format: ImageFormatExt;
  compressMode: ImageCompressMode;
  quality: number;
  target: ImageTargetPreset;
  customTarget: string;
  strategy: ImageCompressStrategy;
  outDirOverride: string;
}

export const IMAGE_TOOL_KEYS = [
  "image-resize",
  "image-rotate",
  "image-crop",
  "image-watermark",
  "image-filter",
  "image-merge",
  "image-livephoto",
] as const;

export type ImageToolKey = (typeof IMAGE_TOOL_KEYS)[number];

export function isImageToolKey(page: PageId): page is ImageToolKey {
  return (IMAGE_TOOL_KEYS as readonly string[]).includes(page);
}

export interface ImageToolSlot {
  entries: ImageStudioEntry[];
  outDirOverride: string;
}

export interface ImageNewPageState {
  presetCategory: NewImagePresetCategory;
  width: string;
  height: string;
  unit: NewImageUnit;
  ppiMode: NewImagePpiMode;
  customPpi: string;
  format: ImageFormatExt;
  color: string;
  fileStem: string;
  outDirOverride: string;
}

export const VIDEO_TOOL_KEYS = [
  "video-clip",
  "video-split",
  "video-speed",
  "video-merge",
  "video-mux",
  "video-demux",
  "video-rotate",
  "video-crop",
  "video-delogo",
  "video-watermark",
  "video-subtitle",
  "video-filter",
  "video-metadata",
  "video-gif",
  "video-screenshot",
  "video-cover",
  "video-insert-frame",
] as const;

export type VideoToolKey = (typeof VIDEO_TOOL_KEYS)[number];

export function isVideoToolKey(page: PageId): page is VideoToolKey {
  return (VIDEO_TOOL_KEYS as readonly string[]).includes(page);
}

export const AUDIO_TOOL_KEYS = [
  "audio-merge",
  "audio-mix",
  "audio-clip",
  "audio-split",
  "audio-filter",
  "audio-cover",
  "audio-metadata",
] as const;

export type AudioToolKey = (typeof AUDIO_TOOL_KEYS)[number];

export function isAudioToolKey(page: PageId): page is AudioToolKey {
  return (AUDIO_TOOL_KEYS as readonly string[]).includes(page);
}

function createEmptyMediaSlot(): VideoToolSlot {
  return {
    sourcePath: "",
    sourceSize: null,
    extraPaths: [],
    inspecting: false,
    info: null,
    inspectError: "",
    outDirOverride: "",
  };
}

function buildMediaSlots<TKey extends string>(keys: readonly TKey[]): Record<TKey, VideoToolSlot> {
  return Object.fromEntries(keys.map((key) => [key, createEmptyMediaSlot()])) as Record<
    TKey,
    VideoToolSlot
  >;
}

function buildSeqRecord<TKey extends string>(keys: readonly TKey[]): Record<TKey, number> {
  return Object.fromEntries(keys.map((key) => [key, 0])) as Record<TKey, number>;
}

function buildImageSlots(): Record<ImageToolKey, ImageToolSlot> {
  return Object.fromEntries(
    IMAGE_TOOL_KEYS.map((key) => [key, { entries: [] as ImageStudioEntry[], outDirOverride: "" }]),
  ) as Record<ImageToolKey, ImageToolSlot>;
}

export interface VideoToolSlot {
  sourcePath: string;
  sourceSize: number | null;
  extraPaths: string[];
  inspecting: boolean;
  info: MediaInfoReport | null;
  inspectError: string;
  outDirOverride: string;
}

export type SingleMediaPageId = "media" | VideoToolKey | "audio" | AudioToolKey;

export interface PdfMergeItem {
  path: string;
  size: number | null;
  pageCount: number | null;
  paperLabel: string;
  inspecting: boolean;
  error: string;
}

export interface PdfMergePageState {
  items: PdfMergeItem[];
  nameOverride: string;
  outDirOverride: string;
  password: string;
}

export interface PdfSingleDocBaseState {
  sourcePath: string;
  password: string;
  inspecting: boolean;
  report: PdfInfoReport | null;
  error: string;
  needsPassword: boolean;
  outDirOverride: string;
}

export interface PdfEditPageState extends PdfSingleDocBaseState {
  pageOrder: number[];
  pageRotations: Record<number, PdfOrientation>;
  pageMirrors: Record<number, boolean>;
  deletedPages: number[];
  pagesSpec: string;
  resizeEnabled: boolean;
  resizeScope: "all" | "selected";
  resizePreset: string;
  resizeCustomWidth: string;
  resizeCustomHeight: string;
}

export type OfficeWorkMode = "to-pdf" | "upgrade";

export interface OfficeSlotState {
  sourcePath: string;
  sourceSize: number | null;
  outDirOverride: string;
  priority: string[];
  priorityInitialized: boolean;
}

export interface OfficePageState {
  slots: Record<OfficeWorkMode, OfficeSlotState>;
  engines: OfficeEngine[];
  detecting: boolean;
  detectedOnce: boolean;
  detectError: string;
}

export type PdfSingleToolKey =
  | "pdf-split"
  | "pdf-to-images"
  | "pdf-compress"
  | "pdf-encrypt"
  | "pdf-decrypt"
  | "pdf-to-text";

export interface PdfSingleToolSlot {
  pdfPath: string;
  password: string;
  outDirOverride: string;
}

export interface PdfToolsPageState {
  imagePaths: string[];
  fromImagesOutDir: string;
  slots: Record<PdfSingleToolKey, PdfSingleToolSlot>;
}

export interface EbookPageState {
  sourcePath: string;
  sourceSize: number | null;
  targetExt: ".epub" | ".txt" | ".html" | ".mobi" | ".azw3";
  title: string;
  author: string;
  outDirOverride: string;
}

export interface RenamePageState {
  paths: string[];
}

export interface KeysPageState {
  bits: RsaKeyBits;
  saveMode: KeySaveMode;
  prefixName: string;
  outDirOverride: string;
  result: GeneratedKeypairResult | null;
  error: string;
}

export interface CipherPageState {
  inputMode: CipherInputMode;
  keySource: CipherKeySource;
  keyPath: string;
  keySize: number | null;
  keyPem: string;
  textInput: string;
  filePath: string;
  fileSize: number | null;
  outDirOverride: string;
  textResult: string;
  textResultBinaryBytes: number | null;
  fileResult: CipherFileResult | null;
  error: string;
}

export interface Base64PageState {
  mode: Base64WorkMode;
  textInput: string;
  history: Base64Record[];
  filePath: string;
  fileSize: number | null;
  outDirOverride: string;
  fileResult: CipherFileResult | null;
  error: string;
}

export interface HashPageState {
  mode: HashWorkMode;
  entries: TrackedEntry[];
  algorithm: HashAlgorithmId;
  expect: string;
  results: HashResultItem[];
  manifestOutput: string;
  manifestPath: string;
  manifestSize: number | null;
  manifestReport: HashManifestCheckReport | null;
  error: string;
}

export interface RandomPageState {
  length: number;
  passwordCount: RandomCountPreset;
  lower: boolean;
  upper: boolean;
  digit: boolean;
  symbol: boolean;
  symbolGroups: string[];
  customCharset: string;
  passwordItems: string[];
  passwordError: string;
  uuidFormat: UuidFormatVariant;
  uuidCount: RandomCountPreset;
  uuidItems: string[];
  uuidError: string;
}

interface AppContextValue {
  activePage: PageId;
  setActivePage: (page: PageId) => void;
  homeEntries: TrackedEntry[];
  ingestHomePaths: (paths: string[], mode?: "replace" | "append") => Promise<void>;
  removeHomeEntry: (path: string) => void;
  clearHomeEntries: () => void;
  handoffPathsToPage: (
    targetPage: PageId,
    paths: string[],
    options?: { hashMode?: HashWorkMode },
  ) => Promise<void>;
  settings: AppSettings;
  effectiveScaleKey: UiScaleKey;
  setTheme: (theme: ThemeMode) => void;
  setScale: (scale: UiScaleKey) => void;
  stepScale: (delta: 1 | -1) => void;
  resetScale: () => void;
  setDonePolicy: (policy: DonePolicy) => void;
  setContentAlign: (align: ContentAlign) => void;
  setMaxConcurrentTasks: (limit: MaxConcurrentTasks) => void;
  engineInfo: EngineInfo | null;
  engineLoading: boolean;
  refreshEngineInfo: () => Promise<void>;
  tasks: TaskItem[];
  runningCount: number;
  finishedCount: number;
  launchTask: (spec: LaunchTaskSpec) => Promise<boolean>;
  launchTaskPipeline: (spec: LaunchTaskPipelineSpec) => Promise<boolean>;
  cancelTask: (taskId: string) => Promise<void>;
  removeTask: (taskId: string) => void;
  clearFinishedTasks: () => void;
  toasts: ToastMessage[];
  pushToast: (kind: ToastMessage["kind"], text: string) => void;
  dismissToast: (id: string) => void;
  compressState: CompressPageState;
  setCompressState: React.Dispatch<React.SetStateAction<CompressPageState>>;
  addCompressPaths: (paths: string[]) => Promise<void>;
  extractState: ExtractPageState;
  setExtractState: React.Dispatch<React.SetStateAction<ExtractPageState>>;
  archiveState: ArchiveBrowsePageState;
  setArchiveState: React.Dispatch<React.SetStateAction<ArchiveBrowsePageState>>;
  selectArchiveBrowsePaths: (paths: string[]) => Promise<void>;
  updateArchiveBrowsePassword: (password: string) => void;
  relistArchiveBrowse: (archivePathOverride?: string, passwordOverride?: string) => Promise<void>;
  runArchiveBrowseCheck: () => Promise<void>;
  clearArchiveBrowse: () => void;
  handoffArchiveToExtract: () => void;
  burnState: BurnPageState;
  setBurnState: React.Dispatch<React.SetStateAction<BurnPageState>>;
  addBurnPaths: (paths: string[]) => Promise<void>;
  videoStudioState: VideoStudioPageState;
  setVideoStudioState: React.Dispatch<React.SetStateAction<VideoStudioPageState>>;
  videoToolSlots: Record<VideoToolKey, VideoToolSlot>;
  setVideoToolSlots: React.Dispatch<React.SetStateAction<Record<VideoToolKey, VideoToolSlot>>>;
  audioStudioState: AudioStudioPageState;
  setAudioStudioState: React.Dispatch<React.SetStateAction<AudioStudioPageState>>;
  audioToolSlots: Record<AudioToolKey, VideoToolSlot>;
  setAudioToolSlots: React.Dispatch<React.SetStateAction<Record<AudioToolKey, VideoToolSlot>>>;
  imageStudioState: ImageStudioPageState;
  setImageStudioState: React.Dispatch<React.SetStateAction<ImageStudioPageState>>;
  imageToolSlots: Record<ImageToolKey, ImageToolSlot>;
  setImageToolSlots: React.Dispatch<React.SetStateAction<Record<ImageToolKey, ImageToolSlot>>>;
  imageNewState: ImageNewPageState;
  setImageNewState: React.Dispatch<React.SetStateAction<ImageNewPageState>>;
  selectSingleFileForPage: (page: SingleMediaPageId, paths: string[]) => Promise<void>;
  addImageStudioPaths: (paths: string[]) => Promise<void>;
  addImagePathsForTool: (tool: "image" | ImageToolKey, paths: string[]) => Promise<void>;
  pdfMergeState: PdfMergePageState;
  setPdfMergeState: React.Dispatch<React.SetStateAction<PdfMergePageState>>;
  addPdfMergePaths: (paths: string[]) => Promise<void>;
  pdfEditState: PdfEditPageState;
  setPdfEditState: React.Dispatch<React.SetStateAction<PdfEditPageState>>;
  loadPdfEditSource: (path: string, password?: string) => Promise<void>;
  officeState: OfficePageState;
  setOfficeState: React.Dispatch<React.SetStateAction<OfficePageState>>;
  selectOfficeFile: (mode: OfficeWorkMode, paths: string[]) => Promise<void>;
  detectOfficeEngines: () => Promise<void>;
  pdfToolsState: PdfToolsPageState;
  setPdfToolsState: React.Dispatch<React.SetStateAction<PdfToolsPageState>>;
  ebookState: EbookPageState;
  setEbookState: React.Dispatch<React.SetStateAction<EbookPageState>>;
  selectEbookFile: (paths: string[]) => Promise<void>;
  renameState: RenamePageState;
  setRenameState: React.Dispatch<React.SetStateAction<RenamePageState>>;
  addRenamePaths: (paths: string[]) => Promise<void>;
  keysState: KeysPageState;
  setKeysState: React.Dispatch<React.SetStateAction<KeysPageState>>;
  encryptState: CipherPageState;
  setEncryptState: React.Dispatch<React.SetStateAction<CipherPageState>>;
  decryptState: CipherPageState;
  setDecryptState: React.Dispatch<React.SetStateAction<CipherPageState>>;
  handoffKeyToCipher: (
    direction: "encrypt" | "decrypt",
    source: CipherKeySource,
    value: string,
  ) => void;
  handoffCipherText: (direction: "encrypt" | "decrypt", text: string) => void;
  handoffCipherFile: (direction: "encrypt" | "decrypt", filePath: string) => Promise<void>;
  dropPathsForCipher: (direction: "encrypt" | "decrypt", paths: string[]) => Promise<void>;
  base64State: Base64PageState;
  setBase64State: React.Dispatch<React.SetStateAction<Base64PageState>>;
  selectBase64File: (paths: string[]) => Promise<void>;
  hashState: HashPageState;
  setHashState: React.Dispatch<React.SetStateAction<HashPageState>>;
  addHashPaths: (paths: string[]) => Promise<void>;
  selectHashManifest: (paths: string[]) => Promise<void>;
  randomState: RandomPageState;
  setRandomState: React.Dispatch<React.SetStateAction<RandomPageState>>;
}

/** HMR 重载时复用的全局上下文键，避免 AppContext 实例重建导致 Provider/Consumer 失配 */
const APP_CONTEXT_GLOBAL_KEY = Symbol.for("zpack.gui.AppContext");

const globalRegistry = globalThis as Record<symbol, React.Context<AppContextValue | null> | undefined>;
const AppContext =
  globalRegistry[APP_CONTEXT_GLOBAL_KEY] ??
  (globalRegistry[APP_CONTEXT_GLOBAL_KEY] = createContext<AppContextValue | null>(null));

function defaultScaleForOs(osName: string | undefined): UiScaleKey {
  if (osName === "windows") {
    return "115";
  }
  if (!osName && typeof navigator !== "undefined" && /Windows/i.test(navigator.userAgent)) {
    return "115";
  }
  return "100";
}

function parseReplyData(reply: EngineReply): Record<string, unknown> | null {
  if (!reply.data) {
    return null;
  }
  try {
    const parsed: unknown = JSON.parse(reply.data);
    if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
      return parsed as Record<string, unknown>;
    }
    return null;
  } catch {
    return null;
  }
}

function readStringField(data: Record<string, unknown> | null, key: string): string | null {
  const value = data?.[key];
  return typeof value === "string" && value.length > 0 ? value : null;
}

function readNumberField(data: Record<string, unknown> | null, key: string): number {
  const value = data?.[key];
  return typeof value === "number" && Number.isFinite(value) ? value : 0;
}

function formatLocalTimestamp(date: Date): string {
  const pad = (value: number) => String(value).padStart(2, "0");
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
}

function buildSuccessLogMessage(task: TaskItem): string {
  const summary = task.result?.trim() || "已完成";
  const prefix = `${task.verb}成功：${summary}`;
  return task.product ? `${prefix} · 输出：${task.product}` : prefix;
}

async function applyTaskSummary(task: TaskItem, reply: EngineReply): Promise<TaskItem> {
  const data = parseReplyData(reply);
  let folder = task.folder;
  let product = task.product;
  let result = `${task.verb}完成`;

  if (task.summarizeKind === "compress") {
    const archivePath = readStringField(data, "archive");
    if (archivePath) {
      product = archivePath;
      folder = await resolveParentDir(archivePath);
    }
    const fileCount = readNumberField(data, "file_count");
    const sizeBytes = readNumberField(data, "size_bytes");
    if (fileCount > 0) {
      result = `${fileCount} 个文件 · ${humanSize(sizeBytes)}`;
    } else if (product) {
      result = displayLeafName(product);
    }
  } else if (task.summarizeKind === "extract") {
    const outputPath = readStringField(data, "output");
    if (outputPath) {
      product = outputPath;
      folder = await resolveParentDir(outputPath);
    }
    const fileCount = readNumberField(data, "file_count");
    const skipped = readNumberField(data, "skipped");
    const sizeText = humanSize(readNumberField(data, "size_bytes"));
    if (fileCount === 0 && skipped === 0) {
      result = "解压完成";
    } else if (fileCount === 0) {
      result = `没有新文件（已存在的 ${skipped} 项已跳过）`;
    } else if (skipped === 0) {
      result = `${fileCount} 个文件 · ${sizeText}`;
    } else {
      result = `${fileCount} 个文件 · ${sizeText} · 跳过 ${skipped}`;
    }
  } else if (task.summarizeKind === "burn") {
    product = null;
    folder = null;
    const parts = ["刻录完成"];
    const sizeBytes = readNumberField(data, "size_bytes");
    if (sizeBytes > 0) {
      parts.push(`镜像 ${humanSize(sizeBytes)}`);
    }
    const mode = readStringField(data, "mode");
    if (mode === "mastered") {
      parts.push("已封盘");
    } else if (mode) {
      parts.push("不封盘");
    }
    if (data?.blank === true) {
      parts.push("先擦空过");
    }
    result = parts.join(" · ");
  } else if (
    task.summarizeKind === "video-convert" ||
    task.summarizeKind === "video-compress" ||
    task.summarizeKind === "audio-convert" ||
    task.summarizeKind === "audio-compress" ||
    task.summarizeKind === "image-convert" ||
    task.summarizeKind === "image-compress" ||
    task.summarizeKind === "image-new"
  ) {
    const outputPath = readStringField(data, "output");
    if (outputPath) {
      product = outputPath;
      folder = await resolveParentDir(outputPath);
    }
    const sizeBytes =
      readNumberField(data, "size_bytes") || readNumberField(data, "output_size_bytes");
    let summary =
      outputPath && sizeBytes > 0
        ? `${displayLeafName(outputPath)} · ${humanSize(sizeBytes)}`
        : outputPath
          ? displayLeafName(outputPath)
          : `${task.verb}完成`;

    if (task.summarizeKind === "video-convert") {
      const mode = readStringField(data, "mode");
      if (mode === "remux") {
        summary += " · 无损直拷";
      } else if (mode === "audio-only") {
        summary += " · 画面直拷";
      } else if (mode === "full") {
        summary += " · 已重编码";
      }
    } else if (
      task.summarizeKind === "video-compress" ||
      task.summarizeKind === "audio-compress"
    ) {
      if (data?.already_fit === true) {
        summary += "（源已达标）";
      } else {
        const originalBytes = readNumberField(data, "original_size_bytes");
        if (originalBytes > 0 && sizeBytes > 0) {
          const percent = Math.round((sizeBytes * 100) / originalBytes);
          summary += `（原 ${humanSize(originalBytes)}，压至 ${percent}%）`;
        }
      }
      if (task.summarizeKind === "audio-compress") {
        const origBps = readNumberField(data, "original_bitrate");
        const nextBps = readNumberField(data, "bitrate");
        if (origBps > 0 && nextBps > 0) {
          summary += ` · ${Math.round(origBps / 1000)}k → ${Math.round(nextBps / 1000)}k`;
        }
        if (data?.mono === true) {
          summary += " · 单声道";
        }
      }
    } else if (task.summarizeKind === "audio-convert") {
      const bitrate = readNumberField(data, "bitrate");
      if (bitrate > 0) {
        summary += ` · ${Math.round(bitrate / 1000)}k`;
      }
      if (data?.mono === true) {
        summary += " · 单声道";
      }
    } else if (task.summarizeKind === "image-compress") {
      if (data?.already_fit === true) {
        summary += "（源已达标）";
      } else {
        const originalBytes = readNumberField(data, "original_size_bytes");
        const scalePercent = readNumberField(data, "scale_percent");
        const strategy = readStringField(data, "strategy");
        const details: string[] = [];
        if (originalBytes > 0) {
          details.push(`原 ${humanSize(originalBytes)}`);
        }
        if (scalePercent > 0 && scalePercent !== 100) {
          details.push(`缩至 ${scalePercent}%`);
        }
        if (strategy === "last-resort") {
          details.push("画质已降级");
        }
        if (details.length > 0) {
          summary += `（${details.join("，")}）`;
        }
      }
    }
    result = summary;
  } else if (task.summarizeKind === "pdf-merge") {
    const outputPath = readStringField(data, "output");
    if (outputPath) {
      product = outputPath;
      folder = await resolveParentDir(outputPath);
    }
    const inputCount = readNumberField(data, "input_count");
    const pageCount = readNumberField(data, "page_count");
    const sizeBytes = readNumberField(data, "size_bytes");
    result = `合并 ${inputCount} 份 · 共 ${pageCount} 页 · ${humanSize(sizeBytes)}`;
  } else if (task.summarizeKind === "pdf-edit") {
    const outputPath = readStringField(data, "output");
    if (outputPath) {
      product = outputPath;
      folder = await resolveParentDir(outputPath);
    }
    const sizeBytes = readNumberField(data, "size_bytes");
    const parts: string[] = [];
    if (task.summaryHint) {
      parts.push(task.summaryHint);
    }
    if (sizeBytes > 0) {
      parts.push(humanSize(sizeBytes));
    }
    result = parts.length > 0 ? parts.join(" · ") : `${task.verb}完成`;
  } else if (task.summarizeKind === "office") {
    const outputPath = readStringField(data, "output");
    if (outputPath) {
      product = outputPath;
      folder = await resolveParentDir(outputPath);
    }
    const sourceFmt = readStringField(data, "source_format");
    const targetFmt = readStringField(data, "target_format");
    const usedEngine = readStringField(data, "engine");
    const sizeBytes = readNumberField(data, "size_bytes");
    const parts: string[] = [];
    if (sourceFmt && targetFmt) {
      parts.push(`${sourceFmt.toUpperCase()} → ${targetFmt.toUpperCase()}`);
    }
    if (usedEngine) {
      parts.push(usedEngine);
    }
    if (sizeBytes > 0) {
      parts.push(humanSize(sizeBytes));
    }
    result = parts.length > 0 ? parts.join(" · ") : "文档转换完成";
  } else if (
    task.summarizeKind === "archive-convert" ||
    task.summarizeKind === "media-studio" ||
    task.summarizeKind === "image-studio" ||
    task.summarizeKind === "pdf-tools" ||
    task.summarizeKind === "ebook" ||
    task.summarizeKind === "generic"
  ) {
    const outputPath =
      readStringField(data, "output") ?? readStringField(data, "output_dir");
    if (outputPath) {
      product = readStringField(data, "output") ?? product;
      folder = readStringField(data, "output_dir") ?? (await resolveParentDir(outputPath));
    }
    const sizeBytes =
      readNumberField(data, "size_bytes") || readNumberField(data, "total_size_bytes");
    const count =
      readNumberField(data, "part_count") ||
      readNumberField(data, "count") ||
      readNumberField(data, "page_count");
    const detail = readStringField(data, "detail") ?? readStringField(data, "engine");
    const parts: string[] = [];
    if (task.summaryHint) {
      parts.push(task.summaryHint);
    } else if (detail) {
      parts.push(detail);
    }
    if (count > 0 && !task.summaryHint) {
      parts.push(`${count} 项`);
    }
    if (sizeBytes > 0) {
      parts.push(humanSize(sizeBytes));
    }
    result = parts.length > 0 ? parts.join(" · ") : `${task.verb}完成`;
  }

  return {
    ...task,
    status: "done",
    percent: 100,
    detail: "",
    folder,
    product,
    result,
    elapsedSeconds: (Date.now() - task.startedAt) / 1000,
  };
}

const IMAGE_EXTENSIONS = new Set(["iso", "img", "bin"]);

function isDiscImagePath(rawPath: string, isDir: boolean): boolean {
  if (isDir) {
    return false;
  }
  const leaf = displayLeafName(rawPath);
  const dotIndex = leaf.lastIndexOf(".");
  if (dotIndex < 0) {
    return false;
  }
  return IMAGE_EXTENSIONS.has(leaf.slice(dotIndex + 1).toLowerCase());
}

/** 从 localStorage 恢复最近已完成任务历史（重启后自动丢弃旧 running/queued 脏态） */
function loadPersistedTaskHistory(): TaskItem[] {
  if (typeof window === "undefined") {
    return [];
  }
  try {
    const raw = window.localStorage.getItem(TASK_HISTORY_STORAGE_KEY);
    if (!raw) {
      return [];
    }
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) {
      return [];
    }
    return parsed
      .filter(
        (item): item is TaskItem =>
          Boolean(item && typeof item === "object") &&
          typeof (item as TaskItem).id === "string" &&
          ((item as TaskItem).status === "done" ||
            (item as TaskItem).status === "failed" ||
            (item as TaskItem).status === "cancelled"),
      )
      .slice(0, MAX_PERSISTED_TASKS);
  } catch {
    return [];
  }
}

type PendingQueueEntry =
  | { placeholderId: string; kind: "single"; spec: LaunchTaskSpec }
  | { placeholderId: string; kind: "pipeline"; spec: LaunchTaskPipelineSpec };

export function AppProvider({ children }: { children: ReactNode }) {
  const [activePage, setActivePage] = useState<PageId>("home");
  const [homeEntries, setHomeEntries] = useState<TrackedEntry[]>([]);
  const [theme, setThemeAtom] = useAtom(themeAtom);
  const [scale, setScaleAtom] = useAtom(scaleAtom);
  const [donePolicy, setDonePolicyAtom] = useAtom(donePolicyAtom);
  const [contentAlign, setContentAlignAtom] = useAtom(contentAlignAtom);
  const [maxConcurrentTasks, setMaxConcurrentTasksAtom] = useAtom(maxConcurrentTasksAtom);
  const settings = useMemo<AppSettings>(
    () => ({ theme, scale, donePolicy, contentAlign, maxConcurrentTasks }),
    [theme, scale, donePolicy, contentAlign, maxConcurrentTasks],
  );
  const [engineInfo, setEngineInfo] = useState<EngineInfo | null>(null);
  const [engineLoading, setEngineLoading] = useState(true);
  const [tasks, setTasks] = useState<TaskItem[]>(loadPersistedTaskHistory);
  const [toasts, setToasts] = useState<ToastMessage[]>([]);
  const pendingQueueRef = useRef<PendingQueueEntry[]>([]);
  const queueSerialRef = useRef(1);
  const maxConcurrentRef = useRef<MaxConcurrentTasks>(maxConcurrentTasks);
  maxConcurrentRef.current = maxConcurrentTasks;

  const [compressState, setCompressState] = useState<CompressPageState>({
    entries: [],
    format: ".zip",
    level: 6,
    nameOverride: "",
    outDirOverride: "",
    volumeValue: "none",
    customVolume: "",
    encryptEnabled: false,
    password: "",
    advancedOpen: false,
  });

  const [extractState, setExtractState] = useState<ExtractPageState>({
    archivePath: "",
    archiveSize: null,
    inspecting: false,
    inspect: null,
    outDir: "",
    password: "",
  });

  const [archiveState, setArchiveState] = useState<ArchiveBrowsePageState>({
    archivePath: "",
    archiveSize: null,
    volumes: 1,
    listingLoading: false,
    listing: null,
    check: { status: "idle" },
    password: "",
    query: "",
  });
  const archiveStateRef = useRef<ArchiveBrowsePageState>(archiveState);
  archiveStateRef.current = archiveState;
  const archiveGenerationRef = useRef(0);
  const archiveRelistTimerRef = useRef<number | null>(null);

  const [burnState, setBurnState] = useState<BurnPageState>({
    entries: [],
    devices: [],
    probing: false,
    probeFailed: false,
    probeError: "",
    selectedDeviceIndex: 0,
    writeMode: "multi",
    speedStep: 0,
    volumeId: "",
    blankBeforeBurn: false,
    probedOnce: false,
  });

  const [videoStudioState, setVideoStudioState] = useState<VideoStudioPageState>({
    sourcePath: "",
    sourceSize: null,
    inspecting: false,
    info: null,
    inspectError: "",
    presetId: "",
    format: ".mp4",
    targetMode: "none",
    customTarget: "",
    screen: "",
    codec: "",
    crf: "",
    twoPass: false,
    hwaccel: "off",
    bakeMetadata: false,
    advancedOpen: false,
    outDirOverride: "",
  });
  const videoInspectSeqRef = useRef(0);
  const [videoToolSlots, setVideoToolSlots] = useState<Record<VideoToolKey, VideoToolSlot>>(() =>
    buildMediaSlots(VIDEO_TOOL_KEYS),
  );
  const videoSlotSeqRef = useRef<Record<VideoToolKey, number>>(buildSeqRecord(VIDEO_TOOL_KEYS));

  const [audioStudioState, setAudioStudioState] = useState<AudioStudioPageState>({
    sourcePath: "",
    sourceSize: null,
    inspecting: false,
    info: null,
    inspectError: "",
    outputChoice: "keep",
    compressMode: "none",
    bitrate: "",
    sampleRate: "",
    mono: false,
    advancedOpen: false,
    outDirOverride: "",
  });
  const audioInspectSeqRef = useRef(0);
  const [audioToolSlots, setAudioToolSlots] = useState<Record<AudioToolKey, VideoToolSlot>>(() =>
    buildMediaSlots(AUDIO_TOOL_KEYS),
  );
  const audioSlotSeqRef = useRef<Record<AudioToolKey, number>>(buildSeqRecord(AUDIO_TOOL_KEYS));

  const [imageStudioState, setImageStudioState] = useState<ImageStudioPageState>({
    entries: [],
    format: ".jpg",
    compressMode: "none",
    quality: 85,
    target: "500KB",
    customTarget: "",
    strategy: "size-first",
    outDirOverride: "",
  });

  const [imageToolSlots, setImageToolSlots] = useState<Record<ImageToolKey, ImageToolSlot>>(
    buildImageSlots,
  );

  const [imageNewState, setImageNewState] = useState<ImageNewPageState>({
    presetCategory: "paper",
    width: "210",
    height: "297",
    unit: "mm",
    ppiMode: "300",
    customPpi: "",
    format: ".png",
    color: "",
    fileStem: "",
    outDirOverride: "",
  });

  const [pdfMergeState, setPdfMergeState] = useState<PdfMergePageState>({
    items: [],
    nameOverride: "",
    outDirOverride: "",
    password: "",
  });

  const [pdfEditState, setPdfEditState] = useState<PdfEditPageState>({
    sourcePath: "",
    password: "",
    inspecting: false,
    report: null,
    error: "",
    needsPassword: false,
    outDirOverride: "",
    pageOrder: [],
    pageRotations: {},
    pageMirrors: {},
    deletedPages: [],
    pagesSpec: "",
    resizeEnabled: false,
    resizeScope: "all",
    resizePreset: "a4",
    resizeCustomWidth: "",
    resizeCustomHeight: "",
  });

  const [officeState, setOfficeState] = useState<OfficePageState>({
    slots: {
      "to-pdf": {
        sourcePath: "",
        sourceSize: null,
        outDirOverride: "",
        priority: [],
        priorityInitialized: false,
      },
      upgrade: {
        sourcePath: "",
        sourceSize: null,
        outDirOverride: "",
        priority: [],
        priorityInitialized: false,
      },
    },
    engines: [],
    detecting: false,
    detectedOnce: false,
    detectError: "",
  });

  const [pdfToolsState, setPdfToolsState] = useState<PdfToolsPageState>({
    imagePaths: [],
    fromImagesOutDir: "",
    slots: {
      "pdf-split": { pdfPath: "", password: "", outDirOverride: "" },
      "pdf-to-images": { pdfPath: "", password: "", outDirOverride: "" },
      "pdf-compress": { pdfPath: "", password: "", outDirOverride: "" },
      "pdf-encrypt": { pdfPath: "", password: "", outDirOverride: "" },
      "pdf-decrypt": { pdfPath: "", password: "", outDirOverride: "" },
      "pdf-to-text": { pdfPath: "", password: "", outDirOverride: "" },
    },
  });

  const [ebookState, setEbookState] = useState<EbookPageState>({
    sourcePath: "",
    sourceSize: null,
    targetExt: ".epub",
    title: "",
    author: "",
    outDirOverride: "",
  });

  const [renameState, setRenameState] = useState<RenamePageState>({
    paths: [],
  });

  const [keysState, setKeysState] = useState<KeysPageState>({
    bits: "2048",
    saveMode: "file",
    prefixName: "",
    outDirOverride: "",
    result: null,
    error: "",
  });

  const [encryptState, setEncryptState] = useState<CipherPageState>({
    inputMode: "text",
    keySource: "file",
    keyPath: "",
    keySize: null,
    keyPem: "",
    textInput: "",
    filePath: "",
    fileSize: null,
    outDirOverride: "",
    textResult: "",
    textResultBinaryBytes: null,
    fileResult: null,
    error: "",
  });

  const [decryptState, setDecryptState] = useState<CipherPageState>({
    inputMode: "text",
    keySource: "file",
    keyPath: "",
    keySize: null,
    keyPem: "",
    textInput: "",
    filePath: "",
    fileSize: null,
    outDirOverride: "",
    textResult: "",
    textResultBinaryBytes: null,
    fileResult: null,
    error: "",
  });

  const [base64State, setBase64State] = useState<Base64PageState>({
    mode: "text",
    textInput: "",
    history: [],
    filePath: "",
    fileSize: null,
    outDirOverride: "",
    fileResult: null,
    error: "",
  });

  const [hashState, setHashState] = useState<HashPageState>({
    mode: "compute",
    entries: [],
    algorithm: "sha256",
    expect: "",
    results: [],
    manifestOutput: "",
    manifestPath: "",
    manifestSize: null,
    manifestReport: null,
    error: "",
  });

  const [randomState, setRandomState] = useState<RandomPageState>({
    length: 16,
    passwordCount: "1",
    lower: true,
    upper: true,
    digit: true,
    symbol: true,
    symbolGroups: [],
    customCharset: "",
    passwordItems: [],
    passwordError: "",
    uuidFormat: "standard",
    uuidCount: "1",
    uuidItems: [],
    uuidError: "",
  });

  const pdfEditSeqRef = useRef(0);

  const toastSerialRef = useRef(1);
  const tasksRef = useRef<TaskItem[]>(tasks);
  tasksRef.current = tasks;

  const dismissToast = useCallback((id: string) => {
    setToasts((prev) => prev.filter((item) => item.id !== id));
  }, []);

  const pushToast = useCallback(
    (kind: ToastMessage["kind"], text: string) => {
      const id = `toast-${toastSerialRef.current++}`;
      setToasts((prev) => [...prev.slice(-3), { id, kind, text }]);
      window.setTimeout(() => {
        setToasts((prev) => prev.filter((item) => item.id !== id));
      }, TOAST_TTL_MS);
    },
    [],
  );

  // 同步深浅色主题到 <html>
  useEffect(() => {
    const mediaQuery = window.matchMedia("(prefers-color-scheme: dark)");
    const syncTheme = () => {
      const useDark =
        settings.theme === "dark" || (settings.theme === "system" && mediaQuery.matches);
      document.documentElement.classList.toggle("dark", useDark);
    };
    syncTheme();
    mediaQuery.addEventListener("change", syncTheme);
    return () => mediaQuery.removeEventListener("change", syncTheme);
  }, [settings.theme]);

  const effectiveScaleKey: UiScaleKey =
    settings.scale ?? defaultScaleForOs(engineInfo?.os);

  // 同步全局缩放比例到 Tauri WebView
  useEffect(() => {
    const found = UI_SCALES.find((item) => item.key === effectiveScaleKey);
    const factor = found ? found.factor : 1.0;
    void applyWebviewZoom(factor);
  }, [effectiveScaleKey]);

  const setTheme = useCallback(
    (nextTheme: ThemeMode) => {
      setThemeAtom(nextTheme);
    },
    [setThemeAtom],
  );

  const setScale = useCallback(
    (nextScale: UiScaleKey) => {
      setScaleAtom(nextScale);
    },
    [setScaleAtom],
  );

  const stepScale = useCallback(
    (delta: 1 | -1) => {
      setScaleAtom((prevScale) => {
        const currentKey = prevScale ?? defaultScaleForOs(engineInfo?.os);
        const currentIndex = UI_SCALES.findIndex((item) => item.key === currentKey);
        const nextIndex = Math.max(
          0,
          Math.min(UI_SCALES.length - 1, (currentIndex < 0 ? 0 : currentIndex) + delta),
        );
        return UI_SCALES[nextIndex].key;
      });
    },
    [engineInfo?.os, setScaleAtom],
  );

  const resetScale = useCallback(() => {
    setScaleAtom(defaultScaleForOs(engineInfo?.os));
  }, [engineInfo?.os, setScaleAtom]);

  const setDonePolicy = useCallback(
    (nextPolicy: DonePolicy) => {
      setDonePolicyAtom(nextPolicy);
    },
    [setDonePolicyAtom],
  );

  const setContentAlign = useCallback(
    (nextAlign: ContentAlign) => {
      setContentAlignAtom(nextAlign);
    },
    [setContentAlignAtom],
  );

  const setMaxConcurrentTasks = useCallback(
    (nextLimit: MaxConcurrentTasks) => {
      setMaxConcurrentTasksAtom(nextLimit);
    },
    [setMaxConcurrentTasksAtom],
  );

  // 持久化最近已完成任务历史到 localStorage（重启后仍可查看产物与日志）
  useEffect(() => {
    try {
      const finished = tasks
        .filter((item) => item.status !== "running" && item.status !== "queued")
        .slice(0, MAX_PERSISTED_TASKS)
        .map((item) => ({
          ...item,
          logs: item.logs.slice(-MAX_PERSISTED_LOGS_PER_TASK),
        }));
      window.localStorage.setItem(TASK_HISTORY_STORAGE_KEY, JSON.stringify(finished));
    } catch {
      // 忽略存储配额受限
    }
  }, [tasks]);

  // 全局快捷键 Ctrl/Cmd + = / - / 0 缩放
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (!(event.ctrlKey || event.metaKey) || event.altKey) {
        return;
      }
      if (event.key === "=" || event.key === "+") {
        event.preventDefault();
        stepScale(1);
      } else if (event.key === "-") {
        event.preventDefault();
        stepScale(-1);
      } else if (event.key === "0") {
        event.preventDefault();
        resetScale();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [stepScale, resetScale]);

  const refreshEngineInfo = useCallback(async () => {
    setEngineLoading(true);
    try {
      const info = await fetchEngineInfo();
      setEngineInfo(info);
    } catch (error) {
      setEngineInfo({
        path: null,
        version: null,
        error: String(error),
        os: "unknown",
        arch: "unknown",
      });
    } finally {
      setEngineLoading(false);
    }
  }, []);

  useEffect(() => {
    void refreshEngineInfo();
  }, [refreshEngineInfo]);

  // 订阅后台引擎任务事件流
  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | null = null;

    const handleEvent = (payload: TaskEventPayload) => {
      if (!active) {
        return;
      }
      if (payload.kind === "log" && payload.message) {
        const logEntry = { time: payload.time ?? null, message: payload.message };
        setTasks((prev) =>
          prev.map((task) => {
            if (task.id !== payload.taskId) {
              return task;
            }
            const nextLogs = [...task.logs, logEntry];
            return {
              ...task,
              logs: nextLogs.length > MAX_LOGS_PER_TASK ? nextLogs.slice(-MAX_LOGS_PER_TASK) : nextLogs,
            };
          }),
        );
        return;
      }

      if (payload.kind === "progress") {
        setTasks((prev) =>
          prev.map((task) => {
            if (task.id !== payload.taskId || task.status !== "running") {
              return task;
            }
            return {
              ...task,
              percent:
                typeof payload.percent === "number" ? payload.percent : task.percent,
              detail: payload.detail ?? task.detail,
            };
          }),
        );
        return;
      }

      if (payload.kind === "done" && payload.reply) {
        const reply = payload.reply;
        const current = tasksRef.current.find((item) => item.id === payload.taskId);
        if (!current) {
          return;
        }
        if (reply.cancelled || current.status === "cancelled") {
          setTasks((prev) =>
            prev.map((task) =>
              task.id === payload.taskId
                ? {
                    ...task,
                    status: "cancelled",
                    detail: "",
                    result: "已取消",
                    elapsedSeconds: (Date.now() - task.startedAt) / 1000,
                  }
                : task,
            ),
          );
          return;
        }

        if (reply.exit_code !== 0) {
          const reason = reply.error_info?.trim() || `引擎以退出码 ${reply.exit_code} 结束`;
          setTasks((prev) =>
            prev.map((task) =>
              task.id === payload.taskId
                ? {
                    ...task,
                    status: "failed",
                    detail: "",
                    result: reason,
                    elapsedSeconds: (Date.now() - task.startedAt) / 1000,
                  }
                : task,
            ),
          );
          const clipped = reason.length > 120 ? `${reason.slice(0, 120)}…` : reason;
          pushToast("error", `${current.title} 失败：${clipped}`);
          return;
        }

        void applyTaskSummary(current, reply).then((updated) => {
          if (!active) {
            return;
          }
          const doneLog: TaskLogEntry = {
            time: formatLocalTimestamp(new Date()),
            message: buildSuccessLogMessage(updated),
            tone: "success",
          };
          setTasks((prev) =>
            prev.map((task) => {
              if (task.id !== payload.taskId) {
                return task;
              }
              const nextLogs = [...task.logs, doneLog];
              return {
                ...updated,
                logs:
                  nextLogs.length > MAX_LOGS_PER_TASK
                    ? nextLogs.slice(-MAX_LOGS_PER_TASK)
                    : nextLogs,
              };
            }),
          );
          pushToast("success", `${updated.title} · ${updated.result ?? "已完成"}`);
          if (updated.openAfter === "open-folder" && updated.folder) {
            void openFolderInExplorer(updated.folder);
          }
        });
      }
    };

    void subscribeTaskEvents(handleEvent).then((fn) => {
      if (active) {
        unlisten = fn;
      } else {
        fn();
      }
    });

    return () => {
      active = false;
      unlisten?.();
    };
  }, [pushToast]);

  const startQueuedItem = useCallback(
    async (entry: PendingQueueEntry): Promise<void> => {
      try {
        const realTaskId =
          entry.kind === "single"
            ? await startEngineTask({
                args: entry.spec.args,
                workingDir: entry.spec.workingDir ?? null,
                stdinText: entry.spec.stdinText ?? null,
                partialArchive: entry.spec.partialArchive ?? null,
                cleanupFiles: entry.spec.cleanupFiles ?? null,
              })
            : await startEngineTaskPipeline({
                steps: entry.spec.steps,
                workingDir: entry.spec.workingDir ?? null,
                partialOutput: entry.spec.partialOutput ?? null,
              });
        setTasks((prev) =>
          prev.map((task) =>
            task.id === entry.placeholderId
              ? {
                  ...task,
                  id: realTaskId,
                  status: "running",
                  detail:
                    entry.kind === "pipeline" && entry.spec.steps.length > 1
                      ? `步骤 1/${entry.spec.steps.length}…`
                      : "启动中…",
                  startedAt: Date.now(),
                }
              : task,
          ),
        );
      } catch (error) {
        const message = String(error);
        setTasks((prev) =>
          prev.map((task) =>
            task.id === entry.placeholderId
              ? { ...task, status: "failed", detail: "", result: message }
              : task,
          ),
        );
        pushToast("error", message);
      }
    },
    [pushToast],
  );

  // 当并发槽位空出或用户调高最大并发上限时，自动按 FIFO 顺序拉起排队中的任务
  useEffect(() => {
    const activeRunning = tasks.filter((item) => item.status === "running").length;
    const available = maxConcurrentTasks - activeRunning;
    if (available <= 0 || pendingQueueRef.current.length === 0) {
      return;
    }
    const batch = pendingQueueRef.current.splice(0, available);
    for (const nextEntry of batch) {
      void startQueuedItem(nextEntry);
    }
  }, [tasks, maxConcurrentTasks, startQueuedItem]);

  const launchTask = useCallback(
    async (spec: LaunchTaskSpec): Promise<boolean> => {
      const runningNow = tasksRef.current.filter((item) => item.status === "running").length;
      if (runningNow >= maxConcurrentRef.current) {
        const placeholderId = `queued-${queueSerialRef.current++}`;
        const canRetry = !spec.cleanupFiles || spec.cleanupFiles.length === 0;
        const queuedTask: TaskItem = {
          id: placeholderId,
          title: spec.title,
          verb: spec.verb,
          summarizeKind: spec.summarizeKind,
          summaryHint: spec.summaryHint,
          status: "queued",
          percent: null,
          detail: "排队等待执行…",
          result: null,
          folder: spec.folder ?? null,
          product: spec.product ?? null,
          startedAt: Date.now(),
          elapsedSeconds: null,
          openAfter: spec.openAfterOverride ?? settings.donePolicy,
          logs: [],
          retryArgs: canRetry ? spec.args : undefined,
          retryWorkingDir: canRetry ? (spec.workingDir ?? null) : undefined,
        };
        pendingQueueRef.current.push({ placeholderId, kind: "single", spec });
        setTasks((prev) => [queuedTask, ...prev]);
        if (spec.navigateToTasks !== false) {
          setActivePage("tasks");
        }
        return true;
      }
      try {
        const taskId = await startEngineTask({
          args: spec.args,
          workingDir: spec.workingDir ?? null,
          stdinText: spec.stdinText ?? null,
          partialArchive: spec.partialArchive ?? null,
          cleanupFiles: spec.cleanupFiles ?? null,
        });
        const canRetry = !spec.cleanupFiles || spec.cleanupFiles.length === 0;
        const newTask: TaskItem = {
          id: taskId,
          title: spec.title,
          verb: spec.verb,
          summarizeKind: spec.summarizeKind,
          summaryHint: spec.summaryHint,
          status: "running",
          percent: null,
          detail: "启动中…",
          result: null,
          folder: spec.folder ?? null,
          product: spec.product ?? null,
          startedAt: Date.now(),
          elapsedSeconds: null,
          openAfter: spec.openAfterOverride ?? settings.donePolicy,
          logs: [],
          retryArgs: canRetry ? spec.args : undefined,
          retryWorkingDir: canRetry ? (spec.workingDir ?? null) : undefined,
        };
        setTasks((prev) => [newTask, ...prev]);
        if (spec.navigateToTasks !== false) {
          setActivePage("tasks");
        }
        return true;
      } catch (error) {
        const message = String(error);
        if (message.includes("找不到引擎")) {
          pushToast("error", "未找到 zpack 引擎——请到「设置」查看引擎状态");
        } else {
          pushToast("error", message);
        }
        return false;
      }
    },
    [pushToast, settings.donePolicy],
  );

  const launchTaskPipeline = useCallback(
    async (spec: LaunchTaskPipelineSpec): Promise<boolean> => {
      const runningNow = tasksRef.current.filter((item) => item.status === "running").length;
      if (runningNow >= maxConcurrentRef.current) {
        const placeholderId = `queued-${queueSerialRef.current++}`;
        const queuedTask: TaskItem = {
          id: placeholderId,
          title: spec.title,
          verb: spec.verb,
          summarizeKind: spec.summarizeKind,
          summaryHint: spec.summaryHint,
          status: "queued",
          percent: null,
          detail: "排队等待执行…",
          result: null,
          folder: spec.folder ?? null,
          product: spec.product ?? null,
          startedAt: Date.now(),
          elapsedSeconds: null,
          openAfter: spec.openAfterOverride ?? settings.donePolicy,
          logs: [],
        };
        pendingQueueRef.current.push({ placeholderId, kind: "pipeline", spec });
        setTasks((prev) => [queuedTask, ...prev]);
        if (spec.navigateToTasks !== false) {
          setActivePage("tasks");
        }
        return true;
      }
      try {
        const taskId = await startEngineTaskPipeline({
          steps: spec.steps,
          workingDir: spec.workingDir ?? null,
          partialOutput: spec.partialOutput ?? null,
        });
        const newTask: TaskItem = {
          id: taskId,
          title: spec.title,
          verb: spec.verb,
          summarizeKind: spec.summarizeKind,
          summaryHint: spec.summaryHint,
          status: "running",
          percent: null,
          detail: spec.steps.length > 1 ? `步骤 1/${spec.steps.length}…` : "启动中…",
          result: null,
          folder: spec.folder ?? null,
          product: spec.product ?? null,
          startedAt: Date.now(),
          elapsedSeconds: null,
          openAfter: spec.openAfterOverride ?? settings.donePolicy,
          logs: [],
        };
        setTasks((prev) => [newTask, ...prev]);
        if (spec.navigateToTasks !== false) {
          setActivePage("tasks");
        }
        return true;
      } catch (error) {
        const message = String(error);
        if (message.includes("找不到引擎")) {
          pushToast("error", "未找到 zpack 引擎——请到「设置」查看引擎状态");
        } else {
          pushToast("error", message);
        }
        return false;
      }
    },
    [pushToast, settings.donePolicy],
  );

  const cancelTask = useCallback(async (taskId: string) => {
    const queueIdx = pendingQueueRef.current.findIndex((item) => item.placeholderId === taskId);
    if (queueIdx >= 0) {
      pendingQueueRef.current.splice(queueIdx, 1);
      setTasks((prev) =>
        prev.map((task) =>
          task.id === taskId ? { ...task, status: "cancelled", detail: "", result: "已取消" } : task,
        ),
      );
      return;
    }
    const accepted = await cancelEngineTask(taskId);
    if (!accepted) {
      return;
    }
    setTasks((prev) =>
      prev.map((task) =>
        task.id === taskId && task.status === "running"
          ? { ...task, status: "cancelled", detail: "", result: "已取消" }
          : task,
      ),
    );
  }, []);

  const removeTask = useCallback((taskId: string) => {
    setTasks((prev) =>
      prev.filter((task) => !(task.id === taskId && task.status !== "running" && task.status !== "queued")),
    );
  }, []);

  const clearFinishedTasks = useCallback(() => {
    setTasks((prev) => prev.filter((task) => task.status === "running" || task.status === "queued"));
  }, []);

  const addCompressPaths = useCallback(
    async (incomingPaths: string[]) => {
      if (incomingPaths.length === 0) {
        return;
      }
      const shallow = await measurePaths(incomingPaths, false);
      const validInfos = shallow.filter((info) => info.exists);
      if (validInfos.length === 0) {
        const specificError = shallow.find((info) => info.error)?.error;
        pushToast("warning", specificError || "所选路径不存在或无法读取");
        return;
      }

      const addedDirs: string[] = [];
      setCompressState((prev) => {
        const existingSet = new Set(prev.entries.map((item) => item.path));
        const freshEntries: TrackedEntry[] = [];
        for (const info of validInfos) {
          if (existingSet.has(info.path)) {
            continue;
          }
          existingSet.add(info.path);
          if (info.is_dir) {
            addedDirs.push(info.path);
          }
          freshEntries.push({
            path: info.path,
            isDir: info.is_dir,
            size: info.size,
            sizing: info.is_dir,
          });
        }
        if (freshEntries.length === 0) {
          return prev;
        }
        return { ...prev, entries: [...prev.entries, ...freshEntries] };
      });

      if (addedDirs.length > 0) {
        const deepInfos = await measurePaths(addedDirs, true);
        const sizeMap = new Map<string, number>();
        for (const info of deepInfos) {
          if (typeof info.size === "number") {
            sizeMap.set(info.path, info.size);
          }
        }
        setCompressState((prev) => ({
          ...prev,
          entries: prev.entries.map((entry) =>
            addedDirs.includes(entry.path)
              ? { ...entry, size: sizeMap.get(entry.path) ?? 0, sizing: false }
              : entry,
          ),
        }));
      }
    },
    [pushToast],
  );

  const clearArchiveBrowse = useCallback(() => {
    if (archiveRelistTimerRef.current !== null) {
      window.clearTimeout(archiveRelistTimerRef.current);
      archiveRelistTimerRef.current = null;
    }
    archiveGenerationRef.current += 1;
    setArchiveState({
      archivePath: "",
      archiveSize: null,
      volumes: 1,
      listingLoading: false,
      listing: null,
      check: { status: "idle" },
      password: "",
      query: "",
    });
  }, []);

  const relistArchiveBrowse = useCallback(
    async (archivePathOverride?: string, passwordOverride?: string) => {
      const targetArchive = archivePathOverride ?? archiveStateRef.current.archivePath;
      if (!targetArchive) {
        return;
      }
      const targetPassword = passwordOverride ?? archiveStateRef.current.password;
      const generation = archiveGenerationRef.current;

      setArchiveState((prev) =>
        prev.archivePath === targetArchive ? { ...prev, listingLoading: true } : prev,
      );

      try {
        const reply = await runBriefCommand(
          buildArchiveArgs("list", targetArchive, targetPassword),
        );
        if (
          archiveGenerationRef.current !== generation ||
          archiveStateRef.current.archivePath !== targetArchive
        ) {
          return;
        }
        const listing = parseArchiveListing(reply);
        setArchiveState((prev) =>
          prev.archivePath === targetArchive
            ? { ...prev, listingLoading: false, listing }
            : prev,
        );
      } catch (error) {
        if (
          archiveGenerationRef.current !== generation ||
          archiveStateRef.current.archivePath !== targetArchive
        ) {
          return;
        }
        setArchiveState((prev) =>
          prev.archivePath === targetArchive
            ? {
                ...prev,
                listingLoading: false,
                listing: {
                  format: "",
                  fileCount: 0,
                  dirCount: 0,
                  totalBytes: 0,
                  archiveSize: 0,
                  encrypted: false,
                  entries: [],
                  error: String(error),
                },
              }
            : prev,
        );
      }
    },
    [],
  );

  const selectArchiveBrowsePaths = useCallback(
    async (incomingPaths: string[]) => {
      if (incomingPaths.length === 0) {
        return;
      }
      const infos = await measurePaths(incomingPaths, false);
      const existing = infos.filter((info) => info.exists);
      if (existing.length === 0) {
        pushToast("warning", "所选路径不存在或无法读取");
        return;
      }
      const firstFile = existing.find((info) => !info.is_dir);
      if (!firstFile) {
        pushToast("error", `${displayLeafName(existing[0].path)} 是文件夹，不是压缩包`);
        return;
      }
      if (existing.filter((info) => !info.is_dir).length > 1) {
        pushToast("info", "归档浏览一次查看一个归档，已载入首个文件");
      }

      if (archiveRelistTimerRef.current !== null) {
        window.clearTimeout(archiveRelistTimerRef.current);
        archiveRelistTimerRef.current = null;
      }
      archiveGenerationRef.current += 1;
      const generation = archiveGenerationRef.current;
      const archivePath = firstFile.path;

      setArchiveState({
        archivePath,
        archiveSize: firstFile.size,
        volumes: 1,
        listingLoading: true,
        listing: null,
        check: { status: "idle" },
        password: "",
        query: "",
      });

      void countArchiveVolumes(archivePath).then((volumes) => {
        if (
          archiveGenerationRef.current === generation &&
          archiveStateRef.current.archivePath === archivePath
        ) {
          setArchiveState((prev) =>
            prev.archivePath === archivePath ? { ...prev, volumes } : prev,
          );
        }
      });

      await relistArchiveBrowse(archivePath, "");
    },
    [pushToast, relistArchiveBrowse],
  );

  const updateArchiveBrowsePassword = useCallback(
    (nextPassword: string) => {
      if (archiveRelistTimerRef.current !== null) {
        window.clearTimeout(archiveRelistTimerRef.current);
        archiveRelistTimerRef.current = null;
      }
      archiveGenerationRef.current += 1;
      const generation = archiveGenerationRef.current;
      const currentArchive = archiveStateRef.current.archivePath;

      setArchiveState((prev) => ({
        ...prev,
        password: nextPassword,
        check: { status: "idle" },
      }));

      if (!currentArchive) {
        return;
      }
      archiveRelistTimerRef.current = window.setTimeout(() => {
        archiveRelistTimerRef.current = null;
        if (
          archiveGenerationRef.current === generation &&
          archiveStateRef.current.archivePath === currentArchive
        ) {
          void relistArchiveBrowse(currentArchive, nextPassword);
        }
      }, ARCHIVE_RELIST_DEBOUNCE_MS);
    },
    [relistArchiveBrowse],
  );

  const runArchiveBrowseCheck = useCallback(async () => {
    const targetArchive = archiveStateRef.current.archivePath;
    if (!targetArchive) {
      return;
    }
    const targetPassword = archiveStateRef.current.password;
    const generation = archiveGenerationRef.current;

    setArchiveState((prev) =>
      prev.archivePath === targetArchive ? { ...prev, check: { status: "running" } } : prev,
    );

    try {
      const reply = await runBriefCommand(
        buildArchiveArgs("test", targetArchive, targetPassword),
      );
      if (
        archiveGenerationRef.current !== generation ||
        archiveStateRef.current.archivePath !== targetArchive
      ) {
        return;
      }
      const nextCheck = parseArchiveCheck(reply);
      setArchiveState((prev) =>
        prev.archivePath === targetArchive ? { ...prev, check: nextCheck } : prev,
      );
    } catch (error) {
      if (
        archiveGenerationRef.current !== generation ||
        archiveStateRef.current.archivePath !== targetArchive
      ) {
        return;
      }
      setArchiveState((prev) =>
        prev.archivePath === targetArchive
          ? {
              ...prev,
              check: { status: "failed", message: String(error), failures: [] },
            }
          : prev,
      );
    }
  }, []);

  const handoffArchiveToExtract = useCallback(() => {
    const current = archiveStateRef.current;
    if (!current.archivePath) {
      return;
    }
    setExtractState((prev) => ({
      ...prev,
      archivePath: current.archivePath,
      archiveSize: current.archiveSize,
      inspecting: false,
      inspect: null,
      password: current.password,
    }));
    setActivePage("extract");
  }, []);

  const addBurnPaths = useCallback(
    async (incomingPaths: string[]) => {
      if (incomingPaths.length === 0) {
        return;
      }
      const shallow = await measurePaths(incomingPaths, false);
      const validInfos = shallow.filter((info) => info.exists);
      if (validInfos.length === 0) {
        const specificError = shallow.find((info) => info.error)?.error;
        pushToast("warning", specificError || "所选路径不存在或无法读取");
        return;
      }

      const addedDirs: string[] = [];
      const refused: string[] = [];

      setBurnState((prev) => {
        const existingSet = new Set(prev.entries.map((item) => item.path));
        let holdsImage = prev.entries.some((item) => isDiscImagePath(item.path, item.isDir));
        const kept: TrackedEntry[] = [];

        for (const info of validInfos) {
          if (existingSet.has(info.path)) {
            continue;
          }
          const isImage = isDiscImagePath(info.path, info.is_dir);
          const anythingThere = prev.entries.length > 0 || kept.length > 0;
          if ((isImage && anythingThere) || (!isImage && holdsImage)) {
            refused.push(displayLeafName(info.path));
            continue;
          }
          existingSet.add(info.path);
          holdsImage = holdsImage || isImage;
          if (info.is_dir) {
            addedDirs.push(info.path);
          }
          kept.push({
            path: info.path,
            isDir: info.is_dir,
            size: info.size,
            sizing: info.is_dir,
          });
        }

        if (kept.length === 0) {
          return prev;
        }
        return { ...prev, entries: [...prev.entries, ...kept] };
      });

      if (refused.length > 0) {
        const shown =
          refused.length > 3
            ? `${refused.slice(0, 3).join("、")} 等 ${refused.length} 项`
            : refused.join("、");
        pushToast("warning", `镜像文件（.iso / .img / .bin）只能单独刻录，已跳过 ${shown}`);
      }

      if (addedDirs.length > 0) {
        const deepInfos = await measurePaths(addedDirs, true);
        const sizeMap = new Map<string, number>();
        for (const info of deepInfos) {
          if (typeof info.size === "number") {
            sizeMap.set(info.path, info.size);
          }
        }
        setBurnState((prev) => ({
          ...prev,
          entries: prev.entries.map((entry) =>
            addedDirs.includes(entry.path)
              ? { ...entry, size: sizeMap.get(entry.path) ?? 0, sizing: false }
              : entry,
          ),
        }));
      }
    },
    [pushToast],
  );

  const selectSingleFileForPage = useCallback(
    async (page: SingleMediaPageId, incomingPaths: string[]) => {
      if (incomingPaths.length === 0) {
        return;
      }
      const infos = await measurePaths(incomingPaths, false);
      const existing = infos.filter((info) => info.exists);
      if (existing.length === 0) {
        pushToast("warning", "所选路径不存在或无法读取");
        return;
      }
      const files = existing.filter((info) => !info.is_dir);
      if (files.length === 0) {
        pushToast("error", `${displayLeafName(existing[0].path)} 是文件夹，请拖入单个文件`);
        return;
      }
      const acceptsMulti =
        page === "video-merge" || page === "audio-merge" || page === "audio-mix";
      if (files.length > 1 && !acceptsMulti) {
        pushToast("info", "当前页面一次处理单个文件，已载入首个文件");
      }
      const chosen = files[0];
      const extraPaths = acceptsMulti ? files.slice(1).map((item) => item.path) : [];
      if (page === "media") {
        videoInspectSeqRef.current += 1;
        const seq = videoInspectSeqRef.current;
        setVideoStudioState((prev) => ({
          ...prev,
          sourcePath: chosen.path,
          sourceSize: chosen.size,
          inspecting: true,
          info: null,
          inspectError: "",
          bakeMetadata: false,
        }));
        try {
          const reply = await runBriefCommand(["media", "info", chosen.path]);
          if (videoInspectSeqRef.current !== seq) {
            return;
          }
          const report = reply.exit_code === 0 ? parseMediaInfoReport(reply.data) : null;
          setVideoStudioState((prev) =>
            prev.sourcePath === chosen.path
              ? {
                  ...prev,
                  inspecting: false,
                  info: report,
                  inspectError:
                    reply.exit_code === 0 ? "" : reply.error_info?.trim() || "媒体体检暂不可用",
                }
              : prev,
          );
        } catch (error) {
          if (videoInspectSeqRef.current !== seq) {
            return;
          }
          setVideoStudioState((prev) =>
            prev.sourcePath === chosen.path
              ? { ...prev, inspecting: false, inspectError: String(error) }
              : prev,
          );
        }
      } else if (isVideoToolKey(page)) {
        videoSlotSeqRef.current[page] += 1;
        const seq = videoSlotSeqRef.current[page];
        setVideoToolSlots((prev) => ({
          ...prev,
          [page]: {
            ...prev[page],
            sourcePath: chosen.path,
            sourceSize: chosen.size,
            extraPaths,
            inspecting: true,
            info: null,
            inspectError: "",
          },
        }));
        try {
          const reply = await runBriefCommand(["media", "info", chosen.path]);
          if (videoSlotSeqRef.current[page] !== seq) {
            return;
          }
          const report = reply.exit_code === 0 ? parseMediaInfoReport(reply.data) : null;
          setVideoToolSlots((prev) =>
            prev[page].sourcePath === chosen.path
              ? {
                  ...prev,
                  [page]: {
                    ...prev[page],
                    inspecting: false,
                    info: report,
                    inspectError:
                      reply.exit_code === 0 ? "" : reply.error_info?.trim() || "媒体体检暂不可用",
                  },
                }
              : prev,
          );
        } catch (error) {
          if (videoSlotSeqRef.current[page] !== seq) {
            return;
          }
          setVideoToolSlots((prev) =>
            prev[page].sourcePath === chosen.path
              ? {
                  ...prev,
                  [page]: {
                    ...prev[page],
                    inspecting: false,
                    inspectError: String(error),
                  },
                }
              : prev,
          );
        }
      } else if (page === "audio") {
        audioInspectSeqRef.current += 1;
        const seq = audioInspectSeqRef.current;
        const looksLikeVideo = isLikelyVideoPath(chosen.path);
        const sourceExt = extractFileExtension(chosen.path).toLowerCase();
        const sourceIsLossless = sourceExt === ".flac" || sourceExt === ".wav";
        setAudioStudioState((prev) => ({
          ...prev,
          sourcePath: chosen.path,
          sourceSize: chosen.size,
          inspecting: true,
          info: null,
          inspectError: "",
          ...(looksLikeVideo
            ? {
                outputChoice: "keep" as const,
                compressMode: "none" as const,
                bitrate: "",
                sampleRate: "",
                mono: false,
              }
            : prev.outputChoice === "keep"
              ? {
                  compressMode: sourceIsLossless ? ("none" as const) : ("half" as const),
                }
              : {}),
        }));
        try {
          const reply = await runBriefCommand(["audio", "info", chosen.path]);
          if (audioInspectSeqRef.current !== seq) {
            return;
          }
          const report = reply.exit_code === 0 ? parseMediaInfoReport(reply.data) : null;
          setAudioStudioState((prev) => {
            if (prev.sourcePath !== chosen.path) {
              return prev;
            }
            if (report?.video) {
              // 拖入视频：默认直接无损提取原音轨，再由用户按需改格式或开启压缩
              return {
                ...prev,
                inspecting: false,
                info: report,
                outputChoice: "keep",
                compressMode: "none",
                bitrate: "",
                sampleRate: "",
                mono: false,
                inspectError:
                  reply.exit_code === 0 ? "" : reply.error_info?.trim() || "音频体检暂不可用",
              };
            }
            const nextCompressMode: AudioCompressMode =
              prev.outputChoice === "keep" && prev.compressMode === "none" && !sourceIsLossless
                ? "half"
                : prev.compressMode;
            return {
              ...prev,
              inspecting: false,
              info: report,
              compressMode: nextCompressMode,
              inspectError:
                reply.exit_code === 0 ? "" : reply.error_info?.trim() || "音频体检暂不可用",
            };
          });
        } catch (error) {
          if (audioInspectSeqRef.current !== seq) {
            return;
          }
          setAudioStudioState((prev) =>
            prev.sourcePath === chosen.path
              ? { ...prev, inspecting: false, inspectError: String(error) }
              : prev,
          );
        }
      } else if (isAudioToolKey(page)) {
        audioSlotSeqRef.current[page] += 1;
        const seq = audioSlotSeqRef.current[page];
        setAudioToolSlots((prev) => ({
          ...prev,
          [page]: {
            ...prev[page],
            sourcePath: chosen.path,
            sourceSize: chosen.size,
            extraPaths,
            inspecting: true,
            info: null,
            inspectError: "",
          },
        }));
        try {
          const reply = await runBriefCommand(["audio", "info", chosen.path]);
          if (audioSlotSeqRef.current[page] !== seq) {
            return;
          }
          const report = reply.exit_code === 0 ? parseMediaInfoReport(reply.data) : null;
          setAudioToolSlots((prev) =>
            prev[page].sourcePath === chosen.path
              ? {
                  ...prev,
                  [page]: {
                    ...prev[page],
                    inspecting: false,
                    info: report,
                    inspectError:
                      reply.exit_code === 0 ? "" : reply.error_info?.trim() || "音频体检暂不可用",
                  },
                }
              : prev,
          );
        } catch (error) {
          if (audioSlotSeqRef.current[page] !== seq) {
            return;
          }
          setAudioToolSlots((prev) =>
            prev[page].sourcePath === chosen.path
              ? {
                  ...prev,
                  [page]: {
                    ...prev[page],
                    inspecting: false,
                    inspectError: String(error),
                  },
                }
              : prev,
          );
        }
      }
    },
    [pushToast],
  );

  const addImagePathsForTool = useCallback(
    async (tool: "image" | ImageToolKey, incomingPaths: string[]) => {
      if (incomingPaths.length === 0) {
        return;
      }
      const infos = await measurePaths(incomingPaths, false);
      const existing = infos.filter((info) => info.exists);
      if (existing.length === 0) {
        pushToast("warning", "所选路径不存在或无法读取");
        return;
      }
      const dirCount = existing.filter((info) => info.is_dir).length;
      if (dirCount > 0) {
        pushToast("warning", `已跳过 ${dirCount} 个文件夹，请直接拖入图片文件`);
      }
      const files = existing.filter((info) => !info.is_dir);
      if (files.length === 0) {
        return;
      }

      const freshPaths: string[] = [];
      const appendEntries = (existingEntries: ImageStudioEntry[]): ImageStudioEntry[] => {
        const seen = new Set(existingEntries.map((item) => item.path));
        const appended: ImageStudioEntry[] = [];
        for (const info of files) {
          if (seen.has(info.path)) {
            continue;
          }
          seen.add(info.path);
          freshPaths.push(info.path);
          appended.push({
            path: info.path,
            size: info.size,
            isJpeg: null,
            format: "",
            width: null,
            height: null,
            colorModel: "",
            orientation: 0,
            displayWidth: null,
            displayHeight: null,
            isLivePhoto: false,
            liveVideoPath: "",
            inspecting: true,
          });
        }
        return appended.length > 0 ? [...existingEntries, ...appended] : existingEntries;
      };

      if (tool === "image") {
        setImageStudioState((prev) => ({ ...prev, entries: appendEntries(prev.entries) }));
      } else {
        setImageToolSlots((prev) => ({
          ...prev,
          [tool]: { ...prev[tool], entries: appendEntries(prev[tool].entries) },
        }));
      }

      const patchEntry = (targetPath: string, patch: Partial<ImageStudioEntry>) => {
        if (tool === "image") {
          setImageStudioState((prev) => ({
            ...prev,
            entries: prev.entries.map((entry) =>
              entry.path === targetPath ? { ...entry, ...patch } : entry,
            ),
          }));
        } else {
          setImageToolSlots((prev) => ({
            ...prev,
            [tool]: {
              ...prev[tool],
              entries: prev[tool].entries.map((entry) =>
                entry.path === targetPath ? { ...entry, ...patch } : entry,
              ),
            },
          }));
        }
      };

      await Promise.all(
        freshPaths.map(async (targetPath) => {
          try {
            const reply = await runBriefCommand(["image", "info", targetPath]);
            let format = "";
            let width: number | null = null;
            let height: number | null = null;
            let colorModel = "";
            let orientation = 0;
            let displayWidth: number | null = null;
            let displayHeight: number | null = null;
            let isLivePhoto = false;
            let liveVideoPath = "";
            let isJpeg: boolean | null = false;
            if (reply.exit_code === 0 && reply.data) {
              const parsed = JSON.parse(reply.data) as Record<string, unknown>;
              format = typeof parsed.format === "string" ? parsed.format : "";
              width = typeof parsed.width === "number" ? parsed.width : null;
              height = typeof parsed.height === "number" ? parsed.height : null;
              colorModel = typeof parsed.color_model === "string" ? parsed.color_model : "";
              orientation = typeof parsed.orientation === "number" ? parsed.orientation : 0;
              displayWidth = typeof parsed.display_width === "number" ? parsed.display_width : null;
              displayHeight = typeof parsed.display_height === "number" ? parsed.display_height : null;
              isLivePhoto = parsed.is_livephoto === true;
              liveVideoPath = typeof parsed.video_path === "string" ? parsed.video_path : "";
              const lowerFmt = format.toLowerCase();
              isJpeg = lowerFmt === "jpeg" || lowerFmt === "jpg";
            } else {
              isJpeg = null;
            }
            patchEntry(targetPath, {
              format,
              width,
              height,
              colorModel,
              orientation,
              displayWidth,
              displayHeight,
              isLivePhoto,
              liveVideoPath,
              isJpeg,
              inspecting: false,
            });
          } catch {
            patchEntry(targetPath, { isJpeg: null, inspecting: false });
          }
        }),
      );
    },
    [pushToast],
  );

  const addImageStudioPaths = useCallback(
    async (incomingPaths: string[]) => {
      await addImagePathsForTool("image", incomingPaths);
    },
    [addImagePathsForTool],
  );

  const addPdfMergePaths = useCallback(
    async (incomingPaths: string[]) => {
      if (incomingPaths.length === 0) {
        return;
      }
      const shallow = await measurePaths(incomingPaths, false);
      const validFiles = shallow.filter((info) => info.exists && !info.is_dir);
      if (validFiles.length === 0) {
        pushToast("warning", "所选路径不存在或为目录（PDF 合并仅接受文件）");
        return;
      }

      const addedPaths: string[] = [];
      setPdfMergeState((prev) => {
        const existingSet = new Set(prev.items.map((item) => item.path));
        const fresh: PdfMergeItem[] = [];
        for (const info of validFiles) {
          if (existingSet.has(info.path)) {
            continue;
          }
          existingSet.add(info.path);
          addedPaths.push(info.path);
          fresh.push({
            path: info.path,
            size: info.size,
            pageCount: null,
            paperLabel: "",
            inspecting: true,
            error: "",
          });
        }
        if (fresh.length === 0) {
          return prev;
        }
        return { ...prev, items: [...prev.items, ...fresh] };
      });

      // 并行体检每份新加入的 PDF（回填页数与纸型）
      await Promise.all(
        addedPaths.map(async (targetPath) => {
          const result = await inspectPdfDocument(targetPath);
          const paperLabel = (() => {
            if (!result.report) return "";
            const firstPage = result.report.pages[0];
            if (firstPage) {
              const metrics = resolvePageViewingMetrics(firstPage);
              if (!firstPage.text && metrics.widthPx !== null && metrics.heightPx !== null) {
                return `${metrics.titledMmText} · ${metrics.widthPx}×${metrics.heightPx} px`;
              }
              return metrics.titledMmText;
            }
            if (result.report.widthMm > 0 && result.report.heightMm > 0) {
              const known = matchKnownPaperName(result.report.widthMm, result.report.heightMm);
              const mmText = formatMmDimensions(result.report.widthMm, result.report.heightMm, false);
              return known ? `${known} · ${mmText}` : mmText;
            }
            return "";
          })();
          setPdfMergeState((prev) => ({
            ...prev,
            items: prev.items.map((item) =>
              item.path === targetPath
                ? {
                    ...item,
                    inspecting: false,
                    pageCount: result.report?.pageCount ?? null,
                    paperLabel,
                    error: result.ok ? "" : result.error,
                  }
                : item,
            ),
          }));
        }),
      );
    },
    [pushToast],
  );

  const loadPdfEditSource = useCallback(async (path: string, password = "") => {
    const seq = ++pdfEditSeqRef.current;
    setPdfEditState((prev) => {
      const sameDoc = prev.sourcePath === path;
      return {
        ...prev,
        sourcePath: path,
        password,
        inspecting: true,
        report: sameDoc ? prev.report : null,
        error: "",
        needsPassword: false,
        pageOrder: sameDoc ? prev.pageOrder : [],
        pageRotations: sameDoc ? prev.pageRotations : {},
        pageMirrors: sameDoc ? prev.pageMirrors : {},
        deletedPages: sameDoc ? prev.deletedPages : [],
        pagesSpec: sameDoc ? prev.pagesSpec : "",
        resizeEnabled: sameDoc ? prev.resizeEnabled : false,
      };
    });
    const result = await inspectPdfDocument(path, password);
    if (seq !== pdfEditSeqRef.current) {
      return;
    }
    setPdfEditState((prev) => {
      const naturalOrder = result.report ? result.report.pages.map((page) => page.page) : [];
      const keepExistingOrder =
        prev.pageOrder.length === naturalOrder.length &&
        naturalOrder.length > 0 &&
        prev.pageOrder.every((pageNum) => pageNum >= 1 && pageNum <= naturalOrder.length);
      return {
        ...prev,
        inspecting: false,
        report: result.report,
        error: result.ok ? "" : result.error,
        needsPassword: result.needsPassword,
        pageOrder: keepExistingOrder ? prev.pageOrder : naturalOrder,
      };
    });
  }, []);

  const detectOfficeEngines = useCallback(async () => {
    setOfficeState((prev) => ({
      ...prev,
      detecting: true,
      detectedOnce: true,
      detectError: "",
    }));
    try {
      const reply = await runBriefCommand(["office", "detect"]);
      if (reply.exit_code !== 0) {
        setOfficeState((prev) => ({
          ...prev,
          detecting: false,
          detectError: reply.error_info?.trim() || `探测失败（退出码 ${reply.exit_code}）`,
        }));
        return;
      }
      const parsed = parseReplyData(reply);
      const rawEngines = Array.isArray(parsed?.engines) ? parsed.engines : [];
      const engines: OfficeEngine[] = rawEngines
        .filter((row): row is Record<string, unknown> => Boolean(row && typeof row === "object"))
        .map((row) => {
          const rawInstalls = Array.isArray(row.installs) ? row.installs : [];
          const installs: OfficeInstall[] = rawInstalls
            .filter((item): item is Record<string, unknown> =>
              Boolean(item && typeof item === "object"),
            )
            .map((item) => ({
              label: typeof item.label === "string" ? item.label : "",
              version: typeof item.version === "string" ? item.version : "",
              path: typeof item.path === "string" ? item.path : "",
              family: typeof item.family === "string" ? item.family : null,
              usable: item.usable === true,
              note: typeof item.note === "string" ? item.note : "",
            }));
          return {
            engine: typeof row.engine === "string" ? row.engine : "",
            label: typeof row.label === "string" ? row.label : "",
            installs,
            note: typeof row.note === "string" ? row.note : "",
          };
        })
        .filter((item) => item.engine.length > 0);
      const usableForPdf = engines
        .filter((item) => item.engine !== "builtin" && item.installs.some((inst) => inst.usable))
        .map((item) => item.engine);
      const usableForUpgrade = engines
        .filter((item) => item.installs.some((inst) => inst.usable))
        .map((item) => item.engine);
      const knownEngineSet = new Set(engines.map((item) => item.engine));

      setOfficeState((prev) => ({
        ...prev,
        detecting: false,
        engines,
        detectError: engines.length === 0 ? "未能解析引擎清单" : "",
        slots: {
          "to-pdf": prev.slots["to-pdf"].priorityInitialized
            ? {
                ...prev.slots["to-pdf"],
                priority: prev.slots["to-pdf"].priority.filter((name) => knownEngineSet.has(name)),
              }
            : {
                ...prev.slots["to-pdf"],
                priority: usableForPdf,
                priorityInitialized: engines.length > 0,
              },
          upgrade: prev.slots.upgrade.priorityInitialized
            ? {
                ...prev.slots.upgrade,
                priority: prev.slots.upgrade.priority.filter((name) => knownEngineSet.has(name)),
              }
            : {
                ...prev.slots.upgrade,
                priority: usableForUpgrade,
                priorityInitialized: engines.length > 0,
              },
        },
      }));
    } catch (error) {
      setOfficeState((prev) => ({
        ...prev,
        detecting: false,
        detectError: String(error),
      }));
    }
  }, []);

  const selectOfficeFile = useCallback(
    async (mode: OfficeWorkMode, incomingPaths: string[]) => {
      if (incomingPaths.length === 0) {
        return;
      }
      const infos = await measurePaths(incomingPaths, false);
      const existing = infos.filter((info) => info.exists);
      if (existing.length === 0) {
        pushToast("warning", "所选路径不存在或无法读取");
        return;
      }
      const files = existing.filter((info) => !info.is_dir);
      if (files.length === 0) {
        pushToast("error", `${displayLeafName(existing[0].path)} 是文件夹，请拖入单个文档`);
        return;
      }
      if (files.length > 1) {
        pushToast("info", "当前工具一次处理一份文档，已载入首个文件");
      }
      const chosen = files[0];
      setOfficeState((prev) => ({
        ...prev,
        slots: {
          ...prev.slots,
          [mode]: {
            ...prev.slots[mode],
            sourcePath: chosen.path,
            sourceSize: chosen.size,
          },
        },
      }));
    },
    [pushToast],
  );

  const runningCount = useMemo(
    () => tasks.filter((item) => item.status === "running" || item.status === "queued").length,
    [tasks],
  );

  const finishedCount = useMemo(
    () => tasks.filter((item) => item.status !== "running" && item.status !== "queued").length,
    [tasks],
  );

  const selectEbookFile = useCallback(
    async (paths: string[]) => {
      const cleaned = paths.map((item) => item.trim()).filter(Boolean);
      if (cleaned.length === 0) {
        return;
      }
      const infos = await measurePaths([cleaned[0]], false);
      const info = infos[0];
      if (info?.is_dir) {
        pushToast("warning", "请选择电子书或文本文档文件");
        return;
      }
      const ext = extractFileExtension(cleaned[0]).toLowerCase();
      const suggestedTarget = ext === ".epub" ? ".txt" : ".epub";
      setEbookState((prev) => ({
        ...prev,
        sourcePath: cleaned[0],
        sourceSize: info?.size ?? null,
        targetExt: suggestedTarget,
      }));
    },
    [pushToast],
  );

  const addRenamePaths = useCallback(
    async (paths: string[]) => {
      const cleaned = paths.map((item) => item.trim()).filter(Boolean);
      if (cleaned.length === 0) {
        return;
      }
      const infos = await measurePaths(cleaned, false);
      const validFiles = infos.filter((info) => info.exists && !info.is_dir).map((info) => info.path);
      if (validFiles.length === 0) {
        pushToast("warning", "请拖入有效的文件进行批量重命名");
        return;
      }
      setRenameState((prev) => {
        const seen = new Set(prev.paths);
        const merged = [...prev.paths];
        for (const p of validFiles) {
          if (!seen.has(p)) {
            seen.add(p);
            merged.push(p);
          }
        }
        return { ...prev, paths: merged };
      });
    },
    [pushToast],
  );

  const handoffKeyToCipher = useCallback(
    (direction: "encrypt" | "decrypt", source: CipherKeySource, value: string) => {
      const setter = direction === "encrypt" ? setEncryptState : setDecryptState;
      setter((prev) => ({
        ...prev,
        keySource: source,
        keyPath: source === "file" ? value : prev.keyPath,
        keySize: source === "file" ? null : prev.keySize,
        keyPem: source === "paste" ? value : prev.keyPem,
        error: "",
      }));
      if (source === "file" && value) {
        void measurePaths([value], false).then((infos) => {
          const info = infos[0];
          if (info && !info.is_dir && info.size !== null) {
            setter((prev) => (prev.keyPath === value ? { ...prev, keySize: info.size } : prev));
          }
        });
      }
      setActivePage(direction);
      pushToast(
        "success",
        direction === "encrypt" ? "已将公钥带入「加密」" : "已将私钥带入「解密」",
      );
    },
    [pushToast],
  );

  const handoffCipherText = useCallback(
    (direction: "encrypt" | "decrypt", text: string) => {
      const setter = direction === "encrypt" ? setEncryptState : setDecryptState;
      setter((prev) => ({
        ...prev,
        inputMode: "text",
        textInput: text,
        textResult: "",
        textResultBinaryBytes: null,
        error: "",
      }));
      setActivePage(direction);
    },
    [],
  );

  const handoffCipherFile = useCallback(
    async (direction: "encrypt" | "decrypt", filePath: string) => {
      const setter = direction === "encrypt" ? setEncryptState : setDecryptState;
      setter((prev) => ({
        ...prev,
        inputMode: "file",
        filePath,
        fileSize: null,
        fileResult: null,
        error: "",
      }));
      setActivePage(direction);
      const infos = await measurePaths([filePath], false);
      const info = infos[0];
      if (info && !info.is_dir && info.size !== null) {
        setter((prev) => (prev.filePath === filePath ? { ...prev, fileSize: info.size } : prev));
      }
    },
    [],
  );

  const dropPathsForCipher = useCallback(
    async (direction: "encrypt" | "decrypt", paths: string[]) => {
      const cleaned = paths.map((item) => item.trim()).filter(Boolean);
      if (cleaned.length === 0) {
        return;
      }
      const infos = await measurePaths(cleaned, false);
      const fileInfos = infos.filter((item) => item.exists && !item.is_dir);
      const skippedDirs = infos.filter((item) => item.exists && item.is_dir).length;
      if (skippedDirs > 0) {
        pushToast("info", `已忽略 ${skippedDirs} 个文件夹——加解密仅处理文件`);
      }
      if (fileInfos.length === 0) {
        return;
      }
      const setter = direction === "encrypt" ? setEncryptState : setDecryptState;
      let keyPicked: (typeof fileInfos)[number] | null = null;
      let dataPicked: (typeof fileInfos)[number] | null = null;
      for (const info of fileInfos) {
        if (!keyPicked && isLikelyPemFile(info.path)) {
          keyPicked = info;
        } else if (!dataPicked) {
          dataPicked = info;
        }
      }
      setter((prev) => ({
        ...prev,
        keySource: keyPicked ? "file" : prev.keySource,
        keyPath: keyPicked ? keyPicked.path : prev.keyPath,
        keySize: keyPicked ? keyPicked.size : prev.keySize,
        inputMode: dataPicked ? "file" : prev.inputMode,
        filePath: dataPicked ? dataPicked.path : prev.filePath,
        fileSize: dataPicked ? dataPicked.size : prev.fileSize,
        fileResult: dataPicked || keyPicked ? null : prev.fileResult,
        error: "",
      }));
      if (keyPicked && dataPicked) {
        pushToast("success", "已同时载入密钥文件与待处理文件");
      } else if (keyPicked) {
        pushToast("info", direction === "encrypt" ? "已载入公钥文件" : "已载入私钥文件");
      }
    },
    [pushToast],
  );

  const selectBase64File = useCallback(
    async (paths: string[]) => {
      const cleaned = paths.map((item) => item.trim()).filter(Boolean);
      if (cleaned.length === 0) {
        return;
      }
      const infos = await measurePaths([cleaned[0]], false);
      const info = infos[0];
      if (info?.is_dir) {
        pushToast("warning", "Base64 仅支持文件，暂不支持文件夹");
        return;
      }
      setBase64State((prev) => ({
        ...prev,
        mode: "file",
        filePath: cleaned[0],
        fileSize: info?.size ?? null,
        fileResult: null,
        error: "",
      }));
    },
    [pushToast],
  );

  const addHashPaths = useCallback(
    async (paths: string[]) => {
      const cleaned = paths.map((item) => item.trim()).filter(Boolean);
      if (cleaned.length === 0) {
        return;
      }
      const infos = await measurePaths(cleaned, false);
      const fileInfos = infos.filter((item) => item.exists && !item.is_dir);
      const skippedDirs = infos.filter((item) => item.exists && item.is_dir).length;
      if (skippedDirs > 0) {
        pushToast("info", `已忽略 ${skippedDirs} 个文件夹——哈希仅对文件计算`);
      }
      if (fileInfos.length === 0) {
        return;
      }
      setHashState((prev) => {
        const existing = new Set(prev.entries.map((entry) => entry.path));
        const additions: TrackedEntry[] = fileInfos
          .filter((info) => !existing.has(info.path))
          .map((info) => ({
            path: info.path,
            isDir: false,
            size: info.size,
            sizing: false,
          }));
        if (additions.length === 0) {
          return prev;
        }
        return {
          ...prev,
          mode: "compute",
          entries: [...prev.entries, ...additions],
          results: [],
          manifestOutput: "",
          error: "",
        };
      });
    },
    [pushToast],
  );

  const selectHashManifest = useCallback(
    async (paths: string[]) => {
      const cleaned = paths.map((item) => item.trim()).filter(Boolean);
      if (cleaned.length === 0) {
        return;
      }
      const infos = await measurePaths([cleaned[0]], false);
      const info = infos[0];
      if (info?.is_dir) {
        pushToast("warning", "请选择具体的哈希校验清单文件");
        return;
      }
      setHashState((prev) => ({
        ...prev,
        mode: "manifest",
        manifestPath: cleaned[0],
        manifestSize: info?.size ?? null,
        manifestReport: null,
        error: "",
      }));
    },
    [pushToast],
  );

  const ingestHomePaths = useCallback(
    async (incomingPaths: string[], mode: "replace" | "append" = "replace") => {
      const cleaned = incomingPaths.map((item) => item.trim()).filter(Boolean);
      if (cleaned.length === 0) {
        return;
      }
      const shallow = await measurePaths(cleaned, false);
      const valid = shallow.filter((info) => info.exists);
      if (valid.length === 0) {
        const specificError = shallow.find((info) => info.error)?.error;
        pushToast("warning", specificError || "所选路径不存在或无法读取");
        return;
      }
      const addedDirs: string[] = [];
      setHomeEntries((prev) => {
        const base = mode === "replace" ? [] : prev;
        const existingSet = new Set(base.map((entry) => entry.path));
        const nextEntries: TrackedEntry[] = [];
        for (const info of valid) {
          if (existingSet.has(info.path)) {
            continue;
          }
          existingSet.add(info.path);
          if (info.is_dir) {
            addedDirs.push(info.path);
          }
          nextEntries.push({
            path: info.path,
            isDir: info.is_dir,
            size: info.is_dir ? null : info.size,
            sizing: info.is_dir,
          });
        }
        return mode === "replace" ? nextEntries : [...base, ...nextEntries];
      });

      if (addedDirs.length > 0) {
        const deepInfos = await measurePaths(addedDirs, true);
        const sizeMap = new Map<string, number>();
        for (const info of deepInfos) {
          if (typeof info.size === "number") {
            sizeMap.set(info.path, info.size);
          }
        }
        setHomeEntries((prev) =>
          prev.map((entry) =>
            addedDirs.includes(entry.path)
              ? { ...entry, size: sizeMap.get(entry.path) ?? 0, sizing: false }
              : entry,
          ),
        );
      }
    },
    [pushToast],
  );

  const removeHomeEntry = useCallback((targetPath: string) => {
    setHomeEntries((prev) => prev.filter((entry) => entry.path !== targetPath));
  }, []);

  const clearHomeEntries = useCallback(() => {
    setHomeEntries([]);
  }, []);

  const handoffPathsToPage = useCallback(
    async (
      targetPage: PageId,
      paths: string[],
      options?: { hashMode?: HashWorkMode },
    ) => {
      setActivePage(targetPage);
      if (paths.length === 0) {
        return;
      }
      if (targetPage === "compress") {
        await addCompressPaths(paths);
      } else if (targetPage === "burn") {
        await addBurnPaths(paths);
      } else if (targetPage === "archive") {
        await selectArchiveBrowsePaths(paths);
      } else if (targetPage === "extract") {
        setExtractState((prev) => ({
          ...prev,
          archivePath: paths[0],
          archiveSize: null,
          inspecting: false,
          inspect: null,
        }));
      } else if (
        targetPage === "media" ||
        targetPage === "audio" ||
        isVideoToolKey(targetPage) ||
        isAudioToolKey(targetPage)
      ) {
        await selectSingleFileForPage(targetPage, paths);
      } else if (targetPage === "image" || isImageToolKey(targetPage)) {
        await addImagePathsForTool(targetPage, paths);
      } else if (targetPage === "pdf-merge") {
        await addPdfMergePaths(paths);
      } else if (targetPage === "pdf-edit") {
        await loadPdfEditSource(paths[0], "");
      } else if (targetPage === "pdf-from-images") {
        setPdfToolsState((prev) => ({
          ...prev,
          imagePaths: [
            ...prev.imagePaths,
            ...paths.filter((item) => !prev.imagePaths.includes(item)),
          ],
        }));
      } else if (
        targetPage === "pdf-split" ||
        targetPage === "pdf-to-images" ||
        targetPage === "pdf-compress" ||
        targetPage === "pdf-encrypt" ||
        targetPage === "pdf-decrypt" ||
        targetPage === "pdf-to-text"
      ) {
        setPdfToolsState((prev) => ({
          ...prev,
          slots: {
            ...prev.slots,
            [targetPage]: { ...prev.slots[targetPage], pdfPath: paths[0] },
          },
        }));
      } else if (targetPage === "office" || targetPage === "office-upgrade") {
        await selectOfficeFile(targetPage === "office" ? "to-pdf" : "upgrade", paths);
      } else if (targetPage === "ebook") {
        await selectEbookFile(paths);
      } else if (targetPage === "rename") {
        await addRenamePaths(paths);
      } else if (targetPage === "encrypt" || targetPage === "decrypt") {
        await dropPathsForCipher(targetPage, paths);
      } else if (targetPage === "base64") {
        await selectBase64File(paths);
      } else if (targetPage === "hash") {
        if (options?.hashMode === "manifest") {
          await selectHashManifest(paths);
        } else {
          setHashState((prev) => ({ ...prev, mode: "compute" }));
          await addHashPaths(paths);
        }
      }
    },
    [
      addCompressPaths,
      addBurnPaths,
      selectArchiveBrowsePaths,
      selectSingleFileForPage,
      addImagePathsForTool,
      addPdfMergePaths,
      loadPdfEditSource,
      selectOfficeFile,
      selectEbookFile,
      addRenamePaths,
      dropPathsForCipher,
      selectBase64File,
      selectHashManifest,
      addHashPaths,
    ],
  );

  const value = useMemo<AppContextValue>(
    () => ({
      activePage,
      setActivePage,
      homeEntries,
      ingestHomePaths,
      removeHomeEntry,
      clearHomeEntries,
      handoffPathsToPage,
      settings,
      effectiveScaleKey,
      setTheme,
      setScale,
      stepScale,
      resetScale,
      setDonePolicy,
      setContentAlign,
      setMaxConcurrentTasks,
      engineInfo,
      engineLoading,
      refreshEngineInfo,
      tasks,
      runningCount,
      finishedCount,
      launchTask,
      launchTaskPipeline,
      cancelTask,
      removeTask,
      clearFinishedTasks,
      toasts,
      pushToast,
      dismissToast,
      compressState,
      setCompressState,
      addCompressPaths,
      extractState,
      setExtractState,
      archiveState,
      setArchiveState,
      selectArchiveBrowsePaths,
      updateArchiveBrowsePassword,
      relistArchiveBrowse,
      runArchiveBrowseCheck,
      clearArchiveBrowse,
      handoffArchiveToExtract,
      burnState,
      setBurnState,
      addBurnPaths,
      videoStudioState,
      setVideoStudioState,
      videoToolSlots,
      setVideoToolSlots,
      audioStudioState,
      setAudioStudioState,
      audioToolSlots,
      setAudioToolSlots,
      imageStudioState,
      setImageStudioState,
      imageToolSlots,
      setImageToolSlots,
      imageNewState,
      setImageNewState,
      selectSingleFileForPage,
      addImageStudioPaths,
      addImagePathsForTool,
      pdfMergeState,
      setPdfMergeState,
      addPdfMergePaths,
      pdfEditState,
      setPdfEditState,
      loadPdfEditSource,
      officeState,
      setOfficeState,
      selectOfficeFile,
      detectOfficeEngines,
      pdfToolsState,
      setPdfToolsState,
      ebookState,
      setEbookState,
      selectEbookFile,
      renameState,
      setRenameState,
      addRenamePaths,
      keysState,
      setKeysState,
      encryptState,
      setEncryptState,
      decryptState,
      setDecryptState,
      handoffKeyToCipher,
      handoffCipherText,
      handoffCipherFile,
      dropPathsForCipher,
      base64State,
      setBase64State,
      selectBase64File,
      hashState,
      setHashState,
      addHashPaths,
      selectHashManifest,
      randomState,
      setRandomState,
    }),
    [
      activePage,
      homeEntries,
      ingestHomePaths,
      removeHomeEntry,
      clearHomeEntries,
      handoffPathsToPage,
      settings,
      effectiveScaleKey,
      setTheme,
      setScale,
      stepScale,
      resetScale,
      setDonePolicy,
      setContentAlign,
      setMaxConcurrentTasks,
      engineInfo,
      engineLoading,
      refreshEngineInfo,
      tasks,
      runningCount,
      finishedCount,
      launchTask,
      launchTaskPipeline,
      cancelTask,
      removeTask,
      clearFinishedTasks,
      toasts,
      pushToast,
      dismissToast,
      compressState,
      addCompressPaths,
      extractState,
      archiveState,
      selectArchiveBrowsePaths,
      updateArchiveBrowsePassword,
      relistArchiveBrowse,
      runArchiveBrowseCheck,
      clearArchiveBrowse,
      handoffArchiveToExtract,
      burnState,
      addBurnPaths,
      videoStudioState,
      videoToolSlots,
      audioStudioState,
      audioToolSlots,
      imageStudioState,
      imageToolSlots,
      imageNewState,
      selectSingleFileForPage,
      addImageStudioPaths,
      addImagePathsForTool,
      pdfMergeState,
      addPdfMergePaths,
      pdfEditState,
      loadPdfEditSource,
      officeState,
      selectOfficeFile,
      detectOfficeEngines,
      pdfToolsState,
      ebookState,
      selectEbookFile,
      renameState,
      addRenamePaths,
      keysState,
      encryptState,
      decryptState,
      handoffKeyToCipher,
      handoffCipherText,
      handoffCipherFile,
      dropPathsForCipher,
      base64State,
      selectBase64File,
      hashState,
      addHashPaths,
      selectHashManifest,
      randomState,
    ],
  );

  return <AppContext.Provider value={value}>{children}</AppContext.Provider>;
}

export function useApp(): AppContextValue {
  const ctx = useContext(AppContext);
  if (!ctx) {
    throw new Error("useApp 必须在 AppProvider 内部调用");
  }
  return ctx;
}
