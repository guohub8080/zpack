import { ArrowDown, ArrowUp, GripVertical, Layers } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { ArtIcon } from "@/components/ui/ArtIcon";
import { Button } from "@/components/ui/Button";
import { SurfaceCard } from "@/components/ui/Card";
import { NumberField } from "@/components/ui/NumberField";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { Select } from "@/components/ui/Select";
import { OutputDirField } from "@/components/ui/SettingRow";
import { Slider } from "@/components/ui/Slider";
import { SortableDragHandle, SortableItem, SortableList } from "@/components/ui/Sortable";
import { useApp, type ImageStudioEntry } from "@/context/AppContext";
import { computeNamedOutput, resolveParentDir } from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { displayLeafName, humanSize } from "@/lib/format";
import { clampNumber } from "@/lib/timelineSpec";
import { isNull } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

// 单边最大像素（与 rust-core/src/image/geometry.rs MAX_SIDE_PIXELS 一致）
const MERGE_MAX_SIDE_PX = 65_535;

// 总像素上限（与 rust-core/src/image/geometry.rs 一致）
const MERGE_MAX_TOTAL_PIXELS = 500_000_000;

type MergeDirection = "vertical" | "horizontal";
type MergeReferenceMode = "first" | "max" | "min" | "custom";
type MergeExportSizeMode = "auto" | "width" | "height";
type MergeOutputExt = ".png" | ".jpg" | ".webp";

export interface ImageMergeStudioProps {
  entries: ImageStudioEntry[];
  outDirOverride: string;
  defaultParentDir: string;
  onChangeOutDir: (dir: string) => void;
  onPickOutDir: () => void;
  onRemove?: (path: string) => void;
  onMove?: (fromIdx: number, toIdx: number) => void;
}

function orientedDims(entry: ImageStudioEntry): { width: number; height: number } | null {
  const width = entry.displayWidth || entry.width || 0;
  const height = entry.displayHeight || entry.height || 0;
  if (width > 0 && height > 0) {
    return { width, height };
  }
  return null;
}

function scaleOnAxis(sourceMain: number, sourceCross: number, targetMain: number): number {
  if (sourceMain <= 0) return 0;
  return Math.max(1, Math.round((sourceCross * targetMain) / sourceMain));
}

