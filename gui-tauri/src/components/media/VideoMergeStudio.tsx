import {
  AlertCircle,
  ArrowDown,
  ArrowUp,
  Combine,
  CopyPlus,
  GripVertical,
  Loader2,
  VolumeX,
} from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { ArtIcon } from "@/components/ui/ArtIcon";
import { Button } from "@/components/ui/Button";
import { FieldRow, SurfaceCard } from "@/components/ui/Card";
import { FilePickActions } from "@/components/ui/FilePickActions";
import { PageContainer } from "@/components/ui/PageContainer";
import { Select, type SelectOption } from "@/components/ui/Select";
import { EmptyDropHero, OutputDirField } from "@/components/ui/SettingRow";
import { SortableDragHandle, SortableItem, SortableList } from "@/components/ui/Sortable";
import { useApp, type VideoMergeItem } from "@/context/AppContext";
import {
  computeSuffixedOutput,
  createTransientBakeTarget,
  pickFiles,
  resolveParentDir,
} from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { displayLeafName, humanSize } from "@/lib/format";
import {
  describeBakeableKind,
  extractFileExtension,
  formatMediaDuration,
  VIDEO_BAKE_MODE_OPTIONS,
  VIDEO_DIALOG_FILTERS,
  type MediaInfoReport,
  type VideoBakeOptionMode,
} from "@/lib/mediaSpec";
import { defaultTo } from "es-toolkit/compat";

/** 偶数对齐：与后端 `extras::to_even` 保持一致 */
function toEvenPx(side: number): number {
  const rounded = Math.round(side);
  return rounded + (rounded % 2);
}

/** 解析单个视频按观看方向生效的显示宽高（像素） */
function resolveClipDisplayDims(
  info: MediaInfoReport | null,
): { width: number; height: number } | null {
  if (!info) {
    return null;
  }
  if (info.displayWidth > 0 && info.displayHeight > 0) {
    return {
      width: toEvenPx(info.displayWidth),
      height: toEvenPx(info.displayHeight),
    };
  }
  const stream = info.video;
  if (!stream || stream.width <= 0 || stream.height <= 0) {
    return null;
  }
  const rotatedQuarter = Math.abs(Math.round(info.rotation)) % 180 === 90;
  const rawW = rotatedQuarter ? stream.height : stream.width;
  const rawH = rotatedQuarter ? stream.width : stream.height;
  return {
    width: toEvenPx(rawW),
    height: toEvenPx(rawH),
  };
}

function formatFpsText(fps: number): string {
  if (!Number.isFinite(fps) || fps <= 0) {
    return "";
  }
  const rounded = Math.round(fps * 100) / 100;
  return Number.isInteger(rounded) ? `${rounded}fps` : `${rounded.toFixed(2)}fps`;
}

/**
 * 多视频首尾拼接工作台：
 * - 支持一次或分批拖入多段视频，整行按住即可上下拖拽调序；
 * - 自动体检每段分辨率、帧率、音轨与时长，尺寸不一时可自由指定任意一段作为画幅/帧率基准（对应 `zpack media merge --reference`），其余片段等比缩入基准画幅并居中补黑边。
 */
