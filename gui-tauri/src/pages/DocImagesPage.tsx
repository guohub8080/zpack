import { Eye, EyeOff } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { Button } from "@/components/ui/Button";
import { FileListCard } from "@/components/ui/FileListCard";
import { FilePickActions } from "@/components/ui/FilePickActions";
import { PageContainer } from "@/components/ui/PageContainer";
import { Select } from "@/components/ui/Select";
import {
  EmptyDropHero,
  OpenSettingRow,
  OutputDirField,
  SingleFileCard,
} from "@/components/ui/SettingRow";
import { Switch } from "@/components/ui/Switch";
import { useApp, type DocImagesMinPreset } from "@/context/AppContext";
import { computeDirOutput, pickFiles, resolveParentDir } from "@/lib/bridge";
import { displayLeafName, humanSize } from "@/lib/format";
import { extractFileExtension } from "@/lib/mediaSpec";
import { DOC_IMAGES_DIALOG_FILTERS } from "@/lib/pdfSpec";
import { isNull } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

const INPUT_CLASS =
  "h-8.5 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 text-[13px] text-[var(--foreground)] placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none";

const MIN_SIZE_OPTIONS: { value: DocImagesMinPreset; label: string }[] = [
  { value: "0", label: "不过滤（提取全部图片）" },
  { value: "5", label: "≥ 5 KB（推荐 · 滤掉小图标）" },
  { value: "10", label: "≥ 10 KB" },
  { value: "50", label: "≥ 50 KB" },
  { value: "100", label: "≥ 100 KB" },
  { value: "custom", label: "自定义体积 (KB)…" },
];

/**
 * 提取文档内嵌原图工作台（`zpack office extract-image` / `zpack pdf extract-image`）：
 * - PDF：原字节直出 JPEG/JP2，合成 SMask 透明通道导出无损 PNG；
 * - OOXML / ODF / OFD：无损直读包内原始媒体图片；
 * - 旧版二进制 Office（.doc/.wps/.xls/.et/.ppt/.dps）：内置纯 Rust 引擎内存直读 BLIP 原图，无需先转新版文件。
 */
