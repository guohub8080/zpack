import { useAtom, useAtomValue } from "jotai";
import { ArrowLeftRight, Image as ImageIcon, Loader2 } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import {
  ImageCropPanel,
  ImageFilterPanel,
  ImageLivePhotoPanel,
  ImageMergePanel,
  ImageResizePanel,
  ImageRotatePanel,
  ImageWatermarkPanel,
} from "@/components/image/ImageToolPanels";
import { Button } from "@/components/ui/Button";
import { ColorPicker } from "@/components/ui/ColorPicker";
import { FileListCard } from "@/components/ui/FileListCard";
import { FilePickActions } from "@/components/ui/FilePickActions";
import { PageContainer } from "@/components/ui/PageContainer";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { Select } from "@/components/ui/Select";
import {
  EmptyDropHero,
  OpenSettingRow,
  OutputDirField,
  SingleFileCard,
} from "@/components/ui/SettingRow";
import { Slider } from "@/components/ui/Slider";
import { useApp, type ImageStudioEntry, type ImageToolKey } from "@/context/AppContext";
import {
  computeBatchSuffixedOutputs,
  computeMultiProfileOutputs,
  computeNewImageOutput,
  pickFiles,
  readImagePreviewBytes,
  resolveDesktopDir,
  resolveParentDir,
  runBriefCommand,
  validateMediaFieldRemote,
  type FileDialogFilter,
} from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { displayLeafName, humanSize } from "@/lib/format";
import {
  IMAGE_COMPRESS_MODE_OPTIONS,
  IMAGE_DIALOG_FILTERS,
  IMAGE_FORMAT_OPTIONS,
  IMAGE_STRATEGY_SPECS,
  IMAGE_TARGET_OPTIONS,
  LIVEPHOTO_DIALOG_FILTERS,
  NEW_IMAGE_CANVAS_PRESETS,
  NEW_IMAGE_COLOR_CHIPS,
  NEW_IMAGE_MAX_SIDE_PX,
  NEW_IMAGE_PPI_OPTIONS,
  NEW_IMAGE_PRESET_CATEGORIES,
  NEW_IMAGE_UNIT_OPTIONS,
  buildNewImageSizeArg,
  computeCanvasPixels,
  convertDimensionValue,
  describeImageOrientation,
  detectPreviewMime,
  findMatchingCanvasPreset,
  formatDimensionNumber,
  imageCompressExtension,
  imageFormatSupportsAlpha,
  imageFormatSupportsQuality,
  imageFormatSupportsTargetSize,
  resolvePreviewCssColor,
  type ImageCompressMode,
  type ImageCompressStrategy,
  type ImageFormatExt,
  type ImageTargetPreset,
  type NewImageCanvasPreset,
  type NewImageOrientation,
  type NewImagePpiMode,
  type NewImagePresetCategory,
  type NewImageUnit,
} from "@/lib/mediaSpec";
import {
  contentAlignAtom,
  DEFAULT_IMAGE_PREVIEW_HEIGHT,
  imagePreviewSizeAtom,
} from "@/store/preferences";
import type { TrackedEntry } from "@/types/app";

/** JPG 导出画质快捷档位 */
const IMAGE_QUALITY_CHIPS: { value: number; label: string }[] = [
  { value: 60, label: "60 · 轻巧" },
  { value: 75, label: "75 · 均衡" },
  { value: 85, label: "85 · 高清" },
  { value: 92, label: "92 · 精细" },
];

/** 纯内存棋盘格样式（凸显透明图片与透明画布边缘，零外部图片依赖） */
const CHECKERBOARD_STYLE: React.CSSProperties = {
  backgroundImage:
    "linear-gradient(45deg, rgba(148,163,184,0.16) 25%, transparent 25%), linear-gradient(-45deg, rgba(148,163,184,0.16) 25%, transparent 25%), linear-gradient(45deg, transparent 75%, rgba(148,163,184,0.16) 75%), linear-gradient(-45deg, transparent 75%, rgba(148,163,184,0.16) 75%)",
  backgroundSize: "14px 14px",
  backgroundPosition: "0 0, 0 7px, 7px -7px, -7px 0",
};

/** 预览框最小高度（px） */
const PREVIEW_MIN_HEIGHT = 120;

/** 预览框最大高度（px） */
const PREVIEW_MAX_HEIGHT = 640;

/** 预览框默认宽度（px，与主表单列齐平；受容器 max-w-full 约束不溢出） */
const PREVIEW_DEFAULT_WIDTH = 660;

/** 预览框最小宽度（px） */
const PREVIEW_MIN_WIDTH = 240;

type ResizeAxis = "height" | "width" | "both";

interface ImageMeta {
  format: string;
  width: number;
  height: number;
}

/**
 * 纯内存可拖动缩放的图片预览画框：
 * - 通过原始二进制 IPC 直接在内存构造 Blob ObjectURL，全程不生成任何临时文件；
 * - 同步调用 `zpack image info` 展示真实像素尺寸与魔数格式（HEIC / TIFF 即使无法直绘也能报出精准尺寸）；
 * - 支持拖底边调高、拖右边调宽、拖右下角同步调宽高，双击任意拖拽柄复位默认尺寸。
 */
