/**
 * 100% 离线矢量二维码 SVG 渲染器与高分辨率 PNG 光栅化引擎：
 * - 完整支持 14 种码点形态（含真 4 邻域连通液化 / 圆液化 / 横竖条纹 / 斜条纹 / 星形 / 瓷砖 / 菱形等）；
 * - 完整支持 12 种码眼形态（含气泡 / 单圆角 / 星形 / 菱形 / 圆点阵 / 方点阵）与独立码眼双色；
 * - 支持纯色、4 向渐变（垂直 / 水平 / 对角 / 中心径向）、前景图纹理遮罩填充码点；
 * - 支持纯色背景、透明背景、背景图（含不透明度与圆角）；
 * - 支持 Logo 裁剪（原图 / 矩形 / 圆角 / 圆形）、比例与白底挖空保护；
 * - 支持 8 套草料级经典外框与信息标签卡（横版左文右码、微信扫一扫框、公众号绿底横卡、竖版海报、文件顶部条等），
 *   SVG 导出与 Canvas 高清 PNG / PDF 导出像素级一致。
 */

import {
  BUILTIN_QR_LOGOS,
  type QrDotShape,
  type QrEyeShape,
  type QrMatrixData,
  type QrStyleConfig,
} from "@/lib/qrSpec";
import { isBrowser } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

export interface RenderedQrSvg {
  svg: string;
  width: number;
  height: number;
}

const FONT_STACK =
  "'MiSans Z', 'PingFang SC', 'Microsoft YaHei UI', 'Noto Sans CJK SC', system-ui, sans-serif";

function escapeXml(raw: string): string {
  return raw
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&apos;");
}

function isFinderCell(row: number, col: number, size: number): boolean {
  const inTopLeft = row < 7 && col < 7;
  const inTopRight = row < 7 && col >= size - 7;
  const inBottomLeft = row >= size - 7 && col < 7;
  return inTopLeft || inTopRight || inBottomLeft;
}

function isDarkAt(rows: string[], row: number, col: number, size: number): boolean {
  if (row < 0 || col < 0 || row >= size || col >= size) {
    return false;
  }
  return rows[row].charCodeAt(col) === 49;
}

function resolveLogoHref(style: QrStyleConfig): string {
  if (style.logoDataUrl) {
    return style.logoDataUrl;
  }
  if (style.logoId) {
    return defaultTo(BUILTIN_QR_LOGOS.find((item) => item.id === style.logoId)?.dataUrl, "");
  }
  return "";
}

/** 构造四角独立圆角矩形的 SVG path */
function roundedCornerRectPath(
  posX: number,
  posY: number,
  width: number,
  height: number,
  tl: number,
  tr: number,
  br: number,
  bl: number,
): string {
  const rTL = Math.min(tl, width / 2, height / 2);
  const rTR = Math.min(tr, width / 2, height / 2);
  const rBR = Math.min(br, width / 2, height / 2);
  const rBL = Math.min(bl, width / 2, height / 2);
  const x2 = posX + width;
  const y2 = posY + height;
  return [
    `M${(posX + rTL).toFixed(3)},${posY.toFixed(3)}`,
    `H${(x2 - rTR).toFixed(3)}`,
    rTR > 0 ? `A${rTR.toFixed(3)},${rTR.toFixed(3)} 0 0 1 ${x2.toFixed(3)},${(posY + rTR).toFixed(3)}` : "",
    `V${(y2 - rBR).toFixed(3)}`,
    rBR > 0 ? `A${rBR.toFixed(3)},${rBR.toFixed(3)} 0 0 1 ${(x2 - rBR).toFixed(3)},${y2.toFixed(3)}` : "",
    `H${(posX + rBL).toFixed(3)}`,
    rBL > 0 ? `A${rBL.toFixed(3)},${rBL.toFixed(3)} 0 0 1 ${posX.toFixed(3)},${(y2 - rBL).toFixed(3)}` : "",
    `V${(posY + rTL).toFixed(3)}`,
    rTL > 0 ? `A${rTL.toFixed(3)},${rTL.toFixed(3)} 0 0 1 ${(posX + rTL).toFixed(3)},${posY.toFixed(3)}` : "",
    "Z",
  ]
    .filter(Boolean)
    .join("");
}

/** 构造四芒/八角星形路径（用于粗星形 / 细星形码点与星形码眼） */
function starPath(
  centerX: number,
  centerY: number,
  outerR: number,
  innerR: number,
  points = 4,
): string {
  const cmds: string[] = [];
  const total = points * 2;
  for (let idx = 0; idx < total; idx += 1) {
    const angle = (idx * Math.PI) / points - Math.PI / 2;
    const radius = idx % 2 === 0 ? outerR : innerR;
    const px = centerX + Math.cos(angle) * radius;
    const py = centerY + Math.sin(angle) * radius;
    cmds.push(`${idx === 0 ? "M" : "L"}${px.toFixed(3)},${py.toFixed(3)}`);
  }
  cmds.push("Z");
  return cmds.join("");
}

