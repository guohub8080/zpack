import {
  Check,
  GripVertical,
  Image as ImageIcon,
  ZoomIn,
  ZoomOut,
} from "lucide-react";
import type { PDFDocumentProxy } from "pdfjs-dist";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { MirrorRIcon, OrientationAIcon } from "@/components/pdf/PdfOrientationIcons";
import { PdfPageContextMenu } from "@/components/pdf/PdfPageContextMenu";
import { PdfPageModal } from "@/components/pdf/PdfPageModal";
import { Slider } from "@/components/ui/Slider";
import { cn } from "@/lib/cn";
import { openPdfPreviewSession, renderPdfPageToCanvas } from "@/lib/pdfRenderer";
import {
  normalizeOrientation,
  orientationTooltip,
  resolvePageViewingMetrics,
  type PdfOrientation,
} from "@/lib/pdfSpec";
import type { PdfPageDetail } from "@/types/app";
import { isNull } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

/** 首次默认渲染页上限（超长文档支持一键展开其余页） */
const INITIAL_VISIBLE_CAP = 120;

/** 缩略图舞台尺寸滑块范围与默认尺寸（px） */
const THUMB_SIZE_MIN_PX = 96;
const THUMB_SIZE_MAX_PX = 560;
const THUMB_SIZE_STEP_PX = 8;
const THUMB_SIZE_DEFAULT_PX = 160;
const THUMB_SIZE_BUTTON_STEP_PX = 40;

/** 拖动滑块时的重绘防抖时长（ms）：滑块 60fps 跟手缩放，停手后原地锐化 HiDPI 像素 */
const THUMB_RESIZE_DEBOUNCE_MS = 160;

/** 缩略图最大宽高比上限（卡片宽度最多为高度的 2 倍，防止超宽页独占整行） */
const MAX_THUMB_WIDTH_RATIO = 2;

/** 等面积缩放基准系数（= 竖向 A4 宽高比 210/297，保证竖向 A4 贴满基准高，转横后视觉面积与字号完全一致） */
const EQUAL_AREA_RATIO = 210 / 297;

/** 极窄长条页的最小舞台宽度（px），保证页脚页码与小图标排得下 */
const MIN_STAGE_WIDTH_PX = 56;

/** 计算单页在等面积基准下的视觉宽高（高度 ≤ baseHeight，宽度 ≤ 2 × baseHeight，等比收敛不畸变） */
function computeEqualAreaVisualBox(
  effectiveW: number,
  effectiveH: number,
  baseHeight: number,
): { visualW: number; visualH: number } {
  const aspect = effectiveW / effectiveH;
  const targetArea = EQUAL_AREA_RATIO * baseHeight * baseHeight;
  let visualW = Math.sqrt(targetArea * aspect);
  let visualH = Math.sqrt(targetArea / aspect);
  const maxWidth = baseHeight * MAX_THUMB_WIDTH_RATIO;
  const clampScale = Math.min(1, baseHeight / visualH, maxWidth / visualW);
  visualW = Math.max(32, Math.round(visualW * clampScale));
  visualH = Math.max(32, Math.round(visualH * clampScale));
  return { visualW, visualH };
}

/** 启动拖拽排序的最小指针位移（px），避免轻点选页误触发拖拽 */
const DRAG_ACTIVATION_PX = 6;

/** 拖拽接近滚动容器上下边缘时的自动滚动触发带与步长 */
const AUTO_SCROLL_EDGE_PX = 44;
const AUTO_SCROLL_STEP_PX = 14;

/** 缩略图尺寸记忆键 */
const THUMB_SIZE_STORAGE_KEY = "zpack.tauri.pdfThumbSize.v1";

/** 快捷档位循环表（点击尺寸标签可一档一档切换） */
const THUMB_SIZE_PRESETS: { label: string; sizePx: number }[] = [
  { label: "小", sizePx: 112 },
  { label: "中", sizePx: 168 },
  { label: "大", sizePx: 264 },
  { label: "超大", sizePx: 400 },
  { label: "特大", sizePx: 544 },
];

function clampThumbSize(value: number): number {
  const clamped = Math.max(THUMB_SIZE_MIN_PX, Math.min(THUMB_SIZE_MAX_PX, value));
  return Math.round(clamped / THUMB_SIZE_STEP_PX) * THUMB_SIZE_STEP_PX;
}

function loadStoredThumbSize(): number {
  try {
    const raw = window.localStorage.getItem(THUMB_SIZE_STORAGE_KEY);
    if (!raw) {
      return THUMB_SIZE_DEFAULT_PX;
    }
    const parsed = Number.parseInt(raw, 10);
    return Number.isFinite(parsed) ? clampThumbSize(parsed) : THUMB_SIZE_DEFAULT_PX;
  } catch {
    return THUMB_SIZE_DEFAULT_PX;
  }
}

function thumbSizeTierLabel(sizePx: number): string {
  if (sizePx <= 136) {
    return "小";
  }
  if (sizePx <= 216) {
    return "中";
  }
  if (sizePx <= 328) {
    return "大";
  }
  if (sizePx <= 472) {
    return "超大";
  }
  return "特大";
}

interface ActiveDragState {
  movingPages: number[];
  clientX: number;
  clientY: number;
}

interface DropIndicator {
  targetPage: number;
  edge: "before" | "after";
}

interface ContextMenuState {
  x: number;
  y: number;
  targetPages: number[];
  anchorPage: number | null;
}

