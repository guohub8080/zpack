import {
  AlertCircle,
  ArrowDown,
  ArrowUp,
  Eye,
  EyeOff,
  GripVertical,
  Layers,
  Loader2,
  Lock,
} from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { ArtIcon } from "@/components/ui/ArtIcon";
import { Button } from "@/components/ui/Button";
import { FieldRow, SurfaceCard } from "@/components/ui/Card";
import { FilePickActions } from "@/components/ui/FilePickActions";
import { PageContainer } from "@/components/ui/PageContainer";
import { EmptyDropHero, OutputDirField } from "@/components/ui/SettingRow";
import { SortableDragHandle, SortableItem, SortableList } from "@/components/ui/Sortable";
import { useApp } from "@/context/AppContext";
import { computeNamedOutput, pickFiles, resolveParentDir } from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { displayLeafName, humanSize } from "@/lib/format";
import { openPdfPreviewSession, renderPdfPageToCanvas } from "@/lib/pdfRenderer";
import { PDF_DIALOG_FILTERS } from "@/lib/pdfSpec";
import { isNull, isUndefined } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

/** 合并清单封面微缩图内存缓存上限（防止超长会话占用过多内存） */
const COVER_THUMB_CACHE_MAX = 64;

/** 首页微缩封面缓存：拖拽悬浮层直接复用，零闪屏、零重复启 PDF.js Worker */
const COVER_THUMB_CACHE = new Map<string, string>();

const DEFAULT_MERGE_NAME = "合并文档";

function normalizedPdfTargetName(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed) {
    return `${DEFAULT_MERGE_NAME}.pdf`;
  }
  return trimmed.toLowerCase().endsWith(".pdf") ? trimmed : `${trimmed}.pdf`;
}

