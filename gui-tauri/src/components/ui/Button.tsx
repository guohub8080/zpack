import { Button as BaseButton } from "@base-ui/react/button";
import type { ComponentPropsWithoutRef } from "react";
import { cn } from "@/lib/cn";

type ButtonVariant = "primary" | "outline" | "ghost" | "danger-outline" | "pill-outline";
type ButtonSize = "sm" | "md" | "lg";

export interface ButtonProps extends ComponentPropsWithoutRef<typeof BaseButton> {
  variant?: ButtonVariant;
  size?: ButtonSize;
}

const VARIANT_CLASSES: Record<ButtonVariant, string> = {
  primary:
    "not-data-[disabled]:inset-shadow-[0_1px_rgba(255,255,255,0.16)] border border-[var(--primary)] bg-[var(--primary)] text-[var(--primary-foreground)] shadow-xs shadow-[var(--primary)]/24 hover:bg-[var(--primary)]/90 active:inset-shadow-[0_1px_rgba(0,0,0,0.08)] active:shadow-none data-[disabled]:shadow-none",
  outline:
    "border border-[var(--border)] bg-[var(--surface)] not-dark:bg-clip-padding text-[var(--foreground)] shadow-xs/5 not-data-[disabled]:not-active:before:shadow-[0_1px_rgba(0,0,0,0.04)] hover:bg-[var(--surface-hover)]/60 dark:bg-[var(--surface-hover)]/40 dark:hover:bg-[var(--surface-hover)]/75 dark:not-data-[disabled]:before:shadow-[0_-1px_rgba(255,255,255,0.02)] dark:not-data-[disabled]:not-active:before:shadow-[0_-1px_rgba(255,255,255,0.06)] active:shadow-none data-[disabled]:shadow-none",
  "pill-outline":
    "rounded-full before:rounded-full border border-[var(--border-strong)] bg-[var(--surface)] not-dark:bg-clip-padding text-[var(--primary)] shadow-xs/5 not-data-[disabled]:not-active:before:shadow-[0_1px_rgba(0,0,0,0.04)] hover:border-[var(--primary)]/60 hover:bg-[color-mix(in_srgb,var(--primary)_6%,var(--surface))] dark:bg-[var(--surface-hover)]/40 dark:not-data-[disabled]:not-active:before:shadow-[0_-1px_rgba(255,255,255,0.06)] active:shadow-none data-[disabled]:shadow-none",
  ghost:
    "border border-transparent bg-transparent text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]",
  "danger-outline":
    "border border-[var(--border)] bg-[var(--surface)] not-dark:bg-clip-padding text-[var(--danger)] shadow-xs/5 not-data-[disabled]:not-active:before:shadow-[0_1px_rgba(0,0,0,0.04)] hover:border-[var(--danger)]/32 hover:bg-[var(--danger)]/5 dark:bg-[var(--surface-hover)]/40 dark:hover:border-[var(--danger)]/40 dark:hover:bg-[var(--danger-hover)] dark:not-data-[disabled]:before:shadow-[0_-1px_rgba(255,255,255,0.02)] dark:not-data-[disabled]:not-active:before:shadow-[0_-1px_rgba(255,255,255,0.06)] active:shadow-none data-[disabled]:shadow-none",
};

const SIZE_CLASSES: Record<ButtonSize, string> = {
  sm: "h-7.5 px-2.5 text-[12.5px] gap-1.5 rounded-lg before:rounded-[7px]",
  md: "h-8.5 px-3 text-[13px] gap-1.5 rounded-lg before:rounded-[7px]",
  lg: "h-9.5 px-4 text-[13.5px] gap-2 rounded-lg before:rounded-[7px]",
};

/**
 * `@base-ui/react/button` + `coss ui` 官方默认初始样式按钮。
 */
export function Button({
  variant = "outline",
  size = "md",
  className,
  type = "button",
  ...props
}: ButtonProps) {
  return (
    <BaseButton
      type={type}
      className={cn(
        "relative inline-flex shrink-0 cursor-pointer items-center justify-center font-medium whitespace-nowrap transition-shadow select-none outline-none before:pointer-events-none before:absolute before:inset-0 focus-visible:ring-2 focus-visible:ring-[var(--primary)] focus-visible:ring-offset-1 focus-visible:ring-offset-[var(--bg)] data-[disabled]:pointer-events-none data-[disabled]:opacity-64",
        SIZE_CLASSES[size],
        VARIANT_CLASSES[variant],
        className,
      )}
      {...props}
    />
  );
}
