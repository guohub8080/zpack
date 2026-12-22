import { Check, ChevronDown, Copy, Cpu, Film, Flame, Loader2, Music, Sparkles, TriangleAlert, Wand2 } from "lucide-react";
import { useEffect, useState } from "react";
import {
  AudioClipPanel,
  AudioCoverPanel,
  AudioFilterPanel,
  AudioMergePanel,
  AudioMetadataPanel,
  AudioMixPanel,
  AudioSplitPanel,
} from "@/components/media/AudioToolPanels";
import {
  VideoClipPanel,
  VideoCoverPanel,
  VideoCropPanel,
  VideoDelogoPanel,
  VideoDemuxPanel,
  VideoFilterPanel,
  VideoGifPanel,
  VideoInsertFramePanel,
  VideoMergePanel,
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
import { EmptyDropHero, OpenSettingRow, OutputDirField } from "@/components/ui/SettingRow";
import { useApp, type AudioToolKey, type VideoToolKey } from "@/context/AppContext";
import {
  computeMultiProfileOutputs,
  computeSuffixedOutput,
  pickFiles,
  resolveParentDir,
  runBriefCommand,
  validateMediaFieldRemote,
} from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { displayLeafName, humanSize } from "@/lib/format";
import {
  AUDIO_BITRATE_CHIPS,
  AUDIO_COMPRESS_MODE_OPTIONS,
  AUDIO_FORMAT_OPTIONS,
  AUDIO_OR_VIDEO_DIALOG_FILTERS,
  AUDIO_SAMPLE_RATE_CHIPS,
  VIDEO_CODEC_OPTIONS,
  VIDEO_DIALOG_FILTERS,
  VIDEO_FORMAT_OPTIONS,
  VIDEO_HWACCEL_OPTIONS,
  VIDEO_SCENE_PRESETS,
  VIDEO_SCREEN_OPTIONS,
  VIDEO_TARGET_MODE_OPTIONS,
  describeBakeableKind,
  extractFileExtension,
  formatAudioChannels,
  formatMediaBitrate,
  formatMediaDuration,
  formatMediaInfoText,
  isLosslessAudioFormat,
  isVideoCodecCompatible,
  isVideoFileExtension,
  resolveNativeAudioTarget,
  type AudioChannelMode,
  type AudioCompressMode,
  type AudioFormatExt,
  type AudioOutputChoice,
  type MediaAdviceItem,
  type MediaInfoReport,
  type VideoCodecOption,
  type VideoFormatExt,
  type VideoHwAccelMode,
  type VideoScreenPreset,
  type VideoTargetMode,
} from "@/lib/mediaSpec";

/** 100MB 字节数（用于估算提示） */
const BYTES_100MB = 100 * 1024 * 1024;

/** 25MB 字节数（用于估算提示） */
const BYTES_25MB = 25 * 1024 * 1024;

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
        setDefaultDir(dir ?? "");
      }
    });
    return () => {
      cancelled = true;
    };
  }, [sourcePath]);
  return defaultDir;
}

/** 通用快捷值芯片行 */
function QuickValueChips({
  values,
  current,
  disabled = false,
  onSelect,
}: {
  values: string[];
  current: string;
  disabled?: boolean;
  onSelect: (value: string) => void;
}) {
  const normalized = current.trim().toLowerCase();
  return (
    <div className="mt-1.5 flex flex-wrap items-center gap-1.5">
      {values.map((item) => {
        const active = !disabled && normalized === item.toLowerCase();
        return (
          <button
            key={item}
            type="button"
            disabled={disabled}
            onClick={() => onSelect(active ? "" : item)}
            className={cn(
              "h-6 cursor-pointer rounded-md border px-2 font-mono text-[11.5px] transition-colors disabled:cursor-not-allowed disabled:opacity-45",
              active
                ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_11%,var(--surface))] font-medium text-[var(--primary)]"
                : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:border-[var(--border-strong)] hover:text-[var(--foreground)]",
            )}
          >
            {item}
          </button>
        );
      })}
    </div>
  );
}

