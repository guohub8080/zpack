import { Download, Loader2, Printer } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { Button } from "@/components/ui/Button";
import { SurfaceCard } from "@/components/ui/Card";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { Select } from "@/components/ui/Select";
import { OpenSettingRow, OutputDirField } from "@/components/ui/SettingRow";
import { Switch } from "@/components/ui/Switch";
import {
  computeNewImageOutput,
  exportQrSheetPdf,
  openFolderInExplorer,
  revealPathInExplorer,
  runBriefCommand,
  saveRenderedBinaryFile,
} from "@/lib/bridge";
import type { QrEcLevel, QrMatrixData, QrStyleConfig } from "@/lib/qrSpec";
import {
  rasterizeSvgToJpegBytes,
  rasterizeSvgToPngBytes,
  renderStyledQrSvg,
} from "@/lib/qrSvgRenderer";
import { defaultTo } from "es-toolkit/compat";
import { isNull, isNumber } from "es-toolkit/predicate";

interface BatchLineEntry {
  content: string;
  titleOverride?: string;
}

interface BatchEncodedItem {
  content: string;
  titleOverride?: string;
  ok: boolean;
  error?: string;
  matrix?: QrMatrixData;
}

type BatchExportMode = "files" | "a4-pdf";
type BatchImageFormat = "png" | "jpg" | "svg";

const SHEET_LAYOUT_PRESETS: { value: string; label: string; cols: number; rows: number }[] = [
  { value: "2x2", label: "2 × 2（每页 4 枚 · 大卡）", cols: 2, rows: 2 },
  { value: "2x3", label: "2 × 3（每页 6 枚 · 标牌）", cols: 2, rows: 3 },
  { value: "3x4", label: "3 × 4（每页 12 枚 · 标准）", cols: 3, rows: 4 },
  { value: "4x5", label: "4 × 5（每页 20 枚 · 贴纸）", cols: 4, rows: 5 },
  { value: "4x6", label: "4 × 6（每页 24 枚 · 小标）", cols: 4, rows: 6 },
];