/** 绘制单个定位码眼（7×7 模块空间，原点为码眼左上角） */
export function renderEyeMarkup(
  eyeShape: QrEyeShape,
  originX: number,
  originY: number,
  outerFill: string,
  innerFill: string,
): string {
  const cx = originX + 3.5;
  const cy = originY + 3.5;

  if (eyeShape === "dot-eye" || eyeShape === "square-eye") {
    const parts: string[] = [];
    for (let r = 0; r < 7; r += 1) {
      for (let c = 0; c < 7; c += 1) {
        const isRing = r === 0 || r === 6 || c === 0 || c === 6;
        const isCore = r >= 2 && r <= 4 && c >= 2 && c <= 4;
        if (!isRing && !isCore) continue;
        const fill = isRing ? outerFill : innerFill;
        if (eyeShape === "dot-eye") {
          parts.push(
            `<circle cx="${(originX + c + 0.5).toFixed(2)}" cy="${(originY + r + 0.5).toFixed(2)}" r="0.43" fill="${fill}"/>`,
          );
        } else {
          parts.push(
            `<rect x="${(originX + c + 0.1).toFixed(2)}" y="${(originY + r + 0.1).toFixed(2)}" width="0.8" height="0.8" rx="0.14" fill="${fill}"/>`,
          );
        }
      }
    }
    return parts.join("");
  }

  if (eyeShape === "circle-bold" || eyeShape === "circle-thin") {
    const strokeW = eyeShape === "circle-bold" ? 1.15 : 0.72;
    const coreR = eyeShape === "circle-bold" ? 1.55 : 1.3;
    return [
      `<circle cx="${cx.toFixed(2)}" cy="${cy.toFixed(2)}" r="3.0" fill="none" stroke="${outerFill}" stroke-width="${strokeW}"/>`,
      `<circle cx="${cx.toFixed(2)}" cy="${cy.toFixed(2)}" r="${coreR}" fill="${innerFill}"/>`,
    ].join("");
  }

  if (eyeShape === "diamond") {
    const outerD = `M${cx},${originY + 0.2} L${originX + 6.8},${cy} L${cx},${originY + 6.8} L${originX + 0.2},${cy} Z`;
    const holeD = `M${cx},${originY + 1.45} L${originX + 5.55},${cy} L${cx},${originY + 5.55} L${originX + 1.45},${cy} Z`;
    const coreD = `M${cx},${originY + 2.05} L${originX + 4.95},${cy} L${cx},${originY + 4.95} L${originX + 2.05},${cy} Z`;
    return [
      `<path d="${outerD} ${holeD}" fill="${outerFill}" fill-rule="evenodd"/>`,
      `<path d="${coreD}" fill="${innerFill}"/>`,
    ].join("");
  }

  if (eyeShape === "star") {
    const outerRing = roundedCornerRectPath(originX, originY, 7, 7, 1.5, 1.5, 1.5, 1.5);
    const innerHole = roundedCornerRectPath(originX + 1, originY + 1, 5, 5, 0.8, 0.8, 0.8, 0.8);
    const coreStar = starPath(cx, cy, 1.75, 0.86, 4);
    return [
      `<path d="${outerRing} ${innerHole}" fill="${outerFill}" fill-rule="evenodd"/>`,
      `<path d="${coreStar}" fill="${innerFill}"/>`,
    ].join("");
  }

  if (eyeShape === "bubble") {
    const outerRing = roundedCornerRectPath(originX, originY, 7, 7, 3.2, 3.2, 0.65, 3.2);
    const innerHole = roundedCornerRectPath(originX + 1, originY + 1, 5, 5, 2.2, 2.2, 0.3, 2.2);
    const core = roundedCornerRectPath(originX + 2, originY + 2, 3, 3, 1.45, 1.45, 0.35, 1.45);
    return [
      `<path d="${outerRing} ${innerHole}" fill="${outerFill}" fill-rule="evenodd"/>`,
      `<path d="${core}" fill="${innerFill}"/>`,
    ].join("");
  }

  if (eyeShape === "leaf") {
    const outerRing = roundedCornerRectPath(originX, originY, 7, 7, 2.8, 0.35, 2.8, 0.35);
    const innerHole = roundedCornerRectPath(originX + 1, originY + 1, 5, 5, 1.9, 0.2, 1.9, 0.2);
    const core = roundedCornerRectPath(originX + 2, originY + 2, 3, 3, 1.25, 0.2, 1.25, 0.2);
    return [
      `<path d="${outerRing} ${innerHole}" fill="${outerFill}" fill-rule="evenodd"/>`,
      `<path d="${core}" fill="${innerFill}"/>`,
    ].join("");
  }

  // square / rounded / rounded-bold / rounded-thin
  const ringStroke =
    eyeShape === "rounded-bold" ? 1.18 : eyeShape === "rounded-thin" ? 0.72 : 1.0;
  const inset = ringStroke;
  const outerRadius =
    eyeShape === "square"
      ? 0
      : eyeShape === "rounded-bold"
        ? 2.1
        : eyeShape === "rounded-thin"
          ? 1.5
          : 1.65;
  const innerHoleRadius = Math.max(0, outerRadius - ringStroke * 0.75);
  const coreRadius =
    eyeShape === "square"
      ? 0
      : eyeShape === "rounded-bold"
        ? 1.15
        : eyeShape === "rounded-thin"
          ? 0.7
          : 0.85;

  const outerRing = roundedCornerRectPath(
    originX,
    originY,
    7,
    7,
    outerRadius,
    outerRadius,
    outerRadius,
    outerRadius,
  );
  const innerHole = roundedCornerRectPath(
    originX + inset,
    originY + inset,
    7 - inset * 2,
    7 - inset * 2,
    innerHoleRadius,
    innerHoleRadius,
    innerHoleRadius,
    innerHoleRadius,
  );
  const core = roundedCornerRectPath(
    originX + 2,
    originY + 2,
    3,
    3,
    coreRadius,
    coreRadius,
    coreRadius,
    coreRadius,
  );
  return [
    `<path d="${outerRing} ${innerHole}" fill="${outerFill}" fill-rule="evenodd"/>`,
    `<path d="${core}" fill="${innerFill}"/>`,
  ].join("");
}

/**
 * 将所有激活的方形数据模块合并为极少的无缝连续 SVG 轮廓路径（有向边界追踪）：
 * 相邻两个黑块共享的内边完全抵消、不再绘制，彻底消除浏览器/Canvas 抗锯齿在独立 `<rect>` 之间产生的割裂细缝。
 */
