import { useAtomValue } from "jotai";
import { ArrowRight, Sparkles } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { Button } from "@/components/ui/Button";
import { FileListCard } from "@/components/ui/FileListCard";
import { FilePickActions } from "@/components/ui/FilePickActions";
import { PageContainer } from "@/components/ui/PageContainer";
import { EmptyDropHero, SingleFileCard } from "@/components/ui/SettingRow";
import { useApp } from "@/context/AppContext";
import { pickFiles, suggestForPaths } from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { humanSize } from "@/lib/format";
import { PAGE_ICONS } from "@/lib/pageIcons";
import {
  buildSmartSuggestionPlan,
  QUICK_START_NO_FILE_TOOLS,
  type SmartSuggestionItem,
  type SmartSuggestionPlan,
} from "@/lib/smartSuggest";
import { contentAlignAtom } from "@/store/preferences";
import { defaultTo } from "es-toolkit/compat";

export function HomePage() {
  const contentAlign = useAtomValue(contentAlignAtom);
  const {
    homeEntries,
    ingestHomePaths,
    removeHomeEntry,
    clearHomeEntries,
    handoffPathsToPage,
    setActivePage,
  } = useApp();

  const handlePickFiles = async (mode: "replace" | "append") => {
    const picked = await pickFiles({
      title: mode === "append" ? "继续添加文件" : "选择任意文件",
      multiple: true,
      directory: false,
    });
    if (picked.length > 0) {
      await ingestHomePaths(picked, mode);
    }
  };

  const handlePickFolders = async (mode: "replace" | "append") => {
    const picked = await pickFiles({
      title: mode === "append" ? "继续添加文件夹" : "选择文件夹",
      multiple: true,
      directory: true,
    });
    if (picked.length > 0) {
      await ingestHomePaths(picked, mode);
    }
  };

  const allPaths = useMemo(() => homeEntries.map((entry) => entry.path), [homeEntries]);
  const fallbackPlan = useMemo(
    () => (homeEntries.length > 0 ? buildSmartSuggestionPlan(homeEntries) : null),
    [homeEntries],
  );
  const [enginePlanState, setEnginePlanState] = useState<{
    signature: string;
    plan: SmartSuggestionPlan;
  } | null>(null);
  const pathSignature = useMemo(() => allPaths.join("\0"), [allPaths]);

  // 经 Rust 引擎 `zpack suggest` 获取权威推荐（含文件头魔数嗅探，与系统右键菜单同源）
  useEffect(() => {
    if (allPaths.length === 0) {
      return;
    }
    let cancelled = false;
    void suggestForPaths(allPaths).then((resolved) => {
      if (!cancelled && resolved) {
        setEnginePlanState({ signature: pathSignature, plan: resolved });
      }
    });
    return () => {
      cancelled = true;
    };
  }, [allPaths, pathSignature]);

  const plan =
    enginePlanState && enginePlanState.signature === pathSignature
      ? enginePlanState.plan
      : fallbackPlan;
  const totalBytes = useMemo(
    () => homeEntries.reduce((sum, entry) => sum + (defaultTo(entry.size, 0)), 0),
    [homeEntries],
  );
  const anySizing = homeEntries.some((entry) => entry.sizing);

  const handleTriggerSuggestion = (item: SmartSuggestionItem) => {
    void handoffPathsToPage(item.pageId, allPaths, { hashMode: item.hashMode });
  };

  if (homeEntries.length === 0 || !plan) {
    const centered = contentAlign === "center";
    return (
      <EmptyDropHero
        title="拖入任意文件或文件夹"
        description="自动识别压缩包、视频、音频、图片、PDF、Office 文档与电子书，下方即刻推荐可用工具"
        fileLabel="选择文件…"
        folderLabel="选择文件夹…"
        onPickFiles={() => handlePickFiles("replace")}
        onPickFolders={() => handlePickFolders("replace")}
        footer={
          <div className="border-t border-[var(--border)]/70 pt-5">
            <div
              className={cn(
                "mb-2.5 text-[11.5px] text-[var(--muted-foreground)]",
                centered ? "text-center" : "text-left",
              )}
            >
              无需文件 · 快捷起步
            </div>
            <div className={cn("flex flex-wrap gap-1.5", centered && "justify-center")}>
              {QUICK_START_NO_FILE_TOOLS.map((item) => {
                const Icon = PAGE_ICONS[item.pageId];
                return (
                  <button
                    key={item.pageId}
                    type="button"
                    title={item.description}
                    onClick={() => setActivePage(item.pageId)}
                    className="inline-flex h-8 cursor-pointer items-center gap-1.5 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 text-[12px] text-[var(--foreground)] transition-colors hover:border-[var(--primary)]/70 hover:text-[var(--primary)]"
                  >
                    <Icon className="h-3.5 w-3.5 text-[var(--muted-foreground)]" />
                    <span>{item.title}</span>
                  </button>
                );
              })}
            </div>
          </div>
        }
      />
    );
  }

  const singleFile = homeEntries.length === 1 && !homeEntries[0].isDir ? homeEntries[0] : null;

  return (
    <PageContainer size="lg" className="pb-10">
      {/* 顶部已载入概要与操作条 */}
      <div className="flex flex-wrap items-center justify-between gap-2 pt-1 pb-1">
        <div className="flex flex-wrap items-center gap-2">
          <span className="inline-flex items-center gap-1.5 rounded-full bg-[color-mix(in_srgb,var(--primary)_11%,transparent)] px-2.5 py-0.5 text-[12px] font-medium text-[var(--primary)]">
            <Sparkles className="h-3 w-3" />
            {plan.kindLabel}
          </span>
          <span className="text-[12.5px] text-[var(--muted-foreground)]">
            共{" "}
            <span className="font-medium text-[var(--foreground)] tabular-nums">
              {homeEntries.length}
            </span>{" "}
            项 ·{" "}
            <span className="font-mono text-[var(--foreground)] tabular-nums">
              {anySizing ? "计算中…" : humanSize(totalBytes)}
            </span>
          </span>
          <span className="hidden text-[11.5px] text-[var(--muted-foreground)]/80 sm:inline">
            · 拖入新文件可自动切换推荐
          </span>
        </div>

        <div className="flex items-center gap-1.5">
          <FilePickActions
            size="sm"
            fileLabel="继续添加…"
            folderLabel="加文件夹…"
            onPickFiles={() => handlePickFiles("append")}
            onPickFolders={() => handlePickFolders("append")}
          />
          <Button variant="ghost" size="sm" onClick={clearHomeEntries}>
            清空
          </Button>
        </div>
      </div>

      {/* 文件清单 */}
      <div className="mt-3">
        {singleFile ? (
          <SingleFileCard
            path={singleFile.path}
            sizeBytes={singleFile.size}
            onClear={clearHomeEntries}
          />
        ) : (
          <FileListCard entries={homeEntries} onRemove={removeHomeEntry} />
        )}
      </div>

      {/* 主推荐卡片区 */}
      <section className="mt-6">
        <div className="mb-3 flex flex-wrap items-baseline justify-between gap-2">
          <h2 className="text-[13.5px] font-semibold text-[var(--foreground)]">推荐操作</h2>
          <span className="text-[12px] text-[var(--muted-foreground)]">{plan.headline}</span>
        </div>

        <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
          {plan.primary.map((item) => {
            const Icon = PAGE_ICONS[item.pageId];
            return (
              <button
                key={`${item.pageId}:${defaultTo(item.hashMode, "")}`}
                type="button"
                onClick={() => handleTriggerSuggestion(item)}
                className="group flex cursor-pointer items-center gap-3 rounded-xl border border-[var(--border)] bg-[var(--surface)] px-3.5 py-3 text-left shadow-[0_1px_2px_rgba(15,23,42,0.03)] transition-all duration-120 hover:border-[var(--primary)]/75 hover:bg-[color-mix(in_srgb,var(--primary)_4%,var(--surface))]"
              >
                <span className="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg bg-[color-mix(in_srgb,var(--primary)_11%,transparent)] text-[var(--primary)] transition-colors group-hover:bg-[var(--primary)] group-hover:text-white">
                  <Icon className="h-[17px] w-[17px]" />
                </span>
                <div className="min-w-0 flex-1">
                  <div className="flex items-center gap-1.5">
                    <span className="truncate text-[13.5px] font-semibold text-[var(--foreground)]">
                      {item.title}
                    </span>
                    {item.badge && (
                      <span className="shrink-0 rounded-full bg-[color-mix(in_srgb,var(--primary)_12%,transparent)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--primary)]">
                        {item.badge}
                      </span>
                    )}
                  </div>
                  <div className="mt-0.5 truncate text-[12px] text-[var(--muted-foreground)]">
                    {item.description}
                  </div>
                </div>
                <ArrowRight className="h-4 w-4 shrink-0 text-[var(--muted-foreground)]/60 transition-transform duration-120 group-hover:translate-x-0.5 group-hover:text-[var(--primary)]" />
              </button>
            );
          })}
        </div>
      </section>

      {/* 更多同类专项工具 */}
      {plan.more.length > 0 && (
        <section className="mt-5">
          <div className="mb-2 text-[12px] font-medium text-[var(--muted-foreground)]">
            更多可用工具
          </div>
          <div className="flex flex-wrap gap-1.5">
            {plan.more.map((item) => {
              const Icon = PAGE_ICONS[item.pageId];
              return (
                <button
                  key={`${item.pageId}:${defaultTo(item.hashMode, "")}`}
                  type="button"
                  title={item.description}
                  onClick={() => handleTriggerSuggestion(item)}
                  className="inline-flex h-8 cursor-pointer items-center gap-1.5 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2.5 text-[12px] text-[var(--foreground)] transition-colors hover:border-[var(--primary)]/70 hover:bg-[color-mix(in_srgb,var(--primary)_5%,var(--surface))] hover:text-[var(--primary)]"
                >
                  <Icon className="h-3.5 w-3.5 text-[var(--muted-foreground)]" />
                  <span>{item.title}</span>
                </button>
              );
            })}
          </div>
        </section>
      )}

      {/* 通用操作 */}
      {plan.universal.length > 0 && (
        <section className="mt-5 border-t border-[var(--border)]/70 pt-4">
          <div className="mb-2 text-[12px] font-medium text-[var(--muted-foreground)]">
            通用操作
          </div>
          <div className="flex flex-wrap gap-1.5">
            {plan.universal.map((item) => {
              const Icon = PAGE_ICONS[item.pageId];
              return (
                <button
                  key={`${item.pageId}:${defaultTo(item.hashMode, "")}`}
                  type="button"
                  title={item.description}
                  onClick={() => handleTriggerSuggestion(item)}
                  className="inline-flex h-7.5 cursor-pointer items-center gap-1.5 rounded-lg border border-[var(--border)]/80 bg-[var(--surface)]/75 px-2.5 text-[12px] text-[var(--muted-foreground)] transition-colors hover:border-[var(--border-strong)] hover:bg-[var(--surface)] hover:text-[var(--foreground)]"
                >
                  <Icon className="h-3.5 w-3.5" />
                  <span>{item.title}</span>
                </button>
              );
            })}
          </div>
        </section>
      )}
    </PageContainer>
  );
}
