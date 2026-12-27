import { Eye, RotateCcw, SlidersHorizontal } from "lucide-react";
import { useEffect, useState } from "react";
import type { ImagePreviewEffect } from "@/components/image/ImageToolPanels";
import { Button } from "@/components/ui/Button";
import { SurfaceCard } from "@/components/ui/Card";
import { NumberField } from "@/components/ui/NumberField";
import { OutputDirField } from "@/components/ui/SettingRow";
import { Slider } from "@/components/ui/Slider";
import { useApp, type ImageStudioEntry } from "@/context/AppContext";
import { computeBatchSuffixedOutputs, resolveParentDir } from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { displayLeafName } from "@/lib/format";
import { extractFileExtension } from "@/lib/mediaSpec";
import { clampNumber } from "@/lib/timelineSpec";
import { isNull } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

export interface ImageFilterStudioProps {
  entries: ImageStudioEntry[];
  outDirOverride: string;
  defaultParentDir: string;
  onChangeOutDir: (dir: string) => void;
  onPickOutDir: () => void;
  onChangePreviewEffect?: (effect: ImagePreviewEffect | null) => void;
}

function safeFilterOutputExt(path: string): string {
  const ext = extractFileExtension(path).toLowerCase();
  if ([".png", ".jpg", ".jpeg", ".webp", ".bmp", ".tiff", ".gif"].includes(ext)) {
    return ext;
  }
  return ".png";
}

function roundToStep(value: number, step: number): number {
  if (step >= 1) {
    return Math.round(value);
  }
  const factor = Math.round(1 / step);
  return Math.round(value * factor) / factor;
}

