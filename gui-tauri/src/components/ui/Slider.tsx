import { Slider as BaseSlider } from "@base-ui/react/slider";
import { cn } from "@/lib/cn";
import { isNumber } from "es-toolkit/predicate";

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
 * `@base-ui/react/slider` + `coss ui` 官方默认初始样式滑杆。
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
  const safeMax = max > min ? max : min + 1;
  const clamped = Math.max(min, Math.min(safeMax, value));

  return (
    <BaseSlider.Root
      min={min}
      max={safeMax}
      step={step}
      value={clamped}
      disabled={disabled || max <= min}
      thumbAlignment="edge"
      onValueChange={(nextValue) => {
        if (isNumber(nextValue)) {
          onChange(nextValue);
        }
      }}
      className={cn(
        "relative flex w-full items-center select-none",
        size === "sm" ? "h-5" : "h-6",
        className,
      )}
    >
      <BaseSlider.Control className="flex h-full w-full cursor-pointer touch-none items-center select-none data-[disabled]:pointer-events-none data-[disabled]:opacity-64">
        <BaseSlider.Track className="relative h-1 w-full grow rounded-full bg-[var(--border-strong)]/70 select-none">
          <BaseSlider.Indicator className="rounded-full bg-[var(--primary)] select-none" />
          <BaseSlider.Thumb
            aria-label={ariaLabel}
            className={cn(
              "block shrink-0 rounded-full border border-[var(--border-strong)] bg-white not-dark:bg-clip-padding shadow-xs/5 outline-none transition-[box-shadow,scale] select-none before:absolute before:inset-0 before:rounded-full before:shadow-[0_1px_rgba(0,0,0,0.04)] has-[:focus-visible]:shadow-none has-[:focus-visible]:ring-[3px] has-[:focus-visible]:ring-[var(--ring)] data-[dragging]:scale-115 data-[dragging]:shadow-none dark:border-[var(--bg)]",
              size === "sm" ? "size-3.5" : "size-4",
            )}
          />
        </BaseSlider.Track>
      </BaseSlider.Control>
    </BaseSlider.Root>
  );
}