/** 体检信息徽章小胶囊 */
function SpecPill({
  children,
  accent = false,
}: {
  children: React.ReactNode;
  accent?: boolean;
}) {
  return (
    <span
      className={cn(
        "inline-flex items-center rounded-md px-2 py-0.5 font-mono text-[11px] tabular-nums",
        accent
          ? "bg-[color-mix(in_srgb,var(--primary)_11%,transparent)] font-medium text-[var(--primary)]"
          : "bg-[var(--surface-hover)] text-[var(--foreground)]/85",
      )}
    >
      {children}
    </span>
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
  const flag = advice.flag?.trim() ?? "";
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

/** 拖入视频后直接展示的完整体检信息栏 + 可烘焙显示元数据直控条（全 5 个视频工具页复用） */
function VideoInfoInspectSection({
  sourcePath,
  inspecting,
  info,
  inspectError,
  outDirOverride,
  bakeChecked,
  onToggleBake,
}: {
  sourcePath: string;
  inspecting: boolean;
  info: MediaInfoReport | null;
  inspectError: string;
  outDirOverride: string;
  /** 仅「视频转换压缩」页传入：控制导出时是否携带 `--bake` 单遍同步烘焙 */
  bakeChecked?: boolean;
  onToggleBake?: () => void;
}) {
  const { launchTask, pushToast } = useApp();
  const [bakingNow, setBakingNow] = useState(false);

  const handleQuickBake = async () => {
    if (!sourcePath || bakingNow) return;
    setBakingNow(true);
    try {
      const ext = extractFileExtension(sourcePath) || ".mp4";
      const safeExt = [".mp4", ".mkv", ".mov", ".webm"].includes(ext.toLowerCase()) ? ext : ".mp4";
      const outputPath = await computeSuffixedOutput(sourcePath, `-baked${safeExt}`, outDirOverride);
      if (!outputPath) {
        pushToast("error", "无法推导烘焙输出路径");
        return;
      }
      const folder = await resolveParentDir(outputPath);
      await launchTask({
        title: displayLeafName(sourcePath),
        verb: "烘焙显示元数据",
        summarizeKind: "media-studio",
        summaryHint: info?.bakeable.map((kind) => describeBakeableKind(kind, info)).join(" / "),
        args: ["media", "bake", sourcePath, outputPath],
        workingDir: folder,
        folder,
        product: outputPath,
      });
    } finally {
      setBakingNow(false);
    }
  };

  const videoStream = info?.video ?? null;
  const audioStream = info?.audio ?? null;
  const displayWidth = info?.displayWidth || videoStream?.width || 0;
  const displayHeight = info?.displayHeight || videoStream?.height || 0;
  const storageDiffers =
    Boolean(videoStream) &&
    videoStream !== null &&
    videoStream.width > 0 &&
    videoStream.height > 0 &&
    (displayWidth !== videoStream.width || displayHeight !== videoStream.height);
  const hasNonSquareSar =
    Boolean(videoStream) &&
    videoStream !== null &&
    videoStream.sarNum > 0 &&
    videoStream.sarDen > 0 &&
    videoStream.sarNum !== videoStream.sarDen;
  const durationLabel = info ? formatMediaDuration(info.durationSeconds) : "";
  const fpsLabel = videoStream && videoStream.fps > 0 ? `${Math.round(videoStream.fps)}fps` : "";
  const videoBitrateLabel = videoStream ? formatMediaBitrate(videoStream.bitrate) : "";
  const audioBitrateLabel = audioStream ? formatMediaBitrate(audioStream.bitrate) : "";
  const hasBakeable = Boolean(info && info.bakeable.length > 0);

  return (
    <>
      <div className="border-t border-[var(--border)]/80 bg-[var(--bg)]/45 px-3.5 py-2">
        {inspecting ? (
          <div className="flex items-center gap-2 text-[12px] text-[var(--muted-foreground)]">
            <Loader2 className="h-3.5 w-3.5 animate-spin text-[var(--primary)]" />
            正在读取视频分辨率、帧率、旋转角与色彩元数据…
          </div>
        ) : info ? (
          <div className="flex flex-wrap items-center gap-1.5">
            {info.format && <SpecPill>{info.format.toUpperCase()}</SpecPill>}
            {displayWidth > 0 && displayHeight > 0 && (
              <SpecPill accent>
                <Film className="mr-1 h-3 w-3" />
                {storageDiffers && videoStream
                  ? `${displayWidth}×${displayHeight}（存储 ${videoStream.width}×${videoStream.height}）`
                  : `${displayWidth}×${displayHeight}`}
                {fpsLabel ? ` · ${fpsLabel}` : ""}
              </SpecPill>
            )}
            {videoStream?.isVfr && <SpecPill accent>VFR 变帧率</SpecPill>}
            {durationLabel && <SpecPill>{durationLabel}</SpecPill>}
            {videoStream?.codec && (
              <SpecPill>
                {videoStream.codec.toUpperCase()}
                {videoBitrateLabel ? ` · ${videoBitrateLabel}` : ""}
              </SpecPill>
            )}
            {videoStream && isHdrTransfer(videoStream.transfer) && (
              <SpecPill accent>HDR ({videoStream.transfer === "smpte2084" ? "PQ" : "HLG"})</SpecPill>
            )}
            {videoStream?.colorSpace && videoStream.colorSpace !== "unknown" && (
              <SpecPill>
                {videoStream.colorSpace}
                {videoStream.colorRange ? ` · ${videoStream.colorRange}` : ""}
              </SpecPill>
            )}
            {hasNonSquareSar && videoStream && (
              <SpecPill accent>
                SAR {videoStream.sarNum}:{videoStream.sarDen}
              </SpecPill>
            )}
            {info.rotation !== 0 && <SpecPill accent>旋转 {info.rotation}°</SpecPill>}
            {audioStream?.codec && (
              <SpecPill>
                {audioStream.codec.toUpperCase()}
                {audioStream.sampleRate > 0 ? ` · ${(audioStream.sampleRate / 1000).toFixed(1)}kHz` : ""}
                {audioStream.channels > 0 ? ` · ${formatAudioChannels(audioStream.channels)}` : ""}
                {audioBitrateLabel ? ` · ${audioBitrateLabel}` : ""}
              </SpecPill>
            )}
            <button
              type="button"
              onClick={async () => {
                await navigator.clipboard.writeText(formatMediaInfoText(sourcePath, info));
                pushToast("success", "已复制视频体检详情到剪贴板");
              }}
              title="复制详细媒体信息"
              className="ml-auto inline-flex h-6 cursor-pointer items-center gap-1 rounded-md border border-[var(--border)] bg-[var(--surface)] px-2 text-[11px] text-[var(--muted-foreground)] transition-colors hover:border-[var(--border-strong)] hover:text-[var(--foreground)]"
            >
              <Copy className="h-3 w-3" />
              复制体检
            </button>
          </div>
        ) : inspectError ? (
          <div className="text-[12px] text-[var(--muted-foreground)]">
            {inspectError}（仍可直接处理）
          </div>
        ) : null}
      </div>

      {/* 检测到可烘焙显示元数据（旋转 / 非方像素 SAR / VFR / HDR）：直接就地选定是否烘焙 */}
      {hasBakeable && info && (
        <div className="flex flex-wrap items-center justify-between gap-2 border-t border-[var(--border)]/80 bg-[color-mix(in_srgb,#f59e0b_7%,var(--surface))] px-3.5 py-2">
          <div className="flex min-w-0 flex-wrap items-center gap-1.5 text-[12px] text-[var(--foreground)]">
            <Flame className="h-3.5 w-3.5 shrink-0 text-amber-500" />
            <span className="font-medium">检测到可烘焙元数据：</span>
            <span className="text-[var(--muted-foreground)]">
              {info.bakeable.map((kind) => describeBakeableKind(kind, info)).join(" · ")}
            </span>
          </div>
          <div className="flex shrink-0 flex-wrap items-center gap-1.5">
            {onToggleBake && (
              <button
                type="button"
                onClick={onToggleBake}
                className={cn(
                  "inline-flex h-6.5 cursor-pointer items-center gap-1 rounded-md border px-2 text-[11.5px] font-medium transition-colors",
                  bakeChecked
                    ? "border-[var(--primary)] bg-[var(--primary)] text-white"
                    : "border-[var(--border-strong)] bg-[var(--surface)] text-[var(--foreground)] hover:border-[var(--primary)] hover:text-[var(--primary)]",
                )}
              >
                {bakeChecked && <Check className="h-3 w-3" />}
                {bakeChecked ? "已开启：导出时烘焙进像素" : "导出时烘焙进像素"}
              </button>
            )}
            <button
              type="button"
              disabled={bakingNow}
              onClick={() => void handleQuickBake()}
              className="inline-flex h-6.5 cursor-pointer items-center gap-1 rounded-md border border-[var(--border)] bg-[var(--surface)] px-2 text-[11.5px] text-[var(--muted-foreground)] transition-colors hover:border-[var(--border-strong)] hover:text-[var(--foreground)] disabled:opacity-50"
            >
              <Flame className="h-3 w-3" />
              {onToggleBake ? "仅立即烘焙" : "先烘焙进像素"}
            </button>
          </div>
        </div>
      )}
    </>
  );
}

/**
 * 1. 视频转换压缩页：
 * 合并原「视频转换」与「视频压缩」，集 `media info` 实时体检、智能压缩建议一键采纳、
 * 8 个内置场景预设、无损直拷转封装、目标体积瘦身、分辨率与编码器控制于一体。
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
  const [submitting, setSubmitting] = useState(false);
  const [extraProfiles, setExtraProfiles] = useState<string[]>([]);
  const [hwProbing, setHwProbing] = useState(false);
  const [hwSummary, setHwSummary] = useState<string>("");
  const defaultParentDir = useDefaultParentDir(videoStudioState.sourcePath);

  const handleProbeHwAccel = async () => {
    setHwProbing(true);
    try {
      const reply = await runBriefCommand(["media", "hwaccel"]);
      if (reply.exit_code === 0 && reply.data) {
        const parsed = JSON.parse(reply.data) as {
          ffmpeg_available?: boolean;
          source?: string;
          encoders?: { family: string; codec: string; encoder: string }[];
        };
        const sourceTag = parsed.source === "external" ? "（外置 FFmpeg）" : "（内置静态）";
        if (!parsed.ffmpeg_available) {
          setHwSummary("未找到 FFmpeg——请安装到 PATH 或配置环境变量 ZPACK_FFMPEG_DIR");
        } else if (!parsed.encoders || parsed.encoders.length === 0) {
          setHwSummary(`仅检测到 CPU 软件编码器${sourceTag}`);
        } else {
          const names = Array.from(new Set(parsed.encoders.map((item) => item.family.toUpperCase())));
          setHwSummary(`检测到可用硬件加速${sourceTag}：${names.join(" / ")}（共 ${parsed.encoders.length} 个编码器）`);
        }
      } else {
        setHwSummary(reply.error_info || "探测硬件编码器失败");
      }
    } catch (error) {
      setHwSummary(String(error));
    } finally {
      setHwProbing(false);
    }
  };

  useEffect(() => {
    if (videoStudioState.targetMode !== "custom") {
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
  }, [videoStudioState.targetMode, videoStudioState.customTarget]);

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
        title="拖入视频转换或压缩"
        description="自动体检分辨率、帧率与编码，内置微信 / B站 / 抖音 / YouTube / iPhone 等场景预设，兼容轨道优先无损直拷"
        fileLabel="选择视频…"
        onPickFiles={handleBrowse}
      />
    );
  }

  const activePreset =
    VIDEO_SCENE_PRESETS.find((item) => item.id === videoStudioState.presetId) ?? null;
  const presetHasCap = Boolean(activePreset && activePreset.maxSizeBytes > 0);
  const targetArg = activePreset
    ? ""
    : videoStudioState.targetMode === "custom"
      ? videoStudioState.customTarget.trim()
      : videoStudioState.targetMode === "none"
        ? ""
        : videoStudioState.targetMode;
  const customMissing =
    !activePreset && videoStudioState.targetMode === "custom" && targetArg.length === 0;
  const useCompressCommand = activePreset ? presetHasCap : targetArg.length > 0;
  const effectiveExt: VideoFormatExt = activePreset ? ".mp4" : videoStudioState.format;
  const effectiveCodec: VideoCodecOption = isVideoCodecCompatible(
    effectiveExt,
    videoStudioState.codec,
  )
    ? videoStudioState.codec
    : "";

  const activeAdvancedCount =
    (!activePreset && videoStudioState.screen !== "" ? 1 : 0) +
    (effectiveCodec !== "" ? 1 : 0) +
    (videoStudioState.crf.trim() !== "" ? 1 : 0) +
    (videoStudioState.twoPass ? 1 : 0) +
    (videoStudioState.hwaccel !== "off" ? 1 : 0) +
    extraProfiles.length;

  const canStart =
    Boolean(videoStudioState.sourcePath) &&
    !submitting &&
    !customMissing &&
    (Boolean(activePreset) || !customTargetError);

  const sourceBytes = videoStudioState.info?.sizeBytes || videoStudioState.sourceSize || 0;
  const targetHint = (() => {
    if (activePreset) {
      return presetHasCap ? `预设上限 ${humanSize(activePreset.maxSizeBytes)}` : "由场景预设控制";
    }
    if (videoStudioState.targetMode === "none") {
      return "尽量无损直拷";
    }
    if (videoStudioState.targetMode === "50%" && sourceBytes > 0) {
      return `预计 ≈ ${humanSize(Math.round(sourceBytes * 0.5))}`;
    }
    if (videoStudioState.targetMode === "100MB") {
      return sourceBytes > 0 && sourceBytes <= BYTES_100MB ? "源已小于 100MB" : "压到 100MB 内";
    }
    if (videoStudioState.targetMode === "25MB") {
      return sourceBytes > 0 && sourceBytes <= BYTES_25MB ? "源已小于 25MB" : "压到 25MB 内";
    }
    return "支持 % 或 MB";
  })();

  const handleStart = async () => {
    if (!canStart) {
      return;
    }
    setSubmitting(true);
    try {
      const suffix = activePreset
        ? `-${activePreset.id}.mp4`
        : useCompressCommand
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
      if (!activePreset && videoStudioState.crf.trim()) {
        args.push("--crf", videoStudioState.crf.trim());
      }
      if (useCompressCommand && videoStudioState.twoPass) {
        args.push("--two-pass");
      }
      if (videoStudioState.hwaccel !== "off") {
        args.push("--hwaccel", videoStudioState.hwaccel);
      }
      if (videoStudioState.bakeMetadata) {
        args.push("--bake");
      }

      const folder = await resolveParentDir(outputPath);
      await launchTask({
        title: displayLeafName(videoStudioState.sourcePath),
        verb: useCompressCommand ? "压缩" : "转换",
        summarizeKind: useCompressCommand ? "video-compress" : "video-convert",
        args,
        workingDir: folder,
        folder,
        product: outputPath,
      });

      // 一源多配置（Multi-Profile）：附加多格式/场景同步派发到并发队列
      if (extraProfiles.length > 0) {
        const extraSuffixes = extraProfiles.map((key) =>
          key === "wechat" ? "-wechat.mp4" : key === "audio-mp3" ? ".mp3" : key,
        );
        const extraOutputs = await computeMultiProfileOutputs(
          videoStudioState.sourcePath,
          extraSuffixes,
          videoStudioState.outDirOverride,
        );
        for (let idx = 0; idx < extraProfiles.length; idx += 1) {
          const profileKey = extraProfiles[idx];
          const extraOut = extraOutputs[idx];
          if (!extraOut) continue;
          const extraFolder = await resolveParentDir(extraOut);
          const extraArgs =
            profileKey === "wechat"
              ? ["media", "compress", videoStudioState.sourcePath, "--output", extraOut, "--preset", "wechat"]
              : profileKey === "audio-mp3"
                ? ["audio", "convert", videoStudioState.sourcePath, extraOut]
                : ["media", "convert", videoStudioState.sourcePath, extraOut];
          await launchTask({
            title: `${displayLeafName(videoStudioState.sourcePath)} (${profileKey})`,
            verb: profileKey === "audio-mp3" ? "提取音轨" : "多配置导出",
            summarizeKind: profileKey === "audio-mp3" ? "audio-convert" : "video-convert",
            args: extraArgs,
            workingDir: extraFolder,
            folder: extraFolder,
            product: extraOut,
            navigateToTasks: false,
          });
        }
      }
    } finally {
      setSubmitting(false);
    }
  };

  const info = videoStudioState.info;

  const baseCta = customMissing
    ? "请填写目标体积"
    : activePreset
      ? `按「${activePreset.label}」导出`
      : useCompressCommand
        ? "压缩视频"
        : `转换为 ${effectiveExt.slice(1).toUpperCase()}`;
  const ctaLabel =
    !customMissing && videoStudioState.bakeMetadata ? `${baseCta}（含烘焙）` : baseCta;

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

        {/* 体检指标条 + 可烘焙显示元数据直控条 */}
        <VideoInfoInspectSection
          sourcePath={videoStudioState.sourcePath}
          inspecting={videoStudioState.inspecting}
          info={info}
          inspectError={videoStudioState.inspectError}
          outDirOverride={videoStudioState.outDirOverride}
          bakeChecked={videoStudioState.bakeMetadata}
          onToggleBake={() =>
            setVideoStudioState((prev) => ({ ...prev, bakeMetadata: !prev.bakeMetadata }))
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
                          const nextCodec = action.codec ?? prev.codec;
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
                            screen: action.screen ?? prev.screen,
                            codec: nextCodec,
                            advancedOpen: true,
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

      {/* 场景预设网格：一键适配社交/通信/设备规格，点「自定义」或复点取消 */}
      <div className="mt-4">
        <div className="flex items-center justify-between pb-2">
          <span className="text-[13px] font-medium text-[var(--foreground)]">场景预设</span>
          {activePreset && (
            <button
              type="button"
              onClick={() => setVideoStudioState((prev) => ({ ...prev, presetId: "" }))}
              className="cursor-pointer text-[12px] text-[var(--primary)] hover:underline"
            >
              切回自定义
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

      {/* 主参数区 */}
      <div className="mt-4 space-y-1">
        <OpenSettingRow
          label="输出格式"
          hint={activePreset ? "预设固定 MP4" : "支持 MP4 / MKV / MOV / WebM / AVI / FLV / WMV / MPG / VOB / TS / M2TS / 3GP / 3G2 / OGV / SWF"}
        >
          <Select<VideoFormatExt>
            ariaLabel="输出视频格式"
            disabled={Boolean(activePreset)}
            value={effectiveExt}
            minMenuWidth={196}
            className="w-full max-w-[210px]"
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
        </OpenSettingRow>

        <OpenSettingRow label="体积目标" hint={targetHint} alignTop>
          <div className="space-y-2">
            <div className="flex flex-wrap items-center gap-2.5">
              <SegmentedControl<VideoTargetMode>
                ariaLabel="体积目标"
                value={activePreset ? "none" : videoStudioState.targetMode}
                options={VIDEO_TARGET_MODE_OPTIONS.map((item) => ({
                  ...item,
                  disabled: Boolean(activePreset),
                }))}
                onChange={(targetMode) =>
                  setVideoStudioState((prev) => ({ ...prev, targetMode }))
                }
              />
              {!activePreset && videoStudioState.targetMode === "custom" && (
                <input
                  type="text"
                  value={videoStudioState.customTarget}
                  onChange={(event) =>
                    setVideoStudioState((prev) => ({
                      ...prev,
                      customTarget: event.target.value,
                    }))
                  }
                  placeholder="如 80MB / 40%"
                  aria-label="自定义目标体积"
                  className="h-8.5 w-[148px] rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 font-mono text-[12.5px] text-[var(--foreground)] placeholder:font-sans placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none"
                />
              )}
            </div>
            {!activePreset && customTargetError && (
              <p className="text-[12px] text-[var(--danger)]">{customTargetError}</p>
            )}
          </div>
        </OpenSettingRow>

        <OpenSettingRow label="输出位置" hint="默认源文件旁" alignTop>
          <OutputDirField
            value={videoStudioState.outDirOverride}
            onChange={(outDirOverride) =>
              setVideoStudioState((prev) => ({ ...prev, outDirOverride }))
            }
            onPickDir={handlePickOutDir}
            defaultDir={defaultParentDir}
          />
        </OpenSettingRow>
      </div>

      {/* 高级画面与编码折叠卡 */}
      <div
        className={cn(
          "mt-3 overflow-hidden rounded-[10px] border border-[var(--border)] transition-colors duration-150",
          videoStudioState.advancedOpen ? "bg-[var(--surface)]" : "bg-transparent",
        )}
      >
        <button
          type="button"
          aria-expanded={videoStudioState.advancedOpen}
          onClick={() =>
            setVideoStudioState((prev) => ({ ...prev, advancedOpen: !prev.advancedOpen }))
          }
          className="flex w-full cursor-pointer items-center gap-2 px-3.5 py-2.5 text-left transition-colors duration-120 hover:bg-[var(--surface-hover)]/80"
        >
          <span className="text-[13px] text-[var(--foreground)]">画面与编码</span>
          {!videoStudioState.advancedOpen && activeAdvancedCount > 0 && (
            <span className="text-[12px] text-[var(--muted-foreground)]">
              已调整 {activeAdvancedCount} 项
            </span>
          )}
          <span className="flex-1" />
          <ChevronDown
            className={cn(
              "h-3.5 w-3.5 text-[var(--muted-foreground)] transition-transform duration-150",
              videoStudioState.advancedOpen && "rotate-180",
            )}
          />
        </button>

        {videoStudioState.advancedOpen && (
          <div className="space-y-1 border-t border-[var(--border)] px-3.5 pt-1.5 pb-2.5">
            <OpenSettingRow
              label="画面分辨率"
              hint={activePreset ? "由场景预设接管" : "等比适配上限"}
            >
              <Select<VideoScreenPreset>
                disabled={Boolean(activePreset)}
                value={activePreset ? "" : videoStudioState.screen}
                options={VIDEO_SCREEN_OPTIONS}
                ariaLabel="画面分辨率"
                minMenuWidth={184}
                className="w-full max-w-[196px]"
                onChange={(screen) => setVideoStudioState((prev) => ({ ...prev, screen }))}
              />
            </OpenSettingRow>

            <OpenSettingRow label="视频编码" hint="自动按容器优选">
              <SegmentedControl<VideoCodecOption>
                ariaLabel="视频编码"
                value={effectiveCodec}
                options={VIDEO_CODEC_OPTIONS.map((item) => ({
                  ...item,
                  disabled: !isVideoCodecCompatible(effectiveExt, item.value),
                }))}
                onChange={(codec) => setVideoStudioState((prev) => ({ ...prev, codec }))}
              />
            </OpenSettingRow>

            <OpenSettingRow label="恒定画质 CRF" hint="0–51，越小越清晰，留空自动" alignTop>
              <div>
                <input
                  type="text"
                  disabled={Boolean(activePreset)}
                  value={videoStudioState.crf}
                  onChange={(event) =>
                    setVideoStudioState((prev) => ({ ...prev, crf: event.target.value }))
                  }
                  placeholder="留空自动（建议 18–28）"
                  className="h-8.5 w-[180px] rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 font-mono text-[12.5px] text-[var(--foreground)] placeholder:font-sans placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none disabled:opacity-50"
                />
                <QuickValueChips
                  values={["18", "22", "26", "30"]}
                  current={videoStudioState.crf}
                  disabled={Boolean(activePreset)}
                  onSelect={(crf) => setVideoStudioState((prev) => ({ ...prev, crf }))}
                />
              </div>
            </OpenSettingRow>

            <OpenSettingRow label="双遍编码" hint="目标体积模式下更精准控制码率分配">
              <SegmentedControl<"off" | "on">
                ariaLabel="双遍编码"
                value={videoStudioState.twoPass ? "on" : "off"}
                options={[
                  { value: "off", label: "单遍（更快）" },
                  { value: "on", label: "2-Pass（体积更准）", disabled: !useCompressCommand },
                ]}
                onChange={(mode) =>
                  setVideoStudioState((prev) => ({ ...prev, twoPass: mode === "on" }))
                }
              />
            </OpenSettingRow>

            <OpenSettingRow label="GPU 硬编" hint="可自动探测本机显卡硬件加速" alignTop>
              <div className="space-y-1.5">
                <div className="flex flex-wrap items-center gap-2">
                  <Select<VideoHwAccelMode>
                    ariaLabel="GPU 硬件加速"
                    value={videoStudioState.hwaccel}
                    minMenuWidth={208}
                    className="w-[216px]"
                    options={VIDEO_HWACCEL_OPTIONS}
                    onChange={(hwaccel) => setVideoStudioState((prev) => ({ ...prev, hwaccel }))}
                  />
                  <Button
                    variant="outline"
                    size="sm"
                    disabled={hwProbing}
                    onClick={() => void handleProbeHwAccel()}
                  >
                    <Cpu className="h-3.5 w-3.5" />
                    {hwProbing ? "探测中…" : "探测 GPU"}
                  </Button>
                </div>
                {hwSummary && (
                  <p className="text-[11.5px] text-[var(--muted-foreground)]">{hwSummary}</p>
                )}
              </div>
            </OpenSettingRow>

            <OpenSettingRow label="一源多配置" hint="一次勾选额外同步导出多份成品" alignTop>
              <div className="flex flex-wrap gap-1.5">
                {[
                  { key: ".webm", label: "+ WebM" },
                  { key: ".mkv", label: "+ MKV" },
                  { key: ".mov", label: "+ MOV" },
                  { key: "wechat", label: "+ 微信 ≤25MB" },
                  { key: "audio-mp3", label: "+ 提取 MP3 音轨" },
                ].map((profile) => {
                  const active = extraProfiles.includes(profile.key);
                  return (
                    <button
                      key={profile.key}
                      type="button"
                      onClick={() =>
                        setExtraProfiles((prev) =>
                          active ? prev.filter((k) => k !== profile.key) : [...prev, profile.key],
                        )
                      }
                      className={cn(
                        "h-7 cursor-pointer rounded-md border px-2.5 text-[12px] transition-colors",
                        active
                          ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_11%,var(--surface))] font-medium text-[var(--primary)]"
                          : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:text-[var(--foreground)]",
                      )}
                    >
                      {profile.label}
                    </button>
                  );
                })}
              </div>
            </OpenSettingRow>
          </div>
        )}
      </div>

      {/* 主行动行 */}
      <div className="mt-6 flex items-center gap-2.5">
        <Button variant="danger-outline" size="lg" onClick={handleClear}>
          取消
        </Button>
        <Button variant="primary" size="lg" disabled={!canStart} onClick={() => void handleStart()}>
          {extraProfiles.length > 0 ? `${ctaLabel} + ${extraProfiles.length} 份附加` : ctaLabel}
        </Button>
      </div>
    </PageContainer>
  );
}

