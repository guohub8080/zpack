import { Languages } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { Button } from "@/components/ui/Button";
import { SurfaceCard } from "@/components/ui/Card";
import { FileListCard } from "@/components/ui/FileListCard";
import { FilePickActions } from "@/components/ui/FilePickActions";
import { NumberField } from "@/components/ui/NumberField";
import { PageContainer } from "@/components/ui/PageContainer";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import {
  EmptyDropHero,
  OpenSettingRow,
  OutputDirField,
  SingleFileCard,
} from "@/components/ui/SettingRow";
import { useApp, type SubtitleTargetExt } from "@/context/AppContext";
import {
  computeBatchSuffixedOutputs,
  pickFiles,
  resolveParentDir,
} from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { displayLeafName, humanSize } from "@/lib/format";
import { extractFileExtension, SUBTITLE_DIALOG_FILTERS } from "@/lib/mediaSpec";
import { defaultTo } from "es-toolkit/compat";

const OFFSET_PRESETS: { label: string; ms: number }[] = [
  { label: "-1s", ms: -1000 },
  { label: "-0.5s", ms: -500 },
  { label: "不偏移", ms: 0 },
  { label: "+0.5s", ms: 500 },
  { label: "+1s", ms: 1000 },
];

/**
 * 独立字幕与歌词互转工作台（`zpack subtitle` / `zpack media subtitle-convert`）：
 * 纯 Rust 零 FFmpeg 进程开销实现 `SRT ↔ ASS/SSA ↔ WebVTT ↔ LRC ↔ TXT` 批量互转、
 * UTF-8 / UTF-16 / GBK 乱码自动修复以及时间轴整体毫秒级平移。
 */
