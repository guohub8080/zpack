import {
  Check,
  ChevronLeft,
  ChevronRight,
  Image as ImageIcon,
  Loader2,
  Trash2,
  Type,
  Undo2,
  X,
} from "lucide-react";
import type { PDFDocumentProxy } from "pdfjs-dist";
import { useEffect, useRef, useState } from "react";
import {
  MirrorRIcon,
  OrientationAIcon,
  OrientationControlBar,
} from "@/components/pdf/PdfOrientationIcons";
import { Button } from "@/components/ui/Button";
import { cn } from "@/lib/cn";
import { renderPdfPageToCanvas } from "@/lib/pdfRenderer";
import {
  normalizeOrientation,
  orientationTooltip,
  resolvePageViewingMetrics,
  type PdfOrientation,
} from "@/lib/pdfSpec";
import type { PdfPageDetail } from "@/types/app";
import { isNull } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

interface PdfPageModalProps {
  doc: PDFDocumentProxy | null;
  pages: PdfPageDetail[];
  pageNumber: number;
  selected: boolean;
  deleted?: boolean;
  orientation?: PdfOrientation;
  mirrored?: boolean;
  onToggleSelect: (pageNumber: number) => void;
  onSetOrientation?: (pageNumber: number, orientation: PdfOrientation) => void;
  onSetMirrored?: (pageNumber: number, mirrored: boolean) => void;
  onToggleDeletePage?: (pageNumber: number) => void;
  onNavigate: (pageNumber: number) => void;
  onClose: () => void;
}

