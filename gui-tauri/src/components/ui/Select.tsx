import { Select as BaseSelect } from "@base-ui/react/select";
import { Check, ChevronsUpDown } from "lucide-react";
import { useMemo } from "react";
import { cn } from "@/lib/cn";
import { isString } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

export interface SelectOption<T extends string = string> {
  value: T;
  label: string;
  /** 选项右侧弱化辅助说明（如 `.zip` 旁的 `通用` 或分卷旁的 `25MB`） */
  hint?: string;
  /** 选中态下在触发器里显示的精简文案（缺省取 label） */
  triggerLabel?: string;
  disabled?: boolean;
}

interface SelectProps<T extends string = string> {
  value: T;
  options: SelectOption<T>[];
  onChange: (value: T) => void;
  /** 触发器形态：独立框 / 嵌入输入框尾部的无缝下拉 */
  variant?: "default" | "attached";
  /** 浮层与触发器的水平对齐方式 */
  align?: "start" | "end";
  /** 菜单最小宽度（px），缺省至少与触发器等宽 */
  minMenuWidth?: number;
  /** 触发器与菜单主文字是否使用等宽字体（适合 `.zip` 等扩展名） */
  mono?: boolean;
  placeholder?: string;
  disabled?: boolean;
  ariaLabel?: string;
  className?: string;
}

const EMPTY_OPTION_SENTINEL = "__zpack_empty_select_option__";

function encodeOptionValue(rawValue: string): string {
  return rawValue === "" ? EMPTY_OPTION_SENTINEL : rawValue;
}

function decodeOptionValue<T extends string>(encodedValue: string): T {
  return (encodedValue === EMPTY_OPTION_SENTINEL ? "" : encodedValue) as T;
}

/**
 * `@base-ui/react/select` + `coss ui` 官方默认初始样式的下拉框。
 */