interface PdfPageGridProps {
  sourcePath: string;
  password?: string;
  /** 按当前视觉顺序排列好的页面明细列表 */
  orderedPages: PdfPageDetail[];
  selectedPages: Set<number>;
  onChangeSelected: (next: Set<number>) => void;
  /** 拖拽排序回调：传入新的原始页码排列顺序 */
  onReorderPages: (nextOrder: number[]) => void;
  /** 每页相对方向（正向 0 / 左 -90 / 右 90 / 倒立 180，绝不出现 270） */
  pageRotations: Record<number, PdfOrientation>;
  /** 每页是否开启左右镜像 */
  pageMirrors: Record<number, boolean>;
  /** 已标记删除的原始页码集合 */
  deletedPages: Set<number>;
  /** 批量设置目标页方向（A 四向图标） */
  onSetPagesOrientation: (pages: number[], orientation: PdfOrientation) => void;
  /** 批量设置目标页左右镜像（R / Я 图标） */
  onSetPagesMirrored: (pages: number[], mirrored: boolean) => void;
  /** 复原目标页的方向与镜像 */
  onResetPagesTransform: (pages: number[]) => void;
  /** 批量标记删除目标页 */
  onDeletePages: (pages: number[]) => void;
  /** 批量恢复已删目标页 */
  onRestorePages: (pages: number[]) => void;
  /** 单页删除/恢复切换（供高清预览弹层调用） */
  onToggleDeletePage: (pageNumber: number) => void;
  /** 从右键菜单直接提取所选页为新 PDF */
  onExtractPages: (pages: number[]) => void;
  /** 从右键菜单打开统一页面尺寸配置弹层 */
  onOpenResizeDialog: () => void;
  /** 当前已开启尺寸统一时的纸型角标（如 `"A4"`），未开启传 `null` */
  resizeBadge: string | null;
  /** 本次导出会被尺寸统一处理的原始页码集合（用于点亮左上角「已修改」圆点） */
  resizedPageSet?: Set<number>;
}

/**
 * 极简直接操控 PDF 缩略图工作台：
 * - 顶部只保留「全选 / 反选 / 取消选择」与无级缩略图大小控制，最大化画布视野；
 * - Pointer Events 拖拽排序（支持单页与多选整块拖动，绕开 Tauri 2 Windows WebView2 原生文件拖拽冲突）；
 * - 选中或单页右键呼出操作菜单，集成 A 四向 / R 镜像小图标、提取、页面尺寸、删页与恢复；
 * - 全程纯内存按需渲染，零临时文件落盘。
 */