function ImagePreviewBox({
  path,
  onMetaLoaded,
}: {
  path: string;
  onMetaLoaded?: (meta: ImageMeta | null) => void;
}) {
  const [storedSize, setStoredSize] = useAtom(imagePreviewSizeAtom);
  const contentAlign = useAtomValue(contentAlignAtom);
  const [objectUrl, setObjectUrl] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [meta, setMeta] = useState<ImageMeta | null>(null);
  const [draftSize, setDraftSize] = useState<{ width: number | null; height: number } | null>(null);
  const [activeAxis, setActiveAxis] = useState<ResizeAxis | null>(null);

  const wrapperRef = useRef<HTMLDivElement | null>(null);
  const boxRef = useRef<HTMLDivElement | null>(null);
  const latestDragSizeRef = useRef<{ width: number | null; height: number } | null>(null);
  const dragOriginRef = useRef<{
    axis: ResizeAxis;
    startX: number;
    startY: number;
    startWidth: number;
    startHeight: number;
    maxWidth: number;
    centered: boolean;
  } | null>(null);

  const boxWidth = draftSize ? draftSize.width : storedSize.width;
  const boxHeight = draftSize ? draftSize.height : storedSize.height;

  useEffect(() => {
    if (!path) {
      setObjectUrl(null);
      setMeta(null);
      onMetaLoaded?.(null);
      return;
    }
    let cancelled = false;
    let createdUrl: string | null = null;
    setLoading(true);
    setObjectUrl(null);
    setMeta(null);

    void readImagePreviewBytes(path)
      .then((bytes) => {
        if (cancelled) {
          return;
        }
        const mime = detectPreviewMime(bytes);
        if (mime && bytes.length > 0) {
          const copy = new Uint8Array(bytes.byteLength);
          copy.set(bytes);
          createdUrl = URL.createObjectURL(new Blob([copy], { type: mime }));
          setObjectUrl(createdUrl);
        }
      })
      .catch(() => {})
      .finally(() => {
        if (!cancelled) {
          setLoading(false);
        }
      });

    void runBriefCommand(["image", "info", path])
      .then((reply) => {
        if (cancelled) {
          return;
        }
        if (reply.exit_code === 0 && reply.data) {
          const parsed = JSON.parse(reply.data) as Record<string, unknown>;
          const width = typeof parsed.width === "number" ? parsed.width : 0;
          const height = typeof parsed.height === "number" ? parsed.height : 0;
          const format = typeof parsed.format === "string" ? parsed.format : "";
          if (width > 0 && height > 0) {
            const nextMeta = { format, width, height };
            setMeta(nextMeta);
            onMetaLoaded?.(nextMeta);
            return;
          }
        }
        onMetaLoaded?.(null);
      })
      .catch(() => {
        if (!cancelled) {
          onMetaLoaded?.(null);
        }
      });

    return () => {
      cancelled = true;
      if (createdUrl) {
        URL.revokeObjectURL(createdUrl);
      }
    };
  }, [path, onMetaLoaded]);

  const startResize = (axis: ResizeAxis) => (event: React.PointerEvent<HTMLDivElement>) => {
    event.preventDefault();
    const boxRect = boxRef.current?.getBoundingClientRect();
    const wrapperRect = wrapperRef.current?.getBoundingClientRect();
    if (!boxRect) {
      return;
    }
    event.currentTarget.setPointerCapture(event.pointerId);
    const maxWidth = Math.max(
      PREVIEW_DEFAULT_WIDTH,
      Math.floor(wrapperRect?.width ?? boxRect.width),
    );
    dragOriginRef.current = {
      axis,
      startX: event.clientX,
      startY: event.clientY,
      startWidth: boxRect.width,
      startHeight: boxRect.height,
      maxWidth,
      centered: contentAlign === "center",
    };
    latestDragSizeRef.current = { width: boxWidth, height: boxHeight };
    setActiveAxis(axis);
  };

  const moveResize = (event: React.PointerEvent<HTMLDivElement>) => {
    const origin = dragOriginRef.current;
    if (!origin || event.buttons !== 1) {
      return;
    }
    const prev = latestDragSizeRef.current ?? { width: boxWidth, height: boxHeight };
    let nextWidth = prev.width;
    let nextHeight = prev.height;
    if (origin.axis === "height" || origin.axis === "both") {
      nextHeight = Math.round(
        Math.max(
          PREVIEW_MIN_HEIGHT,
          Math.min(PREVIEW_MAX_HEIGHT, origin.startHeight + (event.clientY - origin.startY)),
        ),
      );
    }
    if (origin.axis === "width" || origin.axis === "both") {
      const widthDeltaScale = origin.centered ? 2 : 1;
      nextWidth = Math.round(
        Math.max(
          PREVIEW_MIN_WIDTH,
          Math.min(
            origin.maxWidth,
            origin.startWidth + (event.clientX - origin.startX) * widthDeltaScale,
          ),
        ),
      );
    }
    const nextSize = { width: nextWidth, height: nextHeight };
    latestDragSizeRef.current = nextSize;
    setDraftSize(nextSize);
  };

  const endResize = () => {
    const committed = latestDragSizeRef.current;
    dragOriginRef.current = null;
    latestDragSizeRef.current = null;
    setDraftSize(null);
    setActiveAxis(null);
    if (committed) {
      setStoredSize(committed);
    }
  };

  const resetSize = () => {
    latestDragSizeRef.current = null;
    setDraftSize(null);
    setStoredSize({ width: null, height: DEFAULT_IMAGE_PREVIEW_HEIGHT });
  };

  const effectiveWidth = boxWidth ?? PREVIEW_DEFAULT_WIDTH;

  return (
    <div ref={wrapperRef} className="w-full">
      <div
        ref={boxRef}
        style={{
          width: `${effectiveWidth}px`,
          maxWidth: "100%",
          height: `${boxHeight}px`,
        }}
        className={cn(
          "group/preview relative flex items-center justify-center overflow-hidden rounded-xl border bg-[var(--surface)] transition-[border-color] duration-120",
          contentAlign === "center" && "mx-auto",
          activeAxis
            ? "select-none border-[var(--primary)] ring-2 ring-[color-mix(in_srgb,var(--primary)_16%,transparent)]"
            : "border-[var(--border)]",
        )}
      >
        <div className="pointer-events-none absolute inset-0" style={CHECKERBOARD_STYLE} />

        <div className="relative z-10 flex h-full w-full items-center justify-center p-3.5 pb-5">
          {objectUrl ? (
            <img
              src={objectUrl}
              alt={displayLeafName(path)}
              draggable={false}
              className="h-full w-full select-none rounded object-contain drop-shadow-[0_2px_8px_rgba(15,23,42,0.16)]"
            />
          ) : loading ? (
            <div className="flex items-center gap-2 text-[12.5px] text-[var(--muted-foreground)]">
              <Loader2 className="h-4 w-4 animate-spin text-[var(--primary)]" />
              正在读取预览…
            </div>
          ) : (
            <div className="flex flex-col items-center gap-1.5 text-[var(--muted-foreground)]">
              <ImageIcon className="h-6 w-6 opacity-60" />
              <span className="text-[12px]">
                {meta ? `${meta.format.toUpperCase()} 格式暂不支持直接缩略图预览` : "暂无缩略图预览"}
              </span>
            </div>
          )}
        </div>

        {/* 图片真实像素尺寸角标（右上角，避开底部与右下拖拽柄） */}
        {meta && (
          <div className="pointer-events-none absolute top-2.5 right-2.5 z-20 rounded-md border border-[var(--border)] bg-[var(--surface)]/92 px-2 py-0.5 font-mono text-[11px] font-medium text-[var(--foreground)] shadow-sm backdrop-blur-sm tabular-nums">
            {meta.width} × {meta.height}
            {meta.format ? ` · ${meta.format.toUpperCase()}` : ""}
          </div>
        )}

        {/* 拖拽缩放中显示的实时预览框尺寸提示 */}
        {activeAxis && (
          <div className="pointer-events-none absolute top-2.5 left-2.5 z-20 rounded-md bg-[var(--foreground)]/82 px-2 py-0.5 font-mono text-[11px] text-[var(--surface)] shadow-sm tabular-nums">
            {Math.round(boxRef.current?.getBoundingClientRect().width ?? effectiveWidth)} × {boxHeight}
          </div>
        )}

        {/* 底部拖拽条：上下调整高度，双击复位 */}
        <div
          role="separator"
          aria-orientation="horizontal"
          aria-label="拖动调整预览框高度"
          title="拖动调整高度，双击复位"
          onPointerDown={startResize("height")}
          onPointerMove={moveResize}
          onPointerUp={endResize}
          onPointerCancel={endResize}
          onDoubleClick={resetSize}
          className="absolute right-5 bottom-0 left-0 z-20 flex h-3.5 cursor-ns-resize items-center justify-center"
        >
          <span
            className={cn(
              "h-1 w-10 rounded-full transition-colors duration-120",
              activeAxis === "height"
                ? "bg-[var(--primary)]"
                : "bg-[var(--border-strong)]/80 group-hover/preview:bg-[var(--muted-foreground)]/55",
            )}
          />
        </div>

        {/* 右侧拖拽条：左右调整宽度，双击复位 */}
        <div
          role="separator"
          aria-orientation="vertical"
          aria-label="拖动调整预览框宽度"
          title="拖动调整宽度，双击复位"
          onPointerDown={startResize("width")}
          onPointerMove={moveResize}
          onPointerUp={endResize}
          onPointerCancel={endResize}
          onDoubleClick={resetSize}
          className="absolute top-0 right-0 bottom-5 z-20 flex w-2.5 cursor-ew-resize items-center justify-center"
        >
          <span
            className={cn(
              "h-8 w-1 rounded-full opacity-0 transition-all duration-120 group-hover/preview:opacity-100",
              activeAxis === "width"
                ? "bg-[var(--primary)] opacity-100"
                : "bg-[var(--border-strong)]/85",
            )}
          />
        </div>

        {/* 右下角斜向拖拽柄：同时自由缩放宽高，双击复位 */}
        <div
          role="separator"
          aria-label="拖动调整预览框大小"
          title="拖动调整大小，双击复位"
          onPointerDown={startResize("both")}
          onPointerMove={moveResize}
          onPointerUp={endResize}
          onPointerCancel={endResize}
          onDoubleClick={resetSize}
          className="absolute right-0 bottom-0 z-30 flex h-5 w-5 cursor-nwse-resize items-end justify-end p-1"
        >
          <svg
            viewBox="0 0 10 10"
            className={cn(
              "h-2.5 w-2.5 transition-colors duration-120",
              activeAxis === "both"
                ? "text-[var(--primary)]"
                : "text-[var(--muted-foreground)]/60 group-hover/preview:text-[var(--foreground)]/75",
            )}
          >
            <path
              d="M9 1L1 9M9 5L5 9"
              stroke="currentColor"
              strokeWidth="1.35"
              strokeLinecap="round"
            />
          </svg>
        </div>
      </div>
    </div>
  );
}

/** 拼装单张图片的体检详情胶囊（含分辨率、色彩模型与 EXIF 方向烘焙提示） */
function buildImageMetaBadge(entry: ImageStudioEntry): string | undefined {
  const parts: string[] = [];
  if (entry.width && entry.height) {
    const hasSwap =
      entry.displayWidth &&
      entry.displayHeight &&
      (entry.displayWidth !== entry.width || entry.displayHeight !== entry.height);
    parts.push(
      hasSwap
        ? `${entry.displayWidth} × ${entry.displayHeight} px（存储 ${entry.width}×${entry.height}）`
        : `${entry.width} × ${entry.height} px`,
    );
  }
  if (entry.format) {
    parts.push(entry.format.toUpperCase());
  }
  if (entry.colorModel) {
    parts.push(entry.colorModel);
  }
  if (entry.orientation > 1) {
    const orientText = describeImageOrientation(entry.orientation);
    parts.push(orientText ? `EXIF ${orientText}（导出自动正向烘焙）` : `EXIF #${entry.orientation}`);
  }
  if (entry.isLivePhoto) {
    parts.push("实况 · 含配对视频");
  }
  return parts.length > 0 ? parts.join(" · ") : undefined;
}

/**
 * 1. 图片转换压缩页：
 * 合并原「图片转换」与「图片压缩」——支持单张/批量图片格式互转（含 HEIC / AVIF 读取）、
 * 可自由拖动缩放的纯内存实时预览、JPG 画质滑杆控制与按目标体积智能二分压缩
 * （非 JPG 源选择 JPG + 目标体积时自动串联转换与压缩两步，一步到位）。
 */
