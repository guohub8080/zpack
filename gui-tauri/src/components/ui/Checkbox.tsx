import { Checkbox as BaseCheckbox } from "@base-ui/react/checkbox";
import { type ReactNode, useId } from "react";
import { cn } from "@/lib/cn";
import { defaultTo } from "es-toolkit/compat";

export interface CheckboxProps {
  checked: boolean;
  onCheckedChange: (checked: boolean) => void;
  indeterminate?: boolean;
  label?: ReactNode;
  disabled?: boolean;
  id?: string;
  ariaLabel?: string;
  className?: string;
}

/**
 * `@base-ui/react/checkbox` + `coss ui` 官方默认初始样式复选框。
 */
export function Checkbox({
  checked,
  onCheckedChange,
  indeterminate = false,
  label,
  disabled = false,
  id,
  ariaLabel,
  className,
}: CheckboxProps) {
  const generatedId = useId();
  const checkboxId = defaultTo(id, generatedId);

  const control = (
    <BaseCheckbox.Root
      id={checkboxId}
      checked={checked}
      indeterminate={indeterminate}
      disabled={disabled}
      aria-label={!label ? ariaLabel : undefined}
      onCheckedChange={(nextChecked) => onCheckedChange(nextChecked)}
      className={cn(
        "relative inline-flex size-4 shrink-0 cursor-pointer items-center justify-center rounded-[.25rem] border border-[var(--border-strong)] bg-[var(--surface)] not-dark:bg-clip-padding shadow-xs/5 transition-shadow select-none outline-none before:pointer-events-none before:absolute before:inset-0 before:rounded-[3px] not-data-[disabled]:not-data-[checked]:before:shadow-[0_1px_rgba(0,0,0,0.04)] focus-visible:ring-2 focus-visible:ring-[var(--primary)] focus-visible:ring-offset-1 focus-visible:ring-offset-[var(--bg)] data-[disabled]:cursor-not-allowed data-[disabled]:opacity-64 dark:not-data-[checked]:bg-[var(--surface-hover)]/40 dark:not-data-[disabled]:not-data-[checked]:before:shadow-[0_-1px_rgba(255,255,255,0.06)] [[data-disabled],[data-checked]]:shadow-none",
        !label && className,
      )}
    >
      <BaseCheckbox.Indicator
        className="absolute -inset-px flex items-center justify-center rounded-[.25rem] text-[var(--primary-foreground)] data-[checked]:bg-[var(--primary)] data-[indeterminate]:bg-[var(--primary)] data-[unchecked]:hidden"
        render={(props, state) => (
          <span {...props}>
            {state.indeterminate ? (
              <svg
                aria-hidden="true"
                className="size-3"
                fill="none"
                stroke="currentColor"
                strokeLinecap="round"
                strokeLinejoin="round"
                strokeWidth="3"
                viewBox="0 0 24 24"
              >
                <path d="M5.252 12h13.496" />
              </svg>
            ) : (
              <svg
                aria-hidden="true"
                className="size-3"
                fill="none"
                stroke="currentColor"
                strokeLinecap="round"
                strokeLinejoin="round"
                strokeWidth="3"
                viewBox="0 0 24 24"
              >
                <path d="M5.252 12.7 10.2 18.63 18.748 5.37" />
              </svg>
            )}
          </span>
        )}
      />
    </BaseCheckbox.Root>
  );

  if (!label) {
    return control;
  }

  return (
    <div className={cn("inline-flex items-center gap-2.5 select-none", className)}>
      {control}
      <label
        htmlFor={checkboxId}
        data-clickable={!disabled ? "true" : undefined}
        className={cn(
          "text-[13px] transition-colors",
          disabled
            ? "cursor-not-allowed text-[var(--muted-foreground)] opacity-64"
            : "text-[var(--foreground)]",
        )}
      >
        {label}
      </label>
    </div>
  );
}
