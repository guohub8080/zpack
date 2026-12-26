import { extname } from "pathe";
import { displayLeafName } from "@/lib/format";
import type { FileDialogFilter } from "@/lib/bridge";

/** 视频转换支持的输出容器格式 */
export type VideoFormatExt =
  | ".mp4"
  | ".mkv"
  | ".mov"
  | ".webm"
  | ".avi"
  | ".flv"
  | ".wmv"
  | ".mpg"
  | ".vob"
  | ".ts"
  | ".m2ts"
  | ".3gp"
  | ".3g2"
  | ".ogv"
  | ".swf";

/** 音频转换支持的输出格式 */
export type AudioFormatExt =
  | ".mp3"
  | ".m4a"
  | ".aac"
  | ".m4r"
  | ".flac"
  | ".wav"
  | ".aiff"
  | ".caf"
  | ".ogg"
  | ".opus"
  | ".ac3"
  | ".dts"
  | ".wma"
  | ".mp2"
  | ".amr"
  | ".wv";

/** 图片转换支持的输出格式 */
export type ImageFormatExt =
  | ".png"
  | ".jpg"
  | ".webp"
  | ".avif"
  | ".heic"
  | ".bmp"
  | ".tiff"
  | ".gif"
  | ".apng"
  | ".ico"
  | ".icns"
  | ".qoi"
  | ".tga"
  | ".pcx";

/** 视频硬件加速策略（对应 `--hwaccel`） */
export type VideoHwAccelMode =
  | "off"
  | "auto"
  | "nvenc"
  | "qsv"
  | "amf"
  | "videotoolbox"
  | "mf"
  | "vaapi";

/** 将引擎 `media hwaccel` 探测出的编码器家族枚举映射为紧凑中文选项名 */
export function formatHwAccelFamilyLabel(family: string): string {
  switch (family.trim().toLowerCase()) {
    case "nvenc":
      return "NVIDIA 硬编 (NVENC)";
    case "qsv":
      return "Intel 硬编 (QSV)";
    case "amf":
      return "AMD 硬编 (AMF)";
    case "videotoolbox":
      return "Apple 硬编 (VideoToolbox)";
    case "mf":
      return "Windows 硬编 (MF)";
    case "vaapi":
      return "Linux 硬编 (VA-API)";
    default:
      return family.toUpperCase();
  }
}

/** 按当前实际选中的硬件加速策略返回单行动态简短提示（随选项即时切换，不堆砌） */
export function describeHwAccelModeHint(mode: VideoHwAccelMode): string {
  switch (mode) {
    case "off":
      return "同体积画质更细腻";
    case "auto":
      return "自动调用显卡提速";
    case "nvenc":
      return "NVIDIA 显卡加速";
    case "qsv":
      return "Intel 显卡加速";
    case "amf":
      return "AMD 显卡加速";
    case "videotoolbox":
      return "Apple 媒体引擎加速";
    case "mf":
      return "系统媒体引擎加速";
    case "vaapi":
      return "VA-API 硬件加速";
  }
}

/** 九宫格水印位置（图片与视频共用；图片额外支持平铺 `tile`） */
export type WatermarkPosition =
  | "bottom-right"
  | "bottom-left"
  | "bottom-center"
  | "top-right"
  | "top-left"
  | "top-center"
  | "center"
  | "tile";

export const WATERMARK_POSITION_OPTIONS: { value: WatermarkPosition; label: string }[] = [
  { value: "bottom-right", label: "右下角" },
  { value: "bottom-left", label: "左下角" },
  { value: "top-right", label: "右上角" },
  { value: "top-left", label: "左上角" },
  { value: "center", label: "居中" },
  { value: "bottom-center", label: "底居中" },
  { value: "top-center", label: "顶居中" },
  { value: "tile", label: "全图平铺" },
];

/** 视频编码与体积控制模式（互斥三选一：自动画质/直拷、恒定画质 CRF、限定目标体积） */
export type VideoRateControlMode = "auto" | "crf" | "target";

export const VIDEO_RATE_CONTROL_OPTIONS: { value: VideoRateControlMode; label: string }[] = [
  { value: "auto", label: "自动画质" },
  { value: "crf", label: "按画质 (CRF)" },
  { value: "target", label: "限定体积" },
];

/** 视频限定目标体积档位（仅在 `rateControl === "target"` 时生效） */
export type VideoTargetMode = "50%" | "25MB" | "100MB" | "custom";

/** 视频分辨率适配档位（对应 `--screen`） */
export type VideoScreenPreset = "" | "2160p" | "1440p" | "1080p" | "720p" | "480p" | "360p";

/** 视频编码器选项（对应 `--codec`） */
export type VideoCodecOption = "" | "h264" | "hevc" | "vp9" | "av1";

/** 音频处理输出格式（keep = 音频保持原格式，视频直接提取原音轨） */
export type AudioOutputChoice = "keep" | AudioFormatExt;

/** 音频处理压缩方式（none = 不压缩 / 无损直拷，half = 压至约一半码率，bitrate = 指定目标码率） */
export type AudioCompressMode = "none" | "half" | "bitrate";

/** 音频压缩方式选项 */
export const AUDIO_COMPRESS_MODE_OPTIONS: { value: AudioCompressMode; label: string }[] = [
  { value: "none", label: "不压缩" },
  { value: "half", label: "压至一半" },
  { value: "bitrate", label: "指定码率" },
];

