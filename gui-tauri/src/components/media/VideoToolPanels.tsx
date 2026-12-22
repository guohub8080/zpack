import { FolderOpen, Plus, Trash2 } from "lucide-react";
import { useState } from "react";
import { Button } from "@/components/ui/Button";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { Select } from "@/components/ui/Select";
import { OpenSettingRow, OutputDirField } from "@/components/ui/SettingRow";
import { Slider } from "@/components/ui/Slider";
import { useApp } from "@/context/AppContext";
import {
  computeDirOutput,
  computeSuffixedOutput,
  createTransientPngBeside,
  pickFiles,
  resolveParentDir,
} from "@/lib/bridge";
import { displayLeafName } from "@/lib/format";
import {
  AUDIO_OR_VIDEO_DIALOG_FILTERS,
  extractFileExtension,
  IMAGE_DIALOG_FILTERS,
  SUBTITLE_DIALOG_FILTERS,
  VIDEO_DIALOG_FILTERS,
  WATERMARK_POSITION_OPTIONS,
  type MediaInfoReport,
  type WatermarkPosition,
} from "@/lib/mediaSpec";
import { renderTextWatermarkPng } from "@/lib/watermarkCanvas";

interface VideoPanelBaseProps {
  sourcePath: string;
  extraPaths: string[];
  onChangeExtraPaths: (next: string[]) => void;
  info: MediaInfoReport | null;
  outDirOverride: string;
  defaultParentDir: string;
  onChangeOutDir: (dir: string) => void;
  onPickOutDir: () => void;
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
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
}: VideoPanelBaseProps & { mode: "clip" | "split" | "speed" }) {
  const { launchTask, pushToast } = useApp();
  const [startTime, setStartTime] = useState("0");
  const [endTime, setEndTime] = useState("10");
  const [copyFast, setCopyFast] = useState(true);

  const [splitBy, setSplitBy] = useState<"count" | "duration" | "size">("count");
  const [splitValue, setSplitValue] = useState("2");
  const [splitCopy, setSplitCopy] = useState(true);

  const [speedFactor, setSpeedFactor] = useState("1.5");
  const [submitting, setSubmitting] = useState(false);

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
        await launchTask({
          title: displayLeafName(sourcePath),
          verb: "分割视频",
          summarizeKind: "media-studio",
          args,
          workingDir: outDir,
          folder: outDir,
          product: outDir,
        });
      } else {
        const outputPath = await computeSuffixedOutput(
          sourcePath,
          `-${speedFactor.trim()}x${ext}`,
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
          summaryHint: `${speedFactor.trim()}×`,
          args: ["media", "speed", sourcePath, outputPath, "--factor", speedFactor.trim()],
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
          <OpenSettingRow label="分割依据" hint="均匀切片输出子目录">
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
        <OpenSettingRow label="播放倍率" hint="范围 0.25× – 4.0×">
          <div className="flex flex-wrap items-center gap-2">
            <input
              type="text"
              value={speedFactor}
              onChange={(event) => setSpeedFactor(event.target.value)}
              placeholder="如 1.5"
              className={`${INPUT_CLASS} w-[96px]`}
            />
            {["0.5", "0.75", "1.25", "1.5", "2", "3"].map((val) => (
              <button
                key={val}
                type="button"
                onClick={() => setSpeedFactor(val)}
                className="h-7 cursor-pointer rounded-md border border-[var(--border)] bg-[var(--surface)] px-2 font-mono text-[11.5px] text-[var(--muted-foreground)] hover:border-[var(--primary)] hover:text-[var(--primary)]"
              >
                {val}×
              </button>
            ))}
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
            (subAction === "speed" && !speedFactor.trim())
          }
          onClick={() => void handleRun()}
        >
          {subAction === "clip" ? "开始剪辑" : subAction === "split" ? "开始分割" : "应用倍速"}
        </Button>
      </div>
    </div>
  );
}

