import {
  Pause,
  Play,
  Repeat,
  RotateCcw,
  SkipBack,
  SkipForward,
  StepBack,
  StepForward,
  Volume2,
  VolumeX,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import {
  VideoPlayhead,
  type VideoPlayheadProps,
} from "@/components/media/VideoPlayhead";
import { grabVideoFrameDataUrl } from "@/lib/bridge";
import { cn } from "@/lib/cn";
import {
  TIMECODE_INPUT_CLASS,
  buildRulerScale,
  clampNumber,
  formatPreciseTimecode,
  parseTimecodeText,
  splitPreciseTimecode,
  type TimelineDragKind,
} from "@/lib/timelineSpec";
import { isNull } from "es-toolkit/predicate";

/** 时间轴胶片缩略图采样格数 */
const FILMSTRIP_SLOT_COUNT = 10;

/** 胶片缩略图单张宽度上限（px） */
const FILMSTRIP_THUMB_WIDTH = 180;

/** 选区最短允许时长（秒） */
const DEFAULT_MIN_SPAN_SECONDS = 0.1;

/** 缺省帧率（未探测到源视频帧率时用于逐帧微调） */
const DEFAULT_VIDEO_FPS = 30;

/** 判断起止秒数相较整段视频是否已被裁剪收缩 */
export function isSpanTrimmed(startSec: number, endSec: number, totalDuration: number): boolean {
  if (totalDuration <= 0) {
    return false;
  }
  return startSec > 0.025 || endSec < totalDuration - 0.025;
}

/**
 * 将可选的 `fromText` / `toText` 字符串（空串代表片头 `0` / 片尾 `totalDuration`）
 * 解析为与总时长对齐的数值区间 `[startSec, endSec]`。
 */
export function resolveActiveTimeSpan(
  fromText: string,
  toText: string,
  totalDuration: number,
): { startSec: number; endSec: number; isTrimmed: boolean } {
  const fromTrim = fromText.trim();
  const toTrim = toText.trim();
  const maxDur = totalDuration > 0 ? totalDuration : 0;

  const parsedStart = fromTrim ? parseTimecodeText(fromTrim) : null;
  const parsedEnd = toTrim ? parseTimecodeText(toTrim) : null;

  const startSec =
    !isNull(parsedStart)
      ? maxDur > 0
        ? clampNumber(parsedStart, 0, maxDur)
        : Math.max(0, parsedStart)
      : 0;

  const rawEnd =
    !isNull(parsedEnd)
      ? maxDur > 0
        ? clampNumber(parsedEnd, 0, maxDur)
        : Math.max(startSec, parsedEnd)
      : maxDur;

  const endSec = Math.max(startSec, rawEnd);
  const isTrimmed =
    maxDur > 0 ? isSpanTrimmed(startSec, endSec, maxDur) : Boolean(fromTrim || toTrim);

  return { startSec, endSec, isTrimmed };
}

/** 将数值区间 `[nextStart, nextEnd]` 序列化回可选参数文本（铺满全片时自动置空） */
export function serializeActiveTimeSpan(
  nextStart: number,
  nextEnd: number,
  totalDuration: number,
): { fromText: string; toText: string } {
  if (totalDuration > 0 && !isSpanTrimmed(nextStart, nextEnd, totalDuration)) {
    return { fromText: "", toText: "" };
  }
  const fromText = nextStart <= 0.025 ? "" : Number(nextStart.toFixed(3)).toString();
  const toText =
    totalDuration > 0 && nextEnd >= totalDuration - 0.025
      ? ""
      : Number(nextEnd.toFixed(3)).toString();
  return { fromText, toText };
}

/** 后台渐进抽取时间轴 10 格真实视频帧缩略图（纯内存管道，零临时文件，单路串行不抢占 CPU） */
export function useVideoFilmstrip(sourcePath: string, totalDuration: number): (string | null)[] {
  const [filmstripUrls, setFilmstripUrls] = useState<(string | null)[]>(() =>
    Array.from({ length: FILMSTRIP_SLOT_COUNT }, () => null),
  );

  useEffect(() => {
    setFilmstripUrls(Array.from({ length: FILMSTRIP_SLOT_COUNT }, () => null));
    if (!sourcePath || totalDuration <= 0) {
      return;
    }
    let cancelled = false;
    void (async () => {
      for (let idx = 0; idx < FILMSTRIP_SLOT_COUNT; idx += 1) {
        if (cancelled) {
          return;
        }
        const sampleSec = ((idx + 0.5) / FILMSTRIP_SLOT_COUNT) * totalDuration;
        try {
          const dataUrl = await grabVideoFrameDataUrl(
            sourcePath,
            sampleSec,
            FILMSTRIP_THUMB_WIDTH,
          );
          if (cancelled) {
            return;
          }
          if (dataUrl) {
            setFilmstripUrls((prev) => {
              const next = [...prev];
              next[idx] = dataUrl;
              return next;
            });
          }
        } catch {
          // 单帧抽图失败时保留深色胶片占位底纹
        }
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [sourcePath, totalDuration]);

  return filmstripUrls;
}

export { VideoPlayhead, type VideoPlayheadProps };

export interface VideoTimelineRangeBarProps {
  sourcePath: string;
  totalDuration: number;
  fps?: number;
  playheadSec: number;
  onSeek: (targetSec: number) => void;
  playing: boolean;
  onTogglePlay: () => void;
  onPause?: () => void;
  muted?: boolean;
  onToggleMute?: () => void;
  showMuteButton?: boolean;
  /** 是否显示选区循环按钮（例如视频剪辑 / GIF 截取预览） */
  loopSegment?: boolean;
  onToggleLoop?: () => void;
  /** 是否启用 `[` / `]` 双端区间拖动把手（单帧截图/插静帧/裁切模式下设为 `false` 仅保留播放指针） */
  rangeEnabled?: boolean;
  startSec?: number;
  endSec?: number;
  onChangeRange?: (nextStart: number, nextEnd: number) => void;
  /** 区间时长胶囊前缀（如 `"生效"`、`"已选"`），未裁剪全片时自动显示 `fullSpanLabel` */
  rangeBadgePrefix?: string;
  /** 未裁剪铺满全片时的胶囊文案（若留空则仍显示 `${rangeBadgePrefix} xx:xx`） */
  fullSpanLabel?: string;
  /** 无障碍实时状态播报回调 */
  onAnnouncement?: (message: string) => void;
  /** 走带栏右侧附加动作插槽（如去水印「对比原图」「添加区域」按钮、裁切尺寸读数） */
  extraRightSlot?: ReactNode;
}

/**
 * 剪映风格可视化胶片时间轴与双端生效时段控制器：
 * - 走带栏提供播放/暂停、跳至起止点、单帧步进、`[ 设起点` / `设终点 ]` 快捷打点；
 * - 零重复主/副刻度尺 + 10 格真实胶片缩略图 + 左右 `[` `]` 可拖动区间把手 + 五边形播放指针。
 */
export function VideoTimelineRangeBar({
  sourcePath,
  totalDuration,
  fps,
  playheadSec,
  onSeek,
  playing,
  onTogglePlay,
  onPause,
  muted = false,
  onToggleMute,
  showMuteButton = true,
  loopSegment,
  onToggleLoop,
  rangeEnabled = true,
  startSec = 0,
  endSec = 0,
  onChangeRange,
  rangeBadgePrefix = "生效",
  fullSpanLabel = "全程生效",
  onAnnouncement,
  extraRightSlot,
}: VideoTimelineRangeBarProps) {
  const trackRef = useRef<HTMLDivElement | null>(null);
  const rangeSlideOriginRef = useRef<{
    startClientX: number;
    originStart: number;
    originEnd: number;
  } | null>(null);
  const [activeDrag, setActiveDrag] = useState<TimelineDragKind | null>(null);
  const filmstripUrls = useVideoFilmstrip(sourcePath, totalDuration);

  const effectiveFps = fps && fps > 1 && fps <= 240 ? fps : DEFAULT_VIDEO_FPS;
  const frameStepSec = 1 / effectiveFps;
  const minSpan =
    totalDuration > 0
      ? Math.min(DEFAULT_MIN_SPAN_SECONDS, totalDuration * 0.5)
      : DEFAULT_MIN_SPAN_SECONDS;

  const safeEnd = totalDuration > 0 && endSec <= 0 && startSec <= 0 ? totalDuration : endSec;

  const pauseIfNeeded = useCallback(() => {
    if (onPause) {
      onPause();
    } else if (playing) {
      onTogglePlay();
    }
  }, [onPause, onTogglePlay, playing]);

  const updateStartBound = useCallback(
    (candidateSec: number, shouldSeek = true) => {
      if (totalDuration <= 0 || !onChangeRange) {
        return;
      }
      const upper = Math.max(0, safeEnd - minSpan);
      const nextStart = Number(clampNumber(candidateSec, 0, upper).toFixed(3));
      onChangeRange(nextStart, safeEnd);
      if (shouldSeek) {
        pauseIfNeeded();
        onSeek(nextStart);
      }
    },
    [minSpan, onChangeRange, onSeek, pauseIfNeeded, safeEnd, totalDuration],
  );

  const updateEndBound = useCallback(
    (candidateSec: number, shouldSeek = true) => {
      if (totalDuration <= 0 || !onChangeRange) {
        return;
      }
      const lower = Math.min(totalDuration, startSec + minSpan);
      const nextEnd = Number(clampNumber(candidateSec, lower, totalDuration).toFixed(3));
      onChangeRange(startSec, nextEnd);
      if (shouldSeek) {
        pauseIfNeeded();
        onSeek(nextEnd);
      }
    },
    [minSpan, onChangeRange, onSeek, pauseIfNeeded, startSec, totalDuration],
  );

  const markInAtPlayhead = useCallback(() => {
    if (totalDuration <= 0 || !onChangeRange) {
      return;
    }
    const prevSpan = Math.max(minSpan, safeEnd - startSec);
    if (playheadSec >= safeEnd - minSpan) {
      const shiftedEnd = Math.min(totalDuration, playheadSec + Math.max(1, prevSpan));
      const clampedIn = Math.max(0, Math.min(playheadSec, shiftedEnd - minSpan));
      onChangeRange(Number(clampedIn.toFixed(3)), Number(shiftedEnd.toFixed(3)));
    } else {
      const nextStart = Number(clampNumber(playheadSec, 0, safeEnd - minSpan).toFixed(3));
      onChangeRange(nextStart, safeEnd);
    }
    onAnnouncement?.(`起点已设为 ${formatPreciseTimecode(playheadSec, false)}`);
  }, [minSpan, onAnnouncement, onChangeRange, playheadSec, safeEnd, startSec, totalDuration]);

  const markOutAtPlayhead = useCallback(() => {
    if (totalDuration <= 0 || !onChangeRange) {
      return;
    }
    const prevSpan = Math.max(minSpan, safeEnd - startSec);
    if (playheadSec <= startSec + minSpan) {
      const shiftedStart = Math.max(0, playheadSec - Math.max(1, prevSpan));
      const clampedOut = Math.min(totalDuration, Math.max(playheadSec, shiftedStart + minSpan));
      onChangeRange(Number(shiftedStart.toFixed(3)), Number(clampedOut.toFixed(3)));
    } else {
      const nextEnd = Number(
        clampNumber(playheadSec, startSec + minSpan, totalDuration).toFixed(3),
      );
      onChangeRange(startSec, nextEnd);
    }
    onAnnouncement?.(`终点已设为 ${formatPreciseTimecode(playheadSec, false)}`);
  }, [minSpan, onAnnouncement, onChangeRange, playheadSec, safeEnd, startSec, totalDuration]);

  const clientXToSeconds = useCallback(
    (clientX: number): number => {
      const trackEl = trackRef.current;
      if (!trackEl || totalDuration <= 0) {
        return 0;
      }
      const rect = trackEl.getBoundingClientRect();
      if (rect.width <= 0) {
        return 0;
      }
      const ratio = clampNumber((clientX - rect.left) / rect.width, 0, 1);
      return ratio * totalDuration;
    },
    [totalDuration],
  );

  const beginPointerDrag =
    (kind: TimelineDragKind) => (event: React.PointerEvent<HTMLElement>) => {
      if (event.button !== 0 || totalDuration <= 0) {
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      event.currentTarget.setPointerCapture(event.pointerId);
      pauseIfNeeded();
      setActiveDrag(kind);
      if (kind === "range" && rangeEnabled && onChangeRange) {
        rangeSlideOriginRef.current = {
          startClientX: event.clientX,
          originStart: startSec,
          originEnd: safeEnd,
        };
        return;
      }
      const pointerSec = clientXToSeconds(event.clientX);
      if (kind === "start" && rangeEnabled) {
        updateStartBound(pointerSec, true);
      } else if (kind === "end" && rangeEnabled) {
        updateEndBound(pointerSec, true);
      } else {
        onSeek(pointerSec);
      }
    };

  const movePointerDrag =
    (kind: TimelineDragKind) => (event: React.PointerEvent<HTMLElement>) => {
      if (!event.currentTarget.hasPointerCapture(event.pointerId) || totalDuration <= 0) {
        return;
      }
      if (kind === "range" && rangeEnabled && onChangeRange) {
        const origin = rangeSlideOriginRef.current;
        const trackEl = trackRef.current;
        if (!origin || !trackEl) {
          return;
        }
        const rect = trackEl.getBoundingClientRect();
        if (rect.width <= 0) {
          return;
        }
        const span = Math.max(minSpan, origin.originEnd - origin.originStart);
        const deltaSec = ((event.clientX - origin.startClientX) / rect.width) * totalDuration;
        const nextStart = Number(
          clampNumber(origin.originStart + deltaSec, 0, Math.max(0, totalDuration - span)).toFixed(
            3,
          ),
        );
        const nextEnd = Number(Math.min(totalDuration, nextStart + span).toFixed(3));
        onChangeRange(nextStart, nextEnd);
        onSeek(nextStart);
        return;
      }
      const pointerSec = clientXToSeconds(event.clientX);
      if (kind === "start" && rangeEnabled) {
        updateStartBound(pointerSec, true);
      } else if (kind === "end" && rangeEnabled) {
        updateEndBound(pointerSec, true);
      } else {
        onSeek(pointerSec);
      }
    };

  const endPointerDrag = (kind: TimelineDragKind) => () => {
    rangeSlideOriginRef.current = null;
    setActiveDrag((prev) => (prev === kind ? null : prev));
    if (kind === "start") {
      onAnnouncement?.(`起始时间已调整至 ${formatPreciseTimecode(startSec, false)}`);
    } else if (kind === "end") {
      onAnnouncement?.(`结束时间已调整至 ${formatPreciseTimecode(safeEnd, false)}`);
    } else if (kind === "range") {
      onAnnouncement?.(
        `区间已平移至 ${formatPreciseTimecode(startSec, false)} – ${formatPreciseTimecode(safeEnd, false)}`,
      );
    }
  };

  const handleBracketKeyDown =
    (bound: "start" | "end") => (event: React.KeyboardEvent<HTMLButtonElement>) => {
      if (totalDuration <= 0 || !rangeEnabled) {
        return;
      }
      const step = event.shiftKey ? 1 : frameStepSec;
      const current = bound === "start" ? startSec : safeEnd;
      let target: number | null = null;
      if (event.key === "ArrowLeft") {
        target = current - step;
      } else if (event.key === "ArrowRight") {
        target = current + step;
      } else if (event.key === "Home") {
        target = 0;
      } else if (event.key === "End") {
        target = totalDuration;
      }
      if (!isNull(target)) {
        event.preventDefault();
        if (bound === "start") {
          updateStartBound(target, true);
        } else {
          updateEndBound(target, true);
        }
      }
    };

  const rulerScale = useMemo(() => buildRulerScale(totalDuration), [totalDuration]);

  const startPercent =
    totalDuration > 0 && rangeEnabled ? clampNumber((startSec / totalDuration) * 100, 0, 100) : 0;
  const endPercent =
    totalDuration > 0 && rangeEnabled ? clampNumber((safeEnd / totalDuration) * 100, 0, 100) : 100;
  const playheadPercent =
    totalDuration > 0 ? clampNumber((playheadSec / totalDuration) * 100, 0, 100) : 0;

  const trimmed = rangeEnabled && isSpanTrimmed(startSec, safeEnd, totalDuration);
  const selectedSpanSec = Math.max(0, safeEnd - startSec);

  const showHours = totalDuration >= 3600;
  const playheadDisplay = splitPreciseTimecode(playheadSec, showHours);
  const totalDisplay = splitPreciseTimecode(totalDuration, showHours);
  const selectedDisplay = splitPreciseTimecode(selectedSpanSec, selectedSpanSec >= 3600);

  return (
    <>
      {/* 走带控制、逐帧微调与快捷打点栏 */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-t border-[var(--border)] bg-[var(--surface)] px-3.5 py-2">
        <div className="flex flex-wrap items-center gap-1">
          <button
            type="button"
            onClick={onTogglePlay}
            disabled={totalDuration <= 0}
            aria-label={playing ? "暂停预览" : "播放预览"}
            title={playing ? "暂停" : "播放"}
            className="inline-flex h-7 w-8 cursor-pointer items-center justify-center rounded-md bg-[var(--primary)] text-white transition-opacity hover:opacity-92 disabled:opacity-45"
          >
            {playing ? (
              <Pause className="h-3.5 w-3.5 fill-current" />
            ) : (
              <Play className="ml-0.5 h-3.5 w-3.5 fill-current" />
            )}
          </button>

          <button
            type="button"
            disabled={totalDuration <= 0}
            onClick={() => {
              pauseIfNeeded();
              onSeek(rangeEnabled ? startSec : 0);
            }}
            title={rangeEnabled ? "跳至区间起点" : "跳至片头"}
            aria-label={rangeEnabled ? "跳至区间起点" : "跳至片头"}
            className="inline-flex h-7 w-7 cursor-pointer items-center justify-center rounded-md text-[var(--muted-foreground)] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)] disabled:opacity-40"
          >
            <SkipBack className="h-3.5 w-3.5" />
          </button>

          <button
            type="button"
            disabled={totalDuration <= 0}
            onClick={() => {
              pauseIfNeeded();
              onSeek(playheadSec - frameStepSec);
            }}
            title="退后 1 帧"
            aria-label="退后 1 帧"
            className="inline-flex h-7 w-7 cursor-pointer items-center justify-center rounded-md text-[var(--muted-foreground)] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)] disabled:opacity-40"
          >
            <StepBack className="h-3.5 w-3.5" />
          </button>

          <button
            type="button"
            disabled={totalDuration <= 0}
            onClick={() => {
              pauseIfNeeded();
              onSeek(playheadSec + frameStepSec);
            }}
            title="前进 1 帧"
            aria-label="前进 1 帧"
            className="inline-flex h-7 w-7 cursor-pointer items-center justify-center rounded-md text-[var(--muted-foreground)] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)] disabled:opacity-40"
          >
            <StepForward className="h-3.5 w-3.5" />
          </button>

          <button
            type="button"
            disabled={totalDuration <= 0}
            onClick={() => {
              pauseIfNeeded();
              onSeek(rangeEnabled ? safeEnd : totalDuration);
            }}
            title={rangeEnabled ? "跳至区间终点" : "跳至片尾"}
            aria-label={rangeEnabled ? "跳至区间终点" : "跳至片尾"}
            className="inline-flex h-7 w-7 cursor-pointer items-center justify-center rounded-md text-[var(--muted-foreground)] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)] disabled:opacity-40"
          >
            <SkipForward className="h-3.5 w-3.5" />
          </button>

          {rangeEnabled && onChangeRange && (
            <>
              <span className="mx-1 h-4 w-px bg-[var(--border)]" />

              <button
                type="button"
                disabled={totalDuration <= 0}
                onClick={markInAtPlayhead}
                title="将当前播放位置设为区间起点"
                className="inline-flex h-7 cursor-pointer items-center gap-1 rounded-md border border-[var(--border)] bg-[var(--surface)] px-2 text-[11.5px] font-medium text-[var(--foreground)] transition-colors hover:border-[var(--primary)] hover:text-[var(--primary)] disabled:opacity-40"
              >
                <span className="font-semibold text-[var(--primary)]">[</span>
                设起点
              </button>

              <button
                type="button"
                disabled={totalDuration <= 0}
                onClick={markOutAtPlayhead}
                title="将当前播放位置设为区间终点"
                className="inline-flex h-7 cursor-pointer items-center gap-1 rounded-md border border-[var(--border)] bg-[var(--surface)] px-2 text-[11.5px] font-medium text-[var(--foreground)] transition-colors hover:border-[var(--primary)] hover:text-[var(--primary)] disabled:opacity-40"
              >
                设终点
                <span className="font-semibold text-[var(--primary)]">]</span>
              </button>
            </>
          )}
        </div>

        <div className="flex flex-wrap items-center gap-2">
          <div className="flex items-baseline font-sans text-[12.5px] tracking-[0.01em] tabular-nums">
            <span className="font-semibold text-[var(--foreground)]">{playheadDisplay.main}</span>
            <span className="text-[11px] font-medium text-[var(--muted-foreground)]">
              {playheadDisplay.centis}
            </span>
            <span className="mx-1.5 text-[11.5px] text-[var(--muted-foreground)]/65">/</span>
            <span className="text-[12px] font-medium text-[var(--muted-foreground)]">
              {totalDisplay.main}
            </span>
          </div>

          {rangeEnabled && (
            <div className="inline-flex h-6 items-center gap-1 rounded-md border border-[color-mix(in_srgb,var(--primary)_26%,var(--border))] bg-[color-mix(in_srgb,var(--primary)_9%,var(--surface))] px-2 font-sans text-[11.5px] font-medium tabular-nums text-[var(--primary)]">
              {!trimmed && fullSpanLabel ? (
                <span>{fullSpanLabel}</span>
              ) : (
                <>
                  <span>{rangeBadgePrefix}</span>
                  <span>
                    {selectedDisplay.main}
                    {selectedDisplay.centis}
                  </span>
                </>
              )}
            </div>
          )}

          {onToggleLoop && (
            <button
              type="button"
              onClick={onToggleLoop}
              aria-pressed={Boolean(loopSegment)}
              title={loopSegment ? "已开启选区循环预览" : "播放到终点自动停止"}
              className={cn(
                "inline-flex h-7 w-7 cursor-pointer items-center justify-center rounded-md border transition-colors",
                loopSegment
                  ? "border-[var(--primary)]/45 bg-[color-mix(in_srgb,var(--primary)_11%,var(--surface))] text-[var(--primary)]"
                  : "border-transparent text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]",
              )}
            >
              <Repeat className="h-3.5 w-3.5" />
            </button>
          )}

          {showMuteButton && onToggleMute && (
            <button
              type="button"
              onClick={onToggleMute}
              aria-pressed={muted}
              title={muted ? "取消静音" : "静音预览"}
              className="inline-flex h-7 w-7 cursor-pointer items-center justify-center rounded-md text-[var(--muted-foreground)] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]"
            >
              {muted ? <VolumeX className="h-3.5 w-3.5" /> : <Volume2 className="h-3.5 w-3.5" />}
            </button>
          )}

          {extraRightSlot}
        </div>
      </div>

      {/* 精密刻度尺 + 胶片时间轴 + 双端区间把手 */}
      <div className="border-t border-[var(--border)] bg-[color-mix(in_srgb,var(--surface-hover)_48%,var(--surface))] px-4 pt-2.5 pb-4">
        <div className="px-3">
          {/* 顶部主/副分级时间刻度尺 */}
          <div
            onPointerDown={beginPointerDrag("playhead")}
            onPointerMove={movePointerDrag("playhead")}
            onPointerUp={endPointerDrag("playhead")}
            onLostPointerCapture={endPointerDrag("playhead")}
            className="relative mb-1.5 h-6 cursor-pointer select-none touch-none"
          >
            {rulerScale.minorTicks.map((minorSec, idx) => {
              const pct = totalDuration > 0 ? (minorSec / totalDuration) * 100 : 0;
              return (
                <span
                  key={`m-${idx}`}
                  style={{ left: `${pct}%` }}
                  className="pointer-events-none absolute bottom-0 h-1.5 w-px -translate-x-1/2 bg-[var(--border-strong)]/60"
                />
              );
            })}

            {rulerScale.majorTicks.map((tick, idx) => {
              const pct = totalDuration > 0 ? (tick.sec / totalDuration) * 100 : 0;
              const isFirst = idx === 0;
              const isAtRightEdge = pct > 94;
              return (
                <div
                  key={`M-${idx}-${tick.sec}`}
                  style={{ left: `${pct}%` }}
                  className="pointer-events-none absolute inset-y-0"
                >
                  {tick.label && (
                    <span
                      className={cn(
                        "absolute top-0 block font-sans text-[11px] leading-none font-medium tracking-[0.015em] whitespace-nowrap tabular-nums text-[var(--muted-foreground)]",
                        isFirst
                          ? "left-0"
                          : isAtRightEdge
                            ? "right-0"
                            : "left-0 -translate-x-1/2",
                      )}
                    >
                      {tick.label}
                    </span>
                  )}
                  <span className="absolute bottom-0 left-0 h-2 w-px -translate-x-1/2 bg-[var(--border-strong)]" />
                </div>
              );
            })}
          </div>

          {/* 胶片轨道主体 */}
          <div
            ref={trackRef}
            onPointerDown={beginPointerDrag("playhead")}
            onPointerMove={movePointerDrag("playhead")}
            onPointerUp={endPointerDrag("playhead")}
            onLostPointerCapture={endPointerDrag("playhead")}
            className="relative h-13 w-full cursor-pointer select-none touch-none"
          >
            {/* 底层 10 格真实视频帧胶片条 */}
            <div className="grid h-full w-full grid-cols-10 overflow-hidden rounded-lg border border-[var(--border)] bg-[#0f172a]">
              {filmstripUrls.map((thumbUrl, idx) => (
                <div
                  key={idx}
                  className="relative h-full overflow-hidden border-r border-white/8 last:border-r-0"
                >
                  {thumbUrl ? (
                    <img
                      src={thumbUrl}
                      alt=""
                      draggable={false}
                      className="pointer-events-none h-full w-full object-cover"
                    />
                  ) : (
                    <div className="h-full w-full bg-gradient-to-b from-slate-800/80 to-slate-900/90" />
                  )}
                </div>
              ))}
            </div>

            {rangeEnabled && (
              <>
                {/* 左侧未生效区暗色遮罩 */}
                {startPercent > 0 && (
                  <div
                    style={{ width: `${startPercent}%` }}
                    className="pointer-events-none absolute inset-y-0 left-0 rounded-l-lg bg-black/62"
                  />
                )}

                {/* 右侧未生效区暗色遮罩 */}
                {endPercent < 100 && (
                  <div
                    style={{ left: `${endPercent}%`, width: `${100 - endPercent}%` }}
                    className="pointer-events-none absolute inset-y-0 rounded-r-lg bg-black/62"
                  />
                )}

                {/* 生效区间上下高亮导轨 */}
                <div
                  style={{
                    left: `${startPercent}%`,
                    width: `${Math.max(0, endPercent - startPercent)}%`,
                  }}
                  className="pointer-events-none absolute inset-y-0 border-y-[2.5px] border-[var(--primary)] shadow-[inset_0_0_0_1px_rgba(255,255,255,0.16)]"
                />

                {/* 裁剪收缩后顶部可拖拽跨段平移条（按住可整段左右滑动截取窗口） */}
                {trimmed && onChangeRange && (
                  <div
                    role="button"
                    tabIndex={0}
                    aria-label={`左右拖动平移已选区间，当前 ${formatPreciseTimecode(startSec, false)} 至 ${formatPreciseTimecode(safeEnd, false)}`}
                    title="按住左右拖动可整体平移所选区间"
                    onKeyDown={(event) => {
                      if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") {
                        return;
                      }
                      event.preventDefault();
                      const step = (event.shiftKey ? 1 : frameStepSec) * (event.key === "ArrowLeft" ? -1 : 1);
                      const span = Math.max(minSpan, safeEnd - startSec);
                      const nextStart = Number(
                        clampNumber(startSec + step, 0, Math.max(0, totalDuration - span)).toFixed(3),
                      );
                      const nextEnd = Number(Math.min(totalDuration, nextStart + span).toFixed(3));
                      pauseIfNeeded();
                      onChangeRange(nextStart, nextEnd);
                      onSeek(nextStart);
                    }}
                    onPointerDown={beginPointerDrag("range")}
                    onPointerMove={movePointerDrag("range")}
                    onPointerUp={endPointerDrag("range")}
                    onLostPointerCapture={endPointerDrag("range")}
                    style={{
                      left: `${startPercent}%`,
                      width: `${Math.max(2, endPercent - startPercent)}%`,
                    }}
                    className="group/pan absolute top-0 z-15 flex h-3.5 cursor-grab items-start justify-center select-none touch-none active:cursor-grabbing focus-visible:outline-none"
                  >
                    <span
                      className={cn(
                        "mt-[1px] flex h-2.5 min-w-[22px] max-w-full items-center justify-center rounded-b-[4px] bg-[var(--primary)] px-1.5 shadow-xs transition-opacity",
                        activeDrag === "range"
                          ? "opacity-100"
                          : "opacity-82 group-hover/pan:opacity-100",
                      )}
                    >
                      <span className="h-[2px] w-3 rounded-full bg-white/90" />
                    </span>
                    {activeDrag === "range" && (
                      <span className="pointer-events-none absolute -top-7.5 left-1/2 -translate-x-1/2 rounded-md bg-[var(--foreground)]/94 px-2 py-0.5 font-sans text-[11px] font-medium tracking-[0.01em] whitespace-nowrap tabular-nums text-[var(--surface)] shadow-md">
                        {formatPreciseTimecode(startSec, showHours)} –{" "}
                        {formatPreciseTimecode(safeEnd, showHours)}
                      </span>
                    )}
                  </div>
                )}

                {/* 左端入点双竖纹把手 `[` */}
                <button
                  type="button"
                  aria-label={`拖动调整起始时间，当前 ${formatPreciseTimecode(startSec, false)}`}
                  onKeyDown={handleBracketKeyDown("start")}
                  onPointerDown={beginPointerDrag("start")}
                  onPointerMove={movePointerDrag("start")}
                  onPointerUp={endPointerDrag("start")}
                  onLostPointerCapture={endPointerDrag("start")}
                  style={{ left: `${startPercent}%` }}
                  className={cn(
                    "group/handle absolute inset-y-0 z-20 flex w-3.5 -translate-x-full cursor-ew-resize items-center justify-center gap-[2px] rounded-l-[7px] bg-[var(--primary)] text-white shadow-md transition-[filter] select-none touch-none hover:brightness-108 focus-visible:ring-2 focus-visible:ring-white focus-visible:outline-none",
                    activeDrag === "start" && "brightness-112",
                  )}
                >
                  <span className="h-4 w-[1.5px] rounded-full bg-white/92" />
                  <span className="h-4 w-[1.5px] rounded-full bg-white/65" />
                  {activeDrag === "start" && (
                    <span className="pointer-events-none absolute -top-7.5 left-1/2 -translate-x-1/2 rounded-md bg-[var(--foreground)]/94 px-2 py-0.5 font-sans text-[11px] font-medium tracking-[0.01em] whitespace-nowrap tabular-nums text-[var(--surface)] shadow-md">
                      {formatPreciseTimecode(startSec, showHours)}
                    </span>
                  )}
                </button>

                {/* 右端出点双竖纹把手 `]` */}
                <button
                  type="button"
                  aria-label={`拖动调整结束时间，当前 ${formatPreciseTimecode(safeEnd, false)}`}
                  onKeyDown={handleBracketKeyDown("end")}
                  onPointerDown={beginPointerDrag("end")}
                  onPointerMove={movePointerDrag("end")}
                  onPointerUp={endPointerDrag("end")}
                  onLostPointerCapture={endPointerDrag("end")}
                  style={{ left: `${endPercent}%` }}
                  className={cn(
                    "group/handle absolute inset-y-0 z-20 flex w-3.5 cursor-ew-resize items-center justify-center gap-[2px] rounded-r-[7px] bg-[var(--primary)] text-white shadow-md transition-[filter] select-none touch-none hover:brightness-108 focus-visible:ring-2 focus-visible:ring-white focus-visible:outline-none",
                    activeDrag === "end" && "brightness-112",
                  )}
                >
                  <span className="h-4 w-[1.5px] rounded-full bg-white/65" />
                  <span className="h-4 w-[1.5px] rounded-full bg-white/92" />
                  {activeDrag === "end" && (
                    <span className="pointer-events-none absolute -top-7.5 left-1/2 -translate-x-1/2 rounded-md bg-[var(--foreground)]/94 px-2 py-0.5 font-sans text-[11px] font-medium tracking-[0.01em] whitespace-nowrap tabular-nums text-[var(--surface)] shadow-md">
                      {formatPreciseTimecode(safeEnd, showHours)}
                    </span>
                  )}
                </button>
              </>
            )}

            {/* 全站统一五边形顶帽播放头组件 */}
            <VideoPlayhead
              percent={playheadPercent}
              timecodeText={formatPreciseTimecode(playheadSec, showHours)}
              isDragging={activeDrag === "playhead"}
              disabled={totalDuration <= 0}
              onKeyboardStep={(direction, shiftKey) => {
                pauseIfNeeded();
                onSeek(playheadSec + direction * (shiftKey ? 1 : frameStepSec));
              }}
              onPointerDown={beginPointerDrag("playhead")}
              onPointerMove={movePointerDrag("playhead")}
              onPointerUp={endPointerDrag("playhead")}
              onLostPointerCapture={endPointerDrag("playhead")}
            />
          </div>
        </div>
      </div>
    </>
  );
}

export interface VideoTimeRangeInputsProps {
  startSec: number;
  endSec: number;
  totalDuration: number;
  onChangeRange: (nextStart: number, nextEnd: number) => void;
  onSeek?: (targetSec: number) => void;
  resetLabel?: string;
  /** 紧凑模式（用于多轨工具栏内联放置） */
  compact?: boolean;
}

/**
 * 与时间轴双端把手双向实时联动的精确起止时间码输入框组：
 * 支持直接输入纯秒数（如 `12.5`）或 `MM:SS.cc` / `HH:MM:SS.cc`，裁剪后显示一键复位按钮。
 */
export function VideoTimeRangeInputs({
  startSec,
  endSec,
  totalDuration,
  onChangeRange,
  onSeek,
  resetLabel = "恢复全程",
  compact = false,
}: VideoTimeRangeInputsProps) {
  const safeEnd = totalDuration > 0 && endSec <= 0 && startSec <= 0 ? totalDuration : endSec;
  const minSpan =
    totalDuration > 0
      ? Math.min(DEFAULT_MIN_SPAN_SECONDS, totalDuration * 0.5)
      : DEFAULT_MIN_SPAN_SECONDS;

  const [startDraft, setStartDraft] = useState(() => formatPreciseTimecode(startSec));
  const [endDraft, setEndDraft] = useState(() => formatPreciseTimecode(safeEnd));
  const [editingField, setEditingField] = useState<"start" | "end" | null>(null);

  useEffect(() => {
    if (editingField !== "start") {
      setStartDraft(formatPreciseTimecode(startSec));
    }
  }, [startSec, editingField]);

  useEffect(() => {
    if (editingField !== "end") {
      setEndDraft(formatPreciseTimecode(safeEnd));
    }
  }, [safeEnd, editingField]);

  const commitStart = () => {
    setEditingField(null);
    const parsed = parseTimecodeText(startDraft);
    if (isNull(parsed) || totalDuration <= 0) {
      setStartDraft(formatPreciseTimecode(startSec));
      return;
    }
    const upper = Math.max(0, safeEnd - minSpan);
    const nextStart = Number(clampNumber(parsed, 0, upper).toFixed(3));
    onChangeRange(nextStart, safeEnd);
    onSeek?.(nextStart);
  };

  const commitEnd = () => {
    setEditingField(null);
    const parsed = parseTimecodeText(endDraft);
    if (isNull(parsed) || totalDuration <= 0) {
      setEndDraft(formatPreciseTimecode(safeEnd));
      return;
    }
    const lower = Math.min(totalDuration, startSec + minSpan);
    const nextEnd = Number(clampNumber(parsed, lower, totalDuration).toFixed(3));
    onChangeRange(startSec, nextEnd);
    onSeek?.(nextEnd);
  };

  const trimmed = isSpanTrimmed(startSec, safeEnd, totalDuration);
  const inputClassName = compact
    ? "h-7.5 w-[108px] rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2 text-center font-sans text-[12.5px] font-medium tracking-[0.01em] tabular-nums text-[var(--foreground)] transition-colors focus:border-[var(--primary)] focus:outline-none"
    : TIMECODE_INPUT_CLASS;

  return (
    <div className={cn("flex flex-wrap items-center", compact ? "gap-1.5" : "gap-2")}>
      <input
        type="text"
        aria-label="起始时间"
        value={startDraft}
        onFocus={() => setEditingField("start")}
        onChange={(event) => setStartDraft(event.target.value)}
        onBlur={commitStart}
        onKeyDown={(event) => {
          if (event.key === "Enter") {
            event.currentTarget.blur();
          }
        }}
        className={inputClassName}
      />
      <span className={cn("text-[var(--muted-foreground)]", compact ? "text-[12px]" : "text-[12px]")}>
        至
      </span>
      <input
        type="text"
        aria-label="结束时间"
        value={endDraft}
        onFocus={() => setEditingField("end")}
        onChange={(event) => setEndDraft(event.target.value)}
        onBlur={commitEnd}
        onKeyDown={(event) => {
          if (event.key === "Enter") {
            event.currentTarget.blur();
          }
        }}
        className={inputClassName}
      />
      {trimmed && totalDuration > 0 && (
        <button
          type="button"
          onClick={() => {
            onChangeRange(0, totalDuration);
            onSeek?.(0);
          }}
          className={cn(
            "inline-flex cursor-pointer items-center gap-1 border border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] transition-colors hover:border-[var(--border-strong)] hover:text-[var(--foreground)]",
            compact
              ? "h-7.5 rounded-lg px-2.5 text-[12px]"
              : "h-8.5 rounded-lg px-2.5 text-[12px]",
          )}
        >
          <RotateCcw className="h-3.5 w-3.5" />
          {resetLabel}
        </button>
      )}
    </div>
  );
}

export interface VideoSingleTimeInputProps {
  timeSec: number;
  totalDuration: number;
  onChangeTime: (nextSec: number) => void;
  ariaLabel?: string;
}

/** 与时间轴播放指针双向同步的单时间点精确输入框（用于视频截图、插静帧） */
export function VideoSingleTimeInput({
  timeSec,
  totalDuration,
  onChangeTime,
  ariaLabel = "目标时刻",
}: VideoSingleTimeInputProps) {
  const [draft, setDraft] = useState(() => formatPreciseTimecode(timeSec));
  const [editing, setEditing] = useState(false);

  useEffect(() => {
    if (!editing) {
      setDraft(formatPreciseTimecode(timeSec));
    }
  }, [timeSec, editing]);

  const commit = () => {
    setEditing(false);
    const parsed = parseTimecodeText(draft);
    if (isNull(parsed)) {
      setDraft(formatPreciseTimecode(timeSec));
      return;
    }
    const clamped =
      totalDuration > 0 ? clampNumber(parsed, 0, totalDuration) : Math.max(0, parsed);
    onChangeTime(Number(clamped.toFixed(3)));
  };

  return (
    <input
      type="text"
      aria-label={ariaLabel}
      value={draft}
      onFocus={() => setEditing(true)}
      onChange={(event) => setDraft(event.target.value)}
      onBlur={commit}
      onKeyDown={(event) => {
        if (event.key === "Enter") {
          event.currentTarget.blur();
        }
      }}
      className={TIMECODE_INPUT_CLASS}
    />
  );
}
