import { FolderOpen, Plus, Trash2 } from "lucide-react";
import { useState } from "react";
import { Button } from "@/components/ui/Button";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { Select } from "@/components/ui/Select";
import { OpenSettingRow, OutputDirField } from "@/components/ui/SettingRow";
import { Slider } from "@/components/ui/Slider";
import { useApp } from "@/context/AppContext";
import { computeDirOutput, computeSuffixedOutput, pickFiles, resolveParentDir } from "@/lib/bridge";
import { displayLeafName } from "@/lib/format";
import {
  AUDIO_FORMAT_OPTIONS,
  AUDIO_OR_VIDEO_DIALOG_FILTERS,
  extractFileExtension,
  IMAGE_DIALOG_FILTERS,
  type AudioFormatExt,
} from "@/lib/mediaSpec";

interface AudioPanelBaseProps {
  sourcePath: string;
  extraPaths: string[];
  onChangeExtraPaths: (next: string[]) => void;
  outDirOverride: string;
  defaultParentDir: string;
  onChangeOutDir: (dir: string) => void;
  onPickOutDir: () => void;
}

const INPUT_CLASS =
  "h-8.5 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 font-mono text-[12.5px] text-[var(--foreground)] placeholder:font-sans placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none";

function audioExtOrMp3(sourcePath: string): string {
  const ext = extractFileExtension(sourcePath).toLowerCase();
  if (
    [
      ".mp3",
      ".m4a",
      ".flac",
      ".wav",
      ".aiff",
      ".caf",
      ".ogg",
      ".opus",
      ".aac",
      ".m4r",
      ".wma",
      ".ac3",
      ".dts",
      ".wv",
    ].includes(ext)
  ) {
    return ext;
  }
  return ".mp3";
}