function buildMergedSquarePath(
  size: number,
  margin: number,
  isActive: (row: number, col: number) => boolean,
): string {
  // 有向边界段：起点 (x1,y1) -> 终点 (x2,y2)，顺时针环绕黑块外沿、逆时针环绕内部白洞
  interface DirectedEdge {
    x1: number;
    y1: number;
    x2: number;
    y2: number;
    dx: number;
    dy: number;
    used: boolean;
  }

  const edges: DirectedEdge[] = [];
  const outgoing = new Map<string, number[]>();

  const addEdge = (x1: number, y1: number, x2: number, y2: number) => {
    const idx = edges.length;
    edges.push({ x1, y1, x2, y2, dx: x2 - x1, dy: y2 - y1, used: false });
    const key = `${x1},${y1}`;
    const bucket = outgoing.get(key);
    if (bucket) {
      bucket.push(idx);
    } else {
      outgoing.set(key, [idx]);
    }
  };

  for (let row = 0; row < size; row += 1) {
    for (let col = 0; col < size; col += 1) {
      if (!isActive(row, col)) continue;
      if (!isActive(row - 1, col)) addEdge(col, row, col + 1, row);
      if (!isActive(row, col + 1)) addEdge(col + 1, row, col + 1, row + 1);
      if (!isActive(row + 1, col)) addEdge(col + 1, row + 1, col, row + 1);
      if (!isActive(row, col - 1)) addEdge(col, row + 1, col, row);
    }
  }

  const loops: string[] = [];

  for (let startIdx = 0; startIdx < edges.length; startIdx += 1) {
    if (edges[startIdx].used) continue;

    const points: Array<[number, number]> = [];
    let currentIdx = startIdx;

    while (true) {
      const edge = edges[currentIdx];
      if (edge.used) break;
      edge.used = true;
      points.push([edge.x1, edge.y1]);

      const nextCandidates = outgoing.get(`${edge.x2},${edge.y2}`);
      if (!nextCandidates || nextCandidates.length === 0) break;

      const available = nextCandidates.filter((candIdx) => !edges[candIdx].used);
      if (available.length === 0) break;

      if (available.length === 1) {
        currentIdx = available[0];
        continue;
      }

      // 对角棋盘格拐点（入度/出度均为 2）：优先右转（顺时针保持各自封闭，不自交）
      const rightDx = -edge.dy;
      const rightDy = edge.dx;
      const preferred = available.find(
        (candIdx) => edges[candIdx].dx === rightDx && edges[candIdx].dy === rightDy,
      );
      currentIdx = defaultTo(preferred, available[0]);
    }

    if (points.length < 3) continue;

    // 合并共线连续顶点，生成最紧凑的 H / V 正交轮廓指令
    const simplified: Array<[number, number]> = [];
    const totalPts = points.length;
    for (let idx = 0; idx < totalPts; idx += 1) {
      const prev = points[(idx - 1 + totalPts) % totalPts];
      const curr = points[idx];
      const next = points[(idx + 1) % totalPts];
      const sameX = prev[0] === curr[0] && curr[0] === next[0];
      const sameY = prev[1] === curr[1] && curr[1] === next[1];
      if (!sameX && !sameY) {
        simplified.push(curr);
      }
    }

    if (simplified.length < 3) continue;

    const first = simplified[0];
    const cmds: string[] = [`M${first[0] + margin},${first[1] + margin}`];
    for (let idx = 1; idx < simplified.length; idx += 1) {
      const prev = simplified[idx - 1];
      const curr = simplified[idx];
      if (curr[0] === prev[0]) {
        cmds.push(`V${curr[1] + margin}`);
      } else {
        cmds.push(`H${curr[0] + margin}`);
      }
    }
    cmds.push("Z");
    loops.push(cmds.join(""));
  }

  return loops.join("");
}

