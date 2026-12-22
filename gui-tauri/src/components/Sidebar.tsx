import { useAtom } from "jotai";
import { Activity, ChevronRight, Search, Settings, Sparkles, X } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { BrandLogo } from "@/components/ui/BrandLogo";
import { useApp } from "@/context/AppContext";
import { toggleMaximizeWindow } from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { PAGE_ICONS } from "@/lib/pageIcons";
import { sidebarCollapsedGroupsAtom } from "@/store/preferences";
import { NAV_GROUPS, type NavItemSpec, type PageId } from "@/types/app";

function matchesSearchTokens(groupTitle: string, item: NavItemSpec, tokens: string[]): boolean {
  if (tokens.length === 0) {
    return true;
  }
  const haystack = `${groupTitle} ${item.label} ${item.keywords ?? ""} ${item.cliHint ?? ""}`.toLowerCase();
  return tokens.every((token) => haystack.includes(token));
}

export function Sidebar() {
  const { activePage, setActivePage, homeEntries, runningCount, engineInfo } = useApp();
  const [collapsedGroups, setCollapsedGroups] = useAtom(sidebarCollapsedGroupsAtom);
  const [searchQuery, setSearchQuery] = useState("");
  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const isMac = engineInfo?.os === "macos";

  // Ctrl+K / Cmd+K 快速聚焦侧栏工具搜索
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "k") {
        event.preventDefault();
        searchInputRef.current?.focus();
        searchInputRef.current?.select();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  const searchTokens = useMemo(
    () =>
      searchQuery
        .trim()
        .toLowerCase()
        .split(/\s+/)
        .filter(Boolean),
    [searchQuery],
  );
  const isSearching = searchTokens.length > 0;

  const filteredGroups = useMemo(() => {
    if (!isSearching) {
      return NAV_GROUPS;
    }
    return NAV_GROUPS.map((group) => ({
      ...group,
      items: group.items.filter((item) => matchesSearchTokens(group.title, item, searchTokens)),
    })).filter((group) => group.items.length > 0);
  }, [isSearching, searchTokens]);

  const toggleGroup = (title: string) => {
    setCollapsedGroups((prev) =>
      prev.includes(title) ? prev.filter((name) => name !== title) : [...prev, title],
    );
  };

  const handleSelectItem = (pageId: PageId, groupTitle: string) => {
    setActivePage(pageId);
    if (isSearching && collapsedGroups.includes(groupTitle)) {
      setCollapsedGroups((prev) => prev.filter((name) => name !== groupTitle));
    }
  };

  return (
    <aside className="flex h-full w-[164px] shrink-0 select-none flex-col border-r border-[var(--border)] bg-[var(--rail)]">
      {/* 沉浸式顶区品牌行：整条可拖拽窗口，双击切换最大化；上下与搜索框保持对称间距 */}
      <div
        data-tauri-drag-region
        onDoubleClick={() => void toggleMaximizeWindow()}
        className={cn(
          "flex shrink-0 items-center gap-2 px-[18px]",
          isMac ? "pt-8 pb-3" : "py-3",
        )}
      >
        <BrandLogo className="pointer-events-none h-[17px] w-[17px]" />
        <span className="cap-trim pointer-events-none text-[14px] leading-none font-bold tracking-[0.04em] text-[var(--primary)]">
          ZPACK
        </span>
      </div>

      {/* 极简工具搜索框（支持中文 / 拼音 / 扩展名秒搜，Ctrl+K 聚焦，回车直达首项） */}
      <div className="shrink-0 px-2 pb-2">
        <div className="relative flex items-center">
          <Search className="pointer-events-none absolute left-2 h-3.5 w-3.5 text-[var(--muted-foreground)]" />
          <input
            ref={searchInputRef}
            type="text"
            value={searchQuery}
            onChange={(event) => setSearchQuery(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Escape") {
                setSearchQuery("");
                searchInputRef.current?.blur();
              } else if (event.key === "Enter" && filteredGroups.length > 0) {
                const firstGroup = filteredGroups[0];
                const firstItem = firstGroup.items[0];
                if (firstItem) {
                  handleSelectItem(firstItem.id, firstGroup.title);
                  setSearchQuery("");
                  searchInputRef.current?.blur();
                }
              }
            }}
            placeholder="搜索工具…"
            aria-label="搜索工具"
            className="h-[28px] w-full rounded-lg border border-[var(--border)]/80 bg-[var(--surface)]/85 pr-6 pl-7 text-[12px] text-[var(--foreground)] placeholder:text-[var(--muted-foreground)]/80 focus:border-[var(--primary)] focus:bg-[var(--surface)] focus:outline-none"
          />
          {searchQuery && (
            <button
              type="button"
              onClick={() => {
                setSearchQuery("");
                searchInputRef.current?.focus();
              }}
              title="清空搜索"
              className="absolute right-1.5 flex h-4 w-4 cursor-pointer items-center justify-center rounded text-[var(--muted-foreground)] hover:text-[var(--foreground)]"
            >
              <X className="h-3 w-3" />
            </button>
          )}
        </div>
      </div>

      {/* 可滚动分组导航 + 设置 */}
      <nav className="flex-1 overflow-y-auto px-2 pb-2">
        {filteredGroups.length === 0 ? (
          <div className="px-2.5 py-6 text-center text-[11.5px] text-[var(--muted-foreground)]">
            没有匹配的工具
          </div>
        ) : (
          filteredGroups.map((group, groupIdx) => {
            const collapsed = !isSearching && collapsedGroups.includes(group.title);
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
                      const Icon = PAGE_ICONS[item.id];
                      const selected = activePage === item.id;
                      return (
                        <button
                          key={item.id}
                          type="button"
                          onClick={() => handleSelectItem(item.id, group.title)}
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
          })
        )}

        {/* 独立一项：设置（不归分组，随列表滚动） */}
        {!isSearching && (
          <div className="mt-3.5 border-t border-[var(--border)]/80 pt-2.5">
            <button
              type="button"
              onClick={() => setActivePage("settings")}
              className={cn(
                "flex h-[30px] w-full items-center gap-2 rounded-lg px-2.5 text-[12.5px] transition-colors duration-120",
                activePage === "settings"
                  ? "bg-[var(--pill)] font-medium text-white shadow-[0_1px_2px_rgba(0,0,0,0.12)] hover:bg-[var(--pill-hover)]"
                  : "text-[var(--foreground)] hover:bg-[var(--rail-hover)] active:bg-[var(--rail-pressed)]",
              )}
            >
              <Settings
                className={cn(
                  "h-[14px] w-[14px] shrink-0",
                  activePage === "settings" ? "text-white" : "text-[var(--muted-foreground)]",
                )}
              />
              <span>设置</span>
            </button>
          </div>
        )}
      </nav>

      {/* 底部功能区：万能入口与处理台 */}
      <div className="shrink-0 space-y-0.5 border-t border-[var(--border)] bg-[var(--rail)] px-2 pt-2 pb-2">
        <button
          type="button"
          onClick={() => setActivePage("home")}
          className={cn(
            "flex h-8 w-full items-center gap-2 rounded-lg px-2.5 text-[12.5px] transition-colors duration-120",
            activePage === "home"
              ? "bg-[var(--pill)] font-medium text-white shadow-[0_1px_2px_rgba(0,0,0,0.12)] hover:bg-[var(--pill-hover)]"
              : "text-[var(--foreground)] hover:bg-[var(--rail-hover)] active:bg-[var(--rail-pressed)]",
          )}
        >
          <Sparkles
            className={cn(
              "h-[14px] w-[14px] shrink-0",
              activePage === "home" ? "text-white" : "text-[var(--muted-foreground)]",
            )}
          />
          <span className="truncate">万能入口</span>
          {homeEntries.length > 0 && (
            <span
              className={cn(
                "ml-auto inline-flex h-4 min-w-4 items-center justify-center rounded-full px-1 font-mono text-[10px] font-semibold tabular-nums",
                activePage === "home"
                  ? "bg-white/25 text-white"
                  : "bg-[var(--surface-hover)] text-[var(--muted-foreground)]",
              )}
            >
              {homeEntries.length}
            </span>
          )}
        </button>

        <button
          type="button"
          onClick={() => setActivePage("tasks")}
          className={cn(
            "flex h-8 w-full items-center gap-2 rounded-lg px-2.5 text-[12.5px] transition-colors duration-120",
            activePage === "tasks"
              ? "bg-[var(--pill)] font-medium text-white shadow-[0_1px_2px_rgba(0,0,0,0.12)] hover:bg-[var(--pill-hover)]"
              : "text-[var(--foreground)] hover:bg-[var(--rail-hover)] active:bg-[var(--rail-pressed)]",
          )}
        >
          <Activity
            className={cn(
              "h-[14px] w-[14px] shrink-0",
              activePage === "tasks" ? "text-white" : "text-[var(--muted-foreground)]",
            )}
          />
          <span>处理台</span>
          {runningCount > 0 && (
            <span
              className={cn(
                "ml-auto inline-flex h-4.5 min-w-4.5 items-center justify-center rounded-full px-1 font-mono text-[10.5px] font-semibold tabular-nums",
                activePage === "tasks"
                  ? "bg-white/25 text-white"
                  : "bg-[var(--primary)] text-white",
              )}
            >
              {runningCount}
            </span>
          )}
        </button>
      </div>
    </aside>
  );
}
