import {
  ArrowLeftRight,
  ChevronLeft,
  ChevronRight,
  Eye,
  EyeOff,
  Gauge,
  Loader2,
  Lock,
  Search,
  ShieldCheck,
  X,
} from "lucide-react";
import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { ArtIcon } from "@/components/ui/ArtIcon";
import { Button } from "@/components/ui/Button";
import { FilePickActions } from "@/components/ui/FilePickActions";
import { PageContainer } from "@/components/ui/PageContainer";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { EmptyDropHero } from "@/components/ui/SettingRow";
import { useApp } from "@/context/AppContext";
import {
  ARCHIVE_FAILURES_SHOWN,
  ARCHIVE_FILTER_THRESHOLD,
  ARCHIVE_PAGE_SIZE,
  buildPaginationTokens,
  filterArchiveEntries,
  formatArchiveEntryLabel,
  formatArchiveEntrySize,
  formatListingSummary,
  formatUnshownFailures,
  listingHasNoEntries,
  listingNeedsPassword,
  paginateArchiveEntries,
} from "@/lib/archiveSpec";
import { computeSuffixedOutput, pickFiles, resolveParentDir } from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { displayLeafName, humanSize } from "@/lib/format";
import { COMPRESS_FORMATS, type CompressFormat } from "@/types/app";
import { isNull, isNumber } from "es-toolkit/predicate";

/** 开放式两列设置行（与压缩台保持统一视觉节奏） */
function ArchiveSettingRow({
  label,
  hint,
  hintHighlight = false,
  children,
}: {
  label: string;
  hint: string;
  hintHighlight?: boolean;
  children: ReactNode;
}) {
  return (
    <div className="flex flex-col gap-1.5 py-2 sm:flex-row sm:items-center sm:gap-3">
      <div className="w-full shrink-0 sm:w-[96px]">
        <div className="text-[13px] font-medium text-[var(--foreground)]">{label}</div>
        <div
          className={cn(
            "mt-0.5 text-[11.5px] leading-snug",
            hintHighlight ? "font-medium text-[var(--primary)]" : "text-[var(--muted-foreground)]",
          )}
        >
          {hint}
        </div>
      </div>
      <div className="min-w-0 flex-1">{children}</div>
    </div>
  );
}