/** 绘制数据模块集合（自动避开 3 个 7×7 定位码眼与可选中心 Logo 挖空区） */
export function renderDataModulesMarkup(
  matrix: QrMatrixData,
  dotShape: QrDotShape,
  margin: number,
  fillPaint: string,
  knockoutBox: { minRow: number; maxRow: number; minCol: number; maxCol: number } | null,
): string {
  const { size, rows } = matrix;
  const isActive = (row: number, col: number): boolean => {
    if (row < 0 || col < 0 || row >= size || col >= size) return false;
    if (isFinderCell(row, col, size)) return false;
    if (
      knockoutBox &&
      row >= knockoutBox.minRow &&
      row <= knockoutBox.maxRow &&
      col >= knockoutBox.minCol &&
      col <= knockoutBox.maxCol
    ) {
      return false;
    }
    return isDarkAt(rows, row, col, size);
  };

  if (dotShape === "square") {
    const mergedPath = buildMergedSquarePath(size, margin, isActive);
    return mergedPath
      ? `<path d="${mergedPath}" fill="${fillPaint}" fill-rule="evenodd"/>`
      : "";
  }

  const chunks: string[] = [];

  if (dotShape === "h-bar") {
    for (let row = 0; row < size; row += 1) {
      let col = 0;
      while (col < size) {
        if (!isActive(row, col)) {
          col += 1;
          continue;
        }
        const startCol = col;
        while (col < size && isActive(row, col)) {
          col += 1;
        }
        const runLen = col - startCol;
        const px = startCol + margin + 0.06;
        const py = row + margin + 0.11;
        const width = runLen - 0.12;
        const height = 0.78;
        chunks.push(
          `<rect x="${px.toFixed(2)}" y="${py.toFixed(2)}" width="${width.toFixed(2)}" height="${height.toFixed(2)}" rx="0.39" ry="0.39" fill="${fillPaint}"/>`,
        );
      }
    }
    return chunks.join("");
  }

  if (dotShape === "v-bar") {
    for (let col = 0; col < size; col += 1) {
      let row = 0;
      while (row < size) {
        if (!isActive(row, col)) {
          row += 1;
          continue;
        }
        const startRow = row;
        while (row < size && isActive(row, col)) {
          row += 1;
        }
        const runLen = row - startRow;
        const px = col + margin + 0.11;
        const py = startRow + margin + 0.06;
        const width = 0.78;
        const height = runLen - 0.12;
        chunks.push(
          `<rect x="${px.toFixed(2)}" y="${py.toFixed(2)}" width="${width.toFixed(2)}" height="${height.toFixed(2)}" rx="0.39" ry="0.39" fill="${fillPaint}"/>`,
        );
      }
    }
    return chunks.join("");
  }

  // 逐模块形状
  for (let row = 0; row < size; row += 1) {
    for (let col = 0; col < size; col += 1) {
      if (!isActive(row, col)) {
        continue;
      }
      const px = col + margin;
      const py = row + margin;
      const cx = px + 0.5;
      const cy = py + 0.5;

      switch (dotShape) {
        case "liquid":
        case "round-liquid": {
          const top = isActive(row - 1, col);
          const right = isActive(row, col + 1);
          const bottom = isActive(row + 1, col);
          const left = isActive(row, col - 1);
          const radius = dotShape === "round-liquid" ? 0.49 : 0.36;
          const tl = !top && !left ? radius : 0;
          const tr = !top && !right ? radius : 0;
          const br = !bottom && !right ? radius : 0;
          const bl = !bottom && !left ? radius : 0;
          // 仅向存在相邻黑块的一侧内延 0.18 格消除亚像素抗锯齿缝，外轮廓严格齐边零外溢
          const overlap = 0.18;
          const extW = right ? 1 + overlap : 1;
          const extH = bottom ? 1 + overlap : 1;
          chunks.push(
            `<path d="${roundedCornerRectPath(px, py, extW, extH, tl, tr, br, bl)}" fill="${fillPaint}"/>`,
          );
          break;
        }
        case "stripe": {
          chunks.push(
            `<circle cx="${cx.toFixed(2)}" cy="${cy.toFixed(2)}" r="0.41" fill="${fillPaint}"/>`,
          );
          if (isActive(row + 1, col + 1)) {
            chunks.push(
              `<line x1="${cx.toFixed(2)}" y1="${cy.toFixed(2)}" x2="${(cx + 1).toFixed(2)}" y2="${(cy + 1).toFixed(2)}" stroke="${fillPaint}" stroke-width="0.46" stroke-linecap="round"/>`,
            );
          }
          if (isActive(row + 1, col - 1) && !isActive(row + 1, col) && !isActive(row, col - 1)) {
            chunks.push(
              `<line x1="${cx.toFixed(2)}" y1="${cy.toFixed(2)}" x2="${(cx - 1).toFixed(2)}" y2="${(cy + 1).toFixed(2)}" stroke="${fillPaint}" stroke-width="0.42" stroke-linecap="round"/>`,
            );
          }
          break;
        }
        case "tile": {
          chunks.push(
            `<rect x="${(px + 0.06).toFixed(2)}" y="${(py + 0.06).toFixed(2)}" width="0.88" height="0.88" rx="0.22" ry="0.22" fill="${fillPaint}"/>`,
          );
          break;
        }
        case "dot-lg": {
          chunks.push(
            `<circle cx="${cx.toFixed(2)}" cy="${cy.toFixed(2)}" r="0.46" fill="${fillPaint}"/>`,
          );
          break;
        }
        case "dot-sm": {
          chunks.push(
            `<circle cx="${cx.toFixed(2)}" cy="${cy.toFixed(2)}" r="0.35" fill="${fillPaint}"/>`,
          );
          break;
        }
        case "star-bold": {
          chunks.push(`<path d="${starPath(cx, cy, 0.54, 0.28, 4)}" fill="${fillPaint}"/>`);
          break;
        }
        case "star-thin": {
          chunks.push(`<path d="${starPath(cx, cy, 0.52, 0.19, 4)}" fill="${fillPaint}"/>`);
          break;
        }
        case "grid": {
          chunks.push(
            `<rect x="${(px + 0.08).toFixed(2)}" y="${(py + 0.08).toFixed(2)}" width="0.84" height="0.84" fill="${fillPaint}"/>`,
          );
          break;
        }
        case "diamond": {
          chunks.push(
            `<polygon points="${cx.toFixed(2)},${(py + 0.04).toFixed(2)} ${(px + 0.96).toFixed(2)},${cy.toFixed(2)} ${cx.toFixed(2)},${(py + 0.96).toFixed(2)} ${(px + 0.04).toFixed(2)},${cy.toFixed(2)}" fill="${fillPaint}"/>`,
          );
          break;
        }
        case "square-sm": {
          chunks.push(
            `<rect x="${(px + 0.16).toFixed(2)}" y="${(py + 0.16).toFixed(2)}" width="0.68" height="0.68" rx="0.08" ry="0.08" fill="${fillPaint}"/>`,
          );
          break;
        }
      }
    }
  }

  // 圆液化内凹桥接（让空白 L 拐角也更丝滑）
  if (dotShape === "round-liquid") {
    for (let row = 0; row < size; row += 1) {
      for (let col = 0; col < size; col += 1) {
        if (isActive(row, col) || isFinderCell(row, col, size)) {
          continue;
        }
        if (
          knockoutBox &&
          row >= knockoutBox.minRow &&
          row <= knockoutBox.maxRow &&
          col >= knockoutBox.minCol &&
          col <= knockoutBox.maxCol
        ) {
          continue;
        }
        const px = col + margin;
        const py = row + margin;
        const r = 0.24;
        const top = isActive(row - 1, col);
        const right = isActive(row, col + 1);
        const bottom = isActive(row + 1, col);
        const left = isActive(row, col - 1);
        if (top && left) {
          chunks.push(
            `<path d="M${px},${py} H${(px + r).toFixed(2)} A${r},${r} 0 0 0 ${px},${(py + r).toFixed(2)} Z" fill="${fillPaint}"/>`,
          );
        }
        if (top && right) {
          chunks.push(
            `<path d="M${px + 1},${py} V${(py + r).toFixed(2)} A${r},${r} 0 0 0 ${(px + 1 - r).toFixed(2)},${py} Z" fill="${fillPaint}"/>`,
          );
        }
        if (bottom && right) {
          chunks.push(
            `<path d="M${px + 1},${py + 1} H${(px + 1 - r).toFixed(2)} A${r},${r} 0 0 0 ${px + 1},${(py + 1 - r).toFixed(2)} Z" fill="${fillPaint}"/>`,
          );
        }
        if (bottom && left) {
          chunks.push(
            `<path d="M${px},${py + 1} V${(py + 1 - r).toFixed(2)} A${r},${r} 0 0 0 ${(px + r).toFixed(2)},${py + 1} Z" fill="${fillPaint}"/>`,
          );
        }
      }
    }
  }

  return chunks.join("");
}