export function ImageStudioPage() {
  const contentAlign = useAtomValue(contentAlignAtom);
  const {
    imageStudioState,
    setImageStudioState,
    addImageStudioPaths,
    launchTask,
    launchTaskPipeline,
    pushToast,
  } = useApp();
  const [defaultParentDir, setDefaultParentDir] = useState("");
  const [customError, setCustomError] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [keepExif, setKeepExif] = useState(false);
  const [extraImageExts, setExtraImageExts] = useState<ImageFormatExt[]>([]);

  const firstPath = imageStudioState.entries[0]?.path ?? "";
  const isJpgOutput = imageStudioState.format === ".jpg";
  const supportsQuality = imageFormatSupportsQuality(imageStudioState.format);
  const supportsTargetSize = imageFormatSupportsTargetSize(imageStudioState.format);
  const effectiveCompressMode: ImageCompressMode =
    imageStudioState.compressMode === "quality"
      ? supportsQuality
        ? "quality"
        : "none"
      : imageStudioState.compressMode === "target-size"
        ? supportsTargetSize
          ? "target-size"
          : "none"
        : "none";

  useEffect(() => {
    if (!firstPath) {
      setDefaultParentDir("");
      return;
    }
    let cancelled = false;
    void resolveParentDir(firstPath).then((dir) => {
      if (!cancelled) {
        setDefaultParentDir(dir ?? "");
      }
    });
    return () => {
      cancelled = true;
    };
  }, [firstPath]);

  useEffect(() => {
    if (effectiveCompressMode !== "target-size" || imageStudioState.target !== "custom") {
      setCustomError("");
      return;
    }
    const raw = imageStudioState.customTarget.trim();
    if (!raw) {
      setCustomError("");
      return;
    }
    let cancelled = false;
    void validateMediaFieldRemote("image-target", raw).then((issue) => {
      if (!cancelled) {
        setCustomError(issue);
      }
    });
    return () => {
      cancelled = true;
    };
  }, [effectiveCompressMode, imageStudioState.target, imageStudioState.customTarget]);

  const handleBrowse = async () => {
    const picked = await pickFiles({
      title: "选择图片（支持多选）",
      multiple: true,
      directory: false,
      filters: IMAGE_DIALOG_FILTERS,
    });
    if (picked.length > 0) {
      await addImageStudioPaths(picked);
    }
  };

  const handlePickOutDir = async () => {
    const picked = await pickFiles({ title: "选择输出位置", multiple: false, directory: true });
    if (picked.length > 0) {
      setImageStudioState((prev) => ({ ...prev, outDirOverride: picked[0] }));
    }
  };

  const handleRemove = (targetPath: string) => {
    setImageStudioState((prev) => ({
      ...prev,
      entries: prev.entries.filter((item) => item.path !== targetPath),
    }));
  };

  const handleClear = () => {
    setImageStudioState((prev) => ({
      ...prev,
      entries: [],
      outDirOverride: "",
    }));
  };

  const totalBytes = useMemo(
    () => imageStudioState.entries.reduce((acc, item) => acc + (item.size ?? 0), 0),
    [imageStudioState.entries],
  );

  const trackedEntries: TrackedEntry[] = useMemo(
    () =>
      imageStudioState.entries.map((item) => ({
        path: item.path,
        isDir: false,
        size: item.size,
        sizing: false,
      })),
    [imageStudioState.entries],
  );

  const inspectingCount = imageStudioState.entries.filter((item) => item.inspecting).length;
  const targetArg =
    imageStudioState.target === "custom"
      ? imageStudioState.customTarget.trim()
      : imageStudioState.target;
  const customMissing =
    effectiveCompressMode === "target-size" &&
    imageStudioState.target === "custom" &&
    targetArg.length === 0;
  const canStart =
    imageStudioState.entries.length > 0 &&
    inspectingCount === 0 &&
    !submitting &&
    !customMissing &&
    !customError;

  const activeStrategySpec =
    IMAGE_STRATEGY_SPECS.find((item) => item.value === imageStudioState.strategy) ??
    IMAGE_STRATEGY_SPECS[0];

  const handleStart = async () => {
    if (!canStart) {
      return;
    }
    setSubmitting(true);
    try {
      const entries = imageStudioState.entries;
      const sources = entries.map((item) => item.path);
      const targetFormatExt = imageStudioState.format;
      const suffixes = entries.map((entry) => {
        if (effectiveCompressMode === "none") {
          return targetFormatExt;
        }
        if (targetFormatExt === ".jpg") {
          return entry.isJpeg === true
            ? `-compressed${imageCompressExtension(entry.path)}`
            : "-compressed.jpg";
        }
        return `-compressed${targetFormatExt}`;
      });
      const outputs = await computeBatchSuffixedOutputs(
        sources,
        suffixes,
        imageStudioState.outDirOverride,
      );
      if (outputs.length !== sources.length) {
        pushToast("error", "无法推导输出路径");
        return;
      }

      const exifFlags = isJpgOutput && keepExif ? ["--keep-exif"] : [];

      for (let idx = 0; idx < entries.length; idx += 1) {
        const entry = entries[idx];
        const outputPath = outputs[idx];
        if (!outputPath) {
          continue;
        }
        const folder = await resolveParentDir(outputPath);

        if (effectiveCompressMode === "none") {
          await launchTask({
            title: displayLeafName(entry.path),
            verb: "转换",
            summarizeKind: "image-convert",
            args: ["image", "convert", entry.path, outputPath, ...exifFlags],
            workingDir: folder,
            folder,
            product: outputPath,
          });
        } else if (effectiveCompressMode === "quality") {
          await launchTask({
            title: displayLeafName(entry.path),
            verb: "压缩",
            summarizeKind: "image-compress",
            args: [
              "image",
              "convert",
              entry.path,
              outputPath,
              "--quality",
              String(imageStudioState.quality),
              ...exifFlags,
            ],
            workingDir: folder,
            folder,
            product: outputPath,
          });
        } else {
          const sameFormatForCompress =
            (targetFormatExt === ".jpg" && entry.isJpeg === true) ||
            (targetFormatExt === ".webp" && entry.format.toLowerCase() === "webp");
          if (!sameFormatForCompress) {
            // 源与目标格式不同时自动串联「先转目标格式 → 再二分压至目标体积」
            await launchTaskPipeline({
              title: displayLeafName(entry.path),
              verb: "转换并压缩",
              summarizeKind: "image-compress",
              steps: [
                ["image", "convert", entry.path, outputPath, "--quality", "95", ...exifFlags],
                [
                  "image",
                  "compress",
                  outputPath,
                  "--target-size",
                  targetArg,
                  "--priority",
                  imageStudioState.strategy,
                  "--output",
                  outputPath,
                  ...exifFlags,
                ],
              ],
              workingDir: folder,
              folder,
              product: outputPath,
              partialOutput: outputPath,
            });
          } else {
            await launchTask({
              title: displayLeafName(entry.path),
              verb: "压缩",
              summarizeKind: "image-compress",
              args: [
                "image",
                "compress",
                entry.path,
                "--target-size",
                targetArg,
                "--priority",
                imageStudioState.strategy,
                "--output",
                outputPath,
                ...exifFlags,
              ],
              workingDir: folder,
              folder,
              product: outputPath,
            });
          }
        }

        // 一源多格式同步导出
        if (extraImageExts.length > 0) {
          const extraOutputs = await computeMultiProfileOutputs(
            entry.path,
            extraImageExts,
            imageStudioState.outDirOverride,
          );
          for (let extIdx = 0; extIdx < extraImageExts.length; extIdx += 1) {
            const extraOut = extraOutputs[extIdx];
            if (!extraOut) continue;
            const extraFolder = await resolveParentDir(extraOut);
            const extraExif = extraImageExts[extIdx] === ".jpg" && keepExif ? ["--keep-exif"] : [];
            await launchTask({
              title: `${displayLeafName(entry.path)} (${extraImageExts[extIdx].slice(1).toUpperCase()})`,
              verb: "多格式导出",
              summarizeKind: "image-convert",
              args: ["image", "convert", entry.path, extraOut, ...extraExif],
              workingDir: extraFolder,
              folder: extraFolder,
              product: extraOut,
              navigateToTasks: false,
            });
          }
        }
      }
    } finally {
      setSubmitting(false);
    }
  };

  if (imageStudioState.entries.length === 0) {
    return (
      <EmptyDropHero
        title="拖入图片转换格式或压缩体积"
        description="支持单张/批量互转 PNG / JPG / WebP / AVIF / BMP / TIFF / GIF / ICO / TGA / PCX（可读 HEIC），支持动画 GIF 保留、有损 WebP/AVIF、EXIF 保留与一源多格式导出"
        fileLabel="选择图片…"
        onPickFiles={handleBrowse}
      />
    );
  }

  const singleEntry =
    imageStudioState.entries.length === 1 ? imageStudioState.entries[0] : null;
  const singleMetaBadge = singleEntry ? buildImageMetaBadge(singleEntry) : undefined;
  const rotatedBatchCount = imageStudioState.entries.filter((item) => item.orientation > 1).length;
  const count = imageStudioState.entries.length;
  const formatUpper = imageStudioState.format.slice(1).toUpperCase();

  const ctaLabel = (() => {
    if (inspectingCount > 0) {
      return "识别格式中…";
    }
    if (customMissing) {
      return "请填写目标体积";
    }
    if (effectiveCompressMode === "none") {
      return count > 1 ? `转换 ${count} 张为 ${formatUpper}` : `转换为 ${formatUpper}`;
    }
    if (effectiveCompressMode === "quality") {
      return count > 1 ? `按画质导出 ${count} 张` : `按画质 ${imageStudioState.quality} 导出`;
    }
    return count > 1 ? `压缩 ${count} 张至 ${targetArg} 内` : `压缩至 ${targetArg} 内`;
  })();

  const columnClass = cn("w-full max-w-[660px]", contentAlign === "center" && "mx-auto");

  return (
    <div className="w-full pb-10">
      <div className={cn(columnClass, "flex flex-wrap items-center justify-between gap-2 pt-1 pb-1")}>
        <span className="text-[13px] text-[var(--muted-foreground)]">
          已选{" "}
          <span className="font-medium text-[var(--foreground)] tabular-nums">{count}</span> 张 ·{" "}
          <span className="font-mono text-[var(--foreground)] tabular-nums">
            {humanSize(totalBytes)}
          </span>
        </span>
        <FilePickActions size="sm" fileLabel="添加图片…" onPickFiles={handleBrowse} />
      </div>

      <div className="mt-3 space-y-2.5">
        {singleEntry ? (
          <>
            <ImagePreviewBox path={singleEntry.path} />
            <div className={columnClass}>
              <SingleFileCard
                path={singleEntry.path}
                sizeBytes={singleEntry.size}
                metaBadge={singleMetaBadge}
                onClear={handleClear}
              />
            </div>
          </>
        ) : (
          <div className={columnClass}>
            <FileListCard entries={trackedEntries} onRemove={handleRemove} />
            {rotatedBatchCount > 0 && (
              <p className="mt-1.5 text-[11.5px] text-[var(--muted-foreground)]">
                检测到 {rotatedBatchCount} 张图片带有 EXIF 方向旋转标记，导出时将自动烘焙为观看态正向像素
              </p>
            )}
          </div>
        )}
      </div>

      <div className={cn(columnClass, "mt-5 space-y-1")}>
        <OpenSettingRow label="输出格式" hint="目标图片格式">
          <SegmentedControl<ImageFormatExt>
            ariaLabel="输出图片格式"
            value={imageStudioState.format}
            options={IMAGE_FORMAT_OPTIONS}
            onChange={(format) => setImageStudioState((prev) => ({ ...prev, format }))}
          />
        </OpenSettingRow>

        <OpenSettingRow
          label="压缩方式"
          hint={
            supportsTargetSize
              ? `${formatUpper} 支持原画转换、控画质或控目标体积`
              : supportsQuality
                ? `${formatUpper} 支持按画质调节压缩比`
                : `${formatUpper} 为无损格式`
          }
        >
          <SegmentedControl<ImageCompressMode>
            ariaLabel="压缩方式"
            value={effectiveCompressMode}
            options={IMAGE_COMPRESS_MODE_OPTIONS.map((item) => ({
              ...item,
              disabled:
                (item.value === "quality" && !supportsQuality) ||
                (item.value === "target-size" && !supportsTargetSize),
            }))}
            onChange={(compressMode) => setImageStudioState((prev) => ({ ...prev, compressMode }))}
          />
        </OpenSettingRow>

        {effectiveCompressMode === "quality" && (
          <OpenSettingRow label="导出画质" hint="数值越高越清晰" alignTop>
            <div className="space-y-2">
              <div className="flex items-center gap-3">
                <Slider
                  value={imageStudioState.quality}
                  min={10}
                  max={100}
                  step={1}
                  ariaLabel="JPG 导出画质"
                  className="max-w-[280px] flex-1"
                  onChange={(quality) => setImageStudioState((prev) => ({ ...prev, quality }))}
                />
                <span className="inline-flex h-7 min-w-[44px] items-center justify-center rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2 font-mono text-[12.5px] font-semibold tabular-nums text-[var(--foreground)]">
                  {imageStudioState.quality}
                </span>
              </div>
              <div className="flex flex-wrap items-center gap-1.5">
                {IMAGE_QUALITY_CHIPS.map((chip) => {
                  const active = imageStudioState.quality === chip.value;
                  return (
                    <button
                      key={chip.value}
                      type="button"
                      onClick={() =>
                        setImageStudioState((prev) => ({ ...prev, quality: chip.value }))
                      }
                      className={cn(
                        "h-6 cursor-pointer rounded-md border px-2 text-[11.5px] transition-colors",
                        active
                          ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_11%,var(--surface))] font-medium text-[var(--primary)]"
                          : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:border-[var(--border-strong)] hover:text-[var(--foreground)]",
                      )}
                    >
                      {chip.label}
                    </button>
                  );
                })}
              </div>
            </div>
          </OpenSettingRow>
        )}

        {effectiveCompressMode === "target-size" && (
          <>
            <OpenSettingRow label="目标体积" hint="压到多大以内" alignTop>
              <div className="space-y-2">
                <div className="flex flex-wrap items-center gap-2.5">
                  <SegmentedControl<ImageTargetPreset>
                    ariaLabel="目标体积"
                    value={imageStudioState.target}
                    options={IMAGE_TARGET_OPTIONS}
                    onChange={(target) => setImageStudioState((prev) => ({ ...prev, target }))}
                  />
                  {imageStudioState.target === "custom" && (
                    <input
                      type="text"
                      value={imageStudioState.customTarget}
                      onChange={(event) =>
                        setImageStudioState((prev) => ({
                          ...prev,
                          customTarget: event.target.value,
                        }))
                      }
                      placeholder="如 300KB / 2MB"
                      aria-label="自定义目标体积"
                      className="h-8.5 w-[156px] rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 font-mono text-[12.5px] text-[var(--foreground)] placeholder:font-sans placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none"
                    />
                  )}
                </div>
                {customError && <p className="text-[12px] text-[var(--danger)]">{customError}</p>}
              </div>
            </OpenSettingRow>

            <OpenSettingRow label="压缩策略" hint="先权衡哪一项" alignTop>
              <div className="space-y-1.5">
                <SegmentedControl<ImageCompressStrategy>
                  ariaLabel="压缩策略"
                  value={imageStudioState.strategy}
                  options={IMAGE_STRATEGY_SPECS.map((item) => ({
                    value: item.value,
                    label: item.label,
                  }))}
                  onChange={(strategy) => setImageStudioState((prev) => ({ ...prev, strategy }))}
                />
                <p className="text-[11.5px] leading-snug text-[var(--muted-foreground)]">
                  {activeStrategySpec.hint}
                </p>
              </div>
            </OpenSettingRow>
          </>
        )}

        {isJpgOutput && (
          <OpenSettingRow label="拍摄元数据" hint="保留相机/时间/GPS EXIF，并自动校正方向防二次旋转">
            <SegmentedControl<"strip" | "keep">
              ariaLabel="EXIF 保留策略"
              value={keepExif ? "keep" : "strip"}
              options={[
                { value: "strip", label: "清除 EXIF（更隐私轻巧）" },
                { value: "keep", label: "保留 EXIF" },
              ]}
              onChange={(mode) => setKeepExif(mode === "keep")}
            />
          </OpenSettingRow>
        )}

        <OpenSettingRow label="一源多格式" hint="同步额外导出多种图片格式" alignTop>
          <div className="flex flex-wrap gap-1.5">
            {([".png", ".jpg", ".webp", ".avif", ".ico"] as ImageFormatExt[]).map((ext) => {
              const active = extraImageExts.includes(ext);
              return (
                <button
                  key={ext}
                  type="button"
                  onClick={() =>
                    setExtraImageExts((prev) =>
                      active ? prev.filter((item) => item !== ext) : [...prev, ext],
                    )
                  }
                  className={cn(
                    "h-7 cursor-pointer rounded-md border px-2.5 font-mono text-[11.5px] transition-colors",
                    active
                      ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_11%,var(--surface))] font-medium text-[var(--primary)]"
                      : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:text-[var(--foreground)]",
                  )}
                >
                  + {ext.slice(1).toUpperCase()}
                </button>
              );
            })}
          </div>
        </OpenSettingRow>

        <OpenSettingRow label="输出位置" hint="默认源文件旁" alignTop>
          <OutputDirField
            value={imageStudioState.outDirOverride}
            onChange={(outDirOverride) =>
              setImageStudioState((prev) => ({ ...prev, outDirOverride }))
            }
            onPickDir={handlePickOutDir}
            defaultDir={defaultParentDir}
          />
        </OpenSettingRow>
      </div>

      <div className={cn(columnClass, "mt-6 flex items-center gap-2.5")}>
        <Button variant="danger-outline" size="lg" onClick={handleClear}>
          清空
        </Button>
        <Button variant="primary" size="lg" disabled={!canStart} onClick={() => void handleStart()}>
          {extraImageExts.length > 0 ? `${ctaLabel} + ${extraImageExts.length} 格式` : ctaLabel}
        </Button>
      </div>
    </div>
  );
}

