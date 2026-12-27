import { FolderOpen, ImagePlus, Plus, Trash2, X } from "lucide-react";
import { useEffect, useState } from "react";
import { AudioClipStudio } from "@/components/media/AudioClipStudio";
import { MediaMetadataStudio } from "@/components/media/MediaMetadataStudio";
import { Button } from "@/components/ui/Button";
import { FieldRow, SurfaceCard } from "@/components/ui/Card";
import { NumberField } from "@/components/ui/NumberField";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { Select } from "@/components/ui/Select";
import { OpenSettingRow, OutputDirField } from "@/components/ui/SettingRow";
import { Slider } from "@/components/ui/Slider";
import { useApp } from "@/context/AppContext";
import {
  computeDirOutput,
  computeSuffixedOutput,
  pickFiles,
  readImagePreviewBytes,
  resolveParentDir,
} from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { displayLeafName } from "@/lib/format";
import {
  AUDIO_FORMAT_OPTIONS,
  AUDIO_OR_VIDEO_DIALOG_FILTERS,
  extractFileExtension,
  IMAGE_DIALOG_FILTERS,
  type AudioFormatExt,
  type MediaInfoReport,
} from "@/lib/mediaSpec";
import { isNull } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

interface AudioPanelBaseProps {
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
        <OpenSettingRow label="段间静音" hint="单位秒">
          <input value={gapSec} onChange={(e) => setGapSec(e.target.value)} placeholder="0" className={`${INPUT_CLASS} w-[104px]`} />
        </OpenSettingRow>
      ) : (
        <OpenSettingRow label="混音时长" hint="成品总时长">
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

      <OpenSettingRow label="输出格式">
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
        const parentDir = await resolveParentDir(outDir);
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
      {subAction === "clip" ? (
        <OpenSettingRow label="起止时间" hint="秒数或时分秒">
          <div className="flex items-center gap-2">
            <input value={startTime} onChange={(e) => setStartTime(e.target.value)} placeholder="起始" className={`${INPUT_CLASS} w-[124px]`} />
            <span className="text-[12px] text-[var(--muted-foreground)]">至</span>
            <input value={endTime} onChange={(e) => setEndTime(e.target.value)} placeholder="结束" className={`${INPUT_CLASS} w-[124px]`} />
          </div>
        </OpenSettingRow>
      ) : (
        <OpenSettingRow label="分段规则" hint="输出至子目录">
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
  return (
    <AudioClipStudio
      sourcePath={props.sourcePath}
      info={props.info}
      outDirOverride={props.outDirOverride}
      defaultParentDir={props.defaultParentDir}
      onChangeOutDir={props.onChangeOutDir}
      onPickOutDir={props.onPickOutDir}
    />
  );
}

export function AudioSplitPanel(props: AudioPanelBaseProps) {
  return <AudioSegmentPanel {...props} mode="split" />;
}

// 音频变速常用快捷倍率档位
const AUDIO_SPEED_PRESETS = [0.5, 0.75, 1.25, 1.5, 2] as const;

// 音频淡入/淡出无时长探测时的默认上限（秒）
const DEFAULT_MAX_AUDIO_FADE_SEC = 60;

// 音频淡入/淡出滑杆快捷拖动上限（秒）
const AUDIO_FADE_SLIDER_MAX_SEC = 15;

// 前置延迟滑杆快捷拖动上限（毫秒）
const AUDIO_DELAY_SLIDER_MAX_MS = 5000;

// 前置延迟后端允许上限（毫秒，与 rust-core audiocmd 一致）
const AUDIO_DELAY_MAX_MS = 600_000;

function clampAudioNumber(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

/** 音频音效滤镜（增益 / 一键增强 / 开头淡入 / 结尾淡出 / 音频变速 / 前置延迟） */
export function AudioFilterPanel({
  sourcePath,
  info,
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
}: AudioPanelBaseProps) {
  const { launchTask, pushToast } = useApp();
  const [volumeInput, setVolumeInput] = useState<number | null>(0);
  const [loudnorm, setLoudnorm] = useState(false);
  const [denoise, setDenoise] = useState(false);
  const [reverse, setReverse] = useState(false);
  const [echo, setEcho] = useState(false);
  const [fadeInInput, setFadeInInput] = useState<number | null>(0);
  const [fadeOutInput, setFadeOutInput] = useState<number | null>(0);
  const [speedInput, setSpeedInput] = useState<number | null>(1);
  const [delayInput, setDelayInput] = useState<number | null>(0);
  const [submitting, setSubmitting] = useState(false);

  const durationSeconds = defaultTo(info?.durationSeconds, 0);
  const maxFadeSec =
    durationSeconds > 0
      ? Math.max(0.5, Number((durationSeconds / 2).toFixed(1)))
      : DEFAULT_MAX_AUDIO_FADE_SEC;
  const fadeSliderMax = Math.min(AUDIO_FADE_SLIDER_MAX_SEC, maxFadeSec);

  const volumeDb = clampAudioNumber(Number((defaultTo(volumeInput, 0)).toFixed(1)), -40, 40);
  const fadeInSec = clampAudioNumber(Number((defaultTo(fadeInInput, 0)).toFixed(2)), 0, maxFadeSec);
  const fadeOutSec = clampAudioNumber(Number((defaultTo(fadeOutInput, 0)).toFixed(2)), 0, maxFadeSec);
  const speedFactor = clampAudioNumber(Number((defaultTo(speedInput, 1)).toFixed(2)), 0.25, 4);
  const hasSpeedChange = Math.abs(speedFactor - 1) >= 1e-4;
  const delayMs = clampAudioNumber(Math.round(defaultTo(delayInput, 0)), 0, AUDIO_DELAY_MAX_MS);

  const activeEffects: string[] = [];
  if (volumeDb !== 0) {
    activeEffects.push(`音量 ${volumeDb > 0 ? "+" : ""}${volumeDb} dB`);
  }
  if (loudnorm) activeEffects.push("响度归一化");
  if (denoise) activeEffects.push("人声降噪");
  if (reverse) activeEffects.push("倒放");
  if (echo) activeEffects.push("回声");
  if (fadeInSec > 0) activeEffects.push(`淡入 ${fadeInSec}s`);
  if (fadeOutSec > 0) activeEffects.push(`淡出 ${fadeOutSec}s`);
  if (hasSpeedChange) activeEffects.push(`${speedFactor}× 变速`);
  if (delayMs > 0) activeEffects.push(`延迟 ${delayMs}ms`);

  const handleResetAll = () => {
    setVolumeInput(0);
    setLoudnorm(false);
    setDenoise(false);
    setReverse(false);
    setEcho(false);
    setFadeInInput(0);
    setFadeOutInput(0);
    setSpeedInput(1);
    setDelayInput(0);
  };

  const handleRun = async () => {
    if (activeEffects.length === 0) {
      pushToast("warning", "请至少启用或调整一项音频音效");
      return;
    }
    setSubmitting(true);
    try {
      const ext = audioExtOrMp3(sourcePath);
      const outputPath = await computeSuffixedOutput(sourcePath, `-fx${ext}`, outDirOverride);
      if (!outputPath) {
        pushToast("error", "无法推导输出路径");
        return;
      }
      const args = ["audio", "filter", sourcePath, outputPath];
      if (volumeDb !== 0) args.push("--volume-db", String(volumeDb));
      if (loudnorm) args.push("--loudnorm");
      if (denoise) args.push("--denoise");
      if (reverse) args.push("--reverse");
      if (echo) args.push("--echo");
      if (fadeInSec > 0) args.push("--fade-in", String(fadeInSec));
      if (fadeOutSec > 0) args.push("--fade-out", String(fadeOutSec));
      if (hasSpeedChange) args.push("--speed", String(speedFactor));
      if (delayMs > 0) args.push("--delay-ms", String(delayMs));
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
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="mt-4">
      <SurfaceCard className="divide-y divide-[var(--border)]/80 overflow-hidden">
        <FieldRow label="音量增益">
          <div className="flex flex-wrap items-center gap-3">
            <Slider
              value={clampAudioNumber(volumeDb, -24, 24)}
              min={-24}
              max={24}
              step={1}
              ariaLabel="音量增益滑杆"
              onChange={(val) => setVolumeInput(val)}
              className="max-w-[240px] min-w-[140px] flex-1"
            />
            <div className="inline-flex items-center gap-1.5">
              <NumberField
                value={volumeInput}
                onValueChange={(val) =>
                  setVolumeInput(
                    isNull(val) ? null : clampAudioNumber(Number(val.toFixed(1)), -40, 40),
                  )
                }
                min={-40}
                max={40}
                step={1}
                smallStep={0.5}
                format={{ maximumFractionDigits: 1 }}
                placeholder="0"
                ariaLabel="音量增益分贝"
                className="w-[108px]"
              />
              <span className="text-[12px] text-[var(--muted-foreground)]">dB</span>
            </div>
            {volumeDb !== 0 && (
              <button
                type="button"
                onClick={() => setVolumeInput(0)}
                className="cursor-pointer text-[11.5px] text-[var(--muted-foreground)] hover:text-[var(--foreground)]"
              >
                复位
              </button>
            )}
          </div>
        </FieldRow>

        <FieldRow label="一键增强" hint="可多选叠加">
          <div className="flex flex-wrap gap-1.5">
            {[
              { label: "响度归一化 (EBU R128)", active: loudnorm, toggle: () => setLoudnorm((prev) => !prev) },
              { label: "人声降噪", active: denoise, toggle: () => setDenoise((prev) => !prev) },
              { label: "音频倒放", active: reverse, toggle: () => setReverse((prev) => !prev) },
              { label: "回声特效", active: echo, toggle: () => setEcho((prev) => !prev) },
            ].map((item) => (
              <button
                key={item.label}
                type="button"
                onClick={item.toggle}
                className={cn(
                  "h-7.5 cursor-pointer rounded-md border px-2.5 text-[12px] transition-colors",
                  item.active
                    ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] font-medium text-[var(--primary)]"
                    : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:text-[var(--foreground)]",
                )}
              >
                {item.label}
              </button>
            ))}
          </div>
        </FieldRow>

        <FieldRow label="开头淡入" hint="由静渐响">
          <div className="flex flex-wrap items-center gap-3">
            <Slider
              value={Math.min(fadeSliderMax, fadeInSec)}
              min={0}
              max={fadeSliderMax}
              step={0.5}
              ariaLabel="开头淡入时长滑杆"
              onChange={(val) => setFadeInInput(val)}
              className="max-w-[240px] min-w-[140px] flex-1"
            />
            <div className="inline-flex items-center gap-1.5">
              <NumberField
                value={fadeInInput}
                onValueChange={(val) =>
                  setFadeInInput(
                    isNull(val) ? null : clampAudioNumber(Number(val.toFixed(2)), 0, maxFadeSec),
                  )
                }
                min={0}
                max={maxFadeSec}
                step={0.5}
                smallStep={0.1}
                format={{ maximumFractionDigits: 2 }}
                placeholder="0"
                ariaLabel="开头淡入秒数"
                className="w-[108px]"
              />
              <span className="text-[12px] text-[var(--muted-foreground)]">秒</span>
            </div>
            {fadeInSec > 0 && (
              <button
                type="button"
                onClick={() => setFadeInInput(0)}
                className="cursor-pointer text-[11.5px] text-[var(--muted-foreground)] hover:text-[var(--foreground)]"
              >
                复位
              </button>
            )}
          </div>
        </FieldRow>

        <FieldRow label="结尾淡出" hint="渐弱至静">
          <div className="flex flex-wrap items-center gap-3">
            <Slider
              value={Math.min(fadeSliderMax, fadeOutSec)}
              min={0}
              max={fadeSliderMax}
              step={0.5}
              ariaLabel="结尾淡出时长滑杆"
              onChange={(val) => setFadeOutInput(val)}
              className="max-w-[240px] min-w-[140px] flex-1"
            />
            <div className="inline-flex items-center gap-1.5">
              <NumberField
                value={fadeOutInput}
                onValueChange={(val) =>
                  setFadeOutInput(
                    isNull(val) ? null : clampAudioNumber(Number(val.toFixed(2)), 0, maxFadeSec),
                  )
                }
                min={0}
                max={maxFadeSec}
                step={0.5}
                smallStep={0.1}
                format={{ maximumFractionDigits: 2 }}
                placeholder="0"
                ariaLabel="结尾淡出秒数"
                className="w-[108px]"
              />
              <span className="text-[12px] text-[var(--muted-foreground)]">秒</span>
            </div>
            {fadeOutSec > 0 && (
              <button
                type="button"
                onClick={() => setFadeOutInput(0)}
                className="cursor-pointer text-[11.5px] text-[var(--muted-foreground)] hover:text-[var(--foreground)]"
              >
                复位
              </button>
            )}
          </div>
        </FieldRow>

        <FieldRow label="音频变速" hint="0.25 – 4 倍不变调">
          <div className="flex flex-wrap items-center gap-2">
            <NumberField
              value={speedInput}
              onValueChange={(val) =>
                setSpeedInput(
                  isNull(val) ? null : clampAudioNumber(Number(val.toFixed(2)), 0.25, 4),
                )
              }
              min={0.25}
              max={4}
              step={0.05}
              smallStep={0.01}
              largeStep={0.25}
              format={{ maximumFractionDigits: 2 }}
              placeholder="1"
              ariaLabel="音频变速倍率"
              className="w-[112px]"
            />
            {AUDIO_SPEED_PRESETS.map((preset) => {
              const active = Math.abs(speedFactor - preset) < 1e-4;
              return (
                <button
                  key={preset}
                  type="button"
                  onClick={() => setSpeedInput(active ? 1 : preset)}
                  className={cn(
                    "h-7.5 cursor-pointer rounded-lg border px-2.5 font-mono text-[12px] transition-colors",
                    active
                      ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] font-medium text-[var(--primary)]"
                      : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:border-[var(--border-strong)] hover:text-[var(--foreground)]",
                  )}
                >
                  {preset}×
                </button>
              );
            })}
            {hasSpeedChange && (
              <button
                type="button"
                onClick={() => setSpeedInput(1)}
                className="ml-1 cursor-pointer text-[11.5px] text-[var(--muted-foreground)] hover:text-[var(--foreground)]"
              >
                复位
              </button>
            )}
          </div>
        </FieldRow>

        <FieldRow label="前置延迟" hint="开头插入静音">
          <div className="flex flex-wrap items-center gap-3">
            <Slider
              value={Math.min(AUDIO_DELAY_SLIDER_MAX_MS, delayMs)}
              min={0}
              max={AUDIO_DELAY_SLIDER_MAX_MS}
              step={100}
              ariaLabel="前置延迟滑杆"
              onChange={(val) => setDelayInput(val)}
              className="max-w-[240px] min-w-[140px] flex-1"
            />
            <div className="inline-flex items-center gap-1.5">
              <NumberField
                value={delayInput}
                onValueChange={(val) =>
                  setDelayInput(
                    isNull(val) ? null : clampAudioNumber(Math.round(val), 0, AUDIO_DELAY_MAX_MS),
                  )
                }
                min={0}
                max={AUDIO_DELAY_MAX_MS}
                step={100}
                smallStep={10}
                largeStep={1000}
                format={{ maximumFractionDigits: 0 }}
                placeholder="0"
                ariaLabel="前置延迟毫秒数"
                className="w-[116px]"
              />
              <span className="text-[12px] text-[var(--muted-foreground)]">毫秒</span>
            </div>
            {delayMs > 0 && (
              <button
                type="button"
                onClick={() => setDelayInput(0)}
                className="cursor-pointer text-[11.5px] text-[var(--muted-foreground)] hover:text-[var(--foreground)]"
              >
                复位
              </button>
            )}
          </div>
        </FieldRow>

        <FieldRow label="输出位置">
          <OutputDirField
            value={outDirOverride}
            onChange={onChangeOutDir}
            onPickDir={onPickOutDir}
            defaultDir={defaultParentDir}
          />
        </FieldRow>
      </SurfaceCard>

      <div className="mt-4 flex flex-wrap items-center gap-3">
        <Button
          variant="primary"
          size="lg"
          disabled={submitting || activeEffects.length === 0}
          onClick={() => void handleRun()}
        >
          应用音效
        </Button>
        {activeEffects.length > 0 ? (
          <>
            <Button variant="ghost" size="sm" onClick={handleResetAll}>
              全部重置
            </Button>
            <span className="text-[12px] text-[var(--muted-foreground)]">
              已启用 {activeEffects.length} 项：{activeEffects.join(" · ")}
            </span>
          </>
        ) : (
          <span className="text-[12px] text-[var(--muted-foreground)]">
            调整上方任意音效即可开始
          </span>
        )}
      </div>
    </div>
  );
}

function detectCoverImageMime(bytes: Uint8Array): string | null {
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

/** 音频专辑封面嵌入（与全局拖放联动：拖入音频替换源，拖入图片自动设为封面） */
export function AudioCoverPanel({
  sourcePath,
  extraPaths,
  onChangeExtraPaths,
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
}: AudioPanelBaseProps) {
  const { launchTask, pushToast } = useApp();
  const [previewUrl, setPreviewUrl] = useState<string | null>(null);
  const [naturalDims, setNaturalDims] = useState<{ width: number; height: number } | null>(null);
  const [submitting, setSubmitting] = useState(false);

  const coverPath = defaultTo(extraPaths[0], "");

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
        const mime = detectCoverImageMime(bytes);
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
      title: "选择专辑封面",
      multiple: false,
      directory: false,
      filters: IMAGE_DIALOG_FILTERS,
    });
    if (picked[0]) {
      onChangeExtraPaths([picked[0]]);
    }
  };

  const handleRun = async () => {
    if (!coverPath || submitting) return;
    setSubmitting(true);
    try {
      const ext = audioExtOrMp3(sourcePath);
      const outputPath = await computeSuffixedOutput(sourcePath, `-cover${ext}`, outDirOverride);
      if (!outputPath) {
        pushToast("error", "无法推导输出路径");
        return;
      }
      const folder = await resolveParentDir(outputPath);
      await launchTask({
        title: displayLeafName(sourcePath),
        verb: "嵌入封面",
        summarizeKind: "media-studio",
        args: ["audio", "cover", sourcePath, coverPath, "--output", outputPath],
        workingDir: folder,
        folder,
        product: outputPath,
      });
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="mt-4">
      <SurfaceCard className="overflow-hidden">
        {/* 专辑封面预览区（保持原图比例无裁切，与引擎行为一致） */}
        <div className="flex flex-col items-center justify-center bg-[color-mix(in_srgb,var(--bg)_65%,var(--surface))] px-4 py-5">
          {coverPath ? (
            <div className="flex flex-col items-center gap-2.5">
              <div className="flex h-[180px] w-[180px] items-center justify-center overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_6px_20px_rgba(15,23,42,0.1)]">
                {previewUrl ? (
                  <img
                    src={previewUrl}
                    alt="专辑封面预览"
                    onLoad={(event) => {
                      const img = event.currentTarget;
                      if (img.naturalWidth > 0 && img.naturalHeight > 0) {
                        setNaturalDims({ width: img.naturalWidth, height: img.naturalHeight });
                      }
                    }}
                    className="max-h-full max-w-full object-contain select-none"
                  />
                ) : (
                  <span className="px-3 text-center text-[12px] text-[var(--muted-foreground)]">
                    {displayLeafName(coverPath)}
                  </span>
                )}
              </div>
              <div className="text-[12px] text-[var(--muted-foreground)] tabular-nums">
                {naturalDims
                  ? `${displayLeafName(coverPath)} · ${naturalDims.width} × ${naturalDims.height}`
                  : displayLeafName(coverPath)}
              </div>
            </div>
          ) : (
            <button
              type="button"
              onClick={() => void handlePickCoverImage()}
              className="flex h-[180px] w-[180px] cursor-pointer flex-col items-center justify-center gap-2 rounded-xl border border-dashed border-[var(--border-strong)] bg-[var(--surface)]/75 px-4 text-center transition-colors hover:border-[var(--primary)] hover:bg-[var(--surface)]"
            >
              <ImagePlus className="size-5 text-[var(--primary)]" />
              <span className="text-[12.5px] font-medium text-[var(--foreground)]">
                选择或拖入封面图
              </span>
              <span className="text-[11px] text-[var(--muted-foreground)]">
                直接拖图片到窗口即可
              </span>
            </button>
          )}
        </div>

        <div className="divide-y divide-[var(--border)]/80 border-t border-[var(--border)]/80">
          <FieldRow label="专辑封面" hint="MP3/M4A/FLAC">
            <div className="flex flex-wrap items-center gap-2">
              <span className="min-w-0 flex-1 truncate rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 py-1.5 font-mono text-[12px] text-[var(--foreground)]">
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

      <div className="mt-4">
        <Button
          variant="primary"
          size="lg"
          disabled={submitting || !coverPath}
          onClick={() => void handleRun()}
        >
          嵌入封面
        </Button>
      </div>
    </div>
  );
}

export function AudioMetadataPanel(props: AudioPanelBaseProps) {
  return (
    <MediaMetadataStudio
      mediaKind="audio"
      sourcePath={props.sourcePath}
      info={props.info}
      outDirOverride={props.outDirOverride}
      defaultParentDir={props.defaultParentDir}
      onChangeOutDir={props.onChangeOutDir}
      onPickOutDir={props.onPickOutDir}
    />
  );
}
