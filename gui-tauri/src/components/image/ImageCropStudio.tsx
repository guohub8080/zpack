import { useAtom } from "jotai";
import { Crop, Image as ImageIcon, Loader2, Maximize2 } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import {
  CanvasSmartGuides,
  solveBoxSnap1D,
  type SmartGuideLine,
} from "@/components/media/CanvasSmartGuides";
import { Button } from "@/components/ui/Button";
import { SurfaceCard } from "@/components/ui/Card";
import { NumberField } from "@/components/ui/NumberField";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { OutputDirField } from "@/components/ui/SettingRow";
import { useApp, type ImageStudioEntry } from "@/context/AppContext";
import {
  computeBatchSuffixedOutputs,
  readImagePreviewBytes,
  resolveParentDir,
} from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { displayLeafName } from "@/lib/format";
import { detectPreviewMime, extractFileExtension } from "@/lib/mediaSpec";
import { clampNumber } from "@/lib/timelineSpec";
import {
  DEFAULT_IMAGE_PREVIEW_HEIGHT,
  imagePreviewSizeAtom,
} from "@/store/preferences";
import { isNull } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

export interface ImageCropStudioProps {
  entries: ImageStudioEntry[];
  outDirOverride: string;
  defaultParentDir: string;
  onChangeOutDir: (dir: string) => void;
  onPickOutDir: () => void;
}

type ImageCropAspectId = "free" | "16:9" | "9:16" | "4:3" | "3:4" | "1:1" | "3:2";

type CropDragHandle =
  | "move"
  | "nw"
  | "n"
  | "ne"
  | "e"
  | "se"
  | "s"
  | "sw"
  | "w";

interface CropBoxPx {
  x: number;
  y: number;
  width: number;
  height: number;
}

// 图片裁切常用宽高比预设
const IMAGE_CROP_ASPECT_OPTIONS: {
  value: ImageCropAspectId;
  label: string;
  ratio: number | null;
}[] = [
  { value: "free", label: "自由", ratio: null },
  { value: "1:1", label: "1:1", ratio: 1 },
  { value: "4:3", label: "4:3", ratio: 4 / 3 },
  { value: "3:4", label: "3:4", ratio: 3 / 4 },
  { value: "3:2", label: "3:2", ratio: 3 / 2 },
  { value: "16:9", label: "16:9", ratio: 16 / 9 },
  { value: "9:16", label: "9:16", ratio: 9 / 16 },
];

// 预览舞台最小可拖高度（px）
const STAGE_MIN_HEIGHT_PX = 200;

// 预览舞台最大可拖高度（px）
const STAGE_MAX_HEIGHT_PX = 640;

// 舞台四周留白（px，给四角控制柄留出舒适热区）
const STAGE_PADDING_PX = 16;

// 图片最小裁切边长（px）
const MIN_IMAGE_CROP_SIDE_PX = 8;

// 透明图棋盘格背景
const CROP_CHECKERBOARD_STYLE: React.CSSProperties = {
  backgroundImage:
    "linear-gradient(45deg, rgba(148,163,184,0.16) 25%, transparent 25%), linear-gradient(-45deg, rgba(148,163,184,0.16) 25%, transparent 25%), linear-gradient(45deg, transparent 75%, rgba(148,163,184,0.16) 75%), linear-gradient(-45deg, transparent 75%, rgba(148,163,184,0.16) 75%)",
  backgroundSize: "14px 14px",
  backgroundPosition: "0 0, 0 7px, 7px -7px, -7px 0",
};

function safeCropOutputExt(path: string): string {
  const ext = extractFileExtension(path).toLowerCase();
  if ([".png", ".jpg", ".jpeg", ".webp", ".bmp", ".tiff", ".gif"].includes(ext)) {
    return ext;
  }
  return ".png";
}

function clampImageCropBox(box: CropBoxPx, frameW: number, frameH: number): CropBoxPx {
  const maxW = Math.max(1, Math.round(frameW));
  const maxH = Math.max(1, Math.round(frameH));
  const minW = Math.min(MIN_IMAGE_CROP_SIDE_PX, maxW);
  const minH = Math.min(MIN_IMAGE_CROP_SIDE_PX, maxH);
  const width = Math.round(clampNumber(box.width, minW, maxW));
  const height = Math.round(clampNumber(box.height, minH, maxH));
  const x = Math.round(clampNumber(box.x, 0, Math.max(0, maxW - width)));
  const y = Math.round(clampNumber(box.y, 0, Math.max(0, maxH - height)));
  return { x, y, width, height };
}

