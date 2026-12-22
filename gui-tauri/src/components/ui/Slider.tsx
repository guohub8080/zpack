import { cn } from "@/lib/cn";

interface SliderProps {
  value: number;
  min: number;
  max: number;
  step?: number;
  onChange: (value: number) => void;
  /** `md` 用于表单（压缩级别 / 刻录速度），`sm` 用于紧凑工具条（PDF 缩略图缩放） */
  size?: "sm" | "md";
  disabled?: boolean;
  ariaLabel?: string;
  className?: string;
}

/**
 * 全圆角胶囊式滑杆（`rounded-full` 轨道 + 主色填充进度 + 精致圆钮）：
 * 底层叠加透明原生 `<input type="range">`，完整保留拖拽、点轨直达与键盘方向键支持。
 */
export function Slider({
  value,
  min,
  max,
  step = 1,
  onChange,
  size = "md",
  disabled = false,
  ariaLabel,
  className,
}: SliderProps) {
  const span = Math.max(1e-6, max - min);
  const clamped = Math.max(min, Math.min(max, value));
  const pct = ((clamped - min) / span) * 100;

  const thumbPx = size === "sm" ? 12 : 16;
  const halfThumb = thumbPx / 2;
  const thumbCenterExpr = `calc(${pct}% + ${(halfThumb - (pct / 100) * thumbPx).toFixed(2)}px)`;

  return (
    <div
      className={cn(
        "group relative flex select-none items-center",
        size === "sm" ? "h-5" : "h-6",
        disabled && "opacity-45",
        className,
      )}
    >
      {/* 全圆角底轨 */}
      <div
        aria-hidden="true"
        className={cn(
          "relative w-full overflow-hidden rounded-full bg-[color-mix(in_srgb,var(--foreground)_13%,var(--surface-hover))] shadow-[inset_0_1px_1.5px_rgba(15,23,42,0.08)] dark:bg-[color-mix(in_srgb,var(--foreground)_15%,var(--surface))]",
          size === "sm" ? "h-[4.5px]" : "h-[6px]",
        )}
      >
        {/* 主色已选进度（全圆角胶囊） */}
        <div
          style={{ width: thumbCenterExpr }}
          className="h-full rounded-full bg-[var(--primary)] transition-[background-color] duration-120 group-hover:bg-[var(--primary-hover)]"
        />
      </div>

      {/* 精致圆钮：居中对齐原生输入滑块位置 */}
      <div
        aria-hidden="true"
        style={{
          left: thumbCenterExpr,
          width: `${thumbPx}px`,
          height: `${thumbPx}px`,
        }}
        className={cn(
          "pointer-events-none absolute top-1/2 -translate-x-1/2 -translate-y-1/2 rounded-full border-[2px] border-[var(--primary)] bg-white shadow-[0_1px_4px_rgba(15,23,42,0.24)] transition-[transform,box-shadow,border-color] duration-120",
          "group-hover:scale-110 group-hover:border-[var(--primary-hover)] group-hover:shadow-[0_0_0_4px_color-mix(in_srgb,var(--primary)_18%,transparent),0_1px_4px_rgba(15,23,42,0.26)]",
          "group-active:scale-105 group-active:shadow-[0_0_0_5px_color-mix(in_srgb,var(--primary)_24%,transparent)]",
          "group-has-[:focus-visible]:shadow-[0_0_0_4px_color-mix(in_srgb,var(--primary)_26%,transparent)]",
        )}
      />

      {/* 透明原生 range 交互层：提供无障碍与精准跟手拖拽 */}
      <input
        type="range"
        min={min}
        max={max}
        step={step}
        value={clamped}
        disabled={disabled}
        aria-label={ariaLabel}
        onChange={(event) => onChange(Number(event.target.value))}
        className={cn(
          "zpack-range-overlay absolute inset-0 h-full w-full cursor-pointer opacity-0 disabled:cursor-not-allowed",
          size === "sm" ? "zpack-range-sm" : "zpack-range-md",
        )}
      />
    </div>
  );
}