/** 独立视频工具页共用壳：各自独立的视频槽位 + 实时体检卡 + 复制体检 + 输出目录管理 */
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
          outDirOverride={slot.outDirOverride}
        />
      </div>

      {renderPanel({
        sourcePath: slot.sourcePath,
        extraPaths: slot.extraPaths,
        onChangeExtraPaths: (extraPaths) =>
          setVideoToolSlots((prev) => ({
            ...prev,
            [toolKey]: { ...prev[toolKey], extraPaths },
          })),
        info,
        outDirOverride: slot.outDirOverride,
        defaultParentDir,
        onChangeOutDir: (outDirOverride) =>
          setVideoToolSlots((prev) => ({
            ...prev,
            [toolKey]: { ...prev[toolKey], outDirOverride },
          })),
        onPickOutDir: handlePickOutDir,
      })}
    </PageContainer>
  );
}

/** 2. 视频剪辑页（区间无损快剪 / 逐帧精准裁剪） */
export function VideoClipPage() {
  return (
    <StandaloneVideoToolPage
      toolKey="video-clip"
      emptyTitle="拖入视频截取片段"
      emptyDescription="支持按起始与结束时间码无损关键帧快剪（秒出）或逐帧精准裁剪"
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
      emptyDescription="支持按段数、每段时长或单段目标体积均匀切分为多个片段，支持无损直切与重编码切片"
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
      emptyDescription="支持 0.25× 慢放到 4.0× 快进，音画同步且自动保持原音调"
      renderPanel={(props) => <VideoSpeedPanel {...props} />}
    />
  );
}

