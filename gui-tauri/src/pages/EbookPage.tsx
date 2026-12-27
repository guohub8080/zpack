import { BookOpen, CheckCircle2, FolderOpen, RefreshCw } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { Button } from "@/components/ui/Button";
import { SurfaceCard } from "@/components/ui/Card";
import { PageContainer } from "@/components/ui/PageContainer";
import { Select, type SelectOption } from "@/components/ui/Select";
import {
  EmptyDropHero,
  OpenSettingRow,
  OutputDirField,
  SingleFileCard,
} from "@/components/ui/SettingRow";
import { useApp, type EbookTargetExt } from "@/context/AppContext";
import {
  computeSuffixedOutput,
  pickFiles,
  resolveParentDir,
  runBriefCommand,
} from "@/lib/bridge";
import { displayLeafName } from "@/lib/format";
import { extractFileExtension } from "@/lib/mediaSpec";
import { EBOOK_DIALOG_FILTERS } from "@/lib/pdfSpec";
import { defaultTo } from "es-toolkit/compat";

interface EbookDetectInfo {
  calibreAvailable: boolean;
  calibrePath: string;
}

const INPUT_CLASS =
  "h-8.5 w-full max-w-[280px] rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 text-[13px] text-[var(--foreground)] placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none";

const COMIC_SOURCE_EXTS = new Set([".cbz", ".cbr", ".cb7", ".cbt"]);

/**
 * 电子书与漫画格式转换（`zpack ebook convert`）：
 * - 零依赖内置纯 Rust 引擎：
 *   - 读：`EPUB / MOBI / AZW / AZW3 (KF8) / FB2 / FBZ / CBZ / CBR / CB7 / CBT / TXT / Markdown / HTML`；
 *   - 写：`EPUB 3 / FB2 / CBZ / PDF（漫画直出）/ TXT / Markdown / HTML`；
 * - 装有本机 Calibre (`ebook-convert`) 时额外解锁导出 `MOBI / AZW3` 及非漫画转 `PDF`。
 */
