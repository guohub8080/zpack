import {
  ArrowDown,
  ArrowUp,
  Copy,
  Eye,
  EyeOff,
  FileText,
  FolderOpen,
  GripVertical,
  Loader2,
  Plus,
  Trash2,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/Button";
import { SurfaceCard } from "@/components/ui/Card";
import { PageContainer } from "@/components/ui/PageContainer";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { Select } from "@/components/ui/Select";
import {
  EmptyDropHero,
  OpenSettingRow,
  OutputDirField,
  SingleFileCard,
} from "@/components/ui/SettingRow";
import { Slider } from "@/components/ui/Slider";
import { SortableDragHandle, SortableItem, SortableList } from "@/components/ui/Sortable";
import { Switch } from "@/components/ui/Switch";
import {
  useApp,
  type OcrEngineChoice,
  type PdfSingleToolKey,
} from "@/context/AppContext";
import {
  computeDirOutput,
  computeNamedOutput,
  computeSuffixedOutput,
  openFolderInExplorer,
  pickFiles,
  resolveParentDir,
  runBriefCommand,
  saveRenderedBinaryFile,
} from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { displayLeafName, displayStem } from "@/lib/format";
import { IMAGE_DIALOG_FILTERS } from "@/lib/mediaSpec";
import { openPdfPreviewSession, renderPdfPageToImageBytes } from "@/lib/pdfRenderer";
import { parsePagesSpecToSet, PDF_DIALOG_FILTERS } from "@/lib/pdfSpec";
import { isNumber } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

const INPUT_CLASS =
  "h-8.5 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 text-[13px] text-[var(--foreground)] placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none";

const COMPRESS_QUALITY_CHIPS: { value: number; label: string }[] = [
  { value: 60, label: "60 · 轻巧" },
  { value: 75, label: "75 · 均衡" },
  { value: 85, label: "85 · 高清" },
];

/** 解析锚点文件的默认父目录 */
function useAnchorParentDir(anchorPath: string): string {
  const [dir, setDir] = useState("");
  useEffect(() => {
    if (!anchorPath) {
      setDir("");
      return;
    }
    let cancelled = false;
    void resolveParentDir(anchorPath).then((resolved) => {
      if (!cancelled) {
        setDir(defaultTo(resolved, ""));
      }
    });
    return () => {
      cancelled = true;
    };
  }, [anchorPath]);
  return dir;
}

/** 带显隐切换的紧凑密码输入框 */
function PasswordInput({
  value,
  onChange,
  placeholder,
  ariaLabel,
}: {
  value: string;
  onChange: (next: string) => void;
  placeholder: string;
  ariaLabel: string;
}) {
  const [visible, setVisible] = useState(false);
  return (
    <div className="relative flex w-full max-w-[260px] items-center">
      <input
        type={visible ? "text" : "password"}
        value={value}
        onChange={(event) => onChange(event.target.value)}
        placeholder={placeholder}
        aria-label={ariaLabel}
        className={`${INPUT_CLASS} w-full pr-9`}
      />
      <button
        type="button"
        onClick={() => setVisible((prev) => !prev)}
        aria-label={visible ? "隐藏密码" : "显示密码"}
        className="absolute right-2 rounded-md p-1 text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]"
      >
        {visible ? <EyeOff className="h-3.5 w-3.5" /> : <Eye className="h-3.5 w-3.5" />}
      </button>
    </div>
  );
}

/** 复用单 PDF 槽位读写 hook */
function usePdfSlot(toolKey: PdfSingleToolKey) {
  const { pdfToolsState, setPdfToolsState } = useApp();
  const slot = pdfToolsState.slots[toolKey];
  const updateSlot = (patch: Partial<typeof slot>) => {
    setPdfToolsState((prev) => ({
      ...prev,
      slots: {
        ...prev.slots,
        [toolKey]: { ...prev.slots[toolKey], ...patch },
      },
    }));
  };
  const pickPdf = async (onPicked?: () => void) => {
    const picked = await pickFiles({
      title: "选择 PDF 文档",
      multiple: false,
      directory: false,
      filters: PDF_DIALOG_FILTERS,
    });
    if (picked[0]) {
      updateSlot({ pdfPath: picked[0] });
      onPicked?.();
    }
  };
  const pickOutDir = async () => {
    const picked = await pickFiles({ title: "选择输出目录", directory: true });
    if (picked[0]) {
      updateSlot({ outDirOverride: picked[0] });
    }
  };
  const clearSlot = () => {
    updateSlot({ pdfPath: "", password: "", outDirOverride: "" });
  };
  return { slot, updateSlot, pickPdf, pickOutDir, clearSlot };
}

/** 1. 图片转 PDF（`zpack pdf from-images`） */
export function PdfFromImagesPage() {
  const { pdfToolsState, setPdfToolsState, launchTask, pushToast } = useApp();
  const [pageSize, setPageSize] = useState<"fit" | "a4" | "letter">("fit");
  const [marginMm, setMarginMm] = useState("0");
  const [submitting, setSubmitting] = useState(false);

  const images = pdfToolsState.imagePaths;
  const defaultDir = useAnchorParentDir(defaultTo(images[0], ""));

  const handlePickImages = async () => {
    const picked = await pickFiles({
      title: "选择要合成 PDF 的图片（支持多选）",
      multiple: true,
      directory: false,
      filters: IMAGE_DIALOG_FILTERS,
    });
    if (picked.length > 0) {
      setPdfToolsState((prev) => ({
        ...prev,
        imagePaths: [...prev.imagePaths, ...picked.filter((p) => !prev.imagePaths.includes(p))],
      }));
    }
  };

  const handlePickOutDir = async () => {
    const picked = await pickFiles({ title: "选择输出目录", directory: true });
    if (picked[0]) {
      setPdfToolsState((prev) => ({ ...prev, fromImagesOutDir: picked[0] }));
    }
  };

  const reorderImages = (fromIdx: number, toIdx: number) => {
    setPdfToolsState((prev) => {
      if (
        fromIdx < 0 ||
        toIdx < 0 ||
        fromIdx >= prev.imagePaths.length ||
        toIdx >= prev.imagePaths.length ||
        fromIdx === toIdx
      ) {
        return prev;
      }
      const copy = [...prev.imagePaths];
      const [moved] = copy.splice(fromIdx, 1);
      copy.splice(toIdx, 0, moved);
      return { ...prev, imagePaths: copy };
    });
  };

  const handleClear = () => {
    setPdfToolsState((prev) => ({ ...prev, imagePaths: [], fromImagesOutDir: "" }));
  };

  const handleRun = async () => {
    if (images.length === 0) return;
    setSubmitting(true);
    try {
      const outPath = await computeNamedOutput(
        images[0],
        "图片合成.pdf",
        pdfToolsState.fromImagesOutDir,
      );
      if (!outPath) {
        pushToast("error", "无法推导输出路径");
        return;
      }
      const folder = await resolveParentDir(outPath);
      const args = [
        "pdf",
        "from-images",
        ...images,
        "--output",
        outPath,
        "--size",
        pageSize === "fit" ? "auto" : pageSize,
      ];
      if (Number(marginMm) > 0) {
        args.push("--margin", marginMm.trim());
      }
      await launchTask({
        title: displayLeafName(outPath),
        verb: "图片转 PDF",
        summarizeKind: "pdf-tools",
        summaryHint: `${images.length} 页`,
        args,
        workingDir: folder,
        folder,
        product: outPath,
      });
    } finally {
      setSubmitting(false);
    }
  };

  if (images.length === 0) {
    return (
      <EmptyDropHero
        title="拖入多张图片合成 PDF"
        description="支持 PNG / JPG / WebP / BMP / TIFF / HEIC，按顺序排版，支持自适应原图、A4 或 Letter 纸型"
        fileLabel="选择图片…"
        onPickFiles={handlePickImages}
      />
    );
  }

  return (
    <PageContainer size="lg" className="flex flex-col gap-4">
      <SurfaceCard className="overflow-hidden">
        <div className="flex items-center justify-between border-b border-[var(--border)] bg-[var(--bg)]/50 px-3.5 py-2">
          <span className="text-[13px] font-medium text-[var(--foreground)]">
            待合成图片（{images.length} 张）
          </span>
          <div className="flex items-center gap-1.5">
            <Button variant="outline" size="sm" onClick={() => void handlePickImages()}>
              <Plus className="h-3.5 w-3.5" />
              添加图片…
            </Button>
            <Button variant="ghost" size="sm" onClick={handleClear}>
              清空
            </Button>
          </div>
        </div>
        <SortableList
          items={images}
          disabled={images.length <= 1}
          onReorder={reorderImages}
          renderOverlay={(activePath) => {
            const activeIdx = images.indexOf(activePath);
            if (activeIdx < 0) return null;
            return (
              <div className="flex select-none items-center gap-2 px-3.5 py-2 text-[12.5px]">
                <GripVertical className="h-3.5 w-3.5 shrink-0 text-[var(--primary)]" />
                <span className="w-6 shrink-0 font-mono text-[11px] font-semibold text-[var(--primary)] tabular-nums">
                  {activeIdx + 1}.
                </span>
                <span className="min-w-0 flex-1 truncate font-mono text-[12px] text-[var(--foreground)]">
                  {displayLeafName(activePath)}
                </span>
              </div>
            );
          }}
        >
          <ul className="max-h-[260px] divide-y divide-[var(--border)]/70 overflow-y-auto">
            {images.map((path, idx) => (
              <SortableItem
                key={path}
                id={path}
                as="li"
                disabled={images.length <= 1}
                className="group flex items-center gap-2 bg-[var(--surface)] px-3.5 py-2 text-[12.5px] transition-colors hover:bg-[var(--surface-hover)]/45"
              >
                {images.length > 1 && <SortableDragHandle />}
                <span className="w-6 shrink-0 font-mono text-[11px] text-[var(--muted-foreground)] tabular-nums">
                  {idx + 1}.
                </span>
                <span className="min-w-0 flex-1 truncate font-mono text-[12px] text-[var(--foreground)]">
                  {displayLeafName(path)}
                </span>
                <button
                  type="button"
                  disabled={idx === 0}
                  onClick={() => reorderImages(idx, idx - 1)}
                  className="rounded p-1 text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)] disabled:opacity-30"
                >
                  <ArrowUp className="h-3.5 w-3.5" />
                </button>
                <button
                  type="button"
                  disabled={idx === images.length - 1}
                  onClick={() => reorderImages(idx, idx + 1)}
                  className="rounded p-1 text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)] disabled:opacity-30"
                >
                  <ArrowDown className="h-3.5 w-3.5" />
                </button>
                <button
                  type="button"
                  onClick={() =>
                    setPdfToolsState((prev) => ({
                      ...prev,
                      imagePaths: prev.imagePaths.filter((_, itemIdx) => itemIdx !== idx),
                    }))
                  }
                  className="rounded p-1 text-[var(--muted-foreground)] hover:text-[var(--danger)]"
                >
                  <Trash2 className="h-3.5 w-3.5" />
                </button>
              </SortableItem>
            ))}
          </ul>
        </SortableList>
      </SurfaceCard>

      <div className="space-y-1">
        <OpenSettingRow label="纸张规格" hint="按原图尺寸或统一装入标准纸型">
          <SegmentedControl<"fit" | "a4" | "letter">
            ariaLabel="PDF 纸张规格"
            value={pageSize}
            options={[
              { value: "fit", label: "自适应原图" },
              { value: "a4", label: "A4 (210×297mm)" },
              { value: "letter", label: "Letter" },
            ]}
            onChange={setPageSize}
          />
        </OpenSettingRow>
        <OpenSettingRow label="页边距" hint="单位毫米（mm）">
          <input
            type="number"
            min={0}
            max={50}
            value={marginMm}
            onChange={(e) => setMarginMm(e.target.value)}
            className={`${INPUT_CLASS} w-[96px] font-mono`}
          />
        </OpenSettingRow>
        <OpenSettingRow label="输出位置" hint="默认首张图片旁" alignTop>
          <OutputDirField
            value={pdfToolsState.fromImagesOutDir}
            onChange={(fromImagesOutDir) =>
              setPdfToolsState((prev) => ({ ...prev, fromImagesOutDir }))
            }
            onPickDir={handlePickOutDir}
            defaultDir={defaultDir}
          />
        </OpenSettingRow>
      </div>

      <div className="flex items-center gap-2.5 pt-2">
        <Button variant="danger-outline" size="lg" onClick={handleClear}>
          清空
        </Button>
        <Button variant="primary" size="lg" disabled={submitting} onClick={() => void handleRun()}>
          生成 {images.length} 页 PDF
        </Button>
      </div>
    </PageContainer>
  );
}

/** 2. PDF 转图片（纯内存 `pdfjs-dist` 高清渲染直写 PNG / JPG / WebP，零临时预览图） */
export function PdfToImagesPage() {
  const { pushToast } = useApp();
  const { slot, updateSlot, pickPdf, pickOutDir, clearSlot } = usePdfSlot("pdf-to-images");
  const defaultDir = useAnchorParentDir(slot.pdfPath);

  const [imgFormat, setImgFormat] = useState<"png" | "jpg" | "webp">("png");
  const [imgDpi, setImgDpi] = useState<"72" | "150" | "200" | "300">("150");
  const [pagesSpec, setPagesSpec] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [progress, setProgress] = useState<{ done: number; total: number } | null>(null);
  const [lastOutDir, setLastOutDir] = useState("");
  const abortRef = useRef<AbortController | null>(null);

  const handleRun = async () => {
    if (!slot.pdfPath) return;
    const outDir = await computeDirOutput(slot.pdfPath, "-pages", slot.outDirOverride);
    if (!outDir) {
      pushToast("error", "无法推导图片输出目录");
      return;
    }
    const controller = new AbortController();
    abortRef.current = controller;
    setSubmitting(true);
    setLastOutDir("");
    let session: Awaited<ReturnType<typeof openPdfPreviewSession>> = null;
    try {
      session = await openPdfPreviewSession(slot.pdfPath, slot.password);
      if (!session) {
        pushToast("error", "无法打开 PDF 文件流");
        return;
      }
      const totalPages = session.doc.numPages;
      const targetPages = pagesSpec.trim()
        ? Array.from(parsePagesSpecToSet(pagesSpec, totalPages)).sort((a, b) => a - b)
        : Array.from({ length: totalPages }, (_, idx) => idx + 1);
      if (targetPages.length === 0) {
        pushToast("warning", "页码范围内没有有效页面");
        return;
      }
      const stem = displayStem(slot.pdfPath) || "page";
      const padLen = Math.max(2, String(totalPages).length);
      setProgress({ done: 0, total: targetPages.length });

      for (let idx = 0; idx < targetPages.length; idx += 1) {
        if (controller.signal.aborted) {
          pushToast("info", `已中止导出（已写出 ${idx} 页）`);
          break;
        }
        const pageNum = targetPages[idx];
        const bytes = await renderPdfPageToImageBytes({
          doc: session.doc,
          pageNumber: pageNum,
          dpi: Number(imgDpi),
          format: imgFormat,
          quality: 0.92,
          signal: controller.signal,
        });
        const fileName = `${stem}_p${String(pageNum).padStart(padLen, "0")}.${imgFormat}`;
        await saveRenderedBinaryFile(outDir, fileName, bytes);
        setProgress({ done: idx + 1, total: targetPages.length });
      }
      if (!controller.signal.aborted) {
        setLastOutDir(outDir);
        pushToast("success", `已将 ${targetPages.length} 页导出为 ${imgFormat.toUpperCase()} 图片`);
      }
    } catch (error) {
      if ((error as { name?: string })?.name !== "AbortError") {
        pushToast("error", `PDF 转图片失败：${String(error)}`);
      }
    } finally {
      await session?.destroy();
      abortRef.current = null;
      setProgress(null);
      setSubmitting(false);
    }
  };

  if (!slot.pdfPath) {
    return (
      <EmptyDropHero
        title="拖入 PDF 导出为高清图片"
        description="纯内存渲染逐页直写 PNG / JPG / WebP，支持 72–300 DPI 与自定义页码范围，全程零临时文件"
        fileLabel="选择 PDF…"
        onPickFiles={() => void pickPdf(() => setLastOutDir(""))}
      />
    );
  }

  return (
    <PageContainer size="lg" className="flex flex-col gap-4">
      <div className="flex items-center justify-between gap-2">
        <span className="text-[13px] font-medium text-[var(--foreground)]">当前 PDF 文档</span>
        <Button variant="outline" size="sm" onClick={() => void pickPdf(() => setLastOutDir(""))}>
          <FolderOpen className="h-3.5 w-3.5" />
          更换 PDF…
        </Button>
      </div>
      <SingleFileCard path={slot.pdfPath} sizeBytes={null} onClear={clearSlot} />

      <div className="space-y-1">
        <OpenSettingRow label="导出格式" hint="纯内存渲染直写">
          <SegmentedControl<"png" | "jpg" | "webp">
            ariaLabel="导出图片格式"
            value={imgFormat}
            options={[
              { value: "png", label: "PNG 无损" },
              { value: "jpg", label: "JPG 轻巧" },
              { value: "webp", label: "WebP" },
            ]}
            onChange={setImgFormat}
          />
        </OpenSettingRow>
        <OpenSettingRow label="清晰度" hint="印刷推荐 300 DPI，屏幕阅读 150 DPI">
          <SegmentedControl<"72" | "150" | "200" | "300">
            ariaLabel="DPI"
            value={imgDpi}
            options={[
              { value: "72", label: "72 DPI" },
              { value: "150", label: "150 DPI" },
              { value: "200", label: "200 DPI" },
              { value: "300", label: "300 DPI" },
            ]}
            onChange={setImgDpi}
          />
        </OpenSettingRow>
        <OpenSettingRow label="页码范围" hint="留空导出全部页，如 1-3,5">
          <input
            type="text"
            value={pagesSpec}
            onChange={(e) => setPagesSpec(e.target.value)}
            placeholder="全部页"
            className={`${INPUT_CLASS} w-[180px] font-mono`}
          />
        </OpenSettingRow>
        <OpenSettingRow label="文档密码" hint="加密 PDF 才需要填写">
          <PasswordInput
            value={slot.password}
            onChange={(password) => updateSlot({ password })}
            placeholder="未加密留空"
            ariaLabel="文档密码"
          />
        </OpenSettingRow>
        <OpenSettingRow label="输出位置" hint="默认同目录" alignTop>
          <OutputDirField
            value={slot.outDirOverride}
            onChange={(outDirOverride) => updateSlot({ outDirOverride })}
            onPickDir={pickOutDir}
            defaultDir={defaultDir}
          />
        </OpenSettingRow>
      </div>

      {progress && (
        <SurfaceCard className="p-3.5">
          <div className="flex items-center justify-between text-[12.5px]">
            <span className="flex items-center gap-2 text-[var(--foreground)]">
              <Loader2 className="h-4 w-4 animate-spin text-[var(--primary)]" />
              正在导出第 {progress.done} / {progress.total} 页…
            </span>
            <Button variant="danger-outline" size="sm" onClick={() => abortRef.current?.abort()}>
              中止
            </Button>
          </div>
          <div className="mt-2 h-1.5 w-full overflow-hidden rounded-full bg-[var(--surface-hover)]">
            <div
              className="h-full rounded-full bg-[var(--primary)] transition-all duration-200"
              style={{
                width: `${Math.round((progress.done / Math.max(1, progress.total)) * 100)}%`,
              }}
            />
          </div>
        </SurfaceCard>
      )}

      {lastOutDir && (
        <SurfaceCard className="flex items-center justify-between gap-3 px-4 py-3">
          <div className="min-w-0 text-[12.5px] text-[var(--foreground)]">
            导出完成：
            <span className="font-mono text-[11.5px] text-[var(--muted-foreground)]">
              {lastOutDir}
            </span>
          </div>
          <Button
            variant="outline"
            size="sm"
            onClick={() =>
              void openFolderInExplorer(lastOutDir).catch((error) =>
                pushToast("error", String(error)),
              )
            }
          >
            <FolderOpen className="h-3.5 w-3.5" />
            打开目录
          </Button>
        </SurfaceCard>
      )}

      <div className="flex items-center gap-2.5 pt-2">
        <Button variant="danger-outline" size="lg" onClick={clearSlot}>
          取消
        </Button>
        <Button variant="primary" size="lg" disabled={submitting} onClick={() => void handleRun()}>
          导出为 {imgFormat.toUpperCase()} 图片
        </Button>
      </div>
    </PageContainer>
  );
}

/** 3. PDF 压缩（`zpack pdf compress`） */
export function PdfCompressPage() {
  const { launchTask } = useApp();
  const { slot, updateSlot, pickPdf, pickOutDir, clearSlot } = usePdfSlot("pdf-compress");
  const defaultDir = useAnchorParentDir(slot.pdfPath);
  const [quality, setQuality] = useState(75);
  const [submitting, setSubmitting] = useState(false);

  const handleRun = async () => {
    if (!slot.pdfPath) return;
    setSubmitting(true);
    try {
      const outPath = await computeSuffixedOutput(
        slot.pdfPath,
        "-compressed.pdf",
        slot.outDirOverride,
      );
      if (!outPath) return;
      const folder = await resolveParentDir(outPath);
      const args = ["pdf", "compress", slot.pdfPath, "--output", outPath, "--quality", String(quality)];
      if (slot.password) {
        args.push("--password", slot.password);
      }
      await launchTask({
        title: displayLeafName(slot.pdfPath),
        verb: "PDF 压缩",
        summarizeKind: "pdf-tools",
        args,
        workingDir: folder,
        folder,
        product: outPath,
      });
    } finally {
      setSubmitting(false);
    }
  };

  if (!slot.pdfPath) {
    return (
      <EmptyDropHero
        title="拖入 PDF 瘦身压缩"
        description="清理孤儿冗余对象、重压内嵌图片与内容流，保持矢量文字清晰锐利"
        fileLabel="选择 PDF…"
        onPickFiles={() => void pickPdf()}
      />
    );
  }

  return (
    <PageContainer size="lg" className="flex flex-col gap-4">
      <div className="flex items-center justify-between gap-2">
        <span className="text-[13px] font-medium text-[var(--foreground)]">当前 PDF 文档</span>
        <Button variant="outline" size="sm" onClick={() => void pickPdf()}>
          <FolderOpen className="h-3.5 w-3.5" />
          更换 PDF…
        </Button>
      </div>
      <SingleFileCard path={slot.pdfPath} sizeBytes={null} onClear={clearSlot} />

      <div className="space-y-1">
        <OpenSettingRow label="内嵌图画质" hint="数值越低体积越小，文字不受影响" alignTop>
          <div className="space-y-2">
            <div className="flex items-center gap-3">
              <Slider
                value={quality}
                min={40}
                max={95}
                step={5}
                ariaLabel="压缩画质"
                className="max-w-[260px] flex-1"
                onChange={setQuality}
              />
              <span className="inline-flex h-7 min-w-[44px] items-center justify-center rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2 font-mono text-[12.5px] font-semibold tabular-nums">
                {quality}
              </span>
            </div>
            <div className="flex flex-wrap gap-1.5">
              {COMPRESS_QUALITY_CHIPS.map((chip) => (
                <button
                  key={chip.value}
                  type="button"
                  onClick={() => setQuality(chip.value)}
                  className={cn(
                    "h-6 cursor-pointer rounded-md border px-2 text-[11.5px] transition-colors",
                    quality === chip.value
                      ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_11%,var(--surface))] font-medium text-[var(--primary)]"
                      : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:text-[var(--foreground)]",
                  )}
                >
                  {chip.label}
                </button>
              ))}
            </div>
          </div>
        </OpenSettingRow>

        <OpenSettingRow label="文档密码" hint="加密 PDF 才需要填写">
          <PasswordInput
            value={slot.password}
            onChange={(password) => updateSlot({ password })}
            placeholder="未加密留空"
            ariaLabel="文档密码"
          />
        </OpenSettingRow>

        <OpenSettingRow label="输出位置" hint="默认原文件旁" alignTop>
          <OutputDirField
            value={slot.outDirOverride}
            onChange={(outDirOverride) => updateSlot({ outDirOverride })}
            onPickDir={pickOutDir}
            defaultDir={defaultDir}
          />
        </OpenSettingRow>
      </div>

      <div className="flex items-center gap-2.5 pt-2">
        <Button variant="danger-outline" size="lg" onClick={clearSlot}>
          取消
        </Button>
        <Button variant="primary" size="lg" disabled={submitting} onClick={() => void handleRun()}>
          开始压缩 PDF
        </Button>
      </div>
    </PageContainer>
  );
}