function computeCenteredAspectBox(
  frameW: number,
  frameH: number,
  ratio: number | null,
): CropBoxPx {
  const maxW = Math.max(1, Math.round(frameW));
  const maxH = Math.max(1, Math.round(frameH));
  if (!ratio || ratio <= 0) {
    return { x: 0, y: 0, width: maxW, height: maxH };
  }
  let targetW = maxW;
  let targetH = Math.round(targetW / ratio);
  if (targetH > maxH) {
    targetH = maxH;
    targetW = Math.round(targetH * ratio);
  }
  const width = Math.max(1, Math.min(maxW, targetW));
  const height = Math.max(1, Math.min(maxH, targetH));
  const x = Math.max(0, Math.round((maxW - width) / 2));
  const y = Math.max(0, Math.round((maxH - height) / 2));
  return { x, y, width, height };
}

function applyImageHandleDelta(
  origin: CropBoxPx,
  handle: CropDragHandle,
  dxPx: number,
  dyPx: number,
  frameW: number,
  frameH: number,
  ratio: number | null,
): CropBoxPx {
  const maxW = Math.max(1, Math.round(frameW));
  const maxH = Math.max(1, Math.round(frameH));
  const minSideW = Math.min(MIN_IMAGE_CROP_SIDE_PX, maxW);
  const minSideH = Math.min(MIN_IMAGE_CROP_SIDE_PX, maxH);

  if (handle === "move") {
    return clampImageCropBox(
      {
        x: origin.x + dxPx,
        y: origin.y + dyPx,
        width: origin.width,
        height: origin.height,
      },
      maxW,
      maxH,
    );
  }

  const startLeft = origin.x;
  const startTop = origin.y;
  const startRight = origin.x + origin.width;
  const startBottom = origin.y + origin.height;
  const centerX = origin.x + origin.width / 2;
  const centerY = origin.y + origin.height / 2;

  if (!ratio) {
    let left = startLeft;
    let right = startRight;
    let top = startTop;
    let bottom = startBottom;

    if (handle.includes("w")) {
      left = clampNumber(startLeft + dxPx, 0, startRight - minSideW);
    }
    if (handle.includes("e")) {
      right = clampNumber(startRight + dxPx, startLeft + minSideW, maxW);
    }
    if (handle.includes("n")) {
      top = clampNumber(startTop + dyPx, 0, startBottom - minSideH);
    }
    if (handle.includes("s")) {
      bottom = clampNumber(startBottom + dyPx, startTop + minSideH, maxH);
    }

    const width = Math.max(minSideW, Math.round(right - left));
    const height = Math.max(minSideH, Math.round(bottom - top));
    const x = handle.includes("w") ? startRight - width : Math.round(left);
    const y = handle.includes("n") ? startBottom - height : Math.round(top);
    return clampImageCropBox({ x, y, width, height }, maxW, maxH);
  }

  if (handle === "e" || handle === "w") {
    const anchorX = handle === "e" ? startLeft : startRight;
    const rawW =
      handle === "e" ? startRight + dxPx - anchorX : anchorX - (startLeft + dxPx);
    const maxAvailByX = handle === "e" ? maxW - anchorX : anchorX;
    const maxAvailByY = Math.min(centerY, maxH - centerY) * 2 * ratio;
    const maxAllowedW = Math.max(minSideW, Math.min(maxAvailByX, maxAvailByY, maxH * ratio));
    let width = Math.round(clampNumber(rawW, minSideW, maxAllowedW));
    let height = Math.max(minSideH, Math.round(width / ratio));
    if (height > maxH) {
      height = maxH;
      width = Math.round(height * ratio);
    }
    const x = handle === "e" ? anchorX : anchorX - width;
    const y = clampNumber(Math.round(centerY - height / 2), 0, maxH - height);
    return clampImageCropBox({ x, y, width, height }, maxW, maxH);
  }

  if (handle === "n" || handle === "s") {
    const anchorY = handle === "s" ? startTop : startBottom;
    const rawH =
      handle === "s" ? startBottom + dyPx - anchorY : anchorY - (startTop + dyPx);
    const maxAvailByY = handle === "s" ? maxH - anchorY : anchorY;
    const maxAvailByX = (Math.min(centerX, maxW - centerX) * 2) / ratio;
    const maxAllowedH = Math.max(minSideH, Math.min(maxAvailByY, maxAvailByX, maxW / ratio));
    let height = Math.round(clampNumber(rawH, minSideH, maxAllowedH));
    let width = Math.max(minSideW, Math.round(height * ratio));
    if (width > maxW) {
      width = maxW;
      height = Math.round(width / ratio);
    }
    const y = handle === "s" ? anchorY : anchorY - height;
    const x = clampNumber(Math.round(centerX - width / 2), 0, maxW - width);
    return clampImageCropBox({ x, y, width, height }, maxW, maxH);
  }

  const anchorRight = handle.includes("w");
  const anchorBottom = handle.includes("n");
  const anchorX = anchorRight ? startRight : startLeft;
  const anchorY = anchorBottom ? startBottom : startTop;
  const maxAvailW = anchorRight ? anchorX : maxW - anchorX;
  const maxAvailH = anchorBottom ? anchorY : maxH - anchorY;

  const proposedW = anchorRight ? anchorX - (startLeft + dxPx) : startRight + dxPx - anchorX;
  const proposedH = anchorBottom ? anchorY - (startTop + dyPx) : startBottom + dyPx - anchorY;
  const scaleByW = proposedW / Math.max(1, origin.width);
  const scaleByH = proposedH / Math.max(1, origin.height);
  const dominantW =
    Math.abs(scaleByW - 1) >= Math.abs(scaleByH - 1) ? proposedW : proposedH * ratio;

  const hardMaxW = Math.max(minSideW, Math.min(maxAvailW, maxAvailH * ratio));
  const minAllowedW = Math.max(minSideW, Math.ceil(minSideH * ratio));
  const width = Math.round(
    clampNumber(dominantW, Math.min(minAllowedW, hardMaxW), hardMaxW),
  );
  const height = Math.max(minSideH, Math.round(width / ratio));
  const x = anchorRight ? anchorX - width : anchorX;
  const y = anchorBottom ? anchorY - height : anchorY;
  return clampImageCropBox({ x, y, width, height }, maxW, maxH);
}

