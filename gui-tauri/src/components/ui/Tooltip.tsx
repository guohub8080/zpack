import { Tooltip as BaseTooltip } from "@base-ui/react/tooltip";
import type { ComponentPropsWithoutRef, ReactNode } from "react";
import { cn } from "@/lib/cn";

export const TooltipProvider = BaseTooltip.Provider;
export const Tooltip = BaseTooltip.Root;
export const TooltipTrigger = BaseTooltip.Trigger;

export interface TooltipPopupProps
  extends Omit<ComponentPropsWithoutRef<typeof BaseTooltip.Popup>, "children"> {
  side?: ComponentPropsWithoutRef<typeof BaseTooltip.Positioner>["side"];
  align?: ComponentPropsWithoutRef<typeof BaseTooltip.Positioner>["align"];
  sideOffset?: number;
  children: ReactNode;
}

/**
 * `@base-ui/react/tooltip` + `coss ui` 官方默认初始样式气泡提示。
 */
export function TooltipPopup({
  side = "top",
  align = "center",
  sideOffset = 6,
  className,
  children,
  ...props
}: TooltipPopupProps) {
  return (
    <BaseTooltip.Portal>
      <BaseTooltip.Positioner
        side={side}
        align={align}
        sideOffset={sideOffset}
        collisionPadding={8}
        className="pointer-events-none z-50 select-none outline-none"
      >
        <BaseTooltip.Popup
          className={cn(
            "relative origin-[var(--transform-origin)] rounded-md border border-[var(--border)] bg-[var(--surface)] not-dark:bg-clip-padding px-2 py-1 text-[11.5px] font-medium whitespace-nowrap text-[var(--foreground)] shadow-md/8 transition-[transform,scale,opacity] duration-120 ease-out before:pointer-events-none before:absolute before:inset-0 before:rounded-[5px] before:shadow-[0_1px_rgba(0,0,0,0.04)] data-[ending-style]:scale-96 data-[ending-style]:opacity-0 data-[instant]:transition-none data-[starting-style]:scale-96 data-[starting-style]:opacity-0 dark:shadow-[var(--shadow-popup)] dark:before:shadow-[0_-1px_rgba(255,255,255,0.06)]",
            className,
          )}
          {...props}
        >
          {children}
        </BaseTooltip.Popup>
      </BaseTooltip.Positioner>
    </BaseTooltip.Portal>
  );
}
