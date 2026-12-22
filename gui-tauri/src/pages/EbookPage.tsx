import { BookOpen, CheckCircle2, FolderOpen, RefreshCw } from "lucide-react";
import { useEffect, useState } from "react";
import { Button } from "@/components/ui/Button";
import { SurfaceCard } from "@/components/ui/Card";
import { PageContainer } from "@/components/ui/PageContainer";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { EmptyDropHero, OpenSettingRow, OutputDirField, SingleFileCard } from "@/components/ui/SettingRow";
import { useApp } from "@/context/AppContext";
import {
  computeSuffixedOutput,
  pickFiles,
  resolveParentDir,
  runBriefCommand,
} from "@/lib/bridge";
import { displayLeafName } from "@/lib/format";
import { EBOOK_DIALOG_FILTERS } from "@/lib/pdfSpec";

interface EbookDetectInfo {
  calibreAvailable: boolean;
  calibrePath: string;
}

const INPUT_CLASS =
  "h-8.5 w-full max-w-[280px] rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 text-[13px] text-[var(--foreground)] placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none";

/**
 * 电子书格式转换：
 * - 零依赖内置纯 Rust 引擎：`TXT / Markdown / HTML ↔ EPUB 3`（自动识别章节标题生成目录）；
 * - 探测到本机 Calibre (`ebook-convert`) 时自动解锁 `MOBI / AZW3 / FB2 / RTF` 双向互转。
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
          calibrePath: parsed.calibre_path ?? "",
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
      if (!cancelled) setDefaultDir(dir ?? "");
    });
    return () => {
      cancelled = true;
    };
  }, [ebookState.sourcePath]);

  const handleBrowse = async () => {
    const picked = await pickFiles({
      title: "选择电子书或文本文档",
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
      const outPath = await computeSuffixedOutput(
        ebookState.sourcePath,
        ebookState.targetExt,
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
        title="拖入电子书或文本文档互转"
        description="内置零依赖 TXT / Markdown / HTML ↔ EPUB 3（自动分章与目录），装有本机 Calibre 时自动扩展 MOBI / AZW3 / FB2"
        fileLabel="选择电子书…"
        onPickFiles={handleBrowse}
      />
    );
  }

  return (
    <PageContainer size="lg" className="flex flex-col gap-4">
      <div className="flex items-center justify-between gap-2">
        <span className="text-[13px] font-medium text-[var(--foreground)]">当前电子书</span>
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
        <div className="flex items-center gap-2 text-[var(--foreground)]">
          <BookOpen className="h-4 w-4 text-[var(--primary)]" />
          <span>内置引擎：EPUB 3 ↔ TXT / MD / HTML</span>
          <span className="text-[var(--muted-foreground)]">·</span>
          {detectInfo.calibreAvailable ? (
            <span className="inline-flex items-center gap-1 font-medium text-[var(--success)]">
              <CheckCircle2 className="h-3.5 w-3.5" />
              Calibre 已就绪（支持 MOBI / AZW3）
            </span>
          ) : (
            <span className="text-[var(--muted-foreground)]">未检测到 Calibre（仅内置格式）</span>
          )}
        </div>
        <Button variant="ghost" size="sm" disabled={detecting} onClick={() => void runDetect()}>
          <RefreshCw className={`h-3.5 w-3.5 ${detecting ? "animate-spin" : ""}`} />
          刷新
        </Button>
      </SurfaceCard>

      <div className="space-y-1">
        <OpenSettingRow label="目标格式" hint="MOBI / AZW3 需本机已装 Calibre">
          <SegmentedControl<typeof ebookState.targetExt>
            ariaLabel="电子书目标格式"
            value={ebookState.targetExt}
            options={[
              { value: ".epub", label: "EPUB 3" },
              { value: ".txt", label: "TXT" },
              { value: ".html", label: "HTML" },
              { value: ".mobi", label: "MOBI", disabled: !detectInfo.calibreAvailable },
              { value: ".azw3", label: "AZW3", disabled: !detectInfo.calibreAvailable },
            ]}
            onChange={(targetExt) => setEbookState((prev) => ({ ...prev, targetExt }))}
          />
        </OpenSettingRow>

        {ebookState.targetExt === ".epub" && (
          <>
            <OpenSettingRow label="书名" hint="留空沿用文件名">
              <input
                type="text"
                value={ebookState.title}
                onChange={(e) => setEbookState((prev) => ({ ...prev, title: e.target.value }))}
                placeholder="可选"
                className={INPUT_CLASS}
              />
            </OpenSettingRow>
            <OpenSettingRow label="作者" hint="写入 EPUB 元数据">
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
        <Button variant="primary" size="lg" disabled={submitting} onClick={() => void handleConvert()}>
          转换为 {ebookState.targetExt.slice(1).toUpperCase()}
        </Button>
      </div>
    </PageContainer>
  );
}