/** 5. 视频拼接页（多段视频首尾拼接） */
export function VideoMergePage() {
  return (
    <StandaloneVideoToolPage
      toolKey="video-merge"
      emptyTitle="拖入主视频开始多段拼接"
      emptyDescription="载入首个视频后可继续追加多段片段，按顺序首尾无缝合并"
      renderPanel={(props) => <VideoMergePanel {...props} />}
    />
  );
}

/** 6. 视频配乐消音页（静音 / 换音轨 / 混入背景音乐） */
export function VideoMuxPage() {
  return (
    <StandaloneVideoToolPage
      toolKey="video-mux"
      emptyTitle="拖入视频消音或添加配乐"
      emptyDescription="视频画面无损直拷不降质，支持一键静音、替换新音轨或按比例混入背景音乐"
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
      emptyDescription="将视频内的画面轨、音轨与内嵌字幕轨原封不动分离为独立文件（零重编码）"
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
      emptyDescription="支持左转 90°、右转 90°、倒置 180°、左右镜像、上下翻转，以及把手机旋转元数据烘焙进画面像素"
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
      emptyDescription="按像素起点坐标与宽高精确裁剪视频画面，轻松去除黑边或多余边缘"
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
      emptyDescription="支持配置多个坐标矩形与生效时间段，智能模糊或马赛克遮挡台标与水印"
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
      emptyDescription="支持中文文字与透明 PNG 图标水印，可自由调节位置、透明度、占比与起止时段"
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
      emptyDescription="支持外挂 SRT / ASS / VTT 软封装、硬烧录进画面，以及无损提取视频内嵌字幕轨"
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
      emptyDescription="支持画面防抖、降噪、反交错、黑白怀旧、16:9/9:16/1:1 画幅补边、亮度/对比度/饱和度调色与倒放"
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
      emptyDescription="无损流拷贝修改标题、作者、年份、简介等容器元数据，或一键清除全部隐私标签"
      renderPanel={(props) => <VideoMetadataPanel {...props} />}
    />
  );
}

