import { Maximize2, Scissors, Trash2, Undo2, ZoomIn } from "lucide-react";
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { OrientationControlBar } from "@/components/pdf/PdfOrientationIcons";
import { cn } from "@/lib/cn";
import type { PdfOrientation } from "@/lib/pdfSpec";

export interface PdfPageContextMenuProps {
  /** 屏幕坐标（鼠标右键落点） */
  x: number;
  y: number;
  /** 本次右键菜单作用的原始页码列表（按当前视觉顺序排列） */
  targetPages: number[];
  /** 目标页中未删除的页数 */
  activeTargetCount: number;
  /** 目标页中已标记删除的页数 */
  deletedTargetCount: number;
  /** 目标页的统一方向（多页不一致时为 `"mixed"`） */
  orientation: PdfOrientation | "mixed";
  /** 目标页的统一镜像状态（多页不一致时为 `"mixed"`） */
  mirrored: boolean | "mixed";
  /** 目标页中是否含任意旋转或镜像修改 */
  hasTransform: boolean;
  /** 当前文档是否已开启尺寸统一，以及当前纸型提示 */
  resizeBadge: string | null;
  onSelectOrientation: (orientation: PdfOrientation) => void;
  onSelectMirrored: (mirrored: boolean) => void;
  onResetTransform: () => void;
  onExtractSelected: () => void;
  onOpenResizeDialog: () => void;
  onDeleteTargets: () => void;
  onRestoreTargets: () => void;
  onPreviewPage?: () => void;
  onClose: () => void;
}

/**
 * PDF 页面右键菜单：
 * - 顶部内嵌紧凑 `A` 四向方向图标组 + `R / Я` 镜像图标组（无 90 / 270 文字，调整时保持菜单展开便于连点组合）；
 * - 下方提供提取为新 PDF、统一页面尺寸、放大预览、标记删除 / 恢复与复原方向等常用动作；
 * - 自动贴边防溢出，支持 Esc、外部点击与窗口失焦关闭。
 */