/**
 * 可视化图片裁切工作台：
 * - 纯净预览画框（框内无胶囊或文字角标）+ 八向可拖拽九宫三分线裁切框 + 中心磁吸参考线；
 * - 画面比例预设与下方精确 `X / Y / 宽 / 高` 步进框双向实时联动；
 * - 拖拽底边分隔条可自由调节预览框高度，双击复位默认高度。
 */
export function ImageCropStudio({
  entries,
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
}: ImageCropStudioProps) {
  const { launchTask, pushToast } = useApp();
  const [storedPreviewSize, setStoredPreviewSize] = useAtom(imagePreviewSizeAtom);
  const [draftHeight, setDraftHeight] = useState<number | null>(null);
  const [resizingStage, setResizingStage] = useState(false);

  const firstEntry = entries[0];
  const previewPath = defaultTo(firstEntry?.path, "");
  const probedW = firstEntry ? firstEntry.displayWidth || firstEntry.width || 0 : 0;
  const probedH = firstEntry ? firstEntry.displayHeight || firstEntry.height || 0 : 0;

  const [objectUrl, setObjectUrl] = useState<string | null>(null);
  const [loadingPreview, setLoadingPreview] = useState(false);
  const [naturalDims, setNaturalDims] = useState<{ width: number; height: number } | null>(null);
  const [aspectId, setAspectId] = useState<ImageCropAspectId>("free");
  const [cropBox, setCropBox] = useState<CropBoxPx>({
    x: 0,
    y: 0,
    width: 800,
    height: 600,
  });
  const [activeDrag, setActiveDrag] = useState<CropDragHandle | null>(null);
  const [smartGuides, setSmartGuides] = useState<SmartGuideLine[]>([]);
  const [submitting, setSubmitting] = useState(false);

  const stageContainerRef = useRef<HTMLDivElement | null>(null);
  const [containerBox, setContainerBox] = useState<{ width: number; height: number }>({
    width: 0,
    height: 0,
  });
  const dragSessionRef = useRef<{
    handle: CropDragHandle;
    startClientX: number;
    startClientY: number;
    originBox: CropBoxPx;
  } | null>(null);
  const resizeOriginRef = useRef<{ startY: number; startHeight: number } | null>(null);
  const latestHeightRef = useRef<number | null>(null);
  const seededKeyRef = useRef("");

  const stageHeight = clampNumber(
    defaultTo(defaultTo(draftHeight, storedPreviewSize.height), DEFAULT_IMAGE_PREVIEW_HEIGHT),
    STAGE_MIN_HEIGHT_PX,
    STAGE_MAX_HEIGHT_PX,
  );

  // 读取首图内存预览
  useEffect(() => {
    setNaturalDims(null);
    if (!previewPath) {
      setObjectUrl(null);
      return;
    }
    let cancelled = false;
    let createdUrl: string | null = null;
    setLoadingPreview(true);
    setObjectUrl(null);

    void readImagePreviewBytes(previewPath)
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
          setLoadingPreview(false);
        }
      });

    return () => {
      cancelled = true;
      if (createdUrl) {
        URL.revokeObjectURL(createdUrl);
      }
    };
  }, [previewPath]);

  const frameDims = useMemo(() => {
    if (naturalDims && naturalDims.width > 0 && naturalDims.height > 0) {
      return naturalDims;
    }
    if (probedW > 0 && probedH > 0) {
      return { width: probedW, height: probedH };
    }
    return null;
  }, [naturalDims, probedW, probedH]);

  const frameW = defaultTo(frameDims?.width, 0);
  const frameH = defaultTo(frameDims?.height, 0);

  // 切换首图或探测到新尺寸时重置裁切框为全画幅
  useEffect(() => {
    if (!previewPath || frameW <= 0 || frameH <= 0) {
      return;
    }
    const seedKey = `${previewPath}|${frameW}x${frameH}`;
    if (seededKeyRef.current === seedKey) {
      return;
    }
    seededKeyRef.current = seedKey;
    setAspectId("free");
    setCropBox({ x: 0, y: 0, width: frameW, height: frameH });
  }, [previewPath, frameW, frameH]);

  // 追踪舞台外容器像素尺寸，计算无黑边精确贴合的图片舞台
  useEffect(() => {
    const el = stageContainerRef.current;
    if (!el) {
      return;
    }
    const updateBox = () => {
      setContainerBox({ width: el.clientWidth, height: el.clientHeight });
    };
    updateBox();
    const observer = new ResizeObserver(updateBox);
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  const fittedStage = useMemo(() => {
    const availW = Math.max(40, containerBox.width - STAGE_PADDING_PX * 2);
    const availH = Math.max(40, containerBox.height - STAGE_PADDING_PX * 2);
    const aspect = frameW > 0 && frameH > 0 ? frameW / frameH : 16 / 9;
    let width = availW;
    let height = width / aspect;
    if (height > availH) {
      height = availH;
      width = height * aspect;
    }
    return {
      width: Math.max(1, Math.floor(width)),
      height: Math.max(1, Math.floor(height)),
    };
  }, [containerBox.width, containerBox.height, frameW, frameH]);

  const activeRatio = useMemo(
    () => defaultTo(IMAGE_CROP_ASPECT_OPTIONS.find((opt) => opt.value === aspectId)?.ratio, null),
    [aspectId],
  );

  const overlayPct = useMemo(() => {
    if (frameW <= 0 || frameH <= 0) {
      return { left: 0, top: 0, width: 100, height: 100 };
    }
    return {
      left: (cropBox.x / frameW) * 100,
      top: (cropBox.y / frameH) * 100,
      width: (cropBox.width / frameW) * 100,
      height: (cropBox.height / frameH) * 100,
    };
  }, [cropBox, frameW, frameH]);

  const isFullFrame =
    frameW > 0 &&
    frameH > 0 &&
    cropBox.x === 0 &&
    cropBox.y === 0 &&
    cropBox.width === frameW &&
    cropBox.height === frameH;

  const handleSelectAspect = (nextAspect: ImageCropAspectId) => {
    setAspectId(nextAspect);
    if (frameW <= 0 || frameH <= 0) {
      return;
    }
    const ratio =
      defaultTo(IMAGE_CROP_ASPECT_OPTIONS.find((opt) => opt.value === nextAspect)?.ratio, null);
    if (ratio) {
      setCropBox(computeCenteredAspectBox(frameW, frameH, ratio));
    }
  };

  const handleResetFullFrame = () => {
    setAspectId("free");
    if (frameW > 0 && frameH > 0) {
      setCropBox({ x: 0, y: 0, width: frameW, height: frameH });
    }
  };

  const beginCropDrag = (
    handle: CropDragHandle,
    event: React.PointerEvent<HTMLElement>,
  ) => {
    if (frameW <= 0 || frameH <= 0 || event.button !== 0) {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    event.currentTarget.setPointerCapture(event.pointerId);
    dragSessionRef.current = {
      handle,
      startClientX: event.clientX,
      startClientY: event.clientY,
      originBox: cropBox,
    };
    setActiveDrag(handle);
  };

  const moveCropDrag = (event: React.PointerEvent<HTMLElement>) => {
    const session = dragSessionRef.current;
    if (!session || frameW <= 0 || frameH <= 0 || fittedStage.width <= 0 || fittedStage.height <= 0) {
      return;
    }
    const scaleX = frameW / fittedStage.width;
    const scaleY = frameH / fittedStage.height;
    const dxPx = (event.clientX - session.startClientX) * scaleX;
    const dyPx = (event.clientY - session.startClientY) * scaleY;
    let nextBox = applyImageHandleDelta(
      session.originBox,
      session.handle,
      dxPx,
      dyPx,
      frameW,
      frameH,
      activeRatio,
    );

    const guides: SmartGuideLine[] = [];
    if (session.handle === "move" && !event.altKey) {
      const snapX = solveBoxSnap1D(
        nextBox.x,
        nextBox.width,
        frameW,
        6.5 * scaleX,
        [{ coord: frameW / 2, match: "center", tone: "primary" }],
      );
      const snapY = solveBoxSnap1D(
        nextBox.y,
        nextBox.height,
        frameH,
        6.5 * scaleY,
        [{ coord: frameH / 2, match: "center", tone: "primary" }],
      );
      nextBox = clampImageCropBox(
        {
          ...nextBox,
          x: Math.round(nextBox.x + snapX.delta),
          y: Math.round(nextBox.y + snapY.delta),
        },
        frameW,
        frameH,
      );
      if (!isNull(snapX.guidePercent)) {
        guides.push({ axis: "x", percent: snapX.guidePercent, tone: "primary" });
      }
      if (!isNull(snapY.guidePercent)) {
        guides.push({ axis: "y", percent: snapY.guidePercent, tone: "primary" });
      }
    }

    setSmartGuides(guides);
    setCropBox(nextBox);
  };

  const endCropDrag = (event: React.PointerEvent<HTMLElement>) => {
    if (dragSessionRef.current) {
      if (event.currentTarget.hasPointerCapture(event.pointerId)) {
        event.currentTarget.releasePointerCapture(event.pointerId);
      }
      dragSessionRef.current = null;
      setActiveDrag(null);
      setSmartGuides([]);
    }
  };

  const handleStageResizeStart = (event: React.PointerEvent<HTMLDivElement>) => {
    if (event.button !== 0) {
      return;
    }
    event.preventDefault();
    event.currentTarget.setPointerCapture(event.pointerId);
    resizeOriginRef.current = { startY: event.clientY, startHeight: stageHeight };
    latestHeightRef.current = stageHeight;
    setResizingStage(true);
  };

  const handleStageResizeMove = (event: React.PointerEvent<HTMLDivElement>) => {
    const origin = resizeOriginRef.current;
    if (!origin) {
      return;
    }
    const next = Math.round(
      clampNumber(
        origin.startHeight + (event.clientY - origin.startY),
        STAGE_MIN_HEIGHT_PX,
        STAGE_MAX_HEIGHT_PX,
      ),
    );
    latestHeightRef.current = next;
    setDraftHeight(next);
  };

  const handleStageResizeEnd = (event: React.PointerEvent<HTMLDivElement>) => {
    if (!resizeOriginRef.current) {
      return;
    }
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
    resizeOriginRef.current = null;
    setResizingStage(false);
    if (!isNull(latestHeightRef.current)) {
      setStoredPreviewSize((prev) => ({
        ...prev,
        height: defaultTo(latestHeightRef.current, prev.height),
      }));
    }
    setDraftHeight(null);
  };

  const updateNumericField = (field: keyof CropBoxPx, nextVal: number | null) => {
    if (isNull(nextVal) || !Number.isFinite(nextVal) || frameW <= 0 || frameH <= 0) {
      return;
    }
    if (field === "width" || field === "height") {
      setAspectId("free");
    }
    setCropBox((prev) =>
      clampImageCropBox(
        {
          ...prev,
          [field]: Math.round(nextVal),
        },
        frameW,
        frameH,
      ),
    );
  };

  const handleRunCrop = async () => {
    if (entries.length === 0 || cropBox.width < 1 || cropBox.height < 1) {
      return;
    }
    setSubmitting(true);
    try {
      const sources = entries.map((entry) => entry.path);
      const suffixes = sources.map((srcPath) => `-crop${safeCropOutputExt(srcPath)}`);
      const outputs = await computeBatchSuffixedOutputs(sources, suffixes, outDirOverride);
      if (outputs.length !== sources.length) {
        pushToast("error", "无法推导输出路径");
        return;
      }
      for (let idx = 0; idx < entries.length; idx += 1) {
        const entry = entries[idx];
        const out = outputs[idx];
        if (!out) {
          continue;
        }
        const entryW = entry.displayWidth || entry.width || 0;
        const entryH = entry.displayHeight || entry.height || 0;
        const clampedBox =
          entryW > 0 && entryH > 0
            ? clampImageCropBox(cropBox, entryW, entryH)
            : cropBox;
        const folder = await resolveParentDir(out);
        await launchTask({
          title: displayLeafName(entry.path),
          verb: "图片裁切",
          summarizeKind: "image-studio",
          summaryHint: `${clampedBox.width}×${clampedBox.height}`,
          args: [
            "image",
            "crop",
            entry.path,
            out,
            "--x",
            String(clampedBox.x),
            "--y",
            String(clampedBox.y),
            "--width",
            String(clampedBox.width),
            "--height",
            String(clampedBox.height),
          ],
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
      {/* 实时交互裁切画框（框内纯净无胶囊/文字） */}
      <SurfaceCard className="overflow-hidden">
        <div
          ref={stageContainerRef}
          style={{ height: `${stageHeight}px` }}
          className="relative flex w-full items-center justify-center overflow-hidden bg-[var(--surface)] select-none"
        >
          <div className="pointer-events-none absolute inset-0" style={CROP_CHECKERBOARD_STYLE} />

          {objectUrl ? (
            <div
              style={{
                width: `${fittedStage.width}px`,
                height: `${fittedStage.height}px`,
              }}
              className="relative z-10 overflow-hidden shadow-[0_4px_18px_rgba(15,23,42,0.18)]"
            >
              <img
                src={objectUrl}
                alt={displayLeafName(previewPath)}
                draggable={false}
                onLoad={(event) => {
                  const img = event.currentTarget;
                  if (img.naturalWidth > 0 && img.naturalHeight > 0) {
                    setNaturalDims({ width: img.naturalWidth, height: img.naturalHeight });
                  }
                }}
                className="pointer-events-none block h-full w-full object-fill select-none"
              />

              {/* 画布中心磁吸参考线 */}
              <CanvasSmartGuides guides={smartGuides} />

              {/* 四周压暗遮罩 + 八向交互裁切框 */}
              {frameW > 0 && frameH > 0 && (
                <>
                  <div
                    aria-hidden="true"
                    style={{ left: 0, top: 0, width: "100%", height: `${overlayPct.top}%` }}
                    className="pointer-events-none absolute bg-black/52"
                  />
                  <div
                    aria-hidden="true"
                    style={{
                      left: 0,
                      top: `${overlayPct.top + overlayPct.height}%`,
                      width: "100%",
                      height: `${Math.max(0, 100 - overlayPct.top - overlayPct.height)}%`,
                    }}
                    className="pointer-events-none absolute bg-black/52"
                  />
                  <div
                    aria-hidden="true"
                    style={{
                      left: 0,
                      top: `${overlayPct.top}%`,
                      width: `${overlayPct.left}%`,
                      height: `${overlayPct.height}%`,
                    }}
                    className="pointer-events-none absolute bg-black/52"
                  />
                  <div
                    aria-hidden="true"
                    style={{
                      left: `${overlayPct.left + overlayPct.width}%`,
                      top: `${overlayPct.top}%`,
                      width: `${Math.max(0, 100 - overlayPct.left - overlayPct.width)}%`,
                      height: `${overlayPct.height}%`,
                    }}
                    className="pointer-events-none absolute bg-black/52"
                  />

                  <div
                    role="application"
                    aria-label="拖拽移动或缩放图片裁切区域"
                    style={{
                      left: `${overlayPct.left}%`,
                      top: `${overlayPct.top}%`,
                      width: `${overlayPct.width}%`,
                      height: `${overlayPct.height}%`,
                    }}
                    onPointerDown={(event) => beginCropDrag("move", event)}
                    onPointerMove={moveCropDrag}
                    onPointerUp={endCropDrag}
                    onPointerCancel={endCropDrag}
                    className="absolute cursor-move touch-none ring-1 ring-white/95 ring-inset"
                  >
                    {/* 九宫三分参考线 */}
                    <div
                      aria-hidden="true"
                      className={cn(
                        "pointer-events-none absolute inset-0 transition-opacity duration-150",
                        activeDrag ? "opacity-85" : "opacity-40",
                      )}
                    >
                      <div className="absolute top-0 bottom-0 left-1/3 w-px bg-white/55 shadow-[0_0_1px_rgba(0,0,0,0.6)]" />
                      <div className="absolute top-0 bottom-0 left-2/3 w-px bg-white/55 shadow-[0_0_1px_rgba(0,0,0,0.6)]" />
                      <div className="absolute top-1/3 right-0 left-0 h-px bg-white/55 shadow-[0_0_1px_rgba(0,0,0,0.6)]" />
                      <div className="absolute top-2/3 right-0 left-0 h-px bg-white/55 shadow-[0_0_1px_rgba(0,0,0,0.6)]" />
                    </div>

                    {/* 四角 L 型控制柄 */}
                    {(
                      [
                        {
                          id: "nw",
                          pos: "-top-2 -left-2 cursor-nwse-resize",
                          arm: "top-1.5 left-1.5 border-t-[2.5px] border-l-[2.5px]",
                        },
                        {
                          id: "ne",
                          pos: "-top-2 -right-2 cursor-nesw-resize",
                          arm: "top-1.5 right-1.5 border-t-[2.5px] border-r-[2.5px]",
                        },
                        {
                          id: "sw",
                          pos: "-bottom-2 -left-2 cursor-nesw-resize",
                          arm: "bottom-1.5 left-1.5 border-b-[2.5px] border-l-[2.5px]",
                        },
                        {
                          id: "se",
                          pos: "-right-2 -bottom-2 cursor-nwse-resize",
                          arm: "right-1.5 bottom-1.5 border-r-[2.5px] border-b-[2.5px]",
                        },
                      ] as const
                    ).map((corner) => (
                      <div
                        key={corner.id}
                        onPointerDown={(event) => beginCropDrag(corner.id, event)}
                        onPointerMove={moveCropDrag}
                        onPointerUp={endCropDrag}
                        onPointerCancel={endCropDrag}
                        className={cn("absolute z-10 h-4.5 w-4.5 touch-none", corner.pos)}
                      >
                        <span
                          className={cn(
                            "pointer-events-none absolute h-2.5 w-2.5 border-white drop-shadow-[0_1px_1.5px_rgba(0,0,0,0.75)]",
                            corner.arm,
                          )}
                        />
                      </div>
                    ))}

                    {/* 四边中点拉伸柄 */}
                    {(
                      [
                        {
                          id: "n",
                          pos: "-top-2 left-1/2 -translate-x-1/2 h-4 w-7 cursor-ns-resize",
                          bar: "h-[2.5px] w-4",
                        },
                        {
                          id: "s",
                          pos: "-bottom-2 left-1/2 -translate-x-1/2 h-4 w-7 cursor-ns-resize",
                          bar: "h-[2.5px] w-4",
                        },
                        {
                          id: "w",
                          pos: "top-1/2 -left-2 -translate-y-1/2 h-7 w-4 cursor-ew-resize",
                          bar: "h-4 w-[2.5px]",
                        },
                        {
                          id: "e",
                          pos: "top-1/2 -right-2 -translate-y-1/2 h-7 w-4 cursor-ew-resize",
                          bar: "h-4 w-[2.5px]",
                        },
                      ] as const
                    ).map((edge) => (
                      <div
                        key={edge.id}
                        onPointerDown={(event) => beginCropDrag(edge.id, event)}
                        onPointerMove={moveCropDrag}
                        onPointerUp={endCropDrag}
                        onPointerCancel={endCropDrag}
                        className={cn(
                          "absolute z-10 flex touch-none items-center justify-center",
                          edge.pos,
                        )}
                      >
                        <span
                          className={cn(
                            "pointer-events-none rounded-full bg-white shadow-[0_1px_2px_rgba(0,0,0,0.75)]",
                            edge.bar,
                          )}
                        />
                      </div>
                    ))}
                  </div>
                </>
              )}
            </div>
          ) : loadingPreview ? (
            <div className="relative z-10 flex items-center gap-2 text-[12.5px] text-[var(--muted-foreground)]">
              <Loader2 className="h-4 w-4 animate-spin text-[var(--primary)]" />
              正在读取预览…
            </div>
          ) : (
            <div className="relative z-10 flex flex-col items-center gap-1.5 text-[var(--muted-foreground)]">
              <ImageIcon className="h-6 w-6 opacity-60" />
              <span className="text-[12px]">暂无缩略图预览，可直接填写下方像素坐标裁切</span>
            </div>
          )}
        </div>

        {/* 预览框底边高度拖拽柄（双击恢复默认高度） */}
        <div
          role="separator"
          aria-orientation="horizontal"
          aria-label="上下拖动调节预览框高度"
          title="上下拖动调节高度，双击复位"
          onPointerDown={handleStageResizeStart}
          onPointerMove={handleStageResizeMove}
          onPointerUp={handleStageResizeEnd}
          onPointerCancel={handleStageResizeEnd}
          onDoubleClick={() => {
            setDraftHeight(null);
            setStoredPreviewSize((prev) => ({
              ...prev,
              height: DEFAULT_IMAGE_PREVIEW_HEIGHT,
            }));
          }}
          className={cn(
            "group flex h-2.5 w-full cursor-ns-resize touch-none items-center justify-center border-t border-[var(--border)] bg-[var(--surface)] transition-colors hover:bg-[var(--surface-hover)]",
            resizingStage && "bg-[var(--surface-hover)]",
          )}
        >
          <span
            className={cn(
              "h-1 w-9 rounded-full bg-[var(--border-strong)] transition-colors group-hover:bg-[var(--primary)]",
              resizingStage && "bg-[var(--primary)]",
            )}
          />
        </div>

        {/* 框外底栏：当前裁切尺寸 + 全画幅复位 */}
        <div className="flex flex-wrap items-center justify-between gap-2 border-t border-[var(--border)]/80 bg-[color-mix(in_srgb,var(--bg)_45%,var(--surface))] px-3.5 py-2">
          <div className="flex items-center gap-2 font-mono text-[12px] text-[var(--foreground)] tabular-nums">
            <span>
              裁切选区：{cropBox.width} × {cropBox.height} px
            </span>
            {frameW > 0 && frameH > 0 && (
              <span className="text-[var(--muted-foreground)]">
                （原图 {frameW} × {frameH}）
              </span>
            )}
          </div>
          <Button
            variant="ghost"
            size="sm"
            disabled={isFullFrame}
            onClick={handleResetFullFrame}
            className="h-7 px-2 text-[12px]"
          >
            <Maximize2 className="size-3.25" />
            全画幅
          </Button>
        </div>
      </SurfaceCard>

      {/* 比例预设、精确像素与输出配置 */}
      <SurfaceCard className="divide-y divide-[var(--border)]/80 overflow-hidden">
        <div className="flex flex-col gap-2 px-4 py-3 sm:flex-row sm:items-center sm:gap-3">
          <div className="shrink-0 text-[13px] font-medium text-[var(--foreground)] sm:w-[76px]">
            画面比例
          </div>
          <div className="min-w-0 flex-1">
            <SegmentedControl<ImageCropAspectId>
              ariaLabel="裁切画面比例"
              fullWidth
              value={aspectId}
              options={IMAGE_CROP_ASPECT_OPTIONS.map((opt) => ({
                value: opt.value,
                label: opt.label,
              }))}
              onChange={handleSelectAspect}
            />
          </div>
        </div>

        <div className="flex flex-col gap-2 px-4 py-3 sm:flex-row sm:items-start sm:gap-3">
          <div className="shrink-0 text-[13px] font-medium text-[var(--foreground)] sm:w-[76px] sm:pt-5">
            位置与尺寸
          </div>
          <div className="grid min-w-0 flex-1 grid-cols-2 gap-2.5 sm:grid-cols-4">
            <div className="space-y-1">
              <div className="text-[11px] text-[var(--muted-foreground)]">起点 X</div>
              <NumberField
                value={cropBox.x}
                onValueChange={(val) => updateNumericField("x", val)}
                min={0}
                max={frameW > 0 ? Math.max(0, frameW - cropBox.width) : undefined}
                step={1}
                showStepper={false}
                suffix="px"
                ariaLabel="裁切起点 X"
                className="w-full"
              />
            </div>
            <div className="space-y-1">
              <div className="text-[11px] text-[var(--muted-foreground)]">起点 Y</div>
              <NumberField
                value={cropBox.y}
                onValueChange={(val) => updateNumericField("y", val)}
                min={0}
                max={frameH > 0 ? Math.max(0, frameH - cropBox.height) : undefined}
                step={1}
                showStepper={false}
                suffix="px"
                ariaLabel="裁切起点 Y"
                className="w-full"
              />
            </div>
            <div className="space-y-1">
              <div className="text-[11px] text-[var(--muted-foreground)]">宽度</div>
              <NumberField
                value={cropBox.width}
                onValueChange={(val) => updateNumericField("width", val)}
                min={1}
                max={frameW > 0 ? frameW : undefined}
                step={1}
                showStepper={false}
                suffix="px"
                ariaLabel="裁切宽度"
                className="w-full"
              />
            </div>
            <div className="space-y-1">
              <div className="text-[11px] text-[var(--muted-foreground)]">高度</div>
              <NumberField
                value={cropBox.height}
                onValueChange={(val) => updateNumericField("height", val)}
                min={1}
                max={frameH > 0 ? frameH : undefined}
                step={1}
                showStepper={false}
                suffix="px"
                ariaLabel="裁切高度"
                className="w-full"
              />
            </div>
          </div>
        </div>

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
          disabled={submitting || entries.length === 0 || cropBox.width < 1 || cropBox.height < 1}
          onClick={() => void handleRunCrop()}
        >
          <Crop className="size-4" />
          裁切 {entries.length} 张图片（{cropBox.width} × {cropBox.height}）
        </Button>
      </div>
    </div>
  );
}