/** 媒体体检中的单条流信息（对应 `zpack media info` / `audio info` JSON） */
export interface MediaStreamInfo {
  codec: string;
  bitrate: number;
  width: number;
  height: number;
  fps: number;
  sarNum: number;
  sarDen: number;
  colorRange: string;
  colorSpace: string;
  transfer: string;
  isVfr: boolean;
  sampleRate: number;
  channels: number;
}

/** 媒体体检中的单条压缩建议 */
export interface MediaAdviceItem {
  kind: string;
  order: number;
  flag: string | null;
  note: string;
  estimatedRatio: number;
}

/** `zpack media info` / `zpack audio info` 体检报告 */
export interface MediaInfoReport {
  format: string;
  durationSeconds: number;
  sizeBytes: number;
  rotation: number;
  displayWidth: number;
  displayHeight: number;
  video: MediaStreamInfo | null;
  audio: MediaStreamInfo | null;
  suggestions: MediaAdviceItem[];
  /** 可烘焙的显示元数据清单（`rotation` / `sar` / `vfr` / `hdr`） */
  bakeable: string[];
}

/** 场景预设卡片定义（与 `zpack media preset` 8 项完全对齐） */
export interface VideoScenePresetSpec {
  id: string;
  label: string;
  badge: string;
  maxSizeBytes: number;
  note: string;
}

/** 8 个引擎内置场景预设（与 `zpack media preset` 同源） */
export const VIDEO_SCENE_PRESETS: VideoScenePresetSpec[] = [
  {
    id: "wechat",
    label: "微信发送",
    badge: "≤25MB",
    maxSizeBytes: 25_000_000,
    note: "微信视频消息保守 25MB 档，确保直接发出",
  },
  {
    id: "bilibili",
    label: "B站投稿",
    badge: "1080P",
    maxSizeBytes: 0,
    note: "B站推荐 1080P H.264 ≤8Mbps AAC 封装",
  },
  {
    id: "douyin",
    label: "抖音竖屏",
    badge: "1080×1920",
    maxSizeBytes: 0,
    note: "抖音推荐 1080×1920 竖屏 ≤8Mbps，横屏源等比适配不裁切",
  },
  {
    id: "youtube",
    label: "YouTube",
    badge: "1080P",
    maxSizeBytes: 0,
    note: "YouTube 推荐 1080P H.264 8Mbps 高清上传档",
  },
  {
    id: "iphone",
    label: "iPhone 相册",
    badge: "1080P",
    maxSizeBytes: 0,
    note: "iPhone 相册常见 1080P HEVC/H.264 优化规格",
  },
  {
    id: "discord",
    label: "Discord",
    badge: "≤25MB",
    maxSizeBytes: 25_000_000,
    note: "Discord 免费上传 25MB 上限档",
  },
  {
    id: "gmail",
    label: "Gmail 附件",
    badge: "≤25MB",
    maxSizeBytes: 25_000_000,
    note: "Gmail 邮件附件 25MB 上限，源已达标则直拷贝",
  },
  {
    id: "appletv",
    label: "Apple TV",
    badge: "1080P",
    maxSizeBytes: 0,
    note: "Apple TV 官方兼容 1080P H.264/HEVC 高清档",
  },
];

/** 视频限定目标体积快捷档位 */
export const VIDEO_TARGET_MODE_OPTIONS: { value: VideoTargetMode; label: string }[] = [
  { value: "50%", label: "原大小 50%" },
  { value: "25MB", label: "≤ 25MB" },
  { value: "100MB", label: "≤ 100MB" },
  { value: "custom", label: "自定义" },
];

/** 视频画面尺寸上限框（与引擎 `directives::SCREEN_BOXES` 完全同源） */
const VIDEO_SCREEN_BOXES: Record<Exclude<VideoScreenPreset, "">, [number, number]> = {
  "2160p": [3840, 2160],
  "1440p": [2560, 1440],
  "1080p": [1920, 1080],
  "720p": [1280, 720],
  "480p": [854, 480],
  "360p": [640, 360],
};

/** 按引擎同源规则（只缩不放、保持长宽比、偶数像素对齐）预估缩放后的宽高；无需缩放返回 `null` */
export function fitVideoScreenBox(
  sourceWidth: number,
  sourceHeight: number,
  screen: VideoScreenPreset,
): { width: number; height: number } | null {
  if (!screen || sourceWidth <= 0 || sourceHeight <= 0) {
    return null;
  }
  const [boxWidth, boxHeight] = VIDEO_SCREEN_BOXES[screen];
  if (sourceWidth <= boxWidth && sourceHeight <= boxHeight) {
    return null;
  }
  const ratio = Math.min(boxWidth / sourceWidth, boxHeight / sourceHeight);
  const rawW = Math.floor(sourceWidth * ratio + 0.5);
  const rawH = Math.floor(sourceHeight * ratio + 0.5);
  const evenW = rawW % 2 === 1 ? rawW - 1 : rawW;
  const evenH = rawH % 2 === 1 ? rawH - 1 : rawH;
  if (evenW < 2 || evenH < 2) {
    return null;
  }
  return { width: evenW, height: evenH };
}

/** 视频分辨率选项（对应 `--screen`） */
export const VIDEO_SCREEN_OPTIONS: { value: VideoScreenPreset; label: string; hint?: string }[] = [
  { value: "", label: "保持原画面尺寸" },
  { value: "2160p", label: "2160p", hint: "4K" },
  { value: "1440p", label: "1440p", hint: "2K" },
  { value: "1080p", label: "1080p", hint: "全高清" },
  { value: "720p", label: "720p", hint: "高清" },
  { value: "480p", label: "480p", hint: "标清" },
  { value: "360p", label: "360p", hint: "省流" },
];