export function PdfPageContextMenu({
  x,
  y,
  targetPages,
  activeTargetCount,
  deletedTargetCount,
  orientation,
  mirrored,
  hasTransform,
  resizeBadge,
  onSelectOrientation,
  onSelectMirrored,
  onResetTransform,
  onExtractSelected,
  onOpenResizeDialog,
  onDeleteTargets,
  onRestoreTargets,
  onPreviewPage,
  onClose,
}: PdfPageContextMenuProps) {
  const menuRef = useRef<HTMLDivElement | null>(null);
  const [position, setPosition] = useState<{ left: number; top: number }>({ left: x, top: y });

  // 按实际渲染尺寸自动避开窗口右侧与底部边缘
  useLayoutEffect(() => {
    const node = menuRef.current;
    if (!node) {
      return;
    }
    const rect = node.getBoundingClientRect();
    const margin = 10;
    const clampedLeft = Math.max(margin, Math.min(x, window.innerWidth - rect.width - margin));
    const clampedTop = Math.max(margin, Math.min(y, window.innerHeight - rect.height - margin));
    setPosition({ left: clampedLeft, top: clampedTop });
  }, [x, y, activeTargetCount, deletedTargetCount, hasTransform]);

  useEffect(() => {
    const handlePointerDown = (event: PointerEvent) => {
      if (menuRef.current && !menuRef.current.contains(event.target as Node)) {
        onClose();
      }
    };
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        onClose();
      }
    };
    const handleBlur = () => onClose();

    window.addEventListener("pointerdown", handlePointerDown, true);
    window.addEventListener("keydown", handleKeyDown);
    window.addEventListener("blur", handleBlur);
    return () => {
      window.removeEventListener("pointerdown", handlePointerDown, true);
      window.removeEventListener("keydown", handleKeyDown);
      window.removeEventListener("blur", handleBlur);
    };
  }, [onClose]);

  const count = targetPages.length;
  const headerText = count === 1 ? `第 ${targetPages[0]} 页` : `已选 ${count} 页`;

  return (
    <div
      ref={menuRef}
      role="menu"
      style={{ left: `${position.left}px`, top: `${position.top}px` }}
      onContextMenu={(event) => event.preventDefault()}
      className="fixed z-50 w-[238px] overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)]/98 p-1.5 text-[12.5px] text-[var(--foreground)] shadow-[0_14px_38px_rgba(15,23,42,0.22)] backdrop-blur-md select-none"
    >
      {/* 作用对象提示 */}
      <div className="flex items-center justify-between px-2 py-1 text-[11px] font-medium text-[var(--muted-foreground)]">
        <span>{headerText}</span>
        {deletedTargetCount > 0 && (
          <span className="text-[var(--danger)]">含 {deletedTargetCount} 页待删除</span>
        )}
      </div>

      {/* 方向（A 四向图标）与左右镜像（R / Я 图标） */}
      {activeTargetCount > 0 && (
        <div className="my-0.5 rounded-lg bg-[var(--bg)]/65 px-2 py-2">
          <div className="mb-1.5 flex items-center justify-between text-[11px] text-[var(--muted-foreground)]">
            <span>方向与镜像</span>
            {hasTransform && (
              <button
                type="button"
                onClick={onResetTransform}
                className="text-[11px] font-medium text-[var(--primary)] hover:underline"
              >
                复原
              </button>
            )}
          </div>
          <div className="flex justify-center">
            <OrientationControlBar
              size="sm"
              orientation={orientation}
              mirrored={mirrored}
              onSelectOrientation={onSelectOrientation}
              onSelectMirrored={onSelectMirrored}
            />
          </div>
        </div>
      )}

      <div className="my-1 h-px bg-[var(--border)]/80" />

      {/* 常用文档编辑动作 */}
      {onPreviewPage && (
        <MenuRow
          icon={<ZoomIn className="h-3.5 w-3.5" />}
          label="放大预览"
          onClick={() => {
            onClose();
            onPreviewPage();
          }}
        />
      )}

      {activeTargetCount > 0 && (
        <MenuRow
          icon={<Scissors className="h-3.5 w-3.5" />}
          label={count === 1 ? "提取此页为新 PDF…" : `提取所选 ${activeTargetCount} 页为新 PDF…`}
          onClick={() => {
            onClose();
            onExtractSelected();
          }}
        />
      )}

      <MenuRow
        icon={<Maximize2 className="h-3.5 w-3.5" />}
        label="统一页面尺寸…"
        trailing={
          resizeBadge ? (
            <span className="rounded bg-[color-mix(in_srgb,var(--primary)_13%,transparent)] px-1.5 py-0.2 font-mono text-[10.5px] font-semibold text-[var(--primary)] transition-colors group-hover/menuitem:bg-white/20 group-hover/menuitem:text-[var(--primary-foreground)]">
              {resizeBadge}
            </span>
          ) : undefined
        }
        onClick={() => {
          onClose();
          onOpenResizeDialog();
        }}
      />

      <div className="my-1 h-px bg-[var(--border)]/80" />

      {/* 删页 / 恢复 */}
      {activeTargetCount > 0 && (
        <MenuRow
          icon={<Trash2 className="h-3.5 w-3.5" />}
          label={activeTargetCount === 1 ? "标记删除此页" : `标记删除所选（${activeTargetCount} 页）`}
          tone="danger"
          onClick={() => {
            onClose();
            onDeleteTargets();
          }}
        />
      )}

      {deletedTargetCount > 0 && (
        <MenuRow
          icon={<Undo2 className="h-3.5 w-3.5" />}
          label={deletedTargetCount === 1 ? "恢复此页" : `恢复所选（${deletedTargetCount} 页）`}
          tone="success"
          onClick={() => {
            onClose();
            onRestoreTargets();
          }}
        />
      )}
    </div>
  );
}

function MenuRow({
  icon,
  label,
  trailing,
  tone = "default",
  onClick,
}: {
  icon: React.ReactNode;
  label: string;
  trailing?: React.ReactNode;
  tone?: "default" | "danger" | "success";
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      role="menuitem"
      onClick={onClick}
      className={cn(
        "group/menuitem flex w-full cursor-pointer items-center justify-between gap-2 rounded-md px-2.5 py-1.5 text-left text-[12.5px] font-medium transition-colors duration-100",
        tone === "danger"
          ? "text-[var(--danger)] hover:bg-[var(--danger)] hover:text-white"
          : tone === "success"
            ? "text-[var(--success)] hover:bg-[var(--success)] hover:text-white"
            : "text-[var(--foreground)] hover:bg-[var(--primary)] hover:text-[var(--primary-foreground)]",
      )}
    >
      <span className="flex min-w-0 items-center gap-2">
        <span
          className={cn(
            "transition-colors",
            tone === "default" &&
              "text-[var(--muted-foreground)] group-hover/menuitem:text-[var(--primary-foreground)]",
          )}
        >
          {icon}
        </span>
        <span className="truncate">{label}</span>
      </span>
      {trailing}
    </button>
  );
}
