import { Copy, Flame, Loader2, Sparkles, TriangleAlert, Wand2 } from "lucide-react";
import { useEffect, useState } from "react";
import { FieldRow, SurfaceCard } from "@/components/ui/Card";
import { Switch } from "@/components/ui/Switch";
import { AudioMergeStudio } from "@/components/media/AudioMergeStudio";
import {
  AudioClipPanel,
  AudioCoverPanel,
  AudioFilterPanel,
  AudioMetadataPanel,
  AudioMixPanel,
  AudioSplitPanel,
} from "@/components/media/AudioToolPanels";
import { VideoGifStudio } from "@/components/media/VideoGifStudio";
import { VideoMergeStudio } from "@/components/media/VideoMergeStudio";
import {
  VideoClipPanel,
  VideoCoverPanel,
  VideoCropPanel,
  VideoDelogoPanel,
  VideoDemuxPanel,
  VideoFilterPanel,
  VideoInsertFramePanel,
  VideoMetadataPanel,
  VideoMuxPanel,
  VideoRotatePanel,
  VideoScreenshotPanel,
  VideoSpeedPanel,
  VideoSplitPanel,
  VideoSubtitlePanel,
  VideoWatermarkPanel,
} from "@/components/media/VideoToolPanels";
import { ArtIcon } from "@/components/ui/ArtIcon";
import { Button } from "@/components/ui/Button";
import { FilePickActions } from "@/components/ui/FilePickActions";
import { PageContainer } from "@/components/ui/PageContainer";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { Select, type SelectOption } from "@/components/ui/Select";
import { EmptyDropHero, OutputDirField } from "@/components/ui/SettingRow";
import { useApp, type AudioToolKey, type VideoToolKey } from "@/context/AppContext";
import {
  computeSuffixedOutput,
  pickFiles,
  resolveParentDir,
  runBriefCommand,
  validateMediaFieldRemote,
} from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { displayLeafName, humanSize } from "@/lib/format";
import {
  AUDIO_FORMAT_OPTIONS,
  AUDIO_OR_VIDEO_DIALOG_FILTERS,
  VIDEO_BAKE_MODE_OPTIONS,
  VIDEO_CODEC_OPTIONS,
  VIDEO_DIALOG_FILTERS,
  VIDEO_FORMAT_OPTIONS,
  VIDEO_RATE_CONTROL_OPTIONS,
  VIDEO_SCENE_PRESETS,
  VIDEO_SCREEN_OPTIONS,
  VIDEO_TARGET_MODE_OPTIONS,
  describeBakeableKind,
  describeHwAccelModeHint,
  extractFileExtension,
  fitVideoScreenBox,
  formatAudioChannels,
  formatHwAccelFamilyLabel,
  formatMediaBitrate,
  formatMediaDuration,
  formatMediaInfoText,
  isLosslessAudioFormat,
  isVideoCodecCompatible,
  isVideoFileExtension,
  resolveNativeAudioTarget,
  type AudioChannelMode,
  type AudioFormatExt,
  type AudioOutputChoice,
  type MediaAdviceItem,
  type MediaInfoReport,
  type VideoBakeOptionMode,
  type VideoCodecOption,
  type VideoFormatExt,
  type VideoHwAccelMode,
  type VideoRateControlMode,
  type VideoScreenPreset,
  type VideoTargetMode,
} from "@/lib/mediaSpec";
import { isNull } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

/** 复用父目录解析 hook */
function useDefaultParentDir(sourcePath: string): string {
  const [defaultDir, setDefaultDir] = useState("");
  useEffect(() => {
    if (!sourcePath) {
      setDefaultDir("");
      return;
    }
    let cancelled = false;
    void resolveParentDir(sourcePath).then((dir) => {
      if (!cancelled) {
        setDefaultDir(defaultTo(dir, ""));
      }
    });
    return () => {
      cancelled = true;
    };
  }, [sourcePath]);
  return defaultDir;
}

/** 规范化编解码器显示名（避免原始 `H264` / `PCM_S16LE` 粗糙拼接） */
function formatCodecDisplayName(rawCodec: string): string {
  const lower = rawCodec.trim().toLowerCase();
  switch (lower) {
    case "h264":
    case "avc1":
      return "H.264";
    case "hevc":
    case "h265":
      return "HEVC";
    case "av1":
      return "AV1";
    case "vp9":
      return "VP9";
    case "vp8":
      return "VP8";
    case "mpeg4":
      return "MPEG-4";
    case "mpeg2video":
      return "MPEG-2";
    case "prores":
      return "ProRes";
    case "mjpeg":
      return "MJPEG";
    case "aac":
      return "AAC";
    case "mp3":
      return "MP3";
    case "opus":
      return "Opus";
    case "vorbis":
      return "Vorbis";
    case "flac":
      return "FLAC";
    case "alac":
      return "ALAC";
    case "ac3":
      return "AC-3";
    case "eac3":
      return "E-AC-3";
    case "dts":
      return "DTS";
    case "pcm_s16le":
    case "pcm_s16be":
      return "PCM 16-bit";
    case "pcm_s24le":
    case "pcm_s24be":
      return "PCM 24-bit";
    case "pcm_f32le":
      return "PCM 32-bit";
    default:
      return rawCodec.trim().toUpperCase();
  }
}

/** 规范化容器封装显示名（优先取真实文件后缀，避免 ffprobe 返回 `MOV,MP4,M4A,3GP` 长串） */
function formatContainerDisplayName(rawFormat: string, sourcePath: string): string {
  const ext = extractFileExtension(sourcePath).replace(/^\./, "").trim().toLowerCase();
  const token = ext || rawFormat.split(",")[0]?.trim().toLowerCase() || "";
  switch (token) {
    case "webm":
      return "WebM";
    case "mkv":
    case "matroska":
      return "MKV";
    case "mp4":
      return "MP4";
    case "mov":
      return "MOV";
    default:
      return token.toUpperCase();
  }
}

/** 规范化色彩矩阵显示名 */
function formatColorSpaceDisplay(rawColorSpace: string): string {
  const lower = rawColorSpace.trim().toLowerCase();
  if (!lower || lower === "unknown") {
    return "";
  }
  switch (lower) {
    case "bt709":
      return "BT.709";
    case "bt2020nc":
    case "bt2020c":
    case "bt2020":
      return "BT.2020";
    case "smpte170m":
    case "bt601":
      return "BT.601";
    case "bt470bg":
      return "BT.601 PAL";
    case "smpte240m":
      return "SMPTE 240M";
    default:
      return rawColorSpace.trim().toUpperCase();
  }
}

/** 规范化量化色域范围显示名 */
function formatColorRangeDisplay(rawRange: string): string {
  const lower = rawRange.trim().toLowerCase();
  if (!lower || lower === "unknown") {
    return "";
  }
  if (lower === "tv" || lower === "limited") {
    return "Limited";
  }
  if (lower === "pc" || lower === "full") {
    return "Full";
  }
  return rawRange.trim();
}

/** 规范化采样率显示（44100 -> `44.1 kHz`，48000 -> `48 kHz`） */
function formatSampleRateDisplay(sampleRateHz: number): string {
  if (!Number.isFinite(sampleRateHz) || sampleRateHz <= 0) {
    return "";
  }
  return `${Number((sampleRateHz / 1000).toFixed(1))} kHz`;
}

/** 规范化帧率显示（29.97 -> `29.97 fps`，30 -> `30 fps`） */
function formatFpsDisplay(fps: number): string {
  if (!Number.isFinite(fps) || fps <= 0) {
    return "";
  }
  const rounded = Math.round(fps * 100) / 100;
  return `${Number.isInteger(rounded) ? rounded : rounded.toFixed(2)} fps`;
}

/** 结构化四栏媒体规格单元格 */
function MediaSpecCell({
  index,
  label,
  headerAction,
  primary,
  secondary,
}: {
  index: 0 | 1 | 2 | 3;
  label: string;
  headerAction?: React.ReactNode;
  primary: React.ReactNode;
  secondary: React.ReactNode;
}) {
  return (
    <div
      className={cn(
        "min-w-0 px-3.5 py-2.5",
        index === 1 && "border-l border-[var(--border)]/80",
        index === 2 && "border-t border-[var(--border)]/80 sm:border-t-0 sm:border-l",
        index === 3 && "border-t border-l border-[var(--border)]/80 sm:border-t-0",
      )}
    >
      <div className="flex items-center justify-between gap-1.5">
        <span className="text-[11px] font-medium text-[var(--muted-foreground)]">{label}</span>
        {headerAction}
      </div>
      <div className="mt-0.5 flex min-w-0 flex-wrap items-center gap-1.5 font-mono text-[13px] font-semibold text-[var(--foreground)] tabular-nums">
        {primary}
      </div>
      <div className="mt-0.5 truncate font-mono text-[11.5px] text-[var(--muted-foreground)] tabular-nums">
        {secondary}
      </div>
    </div>
  );
}

/** 判断视频流是否为 HDR */
function isHdrTransfer(transfer: string): boolean {
  const lower = transfer.toLowerCase();
  return lower === "smpte2084" || lower === "arib-std-b67";
}

/** 根据 `--screen 1080p` / `--codec hevc` 等引擎建议提取可一键应用的动作 */
function parseAdviceAction(
  advice: MediaAdviceItem,
): { label: string; screen?: VideoScreenPreset; codec?: VideoCodecOption } | null {
  const flag = defaultTo(advice.flag?.trim(), "");
  if (flag.startsWith("--screen ")) {
    const value = flag.slice("--screen ".length).trim() as VideoScreenPreset;
    if (VIDEO_SCREEN_OPTIONS.some((opt) => opt.value === value && value !== "")) {
      return { label: `设为 ${value}`, screen: value };
    }
  }
  if (flag.startsWith("--codec ")) {
    const value = flag.slice("--codec ".length).trim() as VideoCodecOption;
    if (VIDEO_CODEC_OPTIONS.some((opt) => opt.value === value && value !== "")) {
      return { label: `改用 ${value.toUpperCase()}`, codec: value };
    }
  }
  return null;
}

