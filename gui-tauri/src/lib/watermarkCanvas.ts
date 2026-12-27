import type { WatermarkPosition } from "@/lib/mediaSpec";
import { defaultTo } from "es-toolkit/compat";

// 与 rust-core/src/image/edit.rs WatermarkOptions::default().margin 保持一致
const ENGINE_DEFAULT_MARGIN_PX = 24;

// 平铺预览最大瓦片渲染上限（避免超小水印触发过多 DOM 节点卡顿）
const MAX_PREVIEW_TILE_COUNT = 160;

export interface WatermarkOverlayPlacement {
  leftPct: number;
  topPct: number;
  widthPct: number;
  heightPct: number;
}

function computeAnchorCoordsPx(
  baseW: number,
  baseH: number,
  markW: number,
  markH: number,
  margin: number,
  pos: WatermarkPosition,
): { x: number; y: number } {
  const left = margin;
  const centerX = (baseW - markW) / 2;
  const right = Math.max(0, baseW - markW - margin);
  const top = margin;
  const centerY = (baseH - markH) / 2;
  const bottom = Math.max(0, baseH - markH - margin);
  switch (pos) {
    case "top-left":
      return { x: left, y: top };
    case "top-center":
      return { x: centerX, y: top };
    case "top-right":
      return { x: right, y: top };
    case "center":
      return { x: centerX, y: centerY };
    case "bottom-left":
      return { x: left, y: bottom };
    case "bottom-center":
      return { x: centerX, y: bottom };
    case "bottom-right":
    case "tile":
    default:
      return { x: right, y: bottom };
  }
}

/** 与 rust-core/src/image/edit.rs `watermark()` 1:1 对齐的叠加位置百分比计算 */
export function computeWatermarkOverlayPlacements(params: {
  baseW: number;
  baseH: number;
  overlayW: number;
  overlayH: number;
  position: WatermarkPosition;
  scalePct: number;
}): WatermarkOverlayPlacement[] {
  const { baseW, baseH, overlayW, overlayH, position, scalePct } = params;
  if (baseW <= 0 || baseH <= 0 || overlayW <= 0 || overlayH <= 0) {
    return [];
  }
  const targetW = Math.max(16, Math.min(baseW, Math.floor((baseW * scalePct) / 100)));
  const ratio = targetW / Math.max(1, overlayW);
  const targetH = Math.max(1, Math.round(overlayH * ratio));
  const widthPct = (targetW / baseW) * 100;
  const heightPct = (targetH / baseH) * 100;

  if (position === "tile") {
    const stepX = Math.max(1, targetW + Math.max(ENGINE_DEFAULT_MARGIN_PX, 32));
    const stepY = Math.max(1, targetH + Math.max(ENGINE_DEFAULT_MARGIN_PX, 32));
    const items: WatermarkOverlayPlacement[] = [];
    for (let posY = ENGINE_DEFAULT_MARGIN_PX; posY < baseH; posY += stepY) {
      for (let posX = ENGINE_DEFAULT_MARGIN_PX; posX < baseW; posX += stepX) {
        items.push({
          leftPct: (posX / baseW) * 100,
          topPct: (posY / baseH) * 100,
          widthPct,
          heightPct,
        });
        if (items.length >= MAX_PREVIEW_TILE_COUNT) {
          return items;
        }
      }
    }
    return items;
  }

  const { x, y } = computeAnchorCoordsPx(
    baseW,
    baseH,
    targetW,
    targetH,
    ENGINE_DEFAULT_MARGIN_PX,
    position,
  );
  return [
    {
      leftPct: (x / baseW) * 100,
      topPct: (y / baseH) * 100,
      widthPct,
      heightPct,
    },
  ];
}

/**
 * 纯内存离屏 Canvas 文字水印生成器：
 * 支持任意中文/Emoji/系统字体渲染为带抗锯齿透明通道的 PNG 原始字节，
 * 搭配 Tauri `createTransientPngBeside` + `cleanupFiles` 在任务结束即自动删除，零额外字体包依赖。
 */
export async function renderTextWatermarkPng(options: {
  text: string;
  fontSizePx?: number;
  color?: string;
  strokeColor?: string;
  angleDeg?: number;
}): Promise<Uint8Array> {
  const text = options.text.trim();
  if (!text) {
    throw new Error("水印文字不能为空");
  }
  const fontSize = Math.max(14, Math.min(200, Math.round(defaultTo(options.fontSizePx, 40))));
  const color = options.color?.trim() || "#ffffff";
  const strokeColor = options.strokeColor?.trim() || "rgba(15, 23, 42, 0.45)";
  const angleRad = ((defaultTo(options.angleDeg, 0)) * Math.PI) / 180;

  const fontSpec = `600 ${fontSize}px -apple-system, BlinkMacSystemFont, "Segoe UI", "PingFang SC", "Microsoft YaHei", sans-serif`;
  const measureCanvas = document.createElement("canvas");
  const measureCtx = measureCanvas.getContext("2d");
  if (!measureCtx) {
    throw new Error("无法初始化离屏画布");
  }
  measureCtx.font = fontSpec;
  const lines = text.split(/\r?\n/).filter((line) => line.length > 0);
  const lineHeight = Math.round(fontSize * 1.35);
  const maxWidth = Math.max(
    fontSize,
    ...lines.map((line) => Math.ceil(measureCtx.measureText(line).width)),
  );
  const blockHeight = Math.max(lineHeight, lines.length * lineHeight);
  const pad = Math.ceil(fontSize * 0.6);

  const cos = Math.abs(Math.cos(angleRad));
  const sin = Math.abs(Math.sin(angleRad));
  const rawW = maxWidth + pad * 2;
  const rawH = blockHeight + pad * 2;
  const canvasW = Math.max(16, Math.ceil(rawW * cos + rawH * sin));
  const canvasH = Math.max(16, Math.ceil(rawW * sin + rawH * cos));

  const canvas = document.createElement("canvas");
  canvas.width = canvasW;
  canvas.height = canvasH;
  const ctx = canvas.getContext("2d");
  if (!ctx) {
    throw new Error("无法创建水印渲染上下文");
  }

  ctx.translate(canvasW / 2, canvasH / 2);
  if (angleRad !== 0) {
    ctx.rotate(angleRad);
  }
  ctx.font = fontSpec;
  ctx.textAlign = "center";
  ctx.textBaseline = "middle";
  ctx.lineJoin = "round";
  ctx.lineWidth = Math.max(2, Math.round(fontSize * 0.08));
  ctx.strokeStyle = strokeColor;
  ctx.fillStyle = color;

  const startY = -((lines.length - 1) * lineHeight) / 2;
  for (let idx = 0; idx < lines.length; idx += 1) {
    const y = startY + idx * lineHeight;
    ctx.strokeText(lines[idx], 0, y);
    ctx.fillText(lines[idx], 0, y);
  }

  const blob = await new Promise<Blob>((resolve, reject) => {
    canvas.toBlob((result) => {
      if (result) {
        resolve(result);
      } else {
        reject(new Error("生成水印 PNG 失败"));
      }
    }, "image/png");
  });
  const buffer = await blob.arrayBuffer();
  canvas.width = 0;
  canvas.height = 0;
  return new Uint8Array(buffer);
}
