import { useAtomValue } from "jotai";
import {
  Check,
  Copy,
  Download,
  FileCode2,
  FileText,
  Loader2,
  QrCode,
  Sheet,
} from "lucide-react";
import { join } from "pathe";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { QrBatchStudio } from "@/components/qr/QrBatchStudio";
import { QrStyleInspector } from "@/components/qr/QrStyleInspector";
import { Button } from "@/components/ui/Button";
import { SurfaceCard } from "@/components/ui/Card";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { Select } from "@/components/ui/Select";
import { useApp, type QrPageTab } from "@/context/AppContext";
import {
  exportQrSheetPdf,
  pickSaveFile,
  resolveDesktopDir,
  revealPathInExplorer,
  runBriefCommand,
  writeBinaryFile,
  writeTextFile,
} from "@/lib/bridge";
import { cn } from "@/lib/cn";
import {
  buildQrPayload,
  DEFAULT_QR_CONTENT_DRAFT,
  DEFAULT_QR_STYLE,
  loadSavedQrStyles,
  persistSavedQrStyles,
  type QrContentDraft,
  type QrEcLevel,
  type QrMatrixData,
  type QrStyleConfig,
  type SavedQrStyle,
} from "@/lib/qrSpec";
import {
  copyPngBytesToClipboard,
  rasterizeSvgToPngBytes,
  renderStyledQrSvg,
} from "@/lib/qrSvgRenderer";
import { contentAlignAtom } from "@/store/preferences";
import { isNull } from "es-toolkit/predicate";

const CHECKERBOARD_PREVIEW_STYLE: React.CSSProperties = {
  backgroundImage:
    "linear-gradient(45deg, rgba(148,163,184,0.16) 25%, transparent 25%), linear-gradient(-45deg, rgba(148,163,184,0.16) 25%, transparent 25%), linear-gradient(45deg, transparent 75%, rgba(148,163,184,0.16) 75%), linear-gradient(-45deg, transparent 75%, rgba(148,163,184,0.16) 75%)",
  backgroundSize: "14px 14px",
  backgroundPosition: "0 0, 0 7px, 7px -7px, -7px 0",
};

const MODE_TABS: {
  id: QrPageTab;
  label: string;
  icon: typeof QrCode;
}[] = [
  { id: "studio", label: "生码美化", icon: QrCode },
  { id: "batch", label: "批量生码 / A4 拼版", icon: Sheet },
];

/**
 * 100% 离线二维码工作台（生码美化 + 批量生码 / A4 拼版打印；离线解码已合并至「图片识别」）：
 * - 「生码美化」：14 种码点 + 12 种码眼 + 纯色/4向渐变/前景图 + 背景图 + 12 款内置矢量 Logo + 8 套经典标签卡 + 我的样式收藏；
 * - 「批量生码 / A4 拼版」：多行批量生码、文件夹导出 PNG/SVG、一键排版多页 A4 打印 PDF（含裁切虚线）。
 */