/** 独立图片工具页共用壳：独立多图槽位 + 拖入实时预览与 image info 体检 */
function StandaloneImageToolPage({
  toolKey,
  emptyTitle,
  emptyDescription,
  fileLabel = "选择图片…",
  dialogTitle = "选择图片（支持多选）",
  dialogFilters = IMAGE_DIALOG_FILTERS,
  renderPanel,
}: {
  toolKey: ImageToolKey;
  emptyTitle: string;
  emptyDescription: string;
  fileLabel?: string;
  dialogTitle?: string;
  dialogFilters?: FileDialogFilter[];
  renderPanel: (props: {
    entries: ImageStudioEntry[];
    outDirOverride: string;
    defaultParentDir: string;
    onChangeOutDir: (dir: string) => void;
    onPickOutDir: () => void;
  }) => React.ReactNode;
}) {
  const contentAlign = useAtomValue(contentAlignAtom);
  const { imageToolSlots, setImageToolSlots, addImagePathsForTool } = useApp();
  const slot = imageToolSlots[toolKey];
  const [defaultParentDir, setDefaultParentDir] = useState("");
  const firstPath = slot.entries[0]?.path ?? "";

  useEffect(() => {
    if (!firstPath) {
      setDefaultParentDir("");
      return;
    }
    let cancelled = false;
    void resolveParentDir(firstPath).then((dir) => {
      if (!cancelled) {
        setDefaultParentDir(dir ?? "");
      }
    });
    return () => {
      cancelled = true;
    };
  }, [firstPath]);

  const handleBrowse = async () => {
    const picked = await pickFiles({
      title: dialogTitle,
      multiple: true,
      directory: false,
      filters: dialogFilters,
    });
    if (picked.length > 0) {
      await addImagePathsForTool(toolKey, picked);
    }
  };

  const handlePickOutDir = async () => {
    const picked = await pickFiles({ title: "选择输出位置", multiple: false, directory: true });
    if (picked.length > 0) {
      setImageToolSlots((prev) => ({
        ...prev,
        [toolKey]: { ...prev[toolKey], outDirOverride: picked[0] },
      }));
    }
  };

  const handleRemove = (targetPath: string) => {
    setImageToolSlots((prev) => ({
      ...prev,
      [toolKey]: {
        ...prev[toolKey],
        entries: prev[toolKey].entries.filter((item) => item.path !== targetPath),
      },
    }));
  };

  const handleMove = (fromIdx: number, toIdx: number) => {
    setImageToolSlots((prev) => {
      const list = prev[toolKey].entries;
      if (fromIdx < 0 || toIdx < 0 || fromIdx >= list.length || toIdx >= list.length || fromIdx === toIdx) {
        return prev;
      }
      const next = [...list];
      const [moved] = next.splice(fromIdx, 1);
      next.splice(toIdx, 0, moved);
      return {
        ...prev,
        [toolKey]: { ...prev[toolKey], entries: next },
      };
    });
  };

  const handleClear = () => {
    setImageToolSlots((prev) => ({
      ...prev,
      [toolKey]: { entries: [], outDirOverride: "" },
    }));
  };

  const totalBytes = useMemo(
    () => slot.entries.reduce((acc, item) => acc + (item.size ?? 0), 0),
    [slot.entries],
  );

  const trackedEntries: TrackedEntry[] = useMemo(
    () =>
      slot.entries.map((item) => ({
        path: item.path,
        isDir: false,
        size: item.size,
        sizing: false,
      })),
    [slot.entries],
  );

  if (slot.entries.length === 0) {
    return (
      <EmptyDropHero
        title={emptyTitle}
        description={emptyDescription}
        fileLabel={fileLabel}
        onPickFiles={handleBrowse}
      />
    );
  }

  const singleEntry = slot.entries.length === 1 ? slot.entries[0] : null;
  const singleMetaBadge = singleEntry ? buildImageMetaBadge(singleEntry) : undefined;
  const rotatedBatchCount = slot.entries.filter((item) => item.orientation > 1).length;
  const columnClass = cn("w-full max-w-[660px]", contentAlign === "center" && "mx-auto");

  return (
    <div className="w-full pb-10">
      <div className={cn(columnClass, "flex flex-wrap items-center justify-between gap-2 pt-1 pb-1")}>
        <span className="text-[13px] text-[var(--muted-foreground)]">
          已选{" "}
          <span className="font-medium text-[var(--foreground)] tabular-nums">
            {slot.entries.length}
          </span>{" "}
          张 ·{" "}
          <span className="font-mono text-[var(--foreground)] tabular-nums">
            {humanSize(totalBytes)}
          </span>
        </span>
        <div className="flex items-center gap-1.5">
          <FilePickActions size="sm" fileLabel="添加图片…" onPickFiles={handleBrowse} />
          <Button variant="ghost" size="sm" onClick={handleClear}>
            清空
          </Button>
        </div>
      </div>

      <div className="mt-3 space-y-2.5">
        {singleEntry ? (
          <>
            <ImagePreviewBox path={singleEntry.path} />
            <div className={columnClass}>
              <SingleFileCard
                path={singleEntry.path}
                sizeBytes={singleEntry.size}
                metaBadge={singleMetaBadge}
                onClear={handleClear}
              />
            </div>
          </>
        ) : (
          <div className={columnClass}>
            <FileListCard
              entries={trackedEntries}
              onRemove={handleRemove}
              onMove={toolKey === "image-merge" ? handleMove : undefined}
            />
            {rotatedBatchCount > 0 && (
              <p className="mt-1.5 text-[11.5px] text-[var(--muted-foreground)]">
                检测到 {rotatedBatchCount} 张图片带有 EXIF 方向旋转标记，处理时将自动按观看态正向展开
              </p>
            )}
          </div>
        )}
      </div>

      <div className={cn(columnClass, "mt-5")}>
        {renderPanel({
          entries: slot.entries,
          outDirOverride: slot.outDirOverride,
          defaultParentDir,
          onChangeOutDir: (outDirOverride) =>
            setImageToolSlots((prev) => ({
              ...prev,
              [toolKey]: { ...prev[toolKey], outDirOverride },
            })),
          onPickOutDir: handlePickOutDir,
        })}
      </div>
    </div>
  );
}