export function VideoMergeStudio() {
  const {
    videoMergeState,
    setVideoMergeState,
    addVideoMergePaths,
    duplicateVideoMergeItem,
    launchTask,
    launchTaskPipeline,
    pushToast,
  } = useApp();
  const { items, referenceId, bakeMetadata, outDirOverride } = videoMergeState;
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

  // 若用户曾手动固定某段为基准，而该段随后被移出列表，则自动回退至「跟随第 1 段」
  useEffect(() => {
    if (referenceId !== "first" && !items.some((item) => item.id === referenceId)) {
      setVideoMergeState((prev) => ({ ...prev, referenceId: "first" }));
    }
  }, [items, referenceId, setVideoMergeState]);

  const handlePickFiles = async () => {
    const picked = await pickFiles({
      title: "选择要拼接的视频（支持多选）",
      multiple: true,
      directory: false,
      filters: VIDEO_DIALOG_FILTERS,
    });
    if (picked.length > 0) {
      await addVideoMergePaths(picked);
    }
  };

  const handlePickOutDir = async () => {
    const picked = await pickFiles({
      title: "选择输出位置",
      multiple: false,
      directory: true,
    });
    if (picked.length > 0) {
      setVideoMergeState((prev) => ({ ...prev, outDirOverride: picked[0] }));
    }
  };

  const handleMove = (fromIdx: number, toIdx: number) => {
    if (fromIdx === toIdx || fromIdx < 0 || toIdx < 0) {
      return;
    }
    setVideoMergeState((prev) => {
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
    setVideoMergeState((prev) => ({
      ...prev,
      items: prev.items.filter((item) => item.id !== targetId),
      referenceId: prev.referenceId === targetId ? "first" : prev.referenceId,
    }));
  };

  const handleClear = () => {
    setVideoMergeState((prev) => ({
      ...prev,
      items: [],
      referenceId: "first",
      bakeMetadata: false,
    }));
  };

  const anyInspecting = items.some((item) => item.inspecting);
  const invalidItems = items.filter((item) => !item.inspecting && Boolean(item.error));
  const validItems = items.filter((item) => !item.inspecting && !item.error && item.info?.video);

  const effectiveReferenceItem: VideoMergeItem | null = useMemo(() => {
    if (items.length === 0) {
      return null;
    }
    if (referenceId !== "first") {
      const pinned = items.find((item) => item.id === referenceId && !item.error);
      if (pinned) {
        return pinned;
      }
    }
    return defaultTo(items.find((item) => !item.error), items[0]);
  }, [items, referenceId]);

  const refDims = resolveClipDisplayDims(defaultTo(effectiveReferenceItem?.info, null));
  const refFps = formatFpsText(defaultTo(effectiveReferenceItem?.info?.video?.fps, 0));

  const distinctResolutions = useMemo(() => {
    const seen = new Set<string>();
    for (const item of validItems) {
      const dims = resolveClipDisplayDims(item.info);
      if (dims) {
        seen.add(`${dims.width}×${dims.height}`);
      }
    }
    return [...seen];
  }, [validItems]);

  const bakeableKinds = useMemo(() => {
    const kinds = new Set<string>();
    for (const item of validItems) {
      for (const kind of defaultTo(item.info?.bakeable, [])) {
        kinds.add(kind);
      }
    }
    return [...kinds];
  }, [validItems]);

  const totalBytes = useMemo(
    () =>
      items.reduce(
        (sum, item) => sum + (item.info?.sizeBytes || item.size || 0),
        0,
      ),
    [items],
  );

  const totalDurationSeconds = useMemo(
    () =>
      validItems.reduce(
        (sum, item) => sum + (item.info?.durationSeconds || 0),
        0,
      ),
    [validItems],
  );

  // 统计同一源文件路径在清单中的出现次数与各条目对应的第几遍（重复添加时清晰标识）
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

  const referenceOptions = useMemo<SelectOption<string>[]>(() => {
    const opts: SelectOption<string>[] = [
      {
        value: "first",
        label: "跟随第 1 段",
      },
    ];

    items.forEach((item, idx) => {
      if (item.error) {
        return;
      }
      const dims = resolveClipDisplayDims(item.info);
      opts.push({
        value: item.id,
        label: `第 ${idx + 1} 段 · ${displayLeafName(item.path)}${dims ? ` (${dims.width}×${dims.height})` : ""}`,
      });
    });

    return opts;
  }, [items]);

  const blockerText = useMemo(() => {
    if (anyInspecting) {
      return "正在读取视频信息…";
    }
    if (invalidItems.length > 0) {
      return "请先移除无法识别的文件";
    }
    if (items.length < 2) {
      return "至少需要 2 段视频";
    }
    return "";
  }, [anyInspecting, invalidItems.length, items.length]);

  const handleRunMerge = async () => {
    if (blockerText || !effectiveReferenceItem || items.length < 2) {
      return;
    }
    setSubmitting(true);
    try {
      const anchorPath = items[0].path;
      const ext = extractFileExtension(effectiveReferenceItem.path) || extractFileExtension(anchorPath) || ".mp4";
      const outputPath = await computeSuffixedOutput(anchorPath, `-merged${ext}`, outDirOverride);
      if (!outputPath) {
        pushToast("error", "无法推导输出路径");
        return;
      }
      const folder = await resolveParentDir(outputPath);

      const needPreBake =
        bakeMetadata &&
        items.some((item) => (defaultTo(item.info?.bakeable.length, 0)) > 0);

      if (needPreBake) {
        const preBakeSteps: string[][] = [];
        const cleanupFiles: string[] = [];
        const stagedBySourcePath = new Map<string, string>();
        const mappedPaths = new Map<string, string>();

        for (const item of items) {
          if ((defaultTo(item.info?.bakeable.length, 0)) > 0) {
            let staged = stagedBySourcePath.get(item.path);
            if (!staged) {
              staged = await createTransientBakeTarget(item.path, outputPath);
              preBakeSteps.push(["media", "bake", item.path, staged]);
              cleanupFiles.push(staged);
              stagedBySourcePath.set(item.path, staged);
            }
            mappedPaths.set(item.id, staged);
          } else {
            mappedPaths.set(item.id, item.path);
          }
        }

        const mergeInputs = items.map((item) => defaultTo(mappedPaths.get(item.id), item.path));
        const refInput =
          defaultTo(mappedPaths.get(effectiveReferenceItem.id), effectiveReferenceItem.path);
        const mergeStep = [
          "media",
          "merge",
          ...mergeInputs,
          "--reference",
          refInput,
          "--output",
          outputPath,
        ];

        await launchTaskPipeline({
          title: `拼接 ${items.length} 段视频`,
          verb: "视频拼接（已烘焙）",
          summarizeKind: "media-studio",
          summaryHint: refDims ? `${items.length} 段 · ${refDims.width}×${refDims.height}` : `${items.length} 段`,
          steps: [...preBakeSteps, mergeStep],
          workingDir: folder,
          folder,
          product: outputPath,
          partialOutput: outputPath,
          cleanupFiles,
        });
      } else {
        const mergeInputs = items.map((item) => item.path);
        await launchTask({
          title: `拼接 ${items.length} 段视频`,
          verb: "视频拼接",
          summarizeKind: "media-studio",
          summaryHint: refDims ? `${items.length} 段 · ${refDims.width}×${refDims.height}` : `${items.length} 段`,
          args: [
            "media",
            "merge",
            ...mergeInputs,
            "--reference",
            effectiveReferenceItem.path,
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

  if (items.length === 0) {
    return (
      <EmptyDropHero
        title="拖入多段视频按顺序拼接"
        description="支持一次或分批拖入多段（同一视频可重复添加多遍）、拖拽调序，尺寸不同时可指定基准视频"
        fileLabel="选择视频…"
        onPickFiles={handlePickFiles}
      />
    );
  }

  const renderClipMetaBadges = (item: VideoMergeItem, isRef: boolean) => {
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

    const dims = resolveClipDisplayDims(item.info);
    const fpsText = formatFpsText(defaultTo(item.info?.video?.fps, 0));
    const codec = item.info?.video?.codec ? item.info.video.codec.toUpperCase() : "";
    const durationText = formatMediaDuration(defaultTo(item.info?.durationSeconds, 0));
    const differsFromRef =
      Boolean(dims && refDims) &&
      (dims!.width !== refDims!.width || dims!.height !== refDims!.height);

    return (
      <>
        {dims && (
          <span
            className={cn(
              "rounded px-1.5 py-0.5 font-mono text-[11px] tabular-nums",
              isRef
                ? "bg-[color-mix(in_srgb,var(--primary)_12%,transparent)] font-medium text-[var(--primary)]"
                : "bg-[var(--surface-hover)] text-[var(--muted-foreground)]",
            )}
          >
            {dims.width}×{dims.height}
            {fpsText ? ` · ${fpsText}` : ""}
            {codec ? ` · ${codec}` : ""}
          </span>
        )}
        {durationText && (
          <span className="rounded bg-[var(--surface-hover)] px-1.5 py-0.5 font-mono text-[11px] text-[var(--muted-foreground)] tabular-nums">
            {durationText}
          </span>
        )}
        {item.info && !item.info.audio && (
          <span className="inline-flex items-center gap-1 rounded bg-[var(--surface-hover)] px-1.5 py-0.5 text-[11px] text-[var(--muted-foreground)]">
            <VolumeX className="h-3 w-3" />
            无音轨
          </span>
        )}
        {differsFromRef && refDims && (
          <span className="rounded border border-[color-mix(in_srgb,var(--primary)_28%,var(--border))] bg-[color-mix(in_srgb,var(--primary)_7%,var(--surface))] px-1.5 py-0.5 text-[11px] text-[var(--primary)]">
            等比补边 → {refDims.width}×{refDims.height}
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
            段视频
          </span>
          {totalDurationSeconds > 0 && (
            <>
              <span>·</span>
              <span className="inline-flex items-center rounded-full bg-[color-mix(in_srgb,var(--primary)_11%,transparent)] px-2 py-0.5 font-mono text-[12px] font-semibold text-[var(--primary)] tabular-nums">
                合计 {formatMediaDuration(totalDurationSeconds)}
              </span>
            </>
          )}
          {refDims && (
            <>
              <span>·</span>
              <span className="font-mono text-[12px] text-[var(--foreground)] tabular-nums">
                输出 {refDims.width}×{refDims.height}
                {refFps ? ` · ${refFps}` : ""}
              </span>
            </>
          )}
          {totalBytes > 0 && (
            <>
              <span>·</span>
              <span className="font-mono font-medium text-[var(--foreground)] tabular-nums">
                {humanSize(totalBytes)}
              </span>
            </>
          )}
        </div>
        <FilePickActions size="sm" fileLabel="添加视频…" onPickFiles={handlePickFiles} />
      </div>

      {/* 可拖拽排序的视频片段清单 */}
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
            const isRef = effectiveReferenceItem?.id === activeItem.id;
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
                    {isRef && (
                      <span className="rounded-md bg-[var(--primary)] px-1.5 py-0.5 text-[10.5px] font-medium text-white">
                        基准画幅
                      </span>
                    )}
                    {renderClipMetaBadges(activeItem, isRef)}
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
              const isRef = effectiveReferenceItem?.id === item.id;
              const isPinnedRef = referenceId === item.id;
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
                    <span
                      className={cn(
                        "flex h-5 w-5 items-center justify-center rounded-md font-mono text-[11px] font-semibold tabular-nums",
                        isRef
                          ? "bg-[color-mix(in_srgb,var(--primary)_14%,transparent)] text-[var(--primary)]"
                          : "bg-[var(--surface-hover)] text-[var(--foreground)]",
                      )}
                    >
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
                      {isRef && !item.error && (
                        <span className="inline-flex items-center rounded-md border border-[color-mix(in_srgb,var(--primary)_32%,transparent)] bg-[color-mix(in_srgb,var(--primary)_11%,transparent)] px-1.5 py-0.5 text-[10.5px] font-semibold text-[var(--primary)]">
                          {isPinnedRef ? "基准画幅（已固定）" : "基准画幅"}
                        </span>
                      )}
                      {renderClipMetaBadges(item, isRef)}
                    </div>
                    <div className="mt-0.5 break-all font-mono text-[11.5px] text-[var(--muted-foreground)]">
                      {item.path}
                    </div>
                  </div>

                  {/* 行内快捷操作：复制一段 / 设为基准 / 上下微调 */}
                  <div
                    data-no-drag="true"
                    className="flex shrink-0 items-center gap-1 opacity-0 transition-opacity duration-120 group-hover:opacity-100"
                  >
                    {items.length > 1 && !isRef && !item.error && !item.inspecting && (
                      <button
                        type="button"
                        onClick={() =>
                          setVideoMergeState((prev) => ({
                            ...prev,
                            referenceId: item.id,
                          }))
                        }
                        className="cursor-pointer rounded-md border border-[var(--border)] bg-[var(--surface)] px-2 py-0.5 text-[11px] font-medium text-[var(--muted-foreground)] shadow-[var(--shadow-xs)] transition-colors hover:border-[var(--primary)] hover:text-[var(--primary)]"
                      >
                        设为基准
                      </button>
                    )}
                    {!item.error && (
                      <button
                        type="button"
                        onClick={() => duplicateVideoMergeItem(item.id)}
                        title="在下方再追加一遍该视频"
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
          继续拖入视频，或悬停上方条目点击「复制一段」（同一视频可重复拼接多遍）；上下拖动列表项可调整先后顺序。
        </div>
      )}

      {/* 基准画幅与输出参数 */}
      <SurfaceCard className="divide-y divide-[var(--border)] overflow-hidden">
        <FieldRow
          label="画幅基准"
          hint={distinctResolutions.length > 1 ? "不同尺寸按基准等比补黑边" : undefined}
        >
          <Select<string>
            value={
              referenceId !== "first" &&
              items.some((item) => item.id === referenceId && !item.error)
                ? referenceId
                : "first"
            }
            options={referenceOptions}
            onChange={(nextRef) =>
              setVideoMergeState((prev) => ({ ...prev, referenceId: nextRef }))
            }
            ariaLabel="画幅基准"
            minMenuWidth={220}
            className="w-full max-w-xs"
          />
        </FieldRow>

        {bakeableKinds.length > 0 && (
          <FieldRow
            label="烘焙选项"
            hint={bakeableKinds.map((kind) => describeBakeableKind(kind)).join(" · ")}
          >
            <Select<VideoBakeOptionMode>
              ariaLabel="烘焙选项"
              value={bakeMetadata ? "pixels" : "metadata"}
              options={VIDEO_BAKE_MODE_OPTIONS}
              onChange={(mode) =>
                setVideoMergeState((prev) => ({ ...prev, bakeMetadata: mode === "pixels" }))
              }
              minMenuWidth={284}
              className="w-[284px] max-w-full"
            />
          </FieldRow>
        )}

        <FieldRow label="输出位置">
          <OutputDirField
            value={outDirOverride}
            onChange={(dir) =>
              setVideoMergeState((prev) => ({ ...prev, outDirOverride: dir }))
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
          {blockerText ||
            (bakeMetadata && bakeableKinds.length > 0
              ? `开始拼接（${items.length} 段 · 含烘焙）`
              : `开始拼接（${items.length} 段）`)}
        </Button>
      </div>
    </PageContainer>
  );
}