/** 纯内存高清单页预览弹层：直接绘制到 Canvas，支持 ← / → 翻页、Esc 关闭及快捷方向/镜像/删页 */
export function PdfPageModal({
  doc,
  pages,
  pageNumber,
  selected,
  deleted = false,
  orientation = 0,
  mirrored = false,
  onToggleSelect,
  onSetOrientation,
  onSetMirrored,
  onToggleDeletePage,
  onNavigate,
  onClose,
}: PdfPageModalProps) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const [rendering, setRendering] = useState(true);

  const currentIndex = Math.max(
    0,
    pages.findIndex((item) => item.page === pageNumber),
  );
  const pageDetail = defaultTo(pages[currentIndex], pages[0]);
  const hasPrev = currentIndex > 0;
  const hasNext = currentIndex < pages.length - 1;
  const prevPageNumber = hasPrev ? pages[currentIndex - 1].page : null;
  const nextPageNumber = hasNext ? pages[currentIndex + 1].page : null;

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        onClose();
      } else if (event.key === "ArrowLeft" && !isNull(prevPageNumber)) {
        onNavigate(prevPageNumber);
      } else if (event.key === "ArrowRight" && !isNull(nextPageNumber)) {
        onNavigate(nextPageNumber);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [prevPageNumber, nextPageNumber, onNavigate, onClose]);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!doc || !canvas) {
      setRendering(false);
      return;
    }
    const controller = new AbortController();
    setRendering(true);

    const maxWidth = Math.min(820, window.innerWidth - 160);
    const maxHeight = Math.min(640, window.innerHeight - 190);
    void renderPdfPageToCanvas({
      doc,
      pageNumber,
      canvas,
      maxCssWidth: maxWidth,
      maxCssHeight: maxHeight,
      extraRotation: orientation,
      mirrorHorizontal: mirrored,
      signal: controller.signal,
    }).then((ok) => {
      if (!controller.signal.aborted && ok) {
        setRendering(false);
      }
    });

    return () => {
      controller.abort();
    };
  }, [doc, pageNumber, orientation, mirrored]);

  if (!pageDetail) {
    return null;
  }

  const metrics = resolvePageViewingMetrics(pageDetail, orientation);
  const originalOrientation = normalizeOrientation(pageDetail.rotation);

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/55 p-6 backdrop-blur-[3px]"
      onClick={onClose}
    >
      <div
        className="flex max-h-full max-w-full flex-col overflow-hidden rounded-2xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_24px_64px_rgba(0,0,0,0.35)]"
        onClick={(event) => event.stopPropagation()}
      >
        {/* 顶部信息与单页快捷编辑条 */}
        <div className="flex flex-wrap items-center justify-between gap-3 border-b border-[var(--border)] px-4 py-2.5">
          <div className="flex flex-wrap items-center gap-2 text-[12.5px]">
            <span className="font-mono font-semibold text-[var(--foreground)] tabular-nums">
              第 {currentIndex + 1} / {pages.length} 页
              {currentIndex + 1 !== pageNumber ? `（原 #${pageNumber}）` : ""}
            </span>
            <span className="rounded-md bg-[var(--surface-hover)] px-1.5 py-0.5 font-mono text-[11px] text-[var(--muted-foreground)] tabular-nums">
              {metrics.titledMmText}
            </span>
            {!pageDetail.text && !isNull(metrics.widthPx) && !isNull(metrics.heightPx) && (
              <span className="rounded-md bg-[color-mix(in_srgb,var(--primary)_11%,transparent)] px-1.5 py-0.5 font-mono text-[11px] font-medium text-[var(--primary)] tabular-nums">
                {metrics.widthPx}×{metrics.heightPx} px
                {metrics.dpi ? ` · ${metrics.dpi} DPI` : ""}
              </span>
            )}
            <span
              className={cn(
                "inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 text-[11px] font-medium",
                pageDetail.text
                  ? "bg-[color-mix(in_srgb,var(--warning)_14%,transparent)] text-[var(--warning)]"
                  : "bg-[color-mix(in_srgb,var(--success)_14%,transparent)] text-[var(--success)]",
              )}
            >
              {pageDetail.text ? (
                <>
                  <Type className="h-3 w-3" />
                  含文字
                </>
              ) : (
                <>
                  <ImageIcon className="h-3 w-3" />
                  图片页
                </>
              )}
            </span>
            {!deleted && orientation !== 0 ? (
              <span
                title={orientationTooltip(orientation)}
                className="inline-flex h-5.5 w-5.5 items-center justify-center rounded-md bg-[color-mix(in_srgb,var(--primary)_13%,transparent)] text-[var(--primary)]"
              >
                <OrientationAIcon orientation={orientation} className="h-3.5 w-3.5" />
              </span>
            ) : !deleted && originalOrientation !== 0 ? (
              <span
                title={`原方向：${orientationTooltip(originalOrientation)}`}
                className="inline-flex h-5.5 w-5.5 items-center justify-center rounded-md bg-[var(--surface-hover)] text-[var(--muted-foreground)]"
              >
                <OrientationAIcon orientation={originalOrientation} className="h-3.5 w-3.5" />
              </span>
            ) : null}
            {!deleted && mirrored && (
              <span
                title="左右镜像"
                className="inline-flex h-5.5 w-5.5 items-center justify-center rounded-md bg-[color-mix(in_srgb,var(--primary)_13%,transparent)] text-[var(--primary)]"
              >
                <MirrorRIcon mirrored className="h-3.5 w-3.5" />
              </span>
            )}
            {deleted && (
              <span className="inline-flex items-center rounded-md bg-[color-mix(in_srgb,var(--danger)_14%,transparent)] px-1.5 py-0.5 text-[11px] font-medium text-[var(--danger)]">
                待删除
              </span>
            )}
          </div>

          <div className="flex flex-wrap items-center gap-1.5">
            {onSetOrientation && onSetMirrored && !deleted && (
              <OrientationControlBar
                size="sm"
                orientation={orientation}
                mirrored={mirrored}
                onSelectOrientation={(next) => onSetOrientation(pageNumber, next)}
                onSelectMirrored={(next) => onSetMirrored(pageNumber, next)}
              />
            )}
            {onToggleDeletePage && (
              <Button
                variant={deleted ? "outline" : "ghost"}
                size="sm"
                onClick={() => onToggleDeletePage(pageNumber)}
                className={
                  deleted
                    ? "border-[color-mix(in_srgb,var(--success)_45%,transparent)] text-[var(--success)]"
                    : "text-[var(--danger)] hover:bg-[var(--danger-hover)]"
                }
              >
                {deleted ? (
                  <>
                    <Undo2 className="h-3.5 w-3.5" />
                    恢复此页
                  </>
                ) : (
                  <>
                    <Trash2 className="h-3.5 w-3.5" />
                    删页
                  </>
                )}
              </Button>
            )}
            <Button
              variant={selected ? "primary" : "outline"}
              size="sm"
              onClick={() => onToggleSelect(pageNumber)}
            >
              <Check className="h-3.5 w-3.5" />
              {selected ? "已选中" : "选中"}
            </Button>
            <button
              type="button"
              onClick={onClose}
              aria-label="关闭预览"
              className="rounded-lg p-1.5 text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]"
            >
              <X className="h-4 w-4" />
            </button>
          </div>
        </div>

        {/* 中央内存 Canvas 预览舞台 */}
        <div className="relative flex min-h-[280px] min-w-[340px] items-center justify-center bg-[var(--bg)]/85 px-12 py-5">
          {!isNull(prevPageNumber) && (
            <button
              type="button"
              onClick={() => onNavigate(prevPageNumber)}
              aria-label="上一页"
              className="absolute left-2.5 flex h-9 w-9 items-center justify-center rounded-full border border-[var(--border)] bg-[var(--surface)]/95 text-[var(--foreground)] shadow-sm transition-colors hover:bg-[var(--surface-hover)]"
            >
              <ChevronLeft className="h-4.5 w-4.5" />
            </button>
          )}

          <div className="relative flex items-center justify-center">
            <canvas
              ref={canvasRef}
              className={cn(
                "rounded-md border border-[var(--border)] bg-white shadow-[0_6px_24px_rgba(15,23,42,0.14)] transition-opacity duration-150",
                deleted ? "opacity-45 grayscale-[45%]" : rendering ? "opacity-35" : "opacity-100",
              )}
            />
            {deleted && !rendering && (
              <div className="pointer-events-none absolute inset-0 flex items-center justify-center">
                <span className="rounded-full border border-[var(--danger)]/40 bg-[var(--surface)]/95 px-4 py-1.5 text-[13px] font-semibold text-[var(--danger)] shadow-md">
                  此页已标记删除（导出时将移除）
                </span>
              </div>
            )}
            {rendering && (
              <div className="pointer-events-none absolute inset-0 flex items-center justify-center">
                <span className="inline-flex items-center gap-1.5 rounded-full bg-[var(--surface)]/95 px-3 py-1.5 text-[12px] text-[var(--foreground)] shadow-md">
                  <Loader2 className="h-3.5 w-3.5 animate-spin text-[var(--primary)]" />
                  内存渲染中…
                </span>
              </div>
            )}
          </div>

          {!isNull(nextPageNumber) && (
            <button
              type="button"
              onClick={() => onNavigate(nextPageNumber)}
              aria-label="下一页"
              className="absolute right-2.5 flex h-9 w-9 items-center justify-center rounded-full border border-[var(--border)] bg-[var(--surface)]/95 text-[var(--foreground)] shadow-sm transition-colors hover:bg-[var(--surface-hover)]"
            >
              <ChevronRight className="h-4.5 w-4.5" />
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
