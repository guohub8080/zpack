import { Switch as BaseSwitch } from "@base-ui/react/switch";
import { useId } from "react";
import { cn } from "@/lib/cn";
import { defaultTo } from "es-toolkit/compat";

export interface SwitchProps {
  checked: boolean;
  onCheckedChange: (checked: boolean) => void;
  label?: string;
  disabled?: boolean;
  size?: "sm" | "md";
  id?: string;
  ariaLabel?: string;
  className?: string;
}

/**
 * `@base-ui/react/switch` + `coss ui` 官方默认初始样式开关。
 */
export function Switch({
  checked,
  onCheckedChange,
  label,
  disabled = false,
  size = "md",
  id,
  ariaLabel,
  className,
}: SwitchProps) {
  const generatedId = useId();
  const switchId = defaultTo(id, generatedId);

  const control = (
    <BaseSwitch.Root
      id={switchId}
      checked={checked}
      disabled={disabled}
      aria-label={!label ? ariaLabel : undefined}
      onCheckedChange={(nextChecked) => onCheckedChange(nextChecked)}
      className={cn(
        "inline-flex h-[calc(var(--thumb-size)+2px)] w-[calc(var(--thumb-size)*2-2px)] shrink-0 cursor-pointer items-center rounded-full p-px outline-none transition-[background-color,box-shadow] duration-200 focus-visible:ring-2 focus-visible:ring-[var(--primary)] focus-visible:ring-offset-1 focus-visible:ring-offset-[var(--bg)] data-[checked]:bg-[var(--primary)] data-[disabled]:cursor-not-allowed data-[disabled]:opacity-64 data-[unchecked]:bg-[var(--border-strong)]",
        size === "sm" ? "[--thumb-size:0.875rem]" : "[--thumb-size:1rem]",
        !label && className,
      )}
    >
      <BaseSwitch.Thumb className="pointer-events-none block aspect-square h-full origin-left rounded-[var(--thumb-size)] bg-[var(--surface)] shadow-sm/5 will-change-transform [transition:translate_.15s,border-radius_.15s,scale_.1s_.1s,transform-origin_.15s] in-[[role=switch]:active,[data-clickable=true]:active]:not-data-[disabled]:scale-x-110 data-[checked]:origin-[var(--thumb-size)_50%] data-[checked]:translate-x-[calc(var(--thumb-size)-4px)] dark:bg-white" />
    </BaseSwitch.Root>
  );

  if (!label) {
    return control;
  }

  return (
    <div className={cn("inline-flex items-center gap-2 select-none", className)}>
      {control}
      <label
        htmlFor={switchId}
        data-clickable={!disabled ? "true" : undefined}
        className={cn(
          "text-[12px] font-medium transition-colors",
          disabled
            ? "cursor-not-allowed text-[var(--muted-foreground)] opacity-64"
            : checked
              ? "text-[var(--foreground)]"
              : "text-[var(--muted-foreground)] hover:text-[var(--foreground)]",
        )}
      >
        {label}
      </label>
    </div>
  );
}
