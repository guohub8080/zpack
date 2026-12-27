import { ArrowDown, ArrowUp, GripVertical } from "lucide-react";
import { ArtIcon } from "@/components/ui/ArtIcon";
import { SortableDragHandle, SortableItem, SortableList } from "@/components/ui/Sortable";
import { humanSize } from "@/lib/format";
import type { TrackedEntry } from "@/types/app";
import { isNull } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

interface FileListCardProps {
  entries: TrackedEntry[];
  onRemove: (path: string) => void;
  onMove?: (fromIndex: number, toIndex: number) => void;
}

function formatEntrySize(entry: TrackedEntry): string {
  if (entry.sizing) {
    return "计算中…";
  }
  if (entry.isDir && (isNull(entry.size) || entry.size === 0)) {
    return "文件夹";
  }
  return humanSize(defaultTo(entry.size, 0));
}

/** 统一单卡片清单：原版蓝纸文件 / 琥珀文件夹图钉 + 完整路径自动换行 + hover 同槽交叉淡换为红底减号徽章；传入 onMove 时自动启用 shadcn 风格 @dnd-kit 拖拽排序 */
export function FileListCard({ entries, onRemove, onMove }: FileListCardProps) {
  const canDragSort = Boolean(onMove) && entries.length > 1;

  const renderRowBody = (entry: TrackedEntry, idx: number, showHandle: boolean) => {
    const sizeLabel = formatEntrySize(entry);
    return (
      <>
        {showHandle && <SortableDragHandle />}

        <ArtIcon kind={entry.isDir ? "folder" : "file"} className="h-[16px] w-[16px]" />

        <div
          className={
            canDragSort
              ? "min-w-0 flex-1 break-all font-mono text-[12px] leading-relaxed text-[var(--foreground)]"
              : "min-w-0 flex-1 select-text break-all font-mono text-[12px] leading-relaxed text-[var(--foreground)]"
          }
        >
          {entry.path}
        </div>

        {onMove && entries.length > 1 && (
          <div
            data-no-drag="true"
            className="flex shrink-0 items-center gap-0.5 opacity-0 transition-opacity duration-120 group-hover:opacity-100"
          >
            <button
              type="button"
              disabled={idx === 0}
              onClick={() => onMove(idx, idx - 1)}
              aria-label="上移一项"
              title="上移"
              className="rounded-md p-1 text-[var(--muted-foreground)] transition-colors hover:bg-[var(--surface)] hover:text-[var(--foreground)] disabled:opacity-25"
            >
              <ArrowUp className="h-3.5 w-3.5" />
            </button>
            <button
              type="button"
              disabled={idx === entries.length - 1}
              onClick={() => onMove(idx, idx + 1)}
              aria-label="下移一项"
              title="下移"
              className="rounded-md p-1 text-[var(--muted-foreground)] transition-colors hover:bg-[var(--surface)] hover:text-[var(--foreground)] disabled:opacity-25"
            >
              <ArrowDown className="h-3.5 w-3.5" />
            </button>
          </div>
        )}

        {/* 右侧尾槽：静默显示等宽体积，hover 交叉淡换为原版红底减号移除徽章 */}
        <div
          data-no-drag="true"
          className="relative flex h-6 min-w-[68px] shrink-0 items-center justify-end"
        >
          <span className="font-mono text-[12px] tabular-nums text-[var(--muted-foreground)] transition-opacity duration-120 group-hover:opacity-0">
            {sizeLabel}
          </span>
          <button
            type="button"
            onClick={() => onRemove(entry.path)}
            aria-label={`移出 ${entry.path}`}
            title="移出清单"
            className="absolute right-0 flex h-6 w-6 translate-x-1 items-center justify-center rounded-md opacity-0 transition-all duration-120 group-hover:translate-x-0 group-hover:opacity-100 hover:scale-125 active:translate-y-[1px]"
          >
            <ArtIcon kind="remove-badge" className="h-[15px] w-[15px]" />
          </button>
        </div>
      </>
    );
  };

  if (canDragSort && onMove) {
    return (
      <div className="overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_1px_2px_rgba(15,23,42,0.03)]">
        <SortableList
          items={entries.map((entry) => entry.path)}
          onReorder={onMove}
          renderOverlay={(activePath) => {
            const activeEntry = entries.find((entry) => entry.path === activePath);
            if (!activeEntry) return null;
            return (
              <div className="flex select-none items-center gap-2.5 px-3 py-2.5">
                <GripVertical className="h-3.5 w-3.5 shrink-0 text-[var(--primary)]" />
                <ArtIcon
                  kind={activeEntry.isDir ? "folder" : "file"}
                  className="h-[16px] w-[16px]"
                />
                <div className="min-w-0 flex-1 truncate font-mono text-[12px] text-[var(--foreground)]">
                  {activeEntry.path}
                </div>
                <span className="shrink-0 font-mono text-[12px] tabular-nums text-[var(--muted-foreground)]">
                  {formatEntrySize(activeEntry)}
                </span>
              </div>
            );
          }}
        >
          <ul className="divide-y divide-[var(--border)]">
            {entries.map((entry, idx) => (
              <SortableItem
                key={entry.path}
                id={entry.path}
                as="li"
                className="group flex items-center gap-2.5 bg-[var(--surface)] px-3 py-2.5 transition-colors duration-100 hover:bg-[var(--surface-hover)]/70"
              >
                {renderRowBody(entry, idx, true)}
              </SortableItem>
            ))}
          </ul>
        </SortableList>
      </div>
    );
  }

  return (
    <div className="overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_1px_2px_rgba(15,23,42,0.03)]">
      <ul className="divide-y divide-[var(--border)]">
        {entries.map((entry, idx) => (
          <li
            key={entry.path}
            className="group relative flex items-center gap-2.5 px-3 py-2.5 transition-colors duration-100 hover:bg-[var(--surface-hover)]/70"
          >
            {renderRowBody(entry, idx, false)}
          </li>
        ))}
      </ul>
    </div>
  );
}