/** 视频编码器选项（对应 `--codec`） */
export const VIDEO_CODEC_OPTIONS: { value: VideoCodecOption; label: string }[] = [
  { value: "", label: "自动" },
  { value: "h264", label: "H.264" },
  { value: "hevc", label: "HEVC" },
  { value: "vp9", label: "VP9" },
  { value: "av1", label: "AV1" },
];

/** 解析 `zpack media info` / `zpack audio info` 返回的 JSON 数据 */
export function parseMediaInfoReport(rawJson: string | null): MediaInfoReport | null {
  if (!rawJson) {
    return null;
  }
  try {
    const data = JSON.parse(rawJson) as Record<string, unknown>;
    const parseStream = (raw: unknown): MediaStreamInfo | null => {
      if (!raw || typeof raw !== "object") {
        return null;
      }
      const rec = raw as Record<string, unknown>;
      return {
        codec: typeof rec.codec === "string" ? rec.codec : "",
        bitrate: typeof rec.bitrate === "number" ? rec.bitrate : 0,
        width: typeof rec.width === "number" ? rec.width : 0,
        height: typeof rec.height === "number" ? rec.height : 0,
        fps: typeof rec.fps === "number" ? rec.fps : 0,
        sarNum: typeof rec.sar_num === "number" ? rec.sar_num : 0,
        sarDen: typeof rec.sar_den === "number" ? rec.sar_den : 0,
        colorRange: typeof rec.color_range === "string" ? rec.color_range : "",
        colorSpace: typeof rec.color_space === "string" ? rec.color_space : "",
        transfer: typeof rec.transfer === "string" ? rec.transfer : "",
        isVfr: rec.is_vfr === true,
        sampleRate: typeof rec.sample_rate === "number" ? rec.sample_rate : 0,
        channels: typeof rec.channels === "number" ? rec.channels : 0,
      };
    };
    const rawSuggestions = Array.isArray(data.suggestions) ? data.suggestions : [];
    const suggestions: MediaAdviceItem[] = [];
    for (const item of rawSuggestions) {
      if (!item || typeof item !== "object") {
        continue;
      }
      const rec = item as Record<string, unknown>;
      if (typeof rec.note !== "string" || !rec.note) {
        continue;
      }
      suggestions.push({
        kind: typeof rec.kind === "string" ? rec.kind : "",
        order: typeof rec.order === "number" ? rec.order : 0,
        flag: typeof rec.flag === "string" && rec.flag ? rec.flag : null,
        note: rec.note,
        estimatedRatio: typeof rec.estimated_ratio === "number" ? rec.estimated_ratio : 0,
      });
    }
    const rawBakeable = Array.isArray(data.bakeable) ? data.bakeable : [];
    const bakeable = rawBakeable.filter((item): item is string => typeof item === "string" && item.length > 0);
    return {
      format: typeof data.format === "string" ? data.format : "",
      durationSeconds: typeof data.duration_seconds === "number" ? data.duration_seconds : 0,
      sizeBytes: typeof data.size_bytes === "number" ? data.size_bytes : 0,
      rotation: typeof data.rotation === "number" ? data.rotation : 0,
      displayWidth: typeof data.display_width === "number" ? data.display_width : 0,
      displayHeight: typeof data.display_height === "number" ? data.display_height : 0,
      video: parseStream(data.video),
      audio: parseStream(data.audio),
      suggestions,
      bakeable,
    };
  } catch {
    return null;
  }
}

/** 格式化媒体时长（`02:35` / `1:04:12`） */
export function formatMediaDuration(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds <= 0) {
    return "";
  }
  const rounded = Math.round(seconds);
  const hours = Math.floor(rounded / 3600);
  const minutes = Math.floor((rounded % 3600) / 60);
  const secs = rounded % 60;
  const pad = (value: number) => String(value).padStart(2, "0");
  return hours > 0 ? `${hours}:${pad(minutes)}:${pad(secs)}` : `${pad(minutes)}:${pad(secs)}`;
}

/** 格式化码率（bps → `12.4 Mbps` 或 `192 kbps`） */
export function formatMediaBitrate(bps: number): string {
  if (!Number.isFinite(bps) || bps <= 0) {
    return "";
  }
  if (bps >= 1_000_000) {
    return `${(bps / 1_000_000).toFixed(1)} Mbps`;
  }
  return `${Math.round(bps / 1000)} kbps`;
}

/** 格式化声道数 */
export function formatAudioChannels(channels: number): string {
  if (channels <= 0) {
    return "";
  }
  if (channels === 1) {
    return "单声道";
  }
  if (channels === 2) {
    return "立体声";
  }
  return `${channels} 声道`;
}

export type VideoBakeOptionMode = "metadata" | "pixels";

/** 全站视频工具统一的「烘焙选项」下拉配置（消除静默触发独立烘焙任务的误触入口） */
export const VIDEO_BAKE_MODE_OPTIONS: { value: VideoBakeOptionMode; label: string }[] = [
  { value: "metadata", label: "不烘焙，速度快，但旧播放器兼容性一般" },
  { value: "pixels", label: "烘焙，重编码，兼容所有播放器" },
];

/** 可烘焙显示元数据种类的人类可读标签 */
export function describeBakeableKind(kind: string, info?: MediaInfoReport | null): string {
  switch (kind) {
    case "rotation":
      return info && info.rotation !== 0 ? `旋转矩阵 (${info.rotation}°)` : "旋转矩阵";
    case "sar":
      return info?.video && info.video.sarNum > 0 && info.video.sarDen > 0
        ? `非方像素 (SAR ${info.video.sarNum}:${info.video.sarDen})`
        : "非方像素 SAR";
    case "vfr":
      return "变帧率 (VFR → CFR)";
    case "hdr":
      return "HDR → SDR";
    default:
      return kind;
  }
}

