import { defaultTo } from "es-toolkit/compat";
/** 音视频剪辑时间轴公共刻度、时间码格式化与解析工具（VideoClipStudio 与 AudioClipStudio 共用） */

/** 每个主刻度之间的细分短刻度段数 */
const RULER_MINOR_DIVISIONS = 4;

/** 时间码输入框样式：采用 MiSans 等宽数字（tabular-nums），比例协调且数位严格对齐 */
export const TIMECODE_INPUT_CLASS =
  "h-8.5 w-[124px] rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2.5 text-center font-sans text-[12.5px] font-medium tracking-[0.015em] tabular-nums text-[var(--foreground)] transition-colors focus:border-[var(--primary)] focus:outline-none";

export type TimelineDragKind = "start" | "end" | "range" | "playhead";

export interface RulerMajorTick {
  sec: number;
  label: string | null;
}

/** 数值钳制辅助 */
export function clampNumber(value: number, minVal: number, maxVal: number): number {
  return Math.min(maxVal, Math.max(minVal, value));
}

/** 拆分格式化精确时间码为主体 `HH:MM:SS` / `MM:SS` 与百分秒 `.cc` */
export function splitPreciseTimecode(
  seconds: number,
  forceHours = true,
): { main: string; centis: string; full: string } {
  const safe = Math.max(0, Number.isFinite(seconds) ? seconds : 0);
  const totalCentis = Math.round(safe * 100);
  const centisNum = totalCentis % 100;
  const totalWholeSeconds = Math.floor(totalCentis / 100);
  const secs = totalWholeSeconds % 60;
  const totalMinutes = Math.floor(totalWholeSeconds / 60);
  const mins = totalMinutes % 60;
  const hours = Math.floor(totalMinutes / 60);

  const pad2 = (num: number) => String(num).padStart(2, "0");
  const main =
    forceHours || hours > 0
      ? `${pad2(hours)}:${pad2(mins)}:${pad2(secs)}`
      : `${pad2(mins)}:${pad2(secs)}`;
  const centis = `.${pad2(centisNum)}`;
  return { main, centis, full: `${main}${centis}` };
}

/** 格式化完整精确时间码字符串 */
export function formatPreciseTimecode(seconds: number, forceHours = true): string {
  return splitPreciseTimecode(seconds, forceHours).full;
}

/** 格式化刻度尺标签：步长 < 1 秒时保留 0.1 秒精度（避免 0.5s 步长四舍五入出重复秒数），其余显示 `MM:SS` 或 `H:MM:SS` */
export function formatRulerTick(seconds: number, majorStep = 1): string {
  const pad2 = (num: number) => String(num).padStart(2, "0");
  if (majorStep < 1) {
    const totalTenths = Math.max(0, Math.round(seconds * 10));
    const tenths = totalTenths % 10;
    const wholeSecs = Math.floor(totalTenths / 10);
    const secs = wholeSecs % 60;
    const totalMinutes = Math.floor(wholeSecs / 60);
    const mins = totalMinutes % 60;
    const hours = Math.floor(totalMinutes / 60);
    if (hours > 0) {
      return `${hours}:${pad2(mins)}:${pad2(secs)}.${tenths}`;
    }
    return `${pad2(mins)}:${pad2(secs)}.${tenths}`;
  }
  const safe = Math.max(0, Math.round(seconds));
  const secs = safe % 60;
  const totalMinutes = Math.floor(safe / 60);
  const mins = totalMinutes % 60;
  const hours = Math.floor(totalMinutes / 60);
  if (hours > 0) {
    return `${hours}:${pad2(mins)}:${pad2(secs)}`;
  }
  return `${pad2(mins)}:${pad2(secs)}`;
}

/** 解析用户输入的时间文本（支持纯秒数 `12.5`、`MM:SS.cc`、`HH:MM:SS.cc`） */
export function parseTimecodeText(rawText: string): number | null {
  const trimmed = rawText.trim();
  if (!trimmed) {
    return null;
  }
  if (/^\d+(?:\.\d+)?$/.test(trimmed)) {
    const parsed = Number.parseFloat(trimmed);
    return Number.isFinite(parsed) && parsed >= 0 ? parsed : null;
  }
  const parts = trimmed.split(":");
  if (parts.length < 2 || parts.length > 3) {
    return null;
  }
  const numericParts = parts.map((segment) => Number.parseFloat(segment.trim()));
  if (numericParts.some((num) => !Number.isFinite(num) || num < 0)) {
    return null;
  }
  if (numericParts.length === 2) {
    return numericParts[0] * 60 + numericParts[1];
  }
  return numericParts[0] * 3600 + numericParts[1] * 60 + numericParts[2];
}