/** 4. PDF 加密（`zpack pdf encrypt`，PDF 2.0 AES-256） */
export function PdfEncryptPage() {
  const { launchTask, pushToast } = useApp();
  const { slot, updateSlot, pickPdf, pickOutDir, clearSlot } = usePdfSlot("pdf-encrypt");
  const defaultDir = useAnchorParentDir(slot.pdfPath);
  const [userPwd, setUserPwd] = useState("");
  const [ownerPwd, setOwnerPwd] = useState("");
  const [submitting, setSubmitting] = useState(false);

  const handleRun = async () => {
    if (!slot.pdfPath) return;
    if (!userPwd) {
      pushToast("warning", "请填写打开密码");
      return;
    }
    setSubmitting(true);
    try {
      const outPath = await computeSuffixedOutput(
        slot.pdfPath,
        "-encrypted.pdf",
        slot.outDirOverride,
      );
      if (!outPath) return;
      const folder = await resolveParentDir(outPath);
      const args = ["pdf", "encrypt", slot.pdfPath, "--output", outPath, "--user-password", userPwd];
      if (ownerPwd) args.push("--owner-password", ownerPwd);
      if (slot.password) args.push("--password", slot.password);
      await launchTask({
        title: displayLeafName(slot.pdfPath),
        verb: "PDF 加密",
        summarizeKind: "pdf-tools",
        summaryHint: "PDF 2.0 AES-256",
        args,
        workingDir: folder,
        folder,
        product: outPath,
      });
    } finally {
      setSubmitting(false);
    }
  };

  if (!slot.pdfPath) {
    return (
      <EmptyDropHero
        title="拖入 PDF 设置密码保护"
        description="使用标准 PDF 2.0 AES-256 加密，兼容 Adobe Acrobat、Chrome、Edge 与 macOS 预览"
        fileLabel="选择 PDF…"
        onPickFiles={() => void pickPdf()}
      />
    );
  }

  return (
    <PageContainer size="lg" className="flex flex-col gap-4">
      <div className="flex items-center justify-between gap-2">
        <span className="text-[13px] font-medium text-[var(--foreground)]">待加密 PDF</span>
        <Button variant="outline" size="sm" onClick={() => void pickPdf()}>
          <FolderOpen className="h-3.5 w-3.5" />
          更换 PDF…
        </Button>
      </div>
      <SingleFileCard path={slot.pdfPath} sizeBytes={null} onClear={clearSlot} />

      <div className="space-y-1">
        <OpenSettingRow label="打开密码" hint="必填，查看文档时需输入">
          <PasswordInput
            value={userPwd}
            onChange={setUserPwd}
            placeholder="设置新打开密码"
            ariaLabel="打开密码"
          />
        </OpenSettingRow>
        <OpenSettingRow label="权限密码" hint="可选，留空同打开密码">
          <PasswordInput
            value={ownerPwd}
            onChange={setOwnerPwd}
            placeholder="所有者密码（可选）"
            ariaLabel="权限密码"
          />
        </OpenSettingRow>
        <OpenSettingRow label="原文档密码" hint="源文件本身已加密时才填">
          <PasswordInput
            value={slot.password}
            onChange={(password) => updateSlot({ password })}
            placeholder="未加密留空"
            ariaLabel="原文档密码"
          />
        </OpenSettingRow>
        <OpenSettingRow label="输出位置" hint="默认原文件旁" alignTop>
          <OutputDirField
            value={slot.outDirOverride}
            onChange={(outDirOverride) => updateSlot({ outDirOverride })}
            onPickDir={pickOutDir}
            defaultDir={defaultDir}
          />
        </OpenSettingRow>
      </div>

      <div className="flex items-center gap-2.5 pt-2">
        <Button variant="danger-outline" size="lg" onClick={clearSlot}>
          取消
        </Button>
        <Button
          variant="primary"
          size="lg"
          disabled={submitting || !userPwd}
          onClick={() => void handleRun()}
        >
          AES-256 加密保存
        </Button>
      </div>
    </PageContainer>
  );
}