/** 构造居中绘制的纯二维码 SVG 片段（独立 `<svg x y width height viewBox>` 嵌套，便于精准摆放到各类外框模板中） */
function buildInnerQrSvg(
  matrix: QrMatrixData,
  style: QrStyleConfig,
  boxX: number,
  boxY: number,
  boxSize: number,
  idPrefix: string,
): string {
  const margin = Math.max(0, Math.min(12, Math.round(style.margin)));
  const total = matrix.size + margin * 2;
  const logoHref = resolveLogoHref(style);
  const hasLogo = logoHref.length > 0;

  let knockoutBox: { minRow: number; maxRow: number; minCol: number; maxCol: number } | null = null;
  const logoRatio = Math.max(12, Math.min(30, style.logoScale)) / 100;
  const logoModSize = matrix.size * logoRatio;
  if (hasLogo && style.logoKnockout) {
    const padMods = logoModSize / 2 + 0.55;
    const center = matrix.size / 2;
    knockoutBox = {
      minRow: Math.floor(center - padMods),
      maxRow: Math.ceil(center + padMods) - 1,
      minCol: Math.floor(center - padMods),
      maxCol: Math.ceil(center + padMods) - 1,
    };
  }

  const defs: string[] = [];
  const bgClipId = `${idPrefix}-bg-clip`;
  const cornerModR = (Math.max(0, Math.min(36, style.bgCornerRadius)) / 360) * total;

  if (cornerModR > 0) {
    defs.push(
      `<clipPath id="${bgClipId}"><rect x="0" y="0" width="${total}" height="${total}" rx="${cornerModR.toFixed(2)}" ry="${cornerModR.toFixed(2)}"/></clipPath>`,
    );
  }

  let fgPaint = style.fgColor || "#111827";
  const useFgImage = style.colorMode === "image" && Boolean(style.fgImageDataUrl);
  const gradId = `${idPrefix}-fg-grad`;
  const fgMaskId = `${idPrefix}-fg-mask`;

  if (style.colorMode === "gradient") {
    const c1 = style.gradientStart || "#1D4ED8";
    const c2 = style.gradientEnd || "#0EA5E9";
    if (style.gradientDirection === "radial") {
      defs.push(
        `<radialGradient id="${gradId}" cx="50%" cy="50%" r="55%"><stop offset="0%" stop-color="${c1}"/><stop offset="100%" stop-color="${c2}"/></radialGradient>`,
      );
    } else {
      const coords =
        style.gradientDirection === "horizontal"
          ? `x1="0%" y1="0%" x2="100%" y2="0%"`
          : style.gradientDirection === "vertical"
            ? `x1="0%" y1="0%" x2="0%" y2="100%"`
            : `x1="0%" y1="0%" x2="100%" y2="100%"`;
      defs.push(
        `<linearGradient id="${gradId}" ${coords}><stop offset="0%" stop-color="${c1}"/><stop offset="100%" stop-color="${c2}"/></linearGradient>`,
      );
    }
    fgPaint = `url(#${gradId})`;
  }

  const eyeOuterPaint = style.customEyeColor ? style.eyeOuterColor || "#111827" : fgPaint;
  const eyeInnerPaint = style.customEyeColor ? style.eyeInnerColor || "#111827" : fgPaint;

  const dataMarkup = renderDataModulesMarkup(
    matrix,
    style.dotShape,
    margin,
    useFgImage ? "#FFFFFF" : fgPaint,
    knockoutBox,
  );

  const eyeOrigins: [number, number][] = [
    [margin, margin],
    [margin + matrix.size - 7, margin],
    [margin, margin + matrix.size - 7],
  ];
  const eyesMarkup = eyeOrigins
    .map(([ex, ey]) =>
      renderEyeMarkup(
        style.eyeShape,
        ex,
        ey,
        useFgImage && !style.customEyeColor ? "#FFFFFF" : eyeOuterPaint,
        useFgImage && !style.customEyeColor ? "#FFFFFF" : eyeInnerPaint,
      ),
    )
    .join("");

  let fgLayer = "";
  if (useFgImage) {
    const maskEyes = style.customEyeColor ? "" : eyesMarkup;
    defs.push(
      `<mask id="${fgMaskId}" maskUnits="userSpaceOnUse" x="0" y="0" width="${total}" height="${total}"><rect x="0" y="0" width="${total}" height="${total}" fill="#000"/>${dataMarkup}${maskEyes}</mask>`,
    );
    fgLayer = [
      `<image href="${escapeXml(style.fgImageDataUrl)}" x="0" y="0" width="${total}" height="${total}" preserveAspectRatio="xMidYMid slice" mask="url(#${fgMaskId})"/>`,
      style.customEyeColor ? eyesMarkup : "",
    ].join("");
  } else {
    fgLayer = `${dataMarkup}${eyesMarkup}`;
  }

  // 背景层
  const bgParts: string[] = [];
  if (style.bgMode === "solid") {
    const bgHex = style.bgColor || "#FFFFFF";
    bgParts.push(`<rect x="0" y="0" width="${total}" height="${total}" fill="${bgHex}"/>`);
  } else if (style.bgMode === "image" && style.bgImageDataUrl) {
    bgParts.push(
      `<rect x="0" y="0" width="${total}" height="${total}" fill="${style.bgColor || "#FFFFFF"}"/>`,
    );
    const opacity = (Math.max(10, Math.min(100, style.bgImageOpacity)) / 100).toFixed(2);
    bgParts.push(
      `<image href="${escapeXml(style.bgImageDataUrl)}" x="0" y="0" width="${total}" height="${total}" preserveAspectRatio="xMidYMid slice" opacity="${opacity}"/>`,
    );
  }

  // 中心 Logo 层
  let logoLayer = "";
  if (hasLogo) {
    const logoBox = logoModSize;
    const lx = (total - logoBox) / 2;
    const ly = (total - logoBox) / 2;
    const pad = style.logoKnockout ? Math.max(0.45, logoBox * 0.1) : 0;
    const backFill = style.bgMode === "solid" && style.bgColor ? style.bgColor : "#FFFFFF";
    const logoClipId = `${idPrefix}-logo-clip`;

    let backShape = "";
    if (style.logoKnockout) {
      if (style.logoCrop === "circle") {
        backShape = `<circle cx="${(total / 2).toFixed(2)}" cy="${(total / 2).toFixed(2)}" r="${(logoBox / 2 + pad).toFixed(2)}" fill="${backFill}"/>`;
      } else {
        const rx = style.logoCrop === "rect" ? 0.25 : Math.min(1.1, (logoBox + pad * 2) * 0.2);
        backShape = `<rect x="${(lx - pad).toFixed(2)}" y="${(ly - pad).toFixed(2)}" width="${(logoBox + pad * 2).toFixed(2)}" height="${(logoBox + pad * 2).toFixed(2)}" rx="${rx.toFixed(2)}" fill="${backFill}"/>`;
      }
    }

    let clipAttr = "";
    if (style.logoCrop === "circle") {
      defs.push(
        `<clipPath id="${logoClipId}"><circle cx="${(total / 2).toFixed(2)}" cy="${(total / 2).toFixed(2)}" r="${(logoBox / 2).toFixed(2)}"/></clipPath>`,
      );
      clipAttr = ` clip-path="url(#${logoClipId})"`;
    } else if (style.logoCrop === "rounded") {
      const rx = Math.min(1.0, logoBox * 0.18);
      defs.push(
        `<clipPath id="${logoClipId}"><rect x="${lx.toFixed(2)}" y="${ly.toFixed(2)}" width="${logoBox.toFixed(2)}" height="${logoBox.toFixed(2)}" rx="${rx.toFixed(2)}"/></clipPath>`,
      );
      clipAttr = ` clip-path="url(#${logoClipId})"`;
    } else if (style.logoCrop === "rect") {
      defs.push(
        `<clipPath id="${logoClipId}"><rect x="${lx.toFixed(2)}" y="${ly.toFixed(2)}" width="${logoBox.toFixed(2)}" height="${logoBox.toFixed(2)}"/></clipPath>`,
      );
      clipAttr = ` clip-path="url(#${logoClipId})"`;
    }

    const preserve = style.logoCrop === "original" ? "xMidYMid meet" : "xMidYMid slice";
    logoLayer = `${backShape}<image href="${escapeXml(logoHref)}" x="${lx.toFixed(2)}" y="${ly.toFixed(2)}" width="${logoBox.toFixed(2)}" height="${logoBox.toFixed(2)}" preserveAspectRatio="${preserve}"${clipAttr}/>`;
  }

  const groupClipAttr = cornerModR > 0 ? ` clip-path="url(#${bgClipId})"` : "";
  return [
    `<svg x="${boxX}" y="${boxY}" width="${boxSize}" height="${boxSize}" viewBox="0 0 ${total} ${total}" shape-rendering="geometricPrecision">`,
    defs.length > 0 ? `<defs>${defs.join("")}</defs>` : "",
    `<g${groupClipAttr}>${bgParts.join("")}${fgLayer}${logoLayer}</g>`,
    `</svg>`,
  ].join("");
}