/** EXIF Orientation (1–8) 中文方向说明 */
export function describeImageOrientation(orientation: number): string {
  switch (orientation) {
    case 2:
      return "水平镜像";
    case 3:
      return "旋转 180°";
    case 4:
      return "垂直翻转";
    case 5:
      return "镜像 + 左转 90°";
    case 6:
      return "顺时针 90°";
    case 7:
      return "镜像 + 右转 90°";
    case 8:
      return "逆时针 90°";
    default:
      return "";
  }
}

/** 生成可复制的媒体详细体检报告文本（对标格式工厂 MediaInfo 面板） */
export function formatMediaInfoText(filePath: string, info: MediaInfoReport): string {
  const lines: string[] = [
    `文件: ${displayLeafName(filePath)}`,
    `路径: ${filePath}`,
    `容器格式: ${info.format || "未知"}`,
  ];
  const duration = formatMediaDuration(info.durationSeconds);
  if (duration) {
    lines.push(`总时长: ${duration} (${info.durationSeconds.toFixed(2)}s)`);
  }
  if (info.sizeBytes > 0) {
    lines.push(`文件大小: ${(info.sizeBytes / (1024 * 1024)).toFixed(2)} MB (${info.sizeBytes} B)`);
  }
  if (info.video) {
    const width = info.displayWidth || info.video.width;
    const height = info.displayHeight || info.video.height;
    const hasDiffDims =
      info.video.width > 0 &&
      info.video.height > 0 &&
      (width !== info.video.width || height !== info.video.height);
    const hasNonSquareSar =
      info.video.sarNum > 0 && info.video.sarDen > 0 && info.video.sarNum !== info.video.sarDen;
    const vParts = [
      info.video.codec.toUpperCase(),
      width > 0 && height > 0
        ? hasDiffDims
          ? `显示 ${width}×${height}（存储 ${info.video.width}×${info.video.height}）`
          : `${width}×${height}`
        : "",
      info.video.fps > 0
        ? `${info.video.fps.toFixed(2)} fps${info.video.isVfr ? " (VFR)" : ""}`
        : "",
      formatMediaBitrate(info.video.bitrate),
      hasNonSquareSar ? `SAR ${info.video.sarNum}:${info.video.sarDen}` : "",
      info.video.colorSpace && info.video.colorSpace !== "unknown" ? info.video.colorSpace : "",
      info.video.transfer ? `传输 ${info.video.transfer}` : "",
      info.rotation !== 0 ? `旋转 ${info.rotation}°` : "",
    ].filter(Boolean);
    lines.push(`视频轨: ${vParts.join(" · ")}`);
  }
  if (info.audio) {
    const aParts = [
      info.audio.codec.toUpperCase(),
      formatMediaBitrate(info.audio.bitrate),
      info.audio.sampleRate > 0 ? `${info.audio.sampleRate} Hz` : "",
      formatAudioChannels(info.audio.channels),
    ].filter(Boolean);
    lines.push(`音频轨: ${aParts.join(" · ")}`);
  }
  if (info.bakeable.length > 0) {
    lines.push(
      `可烘焙显示元数据: ${info.bakeable.map((kind) => describeBakeableKind(kind, info)).join("、")}`,
    );
  }
  return lines.join("\n");
}

/** 图片处理压缩模式 */
export type ImageCompressMode = "none" | "quality" | "target-size";

/** 图片压缩目标体积档位 */
export type ImageTargetPreset = "100KB" | "500KB" | "1MB" | "5MB" | "custom";

/** 图片压缩策略（与 `zpack image compress --priority` 一致） */
export type ImageCompressStrategy =
  | "size-first"
  | "size-only"
  | "quality-first"
  | "quality-only";

/** 音频声道选项 */
export type AudioChannelMode = "keep" | "mono";

/** 视频转换输出格式表 */
export const VIDEO_FORMAT_OPTIONS: { value: VideoFormatExt; label: string }[] = [
  { value: ".mp4", label: "MP4" },
  { value: ".mkv", label: "MKV" },
  { value: ".mov", label: "MOV" },
  { value: ".webm", label: "WebM" },
  { value: ".avi", label: "AVI" },
  { value: ".flv", label: "FLV" },
  { value: ".wmv", label: "WMV" },
  { value: ".mpg", label: "MPG" },
  { value: ".vob", label: "VOB (DVD)" },
  { value: ".ts", label: "TS (MPEG-TS)" },
  { value: ".m2ts", label: "M2TS (蓝光)" },
  { value: ".3gp", label: "3GP" },
  { value: ".3g2", label: "3G2" },
  { value: ".ogv", label: "OGV" },
  { value: ".swf", label: "SWF" },
];

/** 判断视频编码器与输出容器是否兼容（与引擎 `decide::container_compat` 保持一致） */
export function isVideoCodecCompatible(ext: VideoFormatExt, codec: VideoCodecOption): boolean {
  if (!codec) {
    return true;
  }
  if (ext === ".mp4" || ext === ".mov") {
    return codec === "h264" || codec === "hevc" || codec === "av1";
  }
  if (ext === ".ts" || ext === ".m2ts") {
    return codec === "h264" || codec === "hevc";
  }
  if (ext === ".webm") {
    return codec === "vp9" || codec === "av1";
  }
  if (ext === ".avi" || ext === ".flv" || ext === ".3gp" || ext === ".3g2") {
    return codec === "h264";
  }
  if (ext === ".wmv" || ext === ".mpg" || ext === ".vob" || ext === ".ogv" || ext === ".swf") {
    return false;
  }
  return true;
}