/** 推算拼接后的真实输出像素（与 rust-core/src/image/mod.rs `merge_with_options` 同口径） */
function predictMergedDimensions(params: {
  entries: ImageStudioEntry[];
  referenceEntry: ImageStudioEntry | null;
  direction: MergeDirection;
  gapPx: number;
  exportSizeMode: MergeExportSizeMode;
  targetWidth: number | null;
  targetHeight: number | null;
}): { width: number; height: number; error: string } | null {
  const { entries, referenceEntry, direction, gapPx, exportSizeMode, targetWidth, targetHeight } =
    params;
  if (entries.length < 2 || !referenceEntry) {
    return null;
  }
  const dimsList = entries.map(orientedDims);
  if (dimsList.some((item) => isNull(item))) {
    return null;
  }
  const refDims = orientedDims(referenceEntry);
  if (!refDims) {
    return null;
  }
  const validDims = dimsList as { width: number; height: number }[];
  const horizontal = direction === "horizontal";
  const refAlign = horizontal ? refDims.height : refDims.width;
  const totalGap = gapPx * (validDims.length - 1);

  const crossTarget =
    exportSizeMode === "width" && !horizontal
      ? targetWidth
      : exportSizeMode === "height" && horizontal
        ? targetHeight
        : null;
  const longTarget =
    exportSizeMode === "height" && !horizontal
      ? targetHeight
      : exportSizeMode === "width" && horizontal
        ? targetWidth
        : null;

  let outW: number;
  let outH: number;

  if (!isNull(crossTarget) && crossTarget > 0) {
    const alignAxis = crossTarget;
    let cursor = 0;
    for (let idx = 0; idx < validDims.length; idx += 1) {
      const item = validDims[idx];
      if (idx > 0 && gapPx > 0) cursor += gapPx;
      cursor += horizontal
        ? scaleOnAxis(item.height, item.width, alignAxis)
        : scaleOnAxis(item.width, item.height, alignAxis);
    }
    outW = horizontal ? cursor : alignAxis;
    outH = horizontal ? alignAxis : cursor;
  } else if (!isNull(longTarget) && longTarget > 0) {
    const aspectSum = validDims.reduce((acc, item) => {
      const alignSide = horizontal ? item.height : item.width;
      const longSide = horizontal ? item.width : item.height;
      return acc + longSide / Math.max(1, alignSide);
    }, 0);
    let alignAxis: number;
    let activeGap: number;
    if (totalGap < longTarget && aspectSum > 0) {
      alignAxis = Math.max(1, Math.round((longTarget - totalGap) / aspectSum));
      activeGap = gapPx;
    } else {
      const naturalLong =
        validDims.reduce(
          (acc, item) =>
            acc +
            (horizontal
              ? scaleOnAxis(item.height, item.width, refAlign)
              : scaleOnAxis(item.width, item.height, refAlign)),
          0,
        ) + totalGap;
      const ratio = naturalLong > 0 ? longTarget / naturalLong : 1;
      alignAxis = Math.max(1, Math.round(refAlign * ratio));
      activeGap = Math.max(0, Math.round(gapPx * ratio));
    }
    let cursor = 0;
    for (let idx = 0; idx < validDims.length; idx += 1) {
      const item = validDims[idx];
      if (idx > 0 && activeGap > 0) cursor += activeGap;
      cursor += horizontal
        ? scaleOnAxis(item.height, item.width, alignAxis)
        : scaleOnAxis(item.width, item.height, alignAxis);
    }
    const finalCross =
      cursor !== longTarget && cursor > 0
        ? Math.max(1, Math.round((alignAxis * longTarget) / cursor))
        : alignAxis;
    outW = horizontal ? longTarget : finalCross;
    outH = horizontal ? finalCross : longTarget;
  } else {
    let cursor = 0;
    for (let idx = 0; idx < validDims.length; idx += 1) {
      const item = validDims[idx];
      if (idx > 0 && gapPx > 0) cursor += gapPx;
      cursor += horizontal
        ? scaleOnAxis(item.height, item.width, refAlign)
        : scaleOnAxis(item.width, item.height, refAlign);
    }
    outW = horizontal ? cursor : refAlign;
    outH = horizontal ? refAlign : cursor;
  }

  let error = "";
  if (outW > MERGE_MAX_SIDE_PX || outH > MERGE_MAX_SIDE_PX) {
    error = `预计尺寸 ${outW} × ${outH} px 超出单边 ${MERGE_MAX_SIDE_PX} px 上限，请降低导出尺寸`;
  } else if (outW * outH > MERGE_MAX_TOTAL_PIXELS) {
    error = `预计总像素超过 5 亿上限，请降低导出尺寸`;
  }
  return { width: outW, height: outH, error };
}

/**
 * 长图拼接工作台：
 * - 带单张像素尺寸与「当前基准 / 设为基准」的可拖拽排序清单；
 * - 支持按首张 / 最宽(最高) / 最窄(最矮) / 指定图确定对齐基准；
 * - 支持导出时额外锁定目标宽度或目标高度（另一边自动等比换算，并实时预估最终像素）。
 */
