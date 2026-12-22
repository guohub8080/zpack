import { Check, ChevronDown } from "lucide-react";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { cn } from "@/lib/cn";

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

interface PopoverCoords {
  left: number;
  top: number;
  minWidth: number;
  maxHeight: number;
  placement: "bottom" | "top";
}

/**
 * 精致桌面端自定义下拉选择框（替代生硬的 Windows WebView2 原生 `<select>`）：
 * - Portal 挂到 `document.body`，绝不被折叠卡或 `overflow-hidden` 裁切；
 * - 圆角磨砂浮层、平滑弹入、靠近窗口底部自动向上翻转、完整支持键盘 ↑/↓/Enter/Esc；
 * - 支持独立框（`default`）与输入框尾缀连体（`attached`）两种形态。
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
  const [open, setOpen] = useState(false);
  const [activeIndex, setActiveIndex] = useState<number>(-1);
  const [coords, setCoords] = useState<PopoverCoords | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);

  const selectedIndex = options.findIndex((item) => item.value === value);
  const selectedOption = selectedIndex >= 0 ? options[selectedIndex] : null;

  const updateCoords = useCallback(() => {
    const trigger = triggerRef.current;
    if (!trigger) {
      return;
    }
    const rect = trigger.getBoundingClientRect();
    const margin = 10;
    const gap = 5;
    const estimatedHeight = Math.min(280, options.length * 32 + 12);
    const measuredHeight = menuRef.current?.getBoundingClientRect().height ?? estimatedHeight;
    const measuredWidth = menuRef.current?.getBoundingClientRect().width;
    const targetMinWidth = Math.max(rect.width, minMenuWidth);
    const panelWidth = measuredWidth ? Math.max(measuredWidth, targetMinWidth) : targetMinWidth;

    const spaceBelow = window.innerHeight - rect.bottom - margin;
    const spaceAbove = rect.top - margin;
    const openUp = spaceBelow < measuredHeight && spaceAbove > spaceBelow;

    const top = openUp
      ? Math.max(margin, rect.top - measuredHeight - gap)
      : Math.min(window.innerHeight - measuredHeight - margin, rect.bottom + gap);

    const rawLeft = align === "end" ? rect.right - panelWidth : rect.left;
    const left = Math.max(margin, Math.min(rawLeft, window.innerWidth - panelWidth - margin));

    setCoords({
      left,
      top,
      minWidth: targetMinWidth,
      maxHeight: Math.max(120, Math.min(280, (openUp ? spaceAbove : spaceBelow) - gap)),
      placement: openUp ? "top" : "bottom",
    });
  }, [align, minMenuWidth, options.length]);

  useLayoutEffect(() => {
    if (!open) {
      setCoords(null);
      return;
    }
    updateCoords();
    // 首帧菜单挂载后按真实尺寸再精校一次，防止向上翻转或右对齐偏移
    const frame = window.requestAnimationFrame(updateCoords);
    return () => window.cancelAnimationFrame(frame);
  }, [open, updateCoords]);

  useEffect(() => {
    if (!open) {
      return;
    }
    setActiveIndex(selectedIndex >= 0 ? selectedIndex : 0);

    const handlePointerDown = (event: PointerEvent) => {
      const target = event.target as Node;
      if (triggerRef.current?.contains(target) || menuRef.current?.contains(target)) {
        return;
      }
      setOpen(false);
    };
    const handleScroll = (event: Event) => {
      if (menuRef.current?.contains(event.target as Node)) {
        return;
      }
      updateCoords();
    };
    const handleResize = () => updateCoords();
    const handleBlur = () => setOpen(false);

    window.addEventListener("pointerdown", handlePointerDown, true);
    window.addEventListener("scroll", handleScroll, true);
    window.addEventListener("resize", handleResize);
    window.addEventListener("blur", handleBlur);
    return () => {
      window.removeEventListener("pointerdown", handlePointerDown, true);
      window.removeEventListener("scroll", handleScroll, true);
      window.removeEventListener("resize", handleResize);
      window.removeEventListener("blur", handleBlur);
    };
  }, [open, selectedIndex, updateCoords]);

  const moveActive = (delta: 1 | -1) => {
    if (options.length === 0) {
      return;
    }
    let next = activeIndex;
    for (let step = 0; step < options.length; step += 1) {
      next = (next + delta + options.length) % options.length;
      if (!options[next].disabled) {
        setActiveIndex(next);
        return;
      }
    }
  };

  const commitOption = (option: SelectOption<T>) => {
    if (option.disabled) {
      return;
    }
    onChange(option.value);
    setOpen(false);
    triggerRef.current?.focus();
  };

  const handleKeyDown = (event: React.KeyboardEvent) => {
    if (disabled) {
      return;
    }
    if (!open) {
      if (
        event.key === "ArrowDown" ||
        event.key === "ArrowUp" ||
        event.key === "Enter" ||
        event.key === " "
      ) {
        event.preventDefault();
        setOpen(true);
      }
      return;
    }
    if (event.key === "Escape") {
      event.preventDefault();
      setOpen(false);
      triggerRef.current?.focus();
    } else if (event.key === "Tab") {
      setOpen(false);
    } else if (event.key === "ArrowDown") {
      event.preventDefault();
      moveActive(1);
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      moveActive(-1);
    } else if (event.key === "Home") {
      event.preventDefault();
      const firstEnabled = options.findIndex((item) => !item.disabled);
      if (firstEnabled >= 0) {
        setActiveIndex(firstEnabled);
      }
    } else if (event.key === "End") {
      event.preventDefault();
      for (let idx = options.length - 1; idx >= 0; idx -= 1) {
        if (!options[idx].disabled) {
          setActiveIndex(idx);
          break;
        }
      }
    } else if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      const chosen = options[activeIndex];
      if (chosen && !chosen.disabled) {
        commitOption(chosen);
      }
    }
  };

  const triggerText = selectedOption
    ? (selectedOption.triggerLabel ?? selectedOption.label)
    : placeholder;

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        role="combobox"
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-label={ariaLabel}
        disabled={disabled}
        onClick={() => !disabled && setOpen((prev) => !prev)}
        onKeyDown={handleKeyDown}
        className={cn(
          "inline-flex items-center justify-between gap-2 text-left transition-all duration-120 focus:outline-none disabled:cursor-not-allowed disabled:opacity-55",
          variant === "attached"
            ? cn(
                "h-8.5 shrink-0 border-l border-[var(--border)] px-2.5 text-[12.5px] font-medium text-[var(--foreground)]",
                open
                  ? "bg-[var(--surface-hover)] text-[var(--primary)]"
                  : "bg-[var(--surface-hover)]/45 hover:bg-[var(--surface-hover)]",
              )
            : cn(
                "h-8.5 rounded-lg border bg-[var(--surface)] px-3 text-[13px] text-[var(--foreground)]",
                open
                  ? "border-[var(--primary)] ring-2 ring-[color-mix(in_srgb,var(--primary)_16%,transparent)]"
                  : "border-[var(--border)] hover:border-[var(--border-strong)] hover:bg-[var(--surface-hover)]/45",
              ),
          mono && "font-mono",
          className,
        )}
      >
        <span className={cn("truncate", !selectedOption && "text-[var(--muted-foreground)]")}>
          {triggerText}
        </span>
        <ChevronDown
          className={cn(
            "h-3.5 w-3.5 shrink-0 text-[var(--muted-foreground)] transition-transform duration-150",
            open && "rotate-180 text-[var(--primary)]",
          )}
        />
      </button>

      {open &&
        coords &&
        createPortal(
          <div
            ref={menuRef}
            role="listbox"
            aria-label={ariaLabel}
            style={{
              left: `${coords.left}px`,
              top: `${coords.top}px`,
              minWidth: `${coords.minWidth}px`,
              maxHeight: `${coords.maxHeight}px`,
            }}
            className={cn(
              "animate-popover-in fixed z-[100] overflow-y-auto rounded-xl border border-[var(--border-strong)] bg-[var(--surface)] p-1 shadow-[0_12px_32px_rgba(15,23,42,0.18),0_2px_6px_rgba(15,23,42,0.08)] select-none dark:shadow-[0_16px_40px_rgba(0,0,0,0.55)]",
              coords.placement === "top" ? "origin-bottom" : "origin-top",
            )}
          >
            {options.map((option, idx) => {
              const isSelected = option.value === value;
              const isHighlighted = idx === activeIndex;
              return (
                <button
                  key={option.value}
                  type="button"
                  role="option"
                  aria-selected={isSelected}
                  disabled={option.disabled}
                  onMouseEnter={() => !option.disabled && setActiveIndex(idx)}
                  onMouseDown={(event) => event.preventDefault()}
                  onClick={() => commitOption(option)}
                  className={cn(
                    "flex w-full items-center justify-between gap-3 rounded-lg px-2 py-1.5 text-left text-[12.5px] transition-colors duration-100 disabled:cursor-not-allowed disabled:opacity-45",
                    isSelected
                      ? "bg-[color-mix(in_srgb,var(--primary)_11%,transparent)] font-medium text-[var(--primary)]"
                      : isHighlighted
                        ? "bg-[var(--surface-hover)] text-[var(--foreground)]"
                        : "text-[var(--foreground)] hover:bg-[var(--surface-hover)]",
                  )}
                >
                  <span className="flex min-w-0 items-center gap-1.5">
                    <span className="flex h-3.5 w-3.5 shrink-0 items-center justify-center">
                      {isSelected && <Check className="h-3.5 w-3.5 stroke-[2.5]" />}
                    </span>
                    <span className={cn("truncate", mono && "font-mono")}>{option.label}</span>
                  </span>
                  {option.hint && (
                    <span
                      className={cn(
                        "shrink-0 text-[11px] tabular-nums",
                        isSelected
                          ? "text-[var(--primary)]/80"
                          : "text-[var(--muted-foreground)]",
                      )}
                    >
                      {option.hint}
                    </span>
                  )}
                </button>
              );
            })}
          </div>,
          document.body,
        )}
    </>
  );
}
