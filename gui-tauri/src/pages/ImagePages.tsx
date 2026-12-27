import { useAtom, useAtomValue } from "jotai";
import { ArrowLeftRight, FolderOpen, Image as ImageIcon, Loader2 } from "lucide-react";
import { useEffect, useId, useMemo, useRef, useState } from "react";
import {
  ImageCropPanel,
  ImageFilterPanel,
  ImageLivePhotoPanel,
  ImageMergePanel,
  ImageResizePanel,
  ImageRotatePanel,
  ImageWatermarkPanel,
  type ImagePreviewEffect,
} from "@/components/image/ImageToolPanels";
import { Button } from "@/components/ui/Button";
import { ColorPicker } from "@/components/ui/ColorPicker";
import { FileListCard } from "@/components/ui/FileListCard";
import { FilePickActions } from "@/components/ui/FilePickActions";
import { NumberField } from "@/components/ui/NumberField";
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
import {
  useApp,
  type ImageStudioEntry,
  type ImageToolKey,
  type LivePhotoMakeFormat,
  type LivePhotoWorkMode,
} from "@/context/AppContext";
import {
  computeBatchSuffixedOutputs,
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
  VIDEO_DIALOG_FILTERS,
  buildNewImageSizeArg,
  computeCanvasPixels,
  convertDimensionValue,
  describeImageOrientation,
  detectPreviewMime,
  extractFileExtension,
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
import { computeWatermarkOverlayPlacements } from "@/lib/watermarkCanvas";
import {
  contentAlignAtom,
  DEFAULT_IMAGE_PREVIEW_HEIGHT,
  imagePreviewSizeAtom,
} from "@/store/preferences";
import type { TrackedEntry } from "@/types/app";
import { isNumber, isString } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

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
 * 纯内存可拖动缩放的图片预览画框（纯画面展示，框内不叠加角标或胶囊文字）：
 * - 通过原始二进制 IPC 直接在内存构造 Blob ObjectURL，全程不生成任何临时文件；
 * - 支持实时旋转 / 镜像与目标尺寸缩放预览（90° 旋转自动重算画框适配，零裁切）；
 * - 支持拖底边调高、拖右边调宽、拖右下角同步调宽高，双击任意拖拽柄复位默认尺寸。
 */
export function ImagePreviewBox({
  path,
  effect,
  onMetaLoaded,
}: {
  path: string;
  effect?: ImagePreviewEffect;
  onMetaLoaded?: (meta: ImageMeta | null) => void;
}) {
  const [storedSize, setStoredSize] = useAtom(imagePreviewSizeAtom);
  const contentAlign = useAtomValue(contentAlignAtom);
  const rawFilterId = useId();
  const filterSvgId = `zpack-img-filter-${rawFilterId.replace(/:/g, "")}`;
  const [objectUrl, setObjectUrl] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [meta, setMeta] = useState<ImageMeta | null>(null);
  const [naturalSize, setNaturalSize] = useState<{ width: number; height: number } | null>(null);
  const [stageSize, setStageSize] = useState<{ width: number; height: number } | null>(null);
  const [draftSize, setDraftSize] = useState<{ width: number | null; height: number } | null>(null);
  const [activeAxis, setActiveAxis] = useState<ResizeAxis | null>(null);

  const wrapperRef = useRef<HTMLDivElement | null>(null);
  const boxRef = useRef<HTMLDivElement | null>(null);
  const stageRef = useRef<HTMLDivElement | null>(null);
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
    setNaturalSize(null);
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
          const width = isNumber(parsed.width) ? parsed.width : 0;
          const height = isNumber(parsed.height) ? parsed.height : 0;
          const format = isString(parsed.format) ? parsed.format : "";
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
      Math.floor(defaultTo(wrapperRect?.width, boxRect.width)),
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
    const prev = defaultTo(latestDragSizeRef.current, { width: boxWidth, height: boxHeight });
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

  useEffect(() => {
    const stageEl = stageRef.current;
    if (!stageEl) {
      return;
    }
    const updateStage = () => {
      const style = window.getComputedStyle(stageEl);
      const padX =
        (Number.parseFloat(style.paddingLeft) || 0) +
        (Number.parseFloat(style.paddingRight) || 0);
      const padY =
        (Number.parseFloat(style.paddingTop) || 0) +
        (Number.parseFloat(style.paddingBottom) || 0);
      const nextW = Math.max(1, stageEl.clientWidth - padX);
      const nextH = Math.max(1, stageEl.clientHeight - padY);
      setStageSize((prev) =>
        prev && Math.abs(prev.width - nextW) < 1 && Math.abs(prev.height - nextH) < 1
          ? prev
          : { width: nextW, height: nextH },
      );
    };
    updateStage();
    const observer = new ResizeObserver(updateStage);
    observer.observe(stageEl);
    return () => observer.disconnect();
  }, []);

  const previewLayout = (() => {
    if (!effect || !naturalSize || !stageSize) {
      return null;
    }
    const { width: origW, height: origH } = naturalSize;
    const { width: availW, height: availH } = stageSize;
    if (origW <= 0 || origH <= 0 || availW <= 0 || availH <= 0) {
      return null;
    }

    if (effect.transformOp) {
      let cssTransform = "";
      let swapsAxes = false;
      if (effect.transformOp === "rotate-right") {
        cssTransform = "rotate(90deg)";
        swapsAxes = true;
      } else if (effect.transformOp === "rotate-left") {
        cssTransform = "rotate(-90deg)";
        swapsAxes = true;
      } else if (effect.transformOp === "rotate-180") {
        cssTransform = "rotate(180deg)";
      } else if (effect.transformOp === "mirror") {
        cssTransform = "scaleX(-1)";
      } else if (effect.transformOp === "flip") {
        cssTransform = "scaleY(-1)";
      }
      const effW = swapsAxes ? origH : origW;
      const effH = swapsAxes ? origW : origH;
      const fitScale = Math.min(availW / effW, availH / effH);
      return {
        widthPx: Math.max(1, origW * fitScale),
        heightPx: Math.max(1, origH * fitScale),
        cssTransform,
        objectFill: false,
        ghostBox: null as { widthPx: number; heightPx: number } | null,
      };
    }

    if (effect.resize) {
      const { targetWidthPx, targetHeightPx, fitMode } = effect.resize;
      if (targetWidthPx <= 0 || targetHeightPx <= 0) {
        return null;
      }
      let outW = origW;
      let outH = origH;
      if (fitMode === "exact") {
        outW = Math.max(1, Math.round(targetWidthPx));
        outH = Math.max(1, Math.round(targetHeightPx));
      } else {
        const scale = Math.min(targetWidthPx / origW, targetHeightPx / origH);
        if (scale < 1) {
          outW = Math.max(1, Math.floor(origW * scale));
          outH = Math.max(1, Math.floor(origH * scale));
        }
      }
      const baseScale = Math.min(availW / origW, availH / origH);
      const origDisplayW = Math.max(1, origW * baseScale);
      const origDisplayH = Math.max(1, origH * baseScale);
      const outFitScale = Math.min(availW / outW, availH / outH);

      let displayW: number;
      let displayH: number;
      let ghostBox: { widthPx: number; heightPx: number } | null = null;

      if (outW <= origW && outH <= origH) {
        displayW = outW * baseScale;
        displayH = outH * baseScale;
        // 极小目标尺寸时保持最低可辨识缩略图尺寸，同时维持真实宽高比
        const minVisibleSide = Math.min(availW, availH) * 0.16;
        const maxSide = Math.max(displayW, displayH);
        if (maxSide > 0 && maxSide < minVisibleSide) {
          const boost = Math.min(minVisibleSide / maxSide, outFitScale / baseScale);
          displayW *= boost;
          displayH *= boost;
        }
        if (displayW < origDisplayW - 2 || displayH < origDisplayH - 2) {
          ghostBox = { widthPx: origDisplayW, heightPx: origDisplayH };
        }
      } else {
        displayW = outW * outFitScale;
        displayH = outH * outFitScale;
      }

      return {
        widthPx: Math.max(1, displayW),
        heightPx: Math.max(1, displayH),
        cssTransform: "",
        objectFill: fitMode === "exact",
        ghostBox,
      };
    }

    return null;
  })();

  const watermarkOverlay = useMemo(() => {
    const wm = effect?.watermark;
    if (!wm || !naturalSize || !stageSize) {
      return null;
    }
    const { width: origW, height: origH } = naturalSize;
    const { width: availW, height: availH } = stageSize;
    if (origW <= 0 || origH <= 0 || availW <= 0 || availH <= 0) {
      return null;
    }
    const fitScale = Math.min(availW / origW, availH / origH);
    const placements = computeWatermarkOverlayPlacements({
      baseW: origW,
      baseH: origH,
      overlayW: wm.overlayWidth,
      overlayH: wm.overlayHeight,
      position: wm.position,
      scalePct: wm.scalePct,
    });
    return {
      widthPx: Math.max(1, origW * fitScale),
      heightPx: Math.max(1, origH * fitScale),
      overlayUrl: wm.overlayUrl,
      opacity: wm.opacityPct / 100,
      placements,
    };
  }, [effect?.watermark, naturalSize, stageSize]);

  const filterSpec = defaultTo(effect?.filter, null);
  const hasActiveFilter = Boolean(
    filterSpec &&
      (filterSpec.grayscale ||
        filterSpec.sepia ||
        filterSpec.invert ||
        filterSpec.brightness !== 0 ||
        filterSpec.contrast !== 0 ||
        filterSpec.saturation !== 0 ||
        filterSpec.hue !== 0 ||
        filterSpec.blur > 0 ||
        filterSpec.sharpen > 0),
  );
  const previewDisplayScale =
    naturalSize && stageSize && naturalSize.width > 0 && naturalSize.height > 0
      ? Math.min(1, Math.min(stageSize.width / naturalSize.width, stageSize.height / naturalSize.height))
      : 0.5;
  const filterBrightIntercept = filterSpec
    ? Number(((filterSpec.brightness * 1.28) / 255).toFixed(4))
    : 0;
  const filterContrastSlope = filterSpec
    ? Number(Math.pow((100 + filterSpec.contrast) / 100, 2).toFixed(4))
    : 1;
  const filterContrastIntercept = Number((0.5 * (1 - filterContrastSlope)).toFixed(4));
  const filterSatFactor = filterSpec
    ? Number(Math.max(0, 1 + filterSpec.saturation / 100).toFixed(4))
    : 1;
  const filterBlurStdDev =
    filterSpec && filterSpec.blur > 0
      ? Number(Math.max(0.35, filterSpec.blur * previewDisplayScale).toFixed(2))
      : 0;
  const filterSharpenStdDev =
    filterSpec && filterSpec.sharpen > 0
      ? Number(Math.max(0.5, filterSpec.sharpen * Math.max(0.25, previewDisplayScale)).toFixed(2))
      : 0;
  const filterSharpenAmount =
    filterSpec && filterSpec.sharpen > 0
      ? Number((0.45 + filterSpec.sharpen * 0.22).toFixed(3))
      : 0;

  const effectiveWidth = defaultTo(boxWidth, PREVIEW_DEFAULT_WIDTH);

  return (
    <div ref={wrapperRef} className="w-full">
      {hasActiveFilter && filterSpec && (
        <svg
          aria-hidden="true"
          width="0"
          height="0"
          className="pointer-events-none absolute overflow-hidden"
        >
          <defs>
            <filter
              id={filterSvgId}
              colorInterpolationFilters="sRGB"
              x="0%"
              y="0%"
              width="100%"
              height="100%"
            >
              {filterSpec.brightness !== 0 && (
                <feComponentTransfer>
                  <feFuncR type="linear" slope="1" intercept={filterBrightIntercept} />
                  <feFuncG type="linear" slope="1" intercept={filterBrightIntercept} />
                  <feFuncB type="linear" slope="1" intercept={filterBrightIntercept} />
                </feComponentTransfer>
              )}
              {filterSpec.contrast !== 0 && (
                <feComponentTransfer>
                  <feFuncR
                    type="linear"
                    slope={filterContrastSlope}
                    intercept={filterContrastIntercept}
                  />
                  <feFuncG
                    type="linear"
                    slope={filterContrastSlope}
                    intercept={filterContrastIntercept}
                  />
                  <feFuncB
                    type="linear"
                    slope={filterContrastSlope}
                    intercept={filterContrastIntercept}
                  />
                </feComponentTransfer>
              )}
              {filterSpec.saturation !== 0 && (
                <feColorMatrix type="saturate" values={String(filterSatFactor)} />
              )}
              {filterSpec.hue !== 0 && (
                <feColorMatrix type="hueRotate" values={String(filterSpec.hue)} />
              )}
              {filterSpec.grayscale && (
                <feColorMatrix
                  type="matrix"
                  values="0.2126 0.7152 0.0722 0 0  0.2126 0.7152 0.0722 0 0  0.2126 0.7152 0.0722 0 0  0 0 0 1 0"
                />
              )}
              {filterSpec.sepia && (
                <feColorMatrix
                  type="matrix"
                  values="0.393 0.769 0.189 0 0  0.349 0.686 0.168 0 0  0.272 0.534 0.131 0 0  0 0 0 1 0"
                />
              )}
              {filterSpec.invert && (
                <feComponentTransfer>
                  <feFuncR type="table" tableValues="1 0" />
                  <feFuncG type="table" tableValues="1 0" />
                  <feFuncB type="table" tableValues="1 0" />
                </feComponentTransfer>
              )}
              {filterBlurStdDev > 0 && (
                <feGaussianBlur stdDeviation={filterBlurStdDev} edgeMode="duplicate" />
              )}
              {filterSharpenStdDev > 0 && (
                <>
                  <feOffset dx="0" dy="0" result="preSharpen" />
                  <feGaussianBlur
                    in="preSharpen"
                    stdDeviation={filterSharpenStdDev}
                    edgeMode="duplicate"
                    result="sharpBlurred"
                  />
                  <feComposite
                    in="preSharpen"
                    in2="sharpBlurred"
                    operator="arithmetic"
                    k1="0"
                    k2={Number((1 + filterSharpenAmount).toFixed(3))}
                    k3={Number((-filterSharpenAmount).toFixed(3))}
                    k4="0"
                    result="sharpenedRgb"
                  />
                  <feComposite in="sharpenedRgb" in2="preSharpen" operator="in" />
                </>
              )}
            </filter>
          </defs>
        </svg>
      )}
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

        <div
          ref={stageRef}
          className="relative z-10 flex h-full w-full items-center justify-center p-3.5 pb-5"
        >
          {objectUrl ? (
            watermarkOverlay ? (
              <div
                style={{
                  width: `${watermarkOverlay.widthPx}px`,
                  height: `${watermarkOverlay.heightPx}px`,
                }}
                className="relative shrink-0 overflow-hidden rounded drop-shadow-[0_2px_8px_rgba(15,23,42,0.16)]"
              >
                <img
                  src={objectUrl}
                  alt={displayLeafName(path)}
                  draggable={false}
                  onLoad={(event) => {
                    const img = event.currentTarget;
                    if (img.naturalWidth > 0 && img.naturalHeight > 0) {
                      setNaturalSize((prev) =>
                        prev && prev.width === img.naturalWidth && prev.height === img.naturalHeight
                          ? prev
                          : { width: img.naturalWidth, height: img.naturalHeight },
                      );
                    }
                  }}
                  className="pointer-events-none block h-full w-full object-fill select-none"
                />
                {watermarkOverlay.placements.map((placement, idx) => (
                  <img
                    key={`${idx}-${placement.leftPct.toFixed(2)}-${placement.topPct.toFixed(2)}`}
                    src={watermarkOverlay.overlayUrl}
                    alt=""
                    aria-hidden="true"
                    draggable={false}
                    style={{
                      left: `${placement.leftPct}%`,
                      top: `${placement.topPct}%`,
                      width: `${placement.widthPct}%`,
                      height: `${placement.heightPct}%`,
                      opacity: watermarkOverlay.opacity,
                    }}
                    className="pointer-events-none absolute block object-contain select-none"
                  />
                ))}
              </div>
            ) : (
              <>
                {previewLayout?.ghostBox && (
                  <div
                    aria-hidden="true"
                    style={{
                      width: `${previewLayout.ghostBox.widthPx}px`,
                      height: `${previewLayout.ghostBox.heightPx}px`,
                    }}
                    className="pointer-events-none absolute rounded border border-dashed border-[var(--border-strong)]/70 transition-[width,height] duration-150"
                  />
                )}
                <img
                  src={objectUrl}
                  alt={displayLeafName(path)}
                  draggable={false}
                  onLoad={(event) => {
                    const img = event.currentTarget;
                    if (img.naturalWidth > 0 && img.naturalHeight > 0) {
                      setNaturalSize((prev) =>
                        prev && prev.width === img.naturalWidth && prev.height === img.naturalHeight
                          ? prev
                          : { width: img.naturalWidth, height: img.naturalHeight },
                      );
                    }
                  }}
                  style={{
                    ...(previewLayout
                      ? {
                          width: `${previewLayout.widthPx}px`,
                          height: `${previewLayout.heightPx}px`,
                          transform: previewLayout.cssTransform || undefined,
                        }
                      : undefined),
                    filter: hasActiveFilter ? `url(#${filterSvgId})` : undefined,
                  }}
                  className={cn(
                    "select-none rounded drop-shadow-[0_2px_8px_rgba(15,23,42,0.16)]",
                    previewLayout
                      ? cn(
                          "shrink-0 transition-[width,height,transform] duration-200 ease-out",
                          previewLayout.objectFill ? "object-fill" : "object-contain",
                        )
                      : "h-full w-full object-contain",
                  )}
                />
              </>
            )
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
    parts.push(
      entry.livePhotoKind === "android-motion"
        ? "安卓动态照片 · 内嵌视频"
        : "苹果实况 · 含配对视频",
    );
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
    pushToast,
  } = useApp();
  const [defaultParentDir, setDefaultParentDir] = useState("");
  const [customError, setCustomError] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [keepExif, setKeepExif] = useState(false);
  const [svgToPdf, setSvgToPdf] = useState(false);

  const firstPath = defaultTo(imageStudioState.entries[0]?.path, "");
  const allSvgSources = useMemo(
    () =>
      imageStudioState.entries.length > 0 &&
      imageStudioState.entries.every((item) =>
        [".svg", ".svgz"].includes(extractFileExtension(item.path).toLowerCase()),
      ),
    [imageStudioState.entries],
  );
  const exportingSvgPdf = allSvgSources && svgToPdf;
  const isJpgOutput = !exportingSvgPdf && imageStudioState.format === ".jpg";
  const supportsQuality = !exportingSvgPdf && imageFormatSupportsQuality(imageStudioState.format);
  const supportsTargetSize =
    !exportingSvgPdf && imageFormatSupportsTargetSize(imageStudioState.format);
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
        setDefaultParentDir(defaultTo(dir, ""));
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
    () => imageStudioState.entries.reduce((acc, item) => acc + (defaultTo(item.size, 0)), 0),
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

  const handleStart = async () => {
    if (!canStart) {
      return;
    }
    setSubmitting(true);
    try {
      const entries = imageStudioState.entries;
      const sources = entries.map((item) => item.path);
      const targetFormatExt: ImageFormatExt | ".pdf" = exportingSvgPdf
        ? ".pdf"
        : imageStudioState.format;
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
            // 源与目标格式不同时直接走单步 `image convert --target-size`，零中间 JPEG 二次劣化并保留真实源图体积
            await launchTask({
              title: displayLeafName(entry.path),
              verb: "转换并压缩",
              summarizeKind: "image-compress",
              args: [
                "image",
                "convert",
                entry.path,
                outputPath,
                "--target-size",
                targetArg,
                "--priority",
                imageStudioState.strategy,
                ...exifFlags,
              ],
              workingDir: folder,
              folder,
              product: outputPath,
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
      }
    } finally {
      setSubmitting(false);
    }
  };

  if (imageStudioState.entries.length === 0) {
    return (
      <EmptyDropHero
        title="拖入图片转换格式或压缩体积"
        description="互转常见图片与图标格式，支持按画质或目标体积压缩"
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
  const formatUpper = exportingSvgPdf ? "矢量 PDF" : imageStudioState.format.slice(1).toUpperCase();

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
                含 {rotatedBatchCount} 张旋转图，导出时自动正向烘焙
              </p>
            )}
          </div>
        )}
      </div>

      <div className={cn(columnClass, "mt-5 space-y-1")}>
        <OpenSettingRow label="输出格式">
          <Select<ImageFormatExt | ".pdf">
            ariaLabel="输出图片格式"
            value={exportingSvgPdf ? ".pdf" : imageStudioState.format}
            options={[
              ...IMAGE_FORMAT_OPTIONS.map((item) => {
                const cap = imageFormatSupportsTargetSize(item.value)
                  ? "可控画质/体积"
                  : imageFormatSupportsQuality(item.value)
                    ? "仅控画质"
                    : "不支持压缩";
                const label =
                  item.label.includes("（") && item.label.endsWith("）")
                    ? `${item.label.slice(0, -1)}，${cap}）`
                    : `${item.label}（${cap}）`;
                return {
                  value: item.value as ImageFormatExt | ".pdf",
                  label,
                };
              }),
              ...(allSvgSources
                ? [{ value: ".pdf" as const, label: "PDF（SVG 矢量直出）" }]
                : []),
            ]}
            minMenuWidth={276}
            className="w-[260px] max-w-full"
            onChange={(nextFmt) => {
              if (nextFmt === ".pdf") {
                setSvgToPdf(true);
              } else {
                setSvgToPdf(false);
                setImageStudioState((prev) => ({ ...prev, format: nextFmt }));
              }
            }}
          />
        </OpenSettingRow>

        <OpenSettingRow
          label="压缩方式"
          hint={
            supportsTargetSize
              ? undefined
              : supportsQuality
                ? "仅控画质"
                : "不支持压缩"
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
          <OpenSettingRow label="导出画质" hint="越高越清晰" alignTop>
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
            <OpenSettingRow label="目标体积" hint="体积上限" alignTop>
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

            <OpenSettingRow label="压缩策略" hint="优先取舍">
              <Select<ImageCompressStrategy>
                ariaLabel="压缩策略"
                value={imageStudioState.strategy}
                options={IMAGE_STRATEGY_SPECS.map((item) => ({
                  value: item.value,
                  label: item.hint,
                }))}
                minMenuWidth={280}
                className="w-[280px] max-w-full"
                onChange={(strategy) => setImageStudioState((prev) => ({ ...prev, strategy }))}
              />
            </OpenSettingRow>
          </>
        )}

        {isJpgOutput && (
          <OpenSettingRow label="拍摄元数据" hint="相机与定位信息">
            <SegmentedControl<"strip" | "keep">
              ariaLabel="EXIF 保留策略"
              value={keepExif ? "keep" : "strip"}
              options={[
                { value: "strip", label: "清除 EXIF" },
                { value: "keep", label: "保留 EXIF" },
              ]}
              onChange={(mode) => setKeepExif(mode === "keep")}
            />
          </OpenSettingRow>
        )}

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
          {ctaLabel}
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
    onChangePreviewEffect: (effect: ImagePreviewEffect | null) => void;
    onRemoveEntry: (path: string) => void;
    onMoveEntry: (fromIdx: number, toIdx: number) => void;
  }) => React.ReactNode;
}) {
  const contentAlign = useAtomValue(contentAlignAtom);
  const { imageToolSlots, setImageToolSlots, addImagePathsForTool } = useApp();
  const slot = imageToolSlots[toolKey];
  const [defaultParentDir, setDefaultParentDir] = useState("");
  const [previewEffect, setPreviewEffect] = useState<ImagePreviewEffect | null>(null);
  const firstPath = defaultTo(slot.entries[0]?.path, "");

  useEffect(() => {
    setPreviewEffect(null);
  }, [toolKey]);

  useEffect(() => {
    if (!firstPath) {
      setDefaultParentDir("");
      return;
    }
    let cancelled = false;
    void resolveParentDir(firstPath).then((dir) => {
      if (!cancelled) {
        setDefaultParentDir(defaultTo(dir, ""));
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
    () => slot.entries.reduce((acc, item) => acc + (defaultTo(item.size, 0)), 0),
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

      {toolKey !== "image-merge" && (
        <div className="mt-3 space-y-2.5">
          {singleEntry ? (
            <>
              {toolKey !== "image-crop" && (
                <ImagePreviewBox path={singleEntry.path} effect={defaultTo(previewEffect, undefined)} />
              )}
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
            <>
              {(toolKey === "image-resize" ||
                toolKey === "image-rotate" ||
                toolKey === "image-watermark" ||
                toolKey === "image-filter") &&
                firstPath && (
                  <ImagePreviewBox path={firstPath} effect={defaultTo(previewEffect, undefined)} />
                )}
              <div className={columnClass}>
                <FileListCard
                  entries={trackedEntries}
                  onRemove={handleRemove}
                  onMove={undefined}
                />
                {rotatedBatchCount > 0 && (
                  <p className="mt-1.5 text-[11.5px] text-[var(--muted-foreground)]">
                    检测到 {rotatedBatchCount} 张图片带有 EXIF 方向旋转标记，处理时将自动按观看态正向展开
                  </p>
                )}
              </div>
            </>
          )}
        </div>
      )}

      <div className={cn(columnClass, toolKey === "image-merge" ? "mt-3" : "mt-5")}>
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
          onChangePreviewEffect: setPreviewEffect,
          onRemoveEntry: handleRemove,
          onMoveEntry: handleMove,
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
      emptyDescription="按像素或物理单位（mm / cm / in）批量缩放"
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
      emptyDescription="批量旋转 90° / 180° 或镜像翻转"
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
      emptyDescription="按起点与宽高批量精确裁剪"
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
      emptyDescription="批量添加中文文字或图片水印"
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
      emptyDescription="批量应用预设风格与色彩、模糊、锐化调节"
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
      emptyDescription="多张图片纵向或横向拼接长图"
      renderPanel={(props) => <ImageMergePanel {...props} />}
    />
  );
}

/** 5. 双向实况照片与安卓动态照片工作台（提取动态视频 + 短视频转实况照片） */
export function ImageLivePhotoPage() {
  const {
    livePhotoMakeState,
    setLivePhotoMakeState,
    launchTask,
    pushToast,
  } = useApp();
  const [makeDefaultDir, setMakeDefaultDir] = useState("");
  const [submittingMake, setSubmittingMake] = useState(false);

  useEffect(() => {
    if (!livePhotoMakeState.videoPath) {
      setMakeDefaultDir("");
      return;
    }
    let cancelled = false;
    void resolveParentDir(livePhotoMakeState.videoPath).then((dir) => {
      if (!cancelled) {
        setMakeDefaultDir(defaultTo(dir, ""));
      }
    });
    return () => {
      cancelled = true;
    };
  }, [livePhotoMakeState.videoPath]);

  const handlePickMakeVideo = async () => {
    const picked = await pickFiles({
      title: "选择要合成为实况照片的短视频",
      multiple: false,
      directory: false,
      filters: VIDEO_DIALOG_FILTERS,
    });
    if (picked[0]) {
      setLivePhotoMakeState((prev) => ({
        ...prev,
        videoPath: picked[0],
        videoSize: null,
      }));
    }
  };

  const handlePickCover = async () => {
    const picked = await pickFiles({
      title: "选择自定义封面图片（可选）",
      multiple: false,
      directory: false,
      filters: IMAGE_DIALOG_FILTERS,
    });
    if (picked[0]) {
      setLivePhotoMakeState((prev) => ({ ...prev, coverPath: picked[0] }));
    }
  };

  const handlePickMakeOutDir = async () => {
    const picked = await pickFiles({ title: "选择输出目录", directory: true });
    if (picked[0]) {
      setLivePhotoMakeState((prev) => ({ ...prev, outDirOverride: picked[0] }));
    }
  };

  const handleRunMake = async () => {
    if (!livePhotoMakeState.videoPath) return;
    setSubmittingMake(true);
    try {
      const targetOutDir =
        livePhotoMakeState.outDirOverride.trim() ||
        (await resolveParentDir(livePhotoMakeState.videoPath)) ||
        makeDefaultDir;
      const args = [
        "image",
        "livephoto-make",
        livePhotoMakeState.videoPath,
        "--format",
        livePhotoMakeState.targetFormat,
      ];
      if (livePhotoMakeState.coverPath) {
        args.push("--cover", livePhotoMakeState.coverPath);
      } else if (livePhotoMakeState.timeSec > 0) {
        args.push("--time", String(livePhotoMakeState.timeSec));
      }
      if (targetOutDir) {
        args.push("--output-dir", targetOutDir);
      }
      await launchTask({
        title: displayLeafName(livePhotoMakeState.videoPath),
        verb: "合成实况照片",
        summarizeKind: "image-studio",
        args,
        workingDir: targetOutDir,
        folder: targetOutDir,
        product: targetOutDir,
      });
    } catch (error) {
      pushToast("error", String(error));
    } finally {
      setSubmittingMake(false);
    }
  };

  return (
    <PageContainer size="lg" className="flex flex-col gap-4 pb-10">
      <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
        <SegmentedControl<LivePhotoWorkMode>
          ariaLabel="实况照片功能切换"
          value={livePhotoMakeState.mode}
          options={[
            { value: "extract", label: "提取实况视频" },
            { value: "make", label: "视频转实况照片" },
          ]}
          onChange={(mode) => setLivePhotoMakeState((prev) => ({ ...prev, mode }))}
        />

        {livePhotoMakeState.mode === "make" && livePhotoMakeState.videoPath && (
          <Button variant="outline" size="sm" onClick={() => void handlePickMakeVideo()}>
            <FolderOpen className="h-3.5 w-3.5" />
            更换视频…
          </Button>
        )}
      </div>

      {livePhotoMakeState.mode === "extract" ? (
        <StandaloneImageToolPage
          toolKey="image-livephoto"
          emptyTitle="拖入苹果实况照片或安卓动态照片提取视频"
          emptyDescription="同时支持苹果同目录配对 .MOV / .mp4 实况照片，以及小米、华为、OPPO、三星、Google 单张 JPG 内嵌动态照片"
          fileLabel="选择实况照片…"
          dialogTitle="选择实况或动态照片（支持多选）"
          dialogFilters={LIVEPHOTO_DIALOG_FILTERS}
          renderPanel={(props) => <ImageLivePhotoPanel {...props} />}
        />
      ) : !livePhotoMakeState.videoPath ? (
        <EmptyDropHero
          title="拖入短视频合成为实况照片"
          description="支持生成安卓单文件内嵌动态照片（GCamera / MotionPhoto 标准 JPG）与苹果配对实况照片（JPG + MOV）"
          fileLabel="选择视频…"
          onPickFiles={handlePickMakeVideo}
        />
      ) : (
        <>
          <SingleFileCard
            path={livePhotoMakeState.videoPath}
            sizeBytes={livePhotoMakeState.videoSize}
            onClear={() =>
              setLivePhotoMakeState((prev) => ({
                ...prev,
                videoPath: "",
                videoSize: null,
              }))
            }
          />

          <div className="space-y-1">
            <OpenSettingRow label="导出规格">
              <Select<LivePhotoMakeFormat>
                ariaLabel="实况照片目标规格"
                value={livePhotoMakeState.targetFormat}
                options={[
                  {
                    value: "android",
                    label: "安卓动态照片，单张 JPG 内嵌视频，主流安卓相册直认",
                  },
                  {
                    value: "apple",
                    label: "苹果实况照片，输出配对 JPG + MOV，AirDrop / macOS 照片导入",
                  },
                  {
                    value: "both",
                    label: "同时生成安卓动态照片与苹果配对实况双格式",
                  },
                ]}
                minMenuWidth={336}
                className="w-[336px] max-w-full"
                onChange={(targetFormat) =>
                  setLivePhotoMakeState((prev) => ({ ...prev, targetFormat }))
                }
              />
            </OpenSettingRow>

            <OpenSettingRow label="封面图片" hint="留空直接从原视频抽取静帧">
              <div className="flex items-center gap-2">
                <span className="min-w-0 flex-1 truncate rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 py-1.5 text-[12.5px]">
                  {livePhotoMakeState.coverPath
                    ? displayLeafName(livePhotoMakeState.coverPath)
                    : "自动从视频截取高清封面帧"}
                </span>
                {livePhotoMakeState.coverPath && (
                  <Button
                    variant="ghost"
                    size="sm"
                    onClick={() =>
                      setLivePhotoMakeState((prev) => ({ ...prev, coverPath: "" }))
                    }
                  >
                    重置
                  </Button>
                )}
                <Button variant="outline" size="sm" onClick={() => void handlePickCover()}>
                  <FolderOpen className="h-3.5 w-3.5" />
                  选择封面…
                </Button>
              </div>
            </OpenSettingRow>

            {!livePhotoMakeState.coverPath && (
              <OpenSettingRow label="抽帧时刻" hint="单位秒，0 为首帧">
                <NumberField
                  ariaLabel="封面抽帧秒数"
                  value={livePhotoMakeState.timeSec}
                  min={0}
                  max={3600}
                  step={0.5}
                  smallStep={0.1}
                  largeStep={1}
                  format={{ maximumFractionDigits: 2 }}
                  onValueChange={(val) =>
                    setLivePhotoMakeState((prev) => ({
                      ...prev,
                      timeSec: Math.max(0, Number((defaultTo(val, 0)).toFixed(2))),
                    }))
                  }
                  className="w-[116px]"
                />
              </OpenSettingRow>
            )}

            <OpenSettingRow label="输出位置" hint="默认原视频同目录" alignTop>
              <OutputDirField
                value={livePhotoMakeState.outDirOverride}
                onChange={(outDirOverride) =>
                  setLivePhotoMakeState((prev) => ({ ...prev, outDirOverride }))
                }
                onPickDir={handlePickMakeOutDir}
                defaultDir={makeDefaultDir}
              />
            </OpenSettingRow>
          </div>

          <div className="flex items-center gap-2.5 pt-2">
            <Button
              variant="danger-outline"
              size="lg"
              onClick={() =>
                setLivePhotoMakeState((prev) => ({
                  ...prev,
                  videoPath: "",
                  videoSize: null,
                }))
              }
            >
              取消
            </Button>
            <Button
              variant="primary"
              size="lg"
              disabled={submittingMake}
              onClick={() => void handleRunMake()}
            >
              生成实况照片
            </Button>
          </div>
        </>
      )}
    </PageContainer>
  );
}

/** 拼装最终文件名（自动剥离重复扩展名并附带当前输出格式后缀） */
function buildFinalBlankImageName(rawStem: string, format: ImageFormatExt): string {
  const cleaned = rawStem.replace(/[\r\n]/g, "").trim();
  const base = cleaned || "空白图";
  const lower = base.toLowerCase();
  const knownExts = [
    ".png",
    ".jpg",
    ".jpeg",
    ".webp",
    ".avif",
    ".heic",
    ".apng",
    ".icns",
    ".qoi",
    ".bmp",
    ".tiff",
    ".tif",
    ".gif",
    ".ico",
    ".tga",
    ".pcx",
  ];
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

        <OpenSettingRow label="输出格式">
          <Select<ImageFormatExt>
            ariaLabel="输出图片格式"
            value={imageNewState.format}
            options={IMAGE_FORMAT_OPTIONS}
            minMenuWidth={208}
            className="w-[208px]"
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