/** 15. 视频转 GIF 页 */
export function VideoGifPage() {
  return (
    <StandaloneVideoToolPage
      toolKey="video-gif"
      emptyTitle="拖入视频生成高清 GIF 动图"
      emptyDescription="采用双遍最优调色板防锯齿，可自定义帧率、宽度与截取起止时间段"
      renderPanel={(props) => <VideoGifPanel {...props} />}
    />
  );
}

/** 16. 视频截图页 */
export function VideoScreenshotPage() {
  return (
    <StandaloneVideoToolPage
      toolKey="video-screenshot"
      emptyTitle="拖入视频截取高清静帧"
      emptyDescription="按指定时间码精准抽取单帧画面，导出 PNG 无损图或 JPG 静帧"
      renderPanel={(props) => <VideoScreenshotPanel {...props} />}
    />
  );
}

/** 17. 视频封面页 */
export function VideoCoverPage() {
  return (
    <StandaloneVideoToolPage
      toolKey="video-cover"
      emptyTitle="拖入视频嵌入封面缩略图"
      emptyDescription="将指定图片无损嵌入视频容器作为封面缩略图，资源管理器与播放器即刻展示"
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
      emptyDescription="在视频片头、片尾或任意指定时刻插入静态图片并保持指定停留时长"
      renderPanel={(props) => <VideoInsertFramePanel {...props} />}
    />
  );
}

/**
 * 一体化音频处理工作室：
 * 合并原「音频转换」与「音频压缩」，带 `audio info` 实时体检（时长/编码/码率/采样率/声道）。
 * 拖入视频时默认直接提取原音轨（同编码无损直拷秒出），并可按需转换格式或开启码率/声道压缩；
 * 拖入纯音频时支持保留原格式压缩或目标格式互转。
 */
