import { useAtomValue } from "jotai";
import {
  Check,
  Copy,
  Download,
  FolderInput,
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
import { OpenSettingRow, OutputDirField } from "@/components/ui/SettingRow";
import { Slider } from "@/components/ui/Slider";
import { useApp, type QrPageTab } from "@/context/AppContext";
import {
  computeNewImageOutput,
  exportQrSheetPdf,
  pickFiles,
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
  rasterizeSvgToJpegBytes,
  rasterizeSvgToPngBytes,
  renderStyledQrSvg,
} from "@/lib/qrSvgRenderer";
import { contentAlignAtom } from "@/store/preferences";
import { isNull } from "es-toolkit/predicate";

type QrExportFormat = "png" | "jpg" | "svg" | "pdf";

const EXPORT_FORMAT_OPTIONS: { value: QrExportFormat; label: string }[] = [
  { value: "png", label: "PNG" },
  { value: "jpg", label: "JPG" },
  { value: "svg", label: "SVG" },
  { value: "pdf", label: "PDF" },
];

const EXPORT_DIALOG_FILTERS: Record<QrExportFormat, { title: string; name: string; ext: string }> = {
  png: { title: "导出高清 PNG 二维码", name: "PNG 图片", ext: "png" },
  jpg: { title: "导出高清 JPG 二维码", name: "JPG 图片", ext: "jpg" },
  svg: { title: "导出无损矢量 SVG 二维码", name: "SVG 矢量图", ext: "svg" },
  pdf: { title: "导出高清 PDF 二维码卡片", name: "PDF 文档", ext: "pdf" },
};

const PADDING_QUICK_PRESETS: { value: number; label: string }[] = [
  { value: 0, label: "无 (0)" },
  { value: 1, label: "窄 (1)" },
  { value: 2, label: "标准 (2)" },
  { value: 4, label: "宽 (4)" },
  { value: 6, label: "超宽 (6)" },
];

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
 * - 「生码美化」：左侧固定实时预览，右侧「编码内容 + 6 组可折叠美化/编码参数 + 底部统一导出区（PNG/JPG/SVG/PDF + 默认桌面/自选输出位置）」；
 * - 「批量生码 / A4 拼版」：多行输入、实时网格预览与底部统一输出位置导出（PNG/JPG/SVG 批量图 + A4 拼版打印 PDF）。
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

  const [exportFormat, setExportFormat] = useState<QrExportFormat>("png");
  const [exportWidthPreset, setExportWidthPreset] = useState("1024");
  const [customWidthInput, setCustomWidthInput] = useState("1200");
  const [desktopDir, setDesktopDir] = useState("");
  const [exportBusy, setExportBusy] = useState<"" | "export" | "save-as" | "copy">("");
  const [copiedImage, setCopiedImage] = useState(false);
  const copyResetRef = useRef<number | null>(null);

  const payload = useMemo(() => buildQrPayload(draft), [draft]);

  useEffect(() => {
    let active = true;
    void resolveDesktopDir().then((dir) => {
      if (active && dir) {
        setDesktopDir(dir);
      }
    });
    return () => {
      active = false;
    };
  }, []);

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
    pushToast("info", "已恢复默认纯黑直角样式");
  }, [pushToast]);

  const handlePickOutDir = async () => {
    const picked = await pickFiles({ title: "选择输出位置", multiple: false, directory: true });
    if (picked.length > 0) {
      setQrDecodeState((prev) => ({ ...prev, outDirOverride: picked[0] }));
    }
  };

  const finalFileStem = qrDecodeState.fileStem.trim() || "qrcode";
  const finalFileName = `${finalFileStem}.${exportFormat}`;
  const jpgMatteColor =
    style.bgMode === "solid" && style.bgColor ? style.bgColor : "#FFFFFF";

  const writeExportToPath = async (targetPath: string, format: QrExportFormat) => {
    if (!matrix) return;
    if (format === "png") {
      const rendered = renderStyledQrSvg(matrix, style, {
        exportWidthPx: effectiveExportWidth,
        idPrefix: "zqr-exp-png",
      });
      const pngBytes = await rasterizeSvgToPngBytes(
        rendered.svg,
        rendered.width,
        rendered.height,
      );
      const saved = await writeBinaryFile(targetPath, pngBytes);
      pushToast("success", `已导出 ${rendered.width} × ${rendered.height} PNG`);
      void revealPathInExplorer(saved);
      return;
    }
    if (format === "jpg") {
      const rendered = renderStyledQrSvg(matrix, style, {
        exportWidthPx: effectiveExportWidth,
        idPrefix: "zqr-exp-jpg",
      });
      const jpgBytes = await rasterizeSvgToJpegBytes(
        rendered.svg,
        rendered.width,
        rendered.height,
        jpgMatteColor,
      );
      const saved = await writeBinaryFile(targetPath, jpgBytes);
      pushToast("success", `已导出 ${rendered.width} × ${rendered.height} JPG`);
      void revealPathInExplorer(saved);
      return;
    }
    if (format === "svg") {
      const rendered = renderStyledQrSvg(matrix, style, {
        exportWidthPx: effectiveExportWidth,
        idPrefix: "zqr-exp-svg",
      });
      const saved = await writeTextFile(targetPath, rendered.svg);
      pushToast("success", "已导出无损矢量 SVG");
      void revealPathInExplorer(saved);
      return;
    }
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
      outputPdf: targetPath,
      cols: 1,
      rows: 1,
      cutLines: false,
      fitPage: true,
    });
    pushToast("success", "已导出高清 PDF 卡片");
    void revealPathInExplorer(saved);
  };

  const handleDirectExport = async () => {
    if (!matrix) return;
    setExportBusy("export");
    try {
      const targetPath = await computeNewImageOutput(
        finalFileName,
        qrDecodeState.outDirOverride,
      );
      if (!targetPath) {
        pushToast("error", "无法推导输出路径，请手动选择输出位置");
        return;
      }
      await writeExportToPath(targetPath, exportFormat);
    } catch (error) {
      pushToast("error", `导出 ${exportFormat.toUpperCase()} 失败：${String(error)}`);
    } finally {
      setExportBusy("");
    }
  };

  const handleSaveAsExport = async () => {
    if (!matrix) return;
    const spec = EXPORT_DIALOG_FILTERS[exportFormat];
    const baseDir = qrDecodeState.outDirOverride.trim() || desktopDir;
    const defaultPath = baseDir ? join(baseDir, finalFileName) : finalFileName;
    const savePath = await pickSaveFile({
      title: spec.title,
      defaultPath,
      filters: [{ name: spec.name, extensions: [spec.ext] }],
    });
    if (!savePath) return;

    setExportBusy("save-as");
    try {
      await writeExportToPath(savePath, exportFormat);
    } catch (error) {
      pushToast("error", `导出 ${exportFormat.toUpperCase()} 失败：${String(error)}`);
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

  const jpgTransparentHint =
    exportFormat === "jpg" &&
    (style.bgMode === "transparent" || style.bgCornerRadius > 0 || style.framePreset !== "none");

  const estimatedPaddingPx = useMemo(() => {
    if (!matrix || style.margin <= 0) {
      return 0;
    }
    const totalModules = matrix.size + style.margin * 2;
    return Math.round((effectiveExportWidth * style.margin) / totalModules);
  }, [matrix, style.margin, effectiveExportWidth]);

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

      {/* 模式 1：单码实时美化工作室（左预览 + 右参数与底部导出） */}
      {activeTab === "studio" && (
        <div className="grid grid-cols-1 items-start gap-5 lg:grid-cols-12">
          {/* 左侧固定纯预览卡 */}
          <div className="lg:sticky lg:top-0 lg:col-span-5">
            <SurfaceCard className="overflow-hidden p-4">
              <div
                style={style.bgMode === "transparent" ? CHECKERBOARD_PREVIEW_STYLE : undefined}
                className="flex min-h-[300px] items-center justify-center overflow-hidden rounded-xl border border-[var(--border)]/70 bg-[var(--bg)]/65 p-4"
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

              <div className="mt-3 flex items-center justify-between gap-2 text-[12px] tabular-nums">
                {matrixError ? (
                  <span className="text-[var(--danger)]">{matrixError}</span>
                ) : matrix ? (
                  <span className="font-mono text-[var(--muted-foreground)]">
                    V{matrix.version} · {matrix.size} × {matrix.size} · 容错 {matrix.ecLevel}
                  </span>
                ) : (
                  <span className="text-[var(--muted-foreground)]">就绪</span>
                )}
                <div className="flex items-center gap-1.5">
                  {encoding && (
                    <Loader2 className="h-3.5 w-3.5 animate-spin text-[var(--muted-foreground)]" />
                  )}
                  <Button
                    size="sm"
                    variant="ghost"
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
                    {copiedImage ? "已复制" : "复制图片"}
                  </Button>
                </div>
              </div>
            </SurfaceCard>
          </div>

          {/* 右侧：编码内容 → 可折叠外观参数 → 最底部统一导出区 */}
          <div className="flex min-w-0 flex-col gap-4 lg:col-span-7">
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

            {/* 最底部导出设置与执行区（与全站新建图片 / 压缩等页面统一） */}
            <SurfaceCard className="p-4">
              <div className="mb-2 text-[13px] font-medium text-[var(--foreground)]">
                导出设置
              </div>

              <div className="space-y-1">
                <OpenSettingRow label="导出格式" alignTop={jpgTransparentHint}>
                  <div>
                    <SegmentedControl<QrExportFormat>
                      ariaLabel="导出格式"
                      value={exportFormat}
                      options={EXPORT_FORMAT_OPTIONS}
                      onChange={setExportFormat}
                    />
                    {jpgTransparentHint && (
                      <p className="mt-1.5 text-[11.5px] text-[var(--muted-foreground)]">
                        JPG 不支持透明背景，导出时自动衬底纯色（{jpgMatteColor.toUpperCase()}）
                      </p>
                    )}
                  </div>
                </OpenSettingRow>

                <OpenSettingRow label="导出宽度">
                  <div className="flex flex-wrap items-center gap-2">
                    <Select
                      value={exportWidthPreset}
                      onChange={setExportWidthPreset}
                      align="start"
                      className="w-[156px]"
                      options={[
                        { value: "512", label: "512 px" },
                        { value: "1024", label: "1024 px" },
                        { value: "2048", label: "2048 px" },
                        { value: "custom", label: "自定义像素" },
                      ]}
                    />
                    {exportWidthPreset === "custom" && (
                      <input
                        type="number"
                        min={128}
                        max={4096}
                        step={64}
                        value={customWidthInput}
                        onChange={(event) => setCustomWidthInput(event.target.value)}
                        aria-label="自定义导出像素宽度"
                        className="h-8.5 w-[96px] rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2.5 text-right font-mono text-[12.5px] tabular-nums text-[var(--foreground)] focus:border-[var(--primary)] focus:outline-none"
                      />
                    )}
                  </div>
                </OpenSettingRow>

                <OpenSettingRow label="留白边距" hint="图边到码的空隙" alignTop>
                  <div className="space-y-2">
                    <div className="flex items-center gap-3">
                      <div className="min-w-0 flex-1">
                        <Slider
                          value={style.margin}
                          min={0}
                          max={12}
                          step={1}
                          onChange={(val) =>
                            setStyle((prev) => ({ ...prev, margin: val }))
                          }
                          ariaLabel="二维码留白边距（模块格数）"
                        />
                      </div>
                      <span className="shrink-0 font-mono text-[12px] tabular-nums text-[var(--muted-foreground)]">
                        {style.margin} 格
                        {style.framePreset === "none" && matrix
                          ? ` · 约 ${estimatedPaddingPx} px`
                          : ""}
                      </span>
                    </div>
                    <div className="flex flex-wrap items-center gap-1.5">
                      {PADDING_QUICK_PRESETS.map((preset) => {
                        const active = style.margin === preset.value;
                        return (
                          <button
                            key={preset.value}
                            type="button"
                            onClick={() =>
                              setStyle((prev) => ({ ...prev, margin: preset.value }))
                            }
                            className={cn(
                              "cursor-pointer rounded-md border px-2 py-0.5 text-[11.5px] transition-colors",
                              active
                                ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] font-medium text-[var(--primary)]"
                                : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]",
                            )}
                          >
                            {preset.label}
                          </button>
                        );
                      })}
                    </div>
                  </div>
                </OpenSettingRow>

                <OpenSettingRow label="文件名" hint="留空默认「qrcode」">
                  <div className="flex w-full max-w-[300px] items-center overflow-hidden rounded-lg border border-[var(--border)] bg-[var(--surface)] focus-within:border-[var(--primary)]">
                    <input
                      type="text"
                      value={qrDecodeState.fileStem}
                      onChange={(event) =>
                        setQrDecodeState((prev) => ({
                          ...prev,
                          fileStem: event.target.value.replace(/[\r\n]/g, ""),
                        }))
                      }
                      placeholder="qrcode"
                      aria-label="导出文件名"
                      className="h-8.5 min-w-0 flex-1 bg-transparent px-3 text-[12.5px] text-[var(--foreground)] placeholder:text-[var(--muted-foreground)] focus:outline-none"
                    />
                    <span className="flex h-8.5 shrink-0 items-center border-l border-[var(--border)] bg-[var(--bg)]/60 px-2.5 font-mono text-[12px] text-[var(--muted-foreground)]">
                      .{exportFormat}
                    </span>
                  </div>
                </OpenSettingRow>

                <OpenSettingRow label="输出位置" hint="默认桌面" alignTop>
                  <OutputDirField
                    value={qrDecodeState.outDirOverride}
                    onChange={(outDirOverride) =>
                      setQrDecodeState((prev) => ({ ...prev, outDirOverride }))
                    }
                    onPickDir={handlePickOutDir}
                    defaultDir={desktopDir}
                    placeholder="保存到桌面"
                  />
                </OpenSettingRow>
              </div>

              <div className="mt-4 flex flex-wrap items-center gap-2.5 border-t border-[var(--border)]/80 pt-3.5">
                <Button
                  variant="primary"
                  size="lg"
                  disabled={!matrix || Boolean(exportBusy)}
                  onClick={() => void handleDirectExport()}
                >
                  {exportBusy === "export" ? (
                    <Loader2 className="h-4 w-4 animate-spin" />
                  ) : (
                    <Download className="h-4 w-4" />
                  )}
                  导出 {exportFormat.toUpperCase()}
                </Button>
                <Button
                  variant="outline"
                  disabled={!matrix || Boolean(exportBusy)}
                  onClick={() => void handleSaveAsExport()}
                >
                  {exportBusy === "save-as" ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <FolderInput className="h-3.5 w-3.5" />
                  )}
                  另存为…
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
              </div>
            </SurfaceCard>
          </div>
        </div>
      )}

      {/* 模式 2：批量生码与 A4 拼版打印 PDF */}
      {activeTab === "batch" && (
        <div>
          <QrBatchStudio
            style={style}
            outDirOverride={qrDecodeState.outDirOverride}
            desktopDir={desktopDir}
            onChangeOutDir={(outDirOverride) =>
              setQrDecodeState((prev) => ({ ...prev, outDirOverride }))
            }
            onPickOutDir={handlePickOutDir}
            onNotify={pushToast}
          />
        </div>
      )}
    </div>
  );
}