/** 音频转换输出格式表 */
export const AUDIO_FORMAT_OPTIONS: { value: AudioFormatExt; label: string; lossless?: boolean }[] = [
  { value: ".mp3", label: "MP3" },
  { value: ".m4a", label: "M4A" },
  { value: ".aac", label: "AAC" },
  { value: ".m4r", label: "M4R 铃声" },
  { value: ".flac", label: "FLAC", lossless: true },
  { value: ".wav", label: "WAV", lossless: true },
  { value: ".aiff", label: "AIFF", lossless: true },
  { value: ".caf", label: "CAF", lossless: true },
  { value: ".ogg", label: "OGG" },
  { value: ".opus", label: "Opus" },
  { value: ".ac3", label: "AC3" },
  { value: ".dts", label: "DTS" },
  { value: ".wma", label: "WMA" },
  { value: ".mp2", label: "MP2" },
  { value: ".amr", label: "AMR" },
  { value: ".wv", label: "WavPack", lossless: true },
];

/** 无损音频格式扩展名集合（不接受 `--bitrate` 参数） */
const LOSSLESS_AUDIO_SET = new Set<AudioFormatExt>([".flac", ".wav", ".aiff", ".caf", ".wv"]);

/** 常用音频码率快捷选项 */
export const AUDIO_BITRATE_CHIPS: string[] = ["64k", "96k", "128k", "192k", "320k"];

/** 常用采样率快捷选项 */
export const AUDIO_SAMPLE_RATE_CHIPS: string[] = ["22050", "44100", "48000"];

/** 图片转换输出格式表 */
export const IMAGE_FORMAT_OPTIONS: { value: ImageFormatExt; label: string }[] = [
  { value: ".png", label: "PNG" },
  { value: ".jpg", label: "JPG" },
  { value: ".webp", label: "WebP" },
  { value: ".avif", label: "AVIF" },
  { value: ".heic", label: "HEIC" },
  { value: ".apng", label: "APNG（高清动图）" },
  { value: ".gif", label: "GIF" },
  { value: ".ico", label: "ICO（Windows 图标）" },
  { value: ".icns", label: "ICNS（macOS 图标）" },
  { value: ".qoi", label: "QOI（极速无损）" },
  { value: ".bmp", label: "BMP" },
  { value: ".tiff", label: "TIFF" },
  { value: ".tga", label: "TGA" },
  { value: ".pcx", label: "PCX" },
];

/** 判断图片输出格式是否支持按画质滑杆有损压缩 */
export function imageFormatSupportsQuality(ext: ImageFormatExt): boolean {
  return ext === ".jpg" || ext === ".webp" || ext === ".avif" || ext === ".heic";
}

/** 判断图片输出格式是否支持按目标体积二分压缩 */
export function imageFormatSupportsTargetSize(ext: ImageFormatExt): boolean {
  return ext === ".jpg" || ext === ".webp";
}

/** 图片处理压缩方式选项 */
export const IMAGE_COMPRESS_MODE_OPTIONS: { value: ImageCompressMode; label: string }[] = [
  { value: "none", label: "不压缩" },
  { value: "quality", label: "按画质" },
  { value: "target-size", label: "按目标体积" },
];

/** 图片压缩目标体积预设 */
export const IMAGE_TARGET_OPTIONS: { value: ImageTargetPreset; label: string }[] = [
  { value: "100KB", label: "100KB" },
  { value: "500KB", label: "500KB" },
  { value: "1MB", label: "1MB" },
  { value: "5MB", label: "5MB" },
  { value: "custom", label: "自定义" },
];

/** 图片压缩策略说明（与引擎 `--priority` 一一对应） */
export const IMAGE_STRATEGY_SPECS: {
  value: ImageCompressStrategy;
  label: string;
  hint: string;
}[] = [
  {
    value: "size-first",
    label: "先缩尺寸",
    hint: "优先缩分辨率，超标再降画质",
  },
  {
    value: "size-only",
    label: "只缩尺寸",
    hint: "仅缩分辨率，不降画质",
  },
  {
    value: "quality-first",
    label: "先降画质",
    hint: "优先降画质，超标再缩分辨率",
  },
  {
    value: "quality-only",
    label: "只降画质",
    hint: "仅降画质，保持原分辨率",
  },
];

/** 新建图片画布预设分类 */
export type NewImagePresetCategory = "paper" | "screen" | "photo";

/** 新建图片尺寸单位 */
export type NewImageUnit = "px" | "mm" | "cm" | "in";

/** 新建图片打印密度档位 */
export type NewImagePpiMode = "72" | "150" | "300" | "600" | "custom";

/** 新建图片方向 */
export type NewImageOrientation = "portrait" | "landscape";

/** 新建图片画布预设项 */
export interface NewImageCanvasPreset {
  id: string;
  category: NewImagePresetCategory;
  label: string;
  width: number;
  height: number;
  unit: NewImageUnit;
  /** 纸张类切换预设时沿用用户当前的横竖方向 */
  followOrientation: boolean;
}

/** 引擎新建图片单边最大像素上限（与 `rust-core/src/image/geometry.rs` 保持一致） */
export const NEW_IMAGE_MAX_SIDE_PX = 65535;

