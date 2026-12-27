import { Loader2 } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { ImageCropStudio } from "@/components/image/ImageCropStudio";
import { ImageFilterStudio } from "@/components/image/ImageFilterStudio";
import { ImageMergeStudio } from "@/components/image/ImageMergeStudio";
import { ImageWatermarkStudio } from "@/components/image/ImageWatermarkStudio";
import { Button } from "@/components/ui/Button";
import { NumberField } from "@/components/ui/NumberField";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { OpenSettingRow, OutputDirField } from "@/components/ui/SettingRow";
import { useApp, type ImageStudioEntry } from "@/context/AppContext";
import { computeBatchSuffixedOutputs, resolveParentDir } from "@/lib/bridge";
import { displayLeafName } from "@/lib/format";
import {
  computeCanvasPixels,
  convertDimensionValue,
  extractFileExtension,
  formatDimensionNumber,
  NEW_IMAGE_PPI_OPTIONS,
  type NewImagePpiMode,
  type WatermarkPosition,
} from "@/lib/mediaSpec";
import { isNull } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

export type ImagePreviewTransformOp =
  | "rotate-right"
  | "rotate-left"
  | "rotate-180"
  | "mirror"
  | "flip";

export interface ImagePreviewWatermarkEffect {
  overlayUrl: string;
  overlayWidth: number;
  overlayHeight: number;
  position: WatermarkPosition;
  scalePct: number;
  opacityPct: number;
}

export interface ImagePreviewFilterEffect {
  grayscale: boolean;
  sepia: boolean;
  invert: boolean;
  brightness: number;
  contrast: number;
  saturation: number;
  hue: number;
  blur: number;
  sharpen: number;
}

export interface ImagePreviewEffect {
  /** 旋转 / 镜像实时变换预览 */
  transformOp?: ImagePreviewTransformOp;
  /** 缩放目标尺寸与适配方式实时预览 */
  resize?: {
    targetWidthPx: number;
    targetHeightPx: number;
    fitMode: "fit" | "exact";
  };
  /** 图片水印实时叠加预览（直接叠在顶部原图预览框上，避免重复第二张预览图） */
  watermark?: ImagePreviewWatermarkEffect;
  /** 图片调色实时滤镜预览（直接作用于顶部原图预览框） */
  filter?: ImagePreviewFilterEffect;
}

interface ImagePanelBaseProps {
  entries: ImageStudioEntry[];
  outDirOverride: string;
  defaultParentDir: string;
  onChangeOutDir: (dir: string) => void;
  onPickOutDir: () => void;
  onChangePreviewEffect?: (effect: ImagePreviewEffect | null) => void;
  onRemoveEntry?: (path: string) => void;
  onMoveEntry?: (fromIdx: number, toIdx: number) => void;
}

const INPUT_CLASS =
  "h-8.5 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 font-mono text-[12.5px] text-[var(--foreground)] placeholder:font-sans placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none";

function safeImageExt(path: string): string {
  const ext = extractFileExtension(path).toLowerCase();
  if ([".png", ".jpg", ".jpeg", ".webp", ".bmp", ".tiff", ".gif"].includes(ext)) {
    return ext;
  }
  return ".png";
}

