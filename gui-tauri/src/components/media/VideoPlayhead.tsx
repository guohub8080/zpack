import { cn } from "@/lib/cn";
import { clampNumber } from "@/lib/timelineSpec";

export interface VideoPlayheadProps {
  /** 播放头在当前可见轨道区间内的水平百分比位置（0 ~ 100） */
  percent: number;
  /** 当前播放头对应的时间码文本（用于拖拽浮标与无障碍读屏） */
  timecodeText: string;
  /** 是否正处于指针拖拽状态（激活顶部时间码浮标与高亮态） */
  isDragging?: boolean;
  /** 是否禁用指针与键盘交互 */
  disabled?: boolean;
  /** 键盘左右方向键逐帧/逐秒微调回调（direction: -1 后退 / 1 前进；shiftKey 按秒大步进） */
  onKeyboardStep?: (direction: -1 | 1, shiftKey: boolean) => void;
  onPointerDown?: (event: React.PointerEvent<HTMLDivElement>) => void;
  onPointerMove?: (event: React.PointerEvent<HTMLDivElement>) => void;
  onPointerUp?: (event: React.PointerEvent<HTMLDivElement>) => void;
  onPointerCancel?: (event: React.PointerEvent<HTMLDivElement>) => void;
  onLostPointerCapture?: (event: React.PointerEvent<HTMLDivElement>) => void;
  /** 纵向锚定类名（默认 `-top-2 -bottom-1` 贴合单轨胶片，多轨贯穿可传 `top-0 bottom-0`） */
  positionClassName?: string;
  /** 轨道底色对比度模式：`dark-track` 适配深色胶片（纯白指针）；`surface` 适配随主题明暗变化的声波槽 */
  tone?: "dark-track" | "surface";
}

/**
 * 全站唯一共享的视频/媒体时间轴播放头组件：
 * - 统一五边形高对比白瓷顶帽 + 带深色描边光晕的 1.5px 指针竖线，在深色胶片、浅色多轨面板与蓝色区间把手上均清晰锐利；
 * - 16px 宽热区支持 Pointer Capture 顺滑拖拽、键盘左右方向键逐帧微调与拖拽实时时间码气泡。
 */
export function VideoPlayhead({
  percent,
  timecodeText,
  isDragging = false,
  disabled = false,
  onKeyboardStep,
  onPointerDown,
  onPointerMove,
  onPointerUp,
  onPointerCancel,
  onLostPointerCapture,
  positionClassName = "-top-2 -bottom-1",
  tone = "dark-track",
}: VideoPlayheadProps) {
  const clampedPercent = clampNumber(
    Number.isFinite(percent) ? percent : 0,
    0,
    100,
  );

  const handleKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    if (disabled || !onKeyboardStep) {
      return;
    }
    if (event.key === "ArrowLeft") {
      event.preventDefault();
      event.stopPropagation();
      onKeyboardStep(-1, event.shiftKey);
    } else if (event.key === "ArrowRight") {
      event.preventDefault();
      event.stopPropagation();
      onKeyboardStep(1, event.shiftKey);
    }
  };

  return (
    <div
      role="slider"
      tabIndex={disabled ? -1 : 0}
      aria-label="播放头位置，可用左右方向键逐帧微调"
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={Math.round(clampedPercent * 10) / 10}
      aria-valuetext={timecodeText}
      onKeyDown={handleKeyDown}
      onPointerDown={disabled ? undefined : onPointerDown}
      onPointerMove={disabled ? undefined : onPointerMove}
      onPointerUp={disabled ? undefined : onPointerUp}
      onPointerCancel={disabled ? undefined : onPointerCancel}
      onLostPointerCapture={disabled ? undefined : onLostPointerCapture}
      style={{
        left: `${clampedPercent}%`,
        WebkitUserSelect: "none",
        userSelect: "none",
      }}
      className={cn(
        "group/playhead absolute z-30 flex w-4 -translate-x-1/2 flex-col items-center select-none touch-none focus-visible:outline-none",
        disabled ? "pointer-events-none opacity-55" : "cursor-ew-resize",
        positionClassName,
      )}
    >
      <svg
        viewBox="0 0 12 13"
        aria-hidden="true"
        className={cn(
          "h-[13px] w-[12px] shrink-0 drop-shadow-[0_1px_1.5px_rgba(15,23,42,0.16)] transition-transform duration-100",
          isDragging && "scale-108",
          "group-focus-visible/playhead:rounded-[2px] group-focus-visible/playhead:ring-2 group-focus-visible/playhead:ring-[var(--primary)]",
        )}
      >
        <path
          d="M1.5 1C1.5 0.45 1.95 0 2.5 0H9.5C10.05 0 10.5 0.45 10.5 1V7.2L6 12.2L1.5 7.2V1Z"
          className={
            tone === "surface"
              ? "fill-[#1e293b] stroke-white/70 dark:fill-white dark:stroke-slate-900/35"
              : "fill-white stroke-slate-900/22"
          }
          strokeWidth="0.8"
        />
      </svg>

      <span
        className={cn(
          "-mt-[1px] w-[1.5px] flex-1",
          tone === "surface"
            ? "bg-[#1e293b] shadow-[0_0_0_0.5px_rgba(255,255,255,0.65)] dark:bg-white dark:shadow-[0_0_0_0.5px_rgba(15,23,42,0.22)]"
            : "bg-white shadow-[0_0_0_0.5px_rgba(15,23,42,0.18)]",
        )}
      />

      {isDragging && (
        <span className="pointer-events-none absolute -top-7 left-1/2 z-40 -translate-x-1/2 rounded-md bg-[var(--foreground)]/94 px-2 py-0.5 font-sans text-[11px] font-medium tracking-[0.01em] whitespace-nowrap tabular-nums text-[var(--surface)] shadow-md">
          {timecodeText}
        </span>
      )}
    </div>
  );
}