export function VideoClipPanel(props: VideoPanelBaseProps) {
  return <VideoTimelinePanel {...props} mode="clip" />;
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
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
}: VideoPanelBaseProps & { mode: "merge" | "mux" | "demux" }) {
  const { launchTask, pushToast } = useApp();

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
        await launchTask({
          title: displayLeafName(sourcePath),
          verb: "流分离",
          summarizeKind: "media-studio",
          args: ["media", "demux", sourcePath, "--output-dir", outDir],
          workingDir: outDir,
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
          {subAction === "mux" ? "开始混流" : subAction === "merge" ? "开始拼接" : "无损拆流"}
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
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
}: VideoPanelBaseProps & { tool: VideoVisualTool }) {
  const { launchTask, pushToast } = useApp();

  const [transformOp, setTransformOp] = useState<
    "rotate-right" | "rotate-left" | "rotate-180" | "mirror" | "flip" | "bake"
  >("rotate-right");
  const [transformBake, setTransformBake] = useState(false);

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
          `-${transformOp}${ext}`,
          outDirOverride,
        );
        if (!outputPath) {
          return;
        }
        const folder = await resolveParentDir(outputPath);
        const args = ["media", transformOp, sourcePath, outputPath];
        const isRotate =
          transformOp === "rotate-right" ||
          transformOp === "rotate-left" ||
          transformOp === "rotate-180";
        if (isRotate && transformBake) {
          args.push("--bake");
        }
        await launchTask({
          title: displayLeafName(sourcePath),
          verb: transformOp === "bake" ? "烘焙显示元数据" : isRotate && transformBake ? "旋转并烘焙" : "画面变换",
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

  const primaryButtonLabel =
    tool === "transform"
      ? "应用旋转翻转"
      : tool === "crop"
        ? "裁切画面"
        : tool === "delogo"
          ? "开始去水印"
          : tool === "watermark"
            ? "添加水印"
            : tool === "subtitle"
              ? subMode === "extract"
                ? "提取字幕"
                : "处理字幕"
              : tool === "filter"
                ? "应用滤镜调色"
                : metaMode === "strip"
                  ? "清除元数据"
                  : "保存元数据";

  return (
    <div className="mt-4 space-y-1">
      {tool === "transform" && (
        <>
          <OpenSettingRow
            label="方向变换"
            hint={
              info && info.rotation !== 0
                ? `当前源文件旋转角 ${info.rotation}°`
                : "无损写元数据或像素翻转"
            }
          >
            <SegmentedControl<typeof transformOp>
              ariaLabel="方向变换"
              value={transformOp}
              options={[
                { value: "rotate-right", label: "右转 90°" },
                { value: "rotate-left", label: "左转 90°" },
                { value: "rotate-180", label: "倒置 180°" },
                { value: "mirror", label: "左右镜像" },
                { value: "flip", label: "上下翻转" },
                { value: "bake", label: "烘焙方向" },
              ]}
              onChange={setTransformOp}
            />
          </OpenSettingRow>
          {(transformOp === "rotate-right" ||
            transformOp === "rotate-left" ||
            transformOp === "rotate-180") && (
            <OpenSettingRow
              label="旋转方式"
              hint="写矩阵免重编秒出；烘焙进像素所有老播放器均不歪"
            >
              <SegmentedControl<"matrix" | "bake">
                ariaLabel="旋转方式"
                value={transformBake ? "bake" : "matrix"}
                options={[
                  { value: "matrix", label: "无损写矩阵（秒出）" },
                  { value: "bake", label: "烘焙进像素（--bake）" },
                ]}
                onChange={(mode) => setTransformBake(mode === "bake")}
              />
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
          <OpenSettingRow label="字幕模式" hint="自动修复 GBK/UTF-16 中文字幕乱码">
            <SegmentedControl<typeof subMode>
              ariaLabel="字幕方式"
              value={subMode}
              options={[
                { value: "soft", label: "软封装外挂" },
                { value: "burn", label: "硬烧外挂" },
                { value: "burn-track", label: "硬烧内嵌轨" },
                { value: "extract", label: "提取字幕" },
              ]}
              onChange={setSubMode}
            />
          </OpenSettingRow>
          {(subMode === "soft" || subMode === "burn") && (
            <OpenSettingRow label="外挂字幕" hint="留空自动匹配同目录同名 .srt/.ass">
              <div className="flex items-center gap-2">
                <span className="min-w-0 flex-1 truncate rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 py-1.5 font-mono text-[12px]">
                  {subPath ? displayLeafName(subPath) : "自动匹配同名外挂字幕"}
                </span>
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
            <OpenSettingRow label="内嵌字幕轨" hint="0 代表视频内第 1 条字幕轨">
              <div className="flex flex-wrap items-center gap-2">
                <input value={subTrack} onChange={(e) => setSubTrack(e.target.value)} placeholder="0" className={`${INPUT_CLASS} w-[84px]`} />
                {subMode === "extract" && (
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
                )}
              </div>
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
  return <VideoVisualPanel {...props} tool="crop" />;
}

export function VideoDelogoPanel(props: VideoPanelBaseProps) {
  return <VideoVisualPanel {...props} tool="delogo" />;
}

export function VideoWatermarkPanel(props: VideoPanelBaseProps) {
  return <VideoVisualPanel {...props} tool="watermark" />;
}

export function VideoSubtitlePanel(props: VideoPanelBaseProps) {
  return <VideoVisualPanel {...props} tool="subtitle" />;
}

export function VideoFilterPanel(props: VideoPanelBaseProps) {
  return <VideoVisualPanel {...props} tool="filter" />;
}

export function VideoMetadataPanel(props: VideoPanelBaseProps) {
  return <VideoVisualPanel {...props} tool="metadata" />;
}

/** 动图 GIF / 截图导帧 / 设置封面 / 插入静帧内部实现 */
function VideoFramePanel({
  mode: subAction,
  sourcePath,
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
}: VideoPanelBaseProps & { mode: "gif" | "screenshot" | "cover" | "insert-frame" }) {
  const { launchTask, pushToast } = useApp();
  const [gifFps, setGifFps] = useState("15");
  const [gifWidth, setGifWidth] = useState("480");
  const [gifStart, setGifStart] = useState("");
  const [gifEnd, setGifEnd] = useState("");

  const [shotTime, setShotTime] = useState("00:00:01");
  const [shotExt, setShotExt] = useState<".png" | ".jpg">(".png");

  const [imagePath, setImagePath] = useState("");
  const [insertAt, setInsertAt] = useState("0");
  const [insertDuration, setInsertDuration] = useState("2");
  const [submitting, setSubmitting] = useState(false);

  const handleRun = async () => {
    setSubmitting(true);
    try {
      const ext = sourceExtOrMp4(sourcePath);
      if (subAction === "gif") {
        const outputPath = await computeSuffixedOutput(sourcePath, ".gif", outDirOverride);
        if (!outputPath) {
          pushToast("error", "无法推导输出路径");
          return;
        }
        const args = [
          "media",
          "gif",
          sourcePath,
          outputPath,
          "--fps",
          gifFps,
          "--width",
          gifWidth,
        ];
        if (gifStart.trim()) args.push("--from", gifStart.trim());
        if (gifEnd.trim()) args.push("--to", gifEnd.trim());
        const folder = await resolveParentDir(outputPath);
        await launchTask({
          title: displayLeafName(sourcePath),
          verb: "生成 GIF",
          summarizeKind: "media-studio",
          summaryHint: `${gifFps}fps · 宽 ${gifWidth === "0" ? "原尺寸" : `${gifWidth}px`}`,
          args,
          workingDir: folder,
          folder,
          product: outputPath,
        });
      } else if (subAction === "screenshot") {
        const outputPath = await computeSuffixedOutput(sourcePath, `-frame${shotExt}`, outDirOverride);
        if (!outputPath) return;
        const folder = await resolveParentDir(outputPath);
        await launchTask({
          title: displayLeafName(sourcePath),
          verb: "截取静帧",
          summarizeKind: "media-studio",
          args: [
            "media",
            "screenshot",
            sourcePath,
            "--output",
            outputPath,
            "--time",
            shotTime.trim() || "0",
          ],
          workingDir: folder,
          folder,
          product: outputPath,
        });
      } else if (subAction === "cover") {
        const outputPath = await computeSuffixedOutput(sourcePath, `-cover${ext}`, outDirOverride);
        if (!outputPath) return;
        const folder = await resolveParentDir(outputPath);
        await launchTask({
          title: displayLeafName(sourcePath),
          verb: "设置封面",
          summarizeKind: "media-studio",
          args: ["media", "cover", sourcePath, imagePath, "--output", outputPath],
          workingDir: folder,
          folder,
          product: outputPath,
        });
      } else {
        const outputPath = await computeSuffixedOutput(sourcePath, `-inserted${ext}`, outDirOverride);
        if (!outputPath) return;
        const folder = await resolveParentDir(outputPath);
        await launchTask({
          title: displayLeafName(sourcePath),
          verb: "插入画面",
          summarizeKind: "media-studio",
          args: [
            "media",
            "insert-frame",
            sourcePath,
            imagePath,
            outputPath,
            "--at",
            insertAt.trim() || "0",
            "--duration",
            insertDuration.trim() || "2",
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
    <div className="mt-4 space-y-1">
      {subAction === "gif" && (
        <>
          <OpenSettingRow label="帧率与宽度" hint="双遍最优调色板防锯齿">
            <div className="flex flex-wrap items-center gap-2">
              <SegmentedControl<string>
                ariaLabel="GIF 帧率"
                value={gifFps}
                options={[
                  { value: "10", label: "10 fps" },
                  { value: "15", label: "15 fps" },
                  { value: "24", label: "24 fps" },
                ]}
                onChange={setGifFps}
              />
              <SegmentedControl<string>
                ariaLabel="GIF 宽度"
                value={gifWidth}
                options={[
                  { value: "320", label: "320px" },
                  { value: "480", label: "480px" },
                  { value: "640", label: "640px" },
                  { value: "0", label: "原宽" },
                ]}
                onChange={setGifWidth}
              />
            </div>
          </OpenSettingRow>
          <OpenSettingRow label="截取片段" hint="可选，留空转全片">
            <div className="flex items-center gap-2">
              <input value={gifStart} onChange={(e) => setGifStart(e.target.value)} placeholder="起始秒(可选)" className={`${INPUT_CLASS} w-[124px]`} />
              <span className="text-[12px] text-[var(--muted-foreground)]">至</span>
              <input value={gifEnd} onChange={(e) => setGifEnd(e.target.value)} placeholder="结束秒(可选)" className={`${INPUT_CLASS} w-[124px]`} />
            </div>
          </OpenSettingRow>
        </>
      )}

      {subAction === "screenshot" && (
        <OpenSettingRow label="时间与格式" hint="输入秒数或 00:01:20">
          <div className="flex flex-wrap items-center gap-2">
            <input value={shotTime} onChange={(e) => setShotTime(e.target.value)} className={`${INPUT_CLASS} w-[132px]`} />
            <SegmentedControl<".png" | ".jpg">
              ariaLabel="截图格式"
              value={shotExt}
              options={[
                { value: ".png", label: "PNG 无损" },
                { value: ".jpg", label: "JPG 轻巧" },
              ]}
              onChange={setShotExt}
            />
          </div>
        </OpenSettingRow>
      )}

      {(subAction === "cover" || subAction === "insert-frame") && (
        <>
          <OpenSettingRow label="选择图片" hint="PNG / JPG 封面或画面">
            <div className="flex items-center gap-2">
              <span className="min-w-0 flex-1 truncate rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 py-1.5 font-mono text-[12px]">
                {imagePath ? displayLeafName(imagePath) : "未选择图片"}
              </span>
              <Button
                variant="outline"
                size="sm"
                onClick={async () => {
                  const picked = await pickFiles({ title: "选择图片", filters: IMAGE_DIALOG_FILTERS });
                  if (picked[0]) setImagePath(picked[0]);
                }}
              >
                <FolderOpen className="h-3.5 w-3.5" />
                选择…
              </Button>
            </div>
          </OpenSettingRow>
          {subAction === "insert-frame" && (
            <OpenSettingRow label="插入位置" hint="时间点与停留秒数">
              <div className="flex items-center gap-2">
                <input value={insertAt} onChange={(e) => setInsertAt(e.target.value)} placeholder="时间点(秒)" className={`${INPUT_CLASS} w-[112px]`} />
                <input value={insertDuration} onChange={(e) => setInsertDuration(e.target.value)} placeholder="持续(秒)" className={`${INPUT_CLASS} w-[112px]`} />
              </div>
            </OpenSettingRow>
          )}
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
          disabled={submitting || ((subAction === "cover" || subAction === "insert-frame") && !imagePath)}
          onClick={() => void handleRun()}
        >
          {subAction === "gif"
            ? "生成 GIF"
            : subAction === "screenshot"
              ? "导出截图"
              : subAction === "cover"
                ? "写入封面"
                : "插入静帧"}
        </Button>
      </div>
    </div>
  );
}

export function VideoGifPanel(props: VideoPanelBaseProps) {
  return <VideoFramePanel {...props} mode="gif" />;
}

export function VideoScreenshotPanel(props: VideoPanelBaseProps) {
  return <VideoFramePanel {...props} mode="screenshot" />;
}

export function VideoCoverPanel(props: VideoPanelBaseProps) {
  return <VideoFramePanel {...props} mode="cover" />;
}

export function VideoInsertFramePanel(props: VideoPanelBaseProps) {
  return <VideoFramePanel {...props} mode="insert-frame" />;
}
