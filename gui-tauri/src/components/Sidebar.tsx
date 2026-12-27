import { useAtom } from "jotai";
import {
  Check,
  ChevronRight,
  ListChecks,
  Search,
  Settings,
  Sparkles,
  X,
} from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { BrandLogo } from "@/components/ui/BrandLogo";
import {
  Tooltip,
  TooltipPopup,
  TooltipProvider,
  TooltipTrigger,
} from "@/components/ui/Tooltip";
import { useApp } from "@/context/AppContext";
import { toggleMaximizeWindow } from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { PAGE_ICONS } from "@/lib/pageIcons";
import { sidebarCollapsedGroupsAtom } from "@/store/preferences";
import { NAV_GROUPS, type PageId } from "@/types/app";
import { isBrowser } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

interface SearchableToolEntry {
  id: PageId;
  label: string;
  groupTitle: string;
  keywords: string;
  cliHint: string;
  implemented: boolean;
}

const ALL_SEARCHABLE_TOOLS: SearchableToolEntry[] = [
  ...NAV_GROUPS.flatMap((group) =>
    group.items.map((item) => ({
      id: item.id,
      label: item.label,
      groupTitle: group.title,
      keywords: defaultTo(item.keywords, ""),
      cliHint: defaultTo(item.cliHint, ""),
      implemented: item.implemented,
    })),
  ),
  {
    id: "home",
    label: "万能入口",
    groupTitle: "全局",
    keywords: "home wanneng rukou 首页 智能推荐 拖入",
    cliHint: "",
    implemented: true,
  },
  {
    id: "tasks",
    label: "处理台",
    groupTitle: "全局",
    keywords: "tasks jindutai chulitai 进度台 任务 队列 日志",
    cliHint: "",
    implemented: true,
  },
  {
    id: "settings",
    label: "设置",
    groupTitle: "全局",
    keywords: "settings shezhi 主题 深色 浅色 缩放 引擎",
    cliHint: "",
    implemented: true,
  },
];

function matchesSearchTokens(entry: SearchableToolEntry, tokens: string[]): boolean {
  if (tokens.length === 0) {
    return true;
  }
  const haystack =
    `${entry.groupTitle} ${entry.label} ${entry.keywords} ${entry.cliHint}`.toLowerCase();
  return tokens.every((token) => haystack.includes(token));
}

function TasksRunningBadgeIcon({
  count,
  active,
}: {
  count: number;
  active: boolean;
}) {
  const displayCount = count > 99 ? "99" : String(count);
  return (
    <span
      className={cn(
        "relative inline-flex h-[22px] w-[22px] shrink-0 items-center justify-center",
        active ? "text-white" : "text-[var(--primary)]",
      )}
    >
      <svg
        viewBox="0 0 22 22"
        fill="none"
        aria-hidden="true"
        className="h-full w-full animate-spin"
        style={{ animationDuration: "1.1s" }}
      >
        <circle
          cx="11"
          cy="11"
          r="9.25"
          stroke="currentColor"
          strokeWidth="1.75"
          strokeOpacity={active ? 0.28 : 0.2}
        />
        <circle
          cx="11"
          cy="11"
          r="9.25"
          stroke="currentColor"
          strokeWidth="1.85"
          strokeLinecap="round"
          strokeDasharray="19 42"
        />
      </svg>
      <span
        className={cn(
          "pointer-events-none absolute inset-0 flex items-center justify-center font-mono leading-none font-bold tabular-nums",
          count >= 10 ? "text-[9.5px]" : "text-[11px]",
        )}
      >
        {displayCount}
      </span>
    </span>
  );
}