/** 拖入视频后直接展示的完整体检信息栏 + 统一「烘焙选项」下拉（全站视频工具共用，仅配置当前导出任务，绝不静默派发独立烘焙任务） */
function VideoInfoInspectSection({
  sourcePath,
  inspecting,
  info,
  inspectError,
  bakeChecked,
  onChangeBake,
  hideBakeBar = false,
}: {
  sourcePath: string;
  inspecting: boolean;
  info: MediaInfoReport | null;
  inspectError: string;
  /** 控制当前工具导出时是否同步烘焙显示元数据进像素 */
  bakeChecked?: boolean;
  onChangeBake?: (next: boolean) => void;
  /** 旋转翻转页自带专属烘焙控制、纯容器标签/封面页无重编码，隐藏顶栏烘焙条避免重复或误导 */
  hideBakeBar?: boolean;
}) {
  const { pushToast } = useApp();

  const videoStream = defaultTo(info?.video, null);
  const audioStream = defaultTo(info?.audio, null);
  const displayWidth = info?.displayWidth || videoStream?.width || 0;
  const displayHeight = info?.displayHeight || videoStream?.height || 0;
  const storageDiffers =
    Boolean(videoStream) &&
    !isNull(videoStream) &&
    videoStream.width > 0 &&
    videoStream.height > 0 &&
    (displayWidth !== videoStream.width || displayHeight !== videoStream.height);
  const hasNonSquareSar =
    Boolean(videoStream) &&
    !isNull(videoStream) &&
    videoStream.sarNum > 0 &&
    videoStream.sarDen > 0 &&
    videoStream.sarNum !== videoStream.sarDen;
  const durationLabel = info ? formatMediaDuration(info.durationSeconds) : "";
  const fpsLabel = videoStream ? formatFpsDisplay(videoStream.fps) : "";
  const videoBitrateLabel = videoStream ? formatMediaBitrate(videoStream.bitrate) : "";
  const audioBitrateLabel = audioStream ? formatMediaBitrate(audioStream.bitrate) : "";
  const containerLabel = info ? formatContainerDisplayName(info.format, sourcePath) : "";
  const videoCodecLabel = videoStream?.codec ? formatCodecDisplayName(videoStream.codec) : "";
  const audioCodecLabel = audioStream?.codec ? formatCodecDisplayName(audioStream.codec) : "";
  const colorSpaceLabel = videoStream ? formatColorSpaceDisplay(videoStream.colorSpace) : "";
  const colorRangeLabel = videoStream ? formatColorRangeDisplay(videoStream.colorRange) : "";
  const isHdr = Boolean(videoStream && isHdrTransfer(videoStream.transfer));
  const hdrStandard =
    videoStream?.transfer.toLowerCase() === "smpte2084" ? "HDR10 (PQ)" : "HDR (HLG)";
  const sampleRateLabel = audioStream ? formatSampleRateDisplay(audioStream.sampleRate) : "";
  const channelLabel =
    audioStream && audioStream.channels > 0 ? formatAudioChannels(audioStream.channels) : "";
  const effectiveInspectError =
    inspectError ||
    (!inspecting && info && !info.video ? "该文件不包含视频画面流，无法进行视频处理" : "");
  const hasBakeable = Boolean(!effectiveInspectError && info && info.bakeable.length > 0);

  return (
    <>
      <div className="border-t border-[var(--border)]/80 bg-[color-mix(in_srgb,var(--bg)_55%,var(--surface))]">
        {inspecting ? (
          <div className="flex items-center gap-2 px-3.5 py-2.5 text-[12px] text-[var(--muted-foreground)]">
            <Loader2 className="h-3.5 w-3.5 animate-spin text-[var(--primary)]" />
            正在读取视频分辨率、帧率、旋转角与色彩元数据…
          </div>
        ) : effectiveInspectError ? (
          <div className="flex items-center gap-1.5 px-3.5 py-2.5 text-[12px] text-[var(--danger)]">
            <TriangleAlert className="h-3.5 w-3.5 shrink-0" />
            <span>{effectiveInspectError}</span>
          </div>
        ) : info ? (
          <div className="grid grid-cols-2 sm:grid-cols-4">
            <MediaSpecCell
              index={0}
              label="画面与帧率"
              primary={
                <>
                  <span>
                    {displayWidth > 0 && displayHeight > 0
                      ? `${displayWidth} × ${displayHeight}`
                      : "未知尺寸"}
                  </span>
                  {info.rotation !== 0 && (
                    <span className="rounded bg-[color-mix(in_srgb,var(--primary)_11%,transparent)] px-1.5 py-0.25 text-[10.5px] font-medium text-[var(--primary)]">
                      {info.rotation}°
                    </span>
                  )}
                  {hasNonSquareSar && videoStream && (
                    <span className="rounded bg-[color-mix(in_srgb,var(--primary)_11%,transparent)] px-1.5 py-0.25 text-[10.5px] font-medium text-[var(--primary)]">
                      SAR {videoStream.sarNum}:{videoStream.sarDen}
                    </span>
                  )}
                </>
              }
              secondary={
                [
                  fpsLabel || "未知帧率",
                  videoStream?.isVfr ? "VFR 变帧率" : "",
                  storageDiffers && videoStream
                    ? `存储 ${videoStream.width}×${videoStream.height}`
                    : "",
                ]
                  .filter(Boolean)
                  .join(" · ")
              }
            />

            <MediaSpecCell
              index={1}
              label="编码与时长"
              primary={
                <>
                  <span>{videoCodecLabel || "视频流"}</span>
                  {containerLabel && (
                    <>
                      <span className="font-normal text-[var(--muted-foreground)]">·</span>
                      <span className="text-[var(--primary)]">{containerLabel}</span>
                    </>
                  )}
                </>
              }
              secondary={
                [videoBitrateLabel, durationLabel].filter(Boolean).join(" · ") || "标准码率"
              }
            />

            <MediaSpecCell
              index={2}
              label="色彩空间"
              primary={
                isHdr ? (
                  <span className="text-amber-600 dark:text-amber-400">{hdrStandard}</span>
                ) : (
                  <span>{colorSpaceLabel || "SDR"}</span>
                )
              }
              secondary={
                isHdr
                  ? [colorSpaceLabel || "BT.2020", colorRangeLabel].filter(Boolean).join(" · ")
                  : colorSpaceLabel
                    ? ["SDR", colorRangeLabel].filter(Boolean).join(" · ")
                    : colorRangeLabel || "标准动态范围"
              }
            />

            <MediaSpecCell
              index={3}
              label="音轨规格"
              headerAction={
                <button
                  type="button"
                  onClick={async () => {
                    await navigator.clipboard.writeText(formatMediaInfoText(sourcePath, info));
                    pushToast("success", "已复制视频体检详情到剪贴板");
                  }}
                  title="复制完整媒体体检信息"
                  className="-my-0.5 inline-flex cursor-pointer items-center gap-1 rounded px-1.5 py-0.5 font-sans text-[11px] text-[var(--muted-foreground)] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]"
                >
                  <Copy className="h-3 w-3" />
                  <span>复制</span>
                </button>
              }
              primary={
                audioCodecLabel ? (
                  <span>
                    {[audioCodecLabel, channelLabel].filter(Boolean).join(" · ")}
                  </span>
                ) : (
                  <span className="font-normal text-[var(--muted-foreground)]">无音轨</span>
                )
              }
              secondary={
                audioCodecLabel
                  ? [sampleRateLabel, audioBitrateLabel].filter(Boolean).join(" · ") || "默认采样"
                  : "静音视频流"
              }
            />
          </div>
        ) : null}
      </div>

      {/* 检测到可烘焙显示元数据（旋转 / 非方像素 SAR / VFR / HDR）：统一以「烘焙选项」下拉配置当前导出是否同步烘焙，绝不直接静默派发独立任务 */}
      {!hideBakeBar && hasBakeable && info && onChangeBake && (
        <div className="flex flex-wrap items-center justify-between gap-2.5 border-t border-[var(--border)]/80 bg-[color-mix(in_srgb,#f59e0b_6%,var(--surface))] py-2 pr-2 pl-3.5">
          <div className="flex min-w-0 flex-wrap items-center gap-1.5 text-[12.5px] text-[var(--foreground)]">
            <Flame className="h-3.5 w-3.5 shrink-0 text-amber-500" />
            <span className="font-medium">烘焙选项</span>
            <span className="text-[12px] text-[var(--muted-foreground)]">
              （检测到 {info.bakeable.map((kind) => describeBakeableKind(kind, info)).join(" · ")}）
            </span>
          </div>
          <Select<VideoBakeOptionMode>
            ariaLabel="烘焙选项"
            align="end"
            value={bakeChecked ? "pixels" : "metadata"}
            options={VIDEO_BAKE_MODE_OPTIONS}
            onChange={(mode) => onChangeBake(mode === "pixels")}
            minMenuWidth={284}
            className="w-[284px] max-w-full"
          />
        </div>
      )}
    </>
  );
}

type HwAccelFamily = Exclude<VideoHwAccelMode, "off" | "auto">;

/** 识别引擎返回的硬件加速家族标识 */
const KNOWN_HWACCEL_FAMILIES = new Set<HwAccelFamily>([
  "nvenc",
  "qsv",
  "amf",
  "videotoolbox",
  "mf",
  "vaapi",
]);

/** 支持恒定画质（`-cq` / `-global_quality`）的硬件编码器家族；其余硬编仅支持码率控制 */
const CRF_CAPABLE_HW_FAMILIES = new Set<HwAccelFamily>(["nvenc", "qsv"]);

/** 判断源视频流在未改尺寸/编码时能否直接无损拷入目标容器 */
function canRemuxVideoStreamIntoContainer(sourceCodecRaw: string, sourceExt: string, targetExt: VideoFormatExt): boolean {
  if (!sourceCodecRaw) {
    return sourceExt === targetExt;
  }
  if (targetExt === ".mkv" || sourceExt === targetExt) {
    return true;
  }
  const codec = sourceCodecRaw.trim().toLowerCase();
  if (codec === "h264" || codec === "hevc" || codec === "vp9" || codec === "av1") {
    return isVideoCodecCompatible(targetExt, codec);
  }
  if (targetExt === ".wmv") return codec === "wmv2" || codec === "wmv3";
  if (targetExt === ".mpg" || targetExt === ".vob") return codec === "mpeg2video";
  if (targetExt === ".ogv") return codec === "theora";
  if (targetExt === ".swf") return codec === "flv1";
  return false;
}

/** 推导需要重编码时的实际目标视频编码名，用于联动判断当前硬件编码器是否支持该编码 */
function resolvePlannedEncodeVideoCodec(
  activePresetId: string,
  targetExt: VideoFormatExt,
  explicitCodec: VideoCodecOption,
  sourceCodecRaw: string,
): string {
  if (activePresetId) return "h264";
  if (explicitCodec) return explicitCodec;
  const sourceCodec = sourceCodecRaw.trim().toLowerCase();
  if (targetExt === ".webm") return sourceCodec === "av1" ? "av1" : "vp9";
  if (targetExt === ".wmv") return "wmv2";
  if (targetExt === ".mpg" || targetExt === ".vob") return "mpeg2video";
  if (targetExt === ".ogv") return "theora";
  if (targetExt === ".swf") return "flv1";
  if (
    (sourceCodec === "h264" || sourceCodec === "hevc" || sourceCodec === "av1") &&
    isVideoCodecCompatible(targetExt, sourceCodec)
  ) {
    return sourceCodec;
  }
  return "h264";
}

/** 解析目标体积文本（支持 `50%` 或 `100MB` / `25MB`）对应的预估字节数，仅用于前端冲突提示 */
function estimateTargetBytes(spec: string, sourceBytes: number): number | null {
  const trimmed = spec.trim();
  if (!trimmed) return null;
  if (trimmed.endsWith("%")) {
    const pct = Number.parseFloat(trimmed.slice(0, -1));
    if (Number.isFinite(pct) && pct > 0 && sourceBytes > 0) {
      return Math.round((sourceBytes * pct) / 100);
    }
    return null;
  }
  const match = /^(\d+(?:\.\d+)?)\s*(kb|mb|gb|b)?$/i.exec(trimmed);
  if (!match) return null;
  const num = Number.parseFloat(match[1]);
  if (!Number.isFinite(num) || num <= 0) return null;
  const unit = (match[2] || "b").toLowerCase();
  const factor =
    unit === "gb" ? 1024 ** 3 : unit === "mb" ? 1024 ** 2 : unit === "kb" ? 1024 : 1;
  return Math.round(num * factor);
}

/**
 * 1. 视频转换压缩页：
 * 合并原「视频转换」与「视频压缩」，集 `media info` 实时体检、智能建议一键采纳、
 * 8 个内置场景预设，以及不折叠的「封装 → 画面尺寸 → 视频编码 → 编码与体积控制 → 硬件加速」清晰流水线。
 */