/** 图片缩放（像素 + 物理尺寸/PPI）与旋转镜像内部实现 */
function ImageGeometryPanel({
  mode: subAction,
  entries,
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
  onChangePreviewEffect,
}: ImagePanelBaseProps & { mode: "resize" | "transform" }) {
  const { launchTask, pushToast } = useApp();
  const [widthVal, setWidthVal] = useState("1920");
  const [heightVal, setHeightVal] = useState("1080");
  const [unit, setUnit] = useState<"px" | "mm" | "cm" | "in">("px");
  const [ppiMode, setPpiMode] = useState<NewImagePpiMode>("300");
  const [customPpi, setCustomPpi] = useState<number | null>(300);
  const [fitMode, setFitMode] = useState<"fit" | "exact">("fit");
  const [transformOp, setTransformOp] = useState<ImagePreviewTransformOp>("rotate-right");
  const [submitting, setSubmitting] = useState(false);

  const firstEntry = entries[0];
  const sourceW = firstEntry ? firstEntry.displayWidth || firstEntry.width || 0 : 0;
  const sourceH = firstEntry ? firstEntry.displayHeight || firstEntry.height || 0 : 0;
  const seededSourceKeyRef = useRef("");

  const effectivePpi =
    ppiMode === "custom"
      ? Math.max(1, Math.min(2400, Math.round(defaultTo(customPpi, 300))))
      : Number(ppiMode);

  const firstPath = defaultTo(firstEntry?.path, "");

  // 载入新图片时，将默认目标宽高自动对齐为该图真实像素（避免还停在固定的 1920×1080）
  useEffect(() => {
    if (subAction !== "resize") {
      return;
    }
    const seedKey = firstPath && sourceW > 0 && sourceH > 0 ? `${firstPath}|${sourceW}x${sourceH}` : "";
    if (!seedKey || seededSourceKeyRef.current === seedKey) {
      return;
    }
    seededSourceKeyRef.current = seedKey;
    setWidthVal(
      formatDimensionNumber(
        convertDimensionValue(sourceW, "px", unit, effectivePpi),
        unit,
      ),
    );
    setHeightVal(
      formatDimensionNumber(
        convertDimensionValue(sourceH, "px", unit, effectivePpi),
        unit,
      ),
    );
  }, [subAction, firstPath, sourceW, sourceH, unit, effectivePpi]);

  const parsedWidth = Number(widthVal.trim());
  const parsedHeight = Number(heightVal.trim());
  const targetPixels =
    Number.isFinite(parsedWidth) &&
    parsedWidth > 0 &&
    Number.isFinite(parsedHeight) &&
    parsedHeight > 0
      ? computeCanvasPixels(parsedWidth, parsedHeight, unit, effectivePpi)
      : null;
  const targetPxW = defaultTo(targetPixels?.widthPx, 0);
  const targetPxH = defaultTo(targetPixels?.heightPx, 0);

  // 实时同步预览效果给上方 ImagePreviewBox（全部依赖均为原始值，卸载时自动清理）
  useEffect(() => {
    if (!onChangePreviewEffect) {
      return;
    }
    if (subAction === "transform") {
      onChangePreviewEffect({ transformOp });
    } else if (targetPxW > 0 && targetPxH > 0) {
      onChangePreviewEffect({
        resize: {
          targetWidthPx: targetPxW,
          targetHeightPx: targetPxH,
          fitMode,
        },
      });
    } else {
      onChangePreviewEffect(null);
    }
  }, [onChangePreviewEffect, subAction, transformOp, targetPxW, targetPxH, fitMode]);

  useEffect(
    () => () => {
      onChangePreviewEffect?.(null);
    },
    [onChangePreviewEffect],
  );

  // 计算首张图片按当前参数处理后的真实输出像素，用于按钮旁简洁提示（与 rust-core resize_dimensions 同口径）
  const previewOutputDims = (() => {
    if (sourceW <= 0 || sourceH <= 0) {
      return null;
    }
    if (subAction === "transform") {
      const swapsAxes = transformOp === "rotate-right" || transformOp === "rotate-left";
      return {
        outW: swapsAxes ? sourceH : sourceW,
        outH: swapsAxes ? sourceW : sourceH,
      };
    }
    if (!targetPixels) {
      return null;
    }
    if (fitMode === "exact") {
      return { outW: targetPixels.widthPx, outH: targetPixels.heightPx };
    }
    const scale = Math.min(targetPixels.widthPx / sourceW, targetPixels.heightPx / sourceH);
    if (scale < 1) {
      return {
        outW: Math.max(1, Math.floor(sourceW * scale)),
        outH: Math.max(1, Math.floor(sourceH * scale)),
      };
    }
    return { outW: sourceW, outH: sourceH };
  })();

  const handleChangeUnit = (nextUnit: "px" | "mm" | "cm" | "in") => {
    if (nextUnit === unit) {
      return;
    }
    if (Number.isFinite(parsedWidth) && parsedWidth > 0) {
      setWidthVal(
        formatDimensionNumber(
          convertDimensionValue(parsedWidth, unit, nextUnit, effectivePpi),
          nextUnit,
        ),
      );
    }
    if (Number.isFinite(parsedHeight) && parsedHeight > 0) {
      setHeightVal(
        formatDimensionNumber(
          convertDimensionValue(parsedHeight, unit, nextUnit, effectivePpi),
          nextUnit,
        ),
      );
    }
    setUnit(nextUnit);
  };

  const handleRun = async () => {
    if (entries.length === 0) return;
    setSubmitting(true);
    try {
      const sources = entries.map((e) => e.path);
      const suffixes = sources.map(
        (p) => `-${subAction === "resize" ? "resized" : transformOp}${safeImageExt(p)}`,
      );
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
        if (subAction === "resize") {
          const sizeSpec =
            unit === "px"
              ? `${widthVal.trim()}x${heightVal.trim()}`
              : `${widthVal.trim()}x${heightVal.trim()}${unit}`;
          const args = ["image", "resize", src, out, "--size", sizeSpec];
          if (unit !== "px") {
            args.push("--ppi", String(effectivePpi));
          }
          if (fitMode === "exact") {
            args.push("--exact");
          }
          await launchTask({
            title: displayLeafName(src),
            verb: "调整尺寸",
            summarizeKind: "image-studio",
            summaryHint: sizeSpec,
            args,
            workingDir: folder,
            folder,
            product: out,
          });
        } else {
          await launchTask({
            title: displayLeafName(src),
            verb: "旋转翻转",
            summarizeKind: "image-studio",
            args: ["image", transformOp, src, out],
            workingDir: folder,
            folder,
            product: out,
          });
        }
      }
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="space-y-1">
      {subAction === "resize" ? (
        <>
          <OpenSettingRow label="目标尺寸" hint="像素或物理单位">
            <div className="flex flex-wrap items-center gap-2">
              <input value={widthVal} onChange={(e) => setWidthVal(e.target.value)} placeholder="宽" className={`${INPUT_CLASS} w-[92px]`} />
              <span className="text-[12px] text-[var(--muted-foreground)]">×</span>
              <input value={heightVal} onChange={(e) => setHeightVal(e.target.value)} placeholder="高" className={`${INPUT_CLASS} w-[92px]`} />
              <SegmentedControl<"px" | "mm" | "cm" | "in">
                ariaLabel="尺寸单位"
                value={unit}
                options={[
                  { value: "px", label: "px" },
                  { value: "mm", label: "mm" },
                  { value: "cm", label: "cm" },
                  { value: "in", label: "in" },
                ]}
                onChange={handleChangeUnit}
              />
            </div>
          </OpenSettingRow>
          {unit !== "px" && (
            <OpenSettingRow label="打印密度" hint="印刷常用 300 PPI">
              <div className="flex flex-wrap items-center gap-2">
                <SegmentedControl<NewImagePpiMode>
                  ariaLabel="打印密度 (PPI)"
                  value={ppiMode}
                  options={NEW_IMAGE_PPI_OPTIONS}
                  onChange={setPpiMode}
                />
                {ppiMode === "custom" && (
                  <div className="inline-flex items-center gap-1.5">
                    <NumberField
                      value={customPpi}
                      onValueChange={(val) =>
                        setCustomPpi(
                          isNull(val) ? null : Math.max(1, Math.min(2400, Math.round(val))),
                        )
                      }
                      min={1}
                      max={2400}
                      step={10}
                      smallStep={1}
                      placeholder="300"
                      ariaLabel="自定义 PPI"
                      className="w-[108px]"
                    />
                    <span className="text-[12px] text-[var(--muted-foreground)]">PPI</span>
                  </div>
                )}
              </div>
            </OpenSettingRow>
          )}
          <OpenSettingRow label="适配策略" hint="默认保持比例">
            <SegmentedControl<"fit" | "exact">
              ariaLabel="缩放模式"
              value={fitMode}
              options={[
                { value: "fit", label: "等比缩放" },
                { value: "exact", label: "强制精确尺寸" },
              ]}
              onChange={setFitMode}
            />
          </OpenSettingRow>
        </>
      ) : (
        <OpenSettingRow label="方向变换" hint="旋转或镜像">
          <SegmentedControl<typeof transformOp>
            ariaLabel="图片旋转翻转"
            value={transformOp}
            options={[
              { value: "rotate-right", label: "右转 90°" },
              { value: "rotate-left", label: "左转 90°" },
              { value: "rotate-180", label: "倒置 180°" },
              { value: "mirror", label: "左右镜像" },
              { value: "flip", label: "上下翻转" },
            ]}
            onChange={setTransformOp}
          />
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

      <div className="flex flex-wrap items-center gap-3 pt-4">
        <Button
          variant="primary"
          size="lg"
          disabled={submitting || (subAction === "resize" && !targetPixels)}
          onClick={() => void handleRun()}
        >
          {subAction === "resize" ? `缩放 ${entries.length} 张图片` : `旋转翻转 ${entries.length} 张图片`}
        </Button>
        {previewOutputDims && sourceW > 0 && sourceH > 0 && (
          <span className="font-mono text-[12px] text-[var(--muted-foreground)] tabular-nums">
            {previewOutputDims.outW === sourceW && previewOutputDims.outH === sourceH
              ? `${sourceW} × ${sourceH} px`
              : `${sourceW} × ${sourceH} → ${previewOutputDims.outW} × ${previewOutputDims.outH} px`}
          </span>
        )}
      </div>
    </div>
  );
}

export function ImageResizePanel(props: ImagePanelBaseProps) {
  return <ImageGeometryPanel {...props} mode="resize" />;
}

export function ImageRotatePanel(props: ImagePanelBaseProps) {
  return <ImageGeometryPanel {...props} mode="transform" />;
}

export function ImageCropPanel(props: ImagePanelBaseProps) {
  return (
    <ImageCropStudio
      entries={props.entries}
      outDirOverride={props.outDirOverride}
      defaultParentDir={props.defaultParentDir}
      onChangeOutDir={props.onChangeOutDir}
      onPickOutDir={props.onPickOutDir}
    />
  );
}

export function ImageWatermarkPanel(props: ImagePanelBaseProps) {
  return (
    <ImageWatermarkStudio
      entries={props.entries}
      outDirOverride={props.outDirOverride}
      defaultParentDir={props.defaultParentDir}
      onChangeOutDir={props.onChangeOutDir}
      onPickOutDir={props.onPickOutDir}
      onChangePreviewEffect={props.onChangePreviewEffect}
    />
  );
}

export function ImageFilterPanel(props: ImagePanelBaseProps) {
  return (
    <ImageFilterStudio
      entries={props.entries}
      outDirOverride={props.outDirOverride}
      defaultParentDir={props.defaultParentDir}
      onChangeOutDir={props.onChangeOutDir}
      onPickOutDir={props.onPickOutDir}
      onChangePreviewEffect={props.onChangePreviewEffect}
    />
  );
}

export function ImageMergePanel(props: ImagePanelBaseProps) {
  return (
    <ImageMergeStudio
      entries={props.entries}
      outDirOverride={props.outDirOverride}
      defaultParentDir={props.defaultParentDir}
      onChangeOutDir={props.onChangeOutDir}
      onPickOutDir={props.onPickOutDir}
      onRemove={props.onRemoveEntry}
      onMove={props.onMoveEntry}
    />
  );
}

/** 实况照片动态视频提取面板（支持单张与批量 HEIC 配对视频提取） */
export function ImageLivePhotoPanel({
  entries,
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
}: ImagePanelBaseProps) {
  const { launchTask } = useApp();
  const [submitting, setSubmitting] = useState(false);

  const inspectingCount = entries.filter((entry) => entry.inspecting).length;
  const matchedEntries = entries.filter((entry) => entry.isLivePhoto);
  const singleEntry = entries.length === 1 ? entries[0] : null;

  const handleRun = async () => {
    if (matchedEntries.length === 0 || inspectingCount > 0) return;
    setSubmitting(true);
    try {
      const trimmedOutDir = outDirOverride.trim();
      for (const entry of matchedEntries) {
        const args = ["image", "livephoto", entry.path];
        if (trimmedOutDir) {
          args.push("--output-dir", trimmedOutDir);
        }
        const folder = trimmedOutDir || (await resolveParentDir(entry.path)) || defaultParentDir;
        await launchTask({
          title: displayLeafName(entry.path),
          verb: "提取实况视频",
          summarizeKind: "image-studio",
          args,
          workingDir: folder,
          folder,
          product: folder,
        });
      }
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="space-y-1">
      <div className="rounded-lg border border-[var(--border)] bg-[var(--surface-hover)]/50 px-3.5 py-2.5 text-[12.5px] leading-relaxed text-[var(--muted-foreground)]">
        {inspectingCount > 0 ? (
          <span className="inline-flex items-center gap-2">
            <Loader2 className="size-3.5 shrink-0 animate-spin text-[var(--primary)]" />
            正在检测苹果配对实况与安卓内嵌动态照片…
          </span>
        ) : singleEntry ? (
          singleEntry.isLivePhoto ? (
            singleEntry.livePhotoKind === "android-motion" ? (
              <span className="text-[var(--foreground)]">
                已识别安卓动态照片（内嵌 MP4 视频流），提取后保存为{" "}
                <span className="font-mono">video_</span> 前缀独立视频。
              </span>
            ) : (
              <span className="text-[var(--foreground)]">
                已识别苹果配对实况视频：
                <span className="font-mono">{displayLeafName(singleEntry.liveVideoPath)}</span>
                ，提取后保存为 <span className="font-mono">video_</span> 前缀副本。
              </span>
            )
          ) : (
            <span>
              该图片为静态图片：未检测到安卓内嵌动态视频，同目录也未发现同名{" "}
              <span className="font-mono">.MOV / .mp4</span> 配对短片。
            </span>
          )
        ) : (
          <span>
            已识别{" "}
            <span className="font-medium text-[var(--foreground)] tabular-nums">
              {matchedEntries.length} / {entries.length}
            </span>{" "}
            张包含动态视频（提取后保存为 <span className="font-mono">video_</span> 前缀视频）。
          </span>
        )}
      </div>

      <OpenSettingRow label="输出位置" hint="留空保存在原实况照片同目录" alignTop>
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
          disabled={submitting || inspectingCount > 0 || matchedEntries.length === 0}
          onClick={() => void handleRun()}
        >
          {inspectingCount > 0
            ? "正在检测实况照片…"
            : matchedEntries.length === 0
              ? "未检测到实况视频"
              : matchedEntries.length === 1
                ? "提取动态视频"
                : `批量提取 ${matchedEntries.length} 张实况视频`}
        </Button>
      </div>
    </div>
  );
}