export function AudioStudioPage() {
  const {
    audioStudioState,
    setAudioStudioState,
    selectSingleFileForPage,
    launchTask,
    pushToast,
  } = useApp();
  const [bitrateError, setBitrateError] = useState("");
  const [sampleRateError, setSampleRateError] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [extraAudioExts, setExtraAudioExts] = useState<AudioFormatExt[]>([]);
  const defaultParentDir = useDefaultParentDir(audioStudioState.sourcePath);

  const info: MediaInfoReport | null = audioStudioState.info;
  const sourceExtLower = extractFileExtension(audioStudioState.sourcePath).toLowerCase();
  const isVideoSource = Boolean(info?.video) || (!info && isVideoFileExtension(sourceExtLower));
  const audioStream = info?.audio ?? null;
  const videoMissingAudio = Boolean(info?.video && !info.audio);
  const nativeTarget = resolveNativeAudioTarget(audioStream?.codec ?? "");

  const isKeepMode = audioStudioState.outputChoice === "keep";
  const resolvedTargetExt: AudioFormatExt =
    audioStudioState.outputChoice === "keep"
      ? isVideoSource
        ? nativeTarget.ext
        : ((AUDIO_FORMAT_OPTIONS.find((item) => item.value === sourceExtLower)?.value ??
            nativeTarget.ext) as AudioFormatExt)
      : audioStudioState.outputChoice;
  const isLosslessOutput =
    audioStudioState.outputChoice === "keep"
      ? isVideoSource
        ? isLosslessAudioFormat(nativeTarget.ext)
        : sourceExtLower === ".flac" || sourceExtLower === ".wav"
      : isLosslessAudioFormat(audioStudioState.outputChoice);
  const effectiveCompressMode: AudioCompressMode = isLosslessOutput
    ? "none"
    : audioStudioState.compressMode;

  useEffect(() => {
    if (effectiveCompressMode !== "bitrate") {
      setBitrateError("");
      return;
    }
    const raw = audioStudioState.bitrate.trim();
    if (!raw) {
      setBitrateError("");
      return;
    }
    let cancelled = false;
    void validateMediaFieldRemote("bitrate", raw).then((issue) => {
      if (!cancelled) {
        setBitrateError(issue);
      }
    });
    return () => {
      cancelled = true;
    };
  }, [audioStudioState.bitrate, effectiveCompressMode]);

  useEffect(() => {
    const raw = audioStudioState.sampleRate.trim();
    if (!raw) {
      setSampleRateError("");
      return;
    }
    let cancelled = false;
    void validateMediaFieldRemote("sample-rate", raw).then((issue) => {
      if (!cancelled) {
        setSampleRateError(issue);
      }
    });
    return () => {
      cancelled = true;
    };
  }, [audioStudioState.sampleRate]);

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
        description="拖入视频默认无损提取原音轨并可按需转格式或压缩；拖入音频支持 MP3 / M4A / FLAC / WAV / AIFF / CAF / DTS / OGG / Opus 等全格式互转"
        fileLabel="选择音频或视频…"
        onPickFiles={handleBrowse}
      />
    );
  }

  const sourceBytes = info?.sizeBytes || audioStudioState.sourceSize || 0;
  const durationLabel = info ? formatMediaDuration(info.durationSeconds) : "";
  const sourceBitrateKbps =
    audioStream && audioStream.bitrate > 0 ? Math.round(audioStream.bitrate / 1000) : 0;
  const hasAudioReshape =
    audioStudioState.mono || audioStudioState.sampleRate.trim().length > 0;
  const activeAdvancedCount =
    (audioStudioState.mono ? 1 : 0) + (audioStudioState.sampleRate.trim() ? 1 : 0);

  const willStreamCopy =
    isVideoSource &&
    !videoMissingAudio &&
    isKeepMode &&
    nativeTarget.streamCopyCapable &&
    effectiveCompressMode === "none" &&
    !hasAudioReshape;
  const customBitrateMissing =
    effectiveCompressMode === "bitrate" && audioStudioState.bitrate.trim().length === 0;
  const audioNoOp = !isVideoSource && isKeepMode && effectiveCompressMode === "none" && !hasAudioReshape;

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
          label: "保持原格式",
          hint: sourceExtUpper ? `${sourceExtUpper} · 仅压缩` : "仅压缩",
        },
    ...AUDIO_FORMAT_OPTIONS.map((item) => ({
      value: item.value as AudioOutputChoice,
      label: item.label,
      hint: item.lossless ? "无损" : undefined,
    })),
  ];

  const outputFormatHint = isVideoSource
    ? isKeepMode
      ? willStreamCopy
        ? "保留原编码无损提取"
        : effectiveCompressMode !== "none" || hasAudioReshape
          ? `封装为 ${nativeExtUpper} 并按参数重编`
          : `自动封装为 ${nativeExtUpper}`
      : `提取并转为 ${targetExtUpper}`
    : isKeepMode
      ? "原格式压缩瘦身"
      : `转为 ${targetExtUpper}`;

  const compressModeHint = (() => {
    if (isLosslessOutput) {
      return "无损格式不可调码率";
    }
    if (effectiveCompressMode === "none") {
      return willStreamCopy
        ? "无损直拷原音轨"
        : isVideoSource
          ? "按默认音质提取"
          : "保留原音质转换";
    }
    if (effectiveCompressMode === "half") {
      if (sourceBitrateKbps > 384) {
        return "高码率/无损源压至 192k";
      }
      if (sourceBitrateKbps > 32) {
        return `预计 ≈ ${Math.max(32, Math.round(sourceBitrateKbps / 2))}k`;
      }
      if (sourceBitrateKbps > 0) {
        return "源码率已 ≤ 32k";
      }
      return "约 96k（源未标码率）";
    }
    return "自定义目标码率";
  })();

  const canStart =
    Boolean(audioStudioState.sourcePath) &&
    !audioStudioState.inspecting &&
    !submitting &&
    !videoMissingAudio &&
    !customBitrateMissing &&
    !audioNoOp &&
    !bitrateError &&
    !sampleRateError;

  const handleStart = async () => {
    if (!canStart) {
      return;
    }
    setSubmitting(true);
    try {
      const sampleRate = audioStudioState.sampleRate.trim();
      const explicitBitrate = audioStudioState.bitrate.trim();
      const appendShapeFlags = (args: string[]) => {
        if (sampleRate) {
          args.push("--sample-rate", sampleRate);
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

      let args: string[];
      let verb: string;
      let summarizeKind: "audio-convert" | "audio-compress";

      if (effectiveCompressMode === "half") {
        // 无损/超高码率源或未标码率源转为有损时给出合理码率上限；常规有损源直调 `audio compress` 按 50% 压缩
        if (sourceBitrateKbps > 384) {
          args = ["audio", "convert", audioStudioState.sourcePath, outputPath, "--bitrate", "192k"];
        } else if (sourceBitrateKbps === 0) {
          args = ["audio", "convert", audioStudioState.sourcePath, outputPath, "--bitrate", "96k"];
        } else if (sourceBitrateKbps <= 32) {
          args = ["audio", "convert", audioStudioState.sourcePath, outputPath, "--bitrate", "32k"];
        } else {
          args = ["audio", "compress", audioStudioState.sourcePath, "--output", outputPath];
        }
        appendShapeFlags(args);
        verb = isVideoSource ? "提取并压缩" : isKeepMode ? "压缩" : "转换并压缩";
        summarizeKind = "audio-compress";
      } else if (effectiveCompressMode === "bitrate") {
        args = [
          "audio",
          "convert",
          audioStudioState.sourcePath,
          outputPath,
          "--bitrate",
          explicitBitrate,
        ];
        appendShapeFlags(args);
        verb = isVideoSource ? "提取并压缩" : isKeepMode ? "压缩" : "转换并压缩";
        summarizeKind = "audio-compress";
      } else {
        args = ["audio", "convert", audioStudioState.sourcePath, outputPath];
        appendShapeFlags(args);
        verb = isVideoSource ? (isKeepMode ? "提取音轨" : "提取并转换") : "转换";
        summarizeKind = "audio-convert";
      }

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

      if (extraAudioExts.length > 0) {
        const extraOutputs = await computeMultiProfileOutputs(
          audioStudioState.sourcePath,
          extraAudioExts,
          audioStudioState.outDirOverride,
        );
        for (let idx = 0; idx < extraAudioExts.length; idx += 1) {
          const outPath = extraOutputs[idx];
          if (!outPath) continue;
          const extraFolder = await resolveParentDir(outPath);
          await launchTask({
            title: `${displayLeafName(audioStudioState.sourcePath)} (${extraAudioExts[idx].slice(1).toUpperCase()})`,
            verb: "多格式导出",
            summarizeKind: "audio-convert",
            args: ["audio", "convert", audioStudioState.sourcePath, outPath],
            workingDir: extraFolder,
            folder: extraFolder,
            product: outPath,
            navigateToTasks: false,
          });
        }
      }
    } finally {
      setSubmitting(false);
    }
  };

  const ctaLabel = (() => {
    if (audioStudioState.inspecting) {
      return "正在识别音轨…";
    }
    if (videoMissingAudio) {
      return "视频不含音轨";
    }
    if (customBitrateMissing) {
      return "请填写目标码率";
    }
    if (audioNoOp) {
      return "请选择压缩或目标格式";
    }
    if (isVideoSource) {
      if (willStreamCopy) {
        return `无损提取音轨 (.${targetExtUpper})`;
      }
      if (effectiveCompressMode !== "none") {
        return `提取并压缩为 ${targetExtUpper}`;
      }
      if (isKeepMode) {
        return `提取音轨 (.${targetExtUpper})`;
      }
      return `提取并转为 ${targetExtUpper}`;
    }
    if (isKeepMode) {
      return "压缩音频";
    }
    if (effectiveCompressMode !== "none") {
      return `转换并压缩为 ${targetExtUpper}`;
    }
    return `转换为 ${targetExtUpper}`;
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

        <div className="border-t border-[var(--border)]/80 bg-[var(--bg)]/45 px-3.5 py-2">
          {audioStudioState.inspecting ? (
            <div className="flex items-center gap-2 text-[12px] text-[var(--muted-foreground)]">
              <Loader2 className="h-3.5 w-3.5 animate-spin text-[var(--primary)]" />
              正在读取音轨编码、码率与采样率…
            </div>
          ) : info ? (
            <div className="flex flex-wrap items-center gap-1.5">
              {videoMissingAudio ? (
                <span className="inline-flex items-center gap-1 rounded-md bg-[color-mix(in_srgb,var(--danger)_12%,transparent)] px-2 py-0.5 text-[11px] font-medium text-[var(--danger)]">
                  <TriangleAlert className="h-3 w-3" />
                  该视频不含音轨
                </span>
              ) : isVideoSource ? (
                <>
                  <SpecPill accent>
                    <Music className="mr-1 h-3 w-3" />
                    提取音轨
                  </SpecPill>
                  {willStreamCopy && (
                    <span className="inline-flex items-center rounded-md bg-[color-mix(in_srgb,var(--success)_13%,transparent)] px-2 py-0.5 text-[11px] font-medium text-[var(--success)]">
                      无损直拷
                    </span>
                  )}
                </>
              ) : null}
              {durationLabel && <SpecPill>{durationLabel}</SpecPill>}
              {audioStream?.codec && <SpecPill accent>{audioStream.codec.toUpperCase()}</SpecPill>}
              {audioStream && audioStream.bitrate > 0 && (
                <SpecPill>{formatMediaBitrate(audioStream.bitrate)}</SpecPill>
              )}
              {audioStream && audioStream.sampleRate > 0 && (
                <SpecPill>{(audioStream.sampleRate / 1000).toFixed(1)} kHz</SpecPill>
              )}
              {audioStream && audioStream.channels > 0 && (
                <SpecPill>{formatAudioChannels(audioStream.channels)}</SpecPill>
              )}
              <button
                type="button"
                onClick={async () => {
                  await navigator.clipboard.writeText(
                    formatMediaInfoText(audioStudioState.sourcePath, info),
                  );
                  pushToast("success", "已复制音频体检详情到剪贴板");
                }}
                title="复制详细媒体信息"
                className="ml-auto inline-flex h-6 cursor-pointer items-center gap-1 rounded-md border border-[var(--border)] bg-[var(--surface)] px-2 text-[11px] text-[var(--muted-foreground)] transition-colors hover:border-[var(--border-strong)] hover:text-[var(--foreground)]"
              >
                <Copy className="h-3 w-3" />
                复制体检
              </button>
            </div>
          ) : audioStudioState.inspectError ? (
            <div className="text-[12px] text-[var(--muted-foreground)]">
              {audioStudioState.inspectError}（仍可直接转换或压缩）
            </div>
          ) : null}
        </div>
      </div>

      {(sourceExtLower === ".silk" || sourceExtLower === ".amr") && (
        <div className="mt-3 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 py-2 text-[12px] text-[var(--muted-foreground)]">
          已识别微信/QQ 语音后缀：若为 SILK v3 格式，引擎将自动调用本机 <span className="font-mono">silk_v3_decoder</span> 桥接解码。
        </div>
      )}

      {/* 主参数区 */}
      <div className="mt-5 space-y-1">
        <OpenSettingRow label="输出格式" hint={outputFormatHint}>
          <Select<AudioOutputChoice>
            value={audioStudioState.outputChoice}
            options={outputFormatOptions}
            ariaLabel="输出音频格式"
            minMenuWidth={204}
            className="w-full max-w-[224px]"
            onChange={(outputChoice) =>
              setAudioStudioState((prev) => {
                const nextIsLossless =
                  outputChoice === "keep"
                    ? isVideoSource
                      ? isLosslessAudioFormat(nativeTarget.ext)
                      : sourceExtLower === ".flac" || sourceExtLower === ".wav"
                    : isLosslessAudioFormat(outputChoice);
                const nextCompressMode: AudioCompressMode = nextIsLossless
                  ? "none"
                  : !isVideoSource && outputChoice === "keep" && prev.compressMode === "none"
                    ? "half"
                    : prev.compressMode;
                return {
                  ...prev,
                  outputChoice,
                  compressMode: nextCompressMode,
                };
              })
            }
          />
        </OpenSettingRow>

        <OpenSettingRow label="压缩方式" hint={compressModeHint} alignTop>
          <div className="space-y-2">
            <div className="flex flex-wrap items-center gap-2.5">
              <SegmentedControl<AudioCompressMode>
                ariaLabel="音频压缩方式"
                value={effectiveCompressMode}
                options={AUDIO_COMPRESS_MODE_OPTIONS.map((item) => ({
                  ...item,
                  disabled: isLosslessOutput && item.value !== "none",
                }))}
                onChange={(compressMode) =>
                  setAudioStudioState((prev) => ({ ...prev, compressMode }))
                }
              />
              {effectiveCompressMode === "bitrate" && (
                <input
                  type="text"
                  value={audioStudioState.bitrate}
                  onChange={(event) =>
                    setAudioStudioState((prev) => ({ ...prev, bitrate: event.target.value }))
                  }
                  placeholder="如 128k"
                  aria-label="目标码率"
                  className="h-8.5 w-[132px] rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 font-mono text-[12.5px] text-[var(--foreground)] placeholder:font-sans placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none"
                />
              )}
            </div>

            {effectiveCompressMode === "bitrate" && (
              <QuickValueChips
                values={AUDIO_BITRATE_CHIPS}
                current={audioStudioState.bitrate}
                onSelect={(bitrate) => setAudioStudioState((prev) => ({ ...prev, bitrate }))}
              />
            )}

            {isLosslessOutput && !isVideoSource && isKeepMode && !hasAudioReshape && (
              <p className="text-[12px] text-[var(--muted-foreground)]">
                无损原格式需在下方展开「声道与采样率」减体积，或切换为 MP3 / M4A
              </p>
            )}
            {bitrateError && <p className="text-[12px] text-[var(--danger)]">{bitrateError}</p>}
          </div>
        </OpenSettingRow>

        <OpenSettingRow label="输出位置" hint="默认源文件旁" alignTop>
          <OutputDirField
            value={audioStudioState.outDirOverride}
            onChange={(outDirOverride) =>
              setAudioStudioState((prev) => ({ ...prev, outDirOverride }))
            }
            onPickDir={handlePickOutDir}
            defaultDir={defaultParentDir}
          />
        </OpenSettingRow>
      </div>

      {/* 声道与采样率折叠卡 */}
      <div
        className={cn(
          "mt-3 overflow-hidden rounded-[10px] border border-[var(--border)] transition-colors duration-150",
          audioStudioState.advancedOpen ? "bg-[var(--surface)]" : "bg-transparent",
        )}
      >
        <button
          type="button"
          aria-expanded={audioStudioState.advancedOpen}
          onClick={() =>
            setAudioStudioState((prev) => ({ ...prev, advancedOpen: !prev.advancedOpen }))
          }
          className="flex w-full cursor-pointer items-center gap-2 px-3.5 py-2.5 text-left transition-colors duration-120 hover:bg-[var(--surface-hover)]/80"
        >
          <span className="text-[13px] text-[var(--foreground)]">声道与采样率</span>
          {!audioStudioState.advancedOpen && activeAdvancedCount > 0 && (
            <span className="text-[12px] text-[var(--muted-foreground)]">
              已调整 {activeAdvancedCount} 项
            </span>
          )}
          <span className="flex-1" />
          <ChevronDown
            className={cn(
              "h-3.5 w-3.5 text-[var(--muted-foreground)] transition-transform duration-150",
              audioStudioState.advancedOpen && "rotate-180",
            )}
          />
        </button>

        {audioStudioState.advancedOpen && (
          <div className="space-y-1 border-t border-[var(--border)] px-3.5 pt-1.5 pb-2.5">
            <OpenSettingRow label="声道" hint="语音可并单声道">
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
            </OpenSettingRow>

            <OpenSettingRow label="采样率" hint="留空跟随源" alignTop>
              <div>
                <input
                  type="text"
                  value={audioStudioState.sampleRate}
                  onChange={(event) =>
                    setAudioStudioState((prev) => ({ ...prev, sampleRate: event.target.value }))
                  }
                  placeholder="如 44100"
                  aria-label="采样率"
                  className="h-8.5 w-full max-w-[200px] rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 font-mono text-[12.5px] text-[var(--foreground)] placeholder:font-sans placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none"
                />
                <QuickValueChips
                  values={AUDIO_SAMPLE_RATE_CHIPS}
                  current={audioStudioState.sampleRate}
                  onSelect={(sampleRate) =>
                    setAudioStudioState((prev) => ({ ...prev, sampleRate }))
                  }
                />
                {sampleRateError && (
                  <p className="mt-1 text-[12px] text-[var(--danger)]">{sampleRateError}</p>
                )}
              </div>
            </OpenSettingRow>

            <OpenSettingRow label="一源多格式" hint="同步额外导出多种音频格式" alignTop>
              <div className="flex flex-wrap gap-1.5">
                {([".mp3", ".m4a", ".m4r", ".flac", ".wav", ".opus"] as AudioFormatExt[]).map(
                  (ext) => {
                    const active = extraAudioExts.includes(ext);
                    return (
                      <button
                        key={ext}
                        type="button"
                        onClick={() =>
                          setExtraAudioExts((prev) =>
                            active ? prev.filter((item) => item !== ext) : [...prev, ext],
                          )
                        }
                        className={cn(
                          "h-7 cursor-pointer rounded-md border px-2.5 font-mono text-[11.5px] transition-colors",
                          active
                            ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_11%,var(--surface))] font-medium text-[var(--primary)]"
                            : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:text-[var(--foreground)]",
                        )}
                      >
                        + {ext.slice(1).toUpperCase()}
                      </button>
                    );
                  },
                )}
              </div>
            </OpenSettingRow>
          </div>
        )}
      </div>

      {/* 主行动行 */}
      <div className="mt-6 flex items-center gap-2.5">
        <Button variant="danger-outline" size="lg" onClick={handleClear}>
          取消
        </Button>
        <Button variant="primary" size="lg" disabled={!canStart} onClick={() => void handleStart()}>
          {extraAudioExts.length > 0 ? `${ctaLabel} + ${extraAudioExts.length} 格式` : ctaLabel}
        </Button>
      </div>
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
    outDirOverride: string;
    defaultParentDir: string;
    onChangeOutDir: (dir: string) => void;
    onPickOutDir: () => void;
  }) => React.ReactNode;
}) {
  const { audioToolSlots, setAudioToolSlots, selectSingleFileForPage, pushToast } = useApp();
  const slot = audioToolSlots[toolKey];
  const defaultParentDir = useDefaultParentDir(slot.sourcePath);
  const acceptsMulti = toolKey === "audio-merge" || toolKey === "audio-mix";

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
        outDirOverride: "",
      },
    }));
  };

  if (!slot.sourcePath) {
    return (
      <EmptyDropHero
        title={emptyTitle}
        description={emptyDescription}
        fileLabel="选择音频或视频…"
        onPickFiles={handleBrowse}
      />
    );
  }

  const info = slot.info;
  const audioStream = info?.audio ?? null;
  const sourceBytes = info?.sizeBytes || slot.sourceSize || 0;
  const durationLabel = info ? formatMediaDuration(info.durationSeconds) : "";

  return (
    <PageContainer size="lg">
      <div className="flex flex-wrap items-center justify-between gap-2 pt-1 pb-1">
        <div className="flex min-w-0 items-baseline gap-2">
          <span className="text-[13px] font-medium text-[var(--foreground)]">当前音频</span>
          <span className="text-[12px] text-[var(--muted-foreground)]">拖入文件可替换</span>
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

        <div className="border-t border-[var(--border)]/80 bg-[var(--bg)]/45 px-3.5 py-2">
          {slot.inspecting ? (
            <div className="flex items-center gap-2 text-[12px] text-[var(--muted-foreground)]">
              <Loader2 className="h-3.5 w-3.5 animate-spin text-[var(--primary)]" />
              正在读取音轨编码、码率与采样率…
            </div>
          ) : info ? (
            <div className="flex flex-wrap items-center gap-1.5">
              {info.format && <SpecPill>{info.format.toUpperCase()}</SpecPill>}
              {durationLabel && <SpecPill>{durationLabel}</SpecPill>}
              {audioStream?.codec && <SpecPill accent>{audioStream.codec.toUpperCase()}</SpecPill>}
              {audioStream && audioStream.bitrate > 0 && (
                <SpecPill>{formatMediaBitrate(audioStream.bitrate)}</SpecPill>
              )}
              {audioStream && audioStream.sampleRate > 0 && (
                <SpecPill>{(audioStream.sampleRate / 1000).toFixed(1)} kHz</SpecPill>
              )}
              {audioStream && audioStream.channels > 0 && (
                <SpecPill>{formatAudioChannels(audioStream.channels)}</SpecPill>
              )}
              <button
                type="button"
                onClick={async () => {
                  await navigator.clipboard.writeText(formatMediaInfoText(slot.sourcePath, info));
                  pushToast("success", "已复制音频体检详情到剪贴板");
                }}
                title="复制详细媒体信息"
                className="ml-auto inline-flex h-6 cursor-pointer items-center gap-1 rounded-md border border-[var(--border)] bg-[var(--surface)] px-2 text-[11px] text-[var(--muted-foreground)] transition-colors hover:border-[var(--border-strong)] hover:text-[var(--foreground)]"
              >
                <Copy className="h-3 w-3" />
                复制体检
              </button>
            </div>
          ) : slot.inspectError ? (
            <div className="text-[12px] text-[var(--muted-foreground)]">
              {slot.inspectError}（仍可直接处理）
            </div>
          ) : null}
        </div>
      </div>

      {renderPanel({
        sourcePath: slot.sourcePath,
        extraPaths: slot.extraPaths,
        onChangeExtraPaths: (extraPaths) =>
          setAudioToolSlots((prev) => ({
            ...prev,
            [toolKey]: { ...prev[toolKey], extraPaths },
          })),
        outDirOverride: slot.outDirOverride,
        defaultParentDir,
        onChangeOutDir: (outDirOverride) =>
          setAudioToolSlots((prev) => ({
            ...prev,
            [toolKey]: { ...prev[toolKey], outDirOverride },
          })),
        onPickOutDir: handlePickOutDir,
      })}
    </PageContainer>
  );
}