export function EbookPage() {
  const { ebookState, setEbookState, selectEbookFile, launchTask, pushToast } = useApp();
  const [detectInfo, setDetectInfo] = useState<EbookDetectInfo>({
    calibreAvailable: false,
    calibrePath: "",
  });
  const [detecting, setDetecting] = useState(false);
  const [defaultDir, setDefaultDir] = useState("");
  const [submitting, setSubmitting] = useState(false);

  const runDetect = async () => {
    setDetecting(true);
    try {
      const reply = await runBriefCommand(["ebook", "detect"]);
      if (reply.exit_code === 0 && reply.data) {
        const parsed = JSON.parse(reply.data) as {
          calibre_available?: boolean;
          calibre_path?: string;
        };
        setDetectInfo({
          calibreAvailable: parsed.calibre_available === true,
          calibrePath: defaultTo(parsed.calibre_path, ""),
        });
      }
    } catch {
      // 忽略探测异常
    } finally {
      setDetecting(false);
    }
  };

  useEffect(() => {
    void runDetect();
  }, []);

  useEffect(() => {
    if (!ebookState.sourcePath) {
      setDefaultDir("");
      return;
    }
    let cancelled = false;
    void resolveParentDir(ebookState.sourcePath).then((dir) => {
      if (!cancelled) setDefaultDir(defaultTo(dir, ""));
    });
    return () => {
      cancelled = true;
    };
  }, [ebookState.sourcePath]);

  const sourceExt = useMemo(
    () => (ebookState.sourcePath ? extractFileExtension(ebookState.sourcePath).toLowerCase() : ""),
    [ebookState.sourcePath],
  );
  const isComicSource = COMIC_SOURCE_EXTS.has(sourceExt);
  const canExportPdf = isComicSource || detectInfo.calibreAvailable;
  const canExportCbz = isComicSource || sourceExt === ".epub";

  const targetOptions = useMemo<SelectOption<EbookTargetExt>[]>(
    () => [
      { value: ".epub", label: "EPUB 3 电子书 (.epub)" },
      {
        value: ".pdf",
        label: canExportPdf ? "PDF 文档 (.pdf)" : "PDF 文档（非漫画需本机 Calibre）",
        disabled: !canExportPdf,
      },
      { value: ".fb2", label: "FictionBook 2 (.fb2)" },
      {
        value: ".cbz",
        label: canExportCbz ? "CBZ 漫画归档 (.cbz)" : "CBZ 漫画归档（限漫画与插图 EPUB）",
        disabled: !canExportCbz,
      },
      { value: ".txt", label: "纯文本 (.txt)" },
      { value: ".md", label: "Markdown (.md)" },
      { value: ".html", label: "单页网页 (.html)" },
      {
        value: ".mobi",
        label: detectInfo.calibreAvailable
          ? "Kindle MOBI (.mobi)"
          : "Kindle MOBI（导出需本机 Calibre）",
        disabled: !detectInfo.calibreAvailable,
      },
      {
        value: ".azw3",
        label: detectInfo.calibreAvailable
          ? "Kindle AZW3 (.azw3)"
          : "Kindle AZW3（导出需本机 Calibre）",
        disabled: !detectInfo.calibreAvailable,
      },
    ],
    [canExportPdf, canExportCbz, detectInfo.calibreAvailable],
  );

  // 当前所选目标在切换源文件后若不可用，自动回落至可用默认格式
  useEffect(() => {
    const activeOpt = targetOptions.find((opt) => opt.value === ebookState.targetExt);
    if (activeOpt?.disabled) {
      setEbookState((prev) => ({
        ...prev,
        targetExt: isComicSource ? ".pdf" : ".epub",
      }));
    }
  }, [targetOptions, ebookState.targetExt, isComicSource, setEbookState]);

  const handleBrowse = async () => {
    const picked = await pickFiles({
      title: "选择电子书、漫画或文本文档",
      multiple: false,
      directory: false,
      filters: EBOOK_DIALOG_FILTERS,
    });
    if (picked.length > 0) {
      await selectEbookFile(picked);
    }
  };

  const handlePickOutDir = async () => {
    const picked = await pickFiles({ title: "选择输出目录", directory: true });
    if (picked[0]) {
      setEbookState((prev) => ({ ...prev, outDirOverride: picked[0] }));
    }
  };

  const handleConvert = async () => {
    if (!ebookState.sourcePath) return;
    setSubmitting(true);
    try {
      const suffix =
        sourceExt === ebookState.targetExt
          ? `-converted${ebookState.targetExt}`
          : ebookState.targetExt;
      const outPath = await computeSuffixedOutput(
        ebookState.sourcePath,
        suffix,
        ebookState.outDirOverride,
      );
      if (!outPath) {
        pushToast("error", "无法推导输出路径");
        return;
      }
      const args = ["ebook", "convert", ebookState.sourcePath, outPath];
      if (ebookState.title.trim()) {
        args.push("--title", ebookState.title.trim());
      }
      if (ebookState.author.trim()) {
        args.push("--author", ebookState.author.trim());
      }
      const folder = await resolveParentDir(outPath);
      await launchTask({
        title: displayLeafName(outPath),
        verb: "电子书转换",
        summarizeKind: "ebook",
        args,
        workingDir: folder,
        folder,
        product: outPath,
      });
    } finally {
      setSubmitting(false);
    }
  };

  if (!ebookState.sourcePath) {
    return (
      <EmptyDropHero
        title="拖入电子书、漫画或文本文档互转"
        description="内置零依赖支持 EPUB 3 / MOBI / AZW3 / FB2 / CBZ / CBR / TXT / Markdown / HTML（漫画可直接合成为 PDF 或 EPUB 3）"
        fileLabel="选择电子书或漫画…"
        onPickFiles={handleBrowse}
      />
    );
  }

  return (
    <PageContainer size="lg" className="flex flex-col gap-4 pb-10">
      <div className="flex items-center justify-between gap-2">
        <span className="text-[13px] font-medium text-[var(--foreground)]">
          {isComicSource ? "当前漫画归档" : "当前电子书"}
        </span>
        <Button variant="outline" size="sm" onClick={() => void handleBrowse()}>
          <FolderOpen className="h-3.5 w-3.5" />
          更换文件…
        </Button>
      </div>

      <SingleFileCard
        path={ebookState.sourcePath}
        sizeBytes={ebookState.sourceSize}
        onClear={() => setEbookState((prev) => ({ ...prev, sourcePath: "", sourceSize: null }))}
      />

      <SurfaceCard className="flex flex-wrap items-center justify-between gap-2 px-4 py-2.5 text-[12px]">
        <div className="flex flex-wrap items-center gap-2 text-[var(--foreground)]">
          <BookOpen className="h-4 w-4 shrink-0 text-[var(--primary)]" />
          <span>内置免 Calibre：MOBI / AZW3 / EPUB / FB2 / CBZ / CBR / TXT / MD / HTML</span>
          <span className="text-[var(--muted-foreground)]">·</span>
          {detectInfo.calibreAvailable ? (
            <span className="inline-flex items-center gap-1 font-medium text-[var(--success)]">
              <CheckCircle2 className="h-3.5 w-3.5" />
              Calibre 已就绪（可写出 MOBI / AZW3）
            </span>
          ) : (
            <span className="text-[var(--muted-foreground)]">
              未安装 Calibre（内置格式全部可用）
            </span>
          )}
        </div>
        <Button variant="ghost" size="sm" disabled={detecting} onClick={() => void runDetect()}>
          <RefreshCw className={`h-3.5 w-3.5 ${detecting ? "animate-spin" : ""}`} />
          刷新
        </Button>
      </SurfaceCard>

      <div className="space-y-1">
        <OpenSettingRow label="目标格式">
          <Select<EbookTargetExt>
            ariaLabel="电子书目标格式"
            value={ebookState.targetExt}
            options={targetOptions}
            minMenuWidth={248}
            className="w-[248px]"
            onChange={(targetExt) => setEbookState((prev) => ({ ...prev, targetExt }))}
          />
        </OpenSettingRow>

        {(ebookState.targetExt === ".epub" || ebookState.targetExt === ".fb2") && (
          <>
            <OpenSettingRow label="书名" hint="留空沿用原元数据或文件名">
              <input
                type="text"
                value={ebookState.title}
                onChange={(e) => setEbookState((prev) => ({ ...prev, title: e.target.value }))}
                placeholder="可选"
                className={INPUT_CLASS}
              />
            </OpenSettingRow>
            <OpenSettingRow label="作者" hint="写入电子书元数据">
              <input
                type="text"
                value={ebookState.author}
                onChange={(e) => setEbookState((prev) => ({ ...prev, author: e.target.value }))}
                placeholder="可选"
                className={INPUT_CLASS}
              />
            </OpenSettingRow>
          </>
        )}

        <OpenSettingRow label="输出位置" hint="默认源文件旁" alignTop>
          <OutputDirField
            value={ebookState.outDirOverride}
            onChange={(outDirOverride) => setEbookState((prev) => ({ ...prev, outDirOverride }))}
            onPickDir={handlePickOutDir}
            defaultDir={defaultDir}
          />
        </OpenSettingRow>
      </div>

      <div className="flex items-center gap-2.5 pt-2">
        <Button
          variant="danger-outline"
          size="lg"
          onClick={() => setEbookState((prev) => ({ ...prev, sourcePath: "", sourceSize: null }))}
        >
          取消
        </Button>
        <Button
          variant="primary"
          size="lg"
          disabled={submitting}
          onClick={() => void handleConvert()}
        >
          转换为 {ebookState.targetExt.slice(1).toUpperCase()}
        </Button>
      </div>
    </PageContainer>
  );
}