export function ImageMergeStudio({
  entries,
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
  onRemove,
  onMove,
}: ImageMergeStudioProps) {
  const { launchTask, pushToast } = useApp();

  const [direction, setDirection] = useState<MergeDirection>("vertical");
  const [referenceMode, setReferenceMode] = useState<MergeReferenceMode>("first");
  const [customRefPath, setCustomRefPath] = useState("");
  const [exportSizeMode, setExportSizeMode] = useState<MergeExportSizeMode>("auto");
  const [targetWidthInput, setTargetWidthInput] = useState<number | null>(1080);
  const [targetHeightInput, setTargetHeightInput] = useState<number | null>(1920);
  const [gapPx, setGapPx] = useState(0);
  const [outputExt, setOutputExt] = useState<MergeOutputExt>(".png");
  const [quality, setQuality] = useState(90);
  const [submitting, setSubmitting] = useState(false);

  // 若自定义基准图被移出清单，平滑回退到首张图
  useEffect(() => {
    if (
      referenceMode === "custom" &&
      customRefPath &&
      !entries.some((item) => item.path === customRefPath)
    ) {
      setCustomRefPath(defaultTo(entries[0]?.path, ""));
    }
  }, [entries, referenceMode, customRefPath]);

  const isHorizontal = direction === "horizontal";
  const axisLabel = isHorizontal ? "高" : "宽";

  // 依据对齐基准策略解析当前实际生效的基准图
  const resolvedReferenceEntry = useMemo<ImageStudioEntry | null>(() => {
    if (entries.length === 0) return null;
    if (referenceMode === "custom") {
      return defaultTo(entries.find((item) => item.path === customRefPath), entries[0]);
    }
    if (referenceMode === "first") {
      return entries[0];
    }
    let chosen = entries[0];
    let chosenMetric = -1;
    for (const item of entries) {
      const dims = orientedDims(item);
      if (!dims) continue;
      const metric = isHorizontal ? dims.height : dims.width;
      if (chosenMetric < 0) {
        chosen = item;
        chosenMetric = metric;
      } else if (referenceMode === "max" && metric > chosenMetric) {
        chosen = item;
        chosenMetric = metric;
      } else if (referenceMode === "min" && metric < chosenMetric) {
        chosen = item;
        chosenMetric = metric;
      }
    }
    return chosen;
  }, [entries, referenceMode, customRefPath, isHorizontal]);

  const resolvedRefDims = resolvedReferenceEntry ? orientedDims(resolvedReferenceEntry) : null;
  const resolvedRefAxisPx = resolvedRefDims
    ? isHorizontal
      ? resolvedRefDims.height
      : resolvedRefDims.width
    : null;

  // 若用户显式锁定了与对齐轴同向的导出尺寸（纵向定宽 / 横向定高），所有图片统一直缩至该值
  const crossAxisOverridden =
    (exportSizeMode === "width" && !isHorizontal) ||
    (exportSizeMode === "height" && isHorizontal);

  // 基准自然拼接尺寸（用于切到指定宽/高时自动填入合理的当前值）
  const naturalMergedDims = useMemo(
    () =>
      predictMergedDimensions({
        entries,
        referenceEntry: resolvedReferenceEntry,
        direction,
        gapPx,
        exportSizeMode: "auto",
        targetWidth: null,
        targetHeight: null,
      }),
    [entries, resolvedReferenceEntry, direction, gapPx],
  );

  const validTargetWidth =
    !isNull(targetWidthInput) && Number.isFinite(targetWidthInput) && targetWidthInput >= 1
      ? Math.round(clampNumber(targetWidthInput, 1, MERGE_MAX_SIDE_PX))
      : null;
  const validTargetHeight =
    !isNull(targetHeightInput) && Number.isFinite(targetHeightInput) && targetHeightInput >= 1
      ? Math.round(clampNumber(targetHeightInput, 1, MERGE_MAX_SIDE_PX))
      : null;

  const predictedDims = useMemo(
    () =>
      predictMergedDimensions({
        entries,
        referenceEntry: resolvedReferenceEntry,
        direction,
        gapPx,
        exportSizeMode,
        targetWidth: validTargetWidth,
        targetHeight: validTargetHeight,
      }),
    [
      entries,
      resolvedReferenceEntry,
      direction,
      gapPx,
      exportSizeMode,
      validTargetWidth,
      validTargetHeight,
    ],
  );

  const handleChangeExportSizeMode = (nextMode: MergeExportSizeMode) => {
    setExportSizeMode(nextMode);
    if (nextMode === "width" && naturalMergedDims) {
      setTargetWidthInput(clampNumber(naturalMergedDims.width, 16, MERGE_MAX_SIDE_PX));
    } else if (nextMode === "height" && naturalMergedDims) {
      setTargetHeightInput(clampNumber(naturalMergedDims.height, 16, MERGE_MAX_SIDE_PX));
    }
  };

  const handlePickCustomReference = (path: string) => {
    setReferenceMode("custom");
    setCustomRefPath(path);
  };

  const exportTargetMissing =
    (exportSizeMode === "width" && isNull(validTargetWidth)) ||
    (exportSizeMode === "height" && isNull(validTargetHeight));

  const canRun =
    !submitting &&
    entries.length >= 2 &&
    !exportTargetMissing &&
    !predictedDims?.error;

  const rotatedBatchCount = entries.filter((item) => item.orientation > 1).length;
  const canDragSort = Boolean(onMove) && entries.length > 1;

  const handleRun = async () => {
    if (!canRun) {
      return;
    }
    setSubmitting(true);
    try {
      const firstPath = entries[0].path;
      const outputPath = await computeNamedOutput(
        firstPath,
        `拼图长图${outputExt}`,
        outDirOverride,
      );
      if (!outputPath) {
        pushToast("error", "无法推导输出路径");
        return;
      }
      const folder = await resolveParentDir(outputPath);
      const args = [
        "image",
        "merge",
        ...entries.map((entry) => entry.path),
        outputPath,
        "--direction",
        direction,
        "--gap",
        String(gapPx),
      ];
      if (resolvedReferenceEntry) {
        args.push("--reference", resolvedReferenceEntry.path);
      }
      if (exportSizeMode === "width" && !isNull(validTargetWidth)) {
        args.push("--width", String(validTargetWidth));
      } else if (exportSizeMode === "height" && !isNull(validTargetHeight)) {
        args.push("--height", String(validTargetHeight));
      }
      if (outputExt !== ".png") {
        args.push("--quality", String(quality));
      }
      await launchTask({
        title: `拼接 ${entries.length} 张图片`,
        verb: "长图拼接",
        summarizeKind: "image-studio",
        args,
        workingDir: folder,
        folder,
        product: outputPath,
      });
    } finally {
      setSubmitting(false);
    }
  };

  const renderQueueRow = (entry: ImageStudioEntry, idx: number, showHandle: boolean) => {
    const dims = orientedDims(entry);
    const isActiveRef =
      !crossAxisOverridden &&
      entries.length >= 2 &&
      resolvedReferenceEntry?.path === entry.path;

    return (
      <>
        {showHandle && <SortableDragHandle />}

        <span className="w-4 shrink-0 text-center font-mono text-[11.5px] text-[var(--muted-foreground)] tabular-nums">
          {idx + 1}
        </span>

        <ArtIcon kind="file" className="h-[15px] w-[15px]" />

        <div className="min-w-0 flex-1" title={entry.path}>
          <div className="truncate font-mono text-[12px] text-[var(--foreground)]">
            {displayLeafName(entry.path)}
          </div>
          <div className="mt-0.5 flex flex-wrap items-center gap-x-2 text-[11px] text-[var(--muted-foreground)] tabular-nums">
            <span>
              {entry.inspecting
                ? "识别尺寸中…"
                : dims
                  ? `${dims.width} × ${dims.height} px`
                  : "未知尺寸"}
            </span>
            {!isNull(entry.size) && (
              <>
                <span>·</span>
                <span className="font-mono">{humanSize(entry.size)}</span>
              </>
            )}
          </div>
        </div>

        {entries.length >= 2 && !crossAxisOverridden && (
          <div data-no-drag="true" className="shrink-0">
            {isActiveRef ? (
              <span className="inline-flex h-6 items-center rounded-md border border-[var(--primary)]/35 bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] px-2 text-[11px] font-medium text-[var(--primary)]">
                {axisLabel}基准
              </span>
            ) : (
              <button
                type="button"
                onClick={() => handlePickCustomReference(entry.path)}
                className="h-6 cursor-pointer rounded-md border border-[var(--border)] bg-[var(--surface)] px-2 text-[11px] text-[var(--muted-foreground)] opacity-0 transition-all duration-120 group-hover:opacity-100 hover:border-[var(--primary)] hover:text-[var(--primary)]"
              >
                设为基准
              </button>
            )}
          </div>
        )}

        {onMove && entries.length > 1 && (
          <div
            data-no-drag="true"
            className="flex shrink-0 items-center gap-0.5 opacity-0 transition-opacity duration-120 group-hover:opacity-100"
          >
            <button
              type="button"
              disabled={idx === 0}
              onClick={() => onMove(idx, idx - 1)}
              aria-label="上移一项"
              title="上移"
              className="cursor-pointer rounded-md p-1 text-[var(--muted-foreground)] transition-colors hover:bg-[var(--surface)] hover:text-[var(--foreground)] disabled:cursor-not-allowed disabled:opacity-25"
            >
              <ArrowUp className="h-3.5 w-3.5" />
            </button>
            <button
              type="button"
              disabled={idx === entries.length - 1}
              onClick={() => onMove(idx, idx + 1)}
              aria-label="下移一项"
              title="下移"
              className="cursor-pointer rounded-md p-1 text-[var(--muted-foreground)] transition-colors hover:bg-[var(--surface)] hover:text-[var(--foreground)] disabled:cursor-not-allowed disabled:opacity-25"
            >
              <ArrowDown className="h-3.5 w-3.5" />
            </button>
          </div>
        )}

        {onRemove && (
          <button
            type="button"
            data-no-drag="true"
            onClick={() => onRemove(entry.path)}
            aria-label={`移出 ${displayLeafName(entry.path)}`}
            title="移出清单"
            className="flex h-6 w-6 shrink-0 cursor-pointer items-center justify-center rounded-md opacity-0 transition-all duration-120 group-hover:opacity-100 hover:scale-115 active:translate-y-[1px]"
          >
            <ArtIcon kind="remove-badge" className="h-[15px] w-[15px]" />
          </button>
        )}
      </>
    );
  };

  return (
    <div className="space-y-4">
      {/* 可排序图片清单（展示像素尺寸与当前对齐基准，悬停可一键设为基准） */}
      <div>
        <div className="overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_1px_2px_rgba(15,23,42,0.03)]">
          {canDragSort && onMove ? (
            <SortableList
              items={entries.map((entry) => entry.path)}
              onReorder={onMove}
              renderOverlay={(activePath) => {
                const activeEntry = entries.find((entry) => entry.path === activePath);
                if (!activeEntry) return null;
                const dims = orientedDims(activeEntry);
                return (
                  <div className="flex select-none items-center gap-2.5 px-3 py-2.5">
                    <GripVertical className="h-3.5 w-3.5 shrink-0 text-[var(--primary)]" />
                    <ArtIcon kind="file" className="h-[15px] w-[15px]" />
                    <div className="min-w-0 flex-1 truncate font-mono text-[12px] text-[var(--foreground)]">
                      {displayLeafName(activeEntry.path)}
                    </div>
                    {dims && (
                      <span className="shrink-0 font-mono text-[11px] text-[var(--muted-foreground)] tabular-nums">
                        {dims.width}×{dims.height}
                      </span>
                    )}
                  </div>
                );
              }}
            >
              <ul className="divide-y divide-[var(--border)]">
                {entries.map((entry, idx) => (
                  <SortableItem
                    key={entry.path}
                    id={entry.path}
                    as="li"
                    className="group flex items-center gap-2.5 bg-[var(--surface)] px-3 py-2 transition-colors duration-100 hover:bg-[var(--surface-hover)]/70"
                  >
                    {renderQueueRow(entry, idx, true)}
                  </SortableItem>
                ))}
              </ul>
            </SortableList>
          ) : (
            <ul className="divide-y divide-[var(--border)]">
              {entries.map((entry, idx) => (
                <li
                  key={entry.path}
                  className="group flex items-center gap-2.5 px-3 py-2 transition-colors duration-100 hover:bg-[var(--surface-hover)]/70"
                >
                  {renderQueueRow(entry, idx, false)}
                </li>
              ))}
            </ul>
          )}
        </div>
        {rotatedBatchCount > 0 && (
          <p className="mt-1.5 text-[11.5px] text-[var(--muted-foreground)]">
            含 {rotatedBatchCount} 张旋转图，拼接时自动正向展开
          </p>
        )}
      </div>

      {/* 拼接参数卡 */}
      <SurfaceCard className="divide-y divide-[var(--border)]/80 overflow-hidden">
        <div className="flex flex-col gap-2 px-4 py-3 sm:flex-row sm:items-center sm:gap-3">
          <div className="shrink-0 text-[13px] font-medium text-[var(--foreground)] sm:w-[76px]">
            拼接方向
          </div>
          <div className="min-w-0 flex-1">
            <SegmentedControl<MergeDirection>
              ariaLabel="拼接方向"
              value={direction}
              options={[
                { value: "vertical", label: "纵向长图" },
                { value: "horizontal", label: "横向拼接" },
              ]}
              onChange={setDirection}
            />
          </div>
        </div>

        <div
          className={cn(
            "flex flex-col gap-2 px-4 py-3 sm:flex-row sm:items-start sm:gap-3",
            crossAxisOverridden && "opacity-55",
          )}
        >
          <div className="shrink-0 text-[13px] font-medium text-[var(--foreground)] sm:w-[76px] sm:pt-1.5">
            {isHorizontal ? "高度基准" : "宽度基准"}
          </div>
          <div className="min-w-0 flex-1 space-y-2">
            <div className="flex flex-wrap items-center gap-2.5">
              <SegmentedControl<MergeReferenceMode>
                ariaLabel={isHorizontal ? "高度对齐基准" : "宽度对齐基准"}
                value={referenceMode}
                options={[
                  { value: "first", label: "首张图", disabled: crossAxisOverridden },
                  {
                    value: "max",
                    label: isHorizontal ? "最高图" : "最宽图",
                    disabled: crossAxisOverridden,
                  },
                  {
                    value: "min",
                    label: isHorizontal ? "最矮图" : "最窄图",
                    disabled: crossAxisOverridden,
                  },
                  { value: "custom", label: "指定图片", disabled: crossAxisOverridden },
                ]}
                onChange={(nextMode) => {
                  setReferenceMode(nextMode);
                  if (nextMode === "custom" && !customRefPath && entries[0]) {
                    setCustomRefPath(entries[0].path);
                  }
                }}
              />
              {crossAxisOverridden ? (
                <span className="text-[12px] text-[var(--muted-foreground)]">
                  已按导出{axisLabel}度统一
                </span>
              ) : (
                !isNull(resolvedRefAxisPx) && (
                  <span className="font-mono text-[12px] text-[var(--muted-foreground)] tabular-nums">
                    {axisLabel} {resolvedRefAxisPx} px
                  </span>
                )
              )}
            </div>

            {!crossAxisOverridden && referenceMode === "custom" && entries.length > 0 && (
              <Select<string>
                ariaLabel="选择对齐基准图片"
                value={defaultTo(resolvedReferenceEntry?.path, entries[0].path)}
                options={entries.map((item, idx) => {
                  const dims = orientedDims(item);
                  const dimSuffix = dims ? `（${dims.width}×${dims.height}）` : "";
                  return {
                    value: item.path,
                    label: `#${idx + 1} ${displayLeafName(item.path)}${dimSuffix}`,
                  };
                })}
                minMenuWidth={320}
                className="w-full max-w-[380px]"
                onChange={setCustomRefPath}
              />
            )}
          </div>
        </div>

        <div className="flex flex-col gap-2 px-4 py-3 sm:flex-row sm:items-start sm:gap-3">
          <div className="shrink-0 text-[13px] font-medium text-[var(--foreground)] sm:w-[76px] sm:pt-1.5">
            导出尺寸
          </div>
          <div className="min-w-0 flex-1 space-y-2">
            <div className="flex flex-wrap items-center gap-2.5">
              <SegmentedControl<MergeExportSizeMode>
                ariaLabel="导出尺寸策略"
                value={exportSizeMode}
                options={[
                  { value: "auto", label: "跟随基准" },
                  { value: "width", label: "指定宽度" },
                  { value: "height", label: "指定高度" },
                ]}
                onChange={handleChangeExportSizeMode}
              />

              {exportSizeMode === "width" && (
                <div className="inline-flex items-center gap-1.5">
                  <NumberField
                    value={targetWidthInput}
                    onValueChange={(val) =>
                      setTargetWidthInput(
                        isNull(val) ? null : clampNumber(Math.round(val), 1, MERGE_MAX_SIDE_PX),
                      )
                    }
                    min={1}
                    max={MERGE_MAX_SIDE_PX}
                    step={10}
                    smallStep={1}
                    largeStep={100}
                    placeholder="宽度"
                    ariaLabel="导出目标宽度像素"
                    className="w-[116px]"
                  />
                  <span className="text-[12px] text-[var(--muted-foreground)]">px</span>
                </div>
              )}

              {exportSizeMode === "height" && (
                <div className="inline-flex items-center gap-1.5">
                  <NumberField
                    value={targetHeightInput}
                    onValueChange={(val) =>
                      setTargetHeightInput(
                        isNull(val) ? null : clampNumber(Math.round(val), 1, MERGE_MAX_SIDE_PX),
                      )
                    }
                    min={1}
                    max={MERGE_MAX_SIDE_PX}
                    step={10}
                    smallStep={1}
                    largeStep={100}
                    placeholder="高度"
                    ariaLabel="导出目标高度像素"
                    className="w-[116px]"
                  />
                  <span className="text-[12px] text-[var(--muted-foreground)]">px</span>
                </div>
              )}
            </div>

            {predictedDims?.error && (
              <p className="text-[12px] text-[var(--danger)]">{predictedDims.error}</p>
            )}
          </div>
        </div>

        <div className="flex flex-col gap-2 px-4 py-3 sm:flex-row sm:items-center sm:gap-3">
          <div className="shrink-0 text-[13px] font-medium text-[var(--foreground)] sm:w-[76px]">
            图片间距
          </div>
          <div className="flex min-w-0 flex-1 items-center gap-3">
            <Slider
              value={Math.min(100, gapPx)}
              min={0}
              max={100}
              step={1}
              ariaLabel="图片间距滑杆"
              onChange={setGapPx}
              className="min-w-[140px] flex-1"
            />
            <div className="inline-flex shrink-0 items-center gap-1.5">
              <NumberField
                value={gapPx}
                onValueChange={(val) => {
                  if (!isNull(val) && Number.isFinite(val)) {
                    setGapPx(clampNumber(Math.round(val), 0, 2000));
                  }
                }}
                min={0}
                max={2000}
                step={1}
                ariaLabel="图片间距像素"
                className="w-[100px]"
              />
              <span className="w-5 text-[12px] text-[var(--muted-foreground)]">px</span>
            </div>
          </div>
        </div>

        <div className="flex flex-col gap-2 px-4 py-3 sm:flex-row sm:items-center sm:gap-3">
          <div className="shrink-0 text-[13px] font-medium text-[var(--foreground)] sm:w-[76px]">
            输出格式
          </div>
          <div className="min-w-0 flex-1">
            <SegmentedControl<MergeOutputExt>
              ariaLabel="长图输出格式"
              value={outputExt}
              options={[
                { value: ".png", label: "PNG（无损）" },
                { value: ".jpg", label: "JPG" },
                { value: ".webp", label: "WebP" },
              ]}
              onChange={setOutputExt}
            />
          </div>
        </div>

        {outputExt !== ".png" && (
          <div className="flex flex-col gap-2 px-4 py-3 sm:flex-row sm:items-center sm:gap-3">
            <div className="shrink-0 text-[13px] font-medium text-[var(--foreground)] sm:w-[76px]">
              导出画质
            </div>
            <div className="flex min-w-0 flex-1 items-center gap-3">
              <Slider
                value={quality}
                min={1}
                max={100}
                step={1}
                ariaLabel="长图导出画质"
                onChange={setQuality}
                className="min-w-[140px] flex-1"
              />
              <div className="inline-flex shrink-0 items-center gap-1.5">
                <NumberField
                  value={quality}
                  onValueChange={(val) => {
                    if (!isNull(val) && Number.isFinite(val)) {
                      setQuality(clampNumber(Math.round(val), 1, 100));
                    }
                  }}
                  min={1}
                  max={100}
                  step={1}
                  ariaLabel="长图导出画质数值"
                  className="w-[100px]"
                />
                <span className="w-5 text-[12px] text-[var(--muted-foreground)]" />
              </div>
            </div>
          </div>
        )}

        <div className="flex flex-col gap-2 px-4 py-3 sm:flex-row sm:items-start sm:gap-3">
          <div className="shrink-0 text-[13px] font-medium text-[var(--foreground)] sm:w-[76px] sm:pt-1.5">
            输出位置
          </div>
          <div className="min-w-0 flex-1">
            <OutputDirField
              value={outDirOverride}
              onChange={onChangeOutDir}
              onPickDir={onPickOutDir}
              defaultDir={defaultParentDir}
            />
          </div>
        </div>
      </SurfaceCard>

      <div className="flex flex-wrap items-center gap-3">
        <Button
          variant="primary"
          size="lg"
          disabled={!canRun}
          onClick={() => void handleRun()}
        >
          <Layers className="size-4" />
          {entries.length < 2
            ? "至少需要 2 张图片"
            : exportTargetMissing
              ? `请填写导出${exportSizeMode === "width" ? "宽度" : "高度"}`
              : `拼接 ${entries.length} 张长图`}
        </Button>

        {predictedDims && !predictedDims.error && (
          <span className="font-mono text-[12px] text-[var(--muted-foreground)] tabular-nums">
            预计导出 {predictedDims.width} × {predictedDims.height} px
          </span>
        )}
      </div>
    </div>
  );
}