export function VideoStudioPage() {
  const {
    videoStudioState,
    setVideoStudioState,
    selectSingleFileForPage,
    launchTask,
    pushToast,
  } = useApp();
  const [customTargetError, setCustomTargetError] = useState("");
  const [crfError, setCrfError] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [hlsContainer, setHlsContainer] = useState<".mp4" | ".mkv">(".mp4");
  const [hlsReencode, setHlsReencode] = useState(false);
  const [detectedHwFamilies, setDetectedHwFamilies] = useState<HwAccelFamily[]>([]);
  const [detectedHwCodecs, setDetectedHwCodecs] = useState<Record<string, string[]>>({});
  const [hwProbed, setHwProbed] = useState(false);
  const defaultParentDir = useDefaultParentDir(videoStudioState.sourcePath);

  // 静默探测一次本机真实可用的硬件编码器（macOS VideoToolbox / Windows & Linux NVENC·QSV·AMF·MF）
  useEffect(() => {
    let cancelled = false;
    void runBriefCommand(["media", "hwaccel"])
      .then((reply) => {
        if (cancelled) return;
        if (reply.exit_code === 0 && reply.data) {
          const parsed = JSON.parse(reply.data) as {
            encoders?: { family?: string; codec?: string }[];
          };
          const unique: HwAccelFamily[] = [];
          const codecsMap: Record<string, string[]> = {};
          for (const item of defaultTo(parsed.encoders, [])) {
            const normalized = (defaultTo(item.family, "")).trim().toLowerCase() as HwAccelFamily;
            const codec = (defaultTo(item.codec, "")).trim().toLowerCase();
            if (KNOWN_HWACCEL_FAMILIES.has(normalized)) {
              if (!unique.includes(normalized)) {
                unique.push(normalized);
              }
              if (codec) {
                const list = defaultTo(codecsMap[normalized], []);
                if (!list.includes(codec)) {
                  list.push(codec);
                }
                codecsMap[normalized] = list;
              }
            }
          }
          setDetectedHwFamilies(unique);
          setDetectedHwCodecs(codecsMap);
        }
        setHwProbed(true);
      })
      .catch(() => {
        if (!cancelled) {
          setHwProbed(true);
        }
      });
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    if (videoStudioState.rateControl !== "target" || videoStudioState.targetMode !== "custom") {
      setCustomTargetError("");
      return;
    }
    const raw = videoStudioState.customTarget.trim();
    if (!raw) {
      setCustomTargetError("");
      return;
    }
    let cancelled = false;
    void validateMediaFieldRemote("media-target", raw).then((issue) => {
      if (!cancelled) {
        setCustomTargetError(issue);
      }
    });
    return () => {
      cancelled = true;
    };
  }, [videoStudioState.rateControl, videoStudioState.targetMode, videoStudioState.customTarget]);

  useEffect(() => {
    if (videoStudioState.rateControl !== "crf") {
      setCrfError("");
      return;
    }
    const raw = videoStudioState.crf.trim();
    if (!raw) {
      setCrfError("请输入 0–51 的整数画质值（推荐 18–28）");
      return;
    }
    const parsed = Number(raw);
    if (!Number.isInteger(parsed) || parsed < 0 || parsed > 51) {
      setCrfError("CRF 需为 0–51 的整数（数值越小画质越高，越大体积越小）");
      return;
    }
    setCrfError("");
  }, [videoStudioState.rateControl, videoStudioState.crf]);

  const handleBrowse = async () => {
    const picked = await pickFiles({
      title: "选择视频文件",
      multiple: false,
      directory: false,
      filters: VIDEO_DIALOG_FILTERS,
    });
    if (picked.length > 0) {
      await selectSingleFileForPage("media", picked);
    }
  };

  const handlePickOutDir = async () => {
    const picked = await pickFiles({ title: "选择输出位置", multiple: false, directory: true });
    if (picked.length > 0) {
      setVideoStudioState((prev) => ({ ...prev, outDirOverride: picked[0] }));
    }
  };

  const handleClear = () => {
    setVideoStudioState((prev) => ({
      ...prev,
      sourcePath: "",
      sourceSize: null,
      inspecting: false,
      info: null,
      inspectError: "",
      outDirOverride: "",
    }));
  };

  if (!videoStudioState.sourcePath) {
    return (
      <EmptyDropHero
        title="拖入视频或本地 .m3u8 转换压缩"
        description="自动体检分辨率、帧率与编码，支持本地离线 .m3u8 分片合并，内置社交与设备场景预设（显卡硬编失败自动回退软编）"
        fileLabel="选择视频或 .m3u8…"
        onPickFiles={handleBrowse}
      />
    );
  }

  const info = videoStudioState.info;
  const sourceExtLower = extractFileExtension(videoStudioState.sourcePath).toLowerCase();
  const isHlsPlaylist = sourceExtLower === ".m3u8";

  const handleStartHlsMerge = async () => {
    if (!videoStudioState.sourcePath || submitting) return;
    setSubmitting(true);
    try {
      const outputPath = await computeSuffixedOutput(
        videoStudioState.sourcePath,
        hlsContainer,
        videoStudioState.outDirOverride,
      );
      if (!outputPath) {
        pushToast("error", "无法推导合并输出路径");
        return;
      }
      const args = ["media", "hls", videoStudioState.sourcePath, outputPath];
      if (hlsReencode) {
        args.push("--reencode");
      }
      const folder = await resolveParentDir(outputPath);
      await launchTask({
        title: displayLeafName(videoStudioState.sourcePath),
        verb: "合并 .m3u8 分片",
        summarizeKind: "video-convert",
        args,
        workingDir: folder,
        folder,
        product: outputPath,
      });
    } finally {
      setSubmitting(false);
    }
  };

  if (isHlsPlaylist) {
    const hlsBytes = videoStudioState.sourceSize || 0;
    return (
      <PageContainer size="lg">
        <div className="flex flex-wrap items-center justify-between gap-2 pt-1 pb-1">
          <div className="flex min-w-0 items-baseline gap-2">
            <span className="text-[13px] font-medium text-[var(--foreground)]">
              当前 HLS 离线分片清单
            </span>
            <span className="text-[12px] text-[var(--muted-foreground)]">拖入文件可替换</span>
          </div>
          <FilePickActions size="sm" fileLabel="更换文件…" onPickFiles={handleBrowse} />
        </div>

        <div className="mt-3 overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_1px_2px_rgba(15,23,42,0.03)]">
          <div className="group relative flex items-center gap-2.5 px-3.5 py-2.5 transition-colors duration-100 hover:bg-[var(--surface-hover)]/60">
            <ArtIcon kind="file" className="h-[18px] w-[18px]" />
            <div className="min-w-0 flex-1">
              <div className="truncate text-[13.5px] font-semibold text-[var(--foreground)]">
                {displayLeafName(videoStudioState.sourcePath)}
              </div>
              <div className="mt-0.5 select-text break-all font-mono text-[11.5px] text-[var(--muted-foreground)]">
                {videoStudioState.sourcePath}
              </div>
            </div>
            <div className="relative flex h-6 min-w-[68px] shrink-0 items-center justify-end">
              <span className="font-mono text-[12px] tabular-nums text-[var(--muted-foreground)] transition-opacity duration-120 group-hover:opacity-0">
                {hlsBytes > 0 ? humanSize(hlsBytes) : "—"}
              </span>
              <button
                type="button"
                onClick={handleClear}
                aria-label="清除文件"
                title="清除"
                className="absolute right-0 flex h-6 w-6 translate-x-1 cursor-pointer items-center justify-center rounded-md opacity-0 transition-all duration-120 group-hover:translate-x-0 group-hover:opacity-100 hover:scale-125 active:translate-y-[1px]"
              >
                <ArtIcon kind="remove-badge" className="h-[15px] w-[15px]" />
              </button>
            </div>
          </div>
          <div className="border-t border-[var(--border)]/80 bg-[color-mix(in_srgb,var(--bg)_55%,var(--surface))] px-3.5 py-2.5 text-[12px] text-[var(--muted-foreground)]">
            智能修复手机离线缓存旧绝对路径，自动定位同目录及兄弟子文件夹内的{" "}
            <span className="font-mono text-[var(--foreground)]">.ts / .m4s</span> 分片与本地{" "}
            <span className="font-mono text-[var(--foreground)]">AES-128</span> 密钥文件。
          </div>
        </div>

        <SurfaceCard className="mt-4 overflow-hidden divide-y divide-[var(--border)]">
          <FieldRow label="输出封装">
            <SegmentedControl<".mp4" | ".mkv">
              ariaLabel="HLS 合并输出格式"
              value={hlsContainer}
              options={[
                { value: ".mp4", label: "MP4" },
                { value: ".mkv", label: "MKV" },
              ]}
              onChange={setHlsContainer}
            />
          </FieldRow>

          <FieldRow label="合并模式">
            <Select<"copy" | "reencode">
              ariaLabel="HLS 合并模式"
              value={hlsReencode ? "reencode" : "copy"}
              options={[
                {
                  value: "copy",
                  label: "无损直拷合并，秒出不降画质，分片不兼容时自动回退重编",
                },
                {
                  value: "reencode",
                  label: "强制重编码合并，修复分段时间戳跳变与编码混杂",
                },
              ]}
              minMenuWidth={332}
              className="w-[332px] max-w-full"
              onChange={(mode) => setHlsReencode(mode === "reencode")}
            />
          </FieldRow>

          <FieldRow
            label="输出位置"
            hint={videoStudioState.outDirOverride ? "保存到指定目录" : "保存到清单文件旁"}
          >
            <OutputDirField
              value={videoStudioState.outDirOverride}
              onChange={(outDirOverride) =>
                setVideoStudioState((prev) => ({ ...prev, outDirOverride }))
              }
              onPickDir={handlePickOutDir}
              defaultDir={defaultParentDir}
            />
          </FieldRow>
        </SurfaceCard>

        <div className="mt-6 flex items-center gap-2.5">
          <Button variant="danger-outline" size="lg" onClick={handleClear}>
            取消
          </Button>
          <Button
            variant="primary"
            size="lg"
            disabled={submitting}
            onClick={() => void handleStartHlsMerge()}
          >
            合并为 {hlsContainer.slice(1).toUpperCase()}
          </Button>
        </div>
      </PageContainer>
    );
  }
  const activePreset =
    defaultTo(VIDEO_SCENE_PRESETS.find((item) => item.id === videoStudioState.presetId), null);
  const presetHasCap = Boolean(activePreset && activePreset.maxSizeBytes > 0);
  const effectiveRateControl: VideoRateControlMode = activePreset
    ? presetHasCap
      ? "target"
      : "auto"
    : videoStudioState.rateControl;

  const targetArg = activePreset
    ? ""
    : effectiveRateControl !== "target"
      ? ""
      : videoStudioState.targetMode === "custom"
        ? videoStudioState.customTarget.trim()
        : videoStudioState.targetMode;

  const customMissing =
    !activePreset &&
    effectiveRateControl === "target" &&
    videoStudioState.targetMode === "custom" &&
    targetArg.length === 0;
  const crfInvalid = !activePreset && effectiveRateControl === "crf" && Boolean(crfError);

  const effectiveExt: VideoFormatExt = activePreset ? ".mp4" : videoStudioState.format;
  const effectiveCodec: VideoCodecOption = isVideoCodecCompatible(
    effectiveExt,
    videoStudioState.codec,
  )
    ? videoStudioState.codec
    : "";

  const sourceBytes = info?.sizeBytes || videoStudioState.sourceSize || 0;
  const srcDisplayWidth = info?.displayWidth || info?.video?.width || 0;
  const srcDisplayHeight = info?.displayHeight || info?.video?.height || 0;
  const scaledBox = !activePreset
    ? fitVideoScreenBox(srcDisplayWidth, srcDisplayHeight, videoStudioState.screen)
    : null;
  const screenActuallyShrinks = Boolean(scaledBox);

  const estimatedTarget = !activePreset && effectiveRateControl === "target"
    ? estimateTargetBytes(targetArg, sourceBytes)
    : null;

  const minimumTargetBytes = (() => {
    if (!info || sourceBytes <= 0 || info.durationSeconds <= 0) {
      return 0;
    }
    const rawAudioBps = info.audio?.bitrate && info.audio.bitrate > 0 ? info.audio.bitrate : 0;
    const cappedAudioBps = rawAudioBps > 128_000 ? 128_000 : rawAudioBps;
    const audioBytes = Math.floor((cappedAudioBps * info.durationSeconds) / 8);
    return Math.floor(sourceBytes * 0.1) + audioBytes;
  })();

  const belowMinimumTarget =
    !activePreset &&
    effectiveRateControl === "target" &&
    Boolean(estimatedTarget && minimumTargetBytes > 0 && estimatedTarget < minimumTargetBytes);

  const sourceAlreadyFitsTarget =
    !activePreset &&
    effectiveRateControl === "target" &&
    Boolean(estimatedTarget && sourceBytes > 0 && sourceBytes <= estimatedTarget);

  const hasVisualTransform =
    screenActuallyShrinks || Boolean(effectiveCodec) || videoStudioState.bakeMetadata;

  const sourceCodecName = defaultTo(info?.video?.codec, "");
  const sourceVideoFitsContainer = canRemuxVideoStreamIntoContainer(
    sourceCodecName,
    sourceExtLower,
    effectiveExt,
  );

  const willNeedReencode =
    Boolean(activePreset) ||
    screenActuallyShrinks ||
    !sourceVideoFitsContainer ||
    Boolean(effectiveCodec && sourceCodecName && effectiveCodec !== sourceCodecName.toLowerCase()) ||
    Boolean(effectiveCodec && !sourceCodecName) ||
    (effectiveRateControl === "crf") ||
    (effectiveRateControl === "target" && !(sourceAlreadyFitsTarget && !hasVisualTransform && sourceVideoFitsContainer)) ||
    videoStudioState.bakeMetadata;

  const plannedTargetCodec = resolvePlannedEncodeVideoCodec(
    defaultTo(activePreset?.id, ""),
    effectiveExt,
    effectiveCodec,
    sourceCodecName,
  );

  const isHwFamilyCodecSupported = (family: HwAccelFamily) => {
    const codecs = detectedHwCodecs[family];
    return !codecs || codecs.length === 0 || codecs.includes(plannedTargetCodec);
  };

  const isHwFamilyCrfSupported = (family: HwAccelFamily) =>
    effectiveRateControl !== "crf" || CRF_CAPABLE_HW_FAMILIES.has(family);

  const isHwFamilyAllowed = (family: HwAccelFamily) =>
    willNeedReencode && isHwFamilyCodecSupported(family) && isHwFamilyCrfSupported(family);

  const codecSupportedHwFamilies = detectedHwFamilies.filter(isHwFamilyCodecSupported);
  const allowedHwFamilies = detectedHwFamilies.filter(isHwFamilyAllowed);

  const hwAccelOptions: SelectOption<VideoHwAccelMode>[] = (() => {
    const list: SelectOption<VideoHwAccelMode>[] = [
      { value: "off", label: "CPU 软编" },
    ];
    if (allowedHwFamilies.length > 1) {
      list.push({ value: "auto", label: "自动优选硬编" });
    }
    for (const family of detectedHwFamilies) {
      list.push({
        value: family,
        label: formatHwAccelFamilyLabel(family),
        disabled: !isHwFamilyAllowed(family),
      });
    }
    return list;
  })();

  const effectiveHwAccel: VideoHwAccelMode = (() => {
    if (!willNeedReencode || videoStudioState.hwaccel === "off") return "off";
    if (videoStudioState.hwaccel === "auto") {
      return allowedHwFamilies.length > 1
        ? "auto"
        : (defaultTo(allowedHwFamilies[0], "off"));
    }
    return allowedHwFamilies.includes(videoStudioState.hwaccel)
      ? videoStudioState.hwaccel
      : "off";
  })();

  // 若源视频已在目标体积上限内、但同时修改了画面尺寸/编码/烘焙：走自适应画质重编（源码率封顶），让缩小分辨率真实减体积且绝不反向压大
  const useCompressCommand = activePreset
    ? presetHasCap
    : effectiveRateControl === "target" && !(sourceAlreadyFitsTarget && hasVisualTransform);

  const hasInvalidVideo =
    !videoStudioState.inspecting &&
    (Boolean(videoStudioState.inspectError) || Boolean(info && !info.video));

  const canStart =
    Boolean(videoStudioState.sourcePath) &&
    !videoStudioState.inspecting &&
    !hasInvalidVideo &&
    Boolean(info?.video) &&
    !submitting &&
    !customMissing &&
    !crfInvalid &&
    !belowMinimumTarget &&
    (Boolean(activePreset) || effectiveRateControl !== "target" || !customTargetError);

  const sizeConflictAdvice = (() => {
    if (activePreset || effectiveRateControl !== "target" || !estimatedTarget) {
      return null;
    }
    if (belowMinimumTarget) {
      return `低于安全下限 ≈ ${humanSize(minimumTargetBytes)}（原体积 10% + 音轨），请调高目标或改用 CRF。`;
    }
    if (sourceAlreadyFitsTarget) {
      return null;
    }
    const duration = defaultTo(info?.durationSeconds, 0);
    const outW = scaledBox?.width || srcDisplayWidth;
    const outH = scaledBox?.height || srcDisplayHeight;
    const fps = info?.video?.fps && info.video.fps > 0 ? info.video.fps : 30;
    if (duration > 1 && outW >= 1280 && outH >= 720) {
      const totalBps = (estimatedTarget * 8) / duration;
      const estVideoBps = Math.max(32_000, totalBps - 128_000);
      const bpp = estVideoBps / (outW * outH * fps);
      if (bpp < 0.035 && !videoStudioState.screen) {
        return `${outW}×${outH} 压至 ${humanSize(estimatedTarget)} 码率仅 ≈ ${Math.round(estVideoBps / 1000)} kbps，建议调低画面尺寸。`;
      }
    }
    return null;
  })();

  const screenHint = (() => {
    if (activePreset) return "由预设自动控制";
    if (!videoStudioState.screen) {
      return srcDisplayWidth > 0 && srcDisplayHeight > 0
        ? `保持 ${srcDisplayWidth}×${srcDisplayHeight}`
        : "保持原尺寸";
    }
    if (scaledBox) return `缩至 ${scaledBox.width}×${scaledBox.height}`;
    if (srcDisplayWidth > 0 && srcDisplayHeight > 0) return `源已 ≤ ${videoStudioState.screen}`;
    return "等比缩小不放大";
  })();

  const codecHint = (() => {
    if (effectiveCodec) return `重编码为 ${effectiveCodec.toUpperCase()}`;
    return willNeedReencode ? "自动匹配目标编码" : "兼容流无损直拷";
  })();

  const rateControlHint = (() => {
    if (activePreset) {
      return presetHasCap ? `上限 ${humanSize(activePreset.maxSizeBytes)}` : "由预设自动控制";
    }
    if (effectiveRateControl === "auto") {
      if (screenActuallyShrinks) return "随新尺寸自适应体积";
      return willNeedReencode ? "视觉无损自适应码率" : "不重编 · 原大小直拷";
    }
    if (effectiveRateControl === "crf") {
      if (crfInvalid) return "需填 0–51 整数";
      const crfNum = Number(videoStudioState.crf.trim());
      if (crfNum <= 19) return `CRF ${crfNum} · 接近无损`;
      if (crfNum <= 24) return `CRF ${crfNum} · 高清均衡`;
      if (crfNum <= 28) return `CRF ${crfNum} · 节省体积`;
      return `CRF ${crfNum} · 高倍压缩`;
    }
    if (customMissing) return "请填写目标大小";
    if (belowMinimumTarget) return `最低需 ≈ ${humanSize(minimumTargetBytes)}`;
    if (sourceAlreadyFitsTarget) {
      return hasVisualTransform ? "不超上限 · 随画面缩小" : "源已达标 · 无损直拷";
    }
    if (estimatedTarget) return `压至 ≈ ${humanSize(estimatedTarget)}`;
    return "按目标大小控码率";
  })();

  const hwAccelHint = (() => {
    if (!willNeedReencode) return "无损直拷不重编码";
    if (!hwProbed) return "正在检测编码器…";
    if (detectedHwFamilies.length === 0) return "使用 CPU 软件编码";
    if (codecSupportedHwFamilies.length === 0) {
      return `${plannedTargetCodec.toUpperCase()} 仅支持软编`;
    }
    if (allowedHwFamilies.length === 0 && effectiveRateControl === "crf") {
      return "CRF 模式仅限软编";
    }
    return describeHwAccelModeHint(effectiveHwAccel);
  })();

  const handleStart = async () => {
    if (!canStart) {
      return;
    }
    setSubmitting(true);
    try {
      const suffix = activePreset
        ? `-${activePreset.id}.mp4`
        : useCompressCommand || effectiveRateControl === "crf" || screenActuallyShrinks
          ? `-compressed${effectiveExt}`
          : videoStudioState.bakeMetadata
            ? `-baked${effectiveExt}`
            : effectiveExt;
      const outputPath = await computeSuffixedOutput(
        videoStudioState.sourcePath,
        suffix,
        videoStudioState.outDirOverride,
      );
      if (!outputPath) {
        pushToast("error", "无法推导输出路径");
        return;
      }

      const args: string[] = useCompressCommand
        ? ["media", "compress", videoStudioState.sourcePath, "--output", outputPath]
        : ["media", "convert", videoStudioState.sourcePath, outputPath];

      if (activePreset) {
        args.push("--preset", activePreset.id);
      } else {
        if (useCompressCommand && targetArg) {
          args.push("--target-size", targetArg);
        }
        if (videoStudioState.screen) {
          args.push("--screen", videoStudioState.screen);
        }
      }
      if (effectiveCodec) {
        args.push("--codec", effectiveCodec);
      }
      if (!activePreset && effectiveRateControl === "crf" && videoStudioState.crf.trim()) {
        args.push("--crf", videoStudioState.crf.trim());
      }
      if (useCompressCommand && videoStudioState.twoPass && effectiveHwAccel === "off") {
        args.push("--two-pass");
      }
      if (effectiveHwAccel !== "off") {
        args.push("--hwaccel", effectiveHwAccel);
      }
      if (videoStudioState.bakeMetadata) {
        args.push("--bake");
      }

      const folder = await resolveParentDir(outputPath);
      const isCompressingVerb =
        useCompressCommand || effectiveRateControl === "crf" || screenActuallyShrinks;
      await launchTask({
        title: displayLeafName(videoStudioState.sourcePath),
        verb: isCompressingVerb ? "压缩" : "转换",
        summarizeKind: isCompressingVerb ? "video-compress" : "video-convert",
        args,
        workingDir: folder,
        folder,
        product: outputPath,
      });
    } finally {
      setSubmitting(false);
    }
  };

  const baseCta = videoStudioState.inspecting
    ? "正在识别视频…"
    : hasInvalidVideo
      ? "文件无法识别"
      : customMissing
        ? "请填写目标体积"
        : crfInvalid
          ? "请填写有效 CRF (0–51)"
          : belowMinimumTarget
            ? "目标体积低于安全下限"
            : activePreset
              ? `按「${activePreset.label}」导出`
              : effectiveRateControl !== "auto" || screenActuallyShrinks
                ? "压缩并导出视频"
                : `转换为 ${effectiveExt.slice(1).toUpperCase()}`;
  const ctaLabel =
    !videoStudioState.inspecting &&
    !hasInvalidVideo &&
    !customMissing &&
    !crfInvalid &&
    !belowMinimumTarget &&
    videoStudioState.bakeMetadata
      ? `${baseCta}（含烘焙）`
      : baseCta;

  return (
    <PageContainer size="lg">
      {/* 顶栏 */}
      <div className="flex flex-wrap items-center justify-between gap-2 pt-1 pb-1">
        <div className="flex min-w-0 items-baseline gap-2">
          <span className="text-[13px] font-medium text-[var(--foreground)]">当前视频</span>
          <span className="text-[12px] text-[var(--muted-foreground)]">拖入文件可替换</span>
        </div>
        <FilePickActions size="sm" fileLabel="更换视频…" onPickFiles={handleBrowse} />
      </div>

      {/* 实时视频体检卡 */}
      <div className="mt-3 overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_1px_2px_rgba(15,23,42,0.03)]">
        <div className="group relative flex items-center gap-2.5 px-3.5 py-2.5 transition-colors duration-100 hover:bg-[var(--surface-hover)]/60">
          <ArtIcon kind="file" className="h-[18px] w-[18px]" />
          <div className="min-w-0 flex-1">
            <div className="truncate text-[13.5px] font-semibold text-[var(--foreground)]">
              {displayLeafName(videoStudioState.sourcePath)}
            </div>
            <div className="mt-0.5 select-text break-all font-mono text-[11.5px] text-[var(--muted-foreground)]">
              {videoStudioState.sourcePath}
            </div>
          </div>
          <div className="relative flex h-6 min-w-[68px] shrink-0 items-center justify-end">
            <span className="font-mono text-[12px] tabular-nums text-[var(--muted-foreground)] transition-opacity duration-120 group-hover:opacity-0">
              {sourceBytes > 0 ? humanSize(sourceBytes) : "—"}
            </span>
            <button
              type="button"
              onClick={handleClear}
              aria-label="清除视频"
              title="清除"
              className="absolute right-0 flex h-6 w-6 translate-x-1 cursor-pointer items-center justify-center rounded-md opacity-0 transition-all duration-120 group-hover:translate-x-0 group-hover:opacity-100 hover:scale-125 active:translate-y-[1px]"
            >
              <ArtIcon kind="remove-badge" className="h-[15px] w-[15px]" />
            </button>
          </div>
        </div>

        {/* 体检指标条 + 统一「烘焙选项」下拉 */}
        <VideoInfoInspectSection
          sourcePath={videoStudioState.sourcePath}
          inspecting={videoStudioState.inspecting}
          info={info}
          inspectError={videoStudioState.inspectError}
          bakeChecked={videoStudioState.bakeMetadata}
          onChangeBake={(bakeMetadata) =>
            setVideoStudioState((prev) => ({ ...prev, bakeMetadata }))
          }
        />

        {/* 引擎确定性压缩建议（带一键采纳） */}
        {info && info.suggestions.filter((item) => item.kind !== "bakeable").length > 0 && (
          <div className="space-y-1.5 border-t border-[var(--border)]/80 bg-[color-mix(in_srgb,var(--primary)_4%,var(--surface))] px-3.5 py-2.5">
            <div className="flex items-center gap-1.5 text-[11.5px] font-medium text-[var(--primary)]">
              <Sparkles className="h-3.5 w-3.5" />
              引擎优化建议
            </div>
            {info.suggestions
              .filter((item) => item.kind !== "bakeable")
              .map((advice, idx) => {
                const action = parseAdviceAction(advice);
                return (
                  <div
                    key={`${idx}-${advice.kind}`}
                    className="flex flex-wrap items-center justify-between gap-2 text-[12px] text-[var(--foreground)]/85"
                  >
                    <span className="min-w-0 flex-1 leading-snug">{advice.note}</span>
                    {action && (
                      <button
                        type="button"
                        onClick={() =>
                          setVideoStudioState((prev) => {
                            const nextCodec = defaultTo(action.codec, prev.codec);
                            const nextPresetId = action.screen ? "" : prev.presetId;
                            const currentFormat: VideoFormatExt = nextPresetId ? ".mp4" : prev.format;
                            const nextFormat: VideoFormatExt = isVideoCodecCompatible(
                              currentFormat,
                              nextCodec,
                            )
                              ? prev.format
                              : ".mp4";
                            return {
                              ...prev,
                              presetId: nextPresetId,
                              format: nextFormat,
                              screen: defaultTo(action.screen, prev.screen),
                              codec: nextCodec,
                            };
                          })
                        }
                        className="inline-flex h-6 shrink-0 cursor-pointer items-center gap-1 rounded-md border border-[var(--primary)]/40 bg-[var(--surface)] px-2 text-[11.5px] font-medium text-[var(--primary)] transition-colors hover:border-[var(--primary)] hover:bg-[color-mix(in_srgb,var(--primary)_9%,var(--surface))]"
                      >
                        <Wand2 className="h-3 w-3" />
                        {action.label}
                      </button>
                    )}
                  </div>
                );
              })}
          </div>
        )}
      </div>

      {hasInvalidVideo ? (
        <div className="mt-4 flex items-center gap-2.5">
          <Button variant="danger-outline" size="lg" onClick={handleClear}>
            移除文件
          </Button>
          <Button variant="primary" size="lg" onClick={() => void handleBrowse()}>
            更换视频…
          </Button>
        </div>
      ) : (
        <>
          {/* 场景预设网格：一键适配社交/通信/设备规格，点「切回自定义」或复点取消 */}
      <div className="mt-4">
        <div className="flex items-center justify-between pb-2">
          <span className="text-[13px] font-medium text-[var(--foreground)]">场景预设</span>
          {activePreset && (
            <button
              type="button"
              onClick={() => setVideoStudioState((prev) => ({ ...prev, presetId: "" }))}
              className="cursor-pointer text-[12px] text-[var(--primary)] hover:underline"
            >
              切回自定义参数
            </button>
          )}
        </div>
        <div className="grid grid-cols-2 gap-1.5 sm:grid-cols-4">
          {VIDEO_SCENE_PRESETS.map((preset) => {
            const selected = videoStudioState.presetId === preset.id;
            return (
              <button
                key={preset.id}
                type="button"
                onClick={() =>
                  setVideoStudioState((prev) => {
                    const nextPresetId = selected ? "" : preset.id;
                    const nextFormat: VideoFormatExt = nextPresetId ? ".mp4" : prev.format;
                    return {
                      ...prev,
                      presetId: nextPresetId,
                      format: nextFormat,
                      codec: isVideoCodecCompatible(nextFormat, prev.codec) ? prev.codec : "",
                    };
                  })
                }
                className={cn(
                  "flex cursor-pointer flex-col items-start rounded-lg border px-2.5 py-2 text-left transition-all duration-120",
                  selected
                    ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] shadow-[0_0_0_1px_color-mix(in_srgb,var(--primary)_25%,transparent)]"
                    : "border-[var(--border)] bg-[var(--surface)] hover:border-[var(--border-strong)] hover:bg-[var(--surface-hover)]/70",
                )}
              >
                <span
                  className={cn(
                    "text-[12.5px] font-medium",
                    selected ? "text-[var(--primary)]" : "text-[var(--foreground)]",
                  )}
                >
                  {preset.label}
                </span>
                <span className="mt-0.5 font-mono text-[11px] text-[var(--muted-foreground)]">
                  {preset.badge}
                </span>
              </button>
            );
          })}
        </div>
        {activePreset && (
          <p className="mt-1.5 text-[12px] text-[var(--muted-foreground)]">{activePreset.note}</p>
        )}
      </div>

      {/* 封装、画面尺寸与编码参数区（不折叠，全平铺贯穿式卡片） */}
      <SurfaceCard className="mt-4 overflow-hidden divide-y divide-[var(--border)]">
        <FieldRow
          label="输出格式"
          hint={
            activePreset
              ? "预设固定为 MP4"
              : sourceExtLower === effectiveExt
                ? `保持 ${effectiveExt.slice(1).toUpperCase()} 封装`
                : `封装为 ${effectiveExt.slice(1).toUpperCase()}`
          }
        >
          <Select<VideoFormatExt>
            ariaLabel="输出视频格式"
            disabled={Boolean(activePreset)}
            value={effectiveExt}
            minMenuWidth={196}
            className="w-full max-w-[216px]"
            options={VIDEO_FORMAT_OPTIONS.map((item) => ({
              ...item,
              disabled: Boolean(activePreset) && item.value !== ".mp4",
            }))}
            onChange={(format) =>
              setVideoStudioState((prev) => ({
                ...prev,
                format,
                codec: isVideoCodecCompatible(format, prev.codec) ? prev.codec : "",
              }))
            }
          />
        </FieldRow>

        <FieldRow label="画面尺寸" hint={screenHint}>
          <Select<VideoScreenPreset>
            disabled={Boolean(activePreset)}
            value={activePreset ? "" : videoStudioState.screen}
            options={VIDEO_SCREEN_OPTIONS}
            ariaLabel="画面尺寸"
            minMenuWidth={196}
            className="w-full max-w-[216px]"
            onChange={(screen) => setVideoStudioState((prev) => ({ ...prev, screen }))}
          />
        </FieldRow>

        <FieldRow label="视频编码" hint={codecHint}>
          <SegmentedControl<VideoCodecOption>
            ariaLabel="视频编码"
            value={effectiveCodec}
            options={VIDEO_CODEC_OPTIONS.map((item) => ({
              ...item,
              disabled: !isVideoCodecCompatible(effectiveExt, item.value),
            }))}
            onChange={(codec) => setVideoStudioState((prev) => ({ ...prev, codec }))}
          />
        </FieldRow>

        <FieldRow label="编码与体积" hint={rateControlHint}>
          <div className="space-y-2.5">
            <SegmentedControl<VideoRateControlMode>
              ariaLabel="编码与体积控制方式"
              value={effectiveRateControl}
              options={VIDEO_RATE_CONTROL_OPTIONS.map((item) => ({
                ...item,
                disabled: Boolean(activePreset),
              }))}
              onChange={(rateControl) =>
                setVideoStudioState((prev) => ({
                  ...prev,
                  rateControl,
                  crf: rateControl === "crf" && !prev.crf.trim() ? "23" : prev.crf,
                }))
              }
            />

            {!activePreset && effectiveRateControl === "crf" && (
              <div className="space-y-1.5">
                <div className="flex flex-wrap items-center gap-2">
                  <input
                    type="text"
                    inputMode="numeric"
                    value={videoStudioState.crf}
                    onChange={(event) =>
                      setVideoStudioState((prev) => ({ ...prev, crf: event.target.value }))
                    }
                    placeholder="0–51（默认 23）"
                    aria-label="恒定画质 CRF"
                    className="h-8.5 w-[136px] rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 font-mono text-[12.5px] text-[var(--foreground)] placeholder:font-sans placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none"
                  />
                  <div className="flex flex-wrap items-center gap-1.5">
                    {[
                      { value: "18", label: "18 极清" },
                      { value: "23", label: "23 推荐" },
                      { value: "27", label: "27 均衡" },
                      { value: "31", label: "31 小体积" },
                    ].map((presetChip) => {
                      const active = videoStudioState.crf.trim() === presetChip.value;
                      return (
                        <button
                          key={presetChip.value}
                          type="button"
                          onClick={() =>
                            setVideoStudioState((prev) => ({ ...prev, crf: presetChip.value }))
                          }
                          className={cn(
                            "h-7 cursor-pointer rounded-md border px-2 text-[11.5px] transition-colors",
                            active
                              ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_11%,var(--surface))] font-medium text-[var(--primary)]"
                              : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:text-[var(--foreground)]",
                          )}
                        >
                          {presetChip.label}
                        </button>
                      );
                    })}
                  </div>
                </div>
                {crfError && <p className="text-[11.5px] text-[var(--danger)]">{crfError}</p>}
              </div>
            )}

            {!activePreset && effectiveRateControl === "target" && (
              <div className="space-y-2">
                <div className="flex flex-wrap items-center gap-2">
                  <SegmentedControl<VideoTargetMode>
                    ariaLabel="目标体积档位"
                    value={videoStudioState.targetMode}
                    options={VIDEO_TARGET_MODE_OPTIONS}
                    onChange={(targetMode) =>
                      setVideoStudioState((prev) => ({ ...prev, targetMode }))
                    }
                  />
                  {videoStudioState.targetMode === "custom" && (
                    <input
                      type="text"
                      value={videoStudioState.customTarget}
                      onChange={(event) =>
                        setVideoStudioState((prev) => ({
                          ...prev,
                          customTarget: event.target.value,
                        }))
                      }
                      placeholder="如 60MB / 40%"
                      aria-label="自定义目标体积"
                      className="h-8.5 w-[144px] rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 font-mono text-[12.5px] text-[var(--foreground)] placeholder:font-sans placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none"
                    />
                  )}
                </div>

                <div className="flex flex-wrap items-center gap-2.5 pt-0.5">
                  <Switch
                    size="sm"
                    disabled={effectiveHwAccel !== "off"}
                    checked={effectiveHwAccel === "off" && videoStudioState.twoPass}
                    onCheckedChange={(checked) =>
                      setVideoStudioState((prev) => ({ ...prev, twoPass: checked }))
                    }
                    label="双遍编码 (2-Pass)"
                  />
                  <span className="text-[11.5px] text-[var(--muted-foreground)]">
                    {effectiveHwAccel !== "off" ? "硬编仅单遍" : "控体积更准"}
                  </span>
                </div>

                {customTargetError && (
                  <p className="text-[12px] text-[var(--danger)]">{customTargetError}</p>
                )}

                {sizeConflictAdvice && (
                  <div className="flex items-start gap-2 rounded-lg border border-[color-mix(in_srgb,var(--warning)_40%,var(--border))] bg-[color-mix(in_srgb,var(--warning)_8%,var(--surface))] px-3 py-1.5 text-[11.5px] leading-relaxed text-[var(--warning)]">
                    <TriangleAlert className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                    <span>{sizeConflictAdvice}</span>
                  </div>
                )}
              </div>
            )}
          </div>
        </FieldRow>

        <FieldRow label="硬件加速" hint={hwAccelHint}>
          {detectedHwFamilies.length === 0 ? (
            <div className="inline-flex h-8 items-center rounded-lg border border-[var(--border)] bg-[var(--surface-hover)]/45 px-3 text-[12.5px] text-[var(--muted-foreground)]">
              CPU 软编
            </div>
          ) : detectedHwFamilies.length === 1 ? (
            <SegmentedControl<VideoHwAccelMode>
              ariaLabel="硬件加速"
              value={effectiveHwAccel}
              options={[
                { value: "off", label: "CPU 软编", disabled: !willNeedReencode },
                {
                  value: detectedHwFamilies[0],
                  label: formatHwAccelFamilyLabel(detectedHwFamilies[0]),
                  disabled: !isHwFamilyAllowed(detectedHwFamilies[0]),
                },
              ]}
              onChange={(hwaccel) => setVideoStudioState((prev) => ({ ...prev, hwaccel }))}
            />
          ) : (
            <Select<VideoHwAccelMode>
              ariaLabel="硬件加速"
              disabled={!willNeedReencode}
              value={effectiveHwAccel}
              minMenuWidth={220}
              className="w-full max-w-[244px]"
              options={hwAccelOptions}
              onChange={(hwaccel) => setVideoStudioState((prev) => ({ ...prev, hwaccel }))}
            />
          )}
        </FieldRow>

        <FieldRow
          label="输出位置"
          hint={videoStudioState.outDirOverride ? "保存到指定目录" : "保存到源文件旁"}
        >
          <OutputDirField
            value={videoStudioState.outDirOverride}
            onChange={(outDirOverride) =>
              setVideoStudioState((prev) => ({ ...prev, outDirOverride }))
            }
            onPickDir={handlePickOutDir}
            defaultDir={defaultParentDir}
          />
        </FieldRow>
      </SurfaceCard>

      {/* 主行动行 */}
      <div className="mt-6 flex items-center gap-2.5">
        <Button variant="danger-outline" size="lg" onClick={handleClear}>
          取消
        </Button>
        <Button variant="primary" size="lg" disabled={!canStart} onClick={() => void handleStart()}>
          {ctaLabel}
        </Button>
      </div>
        </>
      )}
    </PageContainer>
  );
}

