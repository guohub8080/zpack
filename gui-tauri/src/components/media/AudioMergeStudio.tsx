import {
  AlertCircle,
  ArrowDown,
  ArrowUp,
  Combine,
  CopyPlus,
  Film,
  GripVertical,
  Loader2,
} from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { ArtIcon } from "@/components/ui/ArtIcon";
import { Button } from "@/components/ui/Button";
import { FieldRow, SurfaceCard } from "@/components/ui/Card";
import { FilePickActions } from "@/components/ui/FilePickActions";
import { NumberField } from "@/components/ui/NumberField";
import { PageContainer } from "@/components/ui/PageContainer";
import { Select, type SelectOption } from "@/components/ui/Select";
import { EmptyDropHero, OutputDirField } from "@/components/ui/SettingRow";
import { SortableDragHandle, SortableItem, SortableList } from "@/components/ui/Sortable";
import { useApp, type AudioMergeItem } from "@/context/AppContext";
import { computeSuffixedOutput, pickFiles, resolveParentDir } from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { displayLeafName, humanSize } from "@/lib/format";
import {
  AUDIO_FORMAT_OPTIONS,
  AUDIO_OR_VIDEO_DIALOG_FILTERS,
  formatAudioChannels,
  formatMediaBitrate,
  formatMediaDuration,
  type AudioFormatExt,
} from "@/lib/mediaSpec";
import { defaultTo } from "es-toolkit/compat";

/** 音频拼接支持的输出格式（排除仅支持 8kHz 单声道的窄带 AMR） */
const AUDIO_MERGE_FORMAT_OPTIONS: SelectOption<AudioFormatExt>[] = AUDIO_FORMAT_OPTIONS.filter(
  (item) => item.value !== ".amr",
).map((item) => ({
  value: item.value,
  label: item.label,
  hint: item.lossless ? "无损" : undefined,
}));

function formatSampleRateShort(sampleRateHz: number): string {
  if (!Number.isFinite(sampleRateHz) || sampleRateHz <= 0) {
    return "";
  }
  const khz = sampleRateHz / 1000;
  return `${Number.isInteger(khz) ? khz : Number(khz.toFixed(2))}kHz`;
}

function formatAudioCodecShort(rawCodec: string): string {
  const lower = rawCodec.trim().toLowerCase();
  if (!lower) return "";
  if (lower.startsWith("pcm_")) return "PCM";
  if (lower === "mp3" || lower === "mp3float") return "MP3";
  if (lower === "aac") return "AAC";
  if (lower === "flac") return "FLAC";
  if (lower === "opus") return "Opus";
  if (lower === "vorbis") return "Vorbis";
  if (lower === "alac") return "ALAC";
  if (lower === "ac3") return "AC3";
  if (lower === "eac3") return "E-AC3";
  if (lower === "dca" || lower === "dts") return "DTS";
  if (lower === "wmav2" || lower === "wmav1") return "WMA";
  if (lower === "wavpack") return "WavPack";
  return rawCodec.toUpperCase();
}

function formatGapNumber(sec: number): string {
  const rounded = Math.round(sec * 100) / 100;
  return Number.isInteger(rounded) ? String(rounded) : String(rounded);
}

/**
 * 多段音频首尾拼接工作台（与 `VideoMergeStudio` 同构）：
 * - 支持一次或分批拖入多段音频（或视频提取音轨），同一音频可反复添加多遍；
 * - 整行按住即可上下拖拽调序，也支持行内一键「复制一段」；
 * - 支持设置段间静音秒数与输出音频格式（对应 `zpack audio merge --output ... --gap ...`）。
 */