/** 2. 图片缩放页 */
export function ImageResizePage() {
  return (
    <StandaloneImageToolPage
      toolKey="image-resize"
      emptyTitle="拖入图片调整尺寸"
      emptyDescription="支持按像素或物理印刷单位（mm / cm / in + PPI）等比或强制精确缩放，自动保留动画 GIF"
      renderPanel={(props) => <ImageResizePanel {...props} />}
    />
  );
}

/** 3. 图片旋转翻转页 */
export function ImageRotatePage() {
  return (
    <StandaloneImageToolPage
      toolKey="image-rotate"
      emptyTitle="拖入图片旋转或镜像翻转"
      emptyDescription="支持批量左转 90°、右转 90°、倒置 180°、左右镜像与上下翻转"
      renderPanel={(props) => <ImageRotatePanel {...props} />}
    />
  );
}

/** 4. 图片裁切页 */
export function ImageCropPage() {
  return (
    <StandaloneImageToolPage
      toolKey="image-crop"
      emptyTitle="拖入图片裁切画面"
      emptyDescription="按像素起点坐标与宽高批量精确裁剪图片区域"
      renderPanel={(props) => <ImageCropPanel {...props} />}
    />
  );
}

/** 5. 图片水印页 */
export function ImageWatermarkPage() {
  return (
    <StandaloneImageToolPage
      toolKey="image-watermark"
      emptyTitle="拖入图片添加文字或 Logo 水印"
      emptyDescription="支持抗锯齿中文文字与透明 PNG 图片水印，提供九宫格定位、斜角全图平铺、透明度与比例调节"
      renderPanel={(props) => <ImageWatermarkPanel {...props} />}
    />
  );
}

/** 6. 图片调色页 */
export function ImageFilterPage() {
  return (
    <StandaloneImageToolPage
      toolKey="image-filter"
      emptyTitle="拖入图片应用滤镜与调色"
      emptyDescription="支持黑白灰度、怀旧棕褐、反色底片以及亮度、对比度、饱和度、色相、高斯模糊与锐化批量调色"
      renderPanel={(props) => <ImageFilterPanel {...props} />}
    />
  );
}

/** 4. 长图拼接页 */
export function ImageMergePage() {
  return (
    <StandaloneImageToolPage
      toolKey="image-merge"
      emptyTitle="拖入多张图片拼接长图"
      emptyDescription="支持纵向长图与横向拼接，可自由设置像素间距，导出 PNG / JPG / WebP"
      renderPanel={(props) => <ImageMergePanel {...props} />}
    />
  );
}

/** 5. 实况照片页 */
export function ImageLivePhotoPage() {
  return (
    <StandaloneImageToolPage
      toolKey="image-livephoto"
      emptyTitle="拖入实况照片提取动态视频"
      emptyDescription="自动识别 HEIC 实况照片同目录配对的 .MOV / .mp4 动态短片，支持批量提取保存为 video_ 前缀副本"
      fileLabel="选择实况照片…"
      dialogTitle="选择 HEIC 实况照片（支持多选）"
      dialogFilters={LIVEPHOTO_DIALOG_FILTERS}
      renderPanel={(props) => <ImageLivePhotoPanel {...props} />}
    />
  );
}

