import { useAtom } from "jotai";
import {
  Crosshair,
  Eye,
  Image as ImageIcon,
  Loader2,
  Pipette,
  ScanText,
  Sparkles,
  Trash2,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { Button } from "@/components/ui/Button";
import { SurfaceCard } from "@/components/ui/Card";
import { ColorPicker } from "@/components/ui/ColorPicker";
import { NumberField } from "@/components/ui/NumberField";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { OutputDirField } from "@/components/ui/SettingRow";
import { Slider } from "@/components/ui/Slider";
import { useApp } from "@/context/AppContext";
import {
  computeSuffixedOutput,
  pickScreenColor,
  readImagePreviewBytes,
  resolveParentDir,
  runBriefCommand,
} from "@/lib/bridge";
import { isEditableTarget } from "@/lib/clipboardImage";
import { cn } from "@/lib/cn";
import { displayLeafName } from "@/lib/format";
import { detectPreviewMime, extractFileExtension } from "@/lib/mediaSpec";
import { clampNumber } from "@/lib/timelineSpec";
import {
  DEFAULT_IMAGE_PREVIEW_HEIGHT,
  imagePreviewSizeAtom,
} from "@/store/preferences";
import { isNull, isNumber, isString } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

export interface ImageRedactStudioProps {
  sourcePath: string;
  fromClipboard: boolean;
  outDirOverride: string;
  defaultDir: string;
  fileCard?: ReactNode;
  onChangeOutDir: (dir: string) => void;
  onPickOutDir: () => void;
  onClear: () => void;
}

type RedactWorkMode = "mosaic" | "blur" | "solid";

type BoxDragHandle =
  | "draw"
  | "move"
  | "nw"
  | "n"
  | "ne"
  | "e"
  | "se"
  | "s"
  | "sw"
  | "w";

interface RedactBoxItem {
  id: string;
  x: number;
  y: number;
  width: number;
  height: number;
  mode: RedactWorkMode;
  strength: number;
  color: string;
  autoColor: boolean;
  source: "manual" | "ocr";
  text?: string;
}

interface SourcePixelCache {
  width: number;
  height: number;
  data: Uint8ClampedArray;
}

interface LoupeHoverState {
  stageX: number;
  stageY: number;
  imgX: number;
  imgY: number;
  hex: string;
  avg3x3: boolean;
}

interface OcrMatchedBoxPayload {
  text?: string;
  x?: number;
  y?: number;
  width?: number;
  height?: number;
}

/** 预览舞台最小可拖高度（px） */
const STAGE_MIN_HEIGHT_PX = 200;

/** 预览舞台最大可拖高度（px） */
const STAGE_MAX_HEIGHT_PX = 640;

/** 舞台四周留白（px） */
const STAGE_PADDING_PX = 16;

/** 打码区域最小边长（px） */
const MIN_REDACT_SIDE_PX = 8;

/** 马赛克块尺寸范围与默认值（px） */
const MOSAIC_MIN_PX = 4;
const MOSAIC_MAX_PX = 160;
const DEFAULT_MOSAIC_STRENGTH = 20;

/** 高斯模糊半径范围与默认值（px） */
const BLUR_MIN_PX = 2;
const BLUR_MAX_PX = 100;
const DEFAULT_BLUR_STRENGTH = 16;

/** 纯色块默认填充色 */
const DEFAULT_SOLID_COLOR = "#111827";

/** 图内吸管放大镜采样像素格边长（奇数确保正中对齐目标像素） */
const LOUPE_GRID_CELLS = 11;

/** 放大镜每格渲染边长（px） */
const LOUPE_CELL_PX = 10;

/** 放大镜圆盘直径（px） */
const LOUPE_DIAMETER_PX = LOUPE_GRID_CELLS * LOUPE_CELL_PX;

/** 透明图棋盘格背景 */
const REDACT_CHECKERBOARD_STYLE: React.CSSProperties = {
  backgroundImage:
    "linear-gradient(45deg, rgba(148,163,184,0.16) 25%, transparent 25%), linear-gradient(-45deg, rgba(148,163,184,0.16) 25%, transparent 25%), linear-gradient(45deg, transparent 75%, rgba(148,163,184,0.16) 75%), linear-gradient(-45deg, transparent 75%, rgba(148,163,184,0.16) 75%)",
  backgroundSize: "14px 14px",
  backgroundPosition: "0 0, 0 7px, 7px -7px, -7px 0",
};

const RESIZE_HANDLES: {
  id: Exclude<BoxDragHandle, "draw" | "move">;
  className: string;
  cursor: string;
}[] = [
  { id: "nw", className: "-left-1.5 -top-1.5", cursor: "nwse-resize" },
  { id: "n", className: "left-1/2 -top-1.5 -translate-x-1/2", cursor: "ns-resize" },
  { id: "ne", className: "-right-1.5 -top-1.5", cursor: "nesw-resize" },
  { id: "e", className: "-right-1.5 top-1/2 -translate-y-1/2", cursor: "ew-resize" },
  { id: "se", className: "-right-1.5 -bottom-1.5", cursor: "nwse-resize" },
  { id: "s", className: "left-1/2 -bottom-1.5 -translate-x-1/2", cursor: "ns-resize" },
  { id: "sw", className: "-left-1.5 -bottom-1.5", cursor: "nesw-resize" },
  { id: "w", className: "-left-1.5 top-1/2 -translate-y-1/2", cursor: "ew-resize" },
];

function safeRedactedExt(sourcePath: string): string {
  const ext = extractFileExtension(sourcePath).toLowerCase();
  if (ext === ".jpg" || ext === ".jpeg" || ext === ".webp") {
    return ext;
  }
  return ".png";
}

function clampRedactBox(
  box: Pick<RedactBoxItem, "x" | "y" | "width" | "height">,
  frameW: number,
  frameH: number,
): Pick<RedactBoxItem, "x" | "y" | "width" | "height"> {
  const maxW = Math.max(1, Math.round(frameW));
  const maxH = Math.max(1, Math.round(frameH));
  const minW = Math.min(MIN_REDACT_SIDE_PX, maxW);
  const minH = Math.min(MIN_REDACT_SIDE_PX, maxH);
  const width = Math.round(clampNumber(box.width, minW, maxW));
  const height = Math.round(clampNumber(box.height, minH, maxH));
  const x = Math.round(clampNumber(box.x, 0, Math.max(0, maxW - width)));
  const y = Math.round(clampNumber(box.y, 0, Math.max(0, maxH - height)));
  return { x, y, width, height };
}

function applyRedactHandleDelta(
  origin: Pick<RedactBoxItem, "x" | "y" | "width" | "height">,
  handle: Exclude<BoxDragHandle, "draw">,
  dxPx: number,
  dyPx: number,
  frameW: number,
  frameH: number,
): Pick<RedactBoxItem, "x" | "y" | "width" | "height"> {
  if (handle === "move") {
    return clampRedactBox(
      {
        x: origin.x + dxPx,
        y: origin.y + dyPx,
        width: origin.width,
        height: origin.height,
      },
      frameW,
      frameH,
    );
  }

  const maxW = Math.max(1, Math.round(frameW));
  const maxH = Math.max(1, Math.round(frameH));
  const minW = Math.min(MIN_REDACT_SIDE_PX, maxW);
  const minH = Math.min(MIN_REDACT_SIDE_PX, maxH);

  let left = origin.x;
  let right = origin.x + origin.width;
  let top = origin.y;
  let bottom = origin.y + origin.height;

  if (handle.includes("w")) {
    left = clampNumber(origin.x + dxPx, 0, right - minW);
  }
  if (handle.includes("e")) {
    right = clampNumber(origin.x + origin.width + dxPx, left + minW, maxW);
  }
  if (handle.includes("n")) {
    top = clampNumber(origin.y + dyPx, 0, bottom - minH);
  }
  if (handle.includes("s")) {
    bottom = clampNumber(origin.y + origin.height + dyPx, top + minH, maxH);
  }

  return clampRedactBox(
    {
      x: Math.round(left),
      y: Math.round(top),
      width: Math.round(right - left),
      height: Math.round(bottom - top),
    },
    maxW,
    maxH,
  );
}

function clampStrengthForMode(mode: RedactWorkMode, value: number): number {
  return mode === "mosaic"
    ? Math.round(clampNumber(value, MOSAIC_MIN_PX, MOSAIC_MAX_PX))
    : Math.round(clampNumber(value, BLUR_MIN_PX, BLUR_MAX_PX));
}

function normalizeHexColor(raw: string): string {
  const trimmed = raw.trim();
  const hex = trimmed.startsWith("#") ? trimmed.slice(1) : trimmed;
  if (/^[0-9a-fA-F]{6}$/.test(hex)) {
    return `#${hex.toUpperCase()}`;
  }
  if (/^[0-9a-fA-F]{3}$/.test(hex)) {
    const expanded = hex
      .split("")
      .map((ch) => ch + ch)
      .join("")
      .toUpperCase();
    return `#${expanded}`;
  }
  return DEFAULT_SOLID_COLOR;
}

function rgbToHex(r: number, g: number, b: number): string {
  const toHex = (val: number) =>
    Math.max(0, Math.min(255, Math.round(val)))
      .toString(16)
      .padStart(2, "0")
      .toUpperCase();
  return `#${toHex(r)}${toHex(g)}${toHex(b)}`;
}

/** 与 Rust 侧 `sample_perimeter_median_rgba` 1:1 同源：采样选框外圈 2px 像素中位数作为鲁棒底色 */
function samplePerimeterMedianHex(
  cache: SourcePixelCache | null,
  box: Pick<RedactBoxItem, "x" | "y" | "width" | "height">,
): string {
  if (!cache || cache.width <= 0 || cache.height <= 0 || box.width <= 0 || box.height <= 0) {
    return DEFAULT_SOLID_COLOR;
  }
  const { width: imgW, height: imgH, data } = cache;
  const x0 = Math.max(0, Math.min(imgW - 1, Math.round(box.x)));
  const y0 = Math.max(0, Math.min(imgH - 1, Math.round(box.y)));
  const x1 = Math.max(x0 + 1, Math.min(imgW, Math.round(box.x + box.width)));
  const y1 = Math.max(y0 + 1, Math.min(imgH, Math.round(box.y + box.height)));

  const reds: number[] = [];
  const greens: number[] = [];
  const blues: number[] = [];
  const pushPx = (px: number, py: number) => {
    const off = (py * imgW + px) * 4;
    reds.push(data[off]);
    greens.push(data[off + 1]);
    blues.push(data[off + 2]);
  };

  const ring = 2;
  const ox0 = Math.max(0, x0 - ring);
  const oy0 = Math.max(0, y0 - ring);
  const ox1 = Math.min(imgW, x1 + ring);
  const oy1 = Math.min(imgH, y1 + ring);

  for (let py = oy0; py < y0; py += 1) {
    for (let px = ox0; px < ox1; px += 1) pushPx(px, py);
  }
  for (let py = y1; py < oy1; py += 1) {
    for (let px = ox0; px < ox1; px += 1) pushPx(px, py);
  }
  for (let py = y0; py < y1; py += 1) {
    for (let px = ox0; px < x0; px += 1) pushPx(px, py);
    for (let px = x1; px < ox1; px += 1) pushPx(px, py);
  }

  if (reds.length === 0) {
    for (let px = x0; px < x1; px += 1) {
      pushPx(px, y0);
      if (y1 - 1 > y0) pushPx(px, y1 - 1);
    }
    for (let py = y0 + 1; py < y1 - 1; py += 1) {
      pushPx(x0, py);
      if (x1 - 1 > x0) pushPx(x1 - 1, py);
    }
  }
  if (reds.length === 0) {
    return DEFAULT_SOLID_COLOR;
  }
  const median = (vals: number[]) => {
    vals.sort((a, b) => a - b);
    return vals[Math.floor(vals.length / 2)];
  };
  return rgbToHex(median(reds), median(greens), median(blues));
}

function sampleCachePixelHex(
  cache: SourcePixelCache | null,
  imgX: number,
  imgY: number,
  avg3x3: boolean,
): string | null {
  if (!cache || cache.width <= 0 || cache.height <= 0) {
    return null;
  }
  const cx = Math.floor(clampNumber(imgX, 0, cache.width - 1));
  const cy = Math.floor(clampNumber(imgY, 0, cache.height - 1));
  if (!avg3x3) {
    const off = (cy * cache.width + cx) * 4;
    return rgbToHex(cache.data[off], cache.data[off + 1], cache.data[off + 2]);
  }
  let sumR = 0;
  let sumG = 0;
  let sumB = 0;
  let count = 0;
  for (let dy = -1; dy <= 1; dy += 1) {
    const py = cy + dy;
    if (py < 0 || py >= cache.height) continue;
    for (let dx = -1; dx <= 1; dx += 1) {
      const px = cx + dx;
      if (px < 0 || px >= cache.width) continue;
      const off = (py * cache.width + px) * 4;
      sumR += cache.data[off];
      sumG += cache.data[off + 1];
      sumB += cache.data[off + 2];
      count += 1;
    }
  }
  return count > 0 ? rgbToHex(sumR / count, sumG / count, sumB / count) : null;
}

/**
 * 独立图片打码工作台（手动框选 + 离线 OCR 隐私定位 + 所见即所得实时预览）：
 * - 预览框保持纯净画面，不叠加浮标或胶囊文字；
 * - 空白处拖拽画框、框内拖拽移动、八向手柄缩放、右键框体或按 Delete/Backspace 直接删除；
 * - 马赛克与高斯模糊实时在同源 Canvas 上按原图比例精确渲染，导出走纯 Rust `zpack image redact`。
 */
export function ImageRedactStudio({
  sourcePath,
  fromClipboard,
  outDirOverride,
  defaultDir,
  fileCard,
  onChangeOutDir,
  onPickOutDir,
  onClear,
}: ImageRedactStudioProps) {
  const { launchTask, pushToast } = useApp();
  const [storedPreviewSize, setStoredPreviewSize] = useAtom(imagePreviewSizeAtom);
  const [draftHeight, setDraftHeight] = useState<number | null>(null);
  const [resizingStage, setResizingStage] = useState(false);

  const [objectUrl, setObjectUrl] = useState<string | null>(null);
  const [loadingPreview, setLoadingPreview] = useState(false);
  const [naturalSize, setNaturalSize] = useState<{ width: number; height: number } | null>(null);
  const [stageSize, setStageSize] = useState<{ width: number; height: number } | null>(null);
  const [imageReadyTick, setImageReadyTick] = useState(0);

  const [defaultMode, setDefaultMode] = useState<RedactWorkMode>("mosaic");
  const [defaultMosaicStrength, setDefaultMosaicStrength] = useState<number>(DEFAULT_MOSAIC_STRENGTH);
  const [defaultBlurStrength, setDefaultBlurStrength] = useState<number>(DEFAULT_BLUR_STRENGTH);
  const [defaultSolidColor, setDefaultSolidColor] = useState<string>(DEFAULT_SOLID_COLOR);
  const [defaultAutoColor, setDefaultAutoColor] = useState<boolean>(false);
  const [pickingColor, setPickingColor] = useState(false);
  const [pickingScreenColor, setPickingScreenColor] = useState(false);
  const [loupeState, setLoupeState] = useState<LoupeHoverState | null>(null);

  const [regions, setRegions] = useState<RedactBoxItem[]>([]);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [draftDrawBox, setDraftDrawBox] = useState<Pick<
    RedactBoxItem,
    "x" | "y" | "width" | "height"
  > | null>(null);
  const [compareOriginal, setCompareOriginal] = useState(false);

  // OCR 自动定位配置
  const [ocrAvailable, setOcrAvailable] = useState(true);
  const [ocrNote, setOcrNote] = useState("");
  const [ocrPhone, setOcrPhone] = useState(true);
  const [ocrEmail, setOcrEmail] = useState(true);
  const [ocrDigits, setOcrDigits] = useState(true);
  const [ocrAllText, setOcrAllText] = useState(false);
  const [ocrCustomKeywords, setOcrCustomKeywords] = useState("");
  const [scanningOcr, setScanningOcr] = useState(false);
  const [submitting, setSubmitting] = useState(false);

  const stageRef = useRef<HTMLDivElement | null>(null);
  const imgRef = useRef<HTMLImageElement | null>(null);
  const overlayCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const offscreenCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const loupeCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const sourcePixelsRef = useRef<SourcePixelCache | null>(null);
  const seqRef = useRef(1);
  const latestHeightRef = useRef<number>(storedPreviewSize.height);
  const resizeDragRef = useRef<{ startY: number; startHeight: number } | null>(null);
  const boxDragRef = useRef<{
    handle: BoxDragHandle;
    regionId: string | null;
    originBox: Pick<RedactBoxItem, "x" | "y" | "width" | "height">;
    anchorImgX: number;
    anchorImgY: number;
    startClientX: number;
    startClientY: number;
  } | null>(null);

  const stageHeight = defaultTo(draftHeight, storedPreviewSize.height);

  // 探测系统离线 OCR 可用性（仅影响“智能定位”按钮，手动框选始终可用）
  useEffect(() => {
    let cancelled = false;
    void runBriefCommand(["image", "ocr-detect"])
      .then((reply) => {
        if (cancelled) return;
        if (reply.exit_code === 0 && reply.data) {
          const parsed = JSON.parse(reply.data) as { available?: boolean; note?: string };
          setOcrAvailable(parsed.available === true);
          setOcrNote(isString(parsed.note) ? parsed.note : "");
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, []);

  // 加载同源内存预览图（零 CORS 污染，Canvas 可直接读取像素实时绘制马赛克）
  useEffect(() => {
    setRegions([]);
    setSelectedId(null);
    setDraftDrawBox(null);
    setPickingColor(false);
    setLoupeState(null);
    sourcePixelsRef.current = null;
    setNaturalSize(null);
    if (!sourcePath) {
      setObjectUrl(null);
      return;
    }
    let cancelled = false;
    let createdUrl: string | null = null;
    setLoadingPreview(true);
    setObjectUrl(null);

    void readImagePreviewBytes(sourcePath)
      .then((bytes) => {
        if (cancelled) return;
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
  }, [sourcePath]);

  // 监听舞台容器尺寸
  useEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const sync = () => {
      const rect = el.getBoundingClientRect();
      if (rect.width > 0 && rect.height > 0) {
        setStageSize({ width: rect.width, height: rect.height });
      }
    };
    sync();
    const observer = new ResizeObserver(sync);
    observer.observe(el);
    return () => observer.disconnect();
  }, [stageHeight]);

  // 计算图片在舞台内的精确适配矩形
  const displayRect = useMemo(() => {
    if (!naturalSize || !stageSize || naturalSize.width <= 0 || naturalSize.height <= 0) {
      return null;
    }
    const availW = Math.max(40, stageSize.width - STAGE_PADDING_PX * 2);
    const availH = Math.max(40, stageSize.height - STAGE_PADDING_PX * 2);
    const scale = Math.min(availW / naturalSize.width, availH / naturalSize.height);
    const width = Math.max(1, naturalSize.width * scale);
    const height = Math.max(1, naturalSize.height * scale);
    const left = (stageSize.width - width) / 2;
    const top = (stageSize.height - height) / 2;
    return { left, top, width, height, scale };
  }, [naturalSize, stageSize]);

  const selectedRegion = useMemo(
    () => defaultTo(regions.find((item) => item.id === selectedId), null),
    [regions, selectedId],
  );

  const activeMode: RedactWorkMode = selectedRegion ? selectedRegion.mode : defaultMode;
  const activeStrength: number = selectedRegion
    ? selectedRegion.strength
    : activeMode === "mosaic"
      ? defaultMosaicStrength
      : defaultBlurStrength;
  const activeAutoColor: boolean = selectedRegion ? selectedRegion.autoColor : defaultAutoColor;
  const activeColor: string = selectedRegion
    ? selectedRegion.autoColor
      ? samplePerimeterMedianHex(sourcePixelsRef.current, selectedRegion)
      : selectedRegion.color
    : defaultSolidColor;

  const removeRegion = useCallback((id: string) => {
    setRegions((prev) => prev.filter((item) => item.id !== id));
    setSelectedId((curr) => (curr === id ? null : curr));
  }, []);

  // Delete / Backspace 删除当前选中打码区域；Esc 退出图上吸管取色模式
  useEffect(() => {
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape" && pickingColor) {
        event.preventDefault();
        setPickingColor(false);
        setLoupeState(null);
        return;
      }
      if (!selectedId) return;
      if (event.key !== "Delete" && event.key !== "Backspace") return;
      if (isEditableTarget(event.target)) return;
      event.preventDefault();
      removeRegion(selectedId);
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [selectedId, pickingColor, removeRegion]);

  // 实时渲染马赛克与高斯模糊预览 Canvas
  useEffect(() => {
    const canvas = overlayCanvasRef.current;
    const imgEl = imgRef.current;
    if (!canvas || !displayRect || !naturalSize || !imgEl || !imgEl.complete || imgEl.naturalWidth <= 0) {
      return;
    }
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const pixelW = Math.max(1, Math.round(displayRect.width * dpr));
    const pixelH = Math.max(1, Math.round(displayRect.height * dpr));
    if (canvas.width !== pixelW || canvas.height !== pixelH) {
      canvas.width = pixelW;
      canvas.height = pixelH;
    }
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, displayRect.width, displayRect.height);

    if (compareOriginal) {
      return;
    }

    const activeList: Pick<
      RedactBoxItem,
      "x" | "y" | "width" | "height" | "mode" | "strength" | "color" | "autoColor"
    >[] = draftDrawBox
      ? [
          ...regions,
          {
            ...draftDrawBox,
            mode: defaultMode,
            strength: defaultMode === "mosaic" ? defaultMosaicStrength : defaultBlurStrength,
            color: defaultSolidColor,
            autoColor: defaultAutoColor,
          },
        ]
      : regions;

    if (activeList.length === 0) {
      return;
    }

    if (!offscreenCanvasRef.current) {
      offscreenCanvasRef.current = document.createElement("canvas");
    }
    const offscreen = offscreenCanvasRef.current;
    const offCtx = offscreen.getContext("2d");

    for (const box of activeList) {
      if (box.width < 2 || box.height < 2) continue;
      const dx = box.x * displayRect.scale;
      const dy = box.y * displayRect.scale;
      const dw = box.width * displayRect.scale;
      const dh = box.height * displayRect.scale;

      if (box.mode === "solid") {
        const resolvedColor = box.autoColor
          ? samplePerimeterMedianHex(sourcePixelsRef.current, box)
          : normalizeHexColor(box.color);
        ctx.save();
        ctx.fillStyle = resolvedColor;
        ctx.fillRect(dx, dy, dw, dh);
        ctx.restore();
      } else if (box.mode === "mosaic" && offCtx) {
        const cellPx = Math.max(2, box.strength);
        const cols = Math.max(1, Math.ceil(box.width / cellPx));
        const rows = Math.max(1, Math.ceil(box.height / cellPx));
        if (offscreen.width !== cols) offscreen.width = cols;
        if (offscreen.height !== rows) offscreen.height = rows;
        offCtx.clearRect(0, 0, cols, rows);
        offCtx.imageSmoothingEnabled = true;
        offCtx.drawImage(
          imgEl,
          box.x,
          box.y,
          box.width,
          box.height,
          0,
          0,
          cols,
          rows,
        );
        ctx.save();
        ctx.beginPath();
        ctx.rect(dx, dy, dw, dh);
        ctx.clip();
        ctx.imageSmoothingEnabled = false;
        ctx.drawImage(offscreen, 0, 0, cols, rows, dx, dy, dw, dh);
        ctx.restore();
      } else {
        const displaySigma = Math.max(1.2, box.strength * displayRect.scale);
        ctx.save();
        ctx.beginPath();
        ctx.rect(dx, dy, dw, dh);
        ctx.clip();
        ctx.filter = `blur(${displaySigma.toFixed(2)}px)`;
        ctx.drawImage(imgEl, 0, 0, displayRect.width, displayRect.height);
        ctx.restore();
      }
    }
  }, [
    regions,
    draftDrawBox,
    displayRect,
    naturalSize,
    compareOriginal,
    imageReadyTick,
    defaultMode,
    defaultMosaicStrength,
    defaultBlurStrength,
    defaultSolidColor,
    defaultAutoColor,
  ]);

  // 绘制 11×11 像素网格高清放大镜圆镜
  useEffect(() => {
    const canvas = loupeCanvasRef.current;
    const cache = sourcePixelsRef.current;
    if (!pickingColor || !loupeState || !canvas || !cache) {
      return;
    }
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const half = Math.floor(LOUPE_GRID_CELLS / 2);
    const centerPx = Math.floor(clampNumber(loupeState.imgX, 0, cache.width - 1));
    const centerPy = Math.floor(clampNumber(loupeState.imgY, 0, cache.height - 1));

    ctx.clearRect(0, 0, LOUPE_DIAMETER_PX, LOUPE_DIAMETER_PX);
    for (let row = 0; row < LOUPE_GRID_CELLS; row += 1) {
      const py = centerPy + (row - half);
      for (let col = 0; col < LOUPE_GRID_CELLS; col += 1) {
        const px = centerPx + (col - half);
        const rx = col * LOUPE_CELL_PX;
        const ry = row * LOUPE_CELL_PX;
        if (px < 0 || px >= cache.width || py < 0 || py >= cache.height) {
          ctx.fillStyle = (row + col) % 2 === 0 ? "#E2E8F0" : "#CBD5E1";
        } else {
          const off = (py * cache.width + px) * 4;
          ctx.fillStyle = `rgb(${cache.data[off]}, ${cache.data[off + 1]}, ${cache.data[off + 2]})`;
        }
        ctx.fillRect(rx, ry, LOUPE_CELL_PX, LOUPE_CELL_PX);
      }
    }

    // 细像素网格线
    ctx.strokeStyle = "rgba(15, 23, 42, 0.16)";
    ctx.lineWidth = 1;
    for (let i = 1; i < LOUPE_GRID_CELLS; i += 1) {
      const pos = i * LOUPE_CELL_PX + 0.5;
      ctx.beginPath();
      ctx.moveTo(pos, 0);
      ctx.lineTo(pos, LOUPE_DIAMETER_PX);
      ctx.stroke();
      ctx.beginPath();
      ctx.moveTo(0, pos);
      ctx.lineTo(LOUPE_DIAMETER_PX, pos);
      ctx.stroke();
    }

    // 正中目标像素框（按住 Shift 显示 3×3 抗噪均值采样框）
    const spanCells = loupeState.avg3x3 ? 3 : 1;
    const startCell = half - Math.floor(spanCells / 2);
    const tx = startCell * LOUPE_CELL_PX;
    const ty = startCell * LOUPE_CELL_PX;
    const tSize = spanCells * LOUPE_CELL_PX;
    ctx.strokeStyle = "#FFFFFF";
    ctx.lineWidth = 2.5;
    ctx.strokeRect(tx + 0.5, ty + 0.5, tSize - 1, tSize - 1);
    ctx.strokeStyle = "#0F172A";
    ctx.lineWidth = 1.25;
    ctx.strokeRect(tx + 1.5, ty + 1.5, tSize - 3, tSize - 3);
  }, [pickingColor, loupeState]);

  // 舞台底边拖拽调高
  const handleStageResizeDown = (event: React.PointerEvent<HTMLDivElement>) => {
    event.preventDefault();
    event.currentTarget.setPointerCapture(event.pointerId);
    resizeDragRef.current = { startY: event.clientY, startHeight: stageHeight };
    latestHeightRef.current = stageHeight;
    setResizingStage(true);
  };

  const handleStageResizeMove = (event: React.PointerEvent<HTMLDivElement>) => {
    const drag = resizeDragRef.current;
    if (!drag) return;
    const nextH = Math.round(
      clampNumber(drag.startHeight + (event.clientY - drag.startY), STAGE_MIN_HEIGHT_PX, STAGE_MAX_HEIGHT_PX),
    );
    latestHeightRef.current = nextH;
    setDraftHeight(nextH);
  };

  const handleStageResizeUp = (event: React.PointerEvent<HTMLDivElement>) => {
    if (!resizeDragRef.current) return;
    resizeDragRef.current = null;
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
    setStoredPreviewSize((prev) => ({ ...prev, height: latestHeightRef.current }));
    setDraftHeight(null);
    setResizingStage(false);
  };

  const handleResetStageHeight = () => {
    setDraftHeight(null);
    setStoredPreviewSize((prev) => ({ ...prev, height: DEFAULT_IMAGE_PREVIEW_HEIGHT }));
  };

  // 将指针坐标换算到原图像素坐标
  const clientToImagePoint = useCallback(
    (clientX: number, clientY: number): { x: number; y: number } | null => {
      const stageEl = stageRef.current;
      if (!stageEl || !displayRect || !naturalSize) return null;
      const rect = stageEl.getBoundingClientRect();
      const relX = (clientX - rect.left - displayRect.left) / displayRect.scale;
      const relY = (clientY - rect.top - displayRect.top) / displayRect.scale;
      return {
        x: clampNumber(relX, 0, naturalSize.width),
        y: clampNumber(relY, 0, naturalSize.height),
      };
    },
    [displayRect, naturalSize],
  );

  // 从缓存原图像素采样精确颜色（支持 1×1 单像素与 Shift 3×3 抗噪均值，毫秒级无重绘开销）
  const sampleColorAtImagePoint = useCallback(
    (imgX: number, imgY: number, avg3x3 = false): string | null => {
      return sampleCachePixelHex(sourcePixelsRef.current, imgX, imgY, avg3x3);
    },
    [],
  );

  const handleColorChange = useCallback(
    (rawColor: string) => {
      const trimmed = rawColor.trim();
      const hex = trimmed.startsWith("#") ? trimmed.slice(1) : trimmed;
      if (!/^[0-9a-fA-F]{3}$/.test(hex) && !/^[0-9a-fA-F]{6}$/.test(hex)) {
        return;
      }
      const normalized = normalizeHexColor(trimmed);
      setDefaultSolidColor(normalized);
      setDefaultAutoColor(false);
      if (selectedId) {
        setRegions((prev) =>
          prev.map((item) =>
            item.id === selectedId
              ? { ...item, color: normalized, autoColor: false }
              : item,
          ),
        );
      }
    },
    [selectedId],
  );

  const handleToggleAutoColor = useCallback(() => {
    const nextAuto = !activeAutoColor;
    setDefaultAutoColor(nextAuto);
    if (nextAuto) {
      setPickingColor(false);
      setLoupeState(null);
    }
    if (selectedId) {
      setRegions((prev) =>
        prev.map((item) =>
          item.id === selectedId ? { ...item, autoColor: nextAuto } : item,
        ),
      );
    }
  }, [activeAutoColor, selectedId]);

  const handlePickScreenColor = async () => {
    setPickingColor(false);
    setLoupeState(null);
    setPickingScreenColor(true);
    try {
      const sampled = await pickScreenColor();
      if (sampled) {
        handleColorChange(sampled);
        pushToast("success", `已从屏幕取色 ${sampled}`);
      }
    } catch (error) {
      pushToast("error", `屏幕取色失败：${String(error)}`);
    } finally {
      setPickingScreenColor(false);
    }
  };

  const updateLoupeFromClient = useCallback(
    (clientX: number, clientY: number, avg3x3: boolean) => {
      const stageEl = stageRef.current;
      if (!stageEl || !displayRect || !naturalSize) return;
      const pt = clientToImagePoint(clientX, clientY);
      if (!pt) return;
      const hex = sampleColorAtImagePoint(pt.x, pt.y, avg3x3);
      if (!hex) return;
      const rect = stageEl.getBoundingClientRect();
      setLoupeState({
        stageX: clientX - rect.left,
        stageY: clientY - rect.top,
        imgX: pt.x,
        imgY: pt.y,
        hex,
        avg3x3,
      });
    },
    [clientToImagePoint, displayRect, naturalSize, sampleColorAtImagePoint],
  );

  // 空白画布处拖拽绘制新框；若处于图上吸管取色模式则直接采样该像素色值
  const handleOverlayPointerDown = (event: React.PointerEvent<HTMLDivElement>) => {
    if (event.button !== 0 || !displayRect || !naturalSize) return;
    const pt = clientToImagePoint(event.clientX, event.clientY);
    if (!pt) return;
    event.preventDefault();
    if (pickingColor) {
      const sampled = sampleColorAtImagePoint(pt.x, pt.y, event.shiftKey);
      setPickingColor(false);
      setLoupeState(null);
      if (sampled) {
        handleColorChange(sampled);
        pushToast(
          "success",
          `已取色 ${sampled}${event.shiftKey ? "（3×3 均值）" : ""}`,
        );
      }
      return;
    }
    event.currentTarget.setPointerCapture(event.pointerId);
    setSelectedId(null);
    boxDragRef.current = {
      handle: "draw",
      regionId: null,
      originBox: { x: pt.x, y: pt.y, width: 0, height: 0 },
      anchorImgX: pt.x,
      anchorImgY: pt.y,
      startClientX: event.clientX,
      startClientY: event.clientY,
    };
    setDraftDrawBox({ x: Math.round(pt.x), y: Math.round(pt.y), width: 0, height: 0 });
  };

  // 框体拖动或八向缩放（吸管取色态下点击框体位置同样采样原图底色）
  const startBoxInteraction = (
    region: RedactBoxItem,
    handle: Exclude<BoxDragHandle, "draw">,
    event: React.PointerEvent<HTMLDivElement>,
  ) => {
    if (event.button !== 0 || !displayRect || !naturalSize) return;
    event.preventDefault();
    event.stopPropagation();
    if (pickingColor) {
      const pt = clientToImagePoint(event.clientX, event.clientY);
      setPickingColor(false);
      setLoupeState(null);
      if (pt) {
        const sampled = sampleColorAtImagePoint(pt.x, pt.y, event.shiftKey);
        if (sampled) {
          handleColorChange(sampled);
          pushToast(
            "success",
            `已取色 ${sampled}${event.shiftKey ? "（3×3 均值）" : ""}`,
          );
        }
      }
      return;
    }
    event.currentTarget.setPointerCapture(event.pointerId);
    setSelectedId(region.id);
    boxDragRef.current = {
      handle,
      regionId: region.id,
      originBox: {
        x: region.x,
        y: region.y,
        width: region.width,
        height: region.height,
      },
      anchorImgX: 0,
      anchorImgY: 0,
      startClientX: event.clientX,
      startClientY: event.clientY,
    };
  };

  const handleDragMove = (event: React.PointerEvent<HTMLDivElement>) => {
    if (pickingColor) {
      updateLoupeFromClient(event.clientX, event.clientY, event.shiftKey);
      return;
    }
    const drag = boxDragRef.current;
    if (!drag || !displayRect || !naturalSize) return;

    if (drag.handle === "draw") {
      const pt = clientToImagePoint(event.clientX, event.clientY);
      if (!pt) return;
      const x = Math.min(drag.anchorImgX, pt.x);
      const y = Math.min(drag.anchorImgY, pt.y);
      const width = Math.abs(pt.x - drag.anchorImgX);
      const height = Math.abs(pt.y - drag.anchorImgY);
      setDraftDrawBox({
        x: Math.round(x),
        y: Math.round(y),
        width: Math.round(width),
        height: Math.round(height),
      });
      return;
    }

    if (!drag.regionId) return;
    const dxImg = (event.clientX - drag.startClientX) / displayRect.scale;
    const dyImg = (event.clientY - drag.startClientY) / displayRect.scale;
    const nextBox = applyRedactHandleDelta(
      drag.originBox,
      drag.handle,
      dxImg,
      dyImg,
      naturalSize.width,
      naturalSize.height,
    );
    setRegions((prev) =>
      prev.map((item) => (item.id === drag.regionId ? { ...item, ...nextBox } : item)),
    );
  };

  const handleDragUp = (event: React.PointerEvent<HTMLDivElement>) => {
    const drag = boxDragRef.current;
    if (!drag) return;
    boxDragRef.current = null;
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }

    if (drag.handle === "draw" && naturalSize) {
      const pt = clientToImagePoint(event.clientX, event.clientY);
      setDraftDrawBox(null);
      if (!pt) return;
      const rawW = Math.abs(pt.x - drag.anchorImgX);
      const rawH = Math.abs(pt.y - drag.anchorImgY);
      if (rawW < 4 || rawH < 4) {
        return;
      }
      const clamped = clampRedactBox(
        {
          x: Math.min(drag.anchorImgX, pt.x),
          y: Math.min(drag.anchorImgY, pt.y),
          width: rawW,
          height: rawH,
        },
        naturalSize.width,
        naturalSize.height,
      );
      const nextId = `redact-${seqRef.current++}`;
      const strength =
        defaultMode === "mosaic" ? defaultMosaicStrength : defaultBlurStrength;
      setRegions((prev) => [
        ...prev,
        {
          id: nextId,
          ...clamped,
          mode: defaultMode,
          strength,
          color: defaultSolidColor,
          autoColor: defaultAutoColor,
          source: "manual",
        },
      ]);
      setSelectedId(nextId);
    }
  };

  const handleModeChange = (nextMode: RedactWorkMode) => {
    setDefaultMode(nextMode);
    if (nextMode !== "solid") {
      setPickingColor(false);
      setLoupeState(null);
    }
    if (selectedId) {
      const targetStrength =
        nextMode === "mosaic" ? defaultMosaicStrength : defaultBlurStrength;
      setRegions((prev) =>
        prev.map((item) =>
          item.id === selectedId
            ? {
                ...item,
                mode: nextMode,
                strength: nextMode === "solid" ? item.strength : targetStrength,
                color: nextMode === "solid" ? item.color || defaultSolidColor : item.color,
                autoColor: nextMode === "solid" ? item.autoColor : false,
              }
            : item,
        ),
      );
    }
  };

  const handleStrengthChange = (rawVal: number) => {
    const nextVal = clampStrengthForMode(activeMode, rawVal);
    if (activeMode === "mosaic") {
      setDefaultMosaicStrength(nextVal);
    } else {
      setDefaultBlurStrength(nextVal);
    }
    if (selectedId) {
      setRegions((prev) =>
        prev.map((item) =>
          item.id === selectedId ? { ...item, strength: nextVal } : item,
        ),
      );
    }
  };

  const buildRedactSpec = (): string => {
    if (ocrAllText) {
      return "all-text";
    }
    const tokens: string[] = [];
    if (ocrPhone) tokens.push("phone");
    if (ocrEmail) tokens.push("email");
    if (ocrDigits) tokens.push("digits");
    const customList = ocrCustomKeywords
      .split(/[,，]/)
      .map((item) => item.trim())
      .filter(Boolean);
    tokens.push(...customList);
    return tokens.join(",");
  };

  const redactSpec = buildRedactSpec();

  const handleScanOcrBoxes = async () => {
    if (!sourcePath || !redactSpec) {
      pushToast("warning", "请至少选择一项敏感规则或输入自定义敏感词");
      return;
    }
    setScanningOcr(true);
    try {
      const reply = await runBriefCommand([
        "image",
        "ocr",
        sourcePath,
        "--redact",
        redactSpec,
      ]);
      if (reply.exit_code !== 0 || !reply.data) {
        pushToast("error", reply.error_info?.trim() || "敏感信息定位失败");
        return;
      }
      const parsed = JSON.parse(reply.data) as {
        matched_boxes?: OcrMatchedBoxPayload[];
      };
      const matched = Array.isArray(parsed.matched_boxes) ? parsed.matched_boxes : [];
      if (matched.length === 0) {
        pushToast("info", "未检出符合规则的敏感文字区域");
        return;
      }

      const frameW = defaultTo(naturalSize?.width, 10_000);
      const frameH = defaultTo(naturalSize?.height, 10_000);
      const strength =
        defaultMode === "mosaic" ? defaultMosaicStrength : defaultBlurStrength;
      const addedIds: string[] = [];

      setRegions((prev) => {
        const next = [...prev];
        for (const item of matched) {
          const x = isNumber(item.x) ? item.x : 0;
          const y = isNumber(item.y) ? item.y : 0;
          const width = isNumber(item.width) ? item.width : 0;
          const height = isNumber(item.height) ? item.height : 0;
          if (width < 2 || height < 2) continue;
          const clamped = clampRedactBox({ x, y, width, height }, frameW, frameH);
          const duplicate = next.some(
            (existing) =>
              Math.abs(existing.x - clamped.x) <= 3 &&
              Math.abs(existing.y - clamped.y) <= 3 &&
              Math.abs(existing.width - clamped.width) <= 4 &&
              Math.abs(existing.height - clamped.height) <= 4,
          );
          if (duplicate) continue;
          const id = `redact-${seqRef.current++}`;
          addedIds.push(id);
          next.push({
            id,
            ...clamped,
            mode: defaultMode,
            strength,
            color: defaultSolidColor,
            autoColor: defaultAutoColor,
            source: "ocr",
            text: isString(item.text) ? item.text.trim() : undefined,
          });
        }
        return next;
      });

      if (addedIds.length > 0) {
        setSelectedId(addedIds[0]);
        pushToast("success", `已定位 ${addedIds.length} 处敏感区域，可在预览图微调`);
      } else {
        pushToast("info", "匹配到的敏感区域均已在画布中");
      }
    } catch (error) {
      pushToast("error", String(error));
    } finally {
      setScanningOcr(false);
    }
  };

  const handleExport = async () => {
    if (!sourcePath || regions.length === 0) {
      pushToast("warning", "请先在预览图框选或扫描定位至少一处打码区域");
      return;
    }
    setSubmitting(true);
    try {
      const targetDir = outDirOverride.trim() || defaultDir;
      const outExt = safeRedactedExt(sourcePath);
      const outPath = await computeSuffixedOutput(
        sourcePath,
        `-redacted${outExt}`,
        targetDir,
      );
      if (!outPath) {
        pushToast("error", "无法推导打码输出路径");
        return;
      }
      const args = ["image", "redact", sourcePath, outPath];
      for (const region of regions) {
        const param =
          region.mode === "solid"
            ? region.autoColor
              ? "auto"
              : normalizeHexColor(region.color)
            : String(Math.round(region.strength));
        args.push(
          "--box",
          `${Math.round(region.x)},${Math.round(region.y)},${Math.round(region.width)},${Math.round(region.height)}:${region.mode}:${param}`,
        );
      }
      const folder = await resolveParentDir(outPath);
      await launchTask({
        title: fromClipboard ? "剪贴板图片" : displayLeafName(sourcePath),
        verb: "图片打码",
        summarizeKind: "image-studio",
        args,
        workingDir: folder,
        folder,
        product: outPath,
      });
    } finally {
      setSubmitting(false);
    }
  };

  const strengthMin = activeMode === "mosaic" ? MOSAIC_MIN_PX : BLUR_MIN_PX;
  const strengthMax = activeMode === "mosaic" ? MOSAIC_MAX_PX : BLUR_MAX_PX;

  return (
    <div className="flex flex-col gap-4">
      {/* 交互式打码预览舞台：纯净画框（零胶囊浮标）+ 拖拽画框/缩放/右键删框 + 实时马赛克/模糊 Canvas */}
      <div className="overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_1px_2px_rgba(15,23,42,0.03)]">
        <div
          ref={stageRef}
          style={{ height: `${stageHeight}px`, ...REDACT_CHECKERBOARD_STYLE }}
          className="relative w-full select-none overflow-hidden"
        >
          {loadingPreview ? (
            <div className="flex h-full w-full items-center justify-center gap-2 text-[12.5px] text-[var(--muted-foreground)]">
              <Loader2 className="h-4 w-4 animate-spin text-[var(--primary)]" />
              <span>正在载入图片…</span>
            </div>
          ) : !objectUrl ? (
            <div className="flex h-full w-full items-center justify-center gap-2 text-[12.5px] text-[var(--muted-foreground)]">
              <ImageIcon className="h-4 w-4" />
              <span>无法预览此图片格式</span>
            </div>
          ) : (
            <>
              <img
                ref={imgRef}
                src={objectUrl}
                alt="待打码图片预览"
                draggable={false}
                onLoad={(event) => {
                  const el = event.currentTarget;
                  if (el.naturalWidth > 0 && el.naturalHeight > 0) {
                    const cacheCanvas = document.createElement("canvas");
                    cacheCanvas.width = el.naturalWidth;
                    cacheCanvas.height = el.naturalHeight;
                    const cacheCtx = cacheCanvas.getContext("2d", {
                      willReadFrequently: true,
                    });
                    if (cacheCtx) {
                      cacheCtx.drawImage(el, 0, 0);
                      const imageData = cacheCtx.getImageData(
                        0,
                        0,
                        el.naturalWidth,
                        el.naturalHeight,
                      );
                      sourcePixelsRef.current = {
                        width: el.naturalWidth,
                        height: el.naturalHeight,
                        data: imageData.data,
                      };
                    }
                    setNaturalSize({ width: el.naturalWidth, height: el.naturalHeight });
                    setImageReadyTick((tick) => tick + 1);
                  }
                }}
                style={
                  displayRect
                    ? {
                        left: `${displayRect.left}px`,
                        top: `${displayRect.top}px`,
                        width: `${displayRect.width}px`,
                        height: `${displayRect.height}px`,
                      }
                    : { opacity: 0 }
                }
                className="pointer-events-none absolute block max-w-none select-none"
              />

              {displayRect && (
                <>
                  <canvas
                    ref={overlayCanvasRef}
                    style={{
                      left: `${displayRect.left}px`,
                      top: `${displayRect.top}px`,
                      width: `${displayRect.width}px`,
                      height: `${displayRect.height}px`,
                    }}
                    className="pointer-events-none absolute block"
                  />

                  <div
                    style={{
                      left: `${displayRect.left}px`,
                      top: `${displayRect.top}px`,
                      width: `${displayRect.width}px`,
                      height: `${displayRect.height}px`,
                    }}
                    onPointerDown={handleOverlayPointerDown}
                    onPointerMove={handleDragMove}
                    onPointerUp={handleDragUp}
                    onPointerCancel={handleDragUp}
                    onPointerLeave={() => {
                      if (pickingColor) {
                        setLoupeState(null);
                      }
                    }}
                    onContextMenu={(event) => {
                      if (pickingColor) {
                        event.preventDefault();
                        setPickingColor(false);
                        setLoupeState(null);
                      }
                    }}
                    className="absolute cursor-crosshair touch-none"
                  >
                    {!compareOriginal &&
                      regions.map((region) => {
                        const isSelected = region.id === selectedId;
                        const boxLeft = region.x * displayRect.scale;
                        const boxTop = region.y * displayRect.scale;
                        const boxW = Math.max(4, region.width * displayRect.scale);
                        const boxH = Math.max(4, region.height * displayRect.scale);
                        return (
                          <div
                            key={region.id}
                            style={{
                              left: `${boxLeft}px`,
                              top: `${boxTop}px`,
                              width: `${boxW}px`,
                              height: `${boxH}px`,
                            }}
                            onPointerDown={(event) => startBoxInteraction(region, "move", event)}
                            onPointerMove={handleDragMove}
                            onPointerUp={handleDragUp}
                            onPointerCancel={handleDragUp}
                            onContextMenu={(event) => {
                              event.preventDefault();
                              event.stopPropagation();
                              if (pickingColor) {
                                setPickingColor(false);
                                setLoupeState(null);
                                return;
                              }
                              removeRegion(region.id);
                            }}
                            className={cn(
                              "absolute touch-none",
                              pickingColor ? "cursor-crosshair" : "cursor-move",
                              isSelected
                                ? "border-2 border-[var(--primary)] shadow-[0_0_0_1px_rgba(255,255,255,0.85)]"
                                : "border border-dashed border-white/90 shadow-[0_0_0_1px_rgba(15,23,42,0.55)] hover:border-[var(--primary)]",
                            )}
                          >
                            {isSelected &&
                              !pickingColor &&
                              RESIZE_HANDLES.map((handle) => (
                                <div
                                  key={handle.id}
                                  style={{ cursor: handle.cursor }}
                                  onPointerDown={(event) =>
                                    startBoxInteraction(region, handle.id, event)
                                  }
                                  onPointerMove={handleDragMove}
                                  onPointerUp={handleDragUp}
                                  onPointerCancel={handleDragUp}
                                  className={cn(
                                    "absolute h-3 w-3 rounded-[3px] border border-[var(--primary)] bg-white shadow-sm",
                                    handle.className,
                                  )}
                                />
                              ))}
                          </div>
                        );
                      })}

                    {draftDrawBox && draftDrawBox.width > 1 && draftDrawBox.height > 1 && (
                      <div
                        style={{
                          left: `${draftDrawBox.x * displayRect.scale}px`,
                          top: `${draftDrawBox.y * displayRect.scale}px`,
                          width: `${draftDrawBox.width * displayRect.scale}px`,
                          height: `${draftDrawBox.height * displayRect.scale}px`,
                        }}
                        className="pointer-events-none absolute border-2 border-[var(--primary)] bg-[var(--primary)]/10"
                      />
                    )}
                  </div>

                  {/* 图内吸管激活时的 11×11 像素网格实时放大镜（跟随光标，离开/取色后立即消失） */}
                  {pickingColor && loupeState && stageSize && (
                    <div
                      style={{
                        left: `${Math.round(
                          loupeState.stageX + 20 + LOUPE_DIAMETER_PX + 12 > stageSize.width
                            ? Math.max(8, loupeState.stageX - LOUPE_DIAMETER_PX - 20)
                            : loupeState.stageX + 20,
                        )}px`,
                        top: `${Math.round(
                          loupeState.stageY - LOUPE_DIAMETER_PX - 36 < 8
                            ? Math.min(stageSize.height - LOUPE_DIAMETER_PX - 38, loupeState.stageY + 20)
                            : loupeState.stageY - LOUPE_DIAMETER_PX - 36,
                        )}px`,
                      }}
                      className="pointer-events-none absolute z-30 flex flex-col items-center gap-1.5"
                    >
                      <div className="overflow-hidden rounded-full border-2 border-white shadow-[0_8px_24px_rgba(15,23,42,0.38),0_0_0_1px_rgba(15,23,42,0.28)]">
                        <canvas
                          ref={loupeCanvasRef}
                          width={LOUPE_DIAMETER_PX}
                          height={LOUPE_DIAMETER_PX}
                          className="block"
                        />
                      </div>
                      <div className="inline-flex items-center gap-1.5 rounded-md border border-white/20 bg-slate-950/88 px-2 py-0.5 font-mono text-[11px] tabular-nums text-white shadow-md backdrop-blur-sm">
                        <span
                          style={{ backgroundColor: loupeState.hex }}
                          className="h-2.5 w-2.5 rounded-[2px] border border-white/40"
                        />
                        <span>{loupeState.hex}</span>
                        {loupeState.avg3x3 && (
                          <span className="text-[10px] text-sky-300">3×3</span>
                        )}
                      </div>
                    </div>
                  )}
                </>
              )}
            </>
          )}
        </div>

        {/* 底部拖拽高度调节条（双击复位默认高度） */}
        <div
          role="separator"
          aria-orientation="horizontal"
          aria-label="调整图片预览高度"
          title="上下拖动调节预览高度，双击复位"
          onPointerDown={handleStageResizeDown}
          onPointerMove={handleStageResizeMove}
          onPointerUp={handleStageResizeUp}
          onPointerCancel={handleStageResizeUp}
          onDoubleClick={handleResetStageHeight}
          className={cn(
            "flex h-3.5 w-full cursor-ns-resize items-center justify-center border-t border-[var(--border)]/60 bg-[var(--surface)] transition-colors hover:bg-[var(--surface-hover)]",
            resizingStage && "bg-[var(--surface-hover)]",
          )}
        >
          <span className="h-[3px] w-9 rounded-full bg-[var(--border)]" />
        </div>
      </div>

      {fileCard}

      {/* 精简参数卡 */}
      <SurfaceCard className="divide-y divide-[var(--border)]/70">
        {/* 打码方式 */}
        <div className="flex flex-col gap-2 py-2.5 pl-4 pr-2.5 sm:flex-row sm:items-center sm:justify-between sm:gap-3">
          <div className="flex flex-col gap-2 sm:flex-row sm:items-center sm:gap-3">
            <div className="shrink-0 text-[13px] font-medium text-[var(--foreground)] sm:w-[76px]">
              打码方式
            </div>
            <SegmentedControl<RedactWorkMode>
              ariaLabel="打码方式"
              value={activeMode}
              options={[
                { value: "mosaic", label: "马赛克" },
                { value: "blur", label: "高斯模糊" },
                { value: "solid", label: "纯色块" },
              ]}
              onChange={handleModeChange}
            />
          </div>

          {regions.length > 0 && (
            <Button
              variant="outline"
              size="sm"
              onPointerDown={() => setCompareOriginal(true)}
              onPointerUp={() => setCompareOriginal(false)}
              onPointerLeave={() => setCompareOriginal(false)}
              onPointerCancel={() => setCompareOriginal(false)}
              className="self-start sm:self-auto"
            >
              <Eye className="h-3.5 w-3.5" />
              {compareOriginal ? "正在查看原图" : "按住对比原图"}
            </Button>
          )}
        </div>

        {/* 强度滑杆（马赛克/模糊）或颜色与吸管取色（纯色块） */}
        {activeMode === "solid" ? (
          <div className="flex flex-col gap-2 px-4 py-2.5 sm:flex-row sm:items-center sm:gap-3">
            <div className="shrink-0 text-[13px] font-medium text-[var(--foreground)] sm:w-[76px]">
              遮盖颜色
            </div>
            <div className="flex min-w-0 flex-1 flex-wrap items-center gap-2">
              <Button
                variant={activeAutoColor ? "primary" : "outline"}
                size="sm"
                onClick={handleToggleAutoColor}
                title="自动采样遮盖框外圈 2px 周边底色（Rust 中位数无痕融合）"
              >
                <Sparkles className="h-3.5 w-3.5" />
                自动贴合底色
              </Button>
              <ColorPicker
                value={activeColor}
                supportsAlpha={false}
                ariaLabel="选择纯色遮盖颜色"
                onChange={handleColorChange}
              />
              <Button
                variant={pickingColor ? "primary" : "outline"}
                size="sm"
                onClick={() => {
                  setPickingColor((prev) => {
                    if (prev) setLoupeState(null);
                    return !prev;
                  });
                }}
                title="在原图上移动放大镜精准取色（按住 Shift 切 3×3 均值，Esc 取消）"
              >
                <Pipette className="h-3.5 w-3.5" />
                {pickingColor ? "点击取色（Shift 3×3）" : "图内放大镜"}
              </Button>
              <Button
                variant="outline"
                size="sm"
                disabled={pickingScreenColor}
                onClick={() => void handlePickScreenColor()}
                title="调用系统原生全屏取色器，可吸取软件窗口外任意屏幕像素"
              >
                <Crosshair className="h-3.5 w-3.5" />
                {pickingScreenColor ? "正在取色…" : "屏幕取色"}
              </Button>
            </div>
          </div>
        ) : (
          <div className="flex flex-col gap-2 px-4 py-2.5 sm:flex-row sm:items-center sm:gap-3">
            <div className="shrink-0 text-[13px] font-medium text-[var(--foreground)] sm:w-[76px]">
              {activeMode === "mosaic" ? "像素块" : "模糊半径"}
            </div>
            <div className="flex min-w-0 flex-1 items-center gap-3">
              <Slider
                value={activeStrength}
                min={strengthMin}
                max={strengthMax}
                step={1}
                ariaLabel={activeMode === "mosaic" ? "马赛克块尺寸" : "高斯模糊半径"}
                onChange={handleStrengthChange}
                className="min-w-[140px] flex-1"
              />
              <div className="flex shrink-0 items-center gap-1.5">
                <NumberField
                  value={activeStrength}
                  onValueChange={(nextVal) => {
                    if (!isNull(nextVal) && Number.isFinite(nextVal)) {
                      handleStrengthChange(nextVal);
                    }
                  }}
                  min={strengthMin}
                  max={strengthMax}
                  step={1}
                  ariaLabel="遮盖强度数值"
                  className="w-[100px]"
                />
                <span className="w-5 text-[12px] text-[var(--muted-foreground)]">px</span>
              </div>
            </div>
          </div>
        )}

        {/* 离线 OCR 智能定位敏感信息 */}
        <div className="flex flex-col gap-2.5 px-4 py-3 sm:flex-row sm:items-start sm:gap-3">
          <div className="shrink-0 text-[13px] font-medium text-[var(--foreground)] sm:w-[76px] sm:pt-1">
            隐私定位
          </div>
          <div className="flex min-w-0 flex-1 flex-col gap-2">
            <div className="flex flex-wrap items-center gap-1.5">
              {[
                {
                  key: "phone",
                  label: "手机号",
                  active: !ocrAllText && ocrPhone,
                  disabled: ocrAllText,
                  toggle: () => setOcrPhone((prev) => !prev),
                },
                {
                  key: "email",
                  label: "电子邮箱",
                  active: !ocrAllText && ocrEmail,
                  disabled: ocrAllText,
                  toggle: () => setOcrEmail((prev) => !prev),
                },
                {
                  key: "digits",
                  label: "长数字",
                  active: !ocrAllText && ocrDigits,
                  disabled: ocrAllText,
                  toggle: () => setOcrDigits((prev) => !prev),
                },
                {
                  key: "all-text",
                  label: "全部文字",
                  active: ocrAllText,
                  disabled: false,
                  toggle: () => setOcrAllText((prev) => !prev),
                },
              ].map((chip) => (
                <button
                  key={chip.key}
                  type="button"
                  disabled={chip.disabled}
                  onClick={chip.toggle}
                  className={cn(
                    "h-7 cursor-pointer rounded-lg border px-2.5 text-[12px] transition-colors disabled:cursor-not-allowed disabled:opacity-45",
                    chip.active
                      ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_11%,var(--surface))] font-medium text-[var(--primary)]"
                      : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:text-[var(--foreground)]",
                  )}
                >
                  {chip.label}
                </button>
              ))}
            </div>

            <div className="flex flex-wrap items-center gap-2">
              <input
                type="text"
                disabled={ocrAllText}
                value={ocrCustomKeywords}
                onChange={(event) => setOcrCustomKeywords(event.target.value)}
                placeholder="自定义敏感词（逗号分隔）"
                className={cn(
                  "h-8 min-w-[180px] flex-1 max-w-[280px] rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2.5 text-[12.5px] text-[var(--foreground)] placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none",
                  ocrAllText && "opacity-50",
                )}
              />
              <Button
                variant="outline"
                size="sm"
                disabled={!ocrAvailable || scanningOcr || !redactSpec}
                onClick={() => void handleScanOcrBoxes()}
              >
                {scanningOcr ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <ScanText className="h-3.5 w-3.5" />
                )}
                {scanningOcr ? "扫描中…" : "扫描并添加框"}
              </Button>
            </div>

            {!ocrAvailable && (
              <div className="text-[11.5px] text-[var(--muted-foreground)]">
                {ocrNote || "系统离线 OCR 不可用，可直接在预览图手动框选打码"}
              </div>
            )}
          </div>
        </div>

        {/* 打码区域列表 */}
        <div className="flex flex-col gap-2 px-4 py-3 sm:flex-row sm:items-start sm:gap-3">
          <div className="shrink-0 text-[13px] font-medium text-[var(--foreground)] sm:w-[76px] sm:pt-1">
            打码区域
          </div>
          <div className="min-w-0 flex-1">
            {regions.length === 0 ? (
              <div className="py-1 text-[12.5px] text-[var(--muted-foreground)]">
                在上方图片拖拽框选打码区域，或点击「扫描并添加框」；右键框体或按 Delete 删除
              </div>
            ) : (
              <div className="flex flex-col gap-1.5">
                <div className="flex items-center justify-between text-[12px] text-[var(--muted-foreground)]">
                  <span>共 {regions.length} 处（点击切换选中，右键框体或按 Delete 删除）</span>
                  <button
                    type="button"
                    onClick={() => {
                      setRegions([]);
                      setSelectedId(null);
                    }}
                    className="cursor-pointer text-[12px] text-[var(--muted-foreground)] transition-colors hover:text-[var(--danger)]"
                  >
                    清空全部
                  </button>
                </div>
                <div className="max-h-[168px] divide-y divide-[var(--border)]/60 overflow-y-auto rounded-lg border border-[var(--border)] bg-[var(--bg)]/50">
                  {regions.map((region, idx) => {
                    const isSelected = region.id === selectedId;
                    return (
                      <div
                        key={region.id}
                        onClick={() => setSelectedId(region.id)}
                        className={cn(
                          "flex cursor-pointer items-center justify-between gap-2 px-2.5 py-1.5 text-[12px] transition-colors",
                          isSelected
                            ? "bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] text-[var(--foreground)]"
                            : "hover:bg-[var(--surface-hover)]/70 text-[var(--muted-foreground)]",
                        )}
                      >
                        <div className="flex min-w-0 flex-1 items-center gap-2">
                          <span className="shrink-0 font-mono text-[11px] tabular-nums text-[var(--muted-foreground)]">
                            #{idx + 1}
                          </span>
                          <span className="inline-flex shrink-0 items-center gap-1.5 rounded bg-[var(--surface)] px-1.5 py-0.5 text-[11px] font-medium text-[var(--foreground)]">
                            {region.mode === "solid" ? (
                              <>
                                <span
                                  style={{
                                    backgroundColor: region.autoColor
                                      ? samplePerimeterMedianHex(sourcePixelsRef.current, region)
                                      : normalizeHexColor(region.color),
                                  }}
                                  className="h-2.5 w-2.5 rounded-[2px] border border-black/15"
                                />
                                {region.autoColor ? (
                                  <span>自动底色</span>
                                ) : (
                                  <span className="font-mono">{normalizeHexColor(region.color)}</span>
                                )}
                              </>
                            ) : region.mode === "mosaic" ? (
                              `马赛克 ${region.strength}px`
                            ) : (
                              `模糊 ${region.strength}px`
                            )}
                          </span>
                          <span className="shrink-0 font-mono text-[11px] tabular-nums">
                            {region.x},{region.y} · {region.width}×{region.height}
                          </span>
                          {region.text && (
                            <span className="min-w-0 truncate text-[11.5px] text-[var(--muted-foreground)]">
                              「{region.text}」
                            </span>
                          )}
                        </div>
                        <button
                          type="button"
                          aria-label="删除此区域"
                          onClick={(event) => {
                            event.stopPropagation();
                            removeRegion(region.id);
                          }}
                          className="flex h-6 w-6 shrink-0 cursor-pointer items-center justify-center rounded-md text-[var(--muted-foreground)] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--danger)]"
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </button>
                      </div>
                    );
                  })}
                </div>
              </div>
            )}
          </div>
        </div>

        {/* 输出位置 */}
        <div className="flex flex-col gap-2 px-4 py-3 sm:flex-row sm:items-start sm:gap-3">
          <div className="shrink-0 text-[13px] font-medium text-[var(--foreground)] sm:w-[76px] sm:pt-1.5">
            输出位置
          </div>
          <div className="min-w-0 flex-1">
            <OutputDirField
              value={outDirOverride}
              onChange={onChangeOutDir}
              onPickDir={onPickOutDir}
              defaultDir={defaultDir}
              placeholder={fromClipboard ? "默认保存到桌面" : "保存到源文件旁"}
            />
          </div>
        </div>
      </SurfaceCard>

      {/* 底部主操作 */}
      <div className="flex flex-wrap items-center gap-2.5 pt-1">
        <Button variant="danger-outline" size="lg" onClick={onClear}>
          清空
        </Button>
        <Button
          variant="primary"
          size="lg"
          disabled={regions.length === 0 || submitting}
          onClick={() => void handleExport()}
        >
          {submitting
            ? "正在导出…"
            : regions.length > 0
              ? `导出打码图片（${regions.length} 处）`
              : "导出打码图片"}
        </Button>
      </div>
    </div>
  );
}
