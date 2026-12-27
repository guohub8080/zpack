import { FolderOpen, ImagePlus, Plus, Trash2, X } from "lucide-react";
import { useEffect, useState } from "react";
import { MediaMetadataStudio } from "@/components/media/MediaMetadataStudio";
import { VideoClipStudio } from "@/components/media/VideoClipStudio";
import { VideoCropStudio } from "@/components/media/VideoCropStudio";
import { VideoDelogoStudio } from "@/components/media/VideoDelogoStudio";
import { VideoFilterStudio } from "@/components/media/VideoFilterStudio";
import { VideoFrameStudio } from "@/components/media/VideoFrameStudio";
import { VideoGifStudio } from "@/components/media/VideoGifStudio";
import { VideoWatermarkStudio } from "@/components/media/VideoWatermarkStudio";
import { Button } from "@/components/ui/Button";
import { FieldRow, SurfaceCard } from "@/components/ui/Card";
import { NumberField } from "@/components/ui/NumberField";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { Select } from "@/components/ui/Select";
import { OpenSettingRow, OutputDirField } from "@/components/ui/SettingRow";
import { Slider } from "@/components/ui/Slider";
import { useApp, type LaunchTaskSpec } from "@/context/AppContext";
import {
  computeDirOutput,
  computeSuffixedOutput,
  createTransientBakeTarget,
  createTransientPngBeside,
  pickFiles,
  readImagePreviewBytes,
  resolveParentDir,
} from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { displayLeafName } from "@/lib/format";
import {
  AUDIO_OR_VIDEO_DIALOG_FILTERS,
  describeBakeableKind,
  extractFileExtension,
  IMAGE_DIALOG_FILTERS,
  isVideoFileExtension,
  SUBTITLE_DIALOG_FILTERS,
  VIDEO_BAKE_MODE_OPTIONS,
  VIDEO_DIALOG_FILTERS,
  WATERMARK_POSITION_OPTIONS,
  type MediaInfoReport,
  type VideoBakeOptionMode,
  type WatermarkPosition,
} from "@/lib/mediaSpec";
import { renderTextWatermarkPng } from "@/lib/watermarkCanvas";
import { isNull } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

interface VideoPanelBaseProps {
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
}

/** 需要在首步之前先把源视频烘焙到同名暂存文件、再执行目标动作的多输出/栅格命令 */
const PRE_BAKE_STAGE_SUBCOMMANDS = new Set(["split", "demux", "gif", "screenshot"]);

/**
 * 统一封装全系列独立视频工具导出：
 * - 单视频产物工具：首步完成后衔接 `zpack media bake <out> <out>`（若首步已完整携带 `--bake` 则单步直跑）；
 * - 分割 / 拆流 / GIF / 截图工具：先将源视频烘焙到同目录保名暂存文件，再对该烘焙源执行分割/拆流/动图/截图，结束后即刻自动清理暂存文件。
 */
function useVideoToolTaskRunner(
  sourcePath: string,
  bakeMetadata: boolean,
  info: MediaInfoReport | null,
) {
  const { launchTask, launchTaskPipeline, pushToast } = useApp();
  const canBake = Boolean(bakeMetadata && info && info.bakeable.length > 0);
  const hasNonRotationBakeable = Boolean(
    info?.bakeable.some((kind) => kind !== "rotation"),
  );

  const runVideoTask = async (spec: LaunchTaskSpec): Promise<boolean> => {
    if (!canBake || !spec.product) {
      return launchTask(spec);
    }
    const isNativeBakeCmd = spec.args[0] === "media" && spec.args[1] === "bake";
    const stepCoversAllBakeables =
      isNativeBakeCmd || (spec.args.includes("--bake") && !hasNonRotationBakeable);
    if (stepCoversAllBakeables) {
      return launchTask(spec);
    }

    const subCmd = spec.args[0] === "media" ? (defaultTo(spec.args[1], "")) : "";
    if (PRE_BAKE_STAGE_SUBCOMMANDS.has(subCmd)) {
      const stagedInput = await createTransientBakeTarget(sourcePath, spec.product);
      const rewrittenArgs = spec.args.map((arg, idx) =>
        idx >= 2 && arg === sourcePath ? stagedInput : arg,
      );
      return launchTaskPipeline({
        title: spec.title,
        verb: `${spec.verb}（已烘焙）`,
        summarizeKind: spec.summarizeKind,
        summaryHint: spec.summaryHint,
        steps: [["media", "bake", sourcePath, stagedInput], rewrittenArgs],
        workingDir: spec.workingDir,
        folder: spec.folder,
        product: spec.product,
        partialOutput: spec.product,
        cleanupFiles: [...(defaultTo(spec.cleanupFiles, [])), stagedInput],
        openAfterOverride: spec.openAfterOverride,
        navigateToTasks: spec.navigateToTasks,
      });
    }

    const productExt = extractFileExtension(spec.product);
    if (isVideoFileExtension(productExt)) {
      return launchTaskPipeline({
        title: spec.title,
        verb: `${spec.verb}并烘焙`,
        summarizeKind: spec.summarizeKind,
        summaryHint: spec.summaryHint,
        steps: [spec.args, ["media", "bake", spec.product, spec.product]],
        workingDir: spec.workingDir,
        folder: spec.folder,
        product: spec.product,
        partialOutput: spec.product,
        cleanupFiles: spec.cleanupFiles,
        openAfterOverride: spec.openAfterOverride,
        navigateToTasks: spec.navigateToTasks,
      });
    }

    return launchTask(spec);
  };

  return { launchTask: runVideoTask, pushToast };
}

const INPUT_CLASS =
  "h-8.5 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 font-mono text-[12.5px] text-[var(--foreground)] placeholder:font-sans placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none";

function sourceExtOrMp4(sourcePath: string): string {
  return extractFileExtension(sourcePath) || ".mp4";
}

