import { clampNumber } from "@/lib/timelineSpec";
import { isBrowser } from "es-toolkit/predicate";

/** 预设 GIF 固定画布尺寸 */
export interface GifCanvasPreset {
  id: string;
  label: string;
  width: number;
  height: number;
}

export const GIF_CANVAS_PRESETS: GifCanvasPreset[] = [
  { id: "240x240", label: "240×240 微信表情", width: 240, height: 240 },
  { id: "320x320", label: "320×320 高清方图", width: 320, height: 320 },
  { id: "480x270", label: "480×270 横屏 16:9", width: 480, height: 270 },
  { id: "270x480", label: "270×480 竖屏 9:16", width: 270, height: 480 },
  { id: "480x360", label: "480×360 经典 4:3", width: 480, height: 360 },
];

export type GifKeyEasing = "smooth" | "linear";
export type GifTextAlign = "left" | "center" | "right";
export type GifBackgroundMode = "black" | "white" | "color" | "transparent";

/** 视频层几何变换姿态（坐标以画布中心为原点，单位为 GIF 画布真实像素） */
export interface GifVideoPose {
  x: number;
  y: number;
  /** 相对于初始适配画布尺寸的缩放倍率（1 = 完整适配画布，>1 放大特写） */
  scale: number;
  /** 顺时针旋转角度（度） */
  rotationDeg: number;
}

/** 视频层单个关键帧（`offsetSec` 相对于所选视频片段起点 `0..clipSpan`） */
export interface GifVideoKeyframe extends GifVideoPose {
  id: string;
  offsetSec: number;
  easing: GifKeyEasing;
}

/** 单条带时间轴的描边文字图层 */
export interface GifTextTrack {
  id: string;
  text: string;
  /** 相对于所选片段起点的出现秒数 */
  startOffsetSec: number;
  /** 相对于所选片段起点的消失秒数 */
  endOffsetSec: number;
  /** 文本锚点在画布中的归一化横坐标（左对齐时为左边界、居中时为中心、右对齐时为右边界） */
  xRatio: number;
  /** 文本块中心在画布中的归一化纵坐标 */
  yRatio: number;
  fontFamily: string;
  fontDisplayName: string;
  fontSizePx: number;
  /** 多行换行间距（像素，相对于单行字号 `fontSizePx` 的额外行距，支持负值紧凑排版） */
  lineSpacingPx: number;
  bold: boolean;
  fillColor: string;
  strokeColor: string;
  strokeWidthPx: number;
  align: GifTextAlign;
}

/** 文字图层在 GIF 画布像素坐标系下的包围盒（供画布点击选中、选框高亮、对齐换算与直接拖拽定位） */
export interface GifTextBounds {
  id: string;
  left: number;
  top: number;
  width: number;
  height: number;
  /** 不含外描边留白的纯文字块左边界（画布像素），用于切换左/中/右对齐时保持文字框原地不动 */
  contentLeft: number;
  /** 不含外描边留白的纯文字块宽度（画布像素） */
  contentWidth: number;
}

export const DEFAULT_VIDEO_POSE: GifVideoPose = {
  x: 0,
  y: 0,
  scale: 1,
  rotationDeg: 0,
};

/** 吸附判定阈值：播放指针距关键帧不超过 0.06 秒时视为处在该关键帧上 */
export const KEYFRAME_SNAP_EPSILON_SEC = 0.06;

/** 按时间升序排列关键帧 */
export function sortVideoKeyframes(list: GifVideoKeyframe[]): GifVideoKeyframe[] {
  return [...list].sort((left, right) => left.offsetSec - right.offsetSec);
}

/** 查找距离 `offsetSec` 最近且在吸附阈值内的关键帧 */
export function findKeyframeNear(
  keyframes: GifVideoKeyframe[],
  offsetSec: number,
  epsilon = KEYFRAME_SNAP_EPSILON_SEC,
): GifVideoKeyframe | null {
  let closest: GifVideoKeyframe | null = null;
  let bestDist = Infinity;
  for (const item of keyframes) {
    const dist = Math.abs(item.offsetSec - offsetSec);
    if (dist <= epsilon && dist < bestDist) {
      bestDist = dist;
      closest = item;
    }
  }
  return closest;
}

/**
 * 计算片段相对时刻 `offsetSec` 处的视频层几何姿态：
 * - 无关键帧时直接使用静态 `staticPose`；
 * - 有关键帧时在相邻关键帧间按 `linear` 或三次平滑缓动 `smoothstep` 插值。
 */