export function AudioMergeStudio() {
  const {
    audioMergeState,
    setAudioMergeState,
    addAudioMergePaths,
    duplicateAudioMergeItem,
    launchTask,
    pushToast,
  } = useApp();
  const { items, gapSec, targetExt, outDirOverride } = audioMergeState;
  const [defaultParentDir, setDefaultParentDir] = useState("");
  const [submitting, setSubmitting] = useState(false);

  const firstItemPath = defaultTo(items[0]?.path, "");
  useEffect(() => {
    let active = true;
    if (!firstItemPath) {
      setDefaultParentDir("");
      return;
    }
    void resolveParentDir(firstItemPath).then((dir) => {
      if (active) {
        setDefaultParentDir(dir);
      }
    });
    return () => {
      active = false;
    };
  }, [firstItemPath]);

  const handlePickFiles = async () => {
    const picked = await pickFiles({
      title: "选择要拼接的音频或视频（支持多选）",
      multiple: true,
      directory: false,
      filters: AUDIO_OR_VIDEO_DIALOG_FILTERS,
    });
    if (picked.length > 0) {
      await addAudioMergePaths(picked);
    }
  };

  const handlePickOutDir = async () => {
    const picked = await pickFiles({
      title: "选择输出位置",
      multiple: false,
      directory: true,
    });
    if (picked.length > 0) {
      setAudioMergeState((prev) => ({ ...prev, outDirOverride: picked[0] }));
    }
  };

  const handleMove = (fromIdx: number, toIdx: number) => {
    if (fromIdx === toIdx || fromIdx < 0 || toIdx < 0) {
      return;
    }
    setAudioMergeState((prev) => {
      if (fromIdx >= prev.items.length || toIdx >= prev.items.length) {
        return prev;
      }
      const next = [...prev.items];
      const [moved] = next.splice(fromIdx, 1);
      next.splice(toIdx, 0, moved);
      return { ...prev, items: next };
    });
  };

  const handleRemove = (targetId: string) => {
    setAudioMergeState((prev) => ({
      ...prev,
      items: prev.items.filter((item) => item.id !== targetId),
    }));
  };

  const handleClear = () => {
    setAudioMergeState((prev) => ({
      ...prev,
      items: [],
      gapSec: 0,
      formatTouched: false,
    }));
  };

  const anyInspecting = items.some((item) => item.inspecting);
  const invalidItems = items.filter((item) => !item.inspecting && Boolean(item.error));
  const validItems = items.filter((item) => !item.inspecting && !item.error && item.info?.audio);

  const safeGapSec = Number.isFinite(gapSec) && gapSec > 0 ? Math.min(60, Math.round(gapSec * 100) / 100) : 0;

  // 统计同一源文件路径在清单中的出现次数与各条目对应的第几遍
  const repeatMetaById = useMemo(() => {
    const totals = new Map<string, number>();
    for (const item of items) {
      totals.set(item.path, (defaultTo(totals.get(item.path), 0)) + 1);
    }
    const seen = new Map<string, number>();
    const meta = new Map<string, { occurrence: number; total: number }>();
    for (const item of items) {
      const nextCount = (defaultTo(seen.get(item.path), 0)) + 1;
      seen.set(item.path, nextCount);
      meta.set(item.id, {
        occurrence: nextCount,
        total: defaultTo(totals.get(item.path), 1),
      });
    }
    return meta;
  }, [items]);

  const totalBytes = useMemo(
    () => items.reduce((sum, item) => sum + (item.info?.sizeBytes || item.size || 0), 0),
    [items],
  );

  const clipsDurationSeconds = useMemo(
    () => validItems.reduce((sum, item) => sum + (item.info?.durationSeconds || 0), 0),
    [validItems],
  );

  const totalGapSeconds = validItems.length >= 2 ? (validItems.length - 1) * safeGapSec : 0;
  const totalDurationSeconds = clipsDurationSeconds + totalGapSeconds;

  const targetFormatLabel =
    defaultTo(AUDIO_MERGE_FORMAT_OPTIONS.find((opt) => opt.value === targetExt)?.label, targetExt.slice(1).toUpperCase());

  const blockerText = useMemo(() => {
    if (anyInspecting) {
      return "正在读取音频信息…";
    }
    if (invalidItems.length > 0) {
      return "请先移除无法识别或无音轨的文件";
    }
    if (items.length < 2) {
      return "至少需要 2 段音频";
    }
    return "";
  }, [anyInspecting, invalidItems.length, items.length]);

  const handleRunMerge = async () => {
    if (blockerText || items.length < 2) {
      return;
    }
    setSubmitting(true);
    try {
      const anchorPath = items[0].path;
      const outputPath = await computeSuffixedOutput(
        anchorPath,
        `-merged${targetExt}`,
        outDirOverride,
      );
      if (!outputPath) {
        pushToast("error", "无法推导输出路径");
        return;
      }
      const folder = await resolveParentDir(outputPath);
      const mergeInputs = items.map((item) => item.path);
      const args = [
        "audio",
        "merge",
        ...mergeInputs,
        "--output",
        outputPath,
        "--gap",
        formatGapNumber(safeGapSec),
      ];

      await launchTask({
        title: `拼接 ${items.length} 段音频`,
        verb: "音频拼接",
        summarizeKind: "media-studio",
        summaryHint:
          safeGapSec > 0
            ? `${items.length} 段 · ${targetFormatLabel} · 间隔 ${formatGapNumber(safeGapSec)}s`
            : `${items.length} 段 · ${targetFormatLabel}`,
        args,
        workingDir: folder,
        folder,
        product: outputPath,
      });
    } finally {
      setSubmitting(false);
    }
  };

  if (items.length === 0) {
    return (
      <EmptyDropHero
        title="拖入多段音频按顺序拼接"
        description="支持一次或分批拖入多段（同一音频可重复添加多遍）、拖拽调序，也可直接拖入视频提取音轨拼接"
        fileLabel="选择音频…"
        onPickFiles={handlePickFiles}
      />
    );
  }

  const renderAudioMetaBadges = (item: AudioMergeItem) => {
    if (item.inspecting) {
      return (
        <span className="inline-flex items-center gap-1 text-[11.5px] text-[var(--muted-foreground)]">
          <Loader2 className="h-3 w-3 animate-spin" />
          读取规格中…
        </span>
      );
    }
    if (item.error) {
      return (
        <span className="inline-flex items-center gap-1 rounded-md border border-[color-mix(in_srgb,var(--danger)_38%,var(--border))] bg-[var(--danger-hover)] px-1.5 py-0.5 text-[11px] font-medium text-[var(--danger)]">
          <AlertCircle className="h-3 w-3 shrink-0" />
          {item.error}
        </span>
      );
    }

    const audio = item.info?.audio;
    const codec = audio?.codec ? formatAudioCodecShort(audio.codec) : "";
    const sampleRateText = audio?.sampleRate ? formatSampleRateShort(audio.sampleRate) : "";
    const channelsText = audio && audio.channels > 0 ? formatAudioChannels(audio.channels) : "";
    const bitrateText = audio?.bitrate ? formatMediaBitrate(audio.bitrate) : "";
    const specParts = [codec, sampleRateText, channelsText, bitrateText].filter(Boolean);
    const durationText = formatMediaDuration(defaultTo(item.info?.durationSeconds, 0));

    return (
      <>
        {specParts.length > 0 && (
          <span className="rounded bg-[var(--surface-hover)] px-1.5 py-0.5 font-mono text-[11px] text-[var(--muted-foreground)] tabular-nums">
            {specParts.join(" · ")}
          </span>
        )}
        {durationText && (
          <span className="rounded bg-[var(--surface-hover)] px-1.5 py-0.5 font-mono text-[11px] text-[var(--muted-foreground)] tabular-nums">
            {durationText}
          </span>
        )}
        {item.info?.video && (
          <span className="inline-flex items-center gap-1 rounded border border-[color-mix(in_srgb,var(--primary)_28%,var(--border))] bg-[color-mix(in_srgb,var(--primary)_7%,var(--surface))] px-1.5 py-0.5 text-[11px] text-[var(--primary)]">
            <Film className="h-3 w-3" />
            提取视频音轨
          </span>
        )}
      </>
    );
  };

  return (
    <PageContainer size="lg" className="flex flex-col gap-5">
      {/* 顶部汇总与追加入口 */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex flex-wrap items-center gap-2 text-[13px] text-[var(--muted-foreground)]">
          <span>
            已准备{" "}
            <strong className="font-semibold text-[var(--foreground)] tabular-nums">
              {items.length}
            </strong>{" "}
            段音频
          </span>
          {totalDurationSeconds > 0 && (
            <>
              <span>·</span>
              <span className="inline-flex items-center rounded-full bg-[color-mix(in_srgb,var(--primary)_11%,transparent)] px-2 py-0.5 font-mono text-[12px] font-semibold text-[var(--primary)] tabular-nums">
                合计 {formatMediaDuration(totalDurationSeconds)}
                {totalGapSeconds > 0 ? `（含静音 ${formatGapNumber(totalGapSeconds)}s）` : ""}
              </span>
            </>
          )}
          <span>·</span>
          <span className="font-mono text-[12px] text-[var(--foreground)] tabular-nums">
            输出 {targetFormatLabel}
          </span>
          {totalBytes > 0 && (
            <>
              <span>·</span>
              <span className="font-mono font-medium text-[var(--foreground)] tabular-nums">
                {humanSize(totalBytes)}
              </span>
            </>
          )}
        </div>
        <FilePickActions size="sm" fileLabel="添加音频…" onPickFiles={handlePickFiles} />
      </div>

      {/* 可拖拽排序的音频片段清单 */}
      <SurfaceCard className="overflow-hidden">
        <SortableList
          items={items.map((item) => item.id)}
          disabled={items.length <= 1}
          onReorder={handleMove}
          renderOverlay={(activeId) => {
            const activeIdx = items.findIndex((item) => item.id === activeId);
            const activeItem = activeIdx >= 0 ? items[activeIdx] : null;
            if (!activeItem) {
              return null;
            }
            const bytes = activeItem.info?.sizeBytes || activeItem.size || 0;
            const repeatMeta = repeatMetaById.get(activeItem.id);
            return (
              <div className="flex items-center gap-3 px-3.5 py-2.5 select-none">
                <div className="flex shrink-0 items-center gap-1.5 text-[var(--primary)]">
                  <GripVertical className="h-3.5 w-3.5" />
                  <span className="flex h-5 w-5 items-center justify-center rounded-md bg-[var(--primary)] font-mono text-[11px] font-semibold text-white tabular-nums">
                    {activeIdx + 1}
                  </span>
                </div>
                <ArtIcon kind="file" className="h-[18px] w-[18px] shrink-0" />
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span className="text-[13px] font-medium text-[var(--foreground)]">
                      {displayLeafName(activeItem.path)}
                    </span>
                    {repeatMeta && repeatMeta.total > 1 && (
                      <span className="inline-flex items-center rounded-md bg-[var(--surface-hover)] px-1.5 py-0.5 font-mono text-[10.5px] font-medium text-[var(--foreground)] tabular-nums">
                        第 {repeatMeta.occurrence} 遍
                      </span>
                    )}
                    {renderAudioMetaBadges(activeItem)}
                  </div>
                  <div className="mt-0.5 truncate font-mono text-[11.5px] text-[var(--muted-foreground)]">
                    {activeItem.path}
                  </div>
                </div>
                <span className="font-mono text-[12px] text-[var(--muted-foreground)] tabular-nums">
                  {bytes > 0 ? humanSize(bytes) : "—"}
                </span>
              </div>
            );
          }}
        >
          <ul className="divide-y divide-[var(--border)]">
            {items.map((item, idx) => {
              const canDrag = items.length > 1;
              const bytes = item.info?.sizeBytes || item.size || 0;
              const repeatMeta = repeatMetaById.get(item.id);

              return (
                <SortableItem
                  key={item.id}
                  id={item.id}
                  as="li"
                  disabled={!canDrag}
                  className={cn(
                    "group flex items-center gap-3 bg-[var(--surface)] px-3.5 py-2.5 transition-colors duration-100 hover:bg-[var(--surface-hover)]/65",
                    item.error && "bg-[var(--danger-hover)]/35",
                  )}
                >
                  {/* 拖拽把手 + 播放顺位 */}
                  <div className="flex shrink-0 items-center gap-1.5 text-[var(--muted-foreground)]">
                    {canDrag ? (
                      <SortableDragHandle />
                    ) : (
                      <GripVertical className="h-3.5 w-3.5 opacity-30" aria-hidden="true" />
                    )}
                    <span className="flex h-5 w-5 items-center justify-center rounded-md bg-[var(--surface-hover)] font-mono text-[11px] font-semibold text-[var(--foreground)] tabular-nums">
                      {idx + 1}
                    </span>
                  </div>

                  <ArtIcon kind="file" className="h-[18px] w-[18px] shrink-0" />

                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="text-[13px] font-medium text-[var(--foreground)]">
                        {displayLeafName(item.path)}
                      </span>
                      {repeatMeta && repeatMeta.total > 1 && (
                        <span className="inline-flex items-center rounded-md bg-[var(--surface-hover)] px-1.5 py-0.5 font-mono text-[10.5px] font-medium text-[var(--foreground)] tabular-nums">
                          第 {repeatMeta.occurrence} 遍
                        </span>
                      )}
                      {renderAudioMetaBadges(item)}
                    </div>
                    <div className="mt-0.5 break-all font-mono text-[11.5px] text-[var(--muted-foreground)]">
                      {item.path}
                    </div>
                  </div>

                  {/* 行内快捷操作：复制一段 + 上下微调 */}
                  <div
                    data-no-drag="true"
                    className="flex shrink-0 items-center gap-1 opacity-0 transition-opacity duration-120 group-hover:opacity-100"
                  >
                    {!item.error && (
                      <button
                        type="button"
                        onClick={() => duplicateAudioMergeItem(item.id)}
                        title="在下方再追加一遍该音频"
                        className="inline-flex cursor-pointer items-center gap-1 rounded-md border border-[var(--border)] bg-[var(--surface)] px-2 py-0.5 text-[11px] font-medium text-[var(--muted-foreground)] shadow-[var(--shadow-xs)] transition-colors hover:border-[var(--primary)] hover:text-[var(--primary)]"
                      >
                        <CopyPlus className="h-3 w-3" />
                        复制一段
                      </button>
                    )}
                    {items.length > 1 && (
                      <>
                        <button
                          type="button"
                          disabled={idx === 0}
                          onClick={() => handleMove(idx, idx - 1)}
                          aria-label="上移一段"
                          title="上移"
                          className="cursor-pointer rounded-md p-1 text-[var(--muted-foreground)] hover:bg-[var(--surface)] hover:text-[var(--foreground)] disabled:cursor-not-allowed disabled:opacity-25"
                        >
                          <ArrowUp className="h-3.5 w-3.5" />
                        </button>
                        <button
                          type="button"
                          disabled={idx === items.length - 1}
                          onClick={() => handleMove(idx, idx + 1)}
                          aria-label="下移一段"
                          title="下移"
                          className="cursor-pointer rounded-md p-1 text-[var(--muted-foreground)] hover:bg-[var(--surface)] hover:text-[var(--foreground)] disabled:cursor-not-allowed disabled:opacity-25"
                        >
                          <ArrowDown className="h-3.5 w-3.5" />
                        </button>
                      </>
                    )}
                  </div>

                  {/* 文件体积 / 悬停移除 */}
                  <div
                    data-no-drag="true"
                    className="relative flex h-6 min-w-[68px] shrink-0 items-center justify-end"
                  >
                    <span className="font-mono text-[12px] text-[var(--muted-foreground)] tabular-nums transition-opacity duration-120 group-hover:opacity-0">
                      {bytes > 0 ? humanSize(bytes) : "—"}
                    </span>
                    <button
                      type="button"
                      onClick={() => handleRemove(item.id)}
                      aria-label={`移出 ${displayLeafName(item.path)}`}
                      title="移出清单"
                      className="absolute right-0 flex h-6 w-6 translate-x-1 cursor-pointer items-center justify-center rounded-md opacity-0 transition-all duration-120 group-hover:translate-x-0 group-hover:opacity-100 hover:scale-125 active:translate-y-[1px]"
                    >
                      <ArtIcon kind="remove-badge" className="h-[15px] w-[15px]" />
                    </button>
                  </div>
                </SortableItem>
              );
            })}
          </ul>
        </SortableList>
      </SurfaceCard>

      {items.length === 1 && !items[0].error && (
        <div className="rounded-xl border border-dashed border-[var(--border-strong)] bg-[var(--surface)]/60 px-4 py-2.5 text-[12.5px] text-[var(--muted-foreground)]">
          继续拖入音频，或悬停上方条目点击「复制一段」（同一音频可重复拼接多遍）；上下拖动列表项可调整先后顺序。
        </div>
      )}

      {/* 输出格式与段间静音参数区 */}
      <SurfaceCard className="divide-y divide-[var(--border)] overflow-hidden">
        <FieldRow label="输出格式">
          <Select<AudioFormatExt>
            ariaLabel="输出音频格式"
            value={targetExt}
            options={AUDIO_MERGE_FORMAT_OPTIONS}
            onChange={(nextExt) =>
              setAudioMergeState((prev) => ({
                ...prev,
                targetExt: nextExt,
                formatTouched: true,
              }))
            }
            minMenuWidth={184}
            className="w-[184px] max-w-full"
          />
        </FieldRow>

        <FieldRow
          label="段间静音"
          hint={
            safeGapSec > 0
              ? `每两段之间插入 ${formatGapNumber(safeGapSec)} 秒静音`
              : "0 秒为无缝衔接"
          }
        >
          <div className="flex items-center gap-2">
            <NumberField
              ariaLabel="段间静音秒数"
              value={safeGapSec}
              min={0}
              max={60}
              step={0.5}
              smallStep={0.1}
              largeStep={1}
              format={{ maximumFractionDigits: 2 }}
              onValueChange={(nextVal) =>
                setAudioMergeState((prev) => ({
                  ...prev,
                  gapSec: Math.max(0, Math.min(60, defaultTo(nextVal, 0))),
                }))
              }
              className="w-[116px]"
            />
            <span className="text-[12.5px] text-[var(--muted-foreground)]">秒</span>
          </div>
        </FieldRow>

        <FieldRow label="输出位置">
          <OutputDirField
            value={outDirOverride}
            onChange={(dir) =>
              setAudioMergeState((prev) => ({ ...prev, outDirOverride: dir }))
            }
            onPickDir={handlePickOutDir}
            defaultDir={defaultParentDir}
          />
        </FieldRow>
      </SurfaceCard>

      {/* 底部主行动行 */}
      <div className="flex items-center gap-2.5 pt-1">
        <Button variant="danger-outline" size="lg" onClick={handleClear}>
          清空列表
        </Button>
        <Button
          variant="primary"
          size="lg"
          disabled={Boolean(blockerText) || submitting}
          onClick={() => void handleRunMerge()}
        >
          <Combine className="h-4 w-4" />
          {blockerText || `开始拼接（${items.length} 段）`}
        </Button>
      </div>
    </PageContainer>
  );
}