/** 简单中文友好断行，确保横卡/竖卡副标题不溢出 */
function wrapTextLines(text: string, maxUnitsPerLine: number, maxLines: number): string[] {
  const clean = text.trim();
  if (!clean) return [];
  const lines: string[] = [];
  let current = "";
  let units = 0;
  for (const ch of clean) {
    if (ch === "\n") {
      lines.push(current);
      current = "";
      units = 0;
      if (lines.length >= maxLines) break;
      continue;
    }
    const chUnits = ch.charCodeAt(0) > 127 ? 1 : 0.56;
    if (units + chUnits > maxUnitsPerLine && current.length > 0) {
      lines.push(current);
      current = ch;
      units = chUnits;
      if (lines.length >= maxLines) break;
    } else {
      current += ch;
      units += chUnits;
    }
  }
  if (current && lines.length < maxLines) {
    lines.push(current);
  }
  return lines;
}

/**
 * 渲染完整二维码成品（含所选模板外框、标题/副标题/底部提示），返回独立可保存的矢量 SVG 及自然尺寸。
 */
export function renderStyledQrSvg(
  matrix: QrMatrixData,
  style: QrStyleConfig,
  options?: {
    exportWidthPx?: number;
    titleOverride?: string;
    subtitleOverride?: string;
    idPrefix?: string;
  },
): RenderedQrSvg {
  const idPrefix = defaultTo(options?.idPrefix, "zqr");
  const title = (defaultTo(options?.titleOverride, style.frameTitle)).trim();
  const subtitle = (defaultTo(options?.subtitleOverride, style.frameSubtitle)).trim();
  const footer = style.frameFooter.trim();
  const accent = style.frameAccentColor || "#111827";

  let vbWidth = 420;
  let vbHeight = 420;
  let body = "";

  switch (style.framePreset) {
    case "none": {
      vbWidth = 420;
      vbHeight = 420;
      body = buildInnerQrSvg(matrix, style, 0, 0, 420, idPrefix);
      break;
    }
    case "soft-blue": {
      vbWidth = 440;
      vbHeight = title ? 512 : 440;
      const qrSvg = buildInnerQrSvg(matrix, style, 36, 36, 368, idPrefix);
      body = [
        `<rect x="0" y="0" width="${vbWidth}" height="${vbHeight}" rx="28" fill="#F8FAFC"/>`,
        `<rect x="1" y="1" width="${vbWidth - 2}" height="${vbHeight - 2}" rx="27" fill="none" stroke="${accent}" stroke-opacity="0.18" stroke-width="2"/>`,
        `<rect x="24" y="24" width="392" height="392" rx="20" fill="#FFFFFF" stroke="#E2E8F0" stroke-width="1.2"/>`,
        qrSvg,
        title
          ? `<text x="220" y="468" text-anchor="middle" font-family="${FONT_STACK}" font-size="22" font-weight="600" fill="${accent}">${escapeXml(title)}</text>`
          : "",
      ].join("");
      break;
    }
    case "wechat-border": {
      vbWidth = 440;
      vbHeight = 524;
      const qrSvg = buildInnerQrSvg(matrix, style, 44, 42, 352, idPrefix);
      body = [
        `<rect x="0" y="0" width="440" height="524" rx="22" fill="#FFFFFF"/>`,
        `<rect x="16" y="16" width="408" height="492" rx="16" fill="none" stroke="${accent}" stroke-width="3.5"/>`,
        // 四角粗 L 强调角标
        `<path d="M16 48V24a8 8 0 0 1 8-8h24M392 16h24a8 8 0 0 1 8 8v24M16 476v24a8 8 0 0 0 8 8h24M392 508h24a8 8 0 0 0 8-8v-24" fill="none" stroke="${accent}" stroke-width="6" stroke-linecap="round"/>`,
        qrSvg,
        `<line x1="48" y1="418" x2="392" y2="418" stroke="#E5E7EB" stroke-width="1.2"/>`,
        `<text x="220" y="458" text-anchor="middle" font-family="${FONT_STACK}" font-size="24" font-weight="700" fill="${accent}">${escapeXml(title || "微信扫一扫")}</text>`,
        footer
          ? `<text x="220" y="486" text-anchor="middle" font-family="${FONT_STACK}" font-size="14" fill="#64748B">${escapeXml(footer)}</text>`
          : "",
      ].join("");
      break;
    }
    case "dark-badge": {
      vbWidth = 440;
      vbHeight = 528;
      const qrSvg = buildInnerQrSvg(matrix, style, 36, 36, 368, idPrefix);
      body = [
        `<rect x="0" y="0" width="440" height="528" rx="24" fill="${accent}"/>`,
        `<rect x="20" y="20" width="400" height="400" rx="16" fill="#FFFFFF"/>`,
        qrSvg,
        `<text x="220" y="476" text-anchor="middle" font-family="${FONT_STACK}" font-size="24" font-weight="700" fill="#FFFFFF">${escapeXml(title || "扫码了解详情")}</text>`,
      ].join("");
      break;
    }
    case "horizontal-card": {
      vbWidth = 760;
      vbHeight = 360;
      const qrSvg = buildInnerQrSvg(matrix, style, 444, 42, 276, idPrefix);
      const subLines = wrapTextLines(subtitle, 16, 3);
      const subText = subLines
        .map(
          (line, idx) =>
            `<text x="44" y="${156 + idx * 30}" font-family="${FONT_STACK}" font-size="18" fill="#475569">${escapeXml(line)}</text>`,
        )
        .join("");
      body = [
        `<rect x="0" y="0" width="760" height="360" rx="22" fill="#FFFFFF"/>`,
        `<rect x="1" y="1" width="758" height="358" rx="21" fill="none" stroke="#E2E8F0" stroke-width="2"/>`,
        `<rect x="0" y="0" width="14" height="360" rx="4" fill="${accent}"/>`,
        `<text x="44" y="102" font-family="${FONT_STACK}" font-size="30" font-weight="700" fill="#0F172A">${escapeXml(title || "信息标签卡")}</text>`,
        subText,
        footer
          ? `<line x1="44" y1="274" x2="392" y2="274" stroke="#E2E8F0" stroke-width="1.2"/><text x="44" y="308" font-family="${FONT_STACK}" font-size="15" font-weight="500" fill="${accent}">${escapeXml(footer)}</text>`
          : "",
        `<rect x="430" y="28" width="304" height="304" rx="16" fill="#F8FAFC" stroke="#E2E8F0" stroke-width="1.2"/>`,
        qrSvg,
      ].join("");
      break;
    }
    case "wechat-mp": {
      vbWidth = 760;
      vbHeight = 340;
      const qrSvg = buildInnerQrSvg(matrix, style, 464, 44, 252, idPrefix);
      const subLines = wrapTextLines(subtitle, 17, 2);
      const subText = subLines
        .map(
          (line, idx) =>
            `<text x="46" y="${152 + idx * 30}" font-family="${FONT_STACK}" font-size="18" fill="#ECFDF5">${escapeXml(line)}</text>`,
        )
        .join("");
      body = [
        `<defs><linearGradient id="${idPrefix}-mp-bg" x1="0%" y1="0%" x2="100%" y2="100%"><stop offset="0%" stop-color="${accent}"/><stop offset="100%" stop-color="#059669"/></linearGradient></defs>`,
        `<rect x="0" y="0" width="760" height="340" rx="24" fill="url(#${idPrefix}-mp-bg)"/>`,
        `<circle cx="110" cy="310" r="110" fill="#FFFFFF" fill-opacity="0.07"/>`,
        `<circle cx="380" cy="30" r="76" fill="#FFFFFF" fill-opacity="0.06"/>`,
        `<text x="46" y="104" font-family="${FONT_STACK}" font-size="32" font-weight="700" fill="#FFFFFF">${escapeXml(title || "关注官方公众号")}</text>`,
        subText,
        footer
          ? `<rect x="46" y="250" width="212" height="38" rx="19" fill="#FFFFFF" fill-opacity="0.18"/><text x="152" y="275" text-anchor="middle" font-family="${FONT_STACK}" font-size="15" font-weight="600" fill="#FFFFFF">${escapeXml(footer)}</text>`
          : "",
        `<rect x="450" y="30" width="280" height="280" rx="18" fill="#FFFFFF"/>`,
        qrSvg,
      ].join("");
      break;
    }
    case "vertical-poster": {
      vbWidth = 480;
      vbHeight = 640;
      const qrSvg = buildInnerQrSvg(matrix, style, 78, 172, 324, idPrefix);
      const subLines = wrapTextLines(subtitle, 19, 2);
      const subText = subLines
        .map(
          (line, idx) =>
            `<text x="240" y="${108 + idx * 24}" text-anchor="middle" font-family="${FONT_STACK}" font-size="15.5" fill="#E2E8F0">${escapeXml(line)}</text>`,
        )
        .join("");
      body = [
        `<rect x="0" y="0" width="480" height="640" rx="28" fill="#FFFFFF"/>`,
        `<rect x="0" y="0" width="480" height="236" rx="28" fill="${accent}"/>`,
        `<rect x="0" y="200" width="480" height="36" fill="${accent}"/>`,
        `<text x="240" y="70" text-anchor="middle" font-family="${FONT_STACK}" font-size="28" font-weight="700" fill="#FFFFFF">${escapeXml(title || "扫码立即访问")}</text>`,
        subText,
        `<rect x="54" y="152" width="372" height="372" rx="22" fill="#FFFFFF" stroke="#E2E8F0" stroke-width="1.5"/>`,
        qrSvg,
        `<text x="240" y="576" text-anchor="middle" font-family="${FONT_STACK}" font-size="16" font-weight="600" fill="${accent}">${escapeXml(footer || "扫一扫打开内容")}</text>`,
        `<rect x="1" y="1" width="478" height="638" rx="27" fill="none" stroke="#E2E8F0" stroke-width="2"/>`,
      ].join("");
      break;
    }
    case "doc-top-bar": {
      vbWidth = 800;
      vbHeight = 200;
      const qrSvg = buildInnerQrSvg(matrix, style, 624, 22, 156, idPrefix);
      const subLines = wrapTextLines(subtitle, 28, 2);
      const subText = subLines
        .map(
          (line, idx) =>
            `<text x="32" y="${100 + idx * 24}" font-family="${FONT_STACK}" font-size="15.5" fill="#475569">${escapeXml(line)}</text>`,
        )
        .join("");
      body = [
        `<rect x="0" y="0" width="800" height="200" rx="14" fill="#FFFFFF"/>`,
        `<rect x="1" y="1" width="798" height="198" rx="13" fill="none" stroke="${accent}" stroke-width="2"/>`,
        `<rect x="0" y="0" width="800" height="10" fill="${accent}"/>`,
        `<text x="32" y="64" font-family="${FONT_STACK}" font-size="24" font-weight="700" fill="#0F172A">${escapeXml(title || "文件顶部信息条")}</text>`,
        subText,
        footer
          ? `<text x="32" y="168" font-family="${FONT_STACK}" font-size="13.5" font-weight="600" fill="${accent}">${escapeXml(footer)}</text>`
          : "",
        `<line x1="600" y1="24" x2="600" y2="176" stroke="#E2E8F0" stroke-width="1.5" stroke-dasharray="4 4"/>`,
        qrSvg,
      ].join("");
      break;
    }
  }

  const exportWidth = Math.max(128, Math.min(4096, Math.round(defaultTo(options?.exportWidthPx, vbWidth))));
  const exportHeight = Math.max(128, Math.round((exportWidth * vbHeight) / vbWidth));

  const svg = [
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${vbWidth} ${vbHeight}" width="${exportWidth}" height="${exportHeight}">`,
    body,
    `</svg>`,
  ].join("");

  return { svg, width: exportWidth, height: exportHeight };
}