export function QrCodePage() {
  const { qrDecodeState, setQrDecodeState, pushToast } = useApp();
  const contentAlign = useAtomValue(contentAlignAtom);

  const [draft, setDraft] = useState<QrContentDraft>(DEFAULT_QR_CONTENT_DRAFT);
  const [style, setStyle] = useState<QrStyleConfig>(DEFAULT_QR_STYLE);
  const [savedStyles, setSavedStyles] = useState<SavedQrStyle[]>(() => loadSavedQrStyles());

  const [matrix, setMatrix] = useState<QrMatrixData | null>(null);
  const [matrixError, setMatrixError] = useState("");
  const [encoding, setEncoding] = useState(false);

  const [exportWidthPreset, setExportWidthPreset] = useState("1024");
  const [customWidthInput, setCustomWidthInput] = useState("1200");
  const [exportBusy, setExportBusy] = useState<"" | "png" | "svg" | "pdf" | "copy">("");
  const [copiedImage, setCopiedImage] = useState(false);
  const copyResetRef = useRef<number | null>(null);

  const payload = useMemo(() => buildQrPayload(draft), [draft]);

  // 接收来自「图片识别 → 美化重制」的解码内容并自动填入输入框
  useEffect(() => {
    if (!qrDecodeState.seedText) {
      return;
    }
    const incoming = qrDecodeState.seedText;
    setDraft((prev) => ({ ...prev, mode: "text", text: incoming }));
    setQrDecodeState((prev) => ({ ...prev, seedText: "" }));
  }, [qrDecodeState.seedText, setQrDecodeState]);

  const effectiveExportWidth = useMemo(() => {
    if (exportWidthPreset !== "custom") {
      return Number.parseInt(exportWidthPreset, 10) || 1024;
    }
    const parsed = Number.parseInt(customWidthInput, 10);
    if (!Number.isFinite(parsed)) return 1024;
    return Math.max(128, Math.min(4096, parsed));
  }, [exportWidthPreset, customWidthInput]);

  useEffect(() => {
    return () => {
      if (!isNull(copyResetRef.current)) {
        window.clearTimeout(copyResetRef.current);
      }
    };
  }, []);

  // 防抖调用纯 Rust `zpack qr matrix` 产出精确模块矩阵（仅当内容/容错/锁定版本变化时触发；所有样式改动 0ms 实时重绘）
  useEffect(() => {
    if (!payload) {
      setMatrix(null);
      setMatrixError("请输入二维码内容");
      return;
    }
    let cancelled = false;
    const timer = window.setTimeout(() => {
      setEncoding(true);
      const args = ["qr", "matrix", payload, "--ec", style.ecLevel];
      if (!isNull(style.lockedVersion)) {
        args.push("--version", String(style.lockedVersion));
      }
      void runBriefCommand(args)
        .then((reply) => {
          if (cancelled) return;
          if (reply.exit_code !== 0 || !reply.data) {
            setMatrixError(reply.error_info?.trim() || "二维码编码失败");
            return;
          }
          const parsed = JSON.parse(reply.data) as {
            version: number;
            size: number;
            ec_level: QrEcLevel;
            rows: string[];
          };
          setMatrix({
            version: parsed.version,
            size: parsed.size,
            ecLevel: parsed.ec_level,
            rows: parsed.rows,
          });
          setMatrixError("");
        })
        .catch((error) => {
          if (!cancelled) {
            setMatrixError(String(error));
          }
        })
        .finally(() => {
          if (!cancelled) {
            setEncoding(false);
          }
        });
    }, 70);

    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [payload, style.ecLevel, style.lockedVersion]);

  const previewRendered = useMemo(() => {
    if (!matrix) return null;
    return renderStyledQrSvg(matrix, style, {
      exportWidthPx: 640,
      idPrefix: "zqr-main",
    });
  }, [matrix, style]);

  const handleSaveCurrentStyle = useCallback(
    (name: string) => {
      const nextItem: SavedQrStyle = {
        id: `qrstyle-${Date.now()}`,
        name,
        createdAt: Date.now(),
        style: { ...style },
      };
      setSavedStyles((prev) => {
        const next = [nextItem, ...prev].slice(0, 24);
        persistSavedQrStyles(next);
        return next;
      });
      pushToast("success", `已收藏样式「${name}」`);
    },
    [style, pushToast],
  );

  const handleDeleteSavedStyle = useCallback((id: string) => {
    setSavedStyles((prev) => {
      const next = prev.filter((item) => item.id !== id);
      persistSavedQrStyles(next);
      return next;
    });
  }, []);

  const handleResetStyle = useCallback(() => {
    setStyle(DEFAULT_QR_STYLE);
    pushToast("info", "已恢复默认纯黑无框样式");
  }, [pushToast]);

  const handleExportPng = async () => {
    if (!matrix) return;
    const desktop = await resolveDesktopDir();
    const defaultPath = desktop ? join(desktop, "qrcode.png") : "qrcode.png";
    const savePath = await pickSaveFile({
      title: "导出高清 PNG 二维码",
      defaultPath,
      filters: [{ name: "PNG 图片", extensions: ["png"] }],
    });
    if (!savePath) return;

    setExportBusy("png");
    try {
      const rendered = renderStyledQrSvg(matrix, style, {
        exportWidthPx: effectiveExportWidth,
        idPrefix: "zqr-exp-png",
      });
      const pngBytes = await rasterizeSvgToPngBytes(
        rendered.svg,
        rendered.width,
        rendered.height,
      );
      const saved = await writeBinaryFile(savePath, pngBytes);
      pushToast("success", `已导出 ${rendered.width} × ${rendered.height} PNG`);
      void revealPathInExplorer(saved);
    } catch (error) {
      pushToast("error", `导出 PNG 失败：${String(error)}`);
    } finally {
      setExportBusy("");
    }
  };

  const handleExportSvg = async () => {
    if (!matrix) return;
    const desktop = await resolveDesktopDir();
    const defaultPath = desktop ? join(desktop, "qrcode.svg") : "qrcode.svg";
    const savePath = await pickSaveFile({
      title: "导出无损矢量 SVG 二维码",
      defaultPath,
      filters: [{ name: "SVG 矢量图", extensions: ["svg"] }],
    });
    if (!savePath) return;

    setExportBusy("svg");
    try {
      const rendered = renderStyledQrSvg(matrix, style, {
        exportWidthPx: effectiveExportWidth,
        idPrefix: "zqr-exp-svg",
      });
      const saved = await writeTextFile(savePath, rendered.svg);
      pushToast("success", "已导出无损矢量 SVG");
      void revealPathInExplorer(saved);
    } catch (error) {
      pushToast("error", `导出 SVG 失败：${String(error)}`);
    } finally {
      setExportBusy("");
    }
  };

  const handleExportPdf = async () => {
    if (!matrix) return;
    const desktop = await resolveDesktopDir();
    const defaultPath = desktop ? join(desktop, "qrcode.pdf") : "qrcode.pdf";
    const savePath = await pickSaveFile({
      title: "导出高清 PDF 二维码卡片",
      defaultPath,
      filters: [{ name: "PDF 文档", extensions: ["pdf"] }],
    });
    if (!savePath) return;

    setExportBusy("pdf");
    try {
      const rendered = renderStyledQrSvg(matrix, style, {
        exportWidthPx: Math.max(1200, effectiveExportWidth),
        idPrefix: "zqr-exp-pdf",
      });
      const pngBytes = await rasterizeSvgToPngBytes(
        rendered.svg,
        rendered.width,
        rendered.height,
      );
      const saved = await exportQrSheetPdf({
        pngPages: [pngBytes],
        outputPdf: savePath,
        cols: 1,
        rows: 1,
        cutLines: false,
        fitPage: true,
      });
      pushToast("success", "已导出高清 PDF 卡片");
      void revealPathInExplorer(saved);
    } catch (error) {
      pushToast("error", `导出 PDF 失败：${String(error)}`);
    } finally {
      setExportBusy("");
    }
  };

  const handleCopyPng = async () => {
    if (!matrix) return;
    setExportBusy("copy");
    try {
      const rendered = renderStyledQrSvg(matrix, style, {
        exportWidthPx: effectiveExportWidth,
        idPrefix: "zqr-copy",
      });
      const pngBytes = await rasterizeSvgToPngBytes(
        rendered.svg,
        rendered.width,
        rendered.height,
      );
      await copyPngBytesToClipboard(pngBytes);
      setCopiedImage(true);
      pushToast("success", "已复制二维码图片到剪贴板");
      if (!isNull(copyResetRef.current)) {
        window.clearTimeout(copyResetRef.current);
      }
      copyResetRef.current = window.setTimeout(() => {
        setCopiedImage(false);
      }, 1800);
    } catch (error) {
      pushToast("error", `复制图片失败：${String(error)}`);
    } finally {
      setExportBusy("");
    }
  };

  const activeTab = qrDecodeState.activeTab;
  const setActiveTab = (nextTab: QrPageTab) => {
    setQrDecodeState((prev) => ({ ...prev, activeTab: nextTab }));
  };

  return (
    <div
      className={cn(
        "w-full max-w-[1040px] pb-12",
        contentAlign === "center" && "mx-auto",
      )}
    >
      {/* 顶层模式切换（与全站统一的 SegmentedControl 胶囊分段控件） */}
      <div className="mb-4 flex items-center justify-between gap-3">
        <SegmentedControl<QrPageTab>
          ariaLabel="二维码工作模式"
          value={activeTab}
          onChange={setActiveTab}
          options={MODE_TABS.map((tab) => {
            const Icon = tab.icon;
            return {
              value: tab.id,
              label: (
                <span className="inline-flex items-center gap-1.5">
                  <Icon className="h-3.5 w-3.5" />
                  {tab.label}
                </span>
              ),
            };
          })}
        />
      </div>

      {/* 模式 1：单码实时美化工作室 */}
      {activeTab === "studio" && (
        <div className="grid grid-cols-1 items-start gap-5 lg:grid-cols-12">
          {/* 左侧固定预览与导出操作区 */}
          <div className="space-y-3 lg:sticky lg:top-0 lg:col-span-5">
            <SurfaceCard className="overflow-hidden p-4">
              <div
                style={style.bgMode === "transparent" ? CHECKERBOARD_PREVIEW_STYLE : undefined}
                className="flex min-h-[290px] items-center justify-center overflow-hidden rounded-xl border border-[var(--border)]/70 bg-[var(--bg)]/65 p-4"
              >
                {previewRendered ? (
                  <div
                    className="flex max-h-[360px] w-full items-center justify-center [&>svg]:max-h-[340px] [&>svg]:max-w-full [&>svg]:h-auto [&>svg]:w-auto [&>svg]:drop-shadow-[0_6px_18px_rgba(15,23,42,0.08)]"
                    dangerouslySetInnerHTML={{ __html: previewRendered.svg }}
                  />
                ) : (
                  <div className="text-center text-[13px] text-[var(--muted-foreground)]">
                    {encoding ? (
                      <span className="inline-flex items-center gap-1.5">
                        <Loader2 className="h-4 w-4 animate-spin" />
                        正在生成矩阵…
                      </span>
                    ) : (
                      matrixError || "请输入二维码内容"
                    )}
                  </div>
                )}
              </div>

              <div className="mt-2.5 flex items-center justify-between gap-2 text-[12px] tabular-nums">
                {matrixError ? (
                  <span className="text-[var(--danger)]">{matrixError}</span>
                ) : matrix ? (
                  <span className="font-mono text-[var(--muted-foreground)]">
                    V{matrix.version} · {matrix.size} × {matrix.size} · 容错 {matrix.ecLevel}
                  </span>
                ) : (
                  <span className="text-[var(--muted-foreground)]">就绪</span>
                )}
                {encoding && (
                  <Loader2 className="h-3.5 w-3.5 animate-spin text-[var(--muted-foreground)]" />
                )}
              </div>
            </SurfaceCard>

            {/* 导出规格与按钮区 */}
            <SurfaceCard className="divide-y divide-[var(--border)]">
              <div className="flex items-center justify-between gap-3 py-2.5 pl-4 pr-2.5">
                <span className="text-[13px] text-[var(--foreground)]">导出宽度</span>
                <div className="flex items-center gap-2">
                  {exportWidthPreset === "custom" && (
                    <input
                      type="number"
                      min={128}
                      max={4096}
                      step={64}
                      value={customWidthInput}
                      onChange={(event) => setCustomWidthInput(event.target.value)}
                      aria-label="自定义导出像素宽度"
                      className="h-8.5 w-[84px] rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2.5 text-right font-mono text-[12.5px] tabular-nums text-[var(--foreground)] focus:border-[var(--primary)] focus:outline-none"
                    />
                  )}
                  <Select
                    value={exportWidthPreset}
                    onChange={setExportWidthPreset}
                    align="end"
                    className="w-[144px]"
                    options={[
                      { value: "512", label: "512 px" },
                      { value: "1024", label: "1024 px" },
                      { value: "2048", label: "2048 px" },
                      { value: "custom", label: "自定义像素" },
                    ]}
                  />
                </div>
              </div>

              <div className="grid grid-cols-2 gap-2 p-3">
                <Button
                  variant="primary"
                  disabled={!matrix || Boolean(exportBusy)}
                  onClick={() => void handleExportPng()}
                >
                  {exportBusy === "png" ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <Download className="h-3.5 w-3.5" />
                  )}
                  导出 PNG
                </Button>
                <Button
                  variant="outline"
                  disabled={!matrix || Boolean(exportBusy)}
                  onClick={() => void handleCopyPng()}
                >
                  {exportBusy === "copy" ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : copiedImage ? (
                    <Check className="h-3.5 w-3.5 text-emerald-600" />
                  ) : (
                    <Copy className="h-3.5 w-3.5" />
                  )}
                  {copiedImage ? "已复制图片" : "复制图片"}
                </Button>
                <Button
                  variant="outline"
                  disabled={!matrix || Boolean(exportBusy)}
                  onClick={() => void handleExportSvg()}
                >
                  {exportBusy === "svg" ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <FileCode2 className="h-3.5 w-3.5" />
                  )}
                  导出矢量 SVG
                </Button>
                <Button
                  variant="outline"
                  disabled={!matrix || Boolean(exportBusy)}
                  onClick={() => void handleExportPdf()}
                >
                  {exportBusy === "pdf" ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <FileText className="h-3.5 w-3.5" />
                  )}
                  导出 PDF
                </Button>
              </div>
            </SurfaceCard>
          </div>

          {/* 右侧美化参数检视器 */}
          <div className="min-w-0 lg:col-span-7">
            <QrStyleInspector
              draft={draft}
              onChangeDraft={setDraft}
              style={style}
              onChangeStyle={setStyle}
              onResetStyle={handleResetStyle}
              savedStyles={savedStyles}
              onSaveCurrentStyle={handleSaveCurrentStyle}
              onDeleteSavedStyle={handleDeleteSavedStyle}
              onNotify={pushToast}
            />
          </div>
        </div>
      )}

      {/* 模式 2：批量生码与 A4 拼版打印 PDF */}
      {activeTab === "batch" && (
        <div>
          <QrBatchStudio style={style} onNotify={pushToast} />
        </div>
      )}
    </div>
  );
}