/** 根据任意可见时间视窗 `[viewStartSec, viewEndSec]` 生成零重复、零重叠的主/副刻度列表 */
export function buildViewportRulerScale(
  viewStartSec: number,
  viewEndSec: number,
): {
  majorTicks: RulerMajorTick[];
  minorTicks: number[];
} {
  const safeStart = Math.max(0, Number.isFinite(viewStartSec) ? viewStartSec : 0);
  const safeEnd = Math.max(safeStart, Number.isFinite(viewEndSec) ? viewEndSec : safeStart);
  const spanSeconds = safeEnd - safeStart;

  if (spanSeconds <= 0) {
    return {
      majorTicks: [{ sec: safeStart, label: formatRulerTick(safeStart, 1) }],
      minorTicks: [],
    };
  }

  const candidateSteps = [
    0.1, 0.2, 0.5, 1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1200, 1800, 2700, 3600, 7200,
  ];
  const majorStep =
    defaultTo(candidateSteps.find((step) => spanSeconds / step <= 7), Math.ceil(spanSeconds / 6));

  const rawMajorSecs: { sec: number; wantLabel: boolean }[] = [
    { sec: Number(safeStart.toFixed(4)), wantLabel: true },
  ];

  const firstGridIdx = Math.floor(safeStart / majorStep) + 1;
  for (let stepIdx = firstGridIdx; ; stepIdx += 1) {
    const current = Number((stepIdx * majorStep).toFixed(4));
    if (current >= safeEnd - 1e-4) {
      break;
    }
    rawMajorSecs.push({
      sec: current,
      wantLabel: current - safeStart >= majorStep * 0.35,
    });
  }

  const lastGridSec = defaultTo(rawMajorSecs[rawMajorSecs.length - 1]?.sec, safeStart);
  if (safeEnd - lastGridSec > 1e-3) {
    const farEnoughForEndLabel = safeEnd - lastGridSec >= majorStep * 0.65;
    rawMajorSecs.push({
      sec: Number(safeEnd.toFixed(4)),
      wantLabel: farEnoughForEndLabel,
    });
  }

  // 双重防重与间距保护：绝不出现任何重复数字，且相邻文字标签至少间隔轨道宽度的 10%
  const seenLabels = new Set<string>();
  let lastLabeledPct = -100;
  const majorTicks: RulerMajorTick[] = rawMajorSecs.map((item) => {
    if (!item.wantLabel) {
      return { sec: item.sec, label: null };
    }
    const pct = ((item.sec - safeStart) / spanSeconds) * 100;
    const formatted = formatRulerTick(item.sec, majorStep);
    if (seenLabels.has(formatted) || pct - lastLabeledPct < 10) {
      return { sec: item.sec, label: null };
    }
    seenLabels.add(formatted);
    lastLabeledPct = pct;
    return { sec: item.sec, label: formatted };
  });

  const minorStep = majorStep / RULER_MINOR_DIVISIONS;
  const minorTicks: number[] = [];
  if (minorStep > 0) {
    const firstMinorIdx = Math.floor(safeStart / minorStep) + 1;
    for (let stepIdx = firstMinorIdx; ; stepIdx += 1) {
      const current = Number((stepIdx * minorStep).toFixed(4));
      if (current >= safeEnd - minorStep * 0.15) {
        break;
      }
      const nearMajor = majorTicks.some((maj) => Math.abs(maj.sec - current) < minorStep * 0.25);
      if (!nearMajor) {
        minorTicks.push(current);
      }
    }
  }
  return { majorTicks, minorTicks };
}

/** 根据总时长生成零重复、零重叠的主/副刻度列表 */
export function buildRulerScale(totalSeconds: number): {
  majorTicks: RulerMajorTick[];
  minorTicks: number[];
} {
  if (totalSeconds <= 0) {
    return { majorTicks: [{ sec: 0, label: "00:00" }], minorTicks: [] };
  }
  return buildViewportRulerScale(0, totalSeconds);
}