/** 2. 音频拼接页（多段音频首尾相连） */
export function AudioMergePage() {
  return (
    <StandaloneAudioToolPage
      toolKey="audio-merge"
      emptyTitle="拖入主音频开始首尾拼接"
      emptyDescription="按顺序将多段音频首尾合并为一条成品，支持设置段间静音秒数与目标格式"
      renderPanel={(props) => <AudioMergePanel {...props} />}
    />
  );
}

/** 3. 音频混音页（多轨同时叠加混音） */
export function AudioMixPage() {
  return (
    <StandaloneAudioToolPage
      toolKey="audio-mix"
      emptyTitle="拖入主音频开始多轨混音"
      emptyDescription="将多条音轨同时叠加混合输出，可按最长轨、最短轨或主轨确定成品时长"
      renderPanel={(props) => <AudioMixPanel {...props} />}
    />
  );
}

/** 4. 音频裁剪页（区间截取片段） */
export function AudioClipPage() {
  return (
    <StandaloneAudioToolPage
      toolKey="audio-clip"
      emptyTitle="拖入音频裁剪片段"
      emptyDescription="按精确秒数或 00:01:30 时间码截取指定区间音频"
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
      emptyDescription="按指定段数或每段秒数自动均匀切分为多条编号音频并输出至独立子目录"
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
      emptyDescription="支持音量增益、EBU R128 响度归一化、人声降噪、倒放、回声、淡入淡出、变速与延迟"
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
      emptyDescription="为 MP3 / M4A / FLAC 音频文件嵌入高清专辑封面图片"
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
      emptyDescription="无损流拷贝修改曲名、歌手、专辑、年份、流派与音轨号，或一键清除全部标签"
      renderPanel={(props) => <AudioMetadataPanel {...props} />}
    />
  );
}