/** 纸张印刷 / 屏幕社媒 / 证件照片三类画布预设 */
export const NEW_IMAGE_PRESET_CATEGORIES: { value: NewImagePresetCategory; label: string }[] = [
  { value: "paper", label: "纸张印刷" },
  { value: "screen", label: "屏幕社媒" },
  { value: "photo", label: "证件照片" },
];

/** 24 项内置画布预设（每类 8 项，全支持横竖一键切换） */
export const NEW_IMAGE_CANVAS_PRESETS: NewImageCanvasPreset[] = [
  // 纸张印刷（ISO 216 + 北美标准，mm 基准，切换时自动沿用横竖方向）
  { id: "a4", category: "paper", label: "A4", width: 210, height: 297, unit: "mm", followOrientation: true },
  { id: "a3", category: "paper", label: "A3", width: 297, height: 420, unit: "mm", followOrientation: true },
  { id: "a5", category: "paper", label: "A5", width: 148, height: 210, unit: "mm", followOrientation: true },
  { id: "a6", category: "paper", label: "A6", width: 105, height: 148, unit: "mm", followOrientation: true },
  { id: "b5", category: "paper", label: "B5", width: 176, height: 250, unit: "mm", followOrientation: true },
  { id: "b4", category: "paper", label: "B4", width: 250, height: 353, unit: "mm", followOrientation: true },
  { id: "letter", category: "paper", label: "Letter", width: 215.9, height: 279.4, unit: "mm", followOrientation: true },
  { id: "legal", category: "paper", label: "Legal", width: 215.9, height: 355.6, unit: "mm", followOrientation: true },

  // 屏幕与社媒（px 基准）
  { id: "fhd", category: "screen", label: "1080P", width: 1920, height: 1080, unit: "px", followOrientation: false },
  { id: "qhd", category: "screen", label: "2K QHD", width: 2560, height: 1440, unit: "px", followOrientation: false },
  { id: "uhd", category: "screen", label: "4K UHD", width: 3840, height: 2160, unit: "px", followOrientation: false },
  { id: "mobile", category: "screen", label: "手机竖屏", width: 1080, height: 1920, unit: "px", followOrientation: false },
  { id: "square", category: "screen", label: "正方形 1:1", width: 1080, height: 1080, unit: "px", followOrientation: false },
  { id: "poster-34", category: "screen", label: "社媒 3:4", width: 1242, height: 1660, unit: "px", followOrientation: false },
  { id: "hd", category: "screen", label: "720P 封面", width: 1280, height: 720, unit: "px", followOrientation: false },
  { id: "wx-cover", category: "screen", label: "公众号首图", width: 900, height: 383, unit: "px", followOrientation: false },

  // 证件与冲印（mm 基准）
  { id: "id-1in", category: "photo", label: "一寸", width: 25, height: 35, unit: "mm", followOrientation: false },
  { id: "id-1in-s", category: "photo", label: "小一寸", width: 22, height: 32, unit: "mm", followOrientation: false },
  { id: "id-2in", category: "photo", label: "二寸", width: 35, height: 49, unit: "mm", followOrientation: false },
  { id: "id-2in-s", category: "photo", label: "小二寸", width: 35, height: 45, unit: "mm", followOrientation: false },
  { id: "card", category: "photo", label: "标准名片", width: 90, height: 54, unit: "mm", followOrientation: false },
  { id: "postcard", category: "photo", label: "明信片", width: 148, height: 100, unit: "mm", followOrientation: false },
  { id: "photo-5in", category: "photo", label: "5 寸 (3R)", width: 89, height: 127, unit: "mm", followOrientation: false },
  { id: "photo-6in", category: "photo", label: "6 寸 (4R)", width: 102, height: 152, unit: "mm", followOrientation: false },
];

/** 新建图片尺寸单位选项 */
export const NEW_IMAGE_UNIT_OPTIONS: { value: NewImageUnit; label: string; hint?: string }[] = [
  { value: "mm", label: "mm", hint: "毫米" },
  { value: "cm", label: "cm", hint: "厘米" },
  { value: "in", label: "in", hint: "英寸" },
  { value: "px", label: "px", hint: "像素" },
];

/** 新建图片打印密度快捷档位 */
export const NEW_IMAGE_PPI_OPTIONS: { value: NewImagePpiMode; label: string }[] = [
  { value: "72", label: "72" },
  { value: "150", label: "150" },
  { value: "300", label: "300" },
  { value: "600", label: "600" },
  { value: "custom", label: "自定义" },
];

/** 新建图片常用底色快选 */
export const NEW_IMAGE_COLOR_CHIPS: { value: string; label: string; swatch: string }[] = [
  { value: "", label: "透明", swatch: "transparent" },
  { value: "#FFFFFF", label: "纯白", swatch: "#FFFFFF" },
  { value: "#111827", label: "深黑", swatch: "#111827" },
  { value: "#F3F4F6", label: "浅灰", swatch: "#F3F4F6" },
  { value: "#2563EB", label: "证件蓝", swatch: "#2563EB" },
  { value: "#D92D20", label: "证件红", swatch: "#D92D20" },
];

/** 不支持透明通道的输出格式（与引擎 `newblank::format_loses_alpha` 一致） */
const OPAQUE_ONLY_IMAGE_FORMATS = new Set<ImageFormatExt>([".jpg", ".heic", ".bmp", ".gif", ".pcx"]);

/** 判断图片输出格式是否支持透明通道 */
export function imageFormatSupportsAlpha(ext: ImageFormatExt): boolean {
  return !OPAQUE_ONLY_IMAGE_FORMATS.has(ext);
}