export function evaluateVideoPoseAt(
  keyframes: GifVideoKeyframe[],
  staticPose: GifVideoPose,
  offsetSec: number,
): GifVideoPose {
  if (keyframes.length === 0) {
    return staticPose;
  }
  const sorted = sortVideoKeyframes(keyframes);
  if (sorted.length === 1 || offsetSec <= sorted[0].offsetSec) {
    const first = sorted[0];
    return {
      x: first.x,
      y: first.y,
      scale: first.scale,
      rotationDeg: first.rotationDeg,
    };
  }
  const last = sorted[sorted.length - 1];
  if (offsetSec >= last.offsetSec) {
    return {
      x: last.x,
      y: last.y,
      scale: last.scale,
      rotationDeg: last.rotationDeg,
    };
  }

  for (let idx = 0; idx < sorted.length - 1; idx += 1) {
    const prev = sorted[idx];
    const next = sorted[idx + 1];
    if (offsetSec >= prev.offsetSec && offsetSec <= next.offsetSec) {
      const span = Math.max(1e-5, next.offsetSec - prev.offsetSec);
      const rawT = clampNumber((offsetSec - prev.offsetSec) / span, 0, 1);
      const t = prev.easing === "smooth" ? rawT * rawT * (3 - 2 * rawT) : rawT;
      return {
        x: prev.x + (next.x - prev.x) * t,
        y: prev.y + (next.y - prev.y) * t,
        scale: prev.scale + (next.scale - prev.scale) * t,
        rotationDeg: prev.rotationDeg + (next.rotationDeg - prev.rotationDeg) * t,
      };
    }
  }
  return staticPose;
}

/** 计算文字图层的默认换行间距（约为字号的 22%，至少 4px） */
export function defaultGifLineSpacingPx(fontSizePx: number): number {
  return Math.max(4, Math.round(clampNumber(fontSizePx, 10, 240) * 0.22));
}