function FilterSliderRow({
  label,
  value,
  min,
  max,
  step,
  unit,
  disabled = false,
  ariaLabel,
  onChange,
}: {
  label: string;
  value: number;
  min: number;
  max: number;
  step: number;
  unit?: string;
  disabled?: boolean;
  ariaLabel: string;
  onChange: (nextValue: number) => void;
}) {
  const isModified = !disabled && Math.abs(value) > 1e-6;
  const fractionDigits = step < 1 ? 1 : 0;

  return (
    <div
      className={cn(
        "flex flex-col gap-2 px-4 py-2.5 sm:flex-row sm:items-center sm:gap-3",
        disabled && "opacity-45",
      )}
    >
      <div className="shrink-0 text-[13px] font-medium text-[var(--foreground)] sm:w-[76px]">
        {label}
      </div>
      <div className="flex min-w-0 flex-1 items-center gap-3">
        <Slider
          value={value}
          min={min}
          max={max}
          step={step}
          disabled={disabled}
          ariaLabel={ariaLabel}
          onChange={(nextVal) => onChange(roundToStep(clampNumber(nextVal, min, max), step))}
          className="min-w-[140px] flex-1"
        />
        <div className="flex shrink-0 items-center gap-1.5">
          <NumberField
            value={value}
            disabled={disabled}
            onValueChange={(nextVal) => {
              if (!isNull(nextVal) && Number.isFinite(nextVal)) {
                onChange(roundToStep(clampNumber(nextVal, min, max), step));
              }
            }}
            min={min}
            max={max}
            step={step}
            format={{ maximumFractionDigits: fractionDigits }}
            ariaLabel={`${ariaLabel}数值`}
            className="w-[100px]"
          />
          <span className="w-4 text-[12px] text-[var(--muted-foreground)]">{defaultTo(unit, "")}</span>
          <div className="flex w-8 justify-end">
            {isModified && (
              <button
                type="button"
                onClick={() => onChange(0)}
                className="cursor-pointer text-[11.5px] text-[var(--muted-foreground)] transition-colors hover:text-[var(--foreground)]"
              >
                复位
              </button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}

/**
 * 图片滤镜与调色工作台：
 * - 实时效果直接复用顶部唯一标准原图预览框（ImagePreviewBox SVG 滤镜管线，与 rust-core 算法 1:1 同序对齐）；
 * - 风格开关、6 项独立色彩/锐度滑杆行（齐列 NumberField + 单项复位）、按住对比原图与全部重置一卡收拢。
 */
export function ImageFilterStudio({
  entries,
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
  onChangePreviewEffect,
}: ImageFilterStudioProps) {
  const { launchTask, pushToast } = useApp();

  const [grayscale, setGrayscale] = useState(false);
  const [sepia, setSepia] = useState(false);
  const [invert, setInvert] = useState(false);
  const [brightness, setBrightness] = useState(0);
  const [contrast, setContrast] = useState(0);
  const [saturation, setSaturation] = useState(0);
  const [hue, setHue] = useState(0);
  const [blur, setBlur] = useState(0);
  const [sharpen, setSharpen] = useState(0);
  const [comparingOriginal, setComparingOriginal] = useState(false);
  const [submitting, setSubmitting] = useState(false);

  const hasAnyFilter =
    grayscale ||
    sepia ||
    invert ||
    brightness !== 0 ||
    contrast !== 0 ||
    (!grayscale && saturation !== 0) ||
    (!grayscale && hue !== 0) ||
    blur > 0 ||
    sharpen > 0;

  // 实时同步调色参数到顶部唯一 ImagePreviewBox（全部依赖均为原始值，卸载自动清理）
  useEffect(() => {
    if (!onChangePreviewEffect) {
      return;
    }
    if (!hasAnyFilter || comparingOriginal) {
      onChangePreviewEffect(null);
      return;
    }
    onChangePreviewEffect({
      filter: {
        grayscale,
        sepia,
        invert,
        brightness,
        contrast,
        saturation: grayscale ? 0 : saturation,
        hue: grayscale ? 0 : hue,
        blur,
        sharpen,
      },
    });
  }, [
    onChangePreviewEffect,
    hasAnyFilter,
    comparingOriginal,
    grayscale,
    sepia,
    invert,
    brightness,
    contrast,
    saturation,
    hue,
    blur,
    sharpen,
  ]);

  useEffect(() => {
    return () => {
      onChangePreviewEffect?.(null);
    };
  }, [onChangePreviewEffect]);

  const handleResetAll = () => {
    setGrayscale(false);
    setSepia(false);
    setInvert(false);
    setBrightness(0);
    setContrast(0);
    setSaturation(0);
    setHue(0);
    setBlur(0);
    setSharpen(0);
    setComparingOriginal(false);
  };

  const handleRunFilter = async () => {
    if (entries.length === 0 || !hasAnyFilter) {
      return;
    }
    setSubmitting(true);
    try {
      const sources = entries.map((entry) => entry.path);
      const suffixes = sources.map((srcPath) => `-filter${safeFilterOutputExt(srcPath)}`);
      const outputs = await computeBatchSuffixedOutputs(sources, suffixes, outDirOverride);
      if (outputs.length !== sources.length) {
        pushToast("error", "无法推导输出路径");
        return;
      }

      for (let idx = 0; idx < sources.length; idx += 1) {
        const src = sources[idx];
        const out = outputs[idx];
        if (!out) continue;
        const folder = await resolveParentDir(out);
        const args = ["image", "filter", src, out];
        if (grayscale) args.push("--grayscale");
        if (sepia) args.push("--sepia");
        if (invert) args.push("--invert");
        if (brightness !== 0) args.push("--brightness", String(Math.round(brightness)));
        if (contrast !== 0) args.push("--contrast", String(contrast));
        if (!grayscale && saturation !== 0) args.push("--saturation", String(saturation));
        if (!grayscale && hue !== 0) args.push("--hue", String(Math.round(hue)));
        if (blur > 0) args.push("--blur", String(blur));
        if (sharpen > 0) args.push("--sharpen", String(sharpen));

        await launchTask({
          title: displayLeafName(src),
          verb: "图片调色",
          summarizeKind: "image-studio",
          args,
          workingDir: folder,
          folder,
          product: out,
        });
      }
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="space-y-4">
      <SurfaceCard className="divide-y divide-[var(--border)]/80 overflow-hidden">
        {/* 风格预设 + 对比原图 / 全部重置 */}
        <div className="flex flex-col gap-2 px-4 py-3 sm:flex-row sm:items-center sm:gap-3">
          <div className="shrink-0 text-[13px] font-medium text-[var(--foreground)] sm:w-[76px]">
            风格滤镜
          </div>
          <div className="flex min-w-0 flex-1 flex-wrap items-center justify-between gap-2">
            <div className="flex flex-wrap items-center gap-1.5">
              {[
                { label: "黑白灰度", active: grayscale, toggle: () => setGrayscale((v) => !v) },
                { label: "怀旧棕褐", active: sepia, toggle: () => setSepia((v) => !v) },
                { label: "反色底片", active: invert, toggle: () => setInvert((v) => !v) },
              ].map((item) => (
                <button
                  key={item.label}
                  type="button"
                  onClick={item.toggle}
                  className={cn(
                    "h-7.5 cursor-pointer rounded-lg border px-2.5 text-[12px] transition-colors",
                    item.active
                      ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] font-medium text-[var(--primary)]"
                      : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:border-[var(--border-strong)] hover:text-[var(--foreground)]",
                  )}
                >
                  {item.label}
                </button>
              ))}
            </div>

            {hasAnyFilter && (
              <div className="flex shrink-0 items-center gap-1.5">
                <button
                  type="button"
                  onPointerDown={() => setComparingOriginal(true)}
                  onPointerUp={() => setComparingOriginal(false)}
                  onPointerLeave={() => setComparingOriginal(false)}
                  onPointerCancel={() => setComparingOriginal(false)}
                  title="按住临时查看未调色原图"
                  className={cn(
                    "inline-flex h-7 cursor-pointer items-center gap-1 rounded-md border px-2 text-[11.5px] transition-colors select-none",
                    comparingOriginal
                      ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] font-medium text-[var(--primary)]"
                      : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:text-[var(--foreground)]",
                  )}
                >
                  <Eye className="size-3.5" />
                  对比原图
                </button>
                <button
                  type="button"
                  onClick={handleResetAll}
                  className="inline-flex h-7 cursor-pointer items-center gap-1 rounded-md border border-[var(--border)] bg-[var(--surface)] px-2 text-[11.5px] text-[var(--muted-foreground)] transition-colors hover:text-[var(--foreground)]"
                >
                  <RotateCcw className="size-3.25" />
                  全部重置
                </button>
              </div>
            )}
          </div>
        </div>

        {/* 6 项独立色彩与锐度滑杆行 */}
        <FilterSliderRow
          label="亮度"
          value={brightness}
          min={-100}
          max={100}
          step={1}
          ariaLabel="亮度调节"
          onChange={setBrightness}
        />

        <FilterSliderRow
          label="对比度"
          value={contrast}
          min={-100}
          max={100}
          step={1}
          ariaLabel="对比度调节"
          onChange={setContrast}
        />

        <FilterSliderRow
          label="饱和度"
          value={grayscale ? 0 : saturation}
          min={-100}
          max={100}
          step={1}
          disabled={grayscale}
          ariaLabel="饱和度调节"
          onChange={setSaturation}
        />

        <FilterSliderRow
          label="色相"
          value={grayscale ? 0 : hue}
          min={-180}
          max={180}
          step={1}
          unit="°"
          disabled={grayscale}
          ariaLabel="色相旋转"
          onChange={setHue}
        />

        <FilterSliderRow
          label="高斯模糊"
          value={blur}
          min={0}
          max={20}
          step={0.5}
          unit="px"
          ariaLabel="高斯模糊半径"
          onChange={setBlur}
        />

        <FilterSliderRow
          label="锐化"
          value={sharpen}
          min={0}
          max={10}
          step={0.5}
          ariaLabel="锐化强度"
          onChange={setSharpen}
        />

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

      <div>
        <Button
          variant="primary"
          size="lg"
          disabled={submitting || entries.length === 0 || !hasAnyFilter}
          onClick={() => void handleRunFilter()}
        >
          <SlidersHorizontal className="size-4" />
          {entries.length > 1 ? `调色处理 ${entries.length} 张图片` : "应用调色并导出"}
        </Button>
      </div>
    </div>
  );
}