/** 拼装最终文件名（自动剥离重复扩展名并附带当前输出格式后缀） */
function buildFinalBlankImageName(rawStem: string, format: ImageFormatExt): string {
  const cleaned = rawStem.replace(/[\r\n]/g, "").trim();
  const base = cleaned || "空白图";
  const lower = base.toLowerCase();
  const knownExts = [".png", ".jpg", ".jpeg", ".webp", ".bmp", ".tiff", ".tif", ".gif", ".ico", ".tga"];
  const matchedExt = knownExts.find((ext) => lower.endsWith(ext) && base.length > ext.length);
  const stem = matchedExt ? base.slice(0, base.length - matchedExt.length) : base;
  return `${stem}${format}`;
}

/** 解析正实数输入（非法或非正数返回 null） */
function parsePositiveDimension(text: string): number | null {
  const trimmed = text.trim();
  if (!trimmed) {
    return null;
  }
  const value = Number(trimmed);
  return Number.isFinite(value) && value > 0 ? value : null;
}

/** 预览卡片中的微型等比画布轮廓图标 */
function PresetRatioGlyph({
  width,
  height,
  active,
}: {
  width: number;
  height: number;
  active: boolean;
}) {
  const ratio = Math.max(0.45, Math.min(2.2, width / height));
  const glyphWidth = ratio >= 1 ? 18 : Math.max(10, Math.round(18 * ratio));
  const glyphHeight = ratio >= 1 ? Math.max(10, Math.round(18 / ratio)) : 18;
  return (
    <span className="flex h-5 w-5 shrink-0 items-center justify-center">
      <span
        style={{ width: `${glyphWidth}px`, height: `${glyphHeight}px` }}
        className={cn(
          "rounded-[2.5px] border transition-all duration-150",
          active
            ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_18%,var(--surface))]"
            : "border-[var(--border-strong)] bg-[var(--bg)]",
        )}
      />
    </span>
  );
}

/** 方向图标（竖版 / 横版小矩形） */
function OrientationGlyph({ orientation }: { orientation: NewImageOrientation }) {
  return (
    <span
      className={cn(
        "inline-block rounded-[2px] border border-current",
        orientation === "portrait" ? "h-3 w-2" : "h-2 w-3",
      )}
    />
  );
}