/** 独立视频工具页共用壳：各自独立的视频槽位 + 实时体检卡 + 导出烘焙开关 + 输出目录管理 */
function StandaloneVideoToolPage({
  toolKey,
  emptyTitle,
  emptyDescription,
  renderPanel,
}: {
  toolKey: VideoToolKey;
  emptyTitle: string;
  emptyDescription: string;
  renderPanel: (props: {
    sourcePath: string;
    extraPaths: string[];
    onChangeExtraPaths: (next: string[]) => void;
    info: MediaInfoReport | null;
    bakeMetadata: boolean;
    onChangeBakeMetadata: (next: boolean) => void;
    outDirOverride: string;
    defaultParentDir: string;
    onChangeOutDir: (dir: string) => void;
    onPickOutDir: () => void;
  }) => React.ReactNode;
}) {
  const { videoToolSlots, setVideoToolSlots, selectSingleFileForPage } = useApp();
  const slot = videoToolSlots[toolKey];
  const defaultParentDir = useDefaultParentDir(slot.sourcePath);

  const handleBrowse = async () => {
    const picked = await pickFiles({
      title: toolKey === "video-merge" ? "选择视频文件（支持多选）" : "选择视频文件",
      multiple: toolKey === "video-merge",
      directory: false,
      filters: VIDEO_DIALOG_FILTERS,
    });
    if (picked.length > 0) {
      await selectSingleFileForPage(toolKey, picked);
    }
  };

  const handlePickOutDir = async () => {
    const picked = await pickFiles({ title: "选择输出位置", multiple: false, directory: true });
    if (picked.length > 0) {
      setVideoToolSlots((prev) => ({
        ...prev,
        [toolKey]: { ...prev[toolKey], outDirOverride: picked[0] },
      }));
    }
  };

  const handleClear = () => {
    setVideoToolSlots((prev) => ({
      ...prev,
      [toolKey]: {
        sourcePath: "",
        sourceSize: null,
        extraPaths: [],
        inspecting: false,
        info: null,
        inspectError: "",
        bakeMetadata: false,
        outDirOverride: "",
      },
    }));
  };

  if (!slot.sourcePath) {
    return (
      <EmptyDropHero
        title={emptyTitle}
        description={emptyDescription}
        fileLabel="选择视频…"
        onPickFiles={handleBrowse}
      />
    );
  }

  const info = slot.info;
  const sourceBytes = info?.sizeBytes || slot.sourceSize || 0;

  return (
    <PageContainer size="lg">
      <div className="flex flex-wrap items-center justify-between gap-2 pt-1 pb-1">
        <div className="flex min-w-0 items-baseline gap-2">
          <span className="text-[13px] font-medium text-[var(--foreground)]">当前视频</span>
          <span className="text-[12px] text-[var(--muted-foreground)]">拖入文件可替换</span>
        </div>
        <FilePickActions size="sm" fileLabel="更换视频…" onPickFiles={handleBrowse} />
      </div>

      <div className="mt-3 overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_1px_2px_rgba(15,23,42,0.03)]">
        <div className="group relative flex items-center gap-2.5 px-3.5 py-2.5 transition-colors duration-100 hover:bg-[var(--surface-hover)]/60">
          <ArtIcon kind="file" className="h-[18px] w-[18px]" />
          <div className="min-w-0 flex-1">
            <div className="truncate text-[13.5px] font-semibold text-[var(--foreground)]">
              {displayLeafName(slot.sourcePath)}
            </div>
            <div className="mt-0.5 select-text break-all font-mono text-[11.5px] text-[var(--muted-foreground)]">
              {slot.sourcePath}
            </div>
          </div>
          <div className="relative flex h-6 min-w-[68px] shrink-0 items-center justify-end">
            <span className="font-mono text-[12px] tabular-nums text-[var(--muted-foreground)] transition-opacity duration-120 group-hover:opacity-0">
              {sourceBytes > 0 ? humanSize(sourceBytes) : "—"}
            </span>
            <button
              type="button"
              onClick={handleClear}
              aria-label="清除视频"
              title="清除"
              className="absolute right-0 flex h-6 w-6 translate-x-1 cursor-pointer items-center justify-center rounded-md opacity-0 transition-all duration-120 group-hover:translate-x-0 group-hover:opacity-100 hover:scale-125 active:translate-y-[1px]"
            >
              <ArtIcon kind="remove-badge" className="h-[15px] w-[15px]" />
            </button>
          </div>
        </div>

        <VideoInfoInspectSection
          sourcePath={slot.sourcePath}
          inspecting={slot.inspecting}
          info={info}
          inspectError={slot.inspectError}
          hideBakeBar={
            toolKey === "video-rotate" ||
            toolKey === "video-gif" ||
            toolKey === "video-metadata" ||
            toolKey === "video-cover"
          }
          bakeChecked={slot.bakeMetadata}
          onChangeBake={(bakeMetadata) =>
            setVideoToolSlots((prev) => ({
              ...prev,
              [toolKey]: {
                ...prev[toolKey],
                bakeMetadata,
              },
            }))
          }
        />
      </div>

      {!slot.inspecting && (Boolean(slot.inspectError) || Boolean(info && !info.video)) ? (
        <div className="mt-4 flex items-center gap-2.5">
          <Button variant="danger-outline" size="lg" onClick={handleClear}>
            移除文件
          </Button>
          <Button variant="primary" size="lg" onClick={() => void handleBrowse()}>
            更换视频…
          </Button>
        </div>
      ) : (
        renderPanel({
          sourcePath: slot.sourcePath,
          extraPaths: slot.extraPaths,
          onChangeExtraPaths: (extraPaths) =>
            setVideoToolSlots((prev) => ({
              ...prev,
              [toolKey]: { ...prev[toolKey], extraPaths },
            })),
          info,
          bakeMetadata: slot.bakeMetadata,
          onChangeBakeMetadata: (bakeMetadata) =>
            setVideoToolSlots((prev) => ({
              ...prev,
              [toolKey]: { ...prev[toolKey], bakeMetadata },
            })),
          outDirOverride: slot.outDirOverride,
          defaultParentDir,
          onChangeOutDir: (outDirOverride) =>
            setVideoToolSlots((prev) => ({
              ...prev,
              [toolKey]: { ...prev[toolKey], outDirOverride },
            })),
          onPickOutDir: handlePickOutDir,
        })
      )}
    </PageContainer>
  );
}

