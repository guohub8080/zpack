import { Tabs as BaseTabs } from "@base-ui/react/tabs";
import type { ReactNode } from "react";
import { cn } from "@/lib/cn";
import { isString } from "es-toolkit/predicate";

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

const EMPTY_TAB_SENTINEL = "__zpack_empty_segment_tab__";

function encodeTabValue(rawValue: string): string {
  return rawValue === "" ? EMPTY_TAB_SENTINEL : rawValue;
}

function decodeTabValue<T extends string>(encodedValue: string): T {
  return (encodedValue === EMPTY_TAB_SENTINEL ? "" : encodedValue) as T;
}

/**
 * `@base-ui/react/tabs` + `coss ui` 官方默认初始样式分段选项卡（`bg-muted p-0.5` + `bg-background shadow-sm/5` 滑动胶囊）。
 */
export function SegmentedControl<T extends string>({
  options,
  value,
  onChange,
  ariaLabel,
  className,
  fullWidth = false,
}: SegmentedControlProps<T>) {
  return (
    <BaseTabs.Root
      value={encodeTabValue(value)}
      onValueChange={(nextEncoded) => {
        if (isString(nextEncoded)) {
          onChange(decodeTabValue<T>(nextEncoded));
        }
      }}
      className={cn(fullWidth ? "flex w-full" : "inline-flex")}
    >
      <BaseTabs.List
        aria-label={ariaLabel}
        className={cn(
          "relative z-0 flex w-fit items-center justify-center gap-0.5 rounded-lg bg-[var(--surface-hover)] p-0.5 text-[var(--muted-foreground)]/72 select-none dark:bg-[color-mix(in_srgb,var(--bg)_65%,var(--surface))]",
          fullWidth && "w-full",
          className,
        )}
      >
        <BaseTabs.Indicator className="pointer-events-none absolute top-0 left-0 -z-1 h-[var(--active-tab-height)] w-[var(--active-tab-width)] translate-x-[var(--active-tab-left)] translate-y-[var(--active-tab-top)] rounded-md bg-[var(--surface)] shadow-sm/5 transition-[width,height,translate] duration-200 ease-in-out motion-reduce:transition-none dark:bg-[var(--surface-hover)]" />
        {options.map((option) => {
          const encodedVal = encodeTabValue(option.value);
          return (
            <BaseTabs.Tab
              key={encodedVal}
              value={encodedVal}
              disabled={option.disabled}
              className={cn(
                "relative flex h-7.5 shrink-0 grow cursor-pointer items-center justify-center rounded-md border border-transparent px-2.5 text-[12.5px] font-medium whitespace-nowrap transition-[color,background-color,box-shadow] outline-none hover:text-[var(--muted-foreground)] focus-visible:ring-2 focus-visible:ring-[var(--primary)] data-[active]:text-[var(--foreground)] data-[disabled]:pointer-events-none data-[disabled]:opacity-64",
                fullWidth && "flex-1",
              )}
            >
              {option.label}
            </BaseTabs.Tab>
          );
        })}
      </BaseTabs.List>
    </BaseTabs.Root>
  );
}
