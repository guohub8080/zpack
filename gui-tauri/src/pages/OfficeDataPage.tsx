import { FileSpreadsheet, FolderOpen, ShieldCheck } from "lucide-react";
import { useEffect, useState } from "react";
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
import { Switch } from "@/components/ui/Switch";
import {
  useApp,
  type OfficeDataSubMode,
  type OfficeExtractTargetExt,
  type OfficeSheetTargetExt,
} from "@/context/AppContext";
import { computeSuffixedOutput, pickFiles, resolveParentDir } from "@/lib/bridge";
import { displayLeafName } from "@/lib/format";
import { extractFileExtension } from "@/lib/mediaSpec";
import {
  OFFICE_CLEAN_DIALOG_FILTERS,
  OFFICE_EXTRACT_DIALOG_FILTERS,
  OFFICE_SHEET_DIALOG_FILTERS,
} from "@/lib/pdfSpec";
import { isNull } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

const INPUT_CLASS =
  "h-8.5 w-full max-w-[280px] rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 text-[13px] text-[var(--foreground)] placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none";

const SHEET_TARGET_OPTIONS: { value: OfficeSheetTargetExt; label: string }[] = [
  { value: ".xlsx", label: "Excel 工作簿 (.xlsx)" },
  { value: ".ods", label: "OpenDocument 表格 (.ods)" },
  { value: ".csv", label: "CSV 逗号分隔表格 (.csv)" },
  { value: ".tsv", label: "TSV 制表符分隔表格 (.tsv)" },
  { value: ".json", label: "JSON 结构化数据 (.json)" },
  { value: ".md", label: "Markdown 表格 (.md)" },
  { value: ".html", label: "HTML 网页表格 (.html)" },
];

function resolveCleanedOoxmlSuffix(sourcePath: string): string | null {
  const ext = extractFileExtension(sourcePath).toLowerCase();
  if ([".docx", ".docm", ".dotx", ".dotm"].includes(ext)) {
    return "-clean.docx";
  }
  if ([".xlsx", ".xlsm", ".xltx", ".xltm"].includes(ext)) {
    return "-clean.xlsx";
  }
  if ([".pptx", ".pptm", ".ppsx", ".ppsm", ".potx", ".potm"].includes(ext)) {
    return "-clean.pptx";
  }
  return null;
}

/**
 * 轻量免套件办公数据与文档提取工作台：
 * 1. `sheet`：纯 Rust 表格互转（XLSX/XLS/ET/ODS/CSV/TSV/JSON/MD）与 Word/HTML 表格抽取；
 * 2. `extract`：纯 Rust 提取文档/演示稿/工作表/OFD 发票的结构化 Markdown / TXT / HTML；
 * 3. `clean`：纯 Rust 剥离 OOXML VBA 宏脚本与外部关系，另存为干净标准文档。
 */