/** 2. 视频剪辑页（区间无损快剪 / 逐帧精准裁剪） */
export function VideoClipPage() {
  return (
    <StandaloneVideoToolPage
      toolKey="video-clip"
      emptyTitle="拖入视频截取片段"
      emptyDescription="支持双端拖动时间轴无损快剪或逐帧精准裁剪"
      renderPanel={(props) => <VideoClipPanel {...props} />}
    />
  );
}

/** 3. 视频分割页（按段数 / 时长 / 单段体积批量切分） */
export function VideoSplitPage() {
  return (
    <StandaloneVideoToolPage
      toolKey="video-split"
      emptyTitle="拖入视频批量分割"
      emptyDescription="按段数、时长或目标体积均匀切分视频"
      renderPanel={(props) => <VideoSplitPanel {...props} />}
    />
  );
}

/** 4. 视频变速页（0.25× – 4.0× 保音调倍速） */
export function VideoSpeedPage() {
  return (
    <StandaloneVideoToolPage
      toolKey="video-speed"
      emptyTitle="拖入视频调整播放倍速"
      emptyDescription="0.25× – 4.0× 音画同步变速，自动保持原音调"
      renderPanel={(props) => <VideoSpeedPanel {...props} />}
    />
  );
}

/** 5. 视频拼接页（多段视频拖拽排序 + 自定义基准画幅首尾拼接） */
export function VideoMergePage() {
  return <VideoMergeStudio />;
}

