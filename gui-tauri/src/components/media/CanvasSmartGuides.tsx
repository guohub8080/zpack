import { cn } from "@/lib/cn";
import { clampNumber } from "@/lib/timelineSpec";
import { isNull } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

export interface SmartGuideLine {
  axis: "x" | "y";
  /** 参考线在画布舞台中的百分比位置（0 ~ 100） */
  percent: number;
  /** primary = 画布中心或外框边界（PS 洋红线）；secondary = 图层互相对齐或安全边距（青色对齐线） */
  tone?: "primary" | "secondary";
}

export interface BoxSnapTarget {
  /** 目标坐标（画布像素坐标系） */
  coord: number;
  /** 允许匹配的对象特征点：center = 对象中心；edge = 对象起止边缘；both = 中心与边缘均可 */
  match: "center" | "edge" | "both";
  tone?: "primary" | "secondary";
  label?: string;
}

export interface BoxSnapResult {
  /** 吸附位置修正量（直接加到候选坐标上即可精确对齐） */
  delta: number;
  /** 命中的参考线百分比（未命中为 `null`） */
  guidePercent: number | null;
  guideTone: "primary" | "secondary";
  label?: string;
}

/**
 * 一维包围盒智能磁吸求解器（Photoshop Smart Guides 规则）：
 * - 对象的中心点仅吸附到中心类锚点（画布中心、其他图层中心），避免中心误吸到外边框；
 * - 对象的左右/上下边缘吸附到画布边界、安全边距、内嵌画面边缘或其他图层边缘；
 * - 同距离下优先吸附 `primary`（画布正中与画布外边缘）。
 */
export function solveBoxSnap1D(
  boxStart: number,
  boxSize: number,
  canvasSpan: number,
  thresholdPx: number,
  targets: BoxSnapTarget[],
): BoxSnapResult {
  if (canvasSpan <= 0 || thresholdPx <= 0 || targets.length === 0) {
    return { delta: 0, guidePercent: null, guideTone: "primary" };
  }

  const boxCenter = boxStart + boxSize / 2;
  const boxEnd = boxStart + boxSize;

  let bestScore = Infinity;
  let bestDelta = 0;
  let bestCoord: number | null = null;
  let bestTone: "primary" | "secondary" = "primary";
  let bestLabel: string | undefined;

  const tryMatch = (
    anchorCoord: number,
    target: BoxSnapTarget,
    isCenterAnchor: boolean,
  ) => {
    const rawDist = Math.abs(target.coord - anchorCoord);
    if (rawDist > thresholdPx) {
      return;
    }
    const tone = defaultTo(target.tone, "primary");
    // 微小优先级偏置：画布中心/主参考线在同等距离内优先锁定
    const priorityBias =
      (tone === "primary" ? 0 : 0.25) + (isCenterAnchor ? 0 : 0.1);
    const score = rawDist + priorityBias;
    if (score < bestScore) {
      bestScore = score;
      bestDelta = target.coord - anchorCoord;
      bestCoord = target.coord;
      bestTone = tone;
      bestLabel = target.label;
    }
  };

  for (const target of targets) {
    if (target.match === "center" || target.match === "both") {
      tryMatch(boxCenter, target, true);
    }
    if (target.match === "edge" || target.match === "both") {
      tryMatch(boxStart, target, false);
      tryMatch(boxEnd, target, false);
    }
  }

  if (isNull(bestCoord)) {
    return { delta: 0, guidePercent: null, guideTone: "primary" };
  }

  return {
    delta: bestDelta,
    guidePercent: clampNumber((bestCoord / canvasSpan) * 100, 0, 100),
    guideTone: bestTone,
    label: bestLabel,
  };
}

/** 一维标量磁吸（用于时间轴关键帧/字幕边缘对播放头及相邻片段的自动吸附） */
export function solveScalarSnap(
  candidate: number,
  targets: number[],
  threshold: number,
): { value: number; snapped: boolean } {
  if (threshold <= 0 || targets.length === 0) {
    return { value: candidate, snapped: false };
  }
  let bestDist = threshold;
  let bestTarget = candidate;
  let snapped = false;
  for (const target of targets) {
    const dist = Math.abs(target - candidate);
    if (dist <= bestDist) {
      bestDist = dist;
      bestTarget = target;
      snapped = true;
    }
  }
  return { value: bestTarget, snapped };
}

export interface CanvasSmartGuidesProps {
  guides: SmartGuideLine[];
  /** 吸附状态浮标（如 `"中心对齐"`、`"90°"`、`"横向撑满"`） */
  badgeText?: string | null;
}

/**
 * Photoshop 风格画布智能参考线覆盖层：
 * - 画布中心与边界对齐采用经典 PS 高对比洋红细线（`#ff2e93`），图层/安全边距对齐采用青色细线（`#38bdf8`）；
 * - 横纵同时命中画布正中心 `(50%, 50%)` 时点亮十字中心锁定靶心。
 */
export function CanvasSmartGuides({ guides, badgeText }: CanvasSmartGuidesProps) {
  if (guides.length === 0 && !badgeText) {
    return null;
  }

  const hasCenterX = guides.some(
    (item) => item.axis === "x" && Math.abs(item.percent - 50) < 0.25,
  );
  const hasCenterY = guides.some(
    (item) => item.axis === "y" && Math.abs(item.percent - 50) < 0.25,
  );

  return (
    <div aria-hidden="true" className="pointer-events-none absolute inset-0 z-30 overflow-hidden">
      {guides.map((guide, idx) => {
        const colorClass =
          guide.tone === "secondary"
            ? "bg-[#38bdf8] shadow-[0_0_2px_rgba(0,0,0,0.65)]"
            : "bg-[#ff2e93] shadow-[0_0_2px_rgba(0,0,0,0.65)]";

        if (guide.axis === "x") {
          const atLeft = guide.percent <= 0.2;
          const atRight = guide.percent >= 99.8;
          return (
            <span
              key={`gx-${idx}-${guide.percent.toFixed(2)}`}
              style={
                atLeft
                  ? { left: 0 }
                  : atRight
                    ? { right: 0 }
                    : { left: `${guide.percent}%` }
              }
              className={cn(
                "absolute inset-y-0 w-px",
                !atLeft && !atRight && "-translate-x-1/2",
                colorClass,
              )}
            />
          );
        }

        const atTop = guide.percent <= 0.2;
        const atBottom = guide.percent >= 99.8;
        return (
          <span
            key={`gy-${idx}-${guide.percent.toFixed(2)}`}
            style={
              atTop
                ? { top: 0 }
                : atBottom
                  ? { bottom: 0 }
                  : { top: `${guide.percent}%` }
            }
            className={cn(
              "absolute inset-x-0 h-px",
              !atTop && !atBottom && "-translate-y-1/2",
              colorClass,
            )}
          />
        );
      })}

      {hasCenterX && hasCenterY && (
        <span className="absolute top-1/2 left-1/2 size-2.5 -translate-x-1/2 -translate-y-1/2 rounded-full border border-[#ff2e93] bg-white/90 shadow-[0_0_4px_rgba(0,0,0,0.6)]" />
      )}

      {badgeText && (
        <span className="absolute top-2 left-1/2 -translate-x-1/2 rounded-md bg-slate-950/82 px-2 py-0.5 font-sans text-[11.5px] font-medium whitespace-nowrap tabular-nums text-white shadow-md ring-1 ring-white/15 backdrop-blur-xs">
          {badgeText}
        </span>
      )}
    </div>
  );
}