export function DocImagesPage() {
  const { docImagesState, setDocImagesState, addDocImagesPaths, launchTask, pushToast } = useApp();
  const [defaultDir, setDefaultDir] = useState("");
  const [showPassword, setShowPassword] = useState(false);
  const [submitting, setSubmitting] = useState(false);

  const firstPath = defaultTo(docImagesState.entries[0]?.path, "");

  useEffect(() => {
    if (!firstPath) {
      setDefaultDir("");
      return;
    }
    let cancelled = false;
    void resolveParentDir(firstPath).then((dir) => {
      if (!cancelled) {
        setDefaultDir(defaultTo(dir, ""));
      }
    });
    return () => {
      cancelled = true;
    };
  }, [firstPath]);

  const handleBrowse = async () => {
    const picked = await pickFiles({
      title: "选择 PDF 或 Office 文档（支持多选）",
      multiple: true,
      directory: false,
      filters: DOC_IMAGES_DIALOG_FILTERS,
    });
    if (picked.length > 0) {
      await addDocImagesPaths(picked);
    }
  };

  const handlePickOutDir = async () => {
    const picked = await pickFiles({ title: "选择输出位置", directory: true });
    if (picked[0]) {
      setDocImagesState((prev) => ({ ...prev, outDirOverride: picked[0] }));
    }
  };

  const handleRemove = (targetPath: string) => {
    setDocImagesState((prev) => ({
      ...prev,
      entries: prev.entries.filter((entry) => entry.path !== targetPath),
    }));
  };

  const handleClear = () => {
    setDocImagesState((prev) => ({ ...prev, entries: [], password: "", outDirOverride: "" }));
  };

  const totalBytes = useMemo(
    () => docImagesState.entries.reduce((sum, item) => sum + (defaultTo(item.size, 0)), 0),
    [docImagesState.entries],
  );

  const hasPdf = useMemo(
    () =>
      docImagesState.entries.some(
        (entry) => extractFileExtension(entry.path).toLowerCase() === ".pdf",
      ),
    [docImagesState.entries],
  );

  const resolvedMinKb = useMemo(() => {
    const raw =
      docImagesState.minPreset === "custom"
        ? docImagesState.customMinKb.trim()
        : docImagesState.minPreset;
    const parsed = Number(raw);
    return Number.isFinite(parsed) && parsed >= 0 ? parsed : null;
  }, [docImagesState.minPreset, docImagesState.customMinKb]);

  const handleStart = async () => {
    if (docImagesState.entries.length === 0) return;
    if (isNull(resolvedMinKb)) {
      pushToast("warning", "最小体积须为 ≥ 0 的数字（单位 KB）");
      return;
    }
    setSubmitting(true);
    try {
      for (const entry of docImagesState.entries) {
        const outDir = await computeDirOutput(
          entry.path,
          "-images",
          docImagesState.outDirOverride,
        );
        if (!outDir) {
          pushToast("error", `无法推导输出目录：${displayLeafName(entry.path)}`);
          continue;
        }
        const parentDir = await resolveParentDir(outDir);
        const isPdf = extractFileExtension(entry.path).toLowerCase() === ".pdf";
        const args = [isPdf ? "pdf" : "office", "extract-image", entry.path, "--output-dir", outDir];
        if (resolvedMinKb > 0) {
          args.push("--min-kb", String(resolvedMinKb));
        }
        if (docImagesState.keepDuplicates) {
          args.push("--keep-duplicates");
        }
        if (isPdf && docImagesState.password) {
          args.push("--password", docImagesState.password);
        }
        await launchTask({
          title: displayLeafName(entry.path),
          verb: "提取文档原图",
          summarizeKind: "generic",
          summaryHint: resolvedMinKb > 0 ? `≥ ${resolvedMinKb} KB` : "全部图片",
          args,
          workingDir: parentDir,
          folder: outDir,
          product: outDir,
        });
      }
    } finally {
      setSubmitting(false);
    }
  };

  if (docImagesState.entries.length === 0) {
    return (
      <EmptyDropHero
        title="拖入 PDF 或 Office 提取全部原图"
        description="支持 PDF、Word、PPT、Excel、WPS、ODF、OFD（含旧版 .doc/.xls/.ppt 免转换直提），可按最小体积过滤装饰小图"
        fileLabel="选择文档…"
        onPickFiles={handleBrowse}
      />
    );
  }

  const singleEntry = docImagesState.entries.length === 1 ? docImagesState.entries[0] : null;

  return (
    <PageContainer size="lg" className="flex flex-col gap-4 pb-10">
      <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
        <span className="text-[13px] text-[var(--muted-foreground)]">
          已选{" "}
          <span className="font-medium text-[var(--foreground)] tabular-nums">
            {docImagesState.entries.length}
          </span>{" "}
          份文档 ·{" "}
          <span className="font-mono text-[var(--foreground)] tabular-nums">
            {humanSize(totalBytes)}
          </span>
        </span>
        <FilePickActions size="sm" fileLabel="添加文档…" onPickFiles={handleBrowse} />
      </div>

      {singleEntry ? (
        <SingleFileCard
          path={singleEntry.path}
          sizeBytes={singleEntry.size}
          onClear={handleClear}
        />
      ) : (
        <FileListCard entries={docImagesState.entries} onRemove={handleRemove} />
      )}

      <div className="space-y-1">
        <OpenSettingRow label="最小体积" hint="跳过小于阈值的图标">
          <div className="flex flex-wrap items-center gap-2">
            <Select<DocImagesMinPreset>
              ariaLabel="选择最小提取体积"
              value={docImagesState.minPreset}
              options={MIN_SIZE_OPTIONS}
              onChange={(minPreset) =>
                setDocImagesState((prev) => ({ ...prev, minPreset }))
              }
              align="end"
              minMenuWidth={260}
              className="w-[260px]"
            />
            {docImagesState.minPreset === "custom" && (
              <div className="flex items-center gap-1.5">
                <input
                  type="number"
                  min={0}
                  step={1}
                  value={docImagesState.customMinKb}
                  onChange={(event) =>
                    setDocImagesState((prev) => ({
                      ...prev,
                      customMinKb: event.target.value,
                    }))
                  }
                  aria-label="自定义最小体积 KB"
                  className={`${INPUT_CLASS} w-[96px] font-mono`}
                />
                <span className="text-[12px] text-[var(--muted-foreground)]">KB</span>
              </div>
            )}
          </div>
        </OpenSettingRow>

        <OpenSettingRow label="重复图片">
          <Switch
            checked={!docImagesState.keepDuplicates}
            onCheckedChange={(dedup) =>
              setDocImagesState((prev) => ({ ...prev, keepDuplicates: !dedup }))
            }
            label="自动跳过完全相同的重复原图"
          />
        </OpenSettingRow>

        {hasPdf && (
          <OpenSettingRow label="PDF 密码" hint="加密文档才需填写">
            <div className="relative flex w-full max-w-[260px] items-center">
              <input
                type={showPassword ? "text" : "password"}
                value={docImagesState.password}
                onChange={(event) =>
                  setDocImagesState((prev) => ({ ...prev, password: event.target.value }))
                }
                placeholder="未加密留空"
                aria-label="PDF 密码"
                className={`${INPUT_CLASS} w-full pr-9`}
              />
              <button
                type="button"
                onClick={() => setShowPassword((prev) => !prev)}
                aria-label={showPassword ? "隐藏密码" : "显示密码"}
                className="absolute right-2 rounded-md p-1 text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]"
              >
                {showPassword ? <EyeOff className="h-3.5 w-3.5" /> : <Eye className="h-3.5 w-3.5" />}
              </button>
            </div>
          </OpenSettingRow>
        )}

        <OpenSettingRow label="输出位置" hint="默认同目录" alignTop>
          <OutputDirField
            value={docImagesState.outDirOverride}
            onChange={(outDirOverride) =>
              setDocImagesState((prev) => ({ ...prev, outDirOverride }))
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
        <Button
          variant="primary"
          size="lg"
          disabled={submitting || isNull(resolvedMinKb)}
          onClick={() => void handleStart()}
        >
          {docImagesState.entries.length > 1
            ? `提取 ${docImagesState.entries.length} 份文档原图`
            : "开始提取原图"}
        </Button>
      </div>
    </PageContainer>
  );
}
