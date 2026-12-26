import { NumberField as BaseNumberField } from "@base-ui/react/number-field";
import { Minus, Plus } from "lucide-react";
import { cn } from "@/lib/cn";

export interface NumberFieldProps {
  value: number | null;
  onValueChange: (value: number | null) => void;
  min?: number;
  max?: number;
  step?: number | "any";
  smallStep?: number;
  largeStep?: number;
  format?: Intl.NumberFormatOptions;
  placeholder?: string;
  /** 输入框右侧内嵌单位标识（如 `"秒"`、`"px"`） */
  suffix?: string;
  /** 是否显示左右步进 `-` / `+` 按钮（缺省开启） */
  showStepper?: boolean;
  allowWheelScrub?: boolean;
  disabled?: boolean;
  id?: string;
  ariaLabel?: string;
  className?: string;
  inputClassName?: string;
}

/**
 * `@base-ui/react/number-field` + `coss ui` 官方默认初始样式数值步进框。
 */
export function NumberField({
  value,
  onValueChange,
  min,
  max,
  step = 1,
  smallStep,
  largeStep,
  format,
  placeholder,
  suffix,
  showStepper = true,
  allowWheelScrub = true,
  disabled = false,
  id,
  ariaLabel,
  className,
  inputClassName,
}: NumberFieldProps) {
  return (
    <BaseNumberField.Root
      id={id}
      value={value}
      min={min}
      max={max}
      step={step}
      smallStep={smallStep}
      largeStep={largeStep}
      format={format}
      allowWheelScrub={allowWheelScrub}
      disabled={disabled}
      onValueChange={(nextValue) => onValueChange(nextValue)}
      className={cn("inline-flex", className)}
    >
      <BaseNumberField.Group className="relative flex h-8.5 w-full items-center justify-between rounded-lg border border-[var(--border)] bg-[var(--surface)] not-dark:bg-clip-padding text-[13px] text-[var(--foreground)] shadow-xs/5 transition-shadow before:pointer-events-none before:absolute before:inset-0 before:rounded-[7px] not-data-[disabled]:not-focus-within:before:shadow-[0_1px_rgba(0,0,0,0.04)] focus-within:border-[var(--primary)] focus-within:shadow-none focus-within:ring-[3px] focus-within:ring-[var(--ring)] data-[disabled]:pointer-events-none data-[disabled]:opacity-64 dark:bg-[var(--surface-hover)]/40 dark:not-data-[disabled]:not-focus-within:before:shadow-[0_-1px_rgba(255,255,255,0.06)]">
        {showStepper && (
          <BaseNumberField.Decrement
            aria-label="减小数值"
            className="relative flex h-full shrink-0 cursor-pointer items-center justify-center rounded-s-[7px] px-2.5 text-[var(--foreground)]/80 transition-colors select-none outline-none hover:bg-[var(--surface-hover)] data-[disabled]:pointer-events-none data-[disabled]:opacity-38"
          >
            <Minus className="size-3.5" />
          </BaseNumberField.Decrement>
        )}

        <div className="flex h-full min-w-0 flex-1 items-center">
          <BaseNumberField.Input
            aria-label={ariaLabel}
            placeholder={placeholder}
            className={cn(
              "h-full w-full min-w-0 grow bg-transparent font-mono text-[13px] text-[var(--foreground)] tabular-nums outline-none placeholder:font-sans placeholder:text-[var(--muted-foreground)]/72",
              showStepper
                ? suffix
                  ? "pl-1 pr-0.5 text-center"
                  : "px-1 text-center"
                : suffix
                  ? "pl-2.5 pr-1 text-left"
                  : "px-2.5 text-left",
              inputClassName,
            )}
          />
          {suffix && (
            <span className="pointer-events-none shrink-0 pr-2 font-mono text-[12px] text-[var(--muted-foreground)] select-none">
              {suffix}
            </span>
          )}
        </div>

        {showStepper && (
          <BaseNumberField.Increment
            aria-label="增大数值"
            className="relative flex h-full shrink-0 cursor-pointer items-center justify-center rounded-e-[7px] px-2.5 text-[var(--foreground)]/80 transition-colors select-none outline-none hover:bg-[var(--surface-hover)] data-[disabled]:pointer-events-none data-[disabled]:opacity-38"
          >
            <Plus className="size-3.5" />
          </BaseNumberField.Increment>
        )}
      </BaseNumberField.Group>
    </BaseNumberField.Root>
  );
}
