import { useAtomValue } from "jotai";
import { Folder } from "lucide-react";
import type { ReactNode } from "react";
import { ArtIcon } from "@/components/ui/ArtIcon";
import { FilePickActions } from "@/components/ui/FilePickActions";
import { cn } from "@/lib/cn";
import { humanSize } from "@/lib/format";
import { contentAlignAtom } from "@/store/preferences";
import { isNull } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

/**
 * 极简空态 Hero：跟随全局 Jotai「内容对齐」设置（居中 / 居左），全站空态统一对齐轴线。
 */
export function EmptyDropHero({
  title,
  description,
  fileLabel = "选择文件…",
  folderLabel,
  onPickFiles,
  onPickFolders,
  actions,
  footer,
  className,
}: {
  title: string;
  description: string;
  fileLabel?: string;
  folderLabel?: string;
  onPickFiles?: () => void | Promise<void>;
  onPickFolders?: () => void | Promise<void>;
  actions?: ReactNode;
  footer?: ReactNode;
  className?: string;
}) {
  const contentAlign = useAtomValue(contentAlignAtom);
  const centered = contentAlign === "center";
  return (
    <div
      className={cn(
        "flex min-h-[calc(100vh-110px)] flex-col justify-center pb-14",
        centered ? "items-center" : "items-start",
        className,
      )}
    >
      <div className={cn("w-full max-w-[540px]", centered && "text-center")}>
        <h2 className="text-[26px] font-bold tracking-tight text-[var(--foreground)]">
          {title}
        </h2>
        <p className="mt-2.5 text-[13px] leading-relaxed text-[var(--muted-foreground)]">
          {description}
        </p>
        {actions ? (
          <div className={cn("mt-7 flex flex-wrap items-center gap-2", centered && "justify-center")}>
            {actions}
          </div>
        ) : onPickFiles ? (
          <FilePickActions
            size="md"
            fileLabel={fileLabel}
            folderLabel={folderLabel}
            onPickFiles={onPickFiles}
            onPickFolders={onPickFolders}
            className={cn("mt-7", centered && "justify-center")}
          />
        ) : null}
        {footer && <div className="mt-8">{footer}</div>}
      </div>
    </div>
  );
}

/**
 * 开放式两列设置行（压缩台 / 归档浏览 / 音视频 / 图片页共用）。
 */
export function OpenSettingRow({
  label,
  hint,
  hintHighlight = false,
  alignTop = false,
  children,
}: {
  label: string;
  hint?: string;
  hintHighlight?: boolean;
  alignTop?: boolean;
  children: ReactNode;
}) {
  return (
    <div
      className={cn(
        "flex flex-col gap-1.5 py-2 sm:flex-row sm:gap-3",
        alignTop ? "sm:items-start" : "sm:items-center",
      )}
    >
      <div className={cn("w-full shrink-0 sm:w-[96px]", alignTop && "sm:pt-1.5")}>
        <div className="text-[13px] font-medium text-[var(--foreground)]">{label}</div>
        {hint && (
          <div
            className={cn(
              "mt-0.5 text-[11.5px] leading-snug",
              hintHighlight ? "font-medium text-[var(--primary)]" : "text-[var(--muted-foreground)]",
            )}
          >
            {hint}
          </div>
        )}
      </div>
      <div className="min-w-0 flex-1">{children}</div>
    </div>
  );
}

/**
 * 单文件信息卡：原版蓝纸文件图钉 + 完整等宽路径 + 右尾体积槽（hover 交叉淡换红底移出徽章）。
 */
export function SingleFileCard({
  path,
  displayLabel,
  sizeBytes,
  metaBadge,
  onClear,
}: {
  path: string;
  displayLabel?: string;
  sizeBytes: number | null;
  metaBadge?: string;
  onClear: () => void;
}) {
  return (
    <div className="overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_1px_2px_rgba(15,23,42,0.03)]">
      <div className="group relative flex items-center gap-2.5 px-3 py-2.5 transition-colors duration-100 hover:bg-[var(--surface-hover)]/70">
        <ArtIcon kind="file" className="h-[16px] w-[16px]" />
        <div className="min-w-0 flex-1">
          <div className="select-text break-all font-mono text-[12px] leading-relaxed text-[var(--foreground)]">
            {defaultTo(displayLabel, path)}
          </div>
          {metaBadge && (
            <div className="mt-0.5 font-mono text-[11px] text-[var(--muted-foreground)]">
              {metaBadge}
            </div>
          )}
        </div>
        <div className="relative flex h-6 min-w-[68px] shrink-0 items-center justify-end">
          <span className="font-mono text-[12px] tabular-nums text-[var(--muted-foreground)] transition-opacity duration-120 group-hover:opacity-0">
            {!isNull(sizeBytes) ? humanSize(sizeBytes) : "—"}
          </span>
          <button
            type="button"
            onClick={onClear}
            aria-label="清除文件"
            title="清除"
            className="absolute right-0 flex h-6 w-6 translate-x-1 cursor-pointer items-center justify-center rounded-md opacity-0 transition-all duration-120 group-hover:translate-x-0 group-hover:opacity-100 hover:scale-125 active:translate-y-[1px]"
          >
            <ArtIcon kind="remove-badge" className="h-[15px] w-[15px]" />
          </button>
        </div>
      </div>
    </div>
  );
}

/**
 * 输出位置统一控件（留空自动回落源文件旁或桌面 + 右侧「选择」目录按钮 + 默认路径展示）。
 */
export function OutputDirField({
  value,
  onChange,
  onPickDir,
  defaultDir,
  placeholder = "保存到源文件旁",
}: {
  value: string;
  onChange: (nextValue: string) => void;
  onPickDir: () => void | Promise<void>;
  defaultDir: string;
  placeholder?: string;
}) {
  return (
    <div>
      <div className="flex w-full items-center overflow-hidden rounded-lg border border-[var(--border)] bg-[var(--surface)] transition-colors focus-within:border-[var(--primary)]">
        <input
          type="text"
          value={value}
          onChange={(event) => onChange(event.target.value.replace(/[\r\n]/g, ""))}
          placeholder={placeholder}
          aria-label="输出位置"
          className="h-8.5 min-w-0 flex-1 bg-transparent px-3 font-mono text-[12.5px] text-[var(--foreground)] placeholder:font-sans placeholder:text-[var(--muted-foreground)] focus:outline-none"
        />
        <button
          type="button"
          onClick={() => void onPickDir()}
          aria-label="选择输出位置"
          className="inline-flex h-8.5 shrink-0 cursor-pointer items-center gap-1.5 border-l border-[var(--border)] px-3 text-[12.5px] text-[var(--muted-foreground)] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]"
        >
          <Folder className="h-3.5 w-3.5" />
          选择
        </button>
      </div>
      {!value.trim() && defaultDir && (
        <div className="mt-1 select-text break-all font-mono text-[11.5px] text-[var(--muted-foreground)]">
          默认：{defaultDir}
        </div>
      )}
    </div>
  );
}