/** 6. 视频配乐消音页（静音 / 换音轨 / 混入背景音乐） */
export function VideoMuxPage() {
  return (
    <StandaloneVideoToolPage
      toolKey="video-mux"
      emptyTitle="拖入视频消音或添加配乐"
      emptyDescription="画面无损直拷，支持消音、换音轨或混入配乐"
      renderPanel={(props) => <VideoMuxPanel {...props} />}
    />
  );
}

/** 7. 视频拆流页（无损分离视频轨 / 音轨 / 字幕轨） */
export function VideoDemuxPage() {
  return (
    <StandaloneVideoToolPage
      toolKey="video-demux"
      emptyTitle="拖入视频无损拆流"
      emptyDescription="零重编码分离画面轨、音轨与内嵌字幕"
      renderPanel={(props) => <VideoDemuxPanel {...props} />}
    />
  );
}

/** 8. 视频旋转翻转页（旋转 / 镜像 / 烘焙方向） */
export function VideoRotatePage() {
  return (
    <StandaloneVideoToolPage
      toolKey="video-rotate"
      emptyTitle="拖入视频旋转或翻转画面"
      emptyDescription="支持 90°/180° 无损快转、镜像翻转与像素烘焙"
      renderPanel={(props) => <VideoRotatePanel {...props} />}
    />
  );
}

/** 9. 视频裁切页（画面区域裁切） */
export function VideoCropPage() {
  return (
    <StandaloneVideoToolPage
      toolKey="video-crop"
      emptyTitle="拖入视频裁切画面区域"
      emptyDescription="按像素坐标与宽高裁剪画面"
      renderPanel={(props) => <VideoCropPanel {...props} />}
    />
  );
}

/** 10. 视频去水印页（多区域定时去水印 / 马赛克模糊） */
export function VideoDelogoPage() {
  return (
    <StandaloneVideoToolPage
      toolKey="video-delogo"
      emptyTitle="拖入视频去除水印或打马赛克"
      emptyDescription="支持多区域与指定时段遮盖台标或模糊"
      renderPanel={(props) => <VideoDelogoPanel {...props} />}
    />
  );
}

/** 11. 视频加水印页（文字 / 图片定时水印） */
export function VideoWatermarkPage() {
  return (
    <StandaloneVideoToolPage
      toolKey="video-watermark"
      emptyTitle="拖入视频添加文字或图片水印"
      emptyDescription="支持文字与透明图标水印，可调位置、透明度与时段"
      renderPanel={(props) => <VideoWatermarkPanel {...props} />}
    />
  );
}

/** 12. 视频字幕页（软封装 / 硬烧录 / 提取内嵌字幕） */
export function VideoSubtitlePage() {
  return (
    <StandaloneVideoToolPage
      toolKey="video-subtitle"
      emptyTitle="拖入视频封装、烧录或提取字幕"
      emptyDescription="支持 SRT / ASS / VTT 字幕"
      renderPanel={(props) => <VideoSubtitlePanel {...props} />}
    />
  );
}

/** 13. 视频滤镜调色页（防抖 / 降噪 / 画幅补边 / 调色倒放） */
export function VideoFilterPage() {
  return (
    <StandaloneVideoToolPage
      toolKey="video-filter"
      emptyTitle="拖入视频防抖、调色或补黑边"
      emptyDescription="支持防抖、降噪、画幅比例补边、调色与倒放"
      renderPanel={(props) => <VideoFilterPanel {...props} />}
    />
  );
}

/** 14. 视频元数据页（无损读写 / 清除容器标签） */
export function VideoMetadataPage() {
  return (
    <StandaloneVideoToolPage
      toolKey="video-metadata"
      emptyTitle="拖入视频编辑或清除元数据"
      emptyDescription="无损修改容器标签或一键清除隐私信息"
      renderPanel={(props) => <VideoMetadataPanel {...props} />}
    />
  );
}

/** 15. 视频转 GIF 页（剪映风格全视口独立 NLE 多轨工作台，脱离常规表单容器） */
export function VideoGifPage() {
  const { videoToolSlots, setVideoToolSlots, selectSingleFileForPage } = useApp();
  const slot = videoToolSlots["video-gif"];
  const defaultParentDir = useDefaultParentDir(slot.sourcePath);

  const handleBrowse = async () => {
    const picked = await pickFiles({
      title: "选择视频文件",
      multiple: false,
      directory: false,
      filters: VIDEO_DIALOG_FILTERS,
    });
    if (picked.length > 0) {
      await selectSingleFileForPage("video-gif", picked);
    }
  };

  const handlePickOutDir = async () => {
    const picked = await pickFiles({ title: "选择输出位置", multiple: false, directory: true });
    if (picked.length > 0) {
      setVideoToolSlots((prev) => ({
        ...prev,
        "video-gif": { ...prev["video-gif"], outDirOverride: picked[0] },
      }));
    }
  };

  const handleClear = () => {
    setVideoToolSlots((prev) => ({
      ...prev,
      "video-gif": {
        sourcePath: "",
        sourceSize: null,
        extraPaths: [],
        inspecting: false,
        info: null,
        inspectError: "",
        bakeMetadata: false,
        outDirOverride: "",
      },
    }));
  };

  if (!slot.sourcePath) {
    return (
      <div className="h-full overflow-y-auto px-4 pt-4 sm:px-7">
        <EmptyDropHero
          title="拖入视频进入 GIF 创作台"
          description="剪映式多轨工作台：固定画布构图、画面位置/缩放/旋转关键帧、系统字体描边字幕与帧率倍速控制"
          fileLabel="选择视频…"
          onPickFiles={handleBrowse}
        />
      </div>
    );
  }

  const info = slot.info;
  if (!slot.inspecting && (Boolean(slot.inspectError) || Boolean(info && !info.video))) {
    return (
      <div className="flex h-full flex-col items-center justify-center gap-3 px-6 text-center">
        <div className="max-w-md text-[13.5px] font-medium text-[var(--danger)]">
          {slot.inspectError || "所选文件不包含可识别的视频画面轨"}
        </div>
        <div className="flex items-center gap-2.5">
          <Button variant="danger-outline" size="md" onClick={handleClear}>
            移除文件
          </Button>
          <Button variant="primary" size="md" onClick={() => void handleBrowse()}>
            更换视频…
          </Button>
        </div>
      </div>
    );
  }

  return (
    <VideoGifStudio
      sourcePath={slot.sourcePath}
      info={info}
      outDirOverride={slot.outDirOverride}
      defaultParentDir={defaultParentDir}
      onChangeOutDir={(outDirOverride) =>
        setVideoToolSlots((prev) => ({
          ...prev,
          "video-gif": { ...prev["video-gif"], outDirOverride },
        }))
      }
      onPickOutDir={handlePickOutDir}
      onBrowseSource={handleBrowse}
      onClearSource={handleClear}
    />
  );
}

/** 16. 视频截图页 */
export function VideoScreenshotPage() {
  return (
    <StandaloneVideoToolPage
      toolKey="video-screenshot"
      emptyTitle="拖入视频截取高清静帧"
      emptyDescription="按时间码抽取 PNG 或 JPG 高清静帧"
      renderPanel={(props) => <VideoScreenshotPanel {...props} />}
    />
  );
}

/** 17. 视频封面页 */
export function VideoCoverPage() {
  return (
    <StandaloneVideoToolPage
      toolKey="video-cover"
      emptyTitle="拖入视频设置封面"
      emptyDescription="自动拉伸铺满视频画幅，支持同时写入容器元数据封面与硬渲染片头第 1 帧"
      renderPanel={(props) => <VideoCoverPanel {...props} />}
    />
  );
}

/** 18. 视频插静帧页 */
export function VideoInsertFramePage() {
  return (
    <StandaloneVideoToolPage
      toolKey="video-insert-frame"
      emptyTitle="拖入视频插入静帧片头或画面"
      emptyDescription="在片头、片尾或指定时刻插入静态图片"
      renderPanel={(props) => <VideoInsertFramePanel {...props} />}
    />
  );
}

const AUDIO_BITRATE_SELECT_OPTIONS: { value: string; kbps: number; label: string }[] = [
  { value: "320k", kbps: 320, label: "320 kbps · 极高音质" },
  { value: "256k", kbps: 256, label: "256 kbps · 高清音乐" },
  { value: "192k", kbps: 192, label: "192 kbps · 标准音乐" },
  { value: "128k", kbps: 128, label: "128 kbps · 通用均衡" },
  { value: "96k", kbps: 96, label: "96 kbps · 播客 / 人声" },
  { value: "64k", kbps: 64, label: "64 kbps · 语音小体积" },
  { value: "32k", kbps: 32, label: "32 kbps · 极限语音" },
];

const AUDIO_SAMPLE_RATE_SELECT_OPTIONS: SelectOption<string>[] = [
  { value: "", label: "保持原采样率（推荐）" },
  { value: "48000", label: "48000 Hz · 影视标准" },
  { value: "44100", label: "44100 Hz · CD 音乐标准" },
  { value: "32000", label: "32000 Hz · 广播语音" },
  { value: "24000", label: "24000 Hz · 高清语音" },
  { value: "22050", label: "22050 Hz · 标准语音" },
  { value: "16000", label: "16000 Hz · 语音识别 / 通话" },
  { value: "8000", label: "8000 Hz · 电话窄带" },
];

/**
 * 一体化音频转换与码率工作室：
 * 统一以行业标准的「目标码率（kbps）+ 实时预计体积」替代生硬的「压约一半」，单卡片结构化平铺。
 */
