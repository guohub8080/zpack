import type { ReactNode } from "react";
import { cn } from "@/lib/cn";

export interface SegmentOption<T extends string> {
  value: T;
  label: ReactNode;
  disabled?: boolean;
}

interface SegmentedControlProps<T extends string> {
  options: SegmentOption<T>[];
  value: T;
  onChange: (value: T) => void;
  ariaLabel?: string;
  className?: string;
  fullWidth?: boolean;
}

export function SegmentedControl<T extends string>({
  options,
  value,
  onChange,
  ariaLabel,
  className,
  fullWidth = false,
}: SegmentedControlProps<T>) {
  return (
    <div
      role="tablist"
      aria-label={ariaLabel}
      className={cn(
        "inline-flex items-center gap-0.5 rounded-lg border border-[var(--border)]/70 bg-[var(--surface-hover)] p-1 select-none",
        fullWidth && "flex w-full",
        className,
      )}
    >
      {options.map((option) => {
        const selected = option.value === value;
        return (
          <button
            key={option.value}
            type="button"
            role="tab"
            aria-selected={selected}
            disabled={option.disabled}
            onClick={() => onChange(option.value)}
            className={cn(
              "h-7 cursor-pointer rounded-md px-3 text-[12.5px] font-medium transition-all duration-150 disabled:cursor-not-allowed",
              fullWidth && "flex-1",
              selected
                ? "bg-[var(--primary)] text-[var(--primary-foreground)] shadow-[0_1px_2px_rgba(0,0,0,0.14)]"
                : "text-[var(--muted-foreground)] hover:bg-[var(--surface)]/60 hover:text-[var(--foreground)]",
              option.disabled && "opacity-40",
            )}
          >
            {option.label}
          </button>
        );
      })}
    </div>
  );
}