export function OfficeDataPage() {
  const {
    officeDataState,
    setOfficeDataState,
    selectOfficeDataFile,
    launchTask,
    pushToast,
  } = useApp();
  const [defaultDir, setDefaultDir] = useState("");
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!officeDataState.sourcePath) {
      setDefaultDir("");
      return;
    }
    let cancelled = false;
    void resolveParentDir(officeDataState.sourcePath).then((dir) => {
      if (!cancelled) {
        setDefaultDir(defaultTo(dir, ""));
      }
    });
    return () => {
      cancelled = true;
    };
  }, [officeDataState.sourcePath]);

  const activeFilters =
    officeDataState.subMode === "sheet"
      ? OFFICE_SHEET_DIALOG_FILTERS
      : officeDataState.subMode === "extract"
        ? OFFICE_EXTRACT_DIALOG_FILTERS
        : OFFICE_CLEAN_DIALOG_FILTERS;

  const handleBrowse = async () => {
    const picked = await pickFiles({
      title:
        officeDataState.subMode === "sheet"
          ? "选择表格或含表文档"
          : officeDataState.subMode === "extract"
            ? "选择要提取文本的文档"
            : "选择要清理宏脚本的 OOXML 文档",
      multiple: false,
      directory: false,
      filters: activeFilters,
    });
    if (picked.length > 0) {
      await selectOfficeDataFile(picked);
    }
  };

  const handlePickOutDir = async () => {
    const picked = await pickFiles({ title: "选择输出目录", directory: true });
    if (picked[0]) {
      setOfficeDataState((prev) => ({ ...prev, outDirOverride: picked[0] }));
    }
  };

  const handleClear = () => {
    setOfficeDataState((prev) => ({
      ...prev,
      sourcePath: "",
      sourceSize: null,
      previewText: "",
    }));
  };

  const sourceExtLower = officeDataState.sourcePath
    ? extractFileExtension(officeDataState.sourcePath).toLowerCase()
    : "";
  const isOfdSource = sourceExtLower === ".ofd";
  const cleanSuffix = officeDataState.sourcePath
    ? resolveCleanedOoxmlSuffix(officeDataState.sourcePath)
    : null;

  const handleRun = async () => {
    if (!officeDataState.sourcePath) return;
    setSubmitting(true);
    try {
      if (officeDataState.subMode === "sheet") {
        const suffix =
          sourceExtLower === officeDataState.sheetTargetExt
            ? `-converted${officeDataState.sheetTargetExt}`
            : officeDataState.sheetTargetExt;
        const outPath = await computeSuffixedOutput(
          officeDataState.sourcePath,
          suffix,
          officeDataState.outDirOverride,
        );
        if (!outPath) {
          pushToast("error", "无法推导输出路径");
          return;
        }
        const args = ["office", "sheet", officeDataState.sourcePath, outPath];
        if (officeDataState.sheetSelector.trim()) {
          args.push("--sheet", officeDataState.sheetSelector.trim());
        }
        if (officeDataState.sheetTargetExt === ".csv" && !officeDataState.csvBom) {
          args.push("--no-bom");
        }
        if (officeDataState.sheetTargetExt === ".json" && officeDataState.jsonArrayMode) {
          args.push("--array");
        }
        const folder = await resolveParentDir(outPath);
        await launchTask({
          title: displayLeafName(outPath),
          verb: "表格转换",
          summarizeKind: "office",
          args,
          workingDir: folder,
          folder,
          product: outPath,
        });
      } else if (officeDataState.subMode === "extract") {
        const effectiveExt: OfficeExtractTargetExt = isOfdSource
          ? ".txt"
          : officeDataState.extractTargetExt;
        const outPath = await computeSuffixedOutput(
          officeDataState.sourcePath,
          effectiveExt,
          officeDataState.outDirOverride,
        );
        if (!outPath) {
          pushToast("error", "无法推导输出路径");
          return;
        }
        const args = isOfdSource
          ? ["office", "ofd", officeDataState.sourcePath, outPath]
          : ["office", "extract", officeDataState.sourcePath, outPath];
        const folder = await resolveParentDir(outPath);
        await launchTask({
          title: displayLeafName(outPath),
          verb: "文档提取",
          summarizeKind: "office",
          args,
          workingDir: folder,
          folder,
          product: outPath,
        });
      } else {
        if (!cleanSuffix) {
          pushToast("warning", "宏脚本清理仅适用于 OOXML 文档（.docx/.docm/.xlsx/.xlsm/.pptx/.pptm 等）");
          return;
        }
        const outPath = await computeSuffixedOutput(
          officeDataState.sourcePath,
          cleanSuffix,
          officeDataState.outDirOverride,
        );
        if (!outPath) {
          pushToast("error", "无法推导输出路径");
          return;
        }
        const folder = await resolveParentDir(outPath);
        await launchTask({
          title: displayLeafName(outPath),
          verb: "清理宏脚本",
          summarizeKind: "office",
          args: ["office", "clean", officeDataState.sourcePath, outPath],
          workingDir: folder,
          folder,
          product: outPath,
        });
      }
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <PageContainer size="lg" className="flex flex-col gap-4 pb-10">
      <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
        <SegmentedControl<OfficeDataSubMode>
          ariaLabel="轻量文档工具模式"
          value={officeDataState.subMode}
          options={[
            { value: "sheet", label: "表格互转与抽取" },
            { value: "extract", label: "文档结构提取" },
            { value: "clean", label: "OOXML 宏清理" },
          ]}
          onChange={(subMode) => setOfficeDataState((prev) => ({ ...prev, subMode }))}
        />
        {officeDataState.sourcePath && (
          <Button variant="outline" size="sm" onClick={() => void handleBrowse()}>
            <FolderOpen className="h-3.5 w-3.5" />
            更换文件…
          </Button>
        )}
      </div>

      {!officeDataState.sourcePath ? (
        <EmptyDropHero
          title={
            officeDataState.subMode === "sheet"
              ? "拖入表格或含表文档进行格式互转"
              : officeDataState.subMode === "extract"
                ? "拖入文档离线提取 Markdown / 纯文本 / HTML"
                : "拖入带宏或模板文档一键剥离宏脚本"
          }
          description={
            officeDataState.subMode === "sheet"
              ? "纯本地内置引擎支持 XLSX / XLS / ET / ODS / CSV / TSV / JSON / Markdown 互转，并支持从 Word / HTML 抽取表格（完整保留前导零编码）"
              : officeDataState.subMode === "extract"
                ? "无需安装任何办公套件，直接提取 Word / PPT / Excel / ODF / OFD 电子发票的结构化内容"
                : "纯本地移除 vbaProject.bin 宏二进制流与外部模板引用，转为安全的标准 .docx / .xlsx / .pptx"
          }
          fileLabel="选择文档…"
          onPickFiles={handleBrowse}
        />
      ) : (
        <>
          <SingleFileCard
            path={officeDataState.sourcePath}
            sizeBytes={officeDataState.sourceSize}
            onClear={handleClear}
          />

          <SurfaceCard className="flex items-center gap-2.5 px-3.5 py-2.5 text-[12px] text-[var(--muted-foreground)]">
            {officeDataState.subMode === "clean" ? (
              <ShieldCheck className="h-4 w-4 shrink-0 text-[var(--primary)]" />
            ) : (
              <FileSpreadsheet className="h-4 w-4 shrink-0 text-[var(--primary)]" />
            )}
            <span>
              {officeDataState.subMode === "sheet"
                ? "内置纯 Rust 表格引擎（零外部办公套件依赖）：自动识别 GBK / UTF-8 编码并保留工号、单号等前导零。"
                : officeDataState.subMode === "extract"
                  ? isOfdSource
                    ? "已识别 OFD 版式文档：内置纯 Rust 引擎直接提取页面文本。"
                    : "内置纯 Rust 提取引擎（零外部办公套件依赖）：按段落、标题与表格还原结构化文本。"
                  : cleanSuffix
                    ? `将剥离 VBA 宏工程与外部模板关系，另存为干净的 ${cleanSuffix.replace("-clean", "").toUpperCase()} 文件。`
                    : "当前文件不是 OOXML 文档（需 .docx/.docm/.xlsx/.xlsm/.pptx/.pptm 等），请切换至前两个标签或更换文件。"}
            </span>
          </SurfaceCard>

          <div className="space-y-1">
            {officeDataState.subMode === "sheet" && (
              <>
                <OpenSettingRow label="导出格式">
                  <Select<OfficeSheetTargetExt>
                    ariaLabel="表格导出格式"
                    value={officeDataState.sheetTargetExt}
                    options={SHEET_TARGET_OPTIONS}
                    minMenuWidth={220}
                    className="w-[220px]"
                    onChange={(sheetTargetExt) =>
                      setOfficeDataState((prev) => ({ ...prev, sheetTargetExt }))
                    }
                  />
                </OpenSettingRow>

                <OpenSettingRow label="指定工作表" hint="留空默认首个工作表">
                  <input
                    type="text"
                    value={officeDataState.sheetSelector}
                    onChange={(event) =>
                      setOfficeDataState((prev) => ({
                        ...prev,
                        sheetSelector: event.target.value,
                      }))
                    }
                    placeholder="工作表名或序号（如 Sheet2 / 1）"
                    className={INPUT_CLASS}
                  />
                </OpenSettingRow>

                {officeDataState.sheetTargetExt === ".csv" && (
                  <OpenSettingRow label="Excel 编码兼容">
                    <Switch
                      checked={officeDataState.csvBom}
                      onCheckedChange={(csvBom) =>
                        setOfficeDataState((prev) => ({ ...prev, csvBom }))
                      }
                      label="写入 UTF-8 BOM（防止 Excel 双击打开中文乱码）"
                    />
                  </OpenSettingRow>
                )}

                {officeDataState.sheetTargetExt === ".json" && (
                  <OpenSettingRow label="JSON 结构">
                    <SegmentedControl<"objects" | "array">
                      ariaLabel="JSON 结构模式"
                      value={officeDataState.jsonArrayMode ? "array" : "objects"}
                      options={[
                        { value: "objects", label: "首行为键名对象数组" },
                        { value: "array", label: "纯二维数组" },
                      ]}
                      onChange={(val) =>
                        setOfficeDataState((prev) => ({
                          ...prev,
                          jsonArrayMode: val === "array",
                        }))
                      }
                    />
                  </OpenSettingRow>
                )}
              </>
            )}

            {officeDataState.subMode === "extract" && (
              <OpenSettingRow
                label="提取格式"
                hint={isOfdSource ? "OFD 文档固定提取为 TXT" : undefined}
              >
                <SegmentedControl<OfficeExtractTargetExt>
                  ariaLabel="提取输出格式"
                  value={isOfdSource ? ".txt" : officeDataState.extractTargetExt}
                  options={[
                    { value: ".md", label: "Markdown (.md)", disabled: isOfdSource },
                    { value: ".txt", label: "纯文本 (.txt)" },
                    { value: ".html", label: "HTML (.html)", disabled: isOfdSource },
                  ]}
                  onChange={(extractTargetExt) =>
                    setOfficeDataState((prev) => ({ ...prev, extractTargetExt }))
                  }
                />
              </OpenSettingRow>
            )}

            <OpenSettingRow label="输出位置" hint="默认同目录" alignTop>
              <OutputDirField
                value={officeDataState.outDirOverride}
                onChange={(outDirOverride) =>
                  setOfficeDataState((prev) => ({ ...prev, outDirOverride }))
                }
                onPickDir={handlePickOutDir}
                defaultDir={defaultDir}
              />
            </OpenSettingRow>
          </div>

          <div className="flex items-center gap-2.5 pt-2">
            <Button variant="danger-outline" size="lg" onClick={handleClear}>
              取消
            </Button>
            <Button
              variant="primary"
              size="lg"
              disabled={
                submitting || (officeDataState.subMode === "clean" && isNull(cleanSuffix))
              }
              onClick={() => void handleRun()}
            >
              {officeDataState.subMode === "sheet"
                ? `转换为 ${officeDataState.sheetTargetExt.slice(1).toUpperCase()}`
                : officeDataState.subMode === "extract"
                  ? `提取为 ${(isOfdSource ? ".txt" : officeDataState.extractTargetExt).slice(1).toUpperCase()}`
                  : "剥离宏并导出安全副本"}
            </Button>
          </div>
        </>
      )}
    </PageContainer>
  );
}