export function SubtitleConvertPage() {
  const {
    subtitleConvertState,
    setSubtitleConvertState,
    addSubtitleConvertPaths,
    launchTask,
    pushToast,
  } = useApp();
  const [defaultDir, setDefaultDir] = useState("");
  const [submitting, setSubmitting] = useState(false);

  const firstPath = defaultTo(subtitleConvertState.entries[0]?.path, "");

  useEffect(() => {
    if (!firstPath) {
      setDefaultDir("");
      return;
    }
    let cancelled = false;
    void resolveParentDir(firstPath).then((dir) => {
      if (!cancelled) {
        setDefaultDir(defaultTo(dir, ""));
      }
    });
    return () => {
      cancelled = true;
    };
  }, [firstPath]);

  const handleBrowse = async () => {
    const picked = await pickFiles({
      title: "选择字幕或歌词文件（支持多选）",
      multiple: true,
      directory: false,
      filters: SUBTITLE_DIALOG_FILTERS,
    });
    if (picked.length > 0) {
      await addSubtitleConvertPaths(picked);
    }
  };

  const handlePickOutDir = async () => {
    const picked = await pickFiles({ title: "选择输出目录", directory: true });
    if (picked[0]) {
      setSubtitleConvertState((prev) => ({ ...prev, outDirOverride: picked[0] }));
    }
  };

  const handleRemove = (targetPath: string) => {
    setSubtitleConvertState((prev) => ({
      ...prev,
      entries: prev.entries.filter((entry) => entry.path !== targetPath),
    }));
  };

  const handleClear = () => {
    setSubtitleConvertState((prev) => ({
      ...prev,
      entries: [],
      offsetMs: 0,
      outDirOverride: "",
    }));
  };

  const totalBytes = useMemo(
    () => subtitleConvertState.entries.reduce((sum, item) => sum + (defaultTo(item.size, 0)), 0),
    [subtitleConvertState.entries],
  );

  const handleConvert = async () => {
    if (subtitleConvertState.entries.length === 0) return;
    setSubmitting(true);
    try {
      const sources = subtitleConvertState.entries.map((entry) => entry.path);
      const suffixes = sources.map((src) => {
        const srcExt = extractFileExtension(src).toLowerCase();
        return srcExt === subtitleConvertState.targetExt
          ? `-fixed${subtitleConvertState.targetExt}`
          : subtitleConvertState.targetExt;
      });
      const outputs = await computeBatchSuffixedOutputs(
        sources,
        suffixes,
        subtitleConvertState.outDirOverride,
      );
      if (outputs.length !== sources.length) {
        pushToast("error", "无法推导输出路径");
        return;
      }

      for (let idx = 0; idx < sources.length; idx += 1) {
        const src = sources[idx];
        const outPath = outputs[idx];
        if (!outPath) continue;
        const args = ["subtitle", src, outPath];
        if (subtitleConvertState.offsetMs !== 0) {
          args.push("--offset-ms", String(Math.round(subtitleConvertState.offsetMs)));
        }
        const folder = await resolveParentDir(outPath);
        await launchTask({
          title: displayLeafName(src),
          verb: "字幕歌词转换",
          summarizeKind: "media-studio",
          args,
          workingDir: folder,
          folder,
          product: outPath,
        });
      }
    } finally {
      setSubmitting(false);
    }
  };

  if (subtitleConvertState.entries.length === 0) {
    return (
      <EmptyDropHero
        title="拖入字幕或歌词文件批量互转"
        description="支持 SRT / ASS / WebVTT / LRC 歌词 / 纯文本 TXT 互转，自动识别修复 GBK 与 UTF-16 中文乱码，支持时间轴毫秒平移"
        fileLabel="选择字幕或歌词…"
        onPickFiles={handleBrowse}
      />
    );
  }

  const singleEntry =
    subtitleConvertState.entries.length === 1 ? subtitleConvertState.entries[0] : null;
  const targetUpper = subtitleConvertState.targetExt.slice(1).toUpperCase();

  return (
    <PageContainer size="lg" className="flex flex-col gap-4 pb-10">
      <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
        <span className="text-[13px] text-[var(--muted-foreground)]">
          已选{" "}
          <span className="font-medium text-[var(--foreground)] tabular-nums">
            {subtitleConvertState.entries.length}
          </span>{" "}
          个文件 ·{" "}
          <span className="font-mono text-[var(--foreground)] tabular-nums">
            {humanSize(totalBytes)}
          </span>
        </span>
        <FilePickActions size="sm" fileLabel="添加文件…" onPickFiles={handleBrowse} />
      </div>

      {singleEntry ? (
        <SingleFileCard
          path={singleEntry.path}
          sizeBytes={singleEntry.size}
          onClear={handleClear}
        />
      ) : (
        <FileListCard entries={subtitleConvertState.entries} onRemove={handleRemove} />
      )}

      <SurfaceCard className="flex items-center gap-2.5 px-3.5 py-2.5 text-[12px] text-[var(--muted-foreground)]">
        <Languages className="h-4 w-4 shrink-0 text-[var(--primary)]" />
        <span>
          自动检测 UTF-8 / UTF-16 / GBK 编码并统一输出标准 UTF-8；选同扩展名即可单独执行中文乱码修复或时间轴校正。
        </span>
      </SurfaceCard>

      <div className="space-y-1">
        <OpenSettingRow label="目标格式">
          <SegmentedControl<SubtitleTargetExt>
            ariaLabel="字幕目标格式"
            value={subtitleConvertState.targetExt}
            options={[
              { value: ".srt", label: "SRT" },
              { value: ".ass", label: "ASS" },
              { value: ".vtt", label: "WebVTT" },
              { value: ".lrc", label: "LRC 歌词" },
              { value: ".txt", label: "纯文本 TXT" },
            ]}
            onChange={(targetExt) =>
              setSubtitleConvertState((prev) => ({ ...prev, targetExt }))
            }
          />
        </OpenSettingRow>

        <OpenSettingRow label="时间轴平移" hint="单位毫秒（正数延后，负数提前）">
          <div className="flex flex-wrap items-center gap-2">
            <NumberField
              ariaLabel="时间轴偏移毫秒"
              value={subtitleConvertState.offsetMs}
              min={-3600000}
              max={3600000}
              step={100}
              smallStep={50}
              largeStep={1000}
              onValueChange={(val) =>
                setSubtitleConvertState((prev) => ({
                  ...prev,
                  offsetMs: Math.round(defaultTo(val, 0)),
                }))
              }
              className="w-[128px]"
            />
            {OFFSET_PRESETS.map((preset) => {
              const active = subtitleConvertState.offsetMs === preset.ms;
              return (
                <button
                  key={preset.label}
                  type="button"
                  onClick={() =>
                    setSubtitleConvertState((prev) => ({ ...prev, offsetMs: preset.ms }))
                  }
                  className={cn(
                    "h-7.5 cursor-pointer rounded-lg border px-2.5 font-mono text-[12px] transition-colors",
                    active
                      ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_11%,var(--surface))] font-medium text-[var(--primary)]"
                      : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:text-[var(--foreground)]",
                  )}
                >
                  {preset.label}
                </button>
              );
            })}
          </div>
        </OpenSettingRow>

        <OpenSettingRow label="输出位置" hint="默认原文件旁" alignTop>
          <OutputDirField
            value={subtitleConvertState.outDirOverride}
            onChange={(outDirOverride) =>
              setSubtitleConvertState((prev) => ({ ...prev, outDirOverride }))
            }
            onPickDir={handlePickOutDir}
            defaultDir={defaultDir}
          />
        </OpenSettingRow>
      </div>

      <div className="flex items-center gap-2.5 pt-2">
        <Button variant="danger-outline" size="lg" onClick={handleClear}>
          清空
        </Button>
        <Button
          variant="primary"
          size="lg"
          disabled={submitting}
          onClick={() => void handleConvert()}
        >
          {subtitleConvertState.entries.length > 1
            ? `转换 ${subtitleConvertState.entries.length} 个文件为 ${targetUpper}`
            : `转换为 ${targetUpper}`}
        </Button>
      </div>
    </PageContainer>
  );
}