export function AudioStudioPage() {
  const {
    audioStudioState,
    setAudioStudioState,
    selectSingleFileForPage,
    launchTask,
    pushToast,
  } = useApp();
  const [submitting, setSubmitting] = useState(false);
  const defaultParentDir = useDefaultParentDir(audioStudioState.sourcePath);

  const info: MediaInfoReport | null = audioStudioState.info;
  const sourceExtLower = extractFileExtension(audioStudioState.sourcePath).toLowerCase();
  const isVideoSource = Boolean(info?.video) || (!info && isVideoFileExtension(sourceExtLower));
  const audioStream = defaultTo(info?.audio, null);
  const videoMissingAudio = Boolean(info?.video && !info.audio);
  const nativeTarget = resolveNativeAudioTarget(defaultTo(audioStream?.codec, ""));

  const isKeepMode = audioStudioState.outputChoice === "keep";
  const resolvedTargetExt: AudioFormatExt =
    audioStudioState.outputChoice === "keep"
      ? isVideoSource
        ? nativeTarget.ext
        : ((defaultTo(AUDIO_FORMAT_OPTIONS.find((item) => item.value === sourceExtLower)?.value, nativeTarget.ext)) as AudioFormatExt)
      : audioStudioState.outputChoice;
  const isLosslessOutput =
    audioStudioState.outputChoice === "keep"
      ? isVideoSource
        ? isLosslessAudioFormat(nativeTarget.ext)
        : isLosslessAudioFormat(resolvedTargetExt)
      : isLosslessAudioFormat(audioStudioState.outputChoice);

  const handleBrowse = async () => {
    const picked = await pickFiles({
      title: "选择音频或视频文件",
      multiple: false,
      directory: false,
      filters: AUDIO_OR_VIDEO_DIALOG_FILTERS,
    });
    if (picked.length > 0) {
      await selectSingleFileForPage("audio", picked);
    }
  };

  const handlePickOutDir = async () => {
    const picked = await pickFiles({ title: "选择输出位置", multiple: false, directory: true });
    if (picked.length > 0) {
      setAudioStudioState((prev) => ({ ...prev, outDirOverride: picked[0] }));
    }
  };

  const handleClear = () => {
    setAudioStudioState((prev) => ({
      ...prev,
      sourcePath: "",
      sourceSize: null,
      inspecting: false,
      info: null,
      inspectError: "",
      outDirOverride: "",
    }));
  };

  if (!audioStudioState.sourcePath) {
    return (
      <EmptyDropHero
        title="拖入音频或视频转换压缩"
        description="拖入视频默认无损提取原音轨；拖入音频支持 MP3 / M4A / FLAC / WAV / AIFF / Opus / OGG 等全格式互转与码率调节"
        fileLabel="选择音频或视频…"
        onPickFiles={handleBrowse}
      />
    );
  }

  const sourceBytes = info?.sizeBytes || audioStudioState.sourceSize || 0;
  const durationSec = defaultTo(info?.durationSeconds, 0);
  const durationLabel = info ? formatMediaDuration(durationSec) : "";
  const selectedBitrate = isLosslessOutput ? "" : audioStudioState.bitrate.trim();
  const selectedSampleRate = audioStudioState.sampleRate.trim();
  const hasAudioReshape = audioStudioState.mono || selectedSampleRate.length > 0;

  const willStreamCopy =
    isVideoSource &&
    !videoMissingAudio &&
    isKeepMode &&
    nativeTarget.streamCopyCapable &&
    selectedBitrate.length === 0 &&
    !hasAudioReshape;
  const audioNoOp =
    !isVideoSource && isKeepMode && selectedBitrate.length === 0 && !hasAudioReshape;

  const nativeExtUpper = nativeTarget.ext.slice(1).toUpperCase();
  const sourceExtUpper = sourceExtLower ? sourceExtLower.slice(1).toUpperCase() : "";
  const targetExtUpper = resolvedTargetExt.slice(1).toUpperCase();

  const outputFormatOptions: SelectOption<AudioOutputChoice>[] = [
    isVideoSource
      ? {
          value: "keep",
          label: "原音轨直出",
          hint: nativeTarget.streamCopyCapable ? `${nativeExtUpper} · 无损` : nativeExtUpper,
        }
      : {
          value: "keep",
          label: sourceExtUpper ? `保持原格式 (${sourceExtUpper})` : "保持原格式",
        },
    ...AUDIO_FORMAT_OPTIONS.map((item) => ({
      value: item.value as AudioOutputChoice,
      label: item.label,
      hint: item.lossless ? "无损" : undefined,
    })),
  ];

  const bitrateSelectOptions: SelectOption<string>[] = [
    ...(isVideoSource || !isKeepMode
      ? [
          {
            value: "",
            label: willStreamCopy ? "保持原码率（无损直拷）" : "自动标准音质（推荐）",
          },
        ]
      : []),
    ...AUDIO_BITRATE_SELECT_OPTIONS.map((opt) => ({
      value: opt.value,
      label: opt.label,
    })),
  ];

  const effectiveBitrateValue =
    !isVideoSource && isKeepMode && !isLosslessOutput && selectedBitrate === ""
      ? "128k"
      : selectedBitrate;

  const activeKbps =
    defaultTo(AUDIO_BITRATE_SELECT_OPTIONS.find((item) => item.value === effectiveBitrateValue)?.kbps, 0);
  const estimatedSizeBytes =
    !isLosslessOutput && durationSec > 0 && activeKbps > 0
      ? Math.round((activeKbps * 1000 * durationSec) / 8)
      : 0;

  const isSilkBridgeSource = sourceExtLower === ".silk";
  const audioBlockingError =
    !audioStudioState.inspecting && !isSilkBridgeSource
      ? audioStudioState.inspectError ||
        (info && !info.audio ? "该文件不包含音轨，无法进行音频处理" : "")
      : "";

  const canStart =
    Boolean(audioStudioState.sourcePath) &&
    !audioStudioState.inspecting &&
    !audioBlockingError &&
    (Boolean(info?.audio) || isSilkBridgeSource) &&
    !submitting &&
    !videoMissingAudio &&
    (!audioNoOp || (!isLosslessOutput && effectiveBitrateValue.length > 0));

  const handleStart = async () => {
    if (!canStart) {
      return;
    }
    setSubmitting(true);
    try {
      const appendShapeFlags = (args: string[]) => {
        if (selectedSampleRate) {
          args.push("--sample-rate", selectedSampleRate);
        }
        if (audioStudioState.mono) {
          args.push("--mono");
        }
      };

      const suffix =
        !isVideoSource && isKeepMode
          ? `-compressed${extractFileExtension(audioStudioState.sourcePath) || resolvedTargetExt}`
          : resolvedTargetExt;
      const outputPath = await computeSuffixedOutput(
        audioStudioState.sourcePath,
        suffix,
        audioStudioState.outDirOverride,
      );
      if (!outputPath) {
        pushToast("error", "无法推导输出路径");
        return;
      }

      const args = ["audio", "convert", audioStudioState.sourcePath, outputPath];
      if (!isLosslessOutput && effectiveBitrateValue) {
        args.push("--bitrate", effectiveBitrateValue);
      }
      appendShapeFlags(args);

      const hasExplicitBitrate = !isLosslessOutput && effectiveBitrateValue.length > 0;
      const verb = isVideoSource
        ? isKeepMode && !hasExplicitBitrate
          ? "提取音轨"
          : "提取并转换"
        : isKeepMode
          ? "压缩音频"
          : hasExplicitBitrate
            ? "转换并调码率"
            : "音频转换";
      const summarizeKind: "audio-convert" | "audio-compress" =
        isKeepMode && !isVideoSource ? "audio-compress" : "audio-convert";

      const folder = await resolveParentDir(outputPath);
      await launchTask({
        title: displayLeafName(audioStudioState.sourcePath),
        verb,
        summarizeKind,
        args,
        workingDir: folder,
        folder,
        product: outputPath,
      });
    } finally {
      setSubmitting(false);
    }
  };

  const ctaLabel = (() => {
    if (audioStudioState.inspecting) {
      return "正在识别音轨…";
    }
    if (audioBlockingError) {
      return "文件无法识别";
    }
    if (videoMissingAudio) {
      return "视频不含音轨";
    }
    if (isLosslessOutput && !isVideoSource && isKeepMode && !hasAudioReshape) {
      return "请调整声道/采样率或更换输出格式";
    }
    if (isVideoSource) {
      if (willStreamCopy) {
        return `无损提取音轨 (.${targetExtUpper})`;
      }
      return `提取音轨为 ${targetExtUpper}`;
    }
    if (isKeepMode) {
      return effectiveBitrateValue
        ? `按 ${effectiveBitrateValue} 导出 ${targetExtUpper}`
        : `重新导出 ${targetExtUpper}`;
    }
    return effectiveBitrateValue
      ? `转换为 ${targetExtUpper}（${effectiveBitrateValue}）`
      : `转换为 ${targetExtUpper}`;
  })();

  return (
    <PageContainer size="lg">
      {/* 顶栏 */}
      <div className="flex flex-wrap items-center justify-between gap-2 pt-1 pb-1">
        <div className="flex min-w-0 items-baseline gap-2">
          <span className="text-[13px] font-medium text-[var(--foreground)]">
            {isVideoSource ? "从视频提取音轨" : "当前音频"}
          </span>
          <span className="text-[12px] text-[var(--muted-foreground)]">
            {isVideoSource
              ? "默认无损提取原音轨，可按需转格式或压缩"
              : "拖入文件可替换，拖入视频将自动提取音轨"}
          </span>
        </div>
        <FilePickActions size="sm" fileLabel="更换文件…" onPickFiles={handleBrowse} />
      </div>

      {/* 实时音频体检卡 */}
      <div className="mt-3 overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_1px_2px_rgba(15,23,42,0.03)]">
        <div className="group relative flex items-center gap-2.5 px-3.5 py-2.5 transition-colors duration-100 hover:bg-[var(--surface-hover)]/60">
          <ArtIcon kind="file" className="h-[18px] w-[18px]" />
          <div className="min-w-0 flex-1">
            <div className="truncate text-[13.5px] font-semibold text-[var(--foreground)]">
              {displayLeafName(audioStudioState.sourcePath)}
            </div>
            <div className="mt-0.5 select-text break-all font-mono text-[11.5px] text-[var(--muted-foreground)]">
              {audioStudioState.sourcePath}
            </div>
          </div>
          <div className="relative flex h-6 min-w-[68px] shrink-0 items-center justify-end">
            <span className="font-mono text-[12px] tabular-nums text-[var(--muted-foreground)] transition-opacity duration-120 group-hover:opacity-0">
              {sourceBytes > 0 ? humanSize(sourceBytes) : "—"}
            </span>
            <button
              type="button"
              onClick={handleClear}
              aria-label="清除文件"
              title="清除"
              className="absolute right-0 flex h-6 w-6 translate-x-1 cursor-pointer items-center justify-center rounded-md opacity-0 transition-all duration-120 group-hover:translate-x-0 group-hover:opacity-100 hover:scale-125 active:translate-y-[1px]"
            >
              <ArtIcon kind="remove-badge" className="h-[15px] w-[15px]" />
            </button>
          </div>
        </div>

        <div className="border-t border-[var(--border)]/80 bg-[color-mix(in_srgb,var(--bg)_55%,var(--surface))]">
          {audioStudioState.inspecting ? (
            <div className="flex items-center gap-2 px-3.5 py-2.5 text-[12px] text-[var(--muted-foreground)]">
              <Loader2 className="h-3.5 w-3.5 animate-spin text-[var(--primary)]" />
              正在读取音轨编码、码率与采样率…
            </div>
          ) : audioBlockingError ? (
            <div className="flex items-center gap-1.5 px-3.5 py-2.5 text-[12px] text-[var(--danger)]">
              <TriangleAlert className="h-3.5 w-3.5 shrink-0" />
              <span>{audioBlockingError}</span>
            </div>
          ) : videoMissingAudio ? (
            <div className="flex items-center gap-1.5 px-3.5 py-2.5 text-[12px] text-[var(--danger)]">
              <TriangleAlert className="h-3.5 w-3.5 shrink-0" />
              <span>该视频不含音轨</span>
            </div>
          ) : info ? (
            <div className="grid grid-cols-2 sm:grid-cols-4">
              <MediaSpecCell
                index={0}
                label="封装与时长"
                primary={
                  <span>
                    {formatContainerDisplayName(info.format, audioStudioState.sourcePath) || "音频"}
                  </span>
                }
                secondary={
                  [
                    durationLabel || "未知时长",
                    isVideoSource ? (willStreamCopy ? "视频直拷提取" : "视频提取音轨") : "",
                  ]
                    .filter(Boolean)
                    .join(" · ")
                }
              />
              <MediaSpecCell
                index={1}
                label="音频编码"
                primary={
                  <span className="text-[var(--primary)]">
                    {audioStream?.codec ? formatCodecDisplayName(audioStream.codec) : "未知编码"}
                  </span>
                }
                secondary={
                  willStreamCopy && isVideoSource ? "可无损直拷原流" : "标准音频流"
                }
              />
              <MediaSpecCell
                index={2}
                label="采样与声道"
                primary={
                  <span>
                    {(audioStream && formatSampleRateDisplay(audioStream.sampleRate)) || "未知采样率"}
                  </span>
                }
                secondary={
                  audioStream && audioStream.channels > 0
                    ? formatAudioChannels(audioStream.channels)
                    : "标准声道"
                }
              />
              <MediaSpecCell
                index={3}
                label="码率规格"
                headerAction={
                  <button
                    type="button"
                    onClick={async () => {
                      await navigator.clipboard.writeText(
                        formatMediaInfoText(audioStudioState.sourcePath, info),
                      );
                      pushToast("success", "已复制音频体检详情到剪贴板");
                    }}
                    title="复制完整媒体体检信息"
                    className="-my-0.5 inline-flex cursor-pointer items-center gap-1 rounded px-1.5 py-0.5 font-sans text-[11px] text-[var(--muted-foreground)] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]"
                  >
                    <Copy className="h-3 w-3" />
                    <span>复制</span>
                  </button>
                }
                primary={
                  <span>
                    {(audioStream && formatMediaBitrate(audioStream.bitrate)) || "动态 / 无损"}
                  </span>
                }
                secondary={sourceBytes > 0 ? `文件 ${humanSize(sourceBytes)}` : "就绪"}
              />
            </div>
          ) : isSilkBridgeSource && audioStudioState.inspectError ? (
            <div className="px-3.5 py-2.5 text-[12px] text-[var(--muted-foreground)]">
              已识别微信/QQ SILK 语音后缀，导出时将调用本机 silk_v3_decoder 解码
            </div>
          ) : null}
        </div>
      </div>

      {audioBlockingError ? (
        <div className="mt-4 flex items-center gap-2.5">
          <Button variant="danger-outline" size="lg" onClick={handleClear}>
            移除文件
          </Button>
          <Button variant="primary" size="lg" onClick={() => void handleBrowse()}>
            更换文件…
          </Button>
        </div>
      ) : (
        <>
      {(sourceExtLower === ".silk" || sourceExtLower === ".amr") && (
        <div className="mt-3 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 py-2 text-[12px] text-[var(--muted-foreground)]">
          已识别微信/QQ 语音后缀：若为 SILK v3 格式，引擎将自动调用本机 <span className="font-mono">silk_v3_decoder</span> 桥接解码。
        </div>
      )}

      {/* 整洁单卡片参数区（消除散乱输入框与「压约一半」怪异交互） */}
      <SurfaceCard className="mt-4 divide-y divide-[var(--border)]/80 overflow-hidden">
        <FieldRow label="输出格式">
          <Select<AudioOutputChoice>
            value={audioStudioState.outputChoice}
            options={outputFormatOptions}
            ariaLabel="输出音频格式"
            minMenuWidth={224}
            className="w-[224px] max-w-full"
            onChange={(outputChoice) =>
              setAudioStudioState((prev) => ({
                ...prev,
                outputChoice,
                bitrate:
                  !isVideoSource && outputChoice === "keep" && !prev.bitrate
                    ? "128k"
                    : outputChoice !== "keep"
                      ? ""
                      : prev.bitrate,
              }))
            }
          />
        </FieldRow>

        {!isLosslessOutput ? (
          <FieldRow label="目标码率" hint="决定音质与体积">
            <div className="flex flex-wrap items-center gap-3">
              <Select<string>
                value={effectiveBitrateValue}
                options={bitrateSelectOptions}
                ariaLabel="目标音频码率"
                minMenuWidth={224}
                className="w-[224px] max-w-full"
                onChange={(bitrate) =>
                  setAudioStudioState((prev) => ({ ...prev, bitrate }))
                }
              />
              {estimatedSizeBytes > 0 && (
                <span className="text-[12.5px] text-[var(--muted-foreground)] tabular-nums">
                  预计约 {humanSize(estimatedSizeBytes)}
                </span>
              )}
            </div>
          </FieldRow>
        ) : (
          !isVideoSource &&
          isKeepMode &&
          !hasAudioReshape && (
            <FieldRow label="编码体积">
              <span className="text-[12.5px] text-[var(--muted-foreground)]">
                无损格式无码率参数，可通过下方合并单声道或降低采样率缩减体积
              </span>
            </FieldRow>
          )
        )}

        <FieldRow label="声道">
          <SegmentedControl<AudioChannelMode>
            ariaLabel="声道"
            value={audioStudioState.mono ? "mono" : "keep"}
            options={[
              { value: "keep", label: "保持原声道" },
              { value: "mono", label: "合并单声道" },
            ]}
            onChange={(mode) =>
              setAudioStudioState((prev) => ({ ...prev, mono: mode === "mono" }))
            }
          />
        </FieldRow>

        <FieldRow label="采样率" hint="有损格式下不影响体积">
          <Select<string>
            value={selectedSampleRate}
            options={AUDIO_SAMPLE_RATE_SELECT_OPTIONS}
            ariaLabel="音频采样率"
            minMenuWidth={224}
            className="w-[224px] max-w-full"
            onChange={(sampleRate) =>
              setAudioStudioState((prev) => ({ ...prev, sampleRate }))
            }
          />
        </FieldRow>

        <FieldRow label="输出位置">
          <OutputDirField
            value={audioStudioState.outDirOverride}
            onChange={(outDirOverride) =>
              setAudioStudioState((prev) => ({ ...prev, outDirOverride }))
            }
            onPickDir={handlePickOutDir}
            defaultDir={defaultParentDir}
          />
        </FieldRow>
      </SurfaceCard>

      {/* 主行动行 */}
      <div className="mt-4">
        <Button variant="primary" size="lg" disabled={!canStart} onClick={() => void handleStart()}>
          {ctaLabel}
        </Button>
      </div>
        </>
      )}
    </PageContainer>
  );
}