/** 格式化尺寸数值（保留最多 1 位有效小数并去掉尾部无意义 0） */
export function formatDimensionNumber(value: number, unit: NewImageUnit): string {
  if (!Number.isFinite(value) || value <= 0) {
    return "";
  }
  if (unit === "px") {
    return String(Math.max(1, Math.round(value)));
  }
  const rounded = Math.round(value * 100) / 100;
  return Number.isInteger(rounded) ? String(rounded) : String(rounded);
}

/** 将宽高与单位换算为新单位（像素 ↔ 物理尺寸按当前 PPI 换算） */
export function convertDimensionValue(
  value: number,
  fromUnit: NewImageUnit,
  toUnit: NewImageUnit,
  ppi: number,
): number {
  if (fromUnit === toUnit) {
    return value;
  }
  const safePpi = Number.isFinite(ppi) && ppi > 0 ? ppi : 300;
  const pxPerUnit = (unit: NewImageUnit): number => {
    switch (unit) {
      case "mm":
        return safePpi / 25.4;
      case "cm":
        return safePpi / 2.54;
      case "in":
        return safePpi;
      default:
        return 1;
    }
  };
  const pixels = value * pxPerUnit(fromUnit);
  return pixels / pxPerUnit(toUnit);
}

/** 计算最终输出像素尺寸（与引擎 `newblank::parse_size_spec` 同口径四舍五入） */
export function computeCanvasPixels(
  width: number,
  height: number,
  unit: NewImageUnit,
  ppi: number,
): { widthPx: number; heightPx: number } | null {
  if (!Number.isFinite(width) || !Number.isFinite(height) || width <= 0 || height <= 0) {
    return null;
  }
  const safePpi = Number.isFinite(ppi) && ppi > 0 ? ppi : 300;
  const scale =
    unit === "mm"
      ? safePpi / 25.4
      : unit === "cm"
        ? safePpi / 2.54
        : unit === "in"
          ? safePpi
          : 1;
  return {
    widthPx: Math.max(1, Math.floor(width * scale + 0.5)),
    heightPx: Math.max(1, Math.floor(height * scale + 0.5)),
  };
}

/** 拼装传给 `zpack image new` 的尺寸参数串（如 `210x297mm` / `1920x1080`） */
export function buildNewImageSizeArg(widthText: string, heightText: string, unit: NewImageUnit): string {
  const widthTrimmed = widthText.trim();
  const heightTrimmed = heightText.trim();
  if (!widthTrimmed || !heightTrimmed) {
    return "";
  }
  return unit === "px"
    ? `${widthTrimmed}x${heightTrimmed}`
    : `${widthTrimmed}x${heightTrimmed}${unit}`;
}

/** 查找与当前宽高/单位匹配的内置画布预设（支持横竖翻转匹配） */
export function findMatchingCanvasPreset(
  width: number,
  height: number,
  unit: NewImageUnit,
): { preset: NewImageCanvasPreset; swapped: boolean } | null {
  if (!Number.isFinite(width) || !Number.isFinite(height) || width <= 0 || height <= 0) {
    return null;
  }
  const tolerance = unit === "px" ? 0.5 : 0.15;
  for (const preset of NEW_IMAGE_CANVAS_PRESETS) {
    if (preset.unit !== unit) {
      continue;
    }
    if (Math.abs(width - preset.width) <= tolerance && Math.abs(height - preset.height) <= tolerance) {
      return { preset, swapped: false };
    }
    if (
      preset.width !== preset.height &&
      Math.abs(width - preset.height) <= tolerance &&
      Math.abs(height - preset.width) <= tolerance
    ) {
      return { preset, swapped: true };
    }
  }
  return null;
}

/** 视频文件选择过滤器 */
export const VIDEO_DIALOG_FILTERS: FileDialogFilter[] = [
  {
    name: "视频与本地分片清单",
    extensions: [
      "mp4", "mkv", "mov", "webm", "avi", "flv", "m4v", "ts", "m2ts", "m3u8", "wmv", "mpg", "mpeg", "vob", "3gp", "3g2", "ogv", "swf",
    ],
  },
];

/** 音频或视频（提取音轨）文件选择过滤器 */
export const AUDIO_OR_VIDEO_DIALOG_FILTERS: FileDialogFilter[] = [
  {
    name: "音频与视频",
    extensions: [
      "mp3", "m4a", "m4r", "flac", "wav", "aiff", "aif", "caf", "ogg", "opus", "aac", "wma", "ac3", "dts", "mp2", "amr", "wv", "silk",
      "mp4", "mkv", "mov", "webm", "avi", "flv", "m4v", "ts", "m2ts", "wmv", "mpg", "vob",
    ],
  },
];

/** 外挂字幕与歌词文件选择过滤器 */
export const SUBTITLE_DIALOG_FILTERS: FileDialogFilter[] = [
  { name: "字幕与歌词文件", extensions: ["srt", "ass", "ssa", "vtt", "lrc"] },
];

/** 图片文件选择过滤器 */
export const IMAGE_DIALOG_FILTERS: FileDialogFilter[] = [
  {
    name: "图片与设计文件",
    extensions: [
      "png",
      "jpg",
      "jpeg",
      "webp",
      "avif",
      "heic",
      "heif",
      "svg",
      "svgz",
      "psd",
      "psb",
      "icns",
      "qoi",
      "apng",
      "bmp",
      "tiff",
      "tif",
      "gif",
      "ico",
      "tga",
      "pcx",
    ],
  },
  {
    name: "程序内嵌图标 (.exe / .dll)",
    extensions: ["exe", "dll"],
  },
];