/** 5. PDF 解密（`zpack pdf decrypt`） */
export function PdfDecryptPage() {
  const { launchTask } = useApp();
  const { slot, updateSlot, pickPdf, pickOutDir, clearSlot } = usePdfSlot("pdf-decrypt");
  const defaultDir = useAnchorParentDir(slot.pdfPath);
  const [submitting, setSubmitting] = useState(false);

  const handleRun = async () => {
    if (!slot.pdfPath) return;
    setSubmitting(true);
    try {
      const outPath = await computeSuffixedOutput(
        slot.pdfPath,
        "-decrypted.pdf",
        slot.outDirOverride,
      );
      if (!outPath) return;
      const folder = await resolveParentDir(outPath);
      const args = ["pdf", "decrypt", slot.pdfPath, "--output", outPath];
      if (slot.password) {
        args.push("--password", slot.password);
      }
      await launchTask({
        title: displayLeafName(slot.pdfPath),
        verb: "PDF 解密",
        summarizeKind: "pdf-tools",
        args,
        workingDir: folder,
        folder,
        product: outPath,
      });
    } finally {
      setSubmitting(false);
    }
  };

  if (!slot.pdfPath) {
    return (
      <EmptyDropHero
        title="拖入加密 PDF 解除密码"
        description="输入已知密码后另存为无密码副本，不修改原文件"
        fileLabel="选择 PDF…"
        onPickFiles={() => void pickPdf()}
      />
    );
  }

  return (
    <PageContainer size="lg" className="flex flex-col gap-4">
      <div className="flex items-center justify-between gap-2">
        <span className="text-[13px] font-medium text-[var(--foreground)]">待解密 PDF</span>
        <Button variant="outline" size="sm" onClick={() => void pickPdf()}>
          <FolderOpen className="h-3.5 w-3.5" />
          更换 PDF…
        </Button>
      </div>
      <SingleFileCard path={slot.pdfPath} sizeBytes={null} onClear={clearSlot} />

      <div className="space-y-1">
        <OpenSettingRow label="当前密码" hint="移除权限限制时若无打开密码可留空">
          <PasswordInput
            value={slot.password}
            onChange={(password) => updateSlot({ password })}
            placeholder="输入文档密码"
            ariaLabel="文档密码"
          />
        </OpenSettingRow>
        <OpenSettingRow label="输出位置" hint="默认原文件旁" alignTop>
          <OutputDirField
            value={slot.outDirOverride}
            onChange={(outDirOverride) => updateSlot({ outDirOverride })}
            onPickDir={pickOutDir}
            defaultDir={defaultDir}
          />
        </OpenSettingRow>
      </div>

      <div className="flex items-center gap-2.5 pt-2">
        <Button variant="danger-outline" size="lg" onClick={clearSlot}>
          取消
        </Button>
        <Button variant="primary" size="lg" disabled={submitting} onClick={() => void handleRun()}>
          解除密码保存
        </Button>
      </div>
    </PageContainer>
  );
}

