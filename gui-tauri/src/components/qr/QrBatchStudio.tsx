import { Download, FolderOpen, Loader2, Printer } from "lucide-react";
import { join } from "pathe";
import { useEffect, useMemo, useState } from "react";
import { Button } from "@/components/ui/Button";
import { SurfaceCard } from "@/components/ui/Card";
import { Select } from "@/components/ui/Select";
import { Switch } from "@/components/ui/Switch";
import {
  exportQrSheetPdf,
  openFolderInExplorer,
  pickFiles,
  pickSaveFile,
  resolveDesktopDir,
  revealPathInExplorer,
  runBriefCommand,
  saveRenderedBinaryFile,
} from "@/lib/bridge";
import type { QrEcLevel, QrMatrixData, QrStyleConfig } from "@/lib/qrSpec";
import { rasterizeSvgToPngBytes, renderStyledQrSvg } from "@/lib/qrSvgRenderer";
import { isNull, isNumber } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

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
  onNotify,
}: {
  style: QrStyleConfig;
  onNotify: (kind: "info" | "success" | "warning" | "error", text: string) => void;
}) {
  const [batchText, setBatchText] = useState(SAMPLE_BATCH_TEXT);
  const [encodedItems, setEncodedItems] = useState<BatchEncodedItem[]>([]);
  const [encoding, setEncoding] = useState(false);

  const [exportFormat, setExportFormat] = useState<"png" | "svg">("png");
  const [exportPixelWidth, setExportPixelWidth] = useState("1024");
  const [exportingFiles, setExportingFiles] = useState(false);

  const [sheetLayoutKey, setSheetLayoutKey] = useState("3x4");
  const [cutLines, setCutLines] = useState(true);
  const [exportingPdf, setExportingPdf] = useState(false);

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
    () => encodedItems.filter((item): item is BatchEncodedItem & { matrix: QrMatrixData } => item.ok && Boolean(item.matrix)),
    [encodedItems],
  );

  const selectedSheetLayout =
    defaultTo(SHEET_LAYOUT_PRESETS.find((item) => item.value === sheetLayoutKey), SHEET_LAYOUT_PRESETS[2]);

  const handleBatchExportFiles = async () => {
    if (validItems.length === 0) {
      onNotify("warning", "请先输入至少一条有效内容");
      return;
    }
    const picked = await pickFiles({
      title: "选择批量导出文件夹",
      multiple: false,
      directory: true,
    });
    if (picked.length === 0) {
      return;
    }
    const targetDir = picked[0];
    const widthPx = Number.parseInt(exportPixelWidth, 10) || 1024;
    setExportingFiles(true);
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
        const bytes =
          exportFormat === "svg"
            ? encoder.encode(rendered.svg)
            : await rasterizeSvgToPngBytes(rendered.svg, rendered.width, rendered.height);
        await saveRenderedBinaryFile(targetDir, fileName, bytes);
      }
      onNotify("success", `已批量导出 ${validItems.length} 张 ${exportFormat.toUpperCase()} 二维码`);
      void openFolderInExplorer(targetDir);
    } catch (error) {
      onNotify("error", `批量导出失败：${String(error)}`);
    } finally {
      setExportingFiles(false);
    }
  };

  const handleExportA4SheetPdf = async () => {
    if (validItems.length === 0) {
      onNotify("warning", "请先输入至少一条有效内容");
      return;
    }
    const desktop = await resolveDesktopDir();
    const defaultPath = desktop
      ? join(desktop, `二维码A4拼版_${selectedSheetLayout.cols}x${selectedSheetLayout.rows}.pdf`)
      : `二维码A4拼版_${selectedSheetLayout.cols}x${selectedSheetLayout.rows}.pdf`;
    const savePath = await pickSaveFile({
      title: "保存 A4 拼版打印 PDF",
      defaultPath,
      filters: [{ name: "PDF 文档", extensions: ["pdf"] }],
    });
    if (!savePath) {
      return;
    }
    setExportingPdf(true);
    try {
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
      setExportingPdf(false);
    }
  };

  return (
    <div className="space-y-4">
      <div className="grid grid-cols-1 gap-4 lg:grid-cols-12">
        {/* 左侧多行输入 */}
        <SurfaceCard className="flex flex-col p-4 lg:col-span-5">
          <div className="mb-2 flex items-center justify-between">
            <span className="text-[13px] font-medium text-[var(--foreground)]">
              批量内容清单（每行一枚）
            </span>
            <span className="font-mono text-[11.5px] tabular-nums text-[var(--muted-foreground)]">
              {parsedEntries.length} / 120
            </span>
          </div>
          <textarea
            rows={10}
            value={batchText}
            onChange={(event) => setBatchText(event.target.value)}
            placeholder={"每行输入一条文本或网址\n可用竖线指定每张卡片标题：https://example.com | 1号会议室"}
            className="min-h-[210px] w-full flex-1 resize-y rounded-lg border border-[var(--border)] bg-[var(--bg)]/55 px-3 py-2 font-mono text-[12.5px] leading-relaxed text-[var(--foreground)] placeholder:font-sans placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:bg-[var(--surface)] focus:outline-none"
          />
          <p className="mt-2 text-[11.5px] leading-relaxed text-[var(--muted-foreground)]">
            自动沿用「生码美化」页签的码点、码眼、配色、Logo 与外框样式；用 <code className="font-mono">内容 | 标题</code> 可逐条覆盖卡片主标题。
          </p>
        </SurfaceCard>

        {/* 右侧导出与 A4 打印排版设置 */}
        <div className="flex flex-col gap-3 lg:col-span-7">
          <SurfaceCard className="divide-y divide-[var(--border)]">
            <div className="flex items-center justify-between gap-3 py-2.5 pl-4 pr-2.5">
              <span className="text-[13px] text-[var(--foreground)]">A4 拼版密度</span>
              <Select
                value={sheetLayoutKey}
                onChange={setSheetLayoutKey}
                align="end"
                className="w-[228px]"
                options={SHEET_LAYOUT_PRESETS.map((item) => ({
                  value: item.value,
                  label: item.label,
                }))}
              />
            </div>
            <div className="flex items-center justify-between gap-3 py-2.5 pl-4 pr-2.5">
              <span className="text-[13px] text-[var(--foreground)]">绘制裁切虚线参考线</span>
              <Switch
                checked={cutLines}
                onCheckedChange={setCutLines}
                ariaLabel="绘制裁切虚线参考线"
              />
            </div>
            <div className="flex items-center justify-between gap-3 px-4 py-3">
              <span className="text-[12px] text-[var(--muted-foreground)] tabular-nums">
                预计 {Math.max(1, Math.ceil(validItems.length / (selectedSheetLayout.cols * selectedSheetLayout.rows)))} 页 A4（210 × 297 mm）
              </span>
              <Button
                variant="primary"
                disabled={exportingPdf || validItems.length === 0}
                onClick={() => void handleExportA4SheetPdf()}
              >
                {exportingPdf ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <Printer className="h-3.5 w-3.5" />
                )}
                导出 A4 拼版 PDF…
              </Button>
            </div>
          </SurfaceCard>

          <SurfaceCard className="divide-y divide-[var(--border)]">
            <div className="flex items-center justify-between gap-3 py-2.5 pl-4 pr-2.5">
              <span className="text-[13px] text-[var(--foreground)]">批量单图格式</span>
              <Select
                value={exportFormat}
                onChange={setExportFormat}
                align="end"
                className="w-[158px]"
                options={[
                  { value: "png", label: "PNG 高清位图" },
                  { value: "svg", label: "SVG 矢量原稿" },
                ]}
              />
            </div>
            {exportFormat === "png" && (
              <div className="flex items-center justify-between gap-3 py-2.5 pl-4 pr-2.5">
                <span className="text-[13px] text-[var(--foreground)]">单图导出宽度</span>
                <Select
                  value={exportPixelWidth}
                  onChange={setExportPixelWidth}
                  align="end"
                  className="w-[158px]"
                  options={[
                    { value: "512", label: "512 px" },
                    { value: "1024", label: "1024 px" },
                    { value: "2048", label: "2048 px" },
                  ]}
                />
              </div>
            )}
            <div className="flex items-center justify-end px-4 py-3">
              <Button
                variant="outline"
                disabled={exportingFiles || validItems.length === 0}
                onClick={() => void handleBatchExportFiles()}
              >
                {exportingFiles ? (
                  <Loader2 className="h-3.5 w-3.5 animate-spin" />
                ) : (
                  <FolderOpen className="h-3.5 w-3.5" />
                )}
                <Download className="h-3.5 w-3.5" />
                批量导出全部到文件夹…
              </Button>
            </div>
          </SurfaceCard>
        </div>
      </div>

      {/* 实时批量效果网格 */}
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
    </div>
  );
}
