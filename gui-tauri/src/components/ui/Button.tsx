import type { ButtonHTMLAttributes } from "react";
import { cn } from "@/lib/cn";

type ButtonVariant = "primary" | "outline" | "ghost" | "danger-outline" | "pill-outline";
type ButtonSize = "sm" | "md" | "lg";

interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: ButtonVariant;
  size?: ButtonSize;
}

const VARIANT_CLASSES: Record<ButtonVariant, string> = {
  primary:
    "bg-[var(--primary)] text-[var(--primary-foreground)] hover:bg-[var(--primary-hover)] active:bg-[var(--primary-pressed)] shadow-[0_1px_2px_rgba(0,0,0,0.12)] disabled:opacity-45 disabled:hover:bg-[var(--primary)]",
  outline:
    "bg-[var(--surface)] text-[var(--foreground)] border border-[var(--border)] hover:bg-[var(--surface-hover)] hover:border-[var(--border-strong)] active:scale-[0.99] disabled:opacity-45",
  "pill-outline":
    "rounded-full bg-[var(--surface)] text-[var(--primary)] border border-[var(--border-strong)] hover:bg-[color-mix(in_srgb,var(--primary)_8%,var(--surface))] hover:border-[var(--primary)] active:scale-[0.99] disabled:opacity-45",
  ghost:
    "bg-transparent text-[var(--muted-foreground)] hover:text-[var(--foreground)] hover:bg-[var(--surface-hover)] disabled:opacity-40",
  "danger-outline":
    "bg-transparent text-[var(--danger)] border border-[color-mix(in_srgb,var(--danger)_45%,transparent)] hover:bg-[var(--danger-hover)] hover:border-[var(--danger)] disabled:opacity-45",
};

const SIZE_CLASSES: Record<ButtonSize, string> = {
  sm: "h-7.5 px-2.5 text-[12.5px] gap-1.5 rounded-lg",
  md: "h-8.5 px-3.5 text-[13px] gap-1.5 rounded-lg",
  lg: "h-9.5 px-4.5 text-[13.5px] gap-2 rounded-lg",
};

export function Button({
  variant = "outline",
  size = "md",
  className,
  type = "button",
  ...props
}: ButtonProps) {
  return (
    <button
      type={type}
      className={cn(
        "inline-flex cursor-pointer items-center justify-center font-medium select-none transition-all duration-150 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--primary)] disabled:cursor-not-allowed",
        SIZE_CLASSES[size],
        VARIANT_CLASSES[variant],
        className,
      )}
      {...props}
    />
  );
}