function formatPdfOcrSystemName(engine: string, os?: string): string {
  switch (engine) {
    case "windows-winrt":
      return "Windows WinRT";
    case "macos-vision":
      return "Apple Vision";
    case "tesseract":
      return "Tesseract";
    default:
      if (os === "macos") return "Apple Vision";
      if (os === "linux") return "Tesseract";
      return "Windows WinRT";
  }
}

function formatPdfOcrUsedEngine(engine: string | undefined): string {
  switch (engine) {
    case "builtin-ppocrv5":
      return "内置 PaddleOCR v5";
    case "windows-winrt":
      return "Windows WinRT";
    case "macos-vision":
      return "Apple Vision";
    case "tesseract":
      return "Tesseract";
    default:
      return "离线 OCR";
  }
}

/** 6. PDF 提取文字（`zpack pdf to-text`） */
export function PdfToTextPage() {
  const { engineInfo, launchTask, pushToast } = useApp();
  const { slot, updateSlot, pickPdf, pickOutDir, clearSlot } = usePdfSlot("pdf-to-text");
  const defaultDir = useAnchorParentDir(slot.pdfPath);
  const [pagesSpec, setPagesSpec] = useState("");
  const [ocrEnabled, setOcrEnabled] = useState(false);
  const [ocrEngine, setOcrEngine] = useState<OcrEngineChoice>("builtin");
  const [ocrDetect, setOcrDetect] = useState<{
    loaded: boolean;
    builtinAvailable: boolean;
    systemAvailable: boolean;
    systemEngine: string;
  }>({
    loaded: false,
    builtinAvailable: true,
    systemAvailable: true,
    systemEngine: "",
  });
  const [extractedText, setExtractedText] = useState("");
  const [extracting, setExtracting] = useState(false);
  const [submitting, setSubmitting] = useState(false);

  // 开启扫描件 OCR 时探测内置 PP-OCRv5 与系统原生引擎可用性
  useEffect(() => {
    if (!ocrEnabled || ocrDetect.loaded) return;
    let cancelled = false;
    void runBriefCommand(["image", "ocr-detect"]).then((reply) => {
      if (cancelled || reply.exit_code !== 0 || !reply.data) return;
      try {
        const parsed = JSON.parse(reply.data) as {
          builtin_available?: boolean;
          system_available?: boolean;
          system_engine?: string;
        };
        const builtinAvailable = Boolean(parsed.builtin_available);
        const systemAvailable = Boolean(parsed.system_available);
        setOcrDetect({
          loaded: true,
          builtinAvailable,
          systemAvailable,
          systemEngine: defaultTo(parsed.system_engine, ""),
        });
        if (!builtinAvailable && systemAvailable) {
          setOcrEngine("system");
        }
      } catch {
        // 探测 JSON 解析异常时保持默认内置选择
      }
    });
    return () => {
      cancelled = true;
    };
  }, [ocrEnabled, ocrDetect.loaded]);

  const systemEngineName = formatPdfOcrSystemName(ocrDetect.systemEngine, engineInfo?.os);
  const ocrEngineOptions = [
    {
      value: "builtin" as const,
      label: "内置 PaddleOCR v5（离线，支持简繁中英日）",
      hint: ocrDetect.loaded && !ocrDetect.builtinAvailable ? "未内嵌" : undefined,
      disabled: ocrDetect.loaded && !ocrDetect.builtinAvailable,
    },
    {
      value: "system" as const,
      label: `${systemEngineName}（系统原生）`,
      hint: ocrDetect.loaded && !ocrDetect.systemAvailable ? "不可用" : undefined,
      disabled: ocrDetect.loaded && !ocrDetect.systemAvailable,
    },
  ];

  const handlePreview = async () => {
    if (!slot.pdfPath) return;
    setExtracting(true);
    try {
      const args = ["pdf", "to-text", slot.pdfPath, "--preview"];
      if (pagesSpec.trim()) args.push("--pages", pagesSpec.trim());
      if (slot.password) args.push("--password", slot.password);
      if (ocrEnabled) {
        args.push("--ocr", "--ocr-engine", ocrEngine);
      }
      const reply = await runBriefCommand(args);
      if (reply.exit_code !== 0 || !reply.data) {
        pushToast("error", reply.error_info || "提取 PDF 文字失败");
        return;
      }
      const parsed = JSON.parse(reply.data) as {
        text?: string;
        page_count?: number;
        ocr_pages?: number;
        ocr_engine?: string;
      };
      setExtractedText(defaultTo(parsed.text, ""));
      const ocrNote =
        isNumber(parsed.ocr_pages) && parsed.ocr_pages > 0
          ? `（含 ${parsed.ocr_pages} 页 ${formatPdfOcrUsedEngine(parsed.ocr_engine)}）`
          : "";
      pushToast("success", `已提取 ${defaultTo(parsed.page_count, 0)} 页文本${ocrNote}`);
    } catch (error) {
      pushToast("error", String(error));
    } finally {
      setExtracting(false);
    }
  };

  const handleExportTxt = async () => {
    if (!slot.pdfPath) return;
    setSubmitting(true);
    try {
      const outPath = await computeSuffixedOutput(slot.pdfPath, ".txt", slot.outDirOverride);
      if (!outPath) return;
      const folder = await resolveParentDir(outPath);
      const args = ["pdf", "to-text", slot.pdfPath, "--output", outPath];
      if (pagesSpec.trim()) args.push("--pages", pagesSpec.trim());
      if (slot.password) args.push("--password", slot.password);
      if (ocrEnabled) {
        args.push("--ocr", "--ocr-engine", ocrEngine);
      }
      await launchTask({
        title: displayLeafName(slot.pdfPath),
        verb: ocrEnabled
          ? ocrEngine === "builtin"
            ? "提取文字 (PP-OCRv5)"
            : "提取文字 (系统 OCR)"
          : "提取文字",
        summarizeKind: "pdf-tools",
        args,
        workingDir: folder,
        folder,
        product: outPath,
      });
    } finally {
      setSubmitting(false);
    }
  };

  if (!slot.pdfPath) {
    return (
      <EmptyDropHero
        title="拖入 PDF 提取纯文本"
        description="按页提取文字内容，扫描图片页支持内置 PaddleOCR v5 离线识字，可在线预览复制或导出 TXT"
        fileLabel="选择 PDF…"
        onPickFiles={() => void pickPdf(() => setExtractedText(""))}
      />
    );
  }

  return (
    <PageContainer size="lg" className="flex flex-col gap-4">
      <div className="flex items-center justify-between gap-2">
        <span className="text-[13px] font-medium text-[var(--foreground)]">当前 PDF 文档</span>
        <Button variant="outline" size="sm" onClick={() => void pickPdf(() => setExtractedText(""))}>
          <FolderOpen className="h-3.5 w-3.5" />
          更换 PDF…
        </Button>
      </div>
      <SingleFileCard
        path={slot.pdfPath}
        sizeBytes={null}
        onClear={() => {
          setExtractedText("");
          clearSlot();
        }}
      />

      <div className="space-y-1">
        <OpenSettingRow label="页码范围" hint="留空提取全部页，如 1-5">
          <input
            type="text"
            value={pagesSpec}
            onChange={(e) => setPagesSpec(e.target.value)}
            placeholder="全部页"
            className={`${INPUT_CLASS} w-[180px] font-mono`}
          />
        </OpenSettingRow>
        <OpenSettingRow label="扫描件识字" hint="默认调用内置 PP-OCRv5 离线识别">
          <Switch
            checked={ocrEnabled}
            onCheckedChange={setOcrEnabled}
            label="对纯图片扫描页启用离线 OCR"
          />
        </OpenSettingRow>
        {ocrEnabled && (
          <SurfaceCard className="my-2 py-2.5 pl-4 pr-2.5">
            <div className="flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between sm:gap-3">
              <div className="shrink-0 text-[13px] font-medium text-[var(--foreground)]">
                识字引擎
              </div>
              <div className="flex min-w-0 items-center justify-end">
                <Select<OcrEngineChoice>
                  ariaLabel="切换 PDF 离线 OCR 引擎"
                  value={ocrEngine}
                  options={ocrEngineOptions}
                  onChange={setOcrEngine}
                  align="end"
                  minMenuWidth={320}
                  className="w-full sm:w-[320px]"
                />
              </div>
            </div>
          </SurfaceCard>
        )}
        <OpenSettingRow label="文档密码" hint="加密 PDF 才需要填写">
          <PasswordInput
            value={slot.password}
            onChange={(password) => updateSlot({ password })}
            placeholder="未加密留空"
            ariaLabel="文档密码"
          />
        </OpenSettingRow>
        <OpenSettingRow label="输出位置" hint="默认同目录" alignTop>
          <OutputDirField
            value={slot.outDirOverride}
            onChange={(outDirOverride) => updateSlot({ outDirOverride })}
            onPickDir={pickOutDir}
            defaultDir={defaultDir}
          />
        </OpenSettingRow>
      </div>

      {extractedText && (
        <SurfaceCard className="p-3.5">
          <div className="mb-2 flex items-center justify-between">
            <span className="flex items-center gap-1.5 text-[12.5px] font-medium text-[var(--foreground)]">
              <FileText className="h-3.5 w-3.5 text-[var(--primary)]" />
              提取结果（{extractedText.length} 字符）
            </span>
            <Button
              variant="outline"
              size="sm"
              onClick={async () => {
                await navigator.clipboard.writeText(extractedText);
                pushToast("success", "已复制提取文本到剪贴板");
              }}
            >
              <Copy className="h-3.5 w-3.5" />
              复制全部
            </Button>
          </div>
          <pre className="max-h-[280px] select-text overflow-y-auto whitespace-pre-wrap rounded-lg border border-[var(--border)] bg-[var(--bg)] p-3 font-mono text-[12px] leading-relaxed text-[var(--foreground)]">
            {extractedText}
          </pre>
        </SurfaceCard>
      )}

      <div className="flex flex-wrap items-center gap-2.5 pt-2">
        <Button variant="danger-outline" size="lg" onClick={clearSlot}>
          取消
        </Button>
        <Button variant="primary" size="lg" disabled={extracting} onClick={() => void handlePreview()}>
          {extracting ? "提取中…" : "预览提取文字"}
        </Button>
        <Button variant="outline" size="lg" disabled={submitting} onClick={() => void handleExportTxt()}>
          导出为 TXT 文件
        </Button>
      </div>
    </PageContainer>
  );
}

