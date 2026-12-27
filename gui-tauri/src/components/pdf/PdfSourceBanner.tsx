import {
  AlertTriangle,
  Eye,
  EyeOff,
  FileText,
  FolderOpen,
  Image as ImageIcon,
  Loader2,
  Lock,
  RefreshCw,
  Type,
} from "lucide-react";
import { useState } from "react";
import { OrientationAIcon } from "@/components/pdf/PdfOrientationIcons";
import { Button } from "@/components/ui/Button";
import { SurfaceCard } from "@/components/ui/Card";
import { cn } from "@/lib/cn";
import { displayLeafName, humanSize } from "@/lib/format";
import {
  formatMmDimensions,
  matchKnownPaperName,
  normalizeOrientation,
  orientationTooltip,
  resolvePageViewingMetrics,
} from "@/lib/pdfSpec";
import type { PdfInfoReport } from "@/types/app";
import { isNull } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

interface PdfSourceBannerProps {
  sourcePath: string;
  inspecting: boolean;
  report: PdfInfoReport | null;
  error: string;
  needsPassword: boolean;
  password: string;
  onPasswordChange: (password: string) => void;
  onUnlock: () => void;
  onRepick: () => void;
  onRefresh: () => void;
}

/** 单 PDF 工具页顶部的文档体检概览卡：完整路径、页数/纸型/文档型徽标、加密解锁条 */
export function PdfSourceBanner({
  sourcePath,
  inspecting,
  report,
  error,
  needsPassword,
  password,
  onPasswordChange,
  onUnlock,
  onRepick,
  onRefresh,
}: PdfSourceBannerProps) {
  const [showPassword, setShowPassword] = useState(false);

  const firstPage = defaultTo(report?.pages[0], null);
  const firstPageMetrics = firstPage ? resolvePageViewingMetrics(firstPage) : null;
  const firstPageSizeText = (() => {
    if (firstPageMetrics) {
      return firstPageMetrics.titledMmText;
    }
    if (report && report.widthMm > 0 && report.heightMm > 0) {
      const known = matchKnownPaperName(report.widthMm, report.heightMm);
      const mmText = formatMmDimensions(report.widthMm, report.heightMm, false);
      return known ? `${known} · ${mmText}` : mmText;
    }
    return "";
  })();
  const firstPagePixelText =
    firstPageMetrics &&
    !firstPage?.text &&
    !isNull(firstPageMetrics.widthPx) &&
    !isNull(firstPageMetrics.heightPx)
      ? `${firstPageMetrics.widthPx}×${firstPageMetrics.heightPx} px${firstPageMetrics.dpi ? ` · ${firstPageMetrics.dpi} DPI` : ""}`
      : "";
  const textPageCount = report ? report.pages.filter((page) => page.text).length : 0;
  const imagePageCount = report ? report.pages.length - textPageCount : 0;

  return (
    <SurfaceCard className="overflow-hidden">
      <div className="flex flex-wrap items-start gap-3.5 px-4 py-3.5">
        <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-xl bg-[color-mix(in_srgb,var(--primary)_11%,transparent)] text-[var(--primary)]">
          <FileText className="h-5 w-5" />
        </div>

        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <span className="text-[14px] font-semibold text-[var(--foreground)]">
              {displayLeafName(sourcePath)}
            </span>
            {inspecting && (
              <span className="inline-flex items-center gap-1 rounded-full bg-[var(--surface-hover)] px-2 py-0.5 text-[11.5px] text-[var(--muted-foreground)]">
                <Loader2 className="h-3 w-3 animate-spin" />
                体检中…
              </span>
            )}
            {!inspecting && report && (
              <>
                <span className="inline-flex items-center rounded-full bg-[color-mix(in_srgb,var(--primary)_11%,transparent)] px-2 py-0.5 font-mono text-[11.5px] font-semibold text-[var(--primary)] tabular-nums">
                  {report.pageCount} 页
                </span>
                {firstPageSizeText && (
                  <span className="inline-flex items-center rounded-full bg-[var(--surface-hover)] px-2 py-0.5 font-mono text-[11.5px] text-[var(--foreground)] tabular-nums">
                    首页 {firstPageSizeText}
                  </span>
                )}
                {firstPagePixelText && (
                  <span className="inline-flex items-center rounded-full bg-[color-mix(in_srgb,var(--primary)_11%,transparent)] px-2 py-0.5 font-mono text-[11.5px] font-medium text-[var(--primary)] tabular-nums">
                    {firstPagePixelText}
                  </span>
                )}
                {report.rotation !== 0 && (
                  <span
                    title={`首页原方向：${orientationTooltip(normalizeOrientation(report.rotation))}`}
                    className="inline-flex items-center justify-center rounded-full bg-[var(--surface-hover)] px-2 py-0.5 text-[var(--muted-foreground)]"
                  >
                    <OrientationAIcon
                      orientation={normalizeOrientation(report.rotation)}
                      className="h-3.5 w-3.5"
                    />
                  </span>
                )}
                <span
                  className={cn(
                    "inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[11.5px] font-medium",
                    report.textBased
                      ? "bg-[color-mix(in_srgb,var(--warning)_13%,transparent)] text-[var(--warning)]"
                      : "bg-[color-mix(in_srgb,var(--success)_13%,transparent)] text-[var(--success)]",
                  )}
                >
                  {report.textBased ? (
                    <>
                      <Type className="h-3 w-3" />
                      {imagePageCount > 0
                        ? `混合型（${textPageCount} 文字 / ${imagePageCount} 图片）`
                        : "含文字文档"}
                    </>
                  ) : (
                    <>
                      <ImageIcon className="h-3 w-3" />
                      扫描 / 图片型
                    </>
                  )}
                </span>
                <span className="font-mono text-[11.5px] text-[var(--muted-foreground)] tabular-nums">
                  {humanSize(report.sizeBytes)}
                </span>
              </>
            )}
          </div>

          <div className="mt-1 select-text break-all font-mono text-[11.5px] leading-relaxed text-[var(--muted-foreground)]">
            {sourcePath}
          </div>
        </div>

        <div className="flex shrink-0 items-center gap-1.5">
          <Button variant="ghost" size="sm" onClick={onRefresh} title="重新体检 PDF">
            <RefreshCw className={cn("h-3.5 w-3.5", inspecting && "animate-spin")} />
          </Button>
          <Button variant="outline" size="sm" onClick={onRepick}>
            <FolderOpen className="h-3.5 w-3.5" />
            更换…
          </Button>
        </div>
      </div>

      {/* 加密解锁或错误提示带 */}
      {!inspecting && error && (
        <div
          className={cn(
            "border-t px-4 py-3",
            needsPassword
              ? "border-[var(--border)] bg-[color-mix(in_srgb,var(--primary)_5%,var(--surface))]"
              : "border-[color-mix(in_srgb,var(--danger)_25%,transparent)] bg-[var(--danger-hover)]",
          )}
        >
          {needsPassword ? (
            <div className="flex flex-wrap items-center gap-2.5">
              <div className="flex items-center gap-1.5 text-[12.5px] font-medium text-[var(--foreground)]">
                <Lock className="h-3.5 w-3.5 text-[var(--primary)]" />
                此 PDF 受密码保护，输入密码解锁后继续：
              </div>
              <div className="relative flex items-center">
                <input
                  type={showPassword ? "text" : "password"}
                  value={password}
                  onChange={(event) => onPasswordChange(event.target.value)}
                  onKeyDown={(event) => {
                    if (event.key === "Enter" && password) {
                      onUnlock();
                    }
                  }}
                  placeholder="输入打开密码"
                  className="h-8 w-48 rounded-lg border border-[var(--border)] bg-[var(--surface)] pr-8 pl-2.5 text-[12.5px] text-[var(--foreground)] placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none"
                />
                <button
                  type="button"
                  onClick={() => setShowPassword((prev) => !prev)}
                  aria-label={showPassword ? "隐藏密码" : "显示密码"}
                  className="absolute right-1.5 rounded p-1 text-[var(--muted-foreground)] hover:text-[var(--foreground)]"
                >
                  {showPassword ? (
                    <EyeOff className="h-3.5 w-3.5" />
                  ) : (
                    <Eye className="h-3.5 w-3.5" />
                  )}
                </button>
              </div>
              <Button variant="primary" size="sm" disabled={!password} onClick={onUnlock}>
                解锁体检
              </Button>
              {password && (
                <span className="text-[12px] text-[var(--danger)]">{error}</span>
              )}
            </div>
          ) : (
            <div className="flex items-center gap-2 text-[12.5px] text-[var(--danger)]">
              <AlertTriangle className="h-4 w-4 shrink-0" />
              <span>{error}</span>
            </div>
          )}
        </div>
      )}
    </SurfaceCard>
  );
}