/**
 * 将同源矢量 SVG 字符串高精度渲染到离屏 Canvas（供 PNG / JPG 导出与剪贴板复制复用）。
 * 当 `matteBackground` 非空时先铺满纯色底（JPG 无透明通道，必须先铺白底或背景色，避免透明区变黑）。
 */
async function rasterizeSvgToBlob(
  svgMarkup: string,
  width: number,
  height: number,
  mimeType: "image/png" | "image/jpeg",
  options?: { matteBackground?: string; quality?: number },
): Promise<Uint8Array> {
  const blob = new Blob([svgMarkup], { type: "image/svg+xml;charset=utf-8" });
  const objectUrl = URL.createObjectURL(blob);
  try {
    const img = await new Promise<HTMLImageElement>((resolve, reject) => {
      const element = new Image();
      element.onload = () => resolve(element);
      element.onerror = () => reject(new Error("无法渲染二维码矢量图到画布"));
      element.src = objectUrl;
    });
    const canvas = document.createElement("canvas");
    canvas.width = Math.max(64, Math.min(4096, Math.round(width)));
    canvas.height = Math.max(64, Math.min(4096, Math.round(height)));
    const ctx = canvas.getContext("2d");
    if (!ctx) {
      throw new Error("无法创建 2D 画布上下文");
    }
    if (options?.matteBackground) {
      ctx.fillStyle = options.matteBackground;
      ctx.fillRect(0, 0, canvas.width, canvas.height);
    }
    ctx.imageSmoothingEnabled = true;
    ctx.imageSmoothingQuality = "high";
    ctx.drawImage(img, 0, 0, canvas.width, canvas.height);

    const outBlob = await new Promise<Blob>((resolve, reject) => {
      const handleBlob = (result: Blob | null) => {
        if (result) resolve(result);
        else reject(new Error(mimeType === "image/jpeg" ? "导出 JPG 数据失败" : "导出 PNG 数据失败"));
      };
      if (mimeType === "image/jpeg") {
        canvas.toBlob(handleBlob, mimeType, defaultTo(options?.quality, 0.94));
      } else {
        canvas.toBlob(handleBlob, mimeType);
      }
    });
    const buffer = await outBlob.arrayBuffer();
    return new Uint8Array(buffer);
  } finally {
    URL.revokeObjectURL(objectUrl);
  }
}