function sanitizeBatchFileStem(raw: string, fallbackIndex: number): string {
  const cleaned = raw
    .replace(/^https?:\/\//i, "")
    .replace(/[\\/:*?"<>|\r\n\t]+/g, "_")
    .replace(/\s+/g, "_")
    .slice(0, 36)
    .replace(/^_+|_+$/g, "");
  return cleaned || `qr_${String(fallbackIndex + 1).padStart(3, "0")}`;
}

function parseBatchInput(rawText: string): BatchLineEntry[] {
  return rawText
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0)
    .slice(0, 120)
    .map((line) => {
      const pipeIdx = line.indexOf("|");
      if (pipeIdx > 0) {
        const content = line.slice(0, pipeIdx).trim();
        const titleOverride = line.slice(pipeIdx + 1).trim();
        if (content) {
          return { content, titleOverride: titleOverride || undefined };
        }
      }
      return { content: line };
    });
}

const SAMPLE_BATCH_TEXT = [
  "https://github.com/guohub8080/zpack | zpack 主页",
  "https://github.com/guohub8080/zpack/releases | 发行版下载",
  "https://github.com/guohub8080/zpack/issues | 问题反馈",
  "https://github.com/guohub8080/zpack#readme | 使用文档",
].join("\n");

export function QrBatchStudio({
  style,
  outDirOverride,
  desktopDir,
  onChangeOutDir,
  onPickOutDir,
  onNotify,
}: {
  style: QrStyleConfig;
  outDirOverride: string;
  desktopDir: string;
  onChangeOutDir: (nextValue: string) => void;
  onPickOutDir: () => void | Promise<void>;
  onNotify: (kind: "info" | "success" | "warning" | "error", text: string) => void;
}) {
  const [batchText, setBatchText] = useState(SAMPLE_BATCH_TEXT);
  const [encodedItems, setEncodedItems] = useState<BatchEncodedItem[]>([]);
  const [encoding, setEncoding] = useState(false);

  const [exportMode, setExportMode] = useState<BatchExportMode>("files");
  const [exportFormat, setExportFormat] = useState<BatchImageFormat>("png");
  const [exportPixelWidth, setExportPixelWidth] = useState("1024");
  const [sheetLayoutKey, setSheetLayoutKey] = useState("3x4");
  const [cutLines, setCutLines] = useState(true);
  const [exportBusy, setExportBusy] = useState(false);

  const parsedEntries = useMemo(() => parseBatchInput(batchText), [batchText]);

  useEffect(() => {
    if (parsedEntries.length === 0) {
      setEncodedItems([]);
      return;
    }
    let cancelled = false;
    const timer = window.setTimeout(() => {
      setEncoding(true);
      const args = ["qr", "matrix", "--batch", "--ec", style.ecLevel];
      if (!isNull(style.lockedVersion)) {
        args.push("--version", String(style.lockedVersion));
      }
      for (const entry of parsedEntries) {
        args.push(entry.content);
      }
      void runBriefCommand(args)
        .then((reply) => {
          if (cancelled) return;
          if (reply.exit_code !== 0 || !reply.data) {
            onNotify("error", reply.error_info?.trim() || "批量编码二维码失败");
            return;
          }
          const parsed = JSON.parse(reply.data) as {
            items?: Array<{
              text: string;
              ok: boolean;
              version?: number;
              size?: number;
              ec_level?: QrEcLevel;
              rows?: string[];
              error?: string;
            }>;
          };
          const rawItems = Array.isArray(parsed.items) ? parsed.items : [];
          setEncodedItems(
            parsedEntries.map((entry, idx) => {
              const found = rawItems[idx];
              if (found?.ok && Array.isArray(found.rows) && isNumber(found.size)) {
                return {
                  content: entry.content,
                  titleOverride: entry.titleOverride,
                  ok: true,
                  matrix: {
                    version: defaultTo(found.version, 1),
                    size: found.size,
                    ecLevel: defaultTo(found.ec_level, style.ecLevel),
                    rows: found.rows,
                  },
                };
              }
              return {
                content: entry.content,
                titleOverride: entry.titleOverride,
                ok: false,
                error: found?.error || "编码失败",
              };
            }),
          );
        })
        .catch((error) => {
          if (!cancelled) {
            onNotify("error", String(error));
          }
        })
        .finally(() => {
          if (!cancelled) {
            setEncoding(false);
          }
        });
    }, 160);

    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [parsedEntries, style.ecLevel, style.lockedVersion, onNotify]);

  const validItems = useMemo(
    () =>
      encodedItems.filter(
        (item): item is BatchEncodedItem & { matrix: QrMatrixData } =>
          item.ok && Boolean(item.matrix),
      ),
    [encodedItems],
  );

  const selectedSheetLayout = defaultTo(
    SHEET_LAYOUT_PRESETS.find((item) => item.value === sheetLayoutKey),
    SHEET_LAYOUT_PRESETS[2],
  );

  const jpgMatteColor =
    style.bgMode === "solid" && style.bgColor ? style.bgColor : "#FFFFFF";

  const handleBatchExportFiles = async () => {
    if (validItems.length === 0) {
      onNotify("warning", "请先输入至少一条有效内容");
      return;
    }
    const targetDir = outDirOverride.trim() || desktopDir;
    if (!targetDir) {
      onNotify("error", "无法推导输出位置，请先点击「选择」指定目录");
      return;
    }
    const widthPx = Number.parseInt(exportPixelWidth, 10) || 1024;
    setExportBusy(true);
    try {
      const encoder = new TextEncoder();
      for (let idx = 0; idx < validItems.length; idx += 1) {
        const item = validItems[idx];
        const rendered = renderStyledQrSvg(item.matrix, style, {
          exportWidthPx: widthPx,
          titleOverride: item.titleOverride,
          idPrefix: `zqr-b-${idx}`,
        });
        const stem = sanitizeBatchFileStem(item.titleOverride || item.content, idx);
        const fileName = `${String(idx + 1).padStart(2, "0")}_${stem}.${exportFormat}`;
        let bytes: Uint8Array;
        if (exportFormat === "svg") {
          bytes = encoder.encode(rendered.svg);
        } else if (exportFormat === "jpg") {
          bytes = await rasterizeSvgToJpegBytes(
            rendered.svg,
            rendered.width,
            rendered.height,
            jpgMatteColor,
          );
        } else {
          bytes = await rasterizeSvgToPngBytes(
            rendered.svg,
            rendered.width,
            rendered.height,
          );
        }
        await saveRenderedBinaryFile(targetDir, fileName, bytes);
      }
      onNotify(
        "success",
        `已批量导出 ${validItems.length} 张 ${exportFormat.toUpperCase()} 二维码`,
      );
      void openFolderInExplorer(targetDir);
    } catch (error) {
      onNotify("error", `批量导出失败：${String(error)}`);
    } finally {
      setExportBusy(false);
    }
  };

  const handleExportA4SheetPdf = async () => {
    if (validItems.length === 0) {
      onNotify("warning", "请先输入至少一条有效内容");
      return;
    }
    setExportBusy(true);
    try {
      const defaultName = `二维码A4拼版_${selectedSheetLayout.cols}x${selectedSheetLayout.rows}.pdf`;
      const savePath = await computeNewImageOutput(defaultName, outDirOverride);
      if (!savePath) {
        onNotify("error", "无法推导输出位置，请先选择目录");
        return;
      }
      const pngPages: Uint8Array[] = [];
      for (let idx = 0; idx < validItems.length; idx += 1) {
        const item = validItems[idx];
        const rendered = renderStyledQrSvg(item.matrix, style, {
          exportWidthPx: 960,
          titleOverride: item.titleOverride,
          idPrefix: `zqr-pdf-${idx}`,
        });
        const pngBytes = await rasterizeSvgToPngBytes(
          rendered.svg,
          rendered.width,
          rendered.height,
        );
        pngPages.push(pngBytes);
      }
      const saved = await exportQrSheetPdf({
        pngPages,
        outputPdf: savePath,
        cols: selectedSheetLayout.cols,
        rows: selectedSheetLayout.rows,
        cutLines,
        fitPage: false,
      });
      const pageCount = Math.ceil(
        validItems.length / (selectedSheetLayout.cols * selectedSheetLayout.rows),
      );
      onNotify("success", `已生成 ${pageCount} 页 A4 拼版 PDF（共 ${validItems.length} 枚码）`);
      void revealPathInExplorer(saved);
    } catch (error) {
      onNotify("error", `生成 A4 打印 PDF 失败：${String(error)}`);
    } finally {
      setExportBusy(false);
    }
  };

  const estimatedPages = Math.max(
    1,
    Math.ceil(validItems.length / (selectedSheetLayout.cols * selectedSheetLayout.rows)),
  );

  return (
    <div className="space-y-4">
      {/* 1. 批量输入 */}
      <SurfaceCard className="p-4">
        <div className="mb-2 flex items-center justify-between">
          <span className="text-[13px] font-medium text-[var(--foreground)]">
            批量内容清单（每行一枚）
          </span>
          <span className="font-mono text-[11.5px] tabular-nums text-[var(--muted-foreground)]">
            {parsedEntries.length} / 120
          </span>
        </div>
        <textarea
          rows={6}
          value={batchText}
          onChange={(event) => setBatchText(event.target.value)}
          placeholder={"每行输入一条文本或网址\n可用竖线指定每张卡片标题：https://example.com | 1号会议室"}
          className="w-full resize-y rounded-lg border border-[var(--border)] bg-[var(--bg)]/55 px-3 py-2 font-mono text-[12.5px] leading-relaxed text-[var(--foreground)] placeholder:font-sans placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:bg-[var(--surface)] focus:outline-none"
        />
        <p className="mt-2 text-[11.5px] leading-relaxed text-[var(--muted-foreground)]">
          自动沿用「生码美化」页签的外观样式；用 <code className="font-mono">内容 | 标题</code> 可逐条覆盖卡片主标题。
        </p>
      </SurfaceCard>

      {/* 2. 实时批量效果网格 */}
      <SurfaceCard className="p-4">
        <div className="mb-3 flex items-center justify-between">
          <span className="text-[13px] font-medium text-[var(--foreground)]">
            批量效果预览（{validItems.length} 枚就绪）
          </span>
          {encoding && (
            <span className="inline-flex items-center gap-1.5 text-[12px] text-[var(--muted-foreground)]">
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
              正在编码…
            </span>
          )}
        </div>

        {encodedItems.length === 0 ? (
          <div className="py-10 text-center text-[13px] text-[var(--muted-foreground)]">
            在上方输入多行内容即可实时批量生成
          </div>
        ) : (
          <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 lg:grid-cols-4">
            {encodedItems.slice(0, 24).map((item, idx) => {
              const rendered = item.matrix
                ? renderStyledQrSvg(item.matrix, style, {
                    exportWidthPx: 320,
                    titleOverride: item.titleOverride,
                    idPrefix: `zqr-pv-${idx}`,
                  })
                : null;
              return (
                <div
                  key={`${idx}-${item.content}`}
                  className="flex flex-col items-center gap-2 rounded-xl border border-[var(--border)] bg-[var(--bg)]/50 p-3"
                >
                  {rendered ? (
                    <div
                      className="flex h-36 w-full items-center justify-center [&>svg]:max-h-full [&>svg]:max-w-full [&>svg]:h-auto [&>svg]:w-auto"
                      dangerouslySetInnerHTML={{ __html: rendered.svg }}
                    />
                  ) : (
                    <div className="flex h-36 w-full items-center justify-center text-center text-[12px] text-[var(--danger)]">
                      {item.error || "超出所锁版本容量"}
                    </div>
                  )}
                  <div className="w-full truncate text-center text-[11.5px] text-[var(--muted-foreground)]">
                    {item.titleOverride || item.content}
                  </div>
                </div>
              );
            })}
          </div>
        )}
        {encodedItems.length > 24 && (
          <div className="mt-3 text-center text-[12px] text-[var(--muted-foreground)]">
            预览展示前 24 枚，导出时将包含全部 {encodedItems.length} 枚二维码
          </div>
        )}
      </SurfaceCard>

      {/* 3. 最底部统一导出区 */}
      <SurfaceCard className="p-4">
        <div className="mb-2 text-[13px] font-medium text-[var(--foreground)]">
          导出设置
        </div>

        <div className="space-y-1">
          <OpenSettingRow label="导出方式">
            <SegmentedControl<BatchExportMode>
              ariaLabel="批量导出方式"
              value={exportMode}
              onChange={setExportMode}
              options={[
                { value: "files", label: "批量导出图片" },
                { value: "a4-pdf", label: "A4 拼版打印 PDF" },
              ]}
            />
          </OpenSettingRow>

          {exportMode === "files" && (
            <>
              <OpenSettingRow label="单图格式">
                <SegmentedControl<BatchImageFormat>
                  ariaLabel="批量单图格式"
                  value={exportFormat}
                  onChange={setExportFormat}
                  options={[
                    { value: "png", label: "PNG" },
                    { value: "jpg", label: "JPG" },
                    { value: "svg", label: "SVG" },
                  ]}
                />
              </OpenSettingRow>

              {exportFormat !== "svg" && (
                <OpenSettingRow label="单图宽度">
                  <Select
                    value={exportPixelWidth}
                    onChange={setExportPixelWidth}
                    align="start"
                    className="w-[158px]"
                    options={[
                      { value: "512", label: "512 px" },
                      { value: "1024", label: "1024 px" },
                      { value: "2048", label: "2048 px" },
                    ]}
                  />
                </OpenSettingRow>
              )}
            </>
          )}

          {exportMode === "a4-pdf" && (
            <>
              <OpenSettingRow label="拼版密度" hint={`预计 ${estimatedPages} 页 A4`}>
                <Select
                  value={sheetLayoutKey}
                  onChange={setSheetLayoutKey}
                  align="start"
                  className="w-[240px]"
                  options={SHEET_LAYOUT_PRESETS.map((item) => ({
                    value: item.value,
                    label: item.label,
                  }))}
                />
              </OpenSettingRow>
              <OpenSettingRow label="裁切参考线">
                <Switch
                  checked={cutLines}
                  onCheckedChange={setCutLines}
                  ariaLabel="绘制裁切虚线参考线"
                />
              </OpenSettingRow>
            </>
          )}

          <OpenSettingRow label="输出位置" hint="默认桌面" alignTop>
            <OutputDirField
              value={outDirOverride}
              onChange={onChangeOutDir}
              onPickDir={onPickOutDir}
              defaultDir={desktopDir}
              placeholder="保存到桌面"
            />
          </OpenSettingRow>
        </div>

        <div className="mt-4 flex flex-wrap items-center gap-2.5 border-t border-[var(--border)]/80 pt-3.5">
          {exportMode === "files" ? (
            <Button
              variant="primary"
              size="lg"
              disabled={exportBusy || validItems.length === 0}
              onClick={() => void handleBatchExportFiles()}
            >
              {exportBusy ? (
                <Loader2 className="h-4 w-4 animate-spin" />
              ) : (
                <Download className="h-4 w-4" />
              )}
              批量导出 {validItems.length} 张 {exportFormat.toUpperCase()}
            </Button>
          ) : (
            <Button
              variant="primary"
              size="lg"
              disabled={exportBusy || validItems.length === 0}
              onClick={() => void handleExportA4SheetPdf()}
            >
              {exportBusy ? (
                <Loader2 className="h-4 w-4 animate-spin" />
              ) : (
                <Printer className="h-4 w-4" />
              )}
              生成 A4 拼版 PDF（{estimatedPages} 页）
            </Button>
          )}
        </div>
      </SurfaceCard>
    </div>
  );
}
