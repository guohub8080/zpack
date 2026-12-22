import { FilePlus2, FolderPlus } from "lucide-react";
import { Button } from "@/components/ui/Button";
import { cn } from "@/lib/cn";

interface FilePickActionsProps {
  /** 选择 / 添加文件回调 */
  onPickFiles: () => void | Promise<void>;
  /** 可选：选择 / 添加文件夹回调（传入时渲染等高同系双按钮） */
  onPickFolders?: () => void | Promise<void>;
  /** 文件按钮文案，默认「添加文件…」 */
  fileLabel?: string;
  /** 文件夹按钮文案，默认「添加文件夹…」 */
  folderLabel?: string;
  /** `md` 用于空态引导区，`sm` 用于已载入清单顶栏 */
  size?: "sm" | "md";
  className?: string;
}

/**
 * 全站统一的文件 / 文件夹选择按钮组：
 * 压缩台、刻录光盘、归档浏览、解压台与文档工具页共用同一套高度、圆角、描边与图标规范。
 */
export function FilePickActions({
  onPickFiles,
  onPickFolders,
  fileLabel = "添加文件…",
  folderLabel = "添加文件夹…",
  size = "sm",
  className,
}: FilePickActionsProps) {
  const iconClass = size === "md" ? "h-4 w-4 shrink-0" : "h-3.5 w-3.5 shrink-0";

  return (
    <div className={cn("inline-flex flex-wrap items-center gap-2", className)}>
      <Button
        variant="outline"
        size={size}
        onClick={() => void onPickFiles()}
        className="border-[var(--border-strong)] text-[var(--primary)] hover:border-[var(--primary)] hover:bg-[color-mix(in_srgb,var(--primary)_7%,var(--surface))]"
      >
        <FilePlus2 className={iconClass} />
        {fileLabel}
      </Button>

      {onPickFolders && (
        <Button variant="outline" size={size} onClick={() => void onPickFolders()}>
          <FolderPlus className={cn(iconClass, "text-[var(--muted-foreground)]")} />
          {folderLabel}
        </Button>
      )}
    </div>
  );
}