/** 构造安全的 CSS `font` 声明（同时引用英文族名与本地化族名，兼容 Chromium / WebKit 系统字体匹配） */
export function buildCanvasFontCss(track: GifTextTrack): string {
  const weight = track.bold ? 700 : 400;
  const size = clampNumber(Math.round(track.fontSizePx), 10, 240);
  const esc = (name: string) => name.replace(/"/g, '\\"').trim();
  const primary = esc(track.fontFamily || "MiSans Z");
  const localized = esc(track.fontDisplayName || "");
  const stack =
    localized && localized.toLowerCase() !== primary.toLowerCase()
      ? `"${primary}", "${localized}", "MiSans Z", sans-serif`
      : `"${primary}", "MiSans Z", sans-serif`;
  return `${weight} ${size}px ${stack}`;
}

interface ComputedGifTextLayout {
  lines: string[];
  fontSize: number;
  lineStep: number;
  anchorX: number;
  firstLineMidY: number;
  strokePx: number;
  bounds: GifTextBounds;
}

let sharedMeasureCtx: CanvasRenderingContext2D | null = null;

function getSharedMeasureContext(): CanvasRenderingContext2D | null {
  if (sharedMeasureCtx) {
    return sharedMeasureCtx;
  }
  if (!isBrowser()) {
    return null;
  }
  const canvas = document.createElement("canvas");
  sharedMeasureCtx = canvas.getContext("2d");
  return sharedMeasureCtx;
}

/**
 * 统一计算文字图层的排版几何（Canvas 实际绘制、React 黄色高亮选框与左/中/右对齐切换共用同一套度量，确保零像素偏差）。
 */
function computeGifTextLayout(
  ctx: CanvasRenderingContext2D,
  track: GifTextTrack,
  canvasWidth: number,
  canvasHeight: number,
): ComputedGifTextLayout {
  const lines = track.text.replace(/\r\n/g, "\n").split("\n");
  const fontSize = clampNumber(Math.round(track.fontSizePx), 10, 240);
  const rawSpacing = Number.isFinite(track.lineSpacingPx)
    ? track.lineSpacingPx
    : defaultGifLineSpacingPx(fontSize);
  const lineSpacing = clampNumber(Math.round(rawSpacing), -120, 240);
  const lineStep = Math.max(6, Math.round(fontSize * 0.35), fontSize + lineSpacing);
  const singleLineGlyphH = Math.round(fontSize * 1.08);
  const totalTextH = singleLineGlyphH + Math.max(0, lines.length - 1) * lineStep;

  const anchorX = clampNumber(track.xRatio, -0.5, 1.5) * canvasWidth;
  const centerY = clampNumber(track.yRatio, -0.5, 1.5) * canvasHeight;
  const firstLineMidY = centerY - ((lines.length - 1) * lineStep) / 2;
  const startTopY = centerY - totalTextH / 2;

  ctx.save();
  ctx.font = buildCanvasFontCss(track);
  let maxLineW = 0;
  for (const line of lines) {
    const measured = line ? ctx.measureText(line).width : 0;
    if (measured > maxLineW) {
      maxLineW = measured;
    }
  }
  ctx.restore();

  const contentWidth = Math.max(12, maxLineW);
  const strokePx = clampNumber(track.strokeWidthPx, 0, 32);
  const pad = strokePx + 6;
  const contentLeft =
    track.align === "left"
      ? anchorX
      : track.align === "right"
        ? anchorX - contentWidth
        : anchorX - contentWidth / 2;

  return {
    lines,
    fontSize,
    lineStep,
    anchorX,
    firstLineMidY,
    strokePx,
    bounds: {
      id: track.id,
      left: contentLeft - pad,
      top: startTopY - pad,
      width: contentWidth + pad * 2,
      height: Math.max(20, totalTextH + pad * 2),
      contentLeft,
      contentWidth,
    },
  };
}

/** 同步测量单条文字图层在当前画布分辨率下的精确包围盒（供 React 选框在渲染期零延迟同步） */
export function measureGifTextBounds(
  track: GifTextTrack,
  canvasWidth: number,
  canvasHeight: number,
): GifTextBounds | null {
  if (!track.text.trim() || canvasWidth <= 0 || canvasHeight <= 0) {
    return null;
  }
  const ctx = getSharedMeasureContext();
  if (!ctx) {
    return null;
  }
  return computeGifTextLayout(ctx, track, canvasWidth, canvasHeight).bounds;
}

/**
 * 切换文字左/中/右对齐时自动换算锚点 `xRatio`：
 * 保持整个文字包围盒在画布上的视觉位置原地不动，仅让多行内部的短行在框内左/中/右对齐（后续继续打字则按新对齐锚点自然延展）。
 */
export function convertTextAlignPreservingBox(
  track: GifTextTrack,
  nextAlign: GifTextAlign,
  canvasWidth: number,
  canvasHeight: number,
): { align: GifTextAlign; xRatio: number } {
  if (track.align === nextAlign || canvasWidth <= 0) {
    return { align: nextAlign, xRatio: track.xRatio };
  }
  const measured = measureGifTextBounds(track, canvasWidth, canvasHeight);
  if (!measured) {
    return { align: nextAlign, xRatio: track.xRatio };
  }
  const nextAnchorX =
    nextAlign === "left"
      ? measured.contentLeft
      : nextAlign === "right"
        ? measured.contentLeft + measured.contentWidth
        : measured.contentLeft + measured.contentWidth / 2;
  return {
    align: nextAlign,
    xRatio: Number(clampNumber(nextAnchorX / canvasWidth, -0.5, 1.5).toFixed(5)),
  };
}

/** 绘制透明画布预览棋盘格（仅用于 UI 预览舞台，导出时不绘制棋盘格以确保真实 Alpha 透明） */
function drawCheckerboardBackdrop(
  ctx: CanvasRenderingContext2D,
  canvasW: number,
  canvasH: number,
): void {
  const cell = 12;
  ctx.fillStyle = "#1e2430";
  ctx.fillRect(0, 0, canvasW, canvasH);
  ctx.fillStyle = "#2a3242";
  for (let row = 0; row * cell < canvasH; row += 1) {
    for (let col = row % 2; col * cell < canvasW; col += 2) {
      ctx.fillRect(col * cell, row * cell, cell, cell);
    }
  }
}

export interface RenderGifCompositeOptions {
  ctx: CanvasRenderingContext2D;
  canvasWidth: number;
  canvasHeight: number;
  sourceMedia: CanvasImageSource | null;
  sourceWidth: number;
  sourceHeight: number;
  pose: GifVideoPose;
  textTracks: GifTextTrack[];
  offsetSec: number;
  bgMode: GifBackgroundMode;
  bgColor: string;
  /** 预览态为 `true`（透明底画棋盘格以便肉眼观察）；正式导出 RGBA 帧时必须为 `false` */
  forPreview: boolean;
}

/**
 * 所见即所得单帧合成核心（实时预览舞台与流式 RGBA 导出共用同一套绘制代码，保证 100% 像素级一致）：
 * 1. 清空画布并填充背景色（或保持 Alpha=0 全透明）；
 * 2. 以画布中心 + 关键帧 `(x, y, scale, rotationDeg)` 绘制抗锯齿变换后的源视频帧；
 * 3. 按轨道顺序叠加当前 `offsetSec` 生效的所有文字图层（先圆角外描边 `strokeText`，再 `fillText` 不吃字），并返回各可见文字块包围盒。
 */
export function renderGifCompositeFrame(
  opts: RenderGifCompositeOptions,
): GifTextBounds[] {
  const {
    ctx,
    canvasWidth,
    canvasHeight,
    sourceMedia,
    sourceWidth,
    sourceHeight,
    pose,
    textTracks,
    offsetSec,
    bgMode,
    bgColor,
    forPreview,
  } = opts;

  ctx.clearRect(0, 0, canvasWidth, canvasHeight);

  if (bgMode === "transparent") {
    if (forPreview) {
      drawCheckerboardBackdrop(ctx, canvasWidth, canvasHeight);
    }
  } else {
    ctx.fillStyle =
      bgMode === "black" ? "#000000" : bgMode === "white" ? "#FFFFFF" : bgColor || "#000000";
    ctx.fillRect(0, 0, canvasWidth, canvasHeight);
  }

  // 1. 绘制变换后的视频层
  if (sourceMedia && sourceWidth > 0 && sourceHeight > 0) {
    const fitScale = Math.min(canvasWidth / sourceWidth, canvasHeight / sourceHeight);
    const baseDrawW = sourceWidth * fitScale;
    const baseDrawH = sourceHeight * fitScale;
    const safeScale = clampNumber(pose.scale, 0.08, 12);

    ctx.save();
    ctx.imageSmoothingEnabled = true;
    ctx.imageSmoothingQuality = "high";
    ctx.translate(canvasWidth / 2 + pose.x, canvasHeight / 2 + pose.y);
    if (Math.abs(pose.rotationDeg) > 1e-3) {
      ctx.rotate((pose.rotationDeg * Math.PI) / 180);
    }
    ctx.scale(safeScale, safeScale);
    try {
      ctx.drawImage(
        sourceMedia,
        -baseDrawW / 2,
        -baseDrawH / 2,
        baseDrawW,
        baseDrawH,
      );
    } catch {
      // 媒体帧尚未就绪时跳过当帧绘制
    }
    ctx.restore();
  }

  // 2. 绘制当前时刻生效的描边文字图层并收集碰撞框
  const boundsList: GifTextBounds[] = [];
  for (const track of textTracks) {
    if (!track.text.trim()) {
      continue;
    }
    if (offsetSec + 0.015 < track.startOffsetSec || offsetSec - 0.015 > track.endOffsetSec) {
      continue;
    }

    const layout = computeGifTextLayout(ctx, track, canvasWidth, canvasHeight);

    ctx.save();
    ctx.font = buildCanvasFontCss(track);
    ctx.textAlign = track.align;
    ctx.textBaseline = "middle";

    // 第一遍统一绘制所有行的圆角外描边，第二遍统一填充字芯：
    // 即使换行间距设为紧凑负值，下一行的外描边也绝不会盖住上一行的字芯笔画。
    if (layout.strokePx > 0.1) {
      ctx.lineJoin = "round";
      ctx.lineCap = "round";
      ctx.miterLimit = 2;
      ctx.lineWidth = layout.strokePx * 2;
      ctx.strokeStyle = track.strokeColor || "#000000";
      layout.lines.forEach((line, lineIdx) => {
        if (!line) {
          return;
        }
        const lineMidY = layout.firstLineMidY + lineIdx * layout.lineStep;
        ctx.strokeText(line, layout.anchorX, lineMidY);
      });
    }

    ctx.fillStyle = track.fillColor || "#FFFFFF";
    layout.lines.forEach((line, lineIdx) => {
      if (!line) {
        return;
      }
      const lineMidY = layout.firstLineMidY + lineIdx * layout.lineStep;
      ctx.fillText(line, layout.anchorX, lineMidY);
    });
    ctx.restore();

    boundsList.push(layout.bounds);
  }

  return boundsList;
}