/** 剪辑 / 分割 / 变速内部实现（由独立原子工具按固定模式调用） */
function VideoTimelinePanel({
  mode: subAction,
  sourcePath,
  info,
  bakeMetadata,
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
}: VideoPanelBaseProps & { mode: "clip" | "split" | "speed" }) {
  const { launchTask, pushToast } = useVideoToolTaskRunner(sourcePath, bakeMetadata, info);
  const [startTime, setStartTime] = useState("0");
  const [endTime, setEndTime] = useState("10");
  const [copyFast, setCopyFast] = useState(true);

  const [splitBy, setSplitBy] = useState<"count" | "duration" | "size">("count");
  const [splitValue, setSplitValue] = useState("2");
  const [splitCopy, setSplitCopy] = useState(true);

  const [speedFactor, setSpeedFactor] = useState<number | null>(1.5);
  const [submitting, setSubmitting] = useState(false);
  const validSpeedFactor =
    !isNull(speedFactor) &&
    Number.isFinite(speedFactor) &&
    speedFactor >= 0.25 &&
    speedFactor <= 4
      ? Number(speedFactor.toFixed(2))
      : null;

  const handleRun = async () => {
    setSubmitting(true);
    try {
      const ext = sourceExtOrMp4(sourcePath);
      if (subAction === "clip") {
        const outputPath = await computeSuffixedOutput(sourcePath, `-clip${ext}`, outDirOverride);
        if (!outputPath) {
          pushToast("error", "无法推导输出路径");
          return;
        }
        const args = [
          "media",
          "clip",
          sourcePath,
          outputPath,
          "--from",
          startTime.trim() || "0",
          "--to",
          endTime.trim(),
        ];
        if (copyFast) {
          args.push("--copy");
        }
        const folder = await resolveParentDir(outputPath);
        await launchTask({
          title: displayLeafName(sourcePath),
          verb: copyFast ? "无损快剪" : "剪辑",
          summarizeKind: "media-studio",
          summaryHint: `${startTime.trim() || "0"} → ${endTime.trim()}`,
          args,
          workingDir: folder,
          folder,
          product: outputPath,
        });
      } else if (subAction === "split") {
        const outDir = await computeDirOutput(sourcePath, "-split", outDirOverride);
        if (!outDir) {
          pushToast("error", "无法推导分段输出目录");
          return;
        }
        const flag =
          splitBy === "count" ? "--count" : splitBy === "duration" ? "--duration" : "--size";
        const args = [
          "media",
          "split",
          sourcePath,
          "--output-dir",
          outDir,
          flag,
          splitValue.trim(),
        ];
        if (!splitCopy) {
          args.push("--reencode");
        }
        const parentDir = await resolveParentDir(outDir);
        await launchTask({
          title: displayLeafName(sourcePath),
          verb: "分割视频",
          summarizeKind: "media-studio",
          args,
          workingDir: parentDir,
          folder: outDir,
          product: outDir,
        });
      } else {
        if (isNull(validSpeedFactor)) {
          pushToast("warning", "播放倍率需在 0.25× – 4.0× 之间");
          return;
        }
        const factorText = String(validSpeedFactor);
        const outputPath = await computeSuffixedOutput(
          sourcePath,
          `-${factorText}x${ext}`,
          outDirOverride,
        );
        if (!outputPath) {
          pushToast("error", "无法推导输出路径");
          return;
        }
        const folder = await resolveParentDir(outputPath);
        await launchTask({
          title: displayLeafName(sourcePath),
          verb: "变速",
          summarizeKind: "media-studio",
          summaryHint: `${factorText}×`,
          args: ["media", "speed", sourcePath, outputPath, "--factor", factorText],
          workingDir: folder,
          folder,
          product: outputPath,
        });
      }
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="mt-4 space-y-1">
      {subAction === "clip" && (
        <>
          <OpenSettingRow label="起止时间" hint="支持秒数或 00:01:30">
            <div className="flex flex-wrap items-center gap-2">
              <input
                type="text"
                value={startTime}
                onChange={(event) => setStartTime(event.target.value)}
                placeholder="起始，如 00:00:05"
                className={`${INPUT_CLASS} w-[132px]`}
              />
              <span className="text-[12px] text-[var(--muted-foreground)]">至</span>
              <input
                type="text"
                value={endTime}
                onChange={(event) => setEndTime(event.target.value)}
                placeholder="结束，如 00:01:00"
                className={`${INPUT_CLASS} w-[132px]`}
              />
            </div>
          </OpenSettingRow>
          <OpenSettingRow label="剪辑模式" hint="无损快剪按关键帧秒出">
            <SegmentedControl<"copy" | "precise">
              ariaLabel="剪辑模式"
              value={copyFast ? "copy" : "precise"}
              options={[
                { value: "copy", label: "无损快剪（秒出）" },
                { value: "precise", label: "逐帧精准剪辑" },
              ]}
              onChange={(val) => setCopyFast(val === "copy")}
            />
          </OpenSettingRow>
        </>
      )}

      {subAction === "split" && (
        <>
          <OpenSettingRow label="分割依据" hint="输出至子目录">
            <div className="flex flex-wrap items-center gap-2">
              <SegmentedControl<"count" | "duration" | "size">
                ariaLabel="分割方式"
                value={splitBy}
                options={[
                  { value: "count", label: "按段数" },
                  { value: "duration", label: "按时长(秒)" },
                  { value: "size", label: "按单段体积" },
                ]}
                onChange={(mode) => {
                  setSplitBy(mode);
                  setSplitValue(mode === "count" ? "2" : mode === "duration" ? "60" : "25MB");
                }}
              />
              <input
                type="text"
                value={splitValue}
                onChange={(event) => setSplitValue(event.target.value)}
                placeholder={splitBy === "count" ? "2" : splitBy === "duration" ? "60" : "25MB"}
                className={`${INPUT_CLASS} w-[112px]`}
              />
            </div>
          </OpenSettingRow>
          <OpenSettingRow label="编码方式" hint="流拷贝不降画质">
            <SegmentedControl<"copy" | "reencode">
              ariaLabel="分割编码"
              value={splitCopy ? "copy" : "reencode"}
              options={[
                { value: "copy", label: "无损直切" },
                { value: "reencode", label: "重编码切片" },
              ]}
              onChange={(val) => setSplitCopy(val === "copy")}
            />
          </OpenSettingRow>
        </>
      )}

      {subAction === "speed" && (
        <OpenSettingRow label="播放倍率" hint="范围 0.25× – 4.0×，支持步进或滚轮微调">
          <div className="flex flex-wrap items-center gap-2">
            <NumberField
              value={speedFactor}
              onValueChange={setSpeedFactor}
              min={0.25}
              max={4}
              step={0.05}
              smallStep={0.01}
              largeStep={0.25}
              format={{ maximumFractionDigits: 2 }}
              placeholder="1.5"
              ariaLabel="播放倍率"
              className="w-[116px]"
            />
            {[0.5, 0.75, 1.25, 1.5, 2, 3].map((preset) => {
              const active =
                !isNull(validSpeedFactor) && Math.abs(validSpeedFactor - preset) < 1e-6;
              return (
                <button
                  key={preset}
                  type="button"
                  onClick={() => setSpeedFactor(preset)}
                  className={
                    active
                      ? "h-7.5 cursor-pointer rounded-lg border border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] px-2.5 font-mono text-[12px] font-medium text-[var(--primary)] transition-colors"
                      : "h-7.5 cursor-pointer rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2.5 font-mono text-[12px] text-[var(--muted-foreground)] transition-colors hover:border-[var(--border-strong)] hover:text-[var(--foreground)]"
                  }
                >
                  {preset}×
                </button>
              );
            })}
          </div>
        </OpenSettingRow>
      )}

      <OpenSettingRow label="输出位置" hint="默认源文件旁" alignTop>
        <OutputDirField
          value={outDirOverride}
          onChange={onChangeOutDir}
          onPickDir={onPickOutDir}
          defaultDir={defaultParentDir}
        />
      </OpenSettingRow>

      <div className="pt-4">
        <Button
          variant="primary"
          size="lg"
          disabled={
            submitting ||
            (subAction === "clip" && !endTime.trim()) ||
            (subAction === "split" && !splitValue.trim()) ||
            (subAction === "speed" && isNull(validSpeedFactor))
          }
          onClick={() => void handleRun()}
        >
          {subAction === "clip"
            ? "开始剪辑"
            : subAction === "split"
              ? bakeMetadata && info && info.bakeable.length > 0
                ? "开始分割（含烘焙）"
                : "开始分割"
              : bakeMetadata && info && info.bakeable.length > 0
                ? "应用倍速（含烘焙）"
                : "应用倍速"}
        </Button>
      </div>
    </div>
  );
}

export function VideoClipPanel(props: VideoPanelBaseProps) {
  return (
    <VideoClipStudio
      sourcePath={props.sourcePath}
      info={props.info}
      bakeMetadata={props.bakeMetadata}
      outDirOverride={props.outDirOverride}
      defaultParentDir={props.defaultParentDir}
      onChangeOutDir={props.onChangeOutDir}
      onPickOutDir={props.onPickOutDir}
    />
  );
}

export function VideoSplitPanel(props: VideoPanelBaseProps) {
  return <VideoTimelinePanel {...props} mode="split" />;
}

export function VideoSpeedPanel(props: VideoPanelBaseProps) {
  return <VideoTimelinePanel {...props} mode="speed" />;
}

/** 拼接 / 混流换音轨 / 无损流分离内部实现 */
function VideoStreamPanel({
  mode: subAction,
  sourcePath,
  extraPaths: extraVideos,
  onChangeExtraPaths,
  info,
  bakeMetadata,
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
}: VideoPanelBaseProps & { mode: "merge" | "mux" | "demux" }) {
  const { launchTask, pushToast } = useVideoToolTaskRunner(sourcePath, bakeMetadata, info);

  const [muxMode, setMuxMode] = useState<"mute" | "replace" | "bgm">("mute");
  const [audioPath, setAudioPath] = useState("");
  const [origVol, setOrigVol] = useState(100);
  const [bgmVol, setBgmVol] = useState(35);
  const [submitting, setSubmitting] = useState(false);

  const handleAddVideos = async () => {
    const picked = await pickFiles({
      title: "添加要拼接的后续视频",
      multiple: true,
      directory: false,
      filters: VIDEO_DIALOG_FILTERS,
    });
    if (picked.length > 0) {
      onChangeExtraPaths([...extraVideos, ...picked]);
    }
  };

  const handlePickAudio = async () => {
    const picked = await pickFiles({
      title: "选择音频文件",
      multiple: false,
      directory: false,
      filters: AUDIO_OR_VIDEO_DIALOG_FILTERS,
    });
    if (picked.length > 0) {
      setAudioPath(picked[0]);
    }
  };

  const handleRun = async () => {
    setSubmitting(true);
    try {
      const ext = sourceExtOrMp4(sourcePath);
      if (subAction === "merge") {
        const allInputs = [sourcePath, ...extraVideos];
        if (allInputs.length < 2) {
          pushToast("warning", "请至少添加 1 个后续视频片段");
          return;
        }
        const outputPath = await computeSuffixedOutput(sourcePath, `-merged${ext}`, outDirOverride);
        if (!outputPath) {
          pushToast("error", "无法推导输出路径");
          return;
        }
        const folder = await resolveParentDir(outputPath);
        await launchTask({
          title: `拼接 ${allInputs.length} 段视频`,
          verb: "视频拼接",
          summarizeKind: "media-studio",
          args: ["media", "merge", ...allInputs, "--output", outputPath],
          workingDir: folder,
          folder,
          product: outputPath,
        });
      } else if (subAction === "mux") {
        const suffix =
          muxMode === "mute" ? `-muted${ext}` : muxMode === "replace" ? `-dubbed${ext}` : `-bgm${ext}`;
        const outputPath = await computeSuffixedOutput(sourcePath, suffix, outDirOverride);
        if (!outputPath) {
          pushToast("error", "无法推导输出路径");
          return;
        }
        const args = ["media", "mux", sourcePath, outputPath, "--mode", muxMode];
        if (muxMode !== "mute") {
          args.push("--audio", audioPath);
        }
        if (muxMode === "bgm") {
          args.push(
            "--orig-vol",
            (origVol / 100).toFixed(2),
            "--bgm-vol",
            (bgmVol / 100).toFixed(2),
          );
        }
        const folder = await resolveParentDir(outputPath);
        await launchTask({
          title: displayLeafName(sourcePath),
          verb: muxMode === "mute" ? "视频消音" : muxMode === "replace" ? "替换音轨" : "混入配乐",
          summarizeKind: "media-studio",
          args,
          workingDir: folder,
          folder,
          product: outputPath,
        });
      } else {
        const outDir = await computeDirOutput(sourcePath, "-streams", outDirOverride);
        if (!outDir) {
          pushToast("error", "无法推导输出目录");
          return;
        }
        const parentDir = await resolveParentDir(outDir);
        await launchTask({
          title: displayLeafName(sourcePath),
          verb: "流分离",
          summarizeKind: "media-studio",
          args: ["media", "demux", sourcePath, "--output-dir", outDir],
          workingDir: parentDir,
          folder: outDir,
          product: outDir,
        });
      }
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="mt-4 space-y-1">
      {subAction === "mux" && (
        <>
          <OpenSettingRow label="混流方式" hint="视频画面无损直拷不降质">
            <SegmentedControl<"mute" | "replace" | "bgm">
              ariaLabel="混流模式"
              value={muxMode}
              options={[
                { value: "mute", label: "移除音轨（静音）" },
                { value: "replace", label: "替换为新音频" },
                { value: "bgm", label: "混入背景音乐" },
              ]}
              onChange={setMuxMode}
            />
          </OpenSettingRow>
          {muxMode !== "mute" && (
            <OpenSettingRow label="音轨文件" hint="支持 MP3 / M4A / WAV / FLAC">
              <div className="flex items-center gap-2">
                <span className="min-w-0 flex-1 truncate rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 py-1.5 font-mono text-[12px] text-[var(--foreground)]">
                  {audioPath ? displayLeafName(audioPath) : "未选择音频文件"}
                </span>
                <Button variant="outline" size="sm" onClick={() => void handlePickAudio()}>
                  <FolderOpen className="h-3.5 w-3.5" />
                  选择音频…
                </Button>
              </div>
            </OpenSettingRow>
          )}
          {muxMode === "bgm" && (
            <>
              <OpenSettingRow label="原声音量" hint={`${origVol}%`}>
                <Slider
                  value={origVol}
                  min={0}
                  max={200}
                  step={5}
                  ariaLabel="原声音量"
                  className="max-w-[260px]"
                  onChange={setOrigVol}
                />
              </OpenSettingRow>
              <OpenSettingRow label="配乐音量" hint={`${bgmVol}%`}>
                <Slider
                  value={bgmVol}
                  min={5}
                  max={200}
                  step={5}
                  ariaLabel="配乐音量"
                  className="max-w-[260px]"
                  onChange={setBgmVol}
                />
              </OpenSettingRow>
            </>
          )}
        </>
      )}

      {subAction === "merge" && (
        <OpenSettingRow label="拼接清单" hint="按顺序首尾相连" alignTop>
          <div className="space-y-2">
            <div className="rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 py-2 text-[12px]">
              <div className="font-mono text-[var(--foreground)]">1. {displayLeafName(sourcePath)}（主视频）</div>
              {extraVideos.map((path, idx) => (
                <div key={`${idx}-${path}`} className="mt-1 flex items-center justify-between gap-2 font-mono text-[var(--muted-foreground)]">
                  <span className="truncate">{idx + 2}. {displayLeafName(path)}</span>
                  <button
                    type="button"
                    onClick={() => onChangeExtraPaths(extraVideos.filter((_, i) => i !== idx))}
                    className="cursor-pointer rounded p-0.5 hover:text-[var(--danger)]"
                  >
                    <Trash2 className="h-3.5 w-3.5" />
                  </button>
                </div>
              ))}
            </div>
            <Button variant="outline" size="sm" onClick={() => void handleAddVideos()}>
              <Plus className="h-3.5 w-3.5" />
              追加视频片段…
            </Button>
          </div>
        </OpenSettingRow>
      )}

      {subAction === "demux" && (
        <div className="py-2 text-[12.5px] text-[var(--muted-foreground)]">
          将把当前视频内的全部视频轨、音轨、内嵌字幕轨原封不动无损拆出为独立文件（零重编码）。
        </div>
      )}

      <OpenSettingRow label="输出位置" hint="默认源文件旁" alignTop>
        <OutputDirField
          value={outDirOverride}
          onChange={onChangeOutDir}
          onPickDir={onPickOutDir}
          defaultDir={defaultParentDir}
        />
      </OpenSettingRow>

      <div className="pt-4">
        <Button
          variant="primary"
          size="lg"
          disabled={
            submitting ||
            (subAction === "mux" && muxMode !== "mute" && !audioPath) ||
            (subAction === "merge" && extraVideos.length === 0)
          }
          onClick={() => void handleRun()}
        >
          {subAction === "mux"
            ? bakeMetadata && info && info.bakeable.length > 0
              ? "开始混流（含烘焙）"
              : "开始混流"
            : subAction === "merge"
              ? bakeMetadata && info && info.bakeable.length > 0
                ? "开始拼接（含烘焙）"
                : "开始拼接"
              : bakeMetadata && info && info.bakeable.length > 0
                ? "拆流并烘焙视频轨"
                : "无损拆流"}
        </Button>
      </div>
    </div>
  );
}

export function VideoMergePanel(props: VideoPanelBaseProps) {
  return <VideoStreamPanel {...props} mode="merge" />;
}

export function VideoMuxPanel(props: VideoPanelBaseProps) {
  return <VideoStreamPanel {...props} mode="mux" />;
}

export function VideoDemuxPanel(props: VideoPanelBaseProps) {
  return <VideoStreamPanel {...props} mode="demux" />;
}

/** 单个去水印/马赛克区域行 */
interface DelogoBoxDraft {
  x: string;
  y: string;
  w: string;
  h: string;
  from: string;
  to: string;
}

type VideoVisualTool =
  | "transform"
  | "crop"
  | "delogo"
  | "watermark"
  | "subtitle"
  | "filter"
  | "metadata";

const VIDEO_VISUAL_VERB: Record<VideoVisualTool, string> = {
  transform: "旋转翻转",
  crop: "视频裁切",
  delogo: "去除水印",
  watermark: "添加水印",
  subtitle: "处理字幕",
  filter: "滤镜调色",
  metadata: "元数据编辑",
};

/** 画面旋转 / 裁切 / 多区去水印 / 定时水印 / 字幕 / 滤镜防抖填充 / 元数据内部实现 */
function VideoVisualPanel({
  tool,
  sourcePath,
  info,
  bakeMetadata,
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
}: VideoPanelBaseProps & { tool: VideoVisualTool }) {
  const [transformOp, setTransformOp] = useState<
    "rotate-right" | "rotate-left" | "rotate-180" | "mirror" | "flip" | "bake"
  >("rotate-right");
  const [rotateBakePixels, setRotateBakePixels] = useState(false);

  const isRotateAngleOp =
    transformOp === "rotate-right" ||
    transformOp === "rotate-left" ||
    transformOp === "rotate-180";

  const effectiveTaskBake =
    tool === "transform"
      ? transformOp === "bake" ||
        transformOp === "mirror" ||
        transformOp === "flip" ||
        (isRotateAngleOp && rotateBakePixels)
      : bakeMetadata;

  const { setActivePage } = useApp();
  const { launchTask, pushToast } = useVideoToolTaskRunner(
    sourcePath,
    effectiveTaskBake,
    info,
  );

  const [cropX, setCropX] = useState("0");
  const [cropY, setCropY] = useState("0");
  const [cropW, setCropW] = useState("1280");
  const [cropH, setCropH] = useState("720");

  const [delogoMode, setDelogoMode] = useState<"delogo" | "blur">("delogo");
  const [delogoBoxes, setDelogoBoxes] = useState<DelogoBoxDraft[]>([
    { x: "20", y: "20", w: "160", h: "60", from: "", to: "" },
  ]);

  const [wmSource, setWmSource] = useState<"text" | "image">("text");
  const [wmText, setWmText] = useState("zpack");
  const [wmImage, setWmImage] = useState("");
  const [wmPos, setWmPos] = useState<WatermarkPosition>("bottom-right");
  const [wmOpacity, setWmOpacity] = useState(65);
  const [wmScale, setWmScale] = useState(18);
  const [wmFrom, setWmFrom] = useState("");
  const [wmTo, setWmTo] = useState("");

  const [subPath, setSubPath] = useState("");
  const [subMode, setSubMode] = useState<"soft" | "burn" | "burn-track" | "extract">("soft");
  const [subTrack, setSubTrack] = useState("0");
  const [subExtractExt, setSubExtractExt] = useState<".srt" | ".ass" | ".vtt">(".srt");

  const [fReverse, setFReverse] = useState(false);
  const [fDeinterlace, setFDeinterlace] = useState(false);
  const [fDenoise, setFDenoise] = useState(false);
  const [fGray, setFGray] = useState(false);
  const [fStabilize, setFStabilize] = useState(false);
  const [fPadRatio, setFPadRatio] = useState<"" | "16:9" | "9:16" | "4:3" | "1:1">("");
  const [fPadColor, setFPadColor] = useState<"black" | "white">("black");
  const [fFadeIn, setFFadeIn] = useState("");
  const [fFadeOut, setFFadeOut] = useState("");
  const [fBright, setFBright] = useState(0);
  const [fContrast, setFContrast] = useState(100);
  const [fSat, setFSat] = useState(100);

  const [metaMode, setMetaMode] = useState<"edit" | "strip">("edit");
  const [metaTitle, setMetaTitle] = useState("");
  const [metaArtist, setMetaArtist] = useState("");
  const [metaAlbum, setMetaAlbum] = useState("");
  const [metaYear, setMetaYear] = useState("");
  const [metaGenre, setMetaGenre] = useState("");
  const [metaComment, setMetaComment] = useState("");
  const [submitting, setSubmitting] = useState(false);

  const updateDelogoBox = (idx: number, patch: Partial<DelogoBoxDraft>) => {
    setDelogoBoxes((prev) =>
      prev.map((box, itemIdx) => (itemIdx === idx ? { ...box, ...patch } : box)),
    );
  };

  const handleRun = async () => {
    setSubmitting(true);
    try {
      const ext = sourceExtOrMp4(sourcePath);
      if (tool === "transform") {
        const outputPath = await computeSuffixedOutput(
          sourcePath,
          transformOp === "bake" ? `-baked${ext}` : `-${transformOp}${ext}`,
          outDirOverride,
        );
        if (!outputPath) {
          return;
        }
        const folder = await resolveParentDir(outputPath);
        const args = ["media", transformOp, sourcePath, outputPath];
        if (isRotateAngleOp && rotateBakePixels) {
          args.push("--bake");
        }
        await launchTask({
          title: displayLeafName(sourcePath),
          verb:
            transformOp === "bake"
              ? "烘焙像素"
              : isRotateAngleOp && rotateBakePixels
                ? "旋转并烘焙"
                : "画面变换",
          summarizeKind: "media-studio",
          args,
          workingDir: folder,
          folder,
          product: outputPath,
        });
      } else if (tool === "crop") {
        const outputPath = await computeSuffixedOutput(sourcePath, `-crop${ext}`, outDirOverride);
        if (!outputPath) {
          return;
        }
        const folder = await resolveParentDir(outputPath);
        await launchTask({
          title: displayLeafName(sourcePath),
          verb: "裁切视频",
          summarizeKind: "media-studio",
          args: [
            "media",
            "crop",
            sourcePath,
            outputPath,
            "--x",
            cropX.trim() || "0",
            "--y",
            cropY.trim() || "0",
            "--width",
            cropW.trim(),
            "--height",
            cropH.trim(),
          ],
          workingDir: folder,
          folder,
          product: outputPath,
        });
      } else if (tool === "delogo") {
        const outputPath = await computeSuffixedOutput(sourcePath, `-delogo${ext}`, outDirOverride);
        if (!outputPath) {
          return;
        }
        const args = [
          "media",
          "delogo",
          sourcePath,
          outputPath,
          "--mode",
          delogoMode,
        ];
        for (const box of delogoBoxes) {
          const base = `${box.x.trim() || "0"},${box.y.trim() || "0"},${box.w.trim() || "100"},${box.h.trim() || "40"}`;
          const fromTrim = box.from.trim();
          const toTrim = box.to.trim();
          const spec = fromTrim || toTrim ? `${base},${fromTrim},${toTrim}` : base;
          args.push("--box", spec);
        }
        const folder = await resolveParentDir(outputPath);
        await launchTask({
          title: displayLeafName(sourcePath),
          verb: delogoMode === "delogo" ? "去除水印" : "区域马赛克",
          summarizeKind: "media-studio",
          summaryHint: delogoBoxes.length > 1 ? `${delogoBoxes.length} 个区域` : undefined,
          args,
          workingDir: folder,
          folder,
          product: outputPath,
        });
      } else if (tool === "watermark") {
        const outputPath = await computeSuffixedOutput(sourcePath, `-wm${ext}`, outDirOverride);
        if (!outputPath) {
          return;
        }
        let imageArg = wmImage;
        const cleanupFiles: string[] = [];
        if (wmSource === "text") {
          const pngBytes = await renderTextWatermarkPng({ text: wmText, fontSizePx: 48 });
          imageArg = await createTransientPngBeside(outputPath, pngBytes);
          cleanupFiles.push(imageArg);
        }
        const pos = wmPos === "tile" ? "bottom-right" : wmPos;
        const args = [
          "media",
          "watermark",
          sourcePath,
          outputPath,
          "--image",
          imageArg,
          "--position",
          pos,
          "--opacity",
          String(wmOpacity),
          "--scale",
          String(wmScale),
        ];
        if (wmFrom.trim()) args.push("--from", wmFrom.trim());
        if (wmTo.trim()) args.push("--to", wmTo.trim());
        const folder = await resolveParentDir(outputPath);
        await launchTask({
          title: displayLeafName(sourcePath),
          verb: "添加水印",
          summarizeKind: "media-studio",
          args,
          workingDir: folder,
          folder,
          product: outputPath,
          cleanupFiles,
        });
      } else if (tool === "subtitle") {
        if (subMode === "extract") {
          const outputPath = await computeSuffixedOutput(
            sourcePath,
            subExtractExt,
            outDirOverride,
          );
          if (!outputPath) return;
          const folder = await resolveParentDir(outputPath);
          await launchTask({
            title: displayLeafName(sourcePath),
            verb: "提取字幕",
            summarizeKind: "media-studio",
            args: [
              "media",
              "subtitle",
              sourcePath,
              outputPath,
              "--extract",
              "--track",
              subTrack.trim() || "0",
            ],
            workingDir: folder,
            folder,
            product: outputPath,
          });
        } else {
          const outputPath = await computeSuffixedOutput(sourcePath, `-sub${ext}`, outDirOverride);
          if (!outputPath) {
            return;
          }
          const args = ["media", "subtitle", sourcePath, outputPath];
          if (subMode === "burn-track") {
            args.push("--mode", "burn", "--track", subTrack.trim() || "0");
          } else {
            args.push("--mode", subMode);
            if (subPath.trim()) {
              args.push("--subtitle", subPath.trim());
            }
          }
          const folder = await resolveParentDir(outputPath);
          await launchTask({
            title: displayLeafName(sourcePath),
            verb: subMode === "soft" ? "封装字幕" : "烧录字幕",
            summarizeKind: "media-studio",
            args,
            workingDir: folder,
            folder,
            product: outputPath,
          });
        }
      } else if (tool === "metadata") {
        const outputPath = await computeSuffixedOutput(
          sourcePath,
          metaMode === "strip" ? `-clean${ext}` : `-meta${ext}`,
          outDirOverride,
        );
        if (!outputPath) return;
        const args = ["media", "metadata", sourcePath, outputPath];
        if (metaMode === "strip") {
          args.push("--strip-all");
        } else {
          if (metaTitle.trim()) args.push("--title", metaTitle.trim());
          if (metaArtist.trim()) args.push("--artist", metaArtist.trim());
          if (metaAlbum.trim()) args.push("--album", metaAlbum.trim());
          if (metaYear.trim()) args.push("--year", metaYear.trim());
          if (metaGenre.trim()) args.push("--genre", metaGenre.trim());
          if (metaComment.trim()) args.push("--comment", metaComment.trim());
          if (args.length <= 4) {
            pushToast("warning", "请至少填写一项元数据标签，或切换为「清除全部元数据」");
            return;
          }
        }
        const folder = await resolveParentDir(outputPath);
        await launchTask({
          title: displayLeafName(sourcePath),
          verb: metaMode === "strip" ? "清除元数据" : "编辑元数据",
          summarizeKind: "media-studio",
          args,
          workingDir: folder,
          folder,
          product: outputPath,
        });
      } else {
        const args = ["media", "filter", sourcePath];
        const outputPath = await computeSuffixedOutput(sourcePath, `-fx${ext}`, outDirOverride);
        if (!outputPath) {
          return;
        }
        args.push(outputPath);
        if (fReverse) args.push("--reverse");
        if (fDeinterlace) args.push("--deinterlace");
        if (fDenoise) args.push("--denoise");
        if (fGray) args.push("--grayscale");
        if (fStabilize) args.push("--stabilize");
        if (fPadRatio) args.push("--pad", `${fPadRatio}:${fPadColor}`);
        if (fFadeIn.trim()) args.push("--fade-in", fFadeIn.trim());
        if (fFadeOut.trim()) args.push("--fade-out", fFadeOut.trim());
        if (fBright !== 0) args.push("--brightness", (fBright / 100).toFixed(2));
        if (fContrast !== 100) args.push("--contrast", (fContrast / 100).toFixed(2));
        if (fSat !== 100) args.push("--saturation", (fSat / 100).toFixed(2));
        if (args.length <= 4) {
          pushToast("warning", "请至少启用或调整一项视频滤镜");
          return;
        }
        const folder = await resolveParentDir(outputPath);
        await launchTask({
          title: displayLeafName(sourcePath),
          verb: VIDEO_VISUAL_VERB[tool],
          summarizeKind: "media-studio",
          args,
          workingDir: folder,
          folder,
          product: outputPath,
        });
      }
    } finally {
      setSubmitting(false);
    }
  };

  const willBakeOnVisualExport = Boolean(bakeMetadata && info && info.bakeable.length > 0);
  const primaryButtonLabel =
    tool === "transform"
      ? transformOp === "bake"
        ? "开始像素烘焙"
        : isRotateAngleOp && rotateBakePixels
          ? "应用旋转翻转（含烘焙）"
          : "应用旋转翻转"
      : tool === "crop"
        ? willBakeOnVisualExport
          ? "裁切画面（含烘焙）"
          : "裁切画面"
        : tool === "delogo"
          ? willBakeOnVisualExport
            ? "开始去水印（含烘焙）"
            : "开始去水印"
          : tool === "watermark"
            ? willBakeOnVisualExport
              ? "添加水印（含烘焙）"
              : "添加水印"
            : tool === "subtitle"
              ? subMode === "extract"
                ? "提取字幕"
                : subMode === "soft"
                  ? willBakeOnVisualExport
                    ? "封装字幕（含烘焙）"
                    : "封装字幕"
                  : willBakeOnVisualExport
                    ? "烧录字幕（含烘焙）"
                    : "烧录字幕"
              : tool === "filter"
                ? willBakeOnVisualExport
                  ? "应用滤镜调色（含烘焙）"
                  : "应用滤镜调色"
                : metaMode === "strip"
                  ? "清除元数据"
                  : "保存元数据";

  return (
    <div className="mt-4 space-y-1">
      {tool === "transform" && (
        <>
          <OpenSettingRow
            label="变换动作"
            hint={info && info.rotation !== 0 ? `原片旋转 ${info.rotation}°` : undefined}
          >
            <SegmentedControl<typeof transformOp>
              ariaLabel="变换动作"
              value={transformOp}
              options={[
                { value: "rotate-right", label: "右转 90°" },
                { value: "rotate-left", label: "左转 90°" },
                { value: "rotate-180", label: "倒置 180°" },
                { value: "mirror", label: "左右镜像" },
                { value: "flip", label: "上下翻转" },
                { value: "bake", label: "仅像素烘焙" },
              ]}
              onChange={setTransformOp}
            />
          </OpenSettingRow>
          {isRotateAngleOp && (
            <OpenSettingRow label="烘焙选项">
              <Select<VideoBakeOptionMode>
                ariaLabel="烘焙选项"
                value={rotateBakePixels ? "pixels" : "metadata"}
                options={VIDEO_BAKE_MODE_OPTIONS}
                onChange={(mode) => setRotateBakePixels(mode === "pixels")}
                minMenuWidth={284}
                className="w-[284px] max-w-full"
              />
            </OpenSettingRow>
          )}
          {transformOp === "bake" && (
            <OpenSettingRow label="待烘焙项">
              <span className="text-[12.5px] text-[var(--muted-foreground)]">
                {info && info.bakeable.length > 0
                  ? info.bakeable.map((kind) => describeBakeableKind(kind, info)).join(" · ")
                  : "当前视频无旋转/非方像素/VFR/HDR 标记，点击下方按钮将按观看态重编码标准化像素"}
              </span>
            </OpenSettingRow>
          )}
        </>
      )}

      {tool === "crop" && (
        <OpenSettingRow label="裁切区域" hint="左上角坐标与像素宽高">
          <div className="flex flex-wrap items-center gap-2">
            <input value={cropX} onChange={(e) => setCropX(e.target.value)} placeholder="X" className={`${INPUT_CLASS} w-[76px]`} />
            <input value={cropY} onChange={(e) => setCropY(e.target.value)} placeholder="Y" className={`${INPUT_CLASS} w-[76px]`} />
            <input value={cropW} onChange={(e) => setCropW(e.target.value)} placeholder="宽" className={`${INPUT_CLASS} w-[84px]`} />
            <input value={cropH} onChange={(e) => setCropH(e.target.value)} placeholder="高" className={`${INPUT_CLASS} w-[84px]`} />
          </div>
        </OpenSettingRow>
      )}

      {tool === "delogo" && (
        <>
          <OpenSettingRow label="遮盖方式" hint="平滑插值或区域模糊">
            <SegmentedControl<"delogo" | "blur">
              ariaLabel="去水印方式"
              value={delogoMode}
              options={[
                { value: "delogo", label: "智能去台标" },
                { value: "blur", label: "区域马赛克模糊" },
              ]}
              onChange={setDelogoMode}
            />
          </OpenSettingRow>
          <OpenSettingRow label="遮盖区域清单" hint="支持一次去除多个台标或定时水印" alignTop>
            <div className="space-y-2">
              {delogoBoxes.map((box, idx) => (
                <div
                  key={idx}
                  className="space-y-1.5 rounded-lg border border-[var(--border)] bg-[var(--surface)] p-2.5"
                >
                  <div className="flex items-center justify-between text-[11.5px] text-[var(--muted-foreground)]">
                    <span className="font-medium text-[var(--foreground)]">区域 #{idx + 1}</span>
                    {delogoBoxes.length > 1 && (
                      <button
                        type="button"
                        onClick={() =>
                          setDelogoBoxes((prev) => prev.filter((_, itemIdx) => itemIdx !== idx))
                        }
                        className="cursor-pointer rounded p-0.5 hover:text-[var(--danger)]"
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </button>
                    )}
                  </div>
                  <div className="flex flex-wrap items-center gap-1.5">
                    <input value={box.x} onChange={(e) => updateDelogoBox(idx, { x: e.target.value })} placeholder="X" className={`${INPUT_CLASS} w-[66px]`} />
                    <input value={box.y} onChange={(e) => updateDelogoBox(idx, { y: e.target.value })} placeholder="Y" className={`${INPUT_CLASS} w-[66px]`} />
                    <input value={box.w} onChange={(e) => updateDelogoBox(idx, { w: e.target.value })} placeholder="宽" className={`${INPUT_CLASS} w-[70px]`} />
                    <input value={box.h} onChange={(e) => updateDelogoBox(idx, { h: e.target.value })} placeholder="高" className={`${INPUT_CLASS} w-[70px]`} />
                    <input value={box.from} onChange={(e) => updateDelogoBox(idx, { from: e.target.value })} placeholder="起始(可选)" className={`${INPUT_CLASS} w-[96px]`} />
                    <input value={box.to} onChange={(e) => updateDelogoBox(idx, { to: e.target.value })} placeholder="结束(可选)" className={`${INPUT_CLASS} w-[96px]`} />
                  </div>
                </div>
              ))}
              <Button
                variant="outline"
                size="sm"
                onClick={() =>
                  setDelogoBoxes((prev) => [
                    ...prev,
                    { x: "20", y: "20", w: "160", h: "60", from: "", to: "" },
                  ])
                }
              >
                <Plus className="h-3.5 w-3.5" />
                添加一个遮盖区域
              </Button>
            </div>
          </OpenSettingRow>
        </>
      )}

      {tool === "watermark" && (
        <>
          <OpenSettingRow label="水印类型" hint="文字自动渲染抗锯齿透明图">
            <SegmentedControl<"text" | "image">
              ariaLabel="水印类型"
              value={wmSource}
              options={[
                { value: "text", label: "文字水印" },
                { value: "image", label: "图片 / Logo" },
              ]}
              onChange={setWmSource}
            />
          </OpenSettingRow>
          {wmSource === "text" ? (
            <OpenSettingRow label="水印文字" hint="支持中文与多行">
              <input
                type="text"
                value={wmText}
                onChange={(e) => setWmText(e.target.value)}
                placeholder="输入水印文字"
                className={`${INPUT_CLASS} w-full max-w-[280px] font-sans`}
              />
            </OpenSettingRow>
          ) : (
            <OpenSettingRow label="水印图片" hint="建议透明底 PNG">
              <div className="flex items-center gap-2">
                <span className="min-w-0 flex-1 truncate rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 py-1.5 font-mono text-[12px]">
                  {wmImage ? displayLeafName(wmImage) : "未选择水印图片"}
                </span>
                <Button
                  variant="outline"
                  size="sm"
                  onClick={async () => {
                    const picked = await pickFiles({ title: "选择水印图片", filters: IMAGE_DIALOG_FILTERS });
                    if (picked[0]) setWmImage(picked[0]);
                  }}
                >
                  <FolderOpen className="h-3.5 w-3.5" />
                  选择…
                </Button>
              </div>
            </OpenSettingRow>
          )}
          <OpenSettingRow label="位置与透明" hint={`透明度 ${wmOpacity}% · 比例 ${wmScale}%`}>
            <div className="flex flex-wrap items-center gap-3">
              <Select<WatermarkPosition>
                ariaLabel="水印位置"
                value={wmPos === "tile" ? "bottom-right" : wmPos}
                options={WATERMARK_POSITION_OPTIONS.filter((opt) => opt.value !== "tile")}
                className="w-[128px]"
                onChange={setWmPos}
              />
              <Slider value={wmOpacity} min={10} max={100} step={5} ariaLabel="透明度" className="w-[120px]" onChange={setWmOpacity} />
              <Slider value={wmScale} min={5} max={50} step={1} ariaLabel="水印宽度占比" className="w-[110px]" onChange={setWmScale} />
            </div>
          </OpenSettingRow>
          <OpenSettingRow label="生效时间" hint="留空全程显示，支持 00:01:20">
            <div className="flex items-center gap-2">
              <input value={wmFrom} onChange={(e) => setWmFrom(e.target.value)} placeholder="起始(可选)" className={`${INPUT_CLASS} w-[124px]`} />
              <span className="text-[12px] text-[var(--muted-foreground)]">至</span>
              <input value={wmTo} onChange={(e) => setWmTo(e.target.value)} placeholder="结束(可选)" className={`${INPUT_CLASS} w-[124px]`} />
            </div>
          </OpenSettingRow>
        </>
      )}

      {tool === "subtitle" && (
        <>
          <div className="mb-2 flex flex-wrap items-center justify-between gap-2 rounded-lg border border-[var(--border)] bg-[var(--surface-hover)]/45 px-3 py-2 text-[12px] text-[var(--muted-foreground)]">
            <span>仅需转换独立字幕 / LRC 歌词格式、修复乱码或平移时间轴（无需视频）？</span>
            <button
              type="button"
              onClick={() => setActivePage("subtitle-convert")}
              className="cursor-pointer font-medium text-[var(--primary)] hover:underline"
            >
              前往字幕歌词互转 →
            </button>
          </div>
          <OpenSettingRow label="字幕模式" hint="自动修复乱码">
            <Select<typeof subMode>
              ariaLabel="字幕模式"
              value={subMode}
              options={[
                { value: "soft", label: "封装外挂字幕，速度快，播放器内可开关" },
                { value: "burn", label: "烧录外挂字幕，重编码压入画面，所有设备可见" },
                { value: "burn-track", label: "烧录内嵌字幕，重编码将自带字幕压入画面" },
                { value: "extract", label: "提取内嵌字幕，导出为独立字幕文件" },
              ]}
              onChange={setSubMode}
              minMenuWidth={324}
              className="w-[324px] max-w-full"
            />
          </OpenSettingRow>
          {(subMode === "soft" || subMode === "burn") && (
            <OpenSettingRow label="字幕文件" hint="留空匹配同名文件">
              <div className="flex items-center gap-2">
                <span className="min-w-0 flex-1 truncate rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 py-1.5 text-[12.5px]">
                  {subPath ? displayLeafName(subPath) : "自动匹配同名外挂字幕"}
                </span>
                {subPath && (
                  <Button variant="ghost" size="sm" onClick={() => setSubPath("")}>
                    重置
                  </Button>
                )}
                <Button
                  variant="outline"
                  size="sm"
                  onClick={async () => {
                    const picked = await pickFiles({ title: "选择字幕文件", filters: SUBTITLE_DIALOG_FILTERS });
                    if (picked[0]) setSubPath(picked[0]);
                  }}
                >
                  <FolderOpen className="h-3.5 w-3.5" />
                  选择…
                </Button>
              </div>
            </OpenSettingRow>
          )}
          {(subMode === "burn-track" || subMode === "extract") && (
            <OpenSettingRow label="字幕轨道" hint="0 为第 1 条">
              <NumberField
                ariaLabel="字幕轨道序号"
                value={Number.parseInt(subTrack, 10) || 0}
                min={0}
                max={32}
                step={1}
                onValueChange={(val) => setSubTrack(String(Math.max(0, Math.round(defaultTo(val, 0)))))}
                className="w-[108px]"
              />
            </OpenSettingRow>
          )}
          {subMode === "extract" && (
            <OpenSettingRow label="导出格式">
              <SegmentedControl<".srt" | ".ass" | ".vtt">
                ariaLabel="导出字幕格式"
                value={subExtractExt}
                options={[
                  { value: ".srt", label: "SRT" },
                  { value: ".ass", label: "ASS" },
                  { value: ".vtt", label: "VTT" },
                ]}
                onChange={setSubExtractExt}
              />
            </OpenSettingRow>
          )}
        </>
      )}

      {tool === "metadata" && (
        <>
          <OpenSettingRow label="处理方式" hint="全程流拷贝无损，不重新编码画面">
            <SegmentedControl<"edit" | "strip">
              ariaLabel="元数据处理方式"
              value={metaMode}
              options={[
                { value: "edit", label: "编辑标签" },
                { value: "strip", label: "一键清除全部元数据" },
              ]}
              onChange={setMetaMode}
            />
          </OpenSettingRow>
          {metaMode === "edit" && (
            <OpenSettingRow label="媒体标签" hint="留空字段保持原值不变" alignTop>
              <div className="grid max-w-[420px] grid-cols-2 gap-2">
                <input value={metaTitle} onChange={(e) => setMetaTitle(e.target.value)} placeholder="标题 Title" className={`${INPUT_CLASS} font-sans`} />
                <input value={metaArtist} onChange={(e) => setMetaArtist(e.target.value)} placeholder="作者 / 艺术家" className={`${INPUT_CLASS} font-sans`} />
                <input value={metaAlbum} onChange={(e) => setMetaAlbum(e.target.value)} placeholder="专辑 / 系列" className={`${INPUT_CLASS} font-sans`} />
                <input value={metaYear} onChange={(e) => setMetaYear(e.target.value)} placeholder="年份，如 2026" className={INPUT_CLASS} />
                <input value={metaGenre} onChange={(e) => setMetaGenre(e.target.value)} placeholder="流派 / 分类" className={`${INPUT_CLASS} font-sans`} />
                <input value={metaComment} onChange={(e) => setMetaComment(e.target.value)} placeholder="备注 Comment" className={`${INPUT_CLASS} font-sans`} />
              </div>
            </OpenSettingRow>
          )}
        </>
      )}

      {tool === "filter" && (
        <>
          <OpenSettingRow label="一键滤镜" hint="可多选叠加（含视频防抖）">
            <div className="flex flex-wrap gap-1.5">
              {[
                { label: "视频防抖", active: fStabilize, toggle: () => setFStabilize((v) => !v) },
                { label: "视频倒放", active: fReverse, toggle: () => setFReverse((v) => !v) },
                { label: "去隔行", active: fDeinterlace, toggle: () => setFDeinterlace((v) => !v) },
                { label: "画面降噪", active: fDenoise, toggle: () => setFDenoise((v) => !v) },
                { label: "黑白灰度", active: fGray, toggle: () => setFGray((v) => !v) },
              ].map((item) => (
                <button
                  key={item.label}
                  type="button"
                  onClick={item.toggle}
                  className={
                    item.active
                      ? "h-7 cursor-pointer rounded-md border border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_12%,var(--surface))] px-2.5 text-[12px] font-medium text-[var(--primary)]"
                      : "h-7 cursor-pointer rounded-md border border-[var(--border)] bg-[var(--surface)] px-2.5 text-[12px] text-[var(--muted-foreground)] hover:text-[var(--foreground)]"
                  }
                >
                  {item.label}
                </button>
              ))}
            </div>
          </OpenSettingRow>
          <OpenSettingRow label="画幅填充" hint="横竖屏转换自动等比补边不裁切">
            <div className="flex flex-wrap items-center gap-2">
              <SegmentedControl<typeof fPadRatio>
                ariaLabel="目标画幅比例"
                value={fPadRatio}
                options={[
                  { value: "", label: "不填充" },
                  { value: "16:9", label: "16:9" },
                  { value: "9:16", label: "9:16 竖屏" },
                  { value: "4:3", label: "4:3" },
                  { value: "1:1", label: "1:1" },
                ]}
                onChange={setFPadRatio}
              />
              {fPadRatio && (
                <SegmentedControl<"black" | "white">
                  ariaLabel="填充底色"
                  value={fPadColor}
                  options={[
                    { value: "black", label: "黑边" },
                    { value: "white", label: "白边" },
                  ]}
                  onChange={setFPadColor}
                />
              )}
            </div>
          </OpenSettingRow>
          <OpenSettingRow label="淡入 / 淡出" hint="单位秒，留空跳过">
            <div className="flex items-center gap-2">
              <input value={fFadeIn} onChange={(e) => setFFadeIn(e.target.value)} placeholder="淡入(秒)" className={`${INPUT_CLASS} w-[110px]`} />
              <input value={fFadeOut} onChange={(e) => setFFadeOut(e.target.value)} placeholder="淡出(秒)" className={`${INPUT_CLASS} w-[110px]`} />
            </div>
          </OpenSettingRow>
          <OpenSettingRow label="色彩微调" hint={`亮度 ${fBright}% · 对比 ${fContrast}% · 饱和 ${fSat}%`} alignTop>
            <div className="space-y-2 max-w-[300px]">
              <Slider value={fBright} min={-50} max={50} step={5} ariaLabel="亮度" onChange={setFBright} />
              <Slider value={fContrast} min={50} max={180} step={5} ariaLabel="对比度" onChange={setFContrast} />
              <Slider value={fSat} min={0} max={200} step={5} ariaLabel="饱和度" onChange={setFSat} />
            </div>
          </OpenSettingRow>
        </>
      )}

      <OpenSettingRow label="输出位置" hint="默认源文件旁" alignTop>
        <OutputDirField
          value={outDirOverride}
          onChange={onChangeOutDir}
          onPickDir={onPickOutDir}
          defaultDir={defaultParentDir}
        />
      </OpenSettingRow>

      <div className="pt-4">
        <Button
          variant="primary"
          size="lg"
          disabled={
            submitting ||
            (tool === "watermark" && ((wmSource === "text" && !wmText.trim()) || (wmSource === "image" && !wmImage)))
          }
          onClick={() => void handleRun()}
        >
          {primaryButtonLabel}
        </Button>
      </div>
    </div>
  );
}

export function VideoRotatePanel(props: VideoPanelBaseProps) {
  return <VideoVisualPanel {...props} tool="transform" />;
}

export function VideoCropPanel(props: VideoPanelBaseProps) {
  return (
    <VideoCropStudio
      sourcePath={props.sourcePath}
      info={props.info}
      bakeMetadata={props.bakeMetadata}
      outDirOverride={props.outDirOverride}
      defaultParentDir={props.defaultParentDir}
      onChangeOutDir={props.onChangeOutDir}
      onPickOutDir={props.onPickOutDir}
    />
  );
}

export function VideoDelogoPanel(props: VideoPanelBaseProps) {
  return (
    <VideoDelogoStudio
      sourcePath={props.sourcePath}
      info={props.info}
      bakeMetadata={props.bakeMetadata}
      outDirOverride={props.outDirOverride}
      defaultParentDir={props.defaultParentDir}
      onChangeOutDir={props.onChangeOutDir}
      onPickOutDir={props.onPickOutDir}
    />
  );
}

export function VideoWatermarkPanel(props: VideoPanelBaseProps) {
  return (
    <VideoWatermarkStudio
      sourcePath={props.sourcePath}
      info={props.info}
      bakeMetadata={props.bakeMetadata}
      outDirOverride={props.outDirOverride}
      defaultParentDir={props.defaultParentDir}
      onChangeOutDir={props.onChangeOutDir}
      onPickOutDir={props.onPickOutDir}
    />
  );
}

export function VideoSubtitlePanel(props: VideoPanelBaseProps) {
  return <VideoVisualPanel {...props} tool="subtitle" />;
}

export function VideoFilterPanel(props: VideoPanelBaseProps) {
  return (
    <VideoFilterStudio
      sourcePath={props.sourcePath}
      info={props.info}
      bakeMetadata={props.bakeMetadata}
      outDirOverride={props.outDirOverride}
      defaultParentDir={props.defaultParentDir}
      onChangeOutDir={props.onChangeOutDir}
      onPickOutDir={props.onPickOutDir}
    />
  );
}

export function VideoMetadataPanel(props: VideoPanelBaseProps) {
  return (
    <MediaMetadataStudio
      mediaKind="video"
      sourcePath={props.sourcePath}
      info={props.info}
      bakeMetadata={props.bakeMetadata}
      outDirOverride={props.outDirOverride}
      defaultParentDir={props.defaultParentDir}
      onChangeOutDir={props.onChangeOutDir}
      onPickOutDir={props.onPickOutDir}
    />
  );
}

export function VideoGifPanel(props: VideoPanelBaseProps) {
  return (
    <VideoGifStudio
      sourcePath={props.sourcePath}
      info={props.info}
      outDirOverride={props.outDirOverride}
      defaultParentDir={props.defaultParentDir}
      onChangeOutDir={props.onChangeOutDir}
      onPickOutDir={props.onPickOutDir}
    />
  );
}

export function VideoScreenshotPanel(props: VideoPanelBaseProps) {
  return (
    <VideoFrameStudio
      mode="screenshot"
      sourcePath={props.sourcePath}
      info={props.info}
      bakeMetadata={props.bakeMetadata}
      outDirOverride={props.outDirOverride}
      defaultParentDir={props.defaultParentDir}
      onChangeOutDir={props.onChangeOutDir}
      onPickOutDir={props.onPickOutDir}
    />
  );
}

type VideoCoverWriteMode = "both" | "meta" | "frame";

const VIDEO_COVER_WRITE_OPTIONS: { value: VideoCoverWriteMode; label: string }[] = [
  {
    value: "both",
    label: "同时写入容器元数据与片头第 1 帧（全平台兼容）",
  },
  {
    value: "meta",
    label: "仅写容器元数据封面（无损秒出，不改视频帧）",
  },
  {
    value: "frame",
    label: "仅硬渲染到片头第 1 帧（重编码，时长 +1 帧）",
  },
];

function detectImageBytesMime(bytes: Uint8Array): string | null {
  if (bytes.length >= 4 && bytes[0] === 0x89 && bytes[1] === 0x50 && bytes[2] === 0x4e && bytes[3] === 0x47) {
    return "image/png";
  }
  if (bytes.length >= 3 && bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff) {
    return "image/jpeg";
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
  if (bytes.length >= 4 && bytes[0] === 0x47 && bytes[1] === 0x49 && bytes[2] === 0x46) {
    return "image/gif";
  }
  if (bytes.length >= 2 && bytes[0] === 0x42 && bytes[1] === 0x4d) {
    return "image/bmp";
  }
  return null;
}

/**
 * 视频封面专属面板：
 * - 自动拉伸：引擎端与实时预览端统一将封面图片 100% 拉伸铺满目标视频的观看态宽高（`scale=W:H` / `object-fill`，零黑边）；
 * - 双写支持：默认同时执行「片头硬渲染第 1 帧」+「容器 `attached_pic` 缩略图流写入」，兼顾系统文件管理器与微信/短视频平台首帧抽图。
 */
export function VideoCoverPanel({
  sourcePath,
  extraPaths,
  onChangeExtraPaths,
  info,
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
}: VideoPanelBaseProps) {
  const { launchTask, launchTaskPipeline, pushToast } = useApp();
  const [writeMode, setWriteMode] = useState<VideoCoverWriteMode>("both");
  const [previewUrl, setPreviewUrl] = useState<string | null>(null);
  const [naturalDims, setNaturalDims] = useState<{ width: number; height: number } | null>(null);
  const [submitting, setSubmitting] = useState(false);

  const coverPath = defaultTo(extraPaths[0], "");
  const targetW = info?.displayWidth || info?.video?.width || 1280;
  const targetH = info?.displayHeight || info?.video?.height || 720;

  useEffect(() => {
    setNaturalDims(null);
    if (!coverPath) {
      setPreviewUrl(null);
      return;
    }
    let cancelled = false;
    let objectUrl: string | null = null;
    void readImagePreviewBytes(coverPath)
      .then((bytes) => {
        if (cancelled) return;
        const mime = detectImageBytesMime(bytes);
        if (mime && bytes.length > 0) {
          const copy = new Uint8Array(bytes.byteLength);
          copy.set(bytes);
          objectUrl = URL.createObjectURL(new Blob([copy], { type: mime }));
          setPreviewUrl(objectUrl);
        } else {
          setPreviewUrl(null);
        }
      })
      .catch(() => {
        if (!cancelled) setPreviewUrl(null);
      });

    return () => {
      cancelled = true;
      if (objectUrl) {
        URL.revokeObjectURL(objectUrl);
      }
    };
  }, [coverPath]);

  const handlePickCoverImage = async () => {
    const picked = await pickFiles({
      title: "选择视频封面图片",
      multiple: false,
      directory: false,
      filters: IMAGE_DIALOG_FILTERS,
    });
    if (picked[0]) {
      onChangeExtraPaths([picked[0]]);
    }
  };

  const handleRunCover = async () => {
    if (!coverPath || submitting) return;
    setSubmitting(true);
    try {
      const rawExt = sourceExtOrMp4(sourcePath);
      const needsAttachedPic = writeMode === "both" || writeMode === "meta";
      // MJPEG `attached_pic` 仅 MP4 / MOV / MKV / M4V 容器原生支持，其余容器自动输出为 .mp4 避免封装报错
      const outExt =
        !needsAttachedPic ||
        [".mp4", ".m4v", ".mov", ".mkv"].includes(rawExt.toLowerCase())
          ? rawExt
          : ".mp4";
      const outputPath = await computeSuffixedOutput(
        sourcePath,
        `-cover${outExt}`,
        outDirOverride,
      );
      if (!outputPath) {
        pushToast("error", "无法推导封面输出路径");
        return;
      }
      const folder = await resolveParentDir(outputPath);
      const stretchSummary = `自动拉伸 ${targetW}×${targetH}`;

      if (writeMode === "both") {
        const stagedPath = await createTransientBakeTarget(outputPath, outputPath);
        await launchTaskPipeline({
          title: displayLeafName(sourcePath),
          verb: "写入封面并渲染首帧",
          summarizeKind: "media-studio",
          summaryHint: `${stretchSummary} · 容器封面 + 片头 1 帧`,
          steps: [
            [
              "media",
              "insert-frame",
              sourcePath,
              coverPath,
              "--front",
              "--output",
              stagedPath,
            ],
            ["media", "cover", stagedPath, coverPath, "--output", outputPath],
          ],
          workingDir: folder,
          folder,
          product: outputPath,
          partialOutput: outputPath,
          cleanupFiles: [stagedPath],
        });
      } else if (writeMode === "meta") {
        await launchTask({
          title: displayLeafName(sourcePath),
          verb: "写入容器封面",
          summarizeKind: "media-studio",
          summaryHint: `${stretchSummary} · 容器元数据`,
          args: ["media", "cover", sourcePath, coverPath, "--output", outputPath],
          workingDir: folder,
          folder,
          product: outputPath,
        });
      } else {
        await launchTask({
          title: displayLeafName(sourcePath),
          verb: "渲染首帧封面",
          summarizeKind: "media-studio",
          summaryHint: `${stretchSummary} · 片头第 1 帧`,
          args: [
            "media",
            "insert-frame",
            sourcePath,
            coverPath,
            "--front",
            "--output",
            outputPath,
          ],
          workingDir: folder,
          folder,
          product: outputPath,
        });
      }
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="mt-4 space-y-3.5">
      {/* 实时等画幅自动拉伸预览框（与引擎 `scale=W:H` 100% 像素比例一致） */}
      <SurfaceCard className="overflow-hidden">
        <div className="flex flex-col items-center justify-center bg-[#0f131b] px-4 py-4">
          <div
            style={{
              aspectRatio: `${targetW} / ${targetH}`,
              height: targetH >= targetW ? "228px" : undefined,
              width: targetW > targetH ? "min(100%, 405px)" : undefined,
            }}
            onClick={() => {
              if (!coverPath) void handlePickCoverImage();
            }}
            className={cn(
              "relative overflow-hidden rounded-lg",
              coverPath
                ? "shadow-[0_10px_28px_rgba(0,0,0,0.5)] ring-1 ring-white/15"
                : "flex cursor-pointer flex-col items-center justify-center gap-2 border border-dashed border-white/25 bg-white/[0.03] px-4 text-center text-slate-300 transition-colors hover:border-[#5b9bd5] hover:bg-white/[0.06]",
            )}
          >
            {coverPath && previewUrl ? (
              <img
                src={previewUrl}
                alt="自动拉伸后的视频封面预览"
                onLoad={(event) => {
                  const img = event.currentTarget;
                  if (img.naturalWidth > 0 && img.naturalHeight > 0) {
                    setNaturalDims({ width: img.naturalWidth, height: img.naturalHeight });
                  }
                }}
                className="block h-full w-full object-fill select-none"
              />
            ) : coverPath ? (
              <div className="flex h-full w-full items-center justify-center px-4 text-center text-[12.5px] text-slate-300">
                已选择 {displayLeafName(coverPath)}（导出时自动拉伸铺满 {targetW}×{targetH}）
              </div>
            ) : (
              <>
                <ImagePlus className="size-5 text-[#5b9bd5]" />
                <span className="text-[12.5px] font-medium text-slate-200">
                  点击选择封面图，或直接将图片拖入窗口
                </span>
                <span className="text-[11.5px] text-slate-400 tabular-nums">
                  自动拉伸铺满 {targetW} × {targetH}
                </span>
              </>
            )}
          </div>

          {coverPath && (
            <div className="mt-2.5 text-[12px] text-slate-400 tabular-nums">
              {naturalDims
                ? `原图 ${naturalDims.width} × ${naturalDims.height} → 自动拉伸铺满 ${targetW} × ${targetH}`
                : `自动拉伸铺满 ${targetW} × ${targetH}`}
            </div>
          )}
        </div>

        <div className="divide-y divide-[var(--border)]/80 border-t border-[var(--border)]/80">
          <FieldRow label="封面图片">
            <div className="flex flex-wrap items-center gap-2">
              <span className="min-w-0 flex-1 truncate rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 py-1.5 text-[12.5px] text-[var(--foreground)]">
                {coverPath ? displayLeafName(coverPath) : "未选择封面图片"}
              </span>
              <Button variant="outline" size="sm" onClick={() => void handlePickCoverImage()}>
                <FolderOpen className="size-3.5" />
                {coverPath ? "更换图片…" : "选择图片…"}
              </Button>
              {coverPath && (
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => onChangeExtraPaths([])}
                  aria-label="移除封面图片"
                >
                  <X className="size-3.5" />
                </Button>
              )}
            </div>
          </FieldRow>

          <FieldRow label="写入方式">
            <Select<VideoCoverWriteMode>
              ariaLabel="封面写入方式"
              value={writeMode}
              options={VIDEO_COVER_WRITE_OPTIONS}
              onChange={setWriteMode}
              minMenuWidth={332}
              className="w-[332px] max-w-full"
            />
          </FieldRow>

          <FieldRow label="输出位置">
            <OutputDirField
              value={outDirOverride}
              onChange={onChangeOutDir}
              onPickDir={onPickOutDir}
              defaultDir={defaultParentDir}
            />
          </FieldRow>
        </div>
      </SurfaceCard>

      <div className="pt-1">
        <Button
          variant="primary"
          size="lg"
          disabled={submitting || !coverPath}
          onClick={() => void handleRunCover()}
        >
          {!coverPath
            ? "请先选择封面图片"
            : writeMode === "both"
              ? "写入容器封面并渲染首帧"
              : writeMode === "meta"
                ? "无损写入容器封面"
                : "渲染封面至片头第 1 帧"}
        </Button>
      </div>
    </div>
  );
}

export function VideoInsertFramePanel(props: VideoPanelBaseProps) {
  return (
    <VideoFrameStudio
      mode="insert-frame"
      sourcePath={props.sourcePath}
      info={props.info}
      bakeMetadata={props.bakeMetadata}
      outDirOverride={props.outDirOverride}
      defaultParentDir={props.defaultParentDir}
      onChangeOutDir={props.onChangeOutDir}
      onPickOutDir={props.onPickOutDir}
    />
  );
}