/** 新建图片画布工作室：纸张印刷（A3/A4/A5/A6/B4/B5/Letter/Legal 横竖）、屏幕社媒、证件照片、自定义单位与实时像素换算 */
export function ImageNewPage() {
  const { imageNewState, setImageNewState, launchTask, pushToast } = useApp();
  const [desktopDir, setDesktopDir] = useState("");
  const [sizeError, setSizeError] = useState("");
  const [colorError, setColorError] = useState("");
  const [ppiError, setPpiError] = useState("");
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    let cancelled = false;
    void resolveDesktopDir().then((dir) => {
      if (!cancelled) {
        setDesktopDir(dir);
      }
    });
    return () => {
      cancelled = true;
    };
  }, []);

  const isPixelUnit = imageNewState.unit === "px";
  const effectivePpiText = isPixelUnit
    ? ""
    : imageNewState.ppiMode === "custom"
      ? imageNewState.customPpi.trim()
      : imageNewState.ppiMode;
  const effectivePpiNum = (() => {
    if (isPixelUnit) {
      return 300;
    }
    const parsed = Number.parseInt(effectivePpiText, 10);
    return Number.isFinite(parsed) && parsed > 0 ? parsed : 300;
  })();

  const widthNum = parsePositiveDimension(imageNewState.width);
  const heightNum = parsePositiveDimension(imageNewState.height);
  const sizeArg = buildNewImageSizeArg(
    imageNewState.width,
    imageNewState.height,
    imageNewState.unit,
  );
  const computedPixels =
    widthNum && heightNum
      ? computeCanvasPixels(widthNum, heightNum, imageNewState.unit, effectivePpiNum)
      : null;
  const exceedsMaxSide = Boolean(
    computedPixels &&
      (computedPixels.widthPx > NEW_IMAGE_MAX_SIDE_PX ||
        computedPixels.heightPx > NEW_IMAGE_MAX_SIDE_PX),
  );

  const supportsAlpha = imageFormatSupportsAlpha(imageNewState.format);
  const effectiveColor =
    !supportsAlpha &&
    (!imageNewState.color.trim() || imageNewState.color.trim().toLowerCase() === "transparent")
      ? "#FFFFFF"
      : imageNewState.color;
  const finalFileName = buildFinalBlankImageName(imageNewState.fileStem, imageNewState.format);

  useEffect(() => {
    if (!sizeArg) {
      setSizeError("");
      return;
    }
    let cancelled = false;
    void validateMediaFieldRemote("image-size", sizeArg).then((issue) => {
      if (!cancelled) {
        setSizeError(issue);
      }
    });
    return () => {
      cancelled = true;
    };
  }, [sizeArg]);

  useEffect(() => {
    let cancelled = false;
    void validateMediaFieldRemote("image-color", effectiveColor).then((issue) => {
      if (!cancelled) {
        setColorError(issue);
      }
    });
    return () => {
      cancelled = true;
    };
  }, [effectiveColor]);

  useEffect(() => {
    if (isPixelUnit || imageNewState.ppiMode !== "custom") {
      setPpiError("");
      return;
    }
    const raw = imageNewState.customPpi.trim();
    if (!raw) {
      setPpiError("");
      return;
    }
    let cancelled = false;
    void validateMediaFieldRemote("image-ppi", raw).then((issue) => {
      if (!cancelled) {
        setPpiError(issue);
      }
    });
    return () => {
      cancelled = true;
    };
  }, [isPixelUnit, imageNewState.ppiMode, imageNewState.customPpi]);

  const currentOrientation: NewImageOrientation =
    widthNum && heightNum && widthNum > heightNum ? "landscape" : "portrait";
  const isSquareCanvas = Boolean(widthNum && heightNum && Math.abs(widthNum - heightNum) < 0.01);

  const matchedPreset = useMemo(
    () =>
      widthNum && heightNum
        ? findMatchingCanvasPreset(widthNum, heightNum, imageNewState.unit)
        : null,
    [widthNum, heightNum, imageNewState.unit],
  );

  const visiblePresets = useMemo(
    () =>
      NEW_IMAGE_CANVAS_PRESETS.filter((item) => item.category === imageNewState.presetCategory),
    [imageNewState.presetCategory],
  );

  const handleSelectPreset = (preset: NewImageCanvasPreset) => {
    const useLandscape =
      preset.followOrientation && preset.width !== preset.height && currentOrientation === "landscape";
    const nextWidth = useLandscape ? preset.height : preset.width;
    const nextHeight = useLandscape ? preset.width : preset.height;
    setImageNewState((prev) => ({
      ...prev,
      width: formatDimensionNumber(nextWidth, preset.unit),
      height: formatDimensionNumber(nextHeight, preset.unit),
      unit: preset.unit,
    }));
  };

  const handleChangeOrientation = (targetOrientation: NewImageOrientation) => {
    if (!widthNum || !heightNum || isSquareCanvas || targetOrientation === currentOrientation) {
      return;
    }
    setImageNewState((prev) => ({
      ...prev,
      width: prev.height,
      height: prev.width,
    }));
  };

  const handleSwapSides = () => {
    setImageNewState((prev) => ({
      ...prev,
      width: prev.height,
      height: prev.width,
    }));
  };

  const handleChangeUnit = (nextUnit: NewImageUnit) => {
    setImageNewState((prev) => {
      if (prev.unit === nextUnit) {
        return prev;
      }
      const prevW = parsePositiveDimension(prev.width);
      const prevH = parsePositiveDimension(prev.height);
      if (!prevW || !prevH) {
        return { ...prev, unit: nextUnit };
      }
      const ppi =
        prev.ppiMode === "custom"
          ? Number.parseInt(prev.customPpi.trim(), 10) || 300
          : Number.parseInt(prev.ppiMode, 10) || 300;
      const convertedW = convertDimensionValue(prevW, prev.unit, nextUnit, ppi);
      const convertedH = convertDimensionValue(prevH, prev.unit, nextUnit, ppi);
      return {
        ...prev,
        unit: nextUnit,
        width: formatDimensionNumber(convertedW, nextUnit),
        height: formatDimensionNumber(convertedH, nextUnit),
      };
    });
  };

  const handleChangeFormat = (nextFormat: ImageFormatExt) => {
    setImageNewState((prev) => {
      const nextSupportsAlpha = imageFormatSupportsAlpha(nextFormat);
      const isCurrentlyTransparent =
        !prev.color.trim() || prev.color.trim().toLowerCase() === "transparent";
      return {
        ...prev,
        format: nextFormat,
        color: !nextSupportsAlpha && isCurrentlyTransparent ? "#FFFFFF" : prev.color,
      };
    });
  };

  const handlePickOutDir = async () => {
    const picked = await pickFiles({ title: "选择输出位置", multiple: false, directory: true });
    if (picked.length > 0) {
      setImageNewState((prev) => ({ ...prev, outDirOverride: picked[0] }));
    }
  };

  const dimensionsInvalid = !widthNum || !heightNum;
  const customPpiMissing =
    !isPixelUnit && imageNewState.ppiMode === "custom" && imageNewState.customPpi.trim().length === 0;
  const canCreate =
    !submitting &&
    !dimensionsInvalid &&
    !sizeError &&
    !exceedsMaxSide &&
    !colorError &&
    !ppiError &&
    !customPpiMissing;

  const handleCreate = async () => {
    if (!canCreate) {
      return;
    }
    setSubmitting(true);
    try {
      const outputPath = await computeNewImageOutput(finalFileName, imageNewState.outDirOverride);
      if (!outputPath) {
        pushToast("error", "无法推导输出路径");
        return;
      }
      const args: string[] = ["image", "new", outputPath, sizeArg];
      const colorArg = effectiveColor.trim();
      if (colorArg) {
        args.push("--color", colorArg);
      }
      if (!isPixelUnit && effectivePpiText) {
        args.push("--ppi", effectivePpiText);
      }
      const folder = await resolveParentDir(outputPath);
      await launchTask({
        title: displayLeafName(outputPath),
        verb: "生成",
        summarizeKind: "image-new",
        args,
        workingDir: folder,
        folder,
        product: outputPath,
      });
    } finally {
      setSubmitting(false);
    }
  };

  const previewColor = colorError ? null : resolvePreviewCssColor(effectiveColor);
  const previewRatio =
    widthNum && heightNum ? Math.max(0.28, Math.min(3.6, widthNum / heightNum)) : 210 / 297;
  const maxStageWidth = 104;
  const maxStageHeight = 76;
  const previewBoxWidth =
    previewRatio >= maxStageWidth / maxStageHeight
      ? maxStageWidth
      : Math.max(24, Math.round(maxStageHeight * previewRatio));
  const previewBoxHeight =
    previewRatio >= maxStageWidth / maxStageHeight
      ? Math.max(24, Math.round(maxStageWidth / previewRatio))
      : maxStageHeight;

  const presetBadgeLabel = (() => {
    if (!matchedPreset) {
      return isSquareCanvas ? "自定义 · 正方形" : currentOrientation === "landscape" ? "自定义 · 横版" : "自定义 · 竖版";
    }
    if (matchedPreset.preset.width === matchedPreset.preset.height) {
      return matchedPreset.preset.label;
    }
    return `${matchedPreset.preset.label} · ${currentOrientation === "landscape" ? "横版" : "竖版"}`;
  })();

  const isTransparentFill =
    !effectiveColor.trim() || effectiveColor.trim().toLowerCase() === "transparent";

  return (
    <PageContainer size="lg">
      {/* 顶部实时画布预览卡 */}
      <div className="flex items-center gap-4 rounded-xl border border-[var(--border)] bg-[var(--surface)] px-4 py-3.5 shadow-[0_1px_2px_rgba(15,23,42,0.03)]">
        <div className="flex h-[94px] w-[124px] shrink-0 items-center justify-center rounded-lg border border-[var(--border)]/80 bg-[var(--bg)]/80 p-2">
          <div
            style={{
              width: `${previewBoxWidth}px`,
              height: `${previewBoxHeight}px`,
            }}
            className="relative overflow-hidden rounded-[4px] bg-white shadow-[0_2px_8px_rgba(15,23,42,0.10)] transition-all duration-150 dark:bg-[#2a3441]"
          >
            <div className="absolute inset-0" style={CHECKERBOARD_STYLE} />
            {previewColor && (
              <div className="absolute inset-0" style={{ backgroundColor: previewColor }} />
            )}
            <div className="pointer-events-none absolute inset-0 rounded-[4px] shadow-[inset_0_0_0_1px_rgba(15,23,42,0.16)] dark:shadow-[inset_0_0_0_1px_rgba(255,255,255,0.18)]" />
          </div>
        </div>

        <div className="min-w-0 flex-1 space-y-2">
          <div className="flex flex-wrap items-center gap-2">
            <span className="truncate text-[14px] font-semibold text-[var(--foreground)]">
              {finalFileName}
            </span>
            <span className="inline-flex items-center rounded-md bg-[var(--surface-hover)] px-2 py-0.5 text-[11.5px] font-medium text-[var(--muted-foreground)]">
              {presetBadgeLabel}
            </span>
          </div>

          <div className="flex flex-wrap items-center gap-1.5">
            {computedPixels ? (
              <span
                className={cn(
                  "inline-flex items-center rounded-md px-2 py-0.5 font-mono text-[11.5px] font-medium tabular-nums",
                  exceedsMaxSide
                    ? "bg-[color-mix(in_srgb,var(--danger)_12%,transparent)] text-[var(--danger)]"
                    : "bg-[color-mix(in_srgb,var(--primary)_11%,transparent)] text-[var(--primary)]",
                )}
              >
                {computedPixels.widthPx} × {computedPixels.heightPx} px
              </span>
            ) : (
              <span className="inline-flex items-center rounded-md bg-[var(--surface-hover)] px-2 py-0.5 text-[11.5px] text-[var(--muted-foreground)]">
                待填写有效宽高
              </span>
            )}

            {!isPixelUnit && widthNum && heightNum && (
              <span className="inline-flex items-center rounded-md bg-[var(--surface-hover)] px-2 py-0.5 font-mono text-[11px] tabular-nums text-[var(--foreground)]/80">
                {imageNewState.width.trim()} × {imageNewState.height.trim()} {imageNewState.unit} ·{" "}
                {effectivePpiNum} PPI
              </span>
            )}

            <span className="inline-flex items-center gap-1.5 rounded-md bg-[var(--surface-hover)] px-2 py-0.5 font-mono text-[11px] text-[var(--foreground)]/80">
              <span className="relative h-2.5 w-2.5 overflow-hidden rounded-[2px] bg-white dark:bg-[#2a3441]">
                <span className="absolute inset-0" style={CHECKERBOARD_STYLE} />
                {!isTransparentFill && previewColor && (
                  <span className="absolute inset-0" style={{ backgroundColor: previewColor }} />
                )}
                <span className="pointer-events-none absolute inset-0 rounded-[2px] shadow-[inset_0_0_0_1px_rgba(15,23,42,0.16)] dark:shadow-[inset_0_0_0_1px_rgba(255,255,255,0.18)]" />
              </span>
              {isTransparentFill ? "透明" : effectiveColor.trim()}
            </span>

            <span className="inline-flex items-center rounded-md bg-[var(--surface-hover)] px-2 py-0.5 font-mono text-[11px] text-[var(--foreground)]/80">
              {imageNewState.format.slice(1).toUpperCase()}
            </span>
          </div>
        </div>
      </div>

      {/* 画布预设区：分类切换 + 竖/横方向 + 8 格卡片 */}
      <div className="mt-4">
        <div className="flex flex-wrap items-center justify-between gap-2 pb-2.5">
          <SegmentedControl<NewImagePresetCategory>
            ariaLabel="画布预设分类"
            value={imageNewState.presetCategory}
            options={NEW_IMAGE_PRESET_CATEGORIES}
            onChange={(presetCategory) =>
              setImageNewState((prev) => ({ ...prev, presetCategory }))
            }
          />
          <SegmentedControl<NewImageOrientation>
            ariaLabel="画布方向"
            value={currentOrientation}
            options={[
              {
                value: "portrait",
                label: (
                  <span className="inline-flex items-center gap-1.5">
                    <OrientationGlyph orientation="portrait" />
                    竖版
                  </span>
                ),
                disabled: isSquareCanvas || dimensionsInvalid,
              },
              {
                value: "landscape",
                label: (
                  <span className="inline-flex items-center gap-1.5">
                    <OrientationGlyph orientation="landscape" />
                    横版
                  </span>
                ),
                disabled: isSquareCanvas || dimensionsInvalid,
              },
            ]}
            onChange={handleChangeOrientation}
          />
        </div>

        <div className="grid grid-cols-2 gap-1.5 sm:grid-cols-4">
          {visiblePresets.map((preset) => {
            const active = matchedPreset?.preset.id === preset.id;
            const showLandscape =
              preset.followOrientation &&
              preset.width !== preset.height &&
              currentOrientation === "landscape";
            const displayW = showLandscape ? preset.height : preset.width;
            const displayH = showLandscape ? preset.width : preset.height;
            return (
              <button
                key={preset.id}
                type="button"
                onClick={() => handleSelectPreset(preset)}
                className={cn(
                  "flex cursor-pointer items-center gap-2 rounded-lg border px-2.5 py-2 text-left transition-all duration-120",
                  active
                    ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] shadow-[0_0_0_1px_color-mix(in_srgb,var(--primary)_25%,transparent)]"
                    : "border-[var(--border)] bg-[var(--surface)] hover:border-[var(--border-strong)] hover:bg-[var(--surface-hover)]/70",
                )}
              >
                <PresetRatioGlyph width={displayW} height={displayH} active={active} />
                <div className="min-w-0 flex-1">
                  <div
                    className={cn(
                      "truncate text-[12.5px] font-medium",
                      active ? "text-[var(--primary)]" : "text-[var(--foreground)]",
                    )}
                  >
                    {preset.label}
                  </div>
                  <div className="mt-0.5 truncate font-mono text-[10.5px] tabular-nums text-[var(--muted-foreground)]">
                    {formatDimensionNumber(displayW, preset.unit)}×
                    {formatDimensionNumber(displayH, preset.unit)} {preset.unit}
                  </div>
                </div>
              </button>
            );
          })}
        </div>
      </div>

      {/* 参数精调区 */}
      <div className="mt-4 space-y-1">
        <OpenSettingRow label="画布尺寸" hint="宽 × 高 与单位" alignTop>
          <div>
            <div className="flex flex-wrap items-center gap-1.5">
              <div className="relative flex items-center">
                <span className="pointer-events-none absolute left-2.5 text-[11px] text-[var(--muted-foreground)]">
                  宽
                </span>
                <input
                  type="text"
                  inputMode="decimal"
                  value={imageNewState.width}
                  onChange={(event) =>
                    setImageNewState((prev) => ({ ...prev, width: event.target.value }))
                  }
                  aria-label="画布宽度"
                  className="h-8.5 w-[104px] rounded-lg border border-[var(--border)] bg-[var(--surface)] pr-2.5 pl-7 font-mono text-[12.5px] tabular-nums text-[var(--foreground)] focus:border-[var(--primary)] focus:outline-none"
                />
              </div>

              <button
                type="button"
                onClick={handleSwapSides}
                title="交换宽高"
                aria-label="交换宽高"
                className="flex h-8.5 w-8 cursor-pointer items-center justify-center rounded-lg border border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] transition-colors hover:border-[var(--border-strong)] hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]"
              >
                <ArrowLeftRight className="h-3.5 w-3.5" />
              </button>

              <div className="relative flex items-center">
                <span className="pointer-events-none absolute left-2.5 text-[11px] text-[var(--muted-foreground)]">
                  高
                </span>
                <input
                  type="text"
                  inputMode="decimal"
                  value={imageNewState.height}
                  onChange={(event) =>
                    setImageNewState((prev) => ({ ...prev, height: event.target.value }))
                  }
                  aria-label="画布高度"
                  className="h-8.5 w-[104px] rounded-lg border border-[var(--border)] bg-[var(--surface)] pr-2.5 pl-7 font-mono text-[12.5px] tabular-nums text-[var(--foreground)] focus:border-[var(--primary)] focus:outline-none"
                />
              </div>

              <Select<NewImageUnit>
                value={imageNewState.unit}
                options={NEW_IMAGE_UNIT_OPTIONS}
                ariaLabel="尺寸单位"
                minMenuWidth={128}
                className="w-[104px]"
                onChange={handleChangeUnit}
              />
            </div>

            {dimensionsInvalid && (imageNewState.width.trim() || imageNewState.height.trim()) && (
              <p className="mt-1 text-[12px] text-[var(--danger)]">宽和高需填写大于 0 的数字</p>
            )}
            {!dimensionsInvalid && sizeError && (
              <p className="mt-1 text-[12px] text-[var(--danger)]">{sizeError}</p>
            )}
            {exceedsMaxSide && (
              <p className="mt-1 text-[12px] text-[var(--danger)]">
                换算后超出单边上限（最大 {NEW_IMAGE_MAX_SIDE_PX} px），请减小尺寸或降低 PPI
              </p>
            )}
          </div>
        </OpenSettingRow>

        <OpenSettingRow
          label="打印密度"
          hint={isPixelUnit ? "像素模式无需换算" : "印刷推荐 300 PPI"}
          alignTop
        >
          <div className="space-y-1.5">
            <div className="flex flex-wrap items-center gap-2">
              <SegmentedControl<NewImagePpiMode>
                ariaLabel="打印密度"
                value={imageNewState.ppiMode}
                options={NEW_IMAGE_PPI_OPTIONS.map((item) => ({
                  ...item,
                  disabled: isPixelUnit,
                }))}
                onChange={(ppiMode) => setImageNewState((prev) => ({ ...prev, ppiMode }))}
              />
              {!isPixelUnit && imageNewState.ppiMode === "custom" && (
                <input
                  type="text"
                  inputMode="numeric"
                  value={imageNewState.customPpi}
                  onChange={(event) =>
                    setImageNewState((prev) => ({ ...prev, customPpi: event.target.value }))
                  }
                  placeholder="1-2400"
                  aria-label="自定义打印密度"
                  className="h-8.5 w-[108px] rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 font-mono text-[12.5px] text-[var(--foreground)] placeholder:font-sans placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none"
                />
              )}
            </div>
            {!isPixelUnit && ppiError && (
              <p className="text-[12px] text-[var(--danger)]">{ppiError}</p>
            )}
          </div>
        </OpenSettingRow>

        <OpenSettingRow label="输出格式" hint="目标图片格式">
          <SegmentedControl<ImageFormatExt>
            ariaLabel="输出图片格式"
            value={imageNewState.format}
            options={IMAGE_FORMAT_OPTIONS}
            onChange={handleChangeFormat}
          />
        </OpenSettingRow>

        <OpenSettingRow
          label="背景底色"
          hint={supportsAlpha ? "支持透明、半透明与纯色" : `${imageNewState.format.slice(1).toUpperCase()} 不支持透明`}
          alignTop
        >
          <div className="space-y-2">
            <div className="flex flex-wrap items-center gap-2">
              <ColorPicker
                value={effectiveColor}
                supportsAlpha={supportsAlpha}
                ariaLabel="选择背景底色"
                onChange={(color) => setImageNewState((prev) => ({ ...prev, color }))}
              />

              <div className="flex flex-wrap items-center gap-1.5">
                {NEW_IMAGE_COLOR_CHIPS.map((chip) => {
                  const isTransparentChip = chip.value === "";
                  const disabled = isTransparentChip && !supportsAlpha;
                  const active = isTransparentChip
                    ? isTransparentFill && supportsAlpha
                    : effectiveColor.trim().toLowerCase() === chip.value.toLowerCase();
                  return (
                    <button
                      key={chip.label}
                      type="button"
                      disabled={disabled}
                      onClick={() => setImageNewState((prev) => ({ ...prev, color: chip.value }))}
                      className={cn(
                        "inline-flex h-8 cursor-pointer items-center gap-1.5 rounded-lg border px-2.5 text-[12px] transition-colors disabled:cursor-not-allowed disabled:opacity-40",
                        active
                          ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_11%,var(--surface))] font-medium text-[var(--primary)]"
                          : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:border-[var(--border-strong)] hover:text-[var(--foreground)]",
                      )}
                    >
                      <span className="relative h-3.5 w-3.5 overflow-hidden rounded-[3px] bg-white dark:bg-[#2a3441]">
                        <span
                          className="absolute inset-0"
                          style={
                            chip.swatch === "transparent"
                              ? CHECKERBOARD_STYLE
                              : { backgroundColor: chip.swatch }
                          }
                        />
                        <span className="pointer-events-none absolute inset-0 rounded-[3px] shadow-[inset_0_0_0_1px_rgba(15,23,42,0.15)] dark:shadow-[inset_0_0_0_1px_rgba(255,255,255,0.16)]" />
                      </span>
                      {chip.label}
                    </button>
                  );
                })}
              </div>
            </div>

            {colorError && <p className="text-[12px] text-[var(--danger)]">{colorError}</p>}
          </div>
        </OpenSettingRow>

        <OpenSettingRow label="文件名" hint="留空默认「空白图」">
          <div className="flex w-full max-w-[300px] items-center overflow-hidden rounded-lg border border-[var(--border)] bg-[var(--surface)] focus-within:border-[var(--primary)]">
            <input
              type="text"
              value={imageNewState.fileStem}
              onChange={(event) =>
                setImageNewState((prev) => ({
                  ...prev,
                  fileStem: event.target.value.replace(/[\r\n]/g, ""),
                }))
              }
              placeholder="空白图"
              aria-label="文件名"
              className="h-8.5 min-w-0 flex-1 bg-transparent px-3 text-[12.5px] text-[var(--foreground)] placeholder:text-[var(--muted-foreground)] focus:outline-none"
            />
            <span className="flex h-8.5 shrink-0 items-center border-l border-[var(--border)] bg-[var(--bg)]/60 px-2.5 font-mono text-[12px] text-[var(--muted-foreground)]">
              {imageNewState.format}
            </span>
          </div>
        </OpenSettingRow>

        <OpenSettingRow label="输出位置" hint="默认桌面" alignTop>
          <OutputDirField
            value={imageNewState.outDirOverride}
            onChange={(outDirOverride) =>
              setImageNewState((prev) => ({ ...prev, outDirOverride }))
            }
            onPickDir={handlePickOutDir}
            defaultDir={desktopDir}
            placeholder="保存到桌面"
          />
        </OpenSettingRow>
      </div>

      {/* 主行动行 */}
      <div className="mt-6 flex items-center gap-2.5">
        <Button variant="primary" size="lg" disabled={!canCreate} onClick={() => void handleCreate()}>
          {dimensionsInvalid
            ? "请填写有效尺寸"
            : customPpiMissing
              ? "请填写打印密度"
              : `生成 ${imageNewState.format.slice(1).toUpperCase()} 图片`}
        </Button>
      </div>
    </PageContainer>
  );
}