/** 独立音频工具页共用壳：独立文件槽位 + 实时 audio info 体检卡 + 复制体检 */
function StandaloneAudioToolPage({
  toolKey,
  emptyTitle,
  emptyDescription,
  renderPanel,
}: {
  toolKey: AudioToolKey;
  emptyTitle: string;
  emptyDescription: string;
  renderPanel: (props: {
    sourcePath: string;
    extraPaths: string[];
    onChangeExtraPaths: (next: string[]) => void;
    info: MediaInfoReport | null;
    outDirOverride: string;
    defaultParentDir: string;
    onChangeOutDir: (dir: string) => void;
    onPickOutDir: () => void;
  }) => React.ReactNode;
}) {
  const { audioToolSlots, setAudioToolSlots, selectSingleFileForPage, pushToast } = useApp();
  const slot = audioToolSlots[toolKey];
  const defaultParentDir = useDefaultParentDir(slot.sourcePath);
  const acceptsMulti = toolKey === "audio-mix";

  const handleBrowse = async () => {
    const picked = await pickFiles({
      title: acceptsMulti ? "选择音频或视频文件（支持多选）" : "选择音频或视频文件",
      multiple: acceptsMulti,
      directory: false,
      filters: AUDIO_OR_VIDEO_DIALOG_FILTERS,
    });
    if (picked.length > 0) {
      await selectSingleFileForPage(toolKey, picked);
    }
  };

  const handlePickOutDir = async () => {
    const picked = await pickFiles({ title: "选择输出位置", multiple: false, directory: true });
    if (picked.length > 0) {
      setAudioToolSlots((prev) => ({
        ...prev,
        [toolKey]: { ...prev[toolKey], outDirOverride: picked[0] },
      }));
    }
  };

  const handleClear = () => {
    setAudioToolSlots((prev) => ({
      ...prev,
      [toolKey]: {
        sourcePath: "",
        sourceSize: null,
        extraPaths: [],
        inspecting: false,
        info: null,
        inspectError: "",
        bakeMetadata: false,
        outDirOverride: "",
      },
    }));
  };

  if (!slot.sourcePath) {
    const stagedCover = toolKey === "audio-cover" ? defaultTo(slot.extraPaths[0], "") : "";
    return (
      <EmptyDropHero
        title={emptyTitle}
        description={emptyDescription}
        fileLabel="选择音频或视频…"
        onPickFiles={handleBrowse}
        footer={
          stagedCover ? (
            <div className="inline-flex max-w-full items-center gap-2 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 py-1.5 text-[12px] text-[var(--foreground)] shadow-xs">
              <span className="text-[var(--muted-foreground)]">已暂存封面图：</span>
              <span className="max-w-[260px] truncate font-mono font-medium">
                {displayLeafName(stagedCover)}
              </span>
              <button
                type="button"
                onClick={() =>
                  setAudioToolSlots((prev) => ({
                    ...prev,
                    "audio-cover": { ...prev["audio-cover"], extraPaths: [] },
                  }))
                }
                className="cursor-pointer text-[11.5px] text-[var(--muted-foreground)] hover:text-[var(--danger)]"
              >
                清除
              </button>
            </div>
          ) : undefined
        }
      />
    );
  }

  const info = slot.info;
  const audioStream = defaultTo(info?.audio, null);
  const sourceBytes = info?.sizeBytes || slot.sourceSize || 0;
  const durationLabel = info ? formatMediaDuration(info.durationSeconds) : "";

  return (
    <PageContainer size="lg">
      <div className="flex flex-wrap items-center justify-between gap-2 pt-1 pb-1">
        <div className="flex min-w-0 items-baseline gap-2">
          <span className="text-[13px] font-medium text-[var(--foreground)]">当前音频</span>
          <span className="text-[12px] text-[var(--muted-foreground)]">
            {toolKey === "audio-cover"
              ? "拖入音频替换源文件，拖入图片设为封面"
              : "拖入文件可替换"}
          </span>
        </div>
        <FilePickActions size="sm" fileLabel="更换文件…" onPickFiles={handleBrowse} />
      </div>

      <div className="mt-3 overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_1px_2px_rgba(15,23,42,0.03)]">
        <div className="group relative flex items-center gap-2.5 px-3.5 py-2.5 transition-colors duration-100 hover:bg-[var(--surface-hover)]/60">
          <ArtIcon kind="file" className="h-[18px] w-[18px]" />
          <div className="min-w-0 flex-1">
            <div className="truncate text-[13.5px] font-semibold text-[var(--foreground)]">
              {displayLeafName(slot.sourcePath)}
            </div>
            <div className="mt-0.5 select-text break-all font-mono text-[11.5px] text-[var(--muted-foreground)]">
              {slot.sourcePath}
            </div>
          </div>
          <div className="relative flex h-6 min-w-[68px] shrink-0 items-center justify-end">
            <span className="font-mono text-[12px] tabular-nums text-[var(--muted-foreground)] transition-opacity duration-120 group-hover:opacity-0">
              {sourceBytes > 0 ? humanSize(sourceBytes) : "—"}
            </span>
            <button
              type="button"
              onClick={handleClear}
              aria-label="清除文件"
              title="清除"
              className="absolute right-0 flex h-6 w-6 translate-x-1 cursor-pointer items-center justify-center rounded-md opacity-0 transition-all duration-120 group-hover:translate-x-0 group-hover:opacity-100 hover:scale-125 active:translate-y-[1px]"
            >
              <ArtIcon kind="remove-badge" className="h-[15px] w-[15px]" />
            </button>
          </div>
        </div>

        <div className="border-t border-[var(--border)]/80 bg-[color-mix(in_srgb,var(--bg)_55%,var(--surface))]">
          {slot.inspecting ? (
            <div className="flex items-center gap-2 px-3.5 py-2.5 text-[12px] text-[var(--muted-foreground)]">
              <Loader2 className="h-3.5 w-3.5 animate-spin text-[var(--primary)]" />
              正在读取音轨编码、码率与采样率…
            </div>
          ) : slot.inspectError || (info && !info.audio) ? (
            <div className="flex items-center gap-1.5 px-3.5 py-2.5 text-[12px] text-[var(--danger)]">
              <TriangleAlert className="h-3.5 w-3.5 shrink-0" />
              <span>{slot.inspectError || "该文件不包含音轨，无法进行音频处理"}</span>
            </div>
          ) : info ? (
            <div className="grid grid-cols-2 sm:grid-cols-4">
              <MediaSpecCell
                index={0}
                label="封装与时长"
                primary={
                  <span>{formatContainerDisplayName(info.format, slot.sourcePath) || "音频"}</span>
                }
                secondary={durationLabel || "未知时长"}
              />
              <MediaSpecCell
                index={1}
                label="音频编码"
                primary={
                  <span className="text-[var(--primary)]">
                    {audioStream?.codec ? formatCodecDisplayName(audioStream.codec) : "未知编码"}
                  </span>
                }
                secondary="音轨流正常"
              />
              <MediaSpecCell
                index={2}
                label="采样与声道"
                primary={
                  <span>
                    {(audioStream && formatSampleRateDisplay(audioStream.sampleRate)) || "未知采样率"}
                  </span>
                }
                secondary={
                  audioStream && audioStream.channels > 0
                    ? formatAudioChannels(audioStream.channels)
                    : "标准声道"
                }
              />
              <MediaSpecCell
                index={3}
                label="码率规格"
                headerAction={
                  <button
                    type="button"
                    onClick={async () => {
                      await navigator.clipboard.writeText(formatMediaInfoText(slot.sourcePath, info));
                      pushToast("success", "已复制音频体检详情到剪贴板");
                    }}
                    title="复制完整媒体体检信息"
                    className="-my-0.5 inline-flex cursor-pointer items-center gap-1 rounded px-1.5 py-0.5 font-sans text-[11px] text-[var(--muted-foreground)] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]"
                  >
                    <Copy className="h-3 w-3" />
                    <span>复制</span>
                  </button>
                }
                primary={
                  <span>
                    {(audioStream && formatMediaBitrate(audioStream.bitrate)) || "动态 / 无损"}
                  </span>
                }
                secondary={sourceBytes > 0 ? `文件 ${humanSize(sourceBytes)}` : "就绪"}
              />
            </div>
          ) : null}
        </div>
      </div>

      {!slot.inspecting && (Boolean(slot.inspectError) || Boolean(info && !info.audio)) ? (
        <div className="mt-4 flex items-center gap-2.5">
          <Button variant="danger-outline" size="lg" onClick={handleClear}>
            移除文件
          </Button>
          <Button variant="primary" size="lg" onClick={() => void handleBrowse()}>
            更换文件…
          </Button>
        </div>
      ) : (
        renderPanel({
          sourcePath: slot.sourcePath,
          extraPaths: slot.extraPaths,
          onChangeExtraPaths: (extraPaths) =>
            setAudioToolSlots((prev) => ({
              ...prev,
              [toolKey]: { ...prev[toolKey], extraPaths },
            })),
          info,
          outDirOverride: slot.outDirOverride,
          defaultParentDir,
          onChangeOutDir: (outDirOverride) =>
            setAudioToolSlots((prev) => ({
              ...prev,
              [toolKey]: { ...prev[toolKey], outDirOverride },
            })),
          onPickOutDir: handlePickOutDir,
        })
      )}
    </PageContainer>
  );
}

/** 2. 音频拼接页（多段音频拖拽排序 + 重复添加 + 段间静音首尾拼接） */
export function AudioMergePage() {
  return <AudioMergeStudio />;
}

/** 3. 音频混音页（多轨同时叠加混音） */
export function AudioMixPage() {
  return (
    <StandaloneAudioToolPage
      toolKey="audio-mix"
      emptyTitle="拖入主音频开始多轨混音"
      emptyDescription="多条音轨叠加输出，可设时长对齐策略"
      renderPanel={(props) => <AudioMixPanel {...props} />}
    />
  );
}

/** 4. 音频裁剪页（可视化波形试听 + 双端拖动时间轴截取片段） */
export function AudioClipPage() {
  return (
    <StandaloneAudioToolPage
      toolKey="audio-clip"
      emptyTitle="拖入音频裁剪片段"
      emptyDescription="波形试听与双端拖动时间轴裁剪，支持直接拖入视频"
      renderPanel={(props) => <AudioClipPanel {...props} />}
    />
  );
}

/** 5. 音频分段页（按段数 / 每段秒数批量拆分） */
export function AudioSplitPage() {
  return (
    <StandaloneAudioToolPage
      toolKey="audio-split"
      emptyTitle="拖入音频批量分段"
      emptyDescription="按段数或每段秒数均匀切分音频"
      renderPanel={(props) => <AudioSplitPanel {...props} />}
    />
  );
}

/** 6. 音频音效页（增益 / 归一化 / 降噪 / 倒放 / 回声 / 淡入淡出 / 变速延迟） */
export function AudioFilterPage() {
  return (
    <StandaloneAudioToolPage
      toolKey="audio-filter"
      emptyTitle="拖入音频调整音效滤镜"
      emptyDescription="支持增益、响度归一化、降噪、淡入淡出与变速"
      renderPanel={(props) => <AudioFilterPanel {...props} />}
    />
  );
}

/** 7. 音频封面页（嵌入专辑封面） */
export function AudioCoverPage() {
  return (
    <StandaloneAudioToolPage
      toolKey="audio-cover"
      emptyTitle="拖入音频嵌入专辑封面"
      emptyDescription="拖入音频载入源文件，已有音频时拖入图片自动设为封面"
      renderPanel={(props) => <AudioCoverPanel {...props} />}
    />
  );
}

/** 8. 音频标签页（无损编辑 / 清除 ID3 元数据） */
export function AudioMetadataPage() {
  return (
    <StandaloneAudioToolPage
      toolKey="audio-metadata"
      emptyTitle="拖入音频编辑或清除 ID3 标签"
      emptyDescription="无损修改曲名、歌手与专辑标签，或一键清空"
      renderPanel={(props) => <AudioMetadataPanel {...props} />}
    />
  );
}