export const LIVEPHOTO_DIALOG_FILTERS: FileDialogFilter[] = [
  {
    name: "实况与动态照片 (.heic / .jpg)",
    extensions: ["heic", "heif", "jpg", "jpeg"],
  },
  {
    name: "全部图片",
    extensions: ["heic", "heif", "jpg", "jpeg", "png", "webp"],
  },
];

/** 常见视频容器扩展名（用于体检返回前的即时 UI 预判，体检完毕以 `info.video` 为准） */
const VIDEO_EXTENSION_SET = new Set<string>([
  ".mp4",
  ".m4v",
  ".mov",
  ".mkv",
  ".webm",
  ".avi",
  ".flv",
  ".wmv",
  ".ts",
  ".m2ts",
  ".m3u8",
  ".mpg",
  ".mpeg",
]);

/** 判断扩展名是否属于常见视频容器 */
export function isVideoFileExtension(ext: string): boolean {
  return VIDEO_EXTENSION_SET.has(ext.trim().toLowerCase());
}

/** 按路径扩展名预判是否可能是视频文件 */
export function isLikelyVideoPath(filePath: string): boolean {
  return isVideoFileExtension(extractFileExtension(filePath));
}

/**
 * 根据源音轨编码推导最匹配的输出音频容器扩展名（与引擎 `AUDIO_ONLY_TARGETS` 保持一致）。
 * 当 `streamCopyCapable === true` 且未指定码率/声道/采样率改写时，`zpack audio convert` 将直接无损拷贝音轨。
 */
export function resolveNativeAudioTarget(codec: string): {
  ext: AudioFormatExt;
  streamCopyCapable: boolean;
} {
  const lower = codec.trim().toLowerCase();
  if (lower === "aac") {
    return { ext: ".m4a", streamCopyCapable: true };
  }
  if (lower === "mp3") {
    return { ext: ".mp3", streamCopyCapable: true };
  }
  if (lower === "opus") {
    return { ext: ".opus", streamCopyCapable: true };
  }
  if (lower === "flac") {
    return { ext: ".flac", streamCopyCapable: true };
  }
  if (lower === "pcm_s16le") {
    return { ext: ".wav", streamCopyCapable: true };
  }
  if (lower.startsWith("pcm_")) {
    return { ext: ".wav", streamCopyCapable: false };
  }
  if (lower === "vorbis") {
    return { ext: ".ogg", streamCopyCapable: false };
  }
  return { ext: ".m4a", streamCopyCapable: false };
}

/** 判断音频输出格式是否为无损格式 */
export function isLosslessAudioFormat(ext: AudioFormatExt): boolean {
  return LOSSLESS_AUDIO_SET.has(ext);
}

/** 从文件名提取带点的原始扩展名（经 `pathe.extname`，无扩展名或纯点文件返回空串） */
export function extractFileExtension(filePath: string): string {
  const leaf = displayLeafName(filePath);
  const ext = extname(leaf);
  if (!ext || ext === leaf || ext === ".") {
    return "";
  }
  return ext;
}

/** 图片压缩产物扩展名：源文件为 .jpg / .jpeg 时原样保留大小写，否则统一 .jpg */
export function imageCompressExtension(filePath: string): string {
  const ext = extractFileExtension(filePath);
  const lower = ext.toLowerCase();
  return lower === ".jpg" || lower === ".jpeg" ? ext : ".jpg";
}

/** 根据魔数字节识别浏览器可直接渲染的图片 MIME 类型 */
export function detectPreviewMime(bytes: Uint8Array): string | null {
  if (bytes.length >= 8 && bytes[0] === 0x89 && bytes[1] === 0x50 && bytes[2] === 0x4e && bytes[3] === 0x47) {
    return "image/png";
  }
  if (bytes.length >= 3 && bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff) {
    return "image/jpeg";
  }
  if (bytes.length >= 6 && bytes[0] === 0x47 && bytes[1] === 0x49 && bytes[2] === 0x46) {
    return "image/gif";
  }
  if (
    bytes.length >= 12 &&
    bytes[0] === 0x52 &&
    bytes[1] === 0x49 &&
    bytes[2] === 0x46 &&
    bytes[3] === 0x46 &&
    bytes[8] === 0x57 &&
    bytes[9] === 0x45 &&
    bytes[10] === 0x42 &&
    bytes[11] === 0x50
  ) {
    return "image/webp";
  }
  if (bytes.length >= 2 && bytes[0] === 0x42 && bytes[1] === 0x4d) {
    return "image/bmp";
  }
  const headLen = Math.min(bytes.length, 512);
  if (headLen >= 5) {
    const headText = new TextDecoder("utf-8", { fatal: false })
      .decode(bytes.subarray(0, headLen))
      .trimStart()
      .toLowerCase();
    if (headText.startsWith("<svg") || (headText.startsWith("<?xml") && headText.includes("<svg"))) {
      return "image/svg+xml";
    }
  }
  return null;
}

/** 将底色字符串转为 CSS 可预览色值（空串或 transparent 返回 null 代表透明） */
export function resolvePreviewCssColor(rawColor: string): string | null {
  const trimmed = rawColor.trim();
  if (!trimmed || trimmed.toLowerCase() === "transparent") {
    return null;
  }
  if (/^[0-9a-fA-F]{6}([0-9a-fA-F]{2})?$/.test(trimmed)) {
    return `#${trimmed}`;
  }
  return trimmed;
}