const SPLIT_EVERY_CHIPS: { value: string; label: string }[] = [
  { value: "1", label: "每 1 页（逐页拆出）" },
  { value: "2", label: "每 2 页" },
  { value: "5", label: "每 5 页" },
  { value: "10", label: "每 10 页" },
];

/** 7. PDF 批量拆分（`zpack pdf split`） */
export function PdfSplitPage() {
  const { launchTask, pushToast } = useApp();
  const { slot, updateSlot, pickPdf, pickOutDir, clearSlot } = usePdfSlot("pdf-split");
  const defaultDir = useAnchorParentDir(slot.pdfPath);
  const [everyPages, setEveryPages] = useState("1");
  const [submitting, setSubmitting] = useState(false);

  const parsedEvery = Number.parseInt(everyPages.trim(), 10);
  const everyValid = Number.isInteger(parsedEvery) && parsedEvery >= 1;

  const handleRun = async () => {
    if (!slot.pdfPath) return;
    if (!everyValid) {
      pushToast("warning", "每份页数须为 ≥ 1 的整数");
      return;
    }
    setSubmitting(true);
    try {
      const outDir = await computeDirOutput(slot.pdfPath, "-split", slot.outDirOverride);
      if (!outDir) {
        pushToast("error", "无法推导拆分输出目录");
        return;
      }
      const args = [
        "pdf",
        "split",
        slot.pdfPath,
        "--every",
        String(parsedEvery),
        "--output-dir",
        outDir,
      ];
      if (slot.password) {
        args.push("--password", slot.password);
      }
      const parentDir = await resolveParentDir(outDir);
      await launchTask({
        title: displayLeafName(slot.pdfPath),
        verb: "PDF 拆分",
        summarizeKind: "pdf-tools",
        summaryHint: parsedEvery === 1 ? "逐页拆分" : `每 ${parsedEvery} 页一份`,
        args,
        workingDir: parentDir,
        folder: outDir,
        product: outDir,
      });
    } finally {
      setSubmitting(false);
    }
  };

  if (!slot.pdfPath) {
    return (
      <EmptyDropHero
        title="拖入 PDF 按页数批量拆分"
        description="支持按每 1 页（逐页拆出）或每 N 页自动拆分为多个独立 PDF 文件，自动整理到输出子目录"
        fileLabel="选择 PDF…"
        onPickFiles={() => void pickPdf()}
      />
    );
  }

  return (
    <PageContainer size="lg" className="flex flex-col gap-4">
      <div className="flex items-center justify-between gap-2">
        <span className="text-[13px] font-medium text-[var(--foreground)]">待拆分 PDF</span>
        <Button variant="outline" size="sm" onClick={() => void pickPdf()}>
          <FolderOpen className="h-3.5 w-3.5" />
          更换 PDF…
        </Button>
      </div>
      <SingleFileCard path={slot.pdfPath} sizeBytes={null} onClear={clearSlot} />

      <div className="space-y-1">
        <OpenSettingRow label="每份页数" hint="1 = 每页单独存为一个 PDF" alignTop>
          <div className="space-y-2">
            <div className="flex items-center gap-2">
              <input
                type="number"
                min={1}
                value={everyPages}
                onChange={(event) => setEveryPages(event.target.value)}
                aria-label="每份页数"
                className={`${INPUT_CLASS} w-[104px] font-mono`}
              />
              <span className="text-[12px] text-[var(--muted-foreground)]">页 / 份</span>
            </div>
            <div className="flex flex-wrap gap-1.5">
              {SPLIT_EVERY_CHIPS.map((chip) => (
                <button
                  key={chip.value}
                  type="button"
                  onClick={() => setEveryPages(chip.value)}
                  className={cn(
                    "h-6 cursor-pointer rounded-md border px-2 text-[11.5px] transition-colors",
                    everyPages.trim() === chip.value
                      ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_11%,var(--surface))] font-medium text-[var(--primary)]"
                      : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:text-[var(--foreground)]",
                  )}
                >
                  {chip.label}
                </button>
              ))}
            </div>
          </div>
        </OpenSettingRow>

        <OpenSettingRow label="文档密码" hint="加密 PDF 才需要填写">
          <PasswordInput
            value={slot.password}
            onChange={(password) => updateSlot({ password })}
            placeholder="未加密留空"
            ariaLabel="文档密码"
          />
        </OpenSettingRow>

        <OpenSettingRow label="输出位置" hint="默认同目录" alignTop>
          <OutputDirField
            value={slot.outDirOverride}
            onChange={(outDirOverride) => updateSlot({ outDirOverride })}
            onPickDir={pickOutDir}
            defaultDir={defaultDir}
          />
        </OpenSettingRow>
      </div>

      <div className="flex items-center gap-2.5 pt-2">
        <Button variant="danger-outline" size="lg" onClick={clearSlot}>
          取消
        </Button>
        <Button
          variant="primary"
          size="lg"
          disabled={submitting || !everyValid}
          onClick={() => void handleRun()}
        >
          开始批量拆分
        </Button>
      </div>
    </PageContainer>
  );
}