export function Sidebar() {
  const { activePage, setActivePage, homeEntries, runningCount, engineInfo } = useApp();
  const [collapsedGroups, setCollapsedGroups] = useAtom(sidebarCollapsedGroupsAtom);
  const [searchOpen, setSearchOpen] = useState(false);
  const [searchQuery, setSearchQuery] = useState("");
  const [highlightedIdx, setHighlightedIdx] = useState(0);
  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const itemRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const isMac =
    engineInfo?.os === "macos" ||
    (!engineInfo?.os &&
      isBrowser() &&
      /Mac/i.test(navigator.userAgent));

  // Ctrl+K / Cmd+K 快速呼出或收起工具搜索面板
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "k") {
        event.preventDefault();
        setSearchOpen((prev) => {
          const next = !prev;
          if (!next) {
            setSearchQuery("");
          }
          return next;
        });
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  // 打开搜索面板时自动聚焦输入框并重置高亮位
  useEffect(() => {
    if (!searchOpen) {
      return;
    }
    setHighlightedIdx(0);
    const frame = window.requestAnimationFrame(() => {
      searchInputRef.current?.focus();
      searchInputRef.current?.select();
    });
    return () => window.cancelAnimationFrame(frame);
  }, [searchOpen]);

  const searchTokens = useMemo(
    () =>
      searchQuery
        .trim()
        .toLowerCase()
        .split(/\s+/)
        .filter(Boolean),
    [searchQuery],
  );

  const matchedTools = useMemo(
    () => ALL_SEARCHABLE_TOOLS.filter((entry) => matchesSearchTokens(entry, searchTokens)),
    [searchTokens],
  );

  useEffect(() => {
    setHighlightedIdx(0);
  }, [searchQuery]);

  useEffect(() => {
    if (!searchOpen) {
      return;
    }
    itemRefs.current[highlightedIdx]?.scrollIntoView({ block: "nearest" });
  }, [highlightedIdx, searchOpen]);

  const closeSearch = () => {
    setSearchOpen(false);
    setSearchQuery("");
  };

  const toggleGroup = (title: string) => {
    setCollapsedGroups((prev) =>
      prev.includes(title) ? prev.filter((name) => name !== title) : [...prev, title],
    );
  };

  const handleSelectTool = (pageId: PageId, groupTitle?: string) => {
    setActivePage(pageId);
    if (groupTitle && collapsedGroups.includes(groupTitle)) {
      setCollapsedGroups((prev) => prev.filter((name) => name !== groupTitle));
    }
    closeSearch();
  };

  const shortcutHint = isMac ? "⌘K" : "Ctrl+K";

  return (
    <aside className="flex h-full w-[164px] shrink-0 select-none flex-col border-r border-[var(--border)] bg-[var(--rail)]">
      {/* 沉浸式顶区品牌行：整条可拖拽窗口，双击切换最大化；macOS 红绿灯居中于 44px 顶带（底边 28px），下方 ZPACK 上下视觉留白对称（各 16px） */}
      <div
        data-tauri-drag-region
        onDoubleClick={() => void toggleMaximizeWindow()}
        className={cn(
          "flex shrink-0 items-center gap-2 px-[18px]",
          isMac ? "pt-[44px] pb-[10px]" : "py-3",
        )}
      >
        <BrandLogo className="pointer-events-none h-[17px] w-[17px]" />
        <span className="cap-trim pointer-events-none text-[14px] leading-none font-bold tracking-[0.04em] text-[var(--primary)]">
          ZPACK
        </span>
      </div>

      {/* 可滚动分组导航 */}
      <nav className="flex-1 overflow-y-auto px-2 pb-2">
        {NAV_GROUPS.map((group, groupIdx) => {
          const collapsed = collapsedGroups.includes(group.title);
          const hasActiveChild = group.items.some((item) => item.id === activePage);
          return (
            <div key={group.title} className={cn(groupIdx > 0 ? "mt-2.5" : "mt-0.5")}>
              <button
                type="button"
                onClick={() => toggleGroup(group.title)}
                aria-expanded={!collapsed}
                className="group flex w-full cursor-pointer items-center justify-between rounded-md px-2 py-1 text-[10.5px] font-medium tracking-wide text-[var(--muted-foreground)] transition-colors hover:bg-[var(--rail-hover)]/70 hover:text-[var(--foreground)]"
              >
                <span className="flex items-center gap-1">
                  <ChevronRight
                    className={cn(
                      "h-3 w-3 shrink-0 opacity-70 transition-transform duration-150",
                      !collapsed && "rotate-90",
                    )}
                  />
                  <span>{group.title}</span>
                </span>
                {collapsed && hasActiveChild && (
                  <span
                    className="h-1.5 w-1.5 shrink-0 rounded-full bg-[var(--primary)]"
                    title="当前打开的工具在此分组内"
                  />
                )}
              </button>
              {!collapsed && (
                <div className="mt-0.5 space-y-0.5">
                  {group.items.map((item) => {
                    const Icon = defaultTo(PAGE_ICONS[item.id], Sparkles);
                    const selected = activePage === item.id;
                    return (
                      <button
                        key={item.id}
                        type="button"
                        onClick={() => setActivePage(item.id)}
                        className={cn(
                          "flex h-[30px] w-full items-center gap-2 rounded-lg px-2.5 text-[12.5px] transition-colors duration-120",
                          selected
                            ? "bg-[var(--pill)] font-medium text-white shadow-[0_1px_2px_rgba(0,0,0,0.12)] hover:bg-[var(--pill-hover)]"
                            : item.implemented
                              ? "text-[var(--foreground)] hover:bg-[var(--rail-hover)] active:bg-[var(--rail-pressed)]"
                              : "text-[var(--muted-foreground)]/80 hover:bg-[var(--rail-hover)] hover:text-[var(--foreground)]",
                        )}
                      >
                        <Icon
                          className={cn(
                            "h-[14px] w-[14px] shrink-0",
                            selected
                              ? "text-white"
                              : item.implemented
                                ? "text-[var(--muted-foreground)]"
                                : "text-[var(--muted-foreground)]/60",
                          )}
                        />
                        <span className="truncate">{item.label}</span>
                        {!item.implemented && !selected && (
                          <span
                            className="ml-auto h-1.5 w-1.5 shrink-0 rounded-full bg-[var(--border-strong)]"
                            title="阶段 2 迁移"
                          />
                        )}
                      </button>
                    );
                  })}
                </div>
              )}
            </div>
          );
        })}
      </nav>

      {/* 底部全局入口行：万能入口 · 搜索工具 · 设置 · 处理台（四枚等距圆形图标按钮 + Base UI 气泡提示） */}
      <TooltipProvider delay={160} closeDelay={0}>
        <div className="flex shrink-0 items-center justify-evenly border-t border-[var(--border)] bg-[var(--rail)] px-2 py-2">
          {(
            [
              {
                key: "home",
                label: "万能入口",
                tooltip:
                  homeEntries.length > 0 ? `万能入口 · ${homeEntries.length} 项` : "万能入口",
                Icon: Sparkles,
                active: !searchOpen && activePage === "home",
                hasStatusDot: homeEntries.length > 0,
                onClick: () => {
                  closeSearch();
                  setActivePage("home");
                },
              },
              {
                key: "search",
                label: "搜索工具",
                tooltip: `搜索工具 (${shortcutHint})`,
                Icon: Search,
                active: searchOpen,
                hasStatusDot: false,
                onClick: () => setSearchOpen((prev) => !prev),
              },
              {
                key: "settings",
                label: "设置",
                tooltip: "设置",
                Icon: Settings,
                active: !searchOpen && activePage === "settings",
                hasStatusDot: false,
                onClick: () => {
                  closeSearch();
                  setActivePage("settings");
                },
              },
              {
                key: "tasks",
                label: "处理台",
                tooltip: runningCount > 0 ? `处理台 · ${runningCount} 项运行中` : "处理台",
                Icon: ListChecks,
                active: !searchOpen && activePage === "tasks",
                hasStatusDot: false,
                showRunningSpinner: runningCount > 0,
                onClick: () => {
                  closeSearch();
                  setActivePage("tasks");
                },
              },
            ] as const
          ).map(({ key, label, tooltip, Icon, active, hasStatusDot, onClick, ...rest }) => {
            const showRunningSpinner = "showRunningSpinner" in rest && rest.showRunningSpinner;
            return (
              <Tooltip key={key}>
                <TooltipTrigger
                  type="button"
                  aria-label={label}
                  aria-current={active ? "page" : undefined}
                  aria-expanded={key === "search" ? searchOpen : undefined}
                  onClick={onClick}
                  className={cn(
                    "relative inline-flex size-8 shrink-0 cursor-pointer items-center justify-center rounded-full transition-colors duration-150 outline-none focus-visible:ring-2 focus-visible:ring-[var(--primary)]/45",
                    active
                      ? "bg-[var(--pill)] text-white shadow-[0_1px_3px_rgba(0,0,0,0.16)] hover:bg-[var(--pill-hover)]"
                      : "text-[var(--muted-foreground)] hover:bg-[color-mix(in_srgb,var(--foreground)_9%,transparent)] hover:text-[var(--foreground)] active:bg-[color-mix(in_srgb,var(--foreground)_14%,transparent)]",
                  )}
                >
                  {showRunningSpinner ? (
                    <TasksRunningBadgeIcon count={runningCount} active={active} />
                  ) : (
                    <Icon className="h-[15px] w-[15px] shrink-0" />
                  )}
                  {hasStatusDot && (
                    <span
                      aria-hidden="true"
                      className="pointer-events-none absolute top-[1px] right-[1px] size-[7px] rounded-full bg-[var(--success)] ring-2 ring-[var(--rail)]"
                    />
                  )}
                </TooltipTrigger>
                <TooltipPopup side="top" sideOffset={8}>
                  {tooltip}
                </TooltipPopup>
              </Tooltip>
            );
          })}
        </div>
      </TooltipProvider>

      {/* 快速搜索工具命令面板（支持中文 / 拼音 / 扩展名秒搜与键盘上下回车直达） */}
      {searchOpen &&
        isBrowser() &&
        createPortal(
          <div
            role="dialog"
            aria-modal="true"
            aria-label="搜索工具"
            onMouseDown={(event) => {
              if (event.target === event.currentTarget) {
                closeSearch();
              }
            }}
            className="fixed inset-0 z-50 flex items-start justify-center bg-black/25 px-4 pt-[12vh] backdrop-blur-[2px]"
          >
            <div className="animate-popover-in flex w-full max-w-[440px] flex-col overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[var(--shadow-popup)]">
              {/* 搜索输入顶栏 */}
              <div className="flex items-center gap-2.5 border-b border-[var(--border)] px-3.5 py-2.5">
                <Search className="h-4 w-4 shrink-0 text-[var(--muted-foreground)]" />
                <input
                  ref={searchInputRef}
                  type="text"
                  value={searchQuery}
                  onChange={(event) => setSearchQuery(event.target.value)}
                  onKeyDown={(event) => {
                    if (event.key === "Escape") {
                      event.preventDefault();
                      closeSearch();
                    } else if (event.key === "ArrowDown") {
                      event.preventDefault();
                      if (matchedTools.length > 0) {
                        setHighlightedIdx((prev) => (prev + 1) % matchedTools.length);
                      }
                    } else if (event.key === "ArrowUp") {
                      event.preventDefault();
                      if (matchedTools.length > 0) {
                        setHighlightedIdx(
                          (prev) => (prev - 1 + matchedTools.length) % matchedTools.length,
                        );
                      }
                    } else if (event.key === "Enter") {
                      event.preventDefault();
                      const picked = defaultTo(matchedTools[highlightedIdx], matchedTools[0]);
                      if (picked) {
                        handleSelectTool(
                          picked.id,
                          picked.groupTitle === "全局" ? undefined : picked.groupTitle,
                        );
                      }
                    }
                  }}
                  placeholder="搜索工具（支持中文、拼音或扩展名）…"
                  aria-label="搜索工具"
                  className="h-6 min-w-0 flex-1 bg-transparent text-[13px] text-[var(--foreground)] placeholder:text-[var(--muted-foreground)]/75 focus:outline-none"
                />
                {searchQuery ? (
                  <button
                    type="button"
                    onClick={() => {
                      setSearchQuery("");
                      searchInputRef.current?.focus();
                    }}
                    aria-label="清空搜索"
                    className="inline-flex size-5 cursor-pointer items-center justify-center rounded-full text-[var(--muted-foreground)] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]"
                  >
                    <X className="h-3.5 w-3.5" />
                  </button>
                ) : (
                  <kbd className="rounded border border-[var(--border)] bg-[var(--bg)] px-1.5 py-0.5 text-[10.5px] text-[var(--muted-foreground)]">
                    ESC
                  </kbd>
                )}
              </div>

              {/* 匹配结果清单：沿用全站统一的主题色高亮 + 右侧对号 */}
              <div className="max-h-[340px] overflow-y-auto p-1.5">
                {matchedTools.length === 0 ? (
                  <div className="px-3 py-8 text-center text-[12.5px] text-[var(--muted-foreground)]">
                    没有匹配的工具
                  </div>
                ) : (
                  matchedTools.map((entry, idx) => {
                    const Icon = defaultTo(PAGE_ICONS[entry.id], Sparkles);
                    const isHighlighted = idx === highlightedIdx;
                    const isCurrent = activePage === entry.id;
                    return (
                      <button
                        key={entry.id}
                        ref={(el) => {
                          itemRefs.current[idx] = el;
                        }}
                        type="button"
                        onMouseEnter={() => setHighlightedIdx(idx)}
                        onClick={() =>
                          handleSelectTool(
                            entry.id,
                            entry.groupTitle === "全局" ? undefined : entry.groupTitle,
                          )
                        }
                        className={cn(
                          "flex w-full cursor-pointer items-center justify-between gap-3 rounded-lg px-2.5 py-2 text-left text-[12.5px] transition-colors select-none outline-none",
                          isHighlighted
                            ? "bg-[var(--primary)] text-[var(--primary-foreground)]"
                            : "text-[var(--foreground)]",
                          isCurrent && "font-medium",
                        )}
                      >
                        <span className="flex min-w-0 flex-1 items-center gap-2.5">
                          <Icon
                            className={cn(
                              "h-4 w-4 shrink-0 transition-colors",
                              isHighlighted
                                ? "text-[var(--primary-foreground)]"
                                : "text-[var(--muted-foreground)]",
                            )}
                          />
                          <span className="truncate">{entry.label}</span>
                        </span>
                        <span className="flex shrink-0 items-center gap-2">
                          <span
                            className={cn(
                              "text-[11px] transition-colors",
                              isHighlighted
                                ? "text-[var(--primary-foreground)]/82"
                                : "text-[var(--muted-foreground)]",
                            )}
                          >
                            {entry.groupTitle}
                          </span>
                          <span className="flex size-3.5 shrink-0 items-center justify-center">
                            {isCurrent && (
                              <Check
                                className={cn(
                                  "size-3.5 stroke-[2.4]",
                                  isHighlighted
                                    ? "text-[var(--primary-foreground)]"
                                    : "text-[var(--primary)]",
                                )}
                              />
                            )}
                          </span>
                        </span>
                      </button>
                    );
                  })
                )}
              </div>
            </div>
          </div>,
          document.body,
        )}
    </aside>
  );
}