/** 归档浏览：不解压看内容清单（支持分页与即时筛选）、密码解锁加密头、逐条校验完整性并可一键转交解压台 */
export function ArchiveBrowsePage() {
  const {
    archiveState,
    setArchiveState,
    selectArchiveBrowsePaths,
    updateArchiveBrowsePassword,
    relistArchiveBrowse,
    runArchiveBrowseCheck,
    clearArchiveBrowse,
    handoffArchiveToExtract,
    launchTask,
    pushToast,
  } = useApp();
  const [showPassword, setShowPassword] = useState(false);
  const [convertFormat, setConvertFormat] = useState<CompressFormat>(".7z");
  const [converting, setConverting] = useState(false);
  const [currentPage, setCurrentPage] = useState(1);
  const [jumpInput, setJumpInput] = useState("");
  const listScrollRef = useRef<HTMLUListElement | null>(null);

  // 切换归档或修改筛选词时回到第 1 页
  useEffect(() => {
    setCurrentPage(1);
    setJumpInput("");
  }, [archiveState.archivePath, archiveState.query]);

  const handleSelectPage = (targetPage: number) => {
    setCurrentPage(targetPage);
    setJumpInput("");
    listScrollRef.current?.scrollTo({ top: 0 });
  };

  const handleConvertArchive = async () => {
    if (!archiveState.archivePath || converting) return;
    setConverting(true);
    try {
      const outputPath = await computeSuffixedOutput(
        archiveState.archivePath,
        convertFormat,
        "",
      );
      if (!outputPath) {
        pushToast("error", "无法推导转换输出路径");
        return;
      }
      const args = ["convert", archiveState.archivePath, outputPath];
      if (archiveState.password) {
        args.push("--password", archiveState.password);
      }
      const folder = await resolveParentDir(outputPath);
      await launchTask({
        title: displayLeafName(outputPath),
        verb: "归档转换",
        summarizeKind: "archive-convert",
        summaryHint: `转为 ${convertFormat.slice(1).toUpperCase()}`,
        args,
        workingDir: folder,
        folder,
        product: outputPath,
      });
    } finally {
      setConverting(false);
    }
  };

  const handleBenchArchive = async () => {
    if (!archiveState.archivePath) return;
    const folder = await resolveParentDir(archiveState.archivePath);
    await launchTask({
      title: `${displayLeafName(archiveState.archivePath)} 压测`,
      verb: "归档压测",
      summarizeKind: "generic",
      args: ["bench", archiveState.archivePath],
      workingDir: folder,
      folder,
    });
  };

  const handleBrowse = async () => {
    const picked = await pickFiles({
      title: "选择归档文件",
      multiple: false,
      directory: false,
    });
    if (picked.length > 0) {
      await selectArchiveBrowsePaths(picked);
    }
  };

  const listing = archiveState.listing;
  const needsPassword = listingNeedsPassword(listing);
  const showPasswordField = needsPassword || archiveState.password.length > 0;
  const hasRealListingError = Boolean(listing && listing.error && !listingHasNoEntries(listing));
  const check = archiveState.check;
  const checkRunning = check.status === "running";

  const matchedEntries = useMemo(() => {
    if (!listing || listing.error) {
      return null;
    }
    return filterArchiveEntries(listing.entries, archiveState.query);
  }, [listing, archiveState.query]);

  const paginated = useMemo(() => {
    if (!matchedEntries) {
      return null;
    }
    return paginateArchiveEntries(matchedEntries, currentPage, ARCHIVE_PAGE_SIZE);
  }, [matchedEntries, currentPage]);

  const pageTokens = useMemo(
    () => (paginated ? buildPaginationTokens(paginated.page, paginated.totalPages) : []),
    [paginated],
  );

  // 空态：跟随全局内容对齐设置
  if (!archiveState.archivePath) {
    return (
      <EmptyDropHero
        title="拖入归档查看内容"
        description="不解压看清单、逐条校验完整性：ZIP · 7Z · RAR · TAR 系 · ISO · CAB · WIM"
        fileLabel="选择归档…"
        onPickFiles={handleBrowse}
      />
    );
  }

  const sizeSlotLabel =
    archiveState.volumes > 1
      ? `共 ${archiveState.volumes} 卷`
      : !isNull(archiveState.archiveSize)
        ? humanSize(archiveState.archiveSize)
        : "—";

  const totalEntryCount = listing && !listing.error ? listing.entries.length : 0;
  const showFilterInput = totalEntryCount > ARCHIVE_FILTER_THRESHOLD;
  const trimmedQuery = archiveState.query.trim();
  const listHeaderText = paginated
    ? trimmedQuery.length > 0
      ? `内容清单 · ${paginated.matching} / ${totalEntryCount} 条`
      : `内容清单 · ${totalEntryCount} 条`
    : "";
  const unshownFailures =
    check.status === "failed" ? formatUnshownFailures(check.failures) : null;

  const commitJumpInput = () => {
    if (!paginated) return;
    const parsed = Number.parseInt(jumpInput.trim(), 10);
    if (Number.isFinite(parsed) && parsed >= 1 && parsed <= paginated.totalPages) {
      handleSelectPage(parsed);
    } else {
      setJumpInput("");
    }
  };

  return (
    <PageContainer size="md">
      {/* 顶栏：左侧完整状态句，右侧独立操作钮（不断句、不跨按钮拼句子） */}
      <div className="flex flex-wrap items-center justify-between gap-2 pt-1 pb-1">
        <div className="flex min-w-0 items-baseline gap-2">
          <span className="text-[13px] font-medium text-[var(--foreground)]">当前归档</span>
          <span className="text-[12px] text-[var(--muted-foreground)]">拖入文件可替换</span>
        </div>
        <FilePickActions
          size="sm"
          fileLabel="更换归档…"
          onPickFiles={handleBrowse}
          className="shrink-0"
        />
      </div>

      {/* 单行归档卡：蓝纸文件图钉 + 完整路径 + 右尾体积/卷数槽（hover 淡换红底移出徽章） */}
      <div className="mt-3 overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_1px_2px_rgba(15,23,42,0.03)]">
        <div className="group relative flex items-center gap-2.5 px-3 py-2.5 transition-colors duration-100 hover:bg-[var(--surface-hover)]/70">
          <ArtIcon kind="file" className="h-[16px] w-[16px]" />
          <div className="min-w-0 flex-1 select-text break-all font-mono text-[12px] leading-relaxed text-[var(--foreground)]">
            {archiveState.archivePath}
          </div>
          <div className="relative flex h-6 min-w-[68px] shrink-0 items-center justify-end">
            <span className="font-mono text-[12px] tabular-nums text-[var(--muted-foreground)] transition-opacity duration-120 group-hover:opacity-0">
              {sizeSlotLabel}
            </span>
            <button
              type="button"
              onClick={clearArchiveBrowse}
              aria-label="清除选定归档"
              title="清除"
              className="absolute right-0 flex h-6 w-6 translate-x-1 items-center justify-center rounded-md opacity-0 transition-all duration-120 group-hover:translate-x-0 group-hover:opacity-100 hover:scale-125 active:translate-y-[1px]"
            >
              <ArtIcon kind="remove-badge" className="h-[15px] w-[15px]" />
            </button>
          </div>
        </div>
      </div>

      {/* 体检摘要行 */}
      <div className="mt-2.5 flex items-center gap-2 text-[13px] leading-relaxed">
        {archiveState.listingLoading && !listing ? (
          <>
            <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin text-[var(--primary)]" />
            <span className="text-[var(--muted-foreground)]">读取中…</span>
          </>
        ) : listing ? (
          <>
            {archiveState.listingLoading && (
              <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin text-[var(--primary)]" />
            )}
            <span
              className={cn(
                "break-words",
                hasRealListingError ? "text-[var(--danger)]" : "text-[var(--muted-foreground)]",
              )}
            >
              {formatListingSummary(listing)}
            </span>
          </>
        ) : null}
      </div>

      {/* 完整性校验行：「校验归档」+ 实时结论 */}
      <div className="mt-2.5 flex flex-wrap items-center gap-2.5">
        <button
          type="button"
          disabled={checkRunning}
          onClick={() => void runArchiveBrowseCheck()}
          className={cn(
            "inline-flex h-[28px] shrink-0 items-center gap-1.5 rounded-lg border border-[var(--border-strong)] bg-[var(--surface)] px-2.5 text-[12.5px] font-medium transition-colors duration-120",
            checkRunning
              ? "cursor-default text-[var(--muted-foreground)]"
              : "cursor-pointer text-[var(--foreground)] hover:bg-[var(--surface-hover)] active:translate-y-[0.5px]",
          )}
        >
          {checkRunning ? (
            <Loader2 className="h-3.5 w-3.5 animate-spin text-[var(--primary)]" />
          ) : (
            <ShieldCheck className="h-3.5 w-3.5 text-[var(--primary)]" />
          )}
          校验归档
        </button>

        {check.status === "running" && (
          <span className="text-[12.5px] text-[var(--muted-foreground)]">校验中…</span>
        )}
        {check.status === "passed" && (
          <span className="inline-flex min-w-0 items-center gap-1.5 text-[12.5px] font-medium text-[var(--success)]">
            <ArtIcon kind="done" className="h-[15px] w-[15px]" />
            <span>全部通过 · {check.testedEntries} 条目</span>
          </span>
        )}
        {check.status === "failed" && (
          <span className="inline-flex min-w-0 items-center gap-1.5 text-[12.5px] font-medium text-[var(--danger)]">
            <ArtIcon kind="error" className="h-[15px] w-[15px]" />
            <span className="break-words">{check.message}</span>
          </span>
        )}
      </div>

      {/* 校验未通过明细（最多展示前 3 条，其余报个数） */}
      {check.status === "failed" && check.failures.length > 0 && (
        <div className="mt-2 space-y-1 rounded-lg border border-[color-mix(in_srgb,var(--danger)_25%,transparent)] bg-[var(--danger-hover)] px-3 py-2">
          {check.failures.slice(0, ARCHIVE_FAILURES_SHOWN).map((detail, idx) => (
            <div
              key={`${idx}-${detail}`}
              className="select-text break-all font-mono text-[11.5px] leading-relaxed text-[var(--danger)]"
            >
              {detail}
            </div>
          ))}
          {unshownFailures && (
            <div className="text-[11.5px] text-[var(--muted-foreground)]">{unshownFailures}</div>
          )}
        </div>
      )}

      {/* 仅在归档确实加密（或已输入密码）时才展示密码框 */}
      {showPasswordField && (
        <div className="mt-4">
          <ArchiveSettingRow label="归档密码" hint="归档已加密" hintHighlight>
            <div className="relative flex w-full max-w-[320px] items-center">
              <input
                type={showPassword ? "text" : "password"}
                value={archiveState.password}
                onChange={(event) => updateArchiveBrowsePassword(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key === "Enter") {
                    void relistArchiveBrowse();
                  }
                }}
                placeholder="输入密码"
                aria-label="归档密码"
                className="h-8.5 w-full rounded-lg border border-[var(--border)] bg-[var(--surface)] pr-9 pl-3 text-[13px] text-[var(--foreground)] placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none"
              />
              <button
                type="button"
                onClick={() => setShowPassword((prev) => !prev)}
                aria-label={showPassword ? "隐藏密码" : "显示密码"}
                className="absolute right-2 rounded-md p-1 text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]"
              >
                {showPassword ? (
                  <EyeOff className="h-3.5 w-3.5" />
                ) : (
                  <Eye className="h-3.5 w-3.5" />
                )}
              </button>
            </div>
          </ArchiveSettingRow>
        </div>
      )}

      {/* 内容清单卡 */}
      {paginated && (
        <div className="mt-3.5 overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_1px_2px_rgba(15,23,42,0.03)]">
          {/* 头行：条目计数 + 紧凑关键词筛选框 */}
          <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border)] px-3 py-2">
            <span className="text-[12.5px] font-medium text-[var(--foreground)] tabular-nums">
              {listHeaderText}
            </span>
            {showFilterInput && (
              <div className="relative flex w-full items-center sm:w-[220px]">
                <Search className="pointer-events-none absolute left-2.5 h-3.5 w-3.5 text-[var(--muted-foreground)]" />
                <input
                  type="text"
                  value={archiveState.query}
                  onChange={(event) =>
                    setArchiveState((prev) => ({ ...prev, query: event.target.value }))
                  }
                  placeholder="按名字筛选，如 .jpg"
                  aria-label="筛选归档条目"
                  className="h-7 w-full rounded-md border border-[var(--border)] bg-[var(--bg)] pr-7 pl-7.5 text-[12px] text-[var(--foreground)] placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none"
                />
                {archiveState.query.length > 0 && (
                  <button
                    type="button"
                    onClick={() => setArchiveState((prev) => ({ ...prev, query: "" }))}
                    aria-label="清空筛选"
                    className="absolute right-1.5 rounded p-0.5 text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]"
                  >
                    <X className="h-3 w-3" />
                  </button>
                )}
              </div>
            )}
          </div>

          {/* 条目行 */}
          {paginated.rows.length === 0 ? (
            <div className="px-3 py-4 text-[12.5px] text-[var(--muted-foreground)]">
              {trimmedQuery.length === 0
                ? "这个归档是空的"
                : `没有名字里带「${trimmedQuery}」的条目`}
            </div>
          ) : (
            <ul
              ref={listScrollRef}
              className="max-h-[420px] divide-y divide-[var(--border)]/75 overflow-y-auto"
            >
              {paginated.rows.map((entry, idx) => {
                const sizeText = formatArchiveEntrySize(entry);
                return (
                  <li
                    key={`${paginated.startIndex + idx}-${entry.name}`}
                    className="flex items-center gap-2 px-3 py-[6.5px] text-[12.5px]"
                  >
                    <ArtIcon
                      kind={entry.isDir ? "folder" : "file"}
                      className="h-[14px] w-[14px]"
                    />
                    <span className="min-w-0 flex-1 select-text break-all font-mono text-[12px] leading-snug text-[var(--foreground)]">
                      {formatArchiveEntryLabel(entry)}
                    </span>
                    {entry.encrypted && (
                      <span title="加密条目" className="shrink-0 text-[var(--muted-foreground)]">
                        <Lock className="h-3 w-3" />
                      </span>
                    )}
                    {sizeText && (
                      <span className="shrink-0 font-mono text-[11.5px] tabular-nums text-[var(--muted-foreground)]">
                        {sizeText}
                      </span>
                    )}
                  </li>
                );
              })}
            </ul>
          )}

          {/* 分页栏（固定每页 100 条，超过 1 页时展示） */}
          {paginated.totalPages > 1 && (
            <nav
              aria-label="归档清单分页"
              className="flex flex-wrap items-center justify-between gap-2 border-t border-[var(--border)] bg-[color-mix(in_srgb,var(--bg)_65%,var(--surface))] px-3 py-2 text-[11.5px] text-[var(--muted-foreground)]"
            >
              <span className="tabular-nums">
                第{" "}
                <span className="font-mono font-medium text-[var(--foreground)]">
                  {paginated.startIndex}–{paginated.endIndex}
                </span>{" "}
                条 · 共{" "}
                <span className="font-mono font-medium text-[var(--foreground)]">
                  {paginated.matching}
                </span>{" "}
                条
              </span>

              <div className="flex flex-wrap items-center gap-1">
                <button
                  type="button"
                  disabled={paginated.page <= 1}
                  aria-label="上一页"
                  onClick={() => handleSelectPage(paginated.page - 1)}
                  className="inline-flex h-6.5 w-6.5 items-center justify-center rounded-md border border-[var(--border)] bg-[var(--surface)] text-[var(--foreground)] transition-colors hover:bg-[var(--surface-hover)] disabled:opacity-40"
                >
                  <ChevronLeft className="h-3.5 w-3.5" />
                </button>

                {pageTokens.map((token) =>
                  isNumber(token) ? (
                    <button
                      key={token}
                      type="button"
                      aria-label={`第 ${token} 页`}
                      aria-current={token === paginated.page ? "page" : undefined}
                      onClick={() => handleSelectPage(token)}
                      className={cn(
                        "inline-flex h-6.5 min-w-[26px] items-center justify-center rounded-md px-1.5 font-mono text-[11.5px] tabular-nums transition-colors",
                        token === paginated.page
                          ? "border border-[color-mix(in_srgb,var(--primary)_35%,var(--border))] bg-[color-mix(in_srgb,var(--primary)_12%,transparent)] font-semibold text-[var(--primary)]"
                          : "border border-transparent text-[var(--muted-foreground)] hover:border-[var(--border)] hover:bg-[var(--surface)] hover:text-[var(--foreground)]",
                      )}
                    >
                      {token}
                    </button>
                  ) : (
                    <span
                      key={token}
                      aria-hidden="true"
                      className="px-1 font-mono text-[11px] text-[var(--muted-foreground)]/70 select-none"
                    >
                      …
                    </span>
                  ),
                )}

                <button
                  type="button"
                  disabled={paginated.page >= paginated.totalPages}
                  aria-label="下一页"
                  onClick={() => handleSelectPage(paginated.page + 1)}
                  className="inline-flex h-6.5 w-6.5 items-center justify-center rounded-md border border-[var(--border)] bg-[var(--surface)] text-[var(--foreground)] transition-colors hover:bg-[var(--surface-hover)] disabled:opacity-40"
                >
                  <ChevronRight className="h-3.5 w-3.5" />
                </button>

                {paginated.totalPages > 7 && (
                  <div className="ml-1 inline-flex items-center gap-1">
                    <input
                      type="text"
                      inputMode="numeric"
                      value={jumpInput}
                      onChange={(event) =>
                        setJumpInput(event.target.value.replace(/[^\d]/g, ""))
                      }
                      onKeyDown={(event) => {
                        if (event.key === "Enter") {
                          commitJumpInput();
                        }
                      }}
                      onBlur={commitJumpInput}
                      placeholder="页码"
                      aria-label={`跳转到指定页（1 至 ${paginated.totalPages}）`}
                      className="h-6.5 w-11 rounded-md border border-[var(--border)] bg-[var(--surface)] px-1.5 text-center font-mono text-[11px] text-[var(--foreground)] tabular-nums placeholder:font-sans placeholder:text-[var(--muted-foreground)]/75 focus:border-[var(--primary)] focus:outline-none"
                    />
                  </div>
                )}
              </div>
            </nav>
          )}
        </div>
      )}

      {/* 归档格式互转（zpack convert）与压测（zpack bench） */}
      <div className="mt-4 rounded-xl border border-[var(--border)] bg-[var(--surface)] px-3.5 py-3">
        <div className="flex flex-wrap items-center justify-between gap-2.5">
          <div className="flex flex-wrap items-center gap-2">
            <span className="inline-flex items-center gap-1.5 text-[12.5px] font-medium text-[var(--foreground)]">
              <ArrowLeftRight className="h-3.5 w-3.5 text-[var(--primary)]" />
              转换归档格式
            </span>
            <SegmentedControl<CompressFormat>
              ariaLabel="目标归档格式"
              value={convertFormat}
              options={COMPRESS_FORMATS.map((item) => ({
                value: item.suffix,
                label: item.label,
              }))}
              onChange={setConvertFormat}
            />
          </div>
          <div className="flex items-center gap-2">
            <Button
              variant="outline"
              size="sm"
              disabled={converting}
              onClick={() => void handleConvertArchive()}
            >
              转为 {convertFormat.slice(1).toUpperCase()}
            </Button>
            <Button
              variant="ghost"
              size="sm"
              title="对当前归档运行多种压缩算法速度与体积对比压测"
              onClick={() => void handleBenchArchive()}
            >
              <Gauge className="h-3.5 w-3.5" />
              算法压测
            </Button>
          </div>
        </div>
      </div>

      {/* 行动行：清除 + 解压这个归档（自动带密码交到解压台） */}
      <div className="mt-6 flex flex-wrap items-center gap-2.5">
        <Button variant="danger-outline" size="lg" onClick={clearArchiveBrowse}>
          清除
        </Button>
        <Button variant="primary" size="lg" onClick={handoffArchiveToExtract}>
          解压这个归档
        </Button>
      </div>
    </PageContainer>
  );
}