export function PdfPageGrid({
  sourcePath,
  password = "",
  orderedPages,
  selectedPages,
  onChangeSelected,
  onReorderPages,
  pageRotations,
  pageMirrors,
  deletedPages,
  onSetPagesOrientation,
  onSetPagesMirrored,
  onResetPagesTransform,
  onDeletePages,
  onRestorePages,
  onToggleDeletePage,
  onExtractPages,
  onOpenResizeDialog,
  resizeBadge,
  resizedPageSet,
}: PdfPageGridProps) {
  const [expanded, setExpanded] = useState(false);
  const [pdfDoc, setPdfDoc] = useState<PDFDocumentProxy | null>(null);
  const [modalPage, setModalPage] = useState<number | null>(null);
  const [thumbSize, setThumbSize] = useState<number>(loadStoredThumbSize);
  const [settledThumbSize, setSettledThumbSize] = useState<number>(thumbSize);
  const [activeDrag, setActiveDrag] = useState<ActiveDragState | null>(null);
  const [dropIndicator, setDropIndicator] = useState<DropIndicator | null>(null);
  const [contextMenu, setContextMenu] = useState<ContextMenuState | null>(null);

  const scrollRootRef = useRef<HTMLDivElement | null>(null);
  const lastClickedRef = useRef<number | null>(null);
  const suppressClickRef = useRef(false);

  // 持有最新拖拽状态引用，供 window pointer 事件监听器读取而不必频繁解绑
  const orderedPagesRef = useRef(orderedPages);
  orderedPagesRef.current = orderedPages;
  const selectedPagesRef = useRef(selectedPages);
  selectedPagesRef.current = selectedPages;
  const onReorderRef = useRef(onReorderPages);
  onReorderRef.current = onReorderPages;
  const dropIndicatorRef = useRef<DropIndicator | null>(null);
  dropIndicatorRef.current = dropIndicator;
  const activeDragRef = useRef<ActiveDragState | null>(null);
  activeDragRef.current = activeDrag;

  // 持久化用户的缩略图尺寸偏好，并防抖通知可见卡片按新像素重绘
  useEffect(() => {
    try {
      window.localStorage.setItem(THUMB_SIZE_STORAGE_KEY, String(thumbSize));
    } catch {
      // 忽略私有模式写入失败
    }
    const timer = window.setTimeout(() => {
      setSettledThumbSize(thumbSize);
    }, THUMB_RESIZE_DEBOUNCE_MS);
    return () => window.clearTimeout(timer);
  }, [thumbSize]);

  // 打开纯内存 PDF.js 会话；切换文档、密码或卸载时立即销毁 Worker 与句柄
  useEffect(() => {
    if (!sourcePath) {
      setPdfDoc(null);
      return;
    }
    let active = true;
    let cleanup: (() => Promise<void>) | null = null;
    setPdfDoc(null);

    void openPdfPreviewSession(sourcePath, password)
      .then((session) => {
        if (!session) {
          return;
        }
        if (!active) {
          void session.destroy();
          return;
        }
        cleanup = session.destroy;
        setPdfDoc(session.doc);
      })
      .catch(() => {
        if (active) {
          setPdfDoc(null);
        }
      });

    return () => {
      active = false;
      setPdfDoc(null);
      if (cleanup) {
        void cleanup();
      }
    };
  }, [sourcePath, password]);

  const visiblePages =
    !expanded && orderedPages.length > INITIAL_VISIBLE_CAP
      ? orderedPages.slice(0, INITIAL_VISIBLE_CAP)
      : orderedPages;

  // 单击选页 & 按视觉顺序的 Shift 连选
  const handleTogglePage = useCallback(
    (pageNumber: number, shiftKey: boolean) => {
      if (suppressClickRef.current) {
        return;
      }
      const next = new Set(selectedPagesRef.current);
      const currentOrder = orderedPagesRef.current.map((item) => item.page);
      if (shiftKey && !isNull(lastClickedRef.current)) {
        const anchorIdx = currentOrder.indexOf(lastClickedRef.current);
        const currentIdx = currentOrder.indexOf(pageNumber);
        if (anchorIdx >= 0 && currentIdx >= 0) {
          const from = Math.min(anchorIdx, currentIdx);
          const to = Math.max(anchorIdx, currentIdx);
          const targetChecked = !selectedPagesRef.current.has(pageNumber);
          for (let idx = from; idx <= to; idx += 1) {
            const pageNum = currentOrder[idx];
            if (targetChecked) {
              next.add(pageNum);
            } else {
              next.delete(pageNum);
            }
          }
          lastClickedRef.current = pageNumber;
          onChangeSelected(next);
          return;
        }
      }
      if (next.has(pageNumber)) {
        next.delete(pageNumber);
      } else {
        next.add(pageNumber);
      }
      lastClickedRef.current = pageNumber;
      onChangeSelected(next);
    },
    [onChangeSelected],
  );

  // Pointer Events 拖拽排序：完全免疫 Tauri 2 Windows 原生文件拖放拦截
  const handleCardPointerDown = useCallback(
    (pageNumber: number, event: React.PointerEvent<HTMLDivElement>) => {
      if (event.button !== 0) {
        return;
      }
      if ((event.target as HTMLElement).closest("button")) {
        return;
      }

      const startX = event.clientX;
      const startY = event.clientY;
      let started = false;
      let movingPages: number[] = [];
      let movingSet = new Set<number>();

      const resolveDropTarget = (clientX: number, clientY: number): DropIndicator | null => {
        const container = scrollRootRef.current;
        if (!container) {
          return null;
        }
        const containerRect = container.getBoundingClientRect();
        if (
          clientX < containerRect.left - 32 ||
          clientX > containerRect.right + 32 ||
          clientY < containerRect.top - 32 ||
          clientY > containerRect.bottom + 32
        ) {
          return null;
        }
        const cards = container.querySelectorAll<HTMLElement>("[data-pdf-page]");
        let bestPage: number | null = null;
        let bestEdge: "before" | "after" = "before";
        let bestDist = Number.POSITIVE_INFINITY;

        for (const card of cards) {
          const rawNum = Number.parseInt(defaultTo(card.dataset.pdfPage, ""), 10);
          if (!Number.isInteger(rawNum) || movingSet.has(rawNum)) {
            continue;
          }
          const rect = card.getBoundingClientRect();
          const inside =
            clientX >= rect.left &&
            clientX <= rect.right &&
            clientY >= rect.top &&
            clientY <= rect.bottom;
          if (inside) {
            return {
              targetPage: rawNum,
              edge: clientX < rect.left + rect.width / 2 ? "before" : "after",
            };
          }
          // 鼠标落在卡片间隙时，吸附到同排最近卡片
          const clampedX = Math.max(rect.left, Math.min(clientX, rect.right));
          const clampedY = Math.max(rect.top, Math.min(clientY, rect.bottom));
          const dx = clientX - clampedX;
          const dy = clientY - clampedY;
          const dist = dx * dx + dy * dy * 4;
          if (dist < bestDist) {
            bestDist = dist;
            bestPage = rawNum;
            bestEdge = clientX < rect.left + rect.width / 2 ? "before" : "after";
          }
        }
        return !isNull(bestPage) ? { targetPage: bestPage, edge: bestEdge } : null;
      };

      const cleanupListeners = () => {
        window.removeEventListener("pointermove", onPointerMove);
        window.removeEventListener("pointerup", onPointerUp);
        window.removeEventListener("pointercancel", onPointerCancel);
        window.removeEventListener("keydown", onKeyDown);
        document.body.style.cursor = "";
        document.body.style.userSelect = "";
        setActiveDrag(null);
        setDropIndicator(null);
      };

      const onPointerMove = (moveEvent: PointerEvent) => {
        if (!started) {
          const dist = Math.hypot(moveEvent.clientX - startX, moveEvent.clientY - startY);
          if (dist < DRAG_ACTIVATION_PX) {
            return;
          }
          started = true;
          setContextMenu(null);
          const currentSelected = selectedPagesRef.current;
          const currentOrder = orderedPagesRef.current.map((item) => item.page);
          movingPages =
            currentSelected.has(pageNumber) && currentSelected.size > 1
              ? currentOrder.filter((item) => currentSelected.has(item))
              : [pageNumber];
          movingSet = new Set(movingPages);
          document.body.style.cursor = "grabbing";
          document.body.style.userSelect = "none";
        }

        // 贴近容器上下边缘时自动平滑滚屏
        const container = scrollRootRef.current;
        if (container) {
          const rect = container.getBoundingClientRect();
          if (moveEvent.clientY < rect.top + AUTO_SCROLL_EDGE_PX) {
            container.scrollTop -= AUTO_SCROLL_STEP_PX;
          } else if (moveEvent.clientY > rect.bottom - AUTO_SCROLL_EDGE_PX) {
            container.scrollTop += AUTO_SCROLL_STEP_PX;
          }
        }

        setActiveDrag({
          movingPages,
          clientX: moveEvent.clientX,
          clientY: moveEvent.clientY,
        });
        setDropIndicator(resolveDropTarget(moveEvent.clientX, moveEvent.clientY));
      };

      const onPointerUp = () => {
        const indicator = dropIndicatorRef.current;
        const dragging = activeDragRef.current;
        cleanupListeners();

        if (!started || !dragging) {
          return;
        }
        // 吞掉拖拽结束后的合成 click，避免释放鼠标误切选页状态
        suppressClickRef.current = true;
        window.setTimeout(() => {
          suppressClickRef.current = false;
        }, 80);

        if (!indicator) {
          return;
        }
        const currentOrder = orderedPagesRef.current.map((item) => item.page);
        const movedSet = new Set(dragging.movingPages);
        if (movedSet.has(indicator.targetPage)) {
          return;
        }
        const remaining = currentOrder.filter((item) => !movedSet.has(item));
        const targetIdx = remaining.indexOf(indicator.targetPage);
        if (targetIdx < 0) {
          return;
        }
        const insertIdx = indicator.edge === "before" ? targetIdx : targetIdx + 1;
        const nextOrder = [
          ...remaining.slice(0, insertIdx),
          ...dragging.movingPages,
          ...remaining.slice(insertIdx),
        ];
        const changed = nextOrder.some((pageNum, idx) => pageNum !== currentOrder[idx]);
        if (changed) {
          onReorderRef.current(nextOrder);
        }
      };

      const onPointerCancel = () => {
        cleanupListeners();
      };

      const onKeyDown = (keyEvent: KeyboardEvent) => {
        if (keyEvent.key === "Escape") {
          cleanupListeners();
        }
      };

      window.addEventListener("pointermove", onPointerMove);
      window.addEventListener("pointerup", onPointerUp);
      window.addEventListener("pointercancel", onPointerCancel);
      window.addEventListener("keydown", onKeyDown);
    },
    [],
  );

  // 右键卡片：已在选区中则作用于整个选区，否则立即选中当前页并作用于此页
  const handleCardContextMenu = useCallback(
    (pageNumber: number, event: React.MouseEvent) => {
      event.preventDefault();
      event.stopPropagation();
      const currentSelected = selectedPagesRef.current;
      let targetPages: number[];
      if (currentSelected.has(pageNumber)) {
        targetPages = orderedPagesRef.current
          .filter((item) => currentSelected.has(item.page))
          .map((item) => item.page);
      } else {
        onChangeSelected(new Set([pageNumber]));
        lastClickedRef.current = pageNumber;
        targetPages = [pageNumber];
      }
      setContextMenu({
        x: event.clientX,
        y: event.clientY,
        targetPages,
        anchorPage: pageNumber,
      });
    },
    [onChangeSelected],
  );

  // 在空白网格区右键：若已有选区则直接呼出选区菜单
  const handleGridBackgroundContextMenu = useCallback((event: React.MouseEvent) => {
    const currentSelected = selectedPagesRef.current;
    if (currentSelected.size === 0) {
      return;
    }
    event.preventDefault();
    const targetPages = orderedPagesRef.current
      .filter((item) => currentSelected.has(item.page))
      .map((item) => item.page);
    setContextMenu({
      x: event.clientX,
      y: event.clientY,
      targetPages,
      anchorPage: targetPages.length === 1 ? targetPages[0] : null,
    });
  }, []);

  const selectAll = () => onChangeSelected(new Set(orderedPages.map((page) => page.page)));
  const invertSelection = () =>
    onChangeSelected(
      new Set(orderedPages.filter((page) => !selectedPages.has(page.page)).map((page) => page.page)),
    );
  const clearSelection = () => onChangeSelected(new Set());

  const stepThumbSize = (delta: number) => {
    setThumbSize((prev) => clampThumbSize(prev + delta));
  };

  const cycleThumbPreset = () => {
    const currentIndex = THUMB_SIZE_PRESETS.findIndex((preset) => thumbSize <= preset.sizePx + 12);
    const nextPreset =
      THUMB_SIZE_PRESETS[(currentIndex < 0 ? 0 : currentIndex + 1) % THUMB_SIZE_PRESETS.length];
    setThumbSize(nextPreset.sizePx);
  };

  // 计算右键菜单作用页集的实时方向 / 镜像 / 删页汇总（随右键点击即时更新高亮）
  const contextMenuSummary = useMemo(() => {
    if (!contextMenu) {
      return null;
    }
    const activeTargets = contextMenu.targetPages.filter((pageNum) => !deletedPages.has(pageNum));
    const deletedTargets = contextMenu.targetPages.filter((pageNum) => deletedPages.has(pageNum));

    let orientation: PdfOrientation | "mixed" = 0;
    if (activeTargets.length > 0) {
      const first = normalizeOrientation(defaultTo(pageRotations[activeTargets[0]], 0));
      orientation = activeTargets.every(
        (pageNum) => normalizeOrientation(defaultTo(pageRotations[pageNum], 0)) === first,
      )
        ? first
        : "mixed";
    }

    let mirrored: boolean | "mixed" = false;
    if (activeTargets.length > 0) {
      const first = Boolean(pageMirrors[activeTargets[0]]);
      mirrored = activeTargets.every((pageNum) => Boolean(pageMirrors[pageNum]) === first)
        ? first
        : "mixed";
    }

    const hasTransform = activeTargets.some(
      (pageNum) =>
        normalizeOrientation(defaultTo(pageRotations[pageNum], 0)) !== 0 || Boolean(pageMirrors[pageNum]),
    );

    return {
      activeTargets,
      deletedTargets,
      orientation,
      mirrored,
      hasTransform,
    };
  }, [contextMenu, deletedPages, pageRotations, pageMirrors]);

  const movingSet = useMemo(
    () => new Set(defaultTo(activeDrag?.movingPages, [])),
    [activeDrag],
  );

  // 自适应统一行高：有竖页时等于竖页高度；纯横页（如 PPT PDF）时自动收紧到横页实际高度，绝不上下留白
  const rowStageHeight = useMemo(() => {
    let maxVisualH = 0;
    for (const page of visiblePages) {
      const orientation = defaultTo(pageRotations[page.page], 0);
      const isQuarterTurn = orientation === 90 || orientation === -90;
      const safeW = Math.max(1, page.widthPt);
      const safeH = Math.max(1, page.heightPt);
      const { visualH } = computeEqualAreaVisualBox(
        isQuarterTurn ? safeH : safeW,
        isQuarterTurn ? safeW : safeH,
        thumbSize,
      );
      if (visualH > maxVisualH) {
        maxVisualH = visualH;
      }
    }
    return maxVisualH > 0 ? maxVisualH : thumbSize;
  }, [visiblePages, pageRotations, thumbSize]);

  const tierLabel = thumbSizeTierLabel(thumbSize);
  const reservePixelRow = useMemo(
    () =>
      visiblePages.some(
        (item) => !item.text && !isNull(item.widthPx) && !isNull(item.heightPx),
      ),
    [visiblePages],
  );

  return (
    <div className="space-y-2">
      {/* 极简顶栏：左侧仅留「全选 / 反选 / 取消选择」，右侧计数与缩略图大小控制 */}
      <div className="flex flex-wrap items-center justify-between gap-2.5">
        <div className="flex flex-wrap items-center gap-1.5">
          <QuickChip label="全选" onClick={selectAll} />
          <QuickChip label="反选" onClick={invertSelection} />
          <QuickChip
            label="取消选择"
            disabled={selectedPages.size === 0}
            onClick={clearSelection}
          />
        </div>

        <div className="flex flex-wrap items-center gap-3">
          <div className="text-[12px] text-[var(--muted-foreground)] tabular-nums">
            {selectedPages.size > 0 ? (
              <span>
                已选{" "}
                <strong className="font-semibold text-[var(--primary)]">
                  {selectedPages.size}
                </strong>{" "}
                / {orderedPages.length} 页 · 右键设置操作
              </span>
            ) : (
              <span>共 {orderedPages.length} 页 · 拖拽排序 · 右键操作</span>
            )}
          </div>

          {/* 缩略图大小控制条 */}
          <div
            className="flex items-center gap-1.5 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2 py-1"
            title={`缩略图高度：${thumbSize}px`}
          >
            <button
              type="button"
              disabled={thumbSize <= THUMB_SIZE_MIN_PX}
              onClick={() => stepThumbSize(-THUMB_SIZE_BUTTON_STEP_PX)}
              aria-label="缩小缩略图"
              title="缩小缩略图"
              className="flex h-5 w-5 items-center justify-center rounded text-[var(--muted-foreground)] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)] disabled:opacity-30"
            >
              <ZoomOut className="h-3.5 w-3.5" />
            </button>
            <Slider
              size="sm"
              min={THUMB_SIZE_MIN_PX}
              max={THUMB_SIZE_MAX_PX}
              step={THUMB_SIZE_STEP_PX}
              value={thumbSize}
              ariaLabel="缩略图大小"
              onChange={setThumbSize}
              className="w-24 sm:w-28"
            />
            <button
              type="button"
              disabled={thumbSize >= THUMB_SIZE_MAX_PX}
              onClick={() => stepThumbSize(THUMB_SIZE_BUTTON_STEP_PX)}
              aria-label="放大缩略图"
              title="放大缩略图"
              className="flex h-5 w-5 items-center justify-center rounded text-[var(--muted-foreground)] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)] disabled:opacity-30"
            >
              <ZoomIn className="h-3.5 w-3.5" />
            </button>
            <button
              type="button"
              onClick={cycleThumbPreset}
              title={`当前高度 ${thumbSize}px，点击在 小 / 中 / 大 / 超大 / 特大 间切换`}
              className="min-w-[30px] rounded bg-[var(--surface-hover)] px-1.5 py-0.5 text-center text-[11px] font-medium text-[var(--foreground)]/85 transition-colors hover:bg-[color-mix(in_srgb,var(--primary)_14%,var(--surface-hover))] hover:text-[var(--primary)]"
            >
              {tierLabel}
            </button>
          </div>
        </div>
      </div>

      {/* 逐页纯内存真缩略图无缝网格：去掉每页独立圆角框，用清晰 1px 网格线分割页面，等高等面积排布 */}
      <div
        ref={scrollRootRef}
        onContextMenu={handleGridBackgroundContextMenu}
        className="flex max-h-[72vh] min-h-[360px] flex-wrap content-start items-stretch overflow-y-auto rounded-xl border border-[color-mix(in_srgb,var(--foreground)_22%,transparent)] bg-[var(--rail)]/70"
      >
        {visiblePages.map((page, visualIdx) => {
          const explicitSelected = selectedPages.has(page.page);
          const isDeleted = deletedPages.has(page.page);
          const isResized = !isDeleted && (defaultTo(resizedPageSet?.has(page.page), false));
          const orientation: PdfOrientation = defaultTo(pageRotations[page.page], 0);
          const mirrored = Boolean(pageMirrors[page.page]);
          const isBeingDragged = movingSet.has(page.page);
          const dropEdge =
            dropIndicator && dropIndicator.targetPage === page.page ? dropIndicator.edge : null;

          return (
            <PdfThumbnailCard
              key={page.page}
              doc={pdfDoc}
              scrollRootRef={scrollRootRef}
              page={page}
              visualPosition={visualIdx + 1}
              thumbSize={thumbSize}
              rowStageHeight={rowStageHeight}
              settledThumbSize={settledThumbSize}
              reservePixelRow={reservePixelRow}
              explicitSelected={explicitSelected}
              isDeleted={isDeleted}
              isResized={isResized}
              resizeBadge={resizeBadge}
              orientation={orientation}
              mirrored={mirrored}
              isBeingDragged={isBeingDragged}
              dropEdge={dropEdge}
              onPointerDown={(event) => handleCardPointerDown(page.page, event)}
              onContextMenu={(event) => handleCardContextMenu(page.page, event)}
              onToggle={(shiftKey) => handleTogglePage(page.page, shiftKey)}
              onPreview={() => setModalPage(page.page)}
            />
          );
        })}
      </div>

      {!expanded && orderedPages.length > INITIAL_VISIBLE_CAP && (
        <div className="text-center">
          <button
            type="button"
            onClick={() => setExpanded(true)}
            className="text-[12px] font-medium text-[var(--primary)] hover:underline"
          >
            展开其余 {orderedPages.length - INITIAL_VISIBLE_CAP} 页（共 {orderedPages.length} 页）
          </button>
        </div>
      )}

      {/* 拖拽排序跟随浮标 */}
      {activeDrag && (
        <div
          style={{
            left: `${activeDrag.clientX + 14}px`,
            top: `${activeDrag.clientY + 14}px`,
          }}
          className="pointer-events-none fixed z-50 inline-flex items-center gap-1.5 rounded-lg border border-[var(--primary)]/50 bg-[var(--surface)]/96 px-2.5 py-1.5 text-[12px] font-semibold text-[var(--primary)] shadow-[0_8px_24px_rgba(15,23,42,0.22)] backdrop-blur-sm"
        >
          <GripVertical className="h-3.5 w-3.5" />
          <span>
            {activeDrag.movingPages.length === 1
              ? `移动原第 #${activeDrag.movingPages[0]} 页`
              : `移动 ${activeDrag.movingPages.length} 页`}
          </span>
        </div>
      )}

      {/* 右键操作菜单 */}
      {contextMenu && contextMenuSummary && (
        <PdfPageContextMenu
          x={contextMenu.x}
          y={contextMenu.y}
          targetPages={contextMenu.targetPages}
          activeTargetCount={contextMenuSummary.activeTargets.length}
          deletedTargetCount={contextMenuSummary.deletedTargets.length}
          orientation={contextMenuSummary.orientation}
          mirrored={contextMenuSummary.mirrored}
          hasTransform={contextMenuSummary.hasTransform}
          resizeBadge={resizeBadge}
          onSelectOrientation={(next) =>
            onSetPagesOrientation(contextMenuSummary.activeTargets, next)
          }
          onSelectMirrored={(next) => onSetPagesMirrored(contextMenuSummary.activeTargets, next)}
          onResetTransform={() => onResetPagesTransform(contextMenuSummary.activeTargets)}
          onExtractSelected={() => onExtractPages(contextMenuSummary.activeTargets)}
          onOpenResizeDialog={onOpenResizeDialog}
          onDeleteTargets={() => onDeletePages(contextMenuSummary.activeTargets)}
          onRestoreTargets={() => onRestorePages(contextMenuSummary.deletedTargets)}
          onPreviewPage={
            docReadyForPreview(pdfDoc, contextMenu.anchorPage)
              ? () => setModalPage(contextMenu.anchorPage)
              : undefined
          }
          onClose={() => setContextMenu(null)}
        />
      )}

      {/* 纯内存高清单页预览弹层（按当前视觉顺序翻页） */}
      {!isNull(modalPage) && (
        <PdfPageModal
          doc={pdfDoc}
          pages={orderedPages}
          pageNumber={modalPage}
          selected={selectedPages.has(modalPage)}
          deleted={deletedPages.has(modalPage)}
          orientation={defaultTo(pageRotations[modalPage], 0)}
          mirrored={Boolean(pageMirrors[modalPage])}
          onToggleSelect={(targetPage) => handleTogglePage(targetPage, false)}
          onSetOrientation={(targetPage, next) => onSetPagesOrientation([targetPage], next)}
          onSetMirrored={(targetPage, next) => onSetPagesMirrored([targetPage], next)}
          onToggleDeletePage={onToggleDeletePage}
          onNavigate={(targetPage) => setModalPage(targetPage)}
          onClose={() => setModalPage(null)}
        />
      )}
    </div>
  );
}

