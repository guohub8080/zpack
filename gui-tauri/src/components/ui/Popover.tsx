import { Popover as BasePopover } from "@base-ui/react/popover";
import {
  type ComponentPropsWithoutRef,
  isValidElement,
  type ReactElement,
} from "react";
import { cn } from "@/lib/cn";

export const Popover = BasePopover.Root;

export interface PopoverTriggerProps
  extends ComponentPropsWithoutRef<typeof BasePopover.Trigger> {
  /** 兼容子元素直渲写法（自动映射为 Base UI `render` 属性，零多余包装节点） */
  asChild?: boolean;
}

export function PopoverTrigger({
  asChild = false,
  children,
  render,
  ...props
}: PopoverTriggerProps) {
  if (asChild && !render && isValidElement(children)) {
    return (
      <BasePopover.Trigger
        render={children as ReactElement<Record<string, unknown>>}
        {...props}
      />
    );
  }
  return (
    <BasePopover.Trigger render={render} {...props}>
      {children}
    </BasePopover.Trigger>
  );
}

export interface PopoverContentProps
  extends ComponentPropsWithoutRef<typeof BasePopover.Popup> {
  align?: ComponentPropsWithoutRef<typeof BasePopover.Positioner>["align"];
  side?: ComponentPropsWithoutRef<typeof BasePopover.Positioner>["side"];
  sideOffset?: number;
  collisionPadding?: number;
}

export function PopoverContent({
  className,
  align = "start",
  side = "bottom",
  sideOffset = 6,
  collisionPadding = 10,
  ...props
}: PopoverContentProps) {
  return (
    <BasePopover.Portal>
      <BasePopover.Positioner
        side={side}
        align={align}
        sideOffset={sideOffset}
        collisionPadding={collisionPadding}
        className="z-50 outline-none"
      >
        <BasePopover.Popup
          className={cn(
            "relative origin-[var(--transform-origin)] rounded-xl border border-[var(--border)] bg-[var(--surface)] not-dark:bg-clip-padding p-3 text-[var(--foreground)] shadow-lg/5 outline-none transition-[transform,scale,opacity] duration-150 ease-out before:pointer-events-none before:absolute before:inset-0 before:rounded-[11px] before:shadow-[0_1px_rgba(0,0,0,0.04)] data-[ending-style]:scale-98 data-[ending-style]:opacity-0 data-[instant]:transition-none data-[starting-style]:scale-98 data-[starting-style]:opacity-0 dark:shadow-[var(--shadow-popup)] dark:before:shadow-[0_-1px_rgba(255,255,255,0.06)]",
            className,
          )}
          {...props}
        />
      </BasePopover.Positioner>
    </BasePopover.Portal>
  );
}