/** 音频合并（含段间静音）与多轨混音内部实现 */
function AudioCombinePanel({
  mode: subAction,
  sourcePath,
  extraPaths: extraAudios,
  onChangeExtraPaths,
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
}: AudioPanelBaseProps & { mode: "merge" | "mix" }) {
  const { launchTask, pushToast } = useApp();
  const [gapSec, setGapSec] = useState("0");
  const [mixDuration, setMixDuration] = useState<"longest" | "shortest" | "first">("longest");
  const [targetExt, setTargetExt] = useState<AudioFormatExt>(".mp3");
  const [submitting, setSubmitting] = useState(false);

  const handleAddAudios = async () => {
    const picked = await pickFiles({
      title: "添加音频文件",
      multiple: true,
      directory: false,
      filters: AUDIO_OR_VIDEO_DIALOG_FILTERS,
    });
    if (picked.length > 0) {
      onChangeExtraPaths([...extraAudios, ...picked]);
    }
  };

  const handleRun = async () => {
    const allInputs = [sourcePath, ...extraAudios];
    if (allInputs.length < 2) {
      pushToast("warning", "请至少再添加 1 个音频文件");
      return;
    }
    setSubmitting(true);
    try {
      const suffix = subAction === "merge" ? `-merged${targetExt}` : `-mixed${targetExt}`;
      const outputPath = await computeSuffixedOutput(sourcePath, suffix, outDirOverride);
      if (!outputPath) {
        pushToast("error", "无法推导输出路径");
        return;
      }
      const args =
        subAction === "merge"
          ? ["audio", "merge", ...allInputs, "--output", outputPath, "--gap", gapSec.trim() || "0"]
          : ["audio", "mix", ...allInputs, "--output", outputPath, "--duration", mixDuration];
      const folder = await resolveParentDir(outputPath);
      await launchTask({
        title: `${subAction === "merge" ? "合并" : "混音"} ${allInputs.length} 条音频`,
        verb: subAction === "merge" ? "音频合并" : "多轨混音",
        summarizeKind: "media-studio",
        args,
        workingDir: folder,
        folder,
        product: outputPath,
      });
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="mt-4 space-y-1">
      <OpenSettingRow label="音频清单" hint="至少需要 2 条音轨" alignTop>
        <div className="space-y-2">
          <div className="rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 py-2 text-[12px]">
            <div className="font-mono text-[var(--foreground)]">1. {displayLeafName(sourcePath)}（主轨）</div>
            {extraAudios.map((path, idx) => (
              <div key={`${idx}-${path}`} className="mt-1 flex items-center justify-between gap-2 font-mono text-[var(--muted-foreground)]">
                <span className="truncate">{idx + 2}. {displayLeafName(path)}</span>
                <button
                  type="button"
                  onClick={() => onChangeExtraPaths(extraAudios.filter((_, i) => i !== idx))}
                  className="cursor-pointer rounded p-0.5 hover:text-[var(--danger)]"
                >
                  <Trash2 className="h-3.5 w-3.5" />
                </button>
              </div>
            ))}
          </div>
          <Button variant="outline" size="sm" onClick={() => void handleAddAudios()}>
            <Plus className="h-3.5 w-3.5" />
            添加音轨…
          </Button>
        </div>
      </OpenSettingRow>

      {subAction === "merge" ? (
        <OpenSettingRow label="段间静音" hint="每段间隔静音秒数">
          <input value={gapSec} onChange={(e) => setGapSec(e.target.value)} placeholder="0" className={`${INPUT_CLASS} w-[104px]`} />
        </OpenSettingRow>
      ) : (
        <OpenSettingRow label="混音时长" hint="决定混音结果总长度">
          <SegmentedControl<"longest" | "shortest" | "first">
            ariaLabel="混音时长策略"
            value={mixDuration}
            options={[
              { value: "longest", label: "按最长轨" },
              { value: "shortest", label: "按最短轨" },
              { value: "first", label: "按主轨长度" },
            ]}
            onChange={setMixDuration}
          />
        </OpenSettingRow>
      )}

      <OpenSettingRow label="输出格式" hint="合并/混音成品格式">
        <Select<AudioFormatExt>
          ariaLabel="输出音频格式"
          value={targetExt}
          className="w-[180px]"
          options={AUDIO_FORMAT_OPTIONS.map((item) => ({
            value: item.value,
            label: item.label,
            hint: item.lossless ? "无损" : undefined,
          }))}
          onChange={setTargetExt}
        />
      </OpenSettingRow>

      <OpenSettingRow label="输出位置" hint="默认源文件旁" alignTop>
        <OutputDirField
          value={outDirOverride}
          onChange={onChangeOutDir}
          onPickDir={onPickOutDir}
          defaultDir={defaultParentDir}
        />
      </OpenSettingRow>

      <div className="pt-4">
        <Button variant="primary" size="lg" disabled={submitting || extraAudios.length === 0} onClick={() => void handleRun()}>
          {subAction === "merge" ? "开始拼接" : "开始混音"}
        </Button>
      </div>
    </div>
  );
}

export function AudioMergePanel(props: AudioPanelBaseProps) {
  return <AudioCombinePanel {...props} mode="merge" />;
}

export function AudioMixPanel(props: AudioPanelBaseProps) {
  return <AudioCombinePanel {...props} mode="mix" />;
}

/** 音频裁剪与批量分段内部实现 */
function AudioSegmentPanel({
  mode: subAction,
  sourcePath,
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
}: AudioPanelBaseProps & { mode: "clip" | "split" }) {
  const { launchTask, pushToast } = useApp();
  const [startTime, setStartTime] = useState("0");
  const [endTime, setEndTime] = useState("30");
  const [splitBy, setSplitBy] = useState<"count" | "duration">("count");
  const [splitVal, setSplitVal] = useState("2");
  const [submitting, setSubmitting] = useState(false);

  const handleRun = async () => {
    setSubmitting(true);
    try {
      const ext = audioExtOrMp3(sourcePath);
      if (subAction === "clip") {
        const outputPath = await computeSuffixedOutput(sourcePath, `-clip${ext}`, outDirOverride);
        if (!outputPath) {
          pushToast("error", "无法推导输出路径");
          return;
        }
        const folder = await resolveParentDir(outputPath);
        await launchTask({
          title: displayLeafName(sourcePath),
          verb: "音频剪辑",
          summarizeKind: "media-studio",
          args: [
            "audio",
            "clip",
            sourcePath,
            outputPath,
            "--from",
            startTime.trim() || "0",
            "--to",
            endTime.trim(),
          ],
          workingDir: folder,
          folder,
          product: outputPath,
        });
      } else {
        const outDir = await computeDirOutput(sourcePath, "-split", outDirOverride);
        if (!outDir) {
          pushToast("error", "无法推导分段输出目录");
          return;
        }
        await launchTask({
          title: displayLeafName(sourcePath),
          verb: "音频分割",
          summarizeKind: "media-studio",
          args: [
            "audio",
            "split",
            sourcePath,
            "--output-dir",
            outDir,
            splitBy === "count" ? "--count" : "--duration",
            splitVal.trim(),
          ],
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
      {subAction === "clip" ? (
        <OpenSettingRow label="起止时间" hint="支持秒数或 00:01:30">
          <div className="flex items-center gap-2">
            <input value={startTime} onChange={(e) => setStartTime(e.target.value)} placeholder="起始" className={`${INPUT_CLASS} w-[124px]`} />
            <span className="text-[12px] text-[var(--muted-foreground)]">至</span>
            <input value={endTime} onChange={(e) => setEndTime(e.target.value)} placeholder="结束" className={`${INPUT_CLASS} w-[124px]`} />
          </div>
        </OpenSettingRow>
      ) : (
        <OpenSettingRow label="分段规则" hint="自动编号输出到子目录">
          <div className="flex items-center gap-2">
            <SegmentedControl<"count" | "duration">
              ariaLabel="分段规则"
              value={splitBy}
              options={[
                { value: "count", label: "按段数" },
                { value: "duration", label: "按每段秒数" },
              ]}
              onChange={(mode) => {
                setSplitBy(mode);
                setSplitVal(mode === "count" ? "2" : "60");
              }}
            />
            <input value={splitVal} onChange={(e) => setSplitVal(e.target.value)} className={`${INPUT_CLASS} w-[96px]`} />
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
          disabled={submitting || (subAction === "clip" ? !endTime.trim() : !splitVal.trim())}
          onClick={() => void handleRun()}
        >
          {subAction === "clip" ? "裁剪音频" : "开始分割"}
        </Button>
      </div>
    </div>
  );
}

export function AudioClipPanel(props: AudioPanelBaseProps) {
  return <AudioSegmentPanel {...props} mode="clip" />;
}

export function AudioSplitPanel(props: AudioPanelBaseProps) {
  return <AudioSegmentPanel {...props} mode="split" />;
}

/** 音频特效滤镜、专辑封面与 ID3 元数据内部实现 */
function AudioPostPanel({
  mode: subAction,
  sourcePath,
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
}: AudioPanelBaseProps & { mode: "filter" | "cover" | "metadata" }) {
  const { launchTask, pushToast } = useApp();
  const [volumeDb, setVolumeDb] = useState(0);
  const [loudnorm, setLoudnorm] = useState(false);
  const [denoise, setDenoise] = useState(false);
  const [reverse, setReverse] = useState(false);
  const [echo, setEcho] = useState(false);
  const [fadeIn, setFadeIn] = useState("");
  const [fadeOut, setFadeOut] = useState("");
  const [speed, setSpeed] = useState("");
  const [delayMs, setDelayMs] = useState("");
  const [coverImage, setCoverImage] = useState("");
  const [metaMode, setMetaMode] = useState<"edit" | "strip">("edit");
  const [metaTitle, setMetaTitle] = useState("");
  const [metaArtist, setMetaArtist] = useState("");
  const [metaAlbum, setMetaAlbum] = useState("");
  const [metaYear, setMetaYear] = useState("");
  const [metaGenre, setMetaGenre] = useState("");
  const [metaTrack, setMetaTrack] = useState("");
  const [metaComment, setMetaComment] = useState("");
  const [submitting, setSubmitting] = useState(false);

  const handleRun = async () => {
    setSubmitting(true);
    try {
      const ext = audioExtOrMp3(sourcePath);
      if (subAction === "filter") {
        const outputPath = await computeSuffixedOutput(sourcePath, `-fx${ext}`, outDirOverride);
        if (!outputPath) return;
        const args = ["audio", "filter", sourcePath, outputPath];
        if (volumeDb !== 0) args.push("--volume-db", String(volumeDb));
        if (loudnorm) args.push("--loudnorm");
        if (denoise) args.push("--denoise");
        if (reverse) args.push("--reverse");
        if (echo) args.push("--echo");
        if (fadeIn.trim()) args.push("--fade-in", fadeIn.trim());
        if (fadeOut.trim()) args.push("--fade-out", fadeOut.trim());
        if (speed.trim()) args.push("--speed", speed.trim());
        if (delayMs.trim() && Number(delayMs.trim()) > 0) {
          args.push("--delay-ms", delayMs.trim());
        }
        if (args.length <= 4) {
          pushToast("warning", "请至少选择或调整一项音频特效");
          return;
        }
        const folder = await resolveParentDir(outputPath);
        await launchTask({
          title: displayLeafName(sourcePath),
          verb: "音频特效",
          summarizeKind: "media-studio",
          args,
          workingDir: folder,
          folder,
          product: outputPath,
        });
      } else if (subAction === "metadata") {
        const outputPath = await computeSuffixedOutput(
          sourcePath,
          metaMode === "strip" ? `-clean${ext}` : `-meta${ext}`,
          outDirOverride,
        );
        if (!outputPath) return;
        const args = ["audio", "metadata", sourcePath, outputPath];
        if (metaMode === "strip") {
          args.push("--strip-all");
        } else {
          if (metaTitle.trim()) args.push("--title", metaTitle.trim());
          if (metaArtist.trim()) args.push("--artist", metaArtist.trim());
          if (metaAlbum.trim()) args.push("--album", metaAlbum.trim());
          if (metaYear.trim()) args.push("--year", metaYear.trim());
          if (metaGenre.trim()) args.push("--genre", metaGenre.trim());
          if (metaTrack.trim()) args.push("--track", metaTrack.trim());
          if (metaComment.trim()) args.push("--comment", metaComment.trim());
          if (args.length <= 4) {
            pushToast("warning", "请至少填写一项标签字段，或切换为「清除全部标签」");
            return;
          }
        }
        const folder = await resolveParentDir(outputPath);
        await launchTask({
          title: displayLeafName(sourcePath),
          verb: metaMode === "strip" ? "清除标签" : "编辑标签",
          summarizeKind: "media-studio",
          args,
          workingDir: folder,
          folder,
          product: outputPath,
        });
      } else {
        const outputPath = await computeSuffixedOutput(sourcePath, `-cover${ext}`, outDirOverride);
        if (!outputPath) return;
        const folder = await resolveParentDir(outputPath);
        await launchTask({
          title: displayLeafName(sourcePath),
          verb: "嵌入封面",
          summarizeKind: "media-studio",
          args: ["audio", "cover", sourcePath, coverImage, "--output", outputPath],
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
      {subAction === "filter" ? (
        <>
          <OpenSettingRow label="音量增益" hint={volumeDb === 0 ? "原始音量" : `${volumeDb > 0 ? "+" : ""}${volumeDb} dB`}>
            <Slider value={volumeDb} min={-24} max={24} step={1} ariaLabel="音量增益" className="max-w-[260px]" onChange={setVolumeDb} />
          </OpenSettingRow>
          <OpenSettingRow label="一键增强" hint="可自由组合">
            <div className="flex flex-wrap gap-1.5">
              {[
                { label: "响度归一化 (EBU R128)", active: loudnorm, toggle: () => setLoudnorm((v) => !v) },
                { label: "人声降噪", active: denoise, toggle: () => setDenoise((v) => !v) },
                { label: "音频倒放", active: reverse, toggle: () => setReverse((v) => !v) },
                { label: "回声特效", active: echo, toggle: () => setEcho((v) => !v) },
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
          <OpenSettingRow label="淡入 / 淡出 / 变速 / 延迟" hint="留空保持原样">
            <div className="flex flex-wrap items-center gap-2">
              <input value={fadeIn} onChange={(e) => setFadeIn(e.target.value)} placeholder="淡入(秒)" className={`${INPUT_CLASS} w-[92px]`} />
              <input value={fadeOut} onChange={(e) => setFadeOut(e.target.value)} placeholder="淡出(秒)" className={`${INPUT_CLASS} w-[92px]`} />
              <input value={speed} onChange={(e) => setSpeed(e.target.value)} placeholder="变速(0.25-4)" className={`${INPUT_CLASS} w-[108px]`} />
              <input value={delayMs} onChange={(e) => setDelayMs(e.target.value)} placeholder="延迟(毫秒)" className={`${INPUT_CLASS} w-[104px]`} />
            </div>
          </OpenSettingRow>
        </>
      ) : subAction === "metadata" ? (
        <>
          <OpenSettingRow label="标签模式" hint="无损流拷贝，不重编音频">
            <SegmentedControl<"edit" | "strip">
              ariaLabel="标签模式"
              value={metaMode}
              options={[
                { value: "edit", label: "编辑 ID3 标签" },
                { value: "strip", label: "一键清除全部标签" },
              ]}
              onChange={setMetaMode}
            />
          </OpenSettingRow>
          {metaMode === "edit" && (
            <OpenSettingRow label="歌曲信息" hint="留空项保持原值不变" alignTop>
              <div className="grid max-w-[420px] grid-cols-2 gap-2">
                <input value={metaTitle} onChange={(e) => setMetaTitle(e.target.value)} placeholder="曲名 Title" className={`${INPUT_CLASS} font-sans`} />
                <input value={metaArtist} onChange={(e) => setMetaArtist(e.target.value)} placeholder="歌手 Artist" className={`${INPUT_CLASS} font-sans`} />
                <input value={metaAlbum} onChange={(e) => setMetaAlbum(e.target.value)} placeholder="专辑 Album" className={`${INPUT_CLASS} font-sans`} />
                <input value={metaYear} onChange={(e) => setMetaYear(e.target.value)} placeholder="年份，如 2026" className={INPUT_CLASS} />
                <input value={metaGenre} onChange={(e) => setMetaGenre(e.target.value)} placeholder="流派 Genre" className={`${INPUT_CLASS} font-sans`} />
                <input value={metaTrack} onChange={(e) => setMetaTrack(e.target.value)} placeholder="音轨号，如 1/12" className={INPUT_CLASS} />
                <input value={metaComment} onChange={(e) => setMetaComment(e.target.value)} placeholder="备注 Comment" className={`${INPUT_CLASS} col-span-2 font-sans`} />
              </div>
            </OpenSettingRow>
          )}
        </>
      ) : (
        <OpenSettingRow label="专辑封面" hint="支持 MP3 / M4A / FLAC">
          <div className="flex items-center gap-2">
            <span className="min-w-0 flex-1 truncate rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 py-1.5 font-mono text-[12px]">
              {coverImage ? displayLeafName(coverImage) : "未选择封面图片"}
            </span>
            <Button
              variant="outline"
              size="sm"
              onClick={async () => {
                const picked = await pickFiles({ title: "选择专辑封面", filters: IMAGE_DIALOG_FILTERS });
                if (picked[0]) setCoverImage(picked[0]);
              }}
            >
              <FolderOpen className="h-3.5 w-3.5" />
              选择…
            </Button>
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
          disabled={submitting || (subAction === "cover" && !coverImage)}
          onClick={() => void handleRun()}
        >
          {subAction === "filter"
            ? "应用音效"
            : subAction === "metadata"
              ? metaMode === "strip"
                ? "清除标签"
                : "保存标签"
              : "嵌入封面"}
        </Button>
      </div>
    </div>
  );
}

export function AudioFilterPanel(props: AudioPanelBaseProps) {
  return <AudioPostPanel {...props} mode="filter" />;
}

export function AudioCoverPanel(props: AudioPanelBaseProps) {
  return <AudioPostPanel {...props} mode="cover" />;
}

export function AudioMetadataPanel(props: AudioPanelBaseProps) {
  return <AudioPostPanel {...props} mode="metadata" />;
}