/**
 * 将同源矢量 SVG 字符串高精度光栅化为 PNG 字节数组（用于下载高清 PNG、复制剪贴板图片、批量 PNG 导出与 A4 打印 PDF）。
 */
export async function rasterizeSvgToPngBytes(
  svgMarkup: string,
  width: number,
  height: number,
): Promise<Uint8Array> {
  return rasterizeSvgToBlob(svgMarkup, width, height, "image/png");
}

/**
 * 将同源矢量 SVG 字符串高精度光栅化为 JPG 字节数组（自动铺底色避免透明通道发黑）。
 */
export async function rasterizeSvgToJpegBytes(
  svgMarkup: string,
  width: number,
  height: number,
  matteBackground = "#FFFFFF",
  quality = 0.94,
): Promise<Uint8Array> {
  return rasterizeSvgToBlob(svgMarkup, width, height, "image/jpeg", {
    matteBackground: matteBackground || "#FFFFFF",
    quality,
  });
}

/** 将 PNG 二进制写入系统剪贴板 */
export async function copyPngBytesToClipboard(pngBytes: Uint8Array): Promise<void> {
  if (!isBrowser() || !navigator.clipboard?.write) {
    throw new Error("当前环境不支持图片剪贴板写入");
  }
  const copyBuffer = new Uint8Array(pngBytes.byteLength);
  copyBuffer.set(pngBytes);
  const blob = new Blob([copyBuffer], { type: "image/png" });
  await navigator.clipboard.write([new ClipboardItem({ "image/png": blob })]);
}

/** 将本地图片字节转为 data:image/* URI（用于前景图 / 背景图 / 自定义 Logo，彻底规避 Canvas 跨域污染） */
export function imageBytesToDataUrl(bytes: Uint8Array, ext = "png"): string {
  const lower = ext.replace(/^\./, "").toLowerCase();
  const mime =
    lower === "jpg" || lower === "jpeg"
      ? "image/jpeg"
      : lower === "webp"
        ? "image/webp"
        : lower === "svg"
          ? "image/svg+xml"
          : lower === "gif"
            ? "image/gif"
            : "image/png";
  let binary = "";
  const chunk = 0x8000;
  for (let offset = 0; offset < bytes.length; offset += chunk) {
    binary += String.fromCharCode(...bytes.subarray(offset, offset + chunk));
  }
  return `data:${mime};base64,${btoa(binary)}`;
}
