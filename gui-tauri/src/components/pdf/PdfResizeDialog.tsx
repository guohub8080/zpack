import { Maximize2, Sliders, X } from "lucide-react";
import { useEffect } from "react";
import { Button } from "@/components/ui/Button";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { cn } from "@/lib/cn";
import { PDF_PAPER_PRESETS } from "@/types/app";

const CUSTOM_PRESET_KEY = "custom";

interface PdfResizeDialogProps {
  open: boolean;
  resizeEnabled: boolean;
  resizeScope: "all" | "selected";
  resizePreset: string;
  resizeCustomWidth: string;
  resizeCustomHeight: string;
  keptCount: number;
  selectedKeptCount: number;
  dimIssue: string;
  onChangeScope: (scope: "all" | "selected") => void;
  onChangePreset: (preset: string) => void;
  onChangeCustomWidth: (value: string) => void;
  onChangeCustomHeight: (value: string) => void;
  onDisableResize: () => void;
  onConfirm: () => void;
  onClose: () => void;
}

/** 从右键菜单唤起的页面尺寸统一配置弹层（整页等比缩放居中适配目标纸型） */
export function PdfResizeDialog({
  open,
  resizeEnabled,
  resizeScope,
  resizePreset,
  resizeCustomWidth,
  resizeCustomHeight,
  keptCount,
  selectedKeptCount,
  dimIssue,
  onChangeScope,
  onChangePreset,
  onChangeCustomWidth,
  onChangeCustomHeight,
  onDisableResize,
  onConfirm,
  onClose,
}: PdfResizeDialogProps) {
  useEffect(() => {
    if (!open) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose]);

  if (!open) {
    return null;
  }

  const customMissing =
    resizePreset === CUSTOM_PRESET_KEY &&
    (!resizeCustomWidth.trim() || !resizeCustomHeight.trim());
  const scopeEmpty = resizeScope === "selected" && selectedKeptCount === 0;
  const canApply = !customMissing && !dimIssue && !scopeEmpty;

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/45 p-5 backdrop-blur-[2px]"
      onClick={onClose}
    >
      <div
        className="w-full max-w-2xl overflow-hidden rounded-2xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_24px_60px_rgba(15,23,42,0.3)]"
        onClick={(event) => event.stopPropagation()}
      >
        {/* 顶栏 */}
        <div className="flex items-center justify-between border-b border-[var(--border)] px-5 py-3.5">
          <div className="flex items-center gap-2 text-[14px] font-semibold text-[var(--foreground)]">
            <Maximize2 className="h-4 w-4 text-[var(--primary)]" />
            <span>统一页面尺寸</span>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="关闭窗口"
            className="rounded-lg p-1 text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {/* 内容区 */}
        <div className="space-y-4 px-5 py-4">
          <div className="flex flex-wrap items-center justify-between gap-2.5">
            <SegmentedControl<"all" | "selected">
              value={resizeScope}
              onChange={onChangeScope}
              options={[
                { value: "all", label: `全部保留页（${keptCount}）` },
                { value: "selected", label: `仅所选页（${selectedKeptCount}）` },
              ]}
            />
            <span className="text-[12px] text-[var(--muted-foreground)]">
              整页等比缩放居中适配，矢量文字与图文同步保持清晰
            </span>
          </div>

          <div className="grid grid-cols-3 gap-2 sm:grid-cols-5">
            {PDF_PAPER_PRESETS.map((paper) => {
              const active = resizePreset === paper.value;
              const scale = 22 / Math.max(paper.widthMm, paper.heightMm);
              const glyphW = Math.max(10, Math.round(paper.widthMm * scale));
              const glyphH = Math.max(10, Math.round(paper.heightMm * scale));
              return (
                <button
                  key={paper.value}
                  type="button"
                  onClick={() => onChangePreset(paper.value)}
                  className={cn(
                    "flex flex-col items-center rounded-xl border px-2 py-2 text-center transition-all duration-150",
                    active
                      ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_9%,var(--surface))] shadow-[0_2px_8px_rgba(55,109,181,0.12)]"
                      : "border-[var(--border)] bg-[var(--surface)] hover:border-[var(--border-strong)] hover:bg-[var(--surface-hover)]/60",
                  )}
                >
                  <div className="flex h-6 w-6 items-center justify-center">
                    <span
                      style={{ width: `${glyphW}px`, height: `${glyphH}px` }}
                      className={cn(
                        "rounded-[2px] border transition-colors",
                        active
                          ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_18%,var(--surface))]"
                          : "border-[var(--border-strong)] bg-[var(--surface-hover)]",
                      )}
                    />
                  </div>
                  <span className="mt-1 text-[11.5px] font-semibold text-[var(--foreground)]">
                    {paper.label}
                  </span>
                  <span className="font-mono text-[9.5px] text-[var(--muted-foreground)]">
                    {paper.widthMm}×{paper.heightMm}
                  </span>
                </button>
              );
            })}

            <button
              type="button"
              onClick={() => onChangePreset(CUSTOM_PRESET_KEY)}
              className={cn(
                "flex flex-col items-center justify-center rounded-xl border px-2 py-2 text-center transition-all duration-150",
                resizePreset === CUSTOM_PRESET_KEY
                  ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_9%,var(--surface))] shadow-[0_2px_8px_rgba(55,109,181,0.12)]"
                  : "border-[var(--border)] bg-[var(--surface)] hover:border-[var(--border-strong)] hover:bg-[var(--surface-hover)]/60",
              )}
            >
              <div className="flex h-6 w-6 items-center justify-center text-[var(--muted-foreground)]">
                <Sliders className="h-3.5 w-3.5" />
              </div>
              <span className="mt-1 text-[11.5px] font-semibold text-[var(--foreground)]">
                自定义
              </span>
              <span className="font-mono text-[9.5px] text-[var(--muted-foreground)]">
                宽×高 mm
              </span>
            </button>
          </div>

          {resizePreset === CUSTOM_PRESET_KEY && (
            <div className="flex flex-wrap items-center gap-2">
              <input
                type="text"
                value={resizeCustomWidth}
                onChange={(event) => onChangeCustomWidth(event.target.value)}
                placeholder="宽（如 210）"
                className="h-8 w-28 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 font-mono text-[12.5px] text-[var(--foreground)] placeholder:font-sans placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none"
              />
              <span className="text-[12.5px] text-[var(--muted-foreground)]">×</span>
              <input
                type="text"
                value={resizeCustomHeight}
                onChange={(event) => onChangeCustomHeight(event.target.value)}
                placeholder="高（如 297）"
                className="h-8 w-28 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 font-mono text-[12.5px] text-[var(--foreground)] placeholder:font-sans placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none"
              />
              <span className="font-mono text-[12px] text-[var(--muted-foreground)]">mm</span>
              {dimIssue && <span className="text-[12px] text-[var(--danger)]">{dimIssue}</span>}
            </div>
          )}
        </div>

        {/* 底部动作栏 */}
        <div className="flex items-center justify-between border-t border-[var(--border)] bg-[var(--surface-hover)]/35 px-5 py-3">
          <div>
            {resizeEnabled && (
              <Button variant="ghost" size="sm" onClick={onDisableResize}>
                取消尺寸统一
              </Button>
            )}
          </div>
          <div className="flex items-center gap-2">
            <Button variant="outline" size="sm" onClick={onClose}>
              取消
            </Button>
            <Button variant="primary" size="sm" disabled={!canApply} onClick={onConfirm}>
              应用到导出
            </Button>
          </div>
        </div>
      </div>
    </div>
  );
}