export function Select<T extends string = string>({
  value,
  options,
  onChange,
  variant = "default",
  align = "start",
  minMenuWidth = 148,
  mono = false,
  placeholder = "请选择",
  disabled = false,
  ariaLabel,
  className,
}: SelectProps<T>) {
  const selectedOption = useMemo(
    () => defaultTo(options.find((item) => item.value === value), null),
    [options, value],
  );

  const items = useMemo(
    () =>
      options.map((item) => ({
        value: encodeOptionValue(item.value),
        label: defaultTo(item.triggerLabel, item.label),
      })),
    [options],
  );

  const encodedSelectedValue = selectedOption ? encodeOptionValue(selectedOption.value) : null;
  const triggerText = selectedOption
    ? (defaultTo(selectedOption.triggerLabel, selectedOption.label))
    : placeholder;

  return (
    <BaseSelect.Root
      items={items}
      modal={false}
      disabled={disabled}
      value={encodedSelectedValue}
      onValueChange={(nextEncoded) => {
        if (isString(nextEncoded)) {
          onChange(decodeOptionValue<T>(nextEncoded));
        }
      }}
    >
      <BaseSelect.Trigger
        aria-label={ariaLabel}
        className={cn(
          "group/select relative inline-flex cursor-pointer items-center justify-between gap-2 text-left transition-shadow select-none outline-none before:pointer-events-none before:absolute before:inset-0 data-[disabled]:pointer-events-none data-[disabled]:opacity-64",
          variant === "attached"
            ? "h-8.5 shrink-0 border-l border-[var(--border)] bg-[var(--surface-hover)]/45 px-2.5 text-[12.5px] font-medium text-[var(--foreground)] hover:bg-[var(--surface-hover)] focus-visible:bg-[var(--surface-hover)] focus-visible:text-[var(--primary)] data-[popup-open]:bg-[var(--surface-hover)] data-[popup-open]:text-[var(--primary)]"
            : "h-8.5 rounded-lg border border-[var(--border)] bg-[var(--surface)] not-dark:bg-clip-padding px-3 text-[13px] text-[var(--foreground)] shadow-xs/5 before:rounded-[7px] not-data-[disabled]:not-focus-visible:not-data-[popup-open]:before:shadow-[0_1px_rgba(0,0,0,0.04)] focus-visible:border-[var(--primary)] focus-visible:shadow-none focus-visible:ring-[3px] focus-visible:ring-[var(--ring)] data-[popup-open]:border-[var(--primary)] data-[popup-open]:shadow-none data-[popup-open]:ring-[3px] data-[popup-open]:ring-[var(--ring)] dark:bg-[var(--surface-hover)]/40 dark:not-data-[disabled]:not-focus-visible:not-data-[popup-open]:before:shadow-[0_-1px_rgba(255,255,255,0.06)]",
          mono && "font-mono",
          className,
        )}
      >
        <BaseSelect.Value
          className={cn("truncate", !selectedOption && "text-[var(--muted-foreground)]/72")}
        >
          {() => triggerText}
        </BaseSelect.Value>
        <BaseSelect.Icon className="-me-0.5 inline-flex shrink-0 items-center">
          <ChevronsUpDown className="size-3.75 shrink-0 opacity-75" />
        </BaseSelect.Icon>
      </BaseSelect.Trigger>

      <BaseSelect.Portal>
        <BaseSelect.Positioner
          align={align}
          sideOffset={4}
          collisionPadding={10}
          alignItemWithTrigger={false}
          className="z-50 select-none outline-none"
        >
          <BaseSelect.Popup
            style={{
              minWidth: `max(var(--anchor-width), ${minMenuWidth}px)`,
            }}
            className="relative origin-[var(--transform-origin)] overflow-hidden rounded-lg border border-[var(--border)] bg-[var(--surface)] not-dark:bg-clip-padding shadow-lg/8 outline-none transition-[transform,scale,opacity] duration-150 ease-out before:pointer-events-none before:absolute before:inset-0 before:rounded-[7px] before:shadow-[0_1px_rgba(0,0,0,0.04)] data-[ending-style]:scale-98 data-[ending-style]:opacity-0 data-[instant]:transition-none data-[starting-style]:scale-98 data-[starting-style]:opacity-0 dark:shadow-[var(--shadow-popup)] dark:before:shadow-[0_-1px_rgba(255,255,255,0.06)]"
          >
            <BaseSelect.List className="max-h-[min(280px,var(--available-height))] overflow-y-auto p-1 outline-none">
              {options.map((option) => {
                const encodedVal = encodeOptionValue(option.value);
                return (
                  <BaseSelect.Item
                    key={encodedVal}
                    value={encodedVal}
                    label={option.label}
                    disabled={option.disabled}
                    className="group/item flex w-full cursor-pointer items-center justify-between gap-3 rounded-md px-2.5 py-1.5 text-left text-[12.5px] text-[var(--foreground)] transition-colors select-none outline-none data-[disabled]:pointer-events-none data-[disabled]:opacity-64 data-[highlighted]:bg-[var(--primary)] data-[highlighted]:text-[var(--primary-foreground)] data-[selected]:font-medium"
                  >
                    <BaseSelect.ItemText
                      className={cn("min-w-0 flex-1 truncate", mono && "font-mono")}
                    >
                      {option.label}
                    </BaseSelect.ItemText>
                    <span className="flex shrink-0 items-center gap-1.5">
                      {option.hint && (
                        <span className="text-[11px] text-[var(--muted-foreground)] tabular-nums transition-colors group-data-[highlighted]/item:text-[var(--primary-foreground)]/82">
                          {option.hint}
                        </span>
                      )}
                      <span className="flex size-3.75 shrink-0 items-center justify-center">
                        <BaseSelect.ItemIndicator className="inline-flex items-center justify-center text-[var(--primary)] transition-colors group-data-[highlighted]/item:text-[var(--primary-foreground)]">
                          <Check className="size-3.5 stroke-[2.4]" />
                        </BaseSelect.ItemIndicator>
                      </span>
                    </span>
                  </BaseSelect.Item>
                );
              })}
            </BaseSelect.List>
          </BaseSelect.Popup>
        </BaseSelect.Positioner>
      </BaseSelect.Portal>
    </BaseSelect.Root>
  );
}