function docReadyForPreview(doc: PDFDocumentProxy | null, anchorPage: number | null): boolean {
  return Boolean(doc && !isNull(anchorPage));
}

interface PdfThumbnailCardProps {
  doc: PDFDocumentProxy | null;
  scrollRootRef: React.RefObject<HTMLDivElement | null>;
  page: PdfPageDetail;
  visualPosition: number;
  thumbSize: number;
  rowStageHeight: number;
  settledThumbSize: number;
  reservePixelRow: boolean;
  explicitSelected: boolean;
  isDeleted: boolean;
  isResized: boolean;
  resizeBadge: string | null;
  orientation: PdfOrientation;
  mirrored: boolean;
  isBeingDragged: boolean;
  dropEdge: "before" | "after" | null;
  onPointerDown: (event: React.PointerEvent<HTMLDivElement>) => void;
  onContextMenu: (event: React.MouseEvent) => void;
  onToggle: (shiftKey: boolean) => void;
  onPreview: () => void;
}

function PdfThumbnailCard({
  doc,
  scrollRootRef,
  page,
  visualPosition,
  thumbSize,
  rowStageHeight,
  settledThumbSize,
  reservePixelRow,
  explicitSelected,
  isDeleted,
  isResized,
  resizeBadge,
  orientation,
  mirrored,
  isBeingDragged,
  dropEdge,
  onPointerDown,
  onContextMenu,
  onToggle,
  onPreview,
}: PdfThumbnailCardProps) {
  const cardRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const renderedMaxPxRef = useRef<number>(0);
  const lastDocRef = useRef<PDFDocumentProxy | null>(null);
  const [inView, setInView] = useState(false);
  const [rendered, setRendered] = useState(false);

  const safeW = Math.max(1, page.widthPt);
  const safeH = Math.max(1, page.heightPt);
  const isQuarterTurn = orientation === 90 || orientation === -90;
  const effectiveW = isQuarterTurn ? safeH : safeW;
  const effectiveH = isQuarterTurn ? safeW : safeH;

  // 等面积基准缩放：竖页/横页/方页保持一致视觉面积，旋转前后纸张与字号零膨胀，卡片宽紧贴纸张、高统一为 rowStageHeight
  const { visualW, visualH } = computeEqualAreaVisualBox(effectiveW, effectiveH, thumbSize);
  const innerW = isQuarterTurn ? visualH : visualW;
  const innerH = isQuarterTurn ? visualW : visualH;
  const stageW = Math.max(MIN_STAGE_WIDTH_PX, visualW);
  const stageH = rowStageHeight;

  // 停手后的目标渲染分辨率（按等面积实际像素动态匹配，保持 HiDPI 锐利）
  const { visualW: settledVisualW, visualH: settledVisualH } = computeEqualAreaVisualBox(
    effectiveW,
    effectiveH,
    settledThumbSize,
  );
  const settledInnerW = isQuarterTurn ? settledVisualH : settledVisualW;
  const settledInnerH = isQuarterTurn ? settledVisualW : settledVisualH;
  const settledRenderMaxPx = Math.max(settledInnerW, settledInnerH);

  // 实时跟踪当前卡片是否在滚动视口内：拖动缩略图滑块时只重绘视口内可见页
  useEffect(() => {
    const node = cardRef.current;
    if (!node) {
      return;
    }
    const observer = new IntersectionObserver(
      (entries) => {
        const visible = entries.some((entry) => entry.isIntersecting);
        setInView(visible);
      },
      {
        root: scrollRootRef.current,
        rootMargin: "220px",
      },
    );
    observer.observe(node);
    return () => observer.disconnect();
  }, [scrollRootRef]);

  useEffect(() => {
    if (lastDocRef.current !== doc) {
      lastDocRef.current = doc;
      renderedMaxPxRef.current = 0;
      setRendered(false);
    }
  }, [doc]);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!inView || !doc || !canvas) {
      return;
    }
    const alreadySharpEnough =
      renderedMaxPxRef.current > 0 &&
      Math.abs(settledRenderMaxPx - renderedMaxPxRef.current) < 20;
    if (alreadySharpEnough) {
      return;
    }

    const controller = new AbortController();
    void renderPdfPageToCanvas({
      doc,
      pageNumber: page.page,
      canvas,
      maxCssWidth: settledInnerW,
      maxCssHeight: settledInnerH,
      applyCssSize: false,
      signal: controller.signal,
    }).then((ok) => {
      if (!controller.signal.aborted && ok) {
        renderedMaxPxRef.current = settledRenderMaxPx;
        setRendered(true);
      }
    });

    return () => {
      controller.abort();
    };
  }, [inView, doc, page.page, settledInnerW, settledInnerH, settledRenderMaxPx]);

  const originalOrientation = normalizeOrientation(page.rotation);
  const metrics = resolvePageViewingMetrics(page, orientation);
  const footerMaxW = Math.max(stageW + 22, 88);
  const mmDisplayLine =
    metrics.paperName && footerMaxW >= 116
      ? `${metrics.paperName} · ${metrics.compactMmText}`
      : metrics.compactMmText;
  const hasPixelInfo = !isNull(metrics.widthPx) && !isNull(metrics.heightPx);
  const pxDisplayLine = hasPixelInfo
    ? footerMaxW >= 156 && metrics.dpi
      ? `${metrics.widthPx}×${metrics.heightPx} px · ${metrics.dpi} DPI`
      : `${metrics.widthPx}×${metrics.heightPx} px`
    : "";
  const sizeHoverTitle = hasPixelInfo
    ? `第 ${visualPosition} 页（图片页）· 实际尺寸 ${metrics.titledMmText} · 分辨率 ${metrics.widthPx}×${metrics.heightPx} px${metrics.dpi ? `（约 ${metrics.dpi} DPI）` : ""}`
    : `第 ${visualPosition} 页（${page.text ? "文字页" : "矢量/空白页"}）· 实际尺寸 ${metrics.titledMmText}`;
  const movedFromOriginal = visualPosition !== page.page;

  // 只要此页有任何变化（调序 / 旋转 / 镜像 / 统一尺寸 / 标记删除），左上角即显示修改圆点
  const modReasons: string[] = [];
  if (movedFromOriginal) {
    modReasons.push(`顺序调整（原第 ${page.page} 页）`);
  }
  if (orientation !== 0) {
    modReasons.push(orientationTooltip(orientation));
  }
  if (mirrored) {
    modReasons.push("左右镜像");
  }
  if (isResized) {
    modReasons.push(resizeBadge ? `统一尺寸 ${resizeBadge}` : "统一尺寸");
  }
  if (isDeleted) {
    modReasons.push("标记删除");
  }
  const isModified = modReasons.length > 0;

  // CSS 从右往左生效：先 scaleX(-1) 左右镜像，再 rotate(θdeg) 旋转，与导出管线 mirror → rotate 一致
  const sheetTransform = [
    orientation !== 0 ? `rotate(${orientation}deg)` : "",
    mirrored ? "scaleX(-1)" : "",
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <div
      ref={cardRef}
      data-pdf-page={page.page}
      title={sizeHoverTitle}
      role="button"
      tabIndex={0}
      onPointerDown={onPointerDown}
      onContextMenu={onContextMenu}
      onClick={(event) => onToggle(event.shiftKey)}
      onDoubleClick={(event) => {
        event.stopPropagation();
        onPreview();
      }}
      onKeyDown={(event) => {
        if (event.key === "Enter" || event.key === " ") {
          event.preventDefault();
          onToggle(event.shiftKey);
        }
      }}
      className={cn(
        "group relative flex shrink-0 cursor-grab flex-col items-center border-r border-b border-[color-mix(in_srgb,var(--foreground)_22%,transparent)] px-4 py-3.5 text-center transition-colors duration-120 select-none active:cursor-grabbing focus-visible:z-10 focus-visible:outline-2 focus-visible:outline-[var(--primary)]",
        isBeingDragged && "opacity-35",
        isDeleted
          ? explicitSelected
            ? "bg-[color-mix(in_srgb,var(--danger)_13%,var(--surface))] shadow-[inset_0_0_0_2px_var(--danger)]"
            : "bg-[color-mix(in_srgb,var(--danger)_7%,var(--bg))]"
          : explicitSelected
            ? "z-[1] bg-[color-mix(in_srgb,var(--primary)_12%,var(--surface))] shadow-[inset_0_0_0_2px_var(--primary)]"
            : "bg-[var(--surface-hover)]/55 hover:bg-[var(--surface-hover)]",
      )}
    >
      {/* 拖拽插入位竖向发光指示条（紧贴网格分割线） */}
      {dropEdge && (
        <div
          aria-hidden="true"
          className={cn(
            "pointer-events-none absolute top-0 bottom-0 z-20 w-[3px] bg-[var(--primary)] shadow-[0_0_8px_var(--primary)]",
            dropEdge === "before" ? "-left-[1.5px]" : "-right-[1.5px]",
          )}
        >
          <span className="absolute top-0 left-1/2 h-2 w-2 -translate-x-1/2 rounded-full bg-[var(--primary)]" />
          <span className="absolute bottom-0 left-1/2 h-2 w-2 -translate-x-1/2 rounded-full bg-[var(--primary)]" />
        </div>
      )}

      {/* 左上角「已修改」圆点标记（任何修改均亮起：调序 / 旋转 / 镜像 / 改尺寸 / 删页） */}
      {isModified && (
        <span
          title={`已修改：${modReasons.join("、")}`}
          aria-label={`此页已修改：${modReasons.join("、")}`}
          className={cn(
            "absolute top-2 left-2 z-10 h-2.5 w-2.5 rounded-full ring-2 ring-[var(--bg)] shadow-xs",
            isDeleted ? "bg-[var(--danger)]" : "bg-[var(--warning)]",
          )}
        />
      )}

      {/* 右上角选中勾标 */}
      <span
        className={cn(
          "absolute top-2 right-2 z-10 flex h-4.5 w-4.5 items-center justify-center rounded-full border transition-all duration-120",
          explicitSelected
            ? isDeleted
              ? "border-[var(--danger)] bg-[var(--danger)] text-white"
              : "border-[var(--primary)] bg-[var(--primary)] text-white"
            : "border-[var(--border-strong)] bg-[var(--surface)]/90 opacity-0 group-hover:opacity-100",
        )}
      >
        {explicitSelected && <Check className="h-2.5 w-2.5 stroke-[3]" />}
      </span>

      {/* 等高缩略图舞台：高度固定为 rowStageHeight，宽度按等面积比例自然贴合（上限 2× 高度） */}
      <div
        style={{ width: `${stageW}px`, height: `${stageH}px` }}
        className="relative flex items-center justify-center"
      >
        <div
          style={{
            width: `${innerW}px`,
            height: `${innerH}px`,
            transform: sheetTransform || undefined,
          }}
          className={cn(
            "relative shrink-0 overflow-hidden rounded-[2px] bg-white ring-1 transition-transform duration-250 ease-out",
            isDeleted
              ? "opacity-40 grayscale-[45%] ring-[var(--danger)]/60 shadow-none"
              : explicitSelected
                ? "ring-[var(--primary)]/70 shadow-[0_3px_10px_rgba(15,23,42,0.18)]"
                : "ring-black/28 shadow-[0_2px_8px_rgba(15,23,42,0.18)] dark:ring-white/25 dark:shadow-[0_3px_12px_rgba(0,0,0,0.5)]",
          )}
        >
          {!rendered && (
            <div className="absolute inset-0 flex flex-col justify-center gap-1.5 bg-[var(--surface)] p-2">
              {page.text ? (
                <>
                  <span className="h-[2.5px] w-4/5 rounded-full bg-[var(--foreground)]/20" />
                  <span className="h-[2.5px] w-full rounded-full bg-[var(--foreground)]/14" />
                  <span className="h-[2.5px] w-3/4 rounded-full bg-[var(--foreground)]/14" />
                  <span className="h-[2.5px] w-5/6 rounded-full bg-[var(--foreground)]/10" />
                </>
              ) : (
                <div className="flex h-full w-full items-center justify-center rounded-[2px] bg-[color-mix(in_srgb,var(--primary)_9%,var(--surface-hover))]">
                  <ImageIcon className="h-4 w-4 text-[var(--primary)]/50" />
                </div>
              )}
            </div>
          )}

          <canvas
            ref={canvasRef}
            className={cn(
              "block h-full w-full object-contain transition-opacity duration-200",
              rendered ? "opacity-100" : "opacity-0",
            )}
          />
        </div>

        {/* 待删除中央状态徽标 */}
        {isDeleted && (
          <div className="pointer-events-none absolute inset-0 flex items-center justify-center">
            <span className="rounded-full border border-[var(--danger)]/45 bg-[var(--surface)]/95 px-2 py-0.5 text-[10.5px] font-semibold text-[var(--danger)] shadow-sm">
              待删除
            </span>
          </div>
        )}

        {/* 悬停右下角轻量放大镜按钮（不干扰整卡拖拽） */}
        {doc && (
          <button
            type="button"
            title="放大预览此页（双击卡片也可打开）"
            aria-label={`放大预览第 ${visualPosition} 页`}
            onClick={(event) => {
              event.stopPropagation();
              onPreview();
            }}
            onDoubleClick={(event) => event.stopPropagation()}
            className="absolute right-0.5 bottom-0.5 z-10 flex h-5.5 w-5.5 items-center justify-center rounded-md border border-[var(--border)] bg-[var(--surface)]/95 text-[var(--muted-foreground)] opacity-0 shadow-xs transition-all duration-120 group-hover:opacity-100 hover:text-[var(--primary)]"
          >
            <ZoomIn className="h-3 w-3" />
          </button>
        )}
      </div>

      {/* 固定行高页脚（确保每张卡片绝对等高，不因图标有无抖动行高） */}
      <div className="mt-2 flex h-[18px] items-center justify-center gap-1 font-mono text-[11px] font-semibold text-[var(--foreground)] tabular-nums">
        <span className={cn(isDeleted && "text-[var(--muted-foreground)] line-through")}>
          #{visualPosition}
        </span>
        {movedFromOriginal && (
          <span
            title={`原第 ${page.page} 页`}
            className="rounded bg-[var(--surface-hover)] px-1 text-[9.5px] font-normal text-[var(--muted-foreground)]"
          >
            原{page.page}
          </span>
        )}
        {!isDeleted && orientation !== 0 ? (
          <span
            title={orientationTooltip(orientation)}
            className="inline-flex h-4 w-4 items-center justify-center rounded bg-[color-mix(in_srgb,var(--primary)_13%,transparent)] text-[var(--primary)]"
          >
            <OrientationAIcon orientation={orientation} className="h-3 w-3" strokeWidth={1.95} />
          </span>
        ) : !isDeleted && originalOrientation !== 0 ? (
          <span
            title={`原方向：${orientationTooltip(originalOrientation)}`}
            className="inline-flex h-4 w-4 items-center justify-center rounded bg-[var(--surface-hover)] text-[var(--muted-foreground)]"
          >
            <OrientationAIcon
              orientation={originalOrientation}
              className="h-3 w-3"
              strokeWidth={1.95}
            />
          </span>
        ) : null}
        {!isDeleted && mirrored && (
          <span
            title="左右镜像"
            className="inline-flex h-4 w-4 items-center justify-center rounded bg-[color-mix(in_srgb,var(--primary)_13%,transparent)] text-[var(--primary)]"
          >
            <MirrorRIcon mirrored className="h-3 w-3" strokeWidth={1.95} />
          </span>
        )}
      </div>
      <div
        style={{ maxWidth: `${footerMaxW}px` }}
        className="mt-0.5 h-[14px] truncate font-mono text-[9.5px] leading-[14px] text-[var(--muted-foreground)] tabular-nums"
      >
        {mmDisplayLine}
      </div>
      {reservePixelRow && (
        <div
          style={{ maxWidth: `${footerMaxW}px` }}
          className="h-[14px] truncate font-mono text-[9.5px] leading-[14px] text-[var(--primary)]/85 tabular-nums"
        >
          {pxDisplayLine}
        </div>
      )}
    </div>
  );
}

function QuickChip({
  label,
  disabled = false,
  onClick,
}: {
  label: string;
  disabled?: boolean;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      disabled={disabled}
      onClick={onClick}
      className={cn(
        "rounded-md border border-[var(--border)] bg-[var(--surface)] px-2.5 py-1 text-[12px] font-medium text-[var(--foreground)]/85 transition-colors duration-120 hover:border-[var(--border-strong)] hover:bg-[var(--surface-hover)] disabled:cursor-not-allowed disabled:opacity-40 disabled:hover:border-[var(--border)] disabled:hover:bg-[var(--surface)]",
      )}
    >
      {label}
    </button>
  );
}