export function PdfMergePage() {
  const { pdfMergeState, setPdfMergeState, addPdfMergePaths, launchTask, pushToast } = useApp();
  const [computedOutput, setComputedOutput] = useState<string | null>(null);
  const [showPassword, setShowPassword] = useState(false);
  const [showPasswordRow, setShowPasswordRow] = useState(false);
  const [submitting, setSubmitting] = useState(false);

  const firstPath = defaultTo(pdfMergeState.items[0]?.path, "");
  const targetFileName = useMemo(
    () => normalizedPdfTargetName(pdfMergeState.nameOverride),
    [pdfMergeState.nameOverride],
  );

  const totalBytes = useMemo(
    () => pdfMergeState.items.reduce((acc, item) => acc + (defaultTo(item.size, 0)), 0),
    [pdfMergeState.items],
  );
  const totalPages = useMemo(
    () => pdfMergeState.items.reduce((acc, item) => acc + (defaultTo(item.pageCount, 0)), 0),
    [pdfMergeState.items],
  );
  const anyInspecting = useMemo(
    () => pdfMergeState.items.some((item) => item.inspecting),
    [pdfMergeState.items],
  );
  const anyNeedsPassword = useMemo(
    () =>
      pdfMergeState.items.some(
        (item) => item.error.includes("密码") || item.error.includes("加密"),
      ),
    [pdfMergeState.items],
  );

  useEffect(() => {
    if (!firstPath) {
      setComputedOutput(null);
      return;
    }
    let cancelled = false;
    void computeNamedOutput(firstPath, targetFileName, pdfMergeState.outDirOverride).then(
      (resolved) => {
        if (!cancelled) {
          setComputedOutput(resolved);
        }
      },
    );
    return () => {
      cancelled = true;
    };
  }, [firstPath, targetFileName, pdfMergeState.outDirOverride]);

  const handlePickFiles = async () => {
    const picked = await pickFiles({
      title: "选择要合并的 PDF",
      multiple: true,
      directory: false,
      filters: PDF_DIALOG_FILTERS,
    });
    await addPdfMergePaths(picked);
  };

  const handleBrowseOutDir = async () => {
    const picked = await pickFiles({ title: "选择保存目录", multiple: false, directory: true });
    if (picked.length > 0) {
      setPdfMergeState((prev) => ({ ...prev, outDirOverride: picked[0] }));
    }
  };

  const handleRemove = (targetPath: string) => {
    setPdfMergeState((prev) => ({
      ...prev,
      items: prev.items.filter((item) => item.path !== targetPath),
    }));
  };

  const handleMove = (fromIndex: number, toIndex: number) => {
    setPdfMergeState((prev) => {
      if (toIndex < 0 || toIndex >= prev.items.length || fromIndex === toIndex) {
        return prev;
      }
      const next = [...prev.items];
      const [moved] = next.splice(fromIndex, 1);
      next.splice(toIndex, 0, moved);
      return { ...prev, items: next };
    });
  };

  const handleClear = () => {
    setPdfMergeState({
      items: [],
      nameOverride: "",
      outDirOverride: "",
      password: "",
    });
    setShowPasswordRow(false);
  };

  const canMerge = pdfMergeState.items.length >= 2 && !submitting;

  const handleStartMerge = async () => {
    if (!canMerge || !firstPath) {
      return;
    }
    setSubmitting(true);
    try {
      const outputPath = await computeNamedOutput(
        firstPath,
        targetFileName,
        pdfMergeState.outDirOverride,
      );
      if (!outputPath) {
        pushToast("error", "无法推导合并产物输出路径");
        return;
      }
      const args = [
        "pdf",
        "merge",
        ...pdfMergeState.items.map((item) => item.path),
        outputPath,
      ];
      if (pdfMergeState.password) {
        args.push("--password", pdfMergeState.password);
      }
      const folder = await resolveParentDir(outputPath);
      const started = await launchTask({
        title: displayLeafName(outputPath),
        verb: "合并 PDF",
        summarizeKind: "pdf-merge",
        args,
        folder,
        product: outputPath,
      });
      if (started && pdfMergeState.password) {
        setPdfMergeState((prev) => ({ ...prev, password: "" }));
      }
    } finally {
      setSubmitting(false);
    }
  };

  if (pdfMergeState.items.length === 0) {
    return (
      <EmptyDropHero
        title="拖入多个 PDF 按顺序合并"
        description="自动读取每份文档页数与纸型，支持拖拽调序，原样保留书签与矢量内容"
        fileLabel="选择 PDF…"
        onPickFiles={handlePickFiles}
      />
    );
  }

  return (
    <PageContainer size="lg" className="flex flex-col gap-5">
      {/* 顶部引导汇总行 */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex flex-wrap items-center gap-2 text-[13px] text-[var(--muted-foreground)]">
          <span>
            已准备{" "}
            <strong className="font-semibold text-[var(--foreground)] tabular-nums">
              {pdfMergeState.items.length}
            </strong>{" "}
            份 PDF
          </span>
          {totalPages > 0 && (
            <>
              <span>·</span>
              <span className="inline-flex items-center rounded-full bg-[color-mix(in_srgb,var(--primary)_11%,transparent)] px-2 py-0.5 font-mono text-[12px] font-semibold text-[var(--primary)] tabular-nums">
                合计 {totalPages} 页
              </span>
            </>
          )}
          <span>·</span>
          <span className="font-mono font-medium text-[var(--foreground)] tabular-nums">
            {humanSize(totalBytes)}
          </span>
          {anyInspecting && <span className="text-[12px]">（页数统计中…）</span>}
        </div>
        <FilePickActions
          size="sm"
          fileLabel="添加 PDF…"
          onPickFiles={handlePickFiles}
        />
      </div>

      {/* 可拖拽排序的 PDF 合并清单卡（@dnd-kit 平滑过渡 + 浮层卡片） */}
      <SurfaceCard className="overflow-hidden">
        <SortableList
          items={pdfMergeState.items.map((item) => item.path)}
          disabled={pdfMergeState.items.length <= 1}
          onReorder={handleMove}
          renderOverlay={(activePath) => {
            const activeIdx = pdfMergeState.items.findIndex((item) => item.path === activePath);
            const activeItem = activeIdx >= 0 ? pdfMergeState.items[activeIdx] : null;
            if (!activeItem) return null;
            return (
              <div className="flex select-none items-center gap-3 px-3.5 py-2.5">
                <div className="flex shrink-0 items-center gap-1.5 text-[var(--primary)]">
                  <GripVertical className="h-3.5 w-3.5" />
                  <span className="flex h-5 w-5 items-center justify-center rounded-md bg-[var(--primary)] font-mono text-[11px] font-semibold text-white tabular-nums">
                    {activeIdx + 1}
                  </span>
                </div>
                <PdfCoverThumb path={activeItem.path} password={pdfMergeState.password} />
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="text-[13px] font-medium text-[var(--foreground)]">
                      {displayLeafName(activeItem.path)}
                    </span>
                    {!isNull(activeItem.pageCount) && (
                      <span className="rounded bg-[var(--surface-hover)] px-1.5 py-0.5 font-mono text-[11px] text-[var(--muted-foreground)] tabular-nums">
                        {activeItem.pageCount} 页
                        {activeItem.paperLabel ? ` · ${activeItem.paperLabel}` : ""}
                      </span>
                    )}
                  </div>
                  <div className="mt-0.5 truncate font-mono text-[11.5px] text-[var(--muted-foreground)]">
                    {activeItem.path}
                  </div>
                </div>
                <span className="font-mono text-[12px] tabular-nums text-[var(--muted-foreground)]">
                  {!isNull(activeItem.size) ? humanSize(activeItem.size) : "—"}
                </span>
              </div>
            );
          }}
        >
          <ul className="divide-y divide-[var(--border)]">
            {pdfMergeState.items.map((item, idx) => {
              const canDrag = pdfMergeState.items.length > 1;
              return (
                <SortableItem
                  key={item.path}
                  id={item.path}
                  as="li"
                  disabled={!canDrag}
                  className="group flex items-center gap-3 bg-[var(--surface)] px-3.5 py-2.5 transition-colors duration-100 hover:bg-[var(--surface-hover)]/70"
                >
                  {/* 拖拽把手 + 合并序号 */}
                  <div className="flex shrink-0 items-center gap-1.5 text-[var(--muted-foreground)]">
                    {canDrag ? (
                      <SortableDragHandle />
                    ) : (
                      <GripVertical className="h-3.5 w-3.5 opacity-30" aria-hidden="true" />
                    )}
                    <span className="flex h-5 w-5 items-center justify-center rounded-md bg-[var(--surface-hover)] font-mono text-[11px] font-semibold text-[var(--foreground)] tabular-nums">
                      {idx + 1}
                    </span>
                  </div>

                  <PdfCoverThumb path={item.path} password={pdfMergeState.password} />

                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="text-[13px] font-medium text-[var(--foreground)]">
                        {displayLeafName(item.path)}
                      </span>
                      {item.inspecting ? (
                        <Loader2 className="h-3 w-3 animate-spin text-[var(--muted-foreground)]" />
                      ) : !isNull(item.pageCount) ? (
                        <span className="rounded bg-[var(--surface-hover)] px-1.5 py-0.5 font-mono text-[11px] text-[var(--muted-foreground)] tabular-nums">
                          {item.pageCount} 页{item.paperLabel ? ` · ${item.paperLabel}` : ""}
                        </span>
                      ) : item.error ? (
                        <span className="inline-flex items-center gap-1 text-[11.5px] text-[var(--warning)]">
                          <AlertCircle className="h-3 w-3" />
                          {item.error.length > 36 ? `${item.error.slice(0, 36)}…` : item.error}
                        </span>
                      ) : null}
                    </div>
                    <div className="mt-0.5 break-all font-mono text-[11.5px] text-[var(--muted-foreground)]">
                      {item.path}
                    </div>
                  </div>

                  {pdfMergeState.items.length > 1 && (
                    <div
                      data-no-drag="true"
                      className="flex shrink-0 items-center gap-0.5 opacity-0 transition-opacity duration-120 group-hover:opacity-100"
                    >
                      <button
                        type="button"
                        disabled={idx === 0}
                        onClick={() => handleMove(idx, idx - 1)}
                        aria-label="上移一项"
                        title="上移"
                        className="rounded-md p-1 text-[var(--muted-foreground)] hover:bg-[var(--surface)] hover:text-[var(--foreground)] disabled:opacity-25"
                      >
                        <ArrowUp className="h-3.5 w-3.5" />
                      </button>
                      <button
                        type="button"
                        disabled={idx === pdfMergeState.items.length - 1}
                        onClick={() => handleMove(idx, idx + 1)}
                        aria-label="下移一项"
                        title="下移"
                        className="rounded-md p-1 text-[var(--muted-foreground)] hover:bg-[var(--surface)] hover:text-[var(--foreground)] disabled:opacity-25"
                      >
                        <ArrowDown className="h-3.5 w-3.5" />
                      </button>
                    </div>
                  )}

                  <div
                    data-no-drag="true"
                    className="relative flex h-6 min-w-[64px] shrink-0 items-center justify-end"
                  >
                    <span className="font-mono text-[12px] tabular-nums text-[var(--muted-foreground)] transition-opacity duration-120 group-hover:opacity-0">
                      {!isNull(item.size) ? humanSize(item.size) : "—"}
                    </span>
                    <button
                      type="button"
                      onClick={() => handleRemove(item.path)}
                      aria-label={`移出 ${item.path}`}
                      title="移出清单"
                      className="absolute right-0 flex h-6 w-6 translate-x-1 items-center justify-center rounded-md opacity-0 transition-all duration-120 group-hover:translate-x-0 group-hover:opacity-100 hover:scale-125 active:translate-y-[1px]"
                    >
                      <ArtIcon kind="remove-badge" className="h-[15px] w-[15px]" />
                    </button>
                  </div>
                </SortableItem>
              );
            })}
          </ul>
        </SortableList>
      </SurfaceCard>

      {pdfMergeState.items.length === 1 && (
        <div className="rounded-xl border border-dashed border-[var(--border-strong)] bg-[var(--surface)]/60 px-4 py-2.5 text-[12.5px] text-[var(--muted-foreground)]">
          再拖入至少 1 份 PDF 即可开始合并；上下拖动列表项可调整页面拼接顺序。
        </div>
      )}

      {/* 输出配置（贯穿式细线分隔） */}
      <SurfaceCard className="overflow-hidden divide-y divide-[var(--border)]">
        <FieldRow label="合并文件名与目录" hint="留空默认「合并文档.pdf」，落在首份 PDF 旁且同名不覆盖">
          <div className="space-y-2.5">
            <div className="flex items-center gap-2">
              <input
                type="text"
                value={pdfMergeState.nameOverride}
                onChange={(event) =>
                  setPdfMergeState((prev) => ({ ...prev, nameOverride: event.target.value }))
                }
                placeholder={`${DEFAULT_MERGE_NAME}（默认）`}
                className="h-8.5 flex-1 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 text-[13px] text-[var(--foreground)] placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none"
              />
              <span className="flex h-8.5 items-center rounded-lg border border-[var(--border)] bg-[var(--surface-hover)] px-2.5 font-mono text-[12px] text-[var(--muted-foreground)]">
                .pdf
              </span>
            </div>

            <OutputDirField
              value={pdfMergeState.outDirOverride}
              onChange={(outDirOverride) =>
                setPdfMergeState((prev) => ({ ...prev, outDirOverride }))
              }
              onPickDir={handleBrowseOutDir}
              defaultDir=""
              placeholder="默认落在首份 PDF 所在目录"
            />

            {computedOutput && (
              <div className="select-text break-all rounded-lg bg-[var(--surface-hover)]/75 px-3 py-1.5 font-mono text-[11.5px] text-[var(--muted-foreground)]">
                落点预览：{computedOutput}
              </div>
            )}
          </div>
        </FieldRow>

        {(anyNeedsPassword || showPasswordRow || pdfMergeState.password) && (
          <FieldRow
            label="解锁密码"
            hint="若待合并的 PDF 受打开密码保护，填写后将解密并入"
          >
            <div className="relative flex items-center sm:max-w-xs">
              <Lock className="pointer-events-none absolute left-3 h-3.5 w-3.5 text-[var(--muted-foreground)]" />
              <input
                type={showPassword ? "text" : "password"}
                value={pdfMergeState.password}
                onChange={(event) =>
                  setPdfMergeState((prev) => ({ ...prev, password: event.target.value }))
                }
                placeholder="输入 PDF 打开密码（可选）"
                className="h-8.5 w-full rounded-lg border border-[var(--border)] bg-[var(--surface)] pr-9 pl-8.5 text-[13px] text-[var(--foreground)] placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none"
              />
              <button
                type="button"
                onClick={() => setShowPassword((prev) => !prev)}
                aria-label={showPassword ? "隐藏密码" : "显示密码"}
                className="absolute right-2 rounded-md p-1 text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]"
              >
                {showPassword ? <EyeOff className="h-3.5 w-3.5" /> : <Eye className="h-3.5 w-3.5" />}
              </button>
            </div>
          </FieldRow>
        )}
      </SurfaceCard>

      {/* 底部主操作条（与全站左侧成对主行动行统一） */}
      <div className="flex flex-wrap items-center gap-2.5 pt-1">
        <Button variant="danger-outline" size="lg" onClick={handleClear}>
          清空清单
        </Button>

        <Button
          variant="primary"
          size="lg"
          disabled={!canMerge}
          onClick={() => void handleStartMerge()}
        >
          <Layers className="h-4 w-4" />
          {pdfMergeState.items.length < 2
            ? "至少需要 2 份 PDF"
            : totalPages > 0
              ? `合并 ${pdfMergeState.items.length} 份 PDF（共 ${totalPages} 页）`
              : `合并 ${pdfMergeState.items.length} 份 PDF`}
        </Button>

        {!anyNeedsPassword && !showPasswordRow && !pdfMergeState.password && (
          <Button variant="ghost" size="sm" onClick={() => setShowPasswordRow(true)}>
            <Lock className="h-3.5 w-3.5" />
            含加密 PDF？
          </Button>
        )}
      </div>
    </PageContainer>
  );
}

/** 合并清单每行的纯内存首页微缩封面：绘完第 1 页立即释放会话与句柄并缓存小图，零落盘且拖拽浮层零闪屏 */
function PdfCoverThumb({ path, password }: { path: string; password: string }) {
  const cacheKey = `${path}\0${password}`;
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const [cachedSrc, setCachedSrc] = useState<string | null>(
    () => defaultTo(COVER_THUMB_CACHE.get(cacheKey), null),
  );
  const [ready, setReady] = useState(() => COVER_THUMB_CACHE.has(cacheKey));

  useEffect(() => {
    const existing = COVER_THUMB_CACHE.get(cacheKey);
    if (existing) {
      setCachedSrc(existing);
      setReady(true);
      return;
    }
    const canvas = canvasRef.current;
    if (!path || !canvas) {
      return;
    }
    const controller = new AbortController();
    setCachedSrc(null);
    setReady(false);

    void (async () => {
      let session: Awaited<ReturnType<typeof openPdfPreviewSession>> = null;
      try {
        session = await openPdfPreviewSession(path, password);
        if (!session || controller.signal.aborted) {
          return;
        }
        const ok = await renderPdfPageToCanvas({
          doc: session.doc,
          pageNumber: 1,
          canvas,
          maxCssWidth: 34,
          maxCssHeight: 44,
          signal: controller.signal,
        });
        if (!controller.signal.aborted && ok) {
          try {
            const dataUrl = canvas.toDataURL("image/png");
            if (COVER_THUMB_CACHE.size >= COVER_THUMB_CACHE_MAX) {
              const oldestKey = COVER_THUMB_CACHE.keys().next().value;
              if (!isUndefined(oldestKey)) {
                COVER_THUMB_CACHE.delete(oldestKey);
              }
            }
            COVER_THUMB_CACHE.set(cacheKey, dataUrl);
            setCachedSrc(dataUrl);
          } catch {
            // 仅使用 canvas 显示
          }
          setReady(true);
        }
      } catch {
        // 加密或坏文件时回落标准文件图标
      } finally {
        if (session) {
          await session.destroy();
        }
      }
    })();

    return () => {
      controller.abort();
    };
  }, [cacheKey, path, password]);

  return (
    <div className="relative flex h-11 w-9 shrink-0 items-center justify-center overflow-hidden rounded-md border border-[var(--border)] bg-[color-mix(in_srgb,var(--primary)_8%,var(--surface))] shadow-[0_1px_2px_rgba(15,23,42,0.08)]">
      {!ready && <ArtIcon kind="file" className="h-5 w-5" />}
      {cachedSrc ? (
        <img
          src={cachedSrc}
          alt=""
          draggable={false}
          className="block max-h-full max-w-full bg-white object-contain"
        />
      ) : (
        <canvas
          ref={canvasRef}
          className={cn(
            "block max-h-full max-w-full bg-white object-contain transition-opacity duration-200",
            ready ? "opacity-100" : "opacity-0",
          )}
        />
      )}
    </div>
  );
}
