import {
  AlertCircle,
  ArrowDown,
  ArrowRight,
  ArrowUp,
  Check,
  GripVertical,
  Loader2,
  RefreshCw,
  ShieldCheck,
} from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { Button } from "@/components/ui/Button";
import { SurfaceCard } from "@/components/ui/Card";
import { FilePickActions } from "@/components/ui/FilePickActions";
import { PageContainer } from "@/components/ui/PageContainer";
import {
  EmptyDropHero,
  OpenSettingRow,
  OutputDirField,
  SingleFileCard,
} from "@/components/ui/SettingRow";
import { SortableDragHandle, SortableItem, SortableList } from "@/components/ui/Sortable";
import { useApp, type OfficeWorkMode } from "@/context/AppContext";
import { computeNamedOutput, pickFiles, resolveParentDir } from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { displayLeafName, displayStem } from "@/lib/format";
import { extractFileExtension } from "@/lib/mediaSpec";
import { OFFICE_DIALOG_FILTERS, OFFICE_TO_PDF_DIALOG_FILTERS } from "@/lib/pdfSpec";
import type { OfficeEngine } from "@/types/app";
import { isNull, isUndefined } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

type OfficeFamily = "doc" | "xls" | "ppt" | "ofd";

function resolveOfficeFamily(
  path: string,
  mode: OfficeWorkMode,
): {
  family: OfficeFamily;
  sourceExt: string;
  targetExt: ".docx" | ".xlsx" | ".pptx" | ".pdf";
  builtinDirect: boolean;
} | null {
  const ext = extractFileExtension(path).replace(/^\./, "").toLowerCase();
  if (!ext) {
    return null;
  }
  if (mode === "to-pdf") {
    if (ext === "ofd") {
      return { family: "ofd", sourceExt: "OFD", targetExt: ".pdf", builtinDirect: true };
    }
    if (["doc", "docx", "wps", "rtf", "odt"].includes(ext)) {
      return { family: "doc", sourceExt: ext.toUpperCase(), targetExt: ".pdf", builtinDirect: false };
    }
    if (["xls", "xlsx", "et", "ods"].includes(ext)) {
      return { family: "xls", sourceExt: ext.toUpperCase(), targetExt: ".pdf", builtinDirect: false };
    }
    if (["ppt", "pptx", "dps", "odp"].includes(ext)) {
      return { family: "ppt", sourceExt: ext.toUpperCase(), targetExt: ".pdf", builtinDirect: false };
    }
    return null;
  }
  if (ext === "doc" || ext === "wps") {
    return { family: "doc", sourceExt: ext.toUpperCase(), targetExt: ".docx", builtinDirect: false };
  }
  if (["docm", "dotx", "dotm"].includes(ext)) {
    return { family: "doc", sourceExt: ext.toUpperCase(), targetExt: ".docx", builtinDirect: true };
  }
  if (ext === "xls" || ext === "et") {
    return { family: "xls", sourceExt: ext.toUpperCase(), targetExt: ".xlsx", builtinDirect: false };
  }
  if (["xlsm", "xltx", "xltm"].includes(ext)) {
    return { family: "xls", sourceExt: ext.toUpperCase(), targetExt: ".xlsx", builtinDirect: true };
  }
  if (ext === "ppt" || ext === "dps") {
    return { family: "ppt", sourceExt: ext.toUpperCase(), targetExt: ".pptx", builtinDirect: false };
  }
  if (["pptm", "ppsx", "potx", "potm", "ppsm"].includes(ext)) {
    return { family: "ppt", sourceExt: ext.toUpperCase(), targetExt: ".pptx", builtinDirect: true };
  }
  return null;
}

function engineServesFamily(
  engine: OfficeEngine,
  family: OfficeFamily | null,
  mode: OfficeWorkMode,
): boolean {
  if (family === "ofd") {
    return false;
  }
  if (mode === "to-pdf" && engine.engine === "builtin") {
    return false;
  }
  return engine.installs.some(
    (install) =>
      install.usable && (isNull(install.family) || isNull(family) || install.family === family),
  );
}

function shortenNote(note: string): string {
  return note
    .split("；")
    .map((segment) => segment.split("——")[0].trim())
    .filter(Boolean)
    .join("；");
}

function OfficeToolPage({ mode }: { mode: OfficeWorkMode }) {
  const {
    officeState,
    setOfficeState,
    selectOfficeFile,
    detectOfficeEngines,
    launchTask,
    pushToast,
  } = useApp();
  const slot = officeState.slots[mode];
  const [defaultParentDir, setDefaultParentDir] = useState("");
  const [computedOutput, setComputedOutput] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);

  const updateSlot = (patch: Partial<typeof slot>) => {
    setOfficeState((prev) => ({
      ...prev,
      slots: {
        ...prev.slots,
        [mode]: { ...prev.slots[mode], ...patch },
      },
    }));
  };

  // 首次进页自动探测本机全部转换引擎（builtin / msoffice / wps / libreoffice）
  useEffect(() => {
    if (!officeState.detectedOnce && !officeState.detecting) {
      void detectOfficeEngines();
    }
  }, [officeState.detectedOnce, officeState.detecting, detectOfficeEngines]);

  const formatInfo = useMemo(
    () => (slot.sourcePath ? resolveOfficeFamily(slot.sourcePath, mode) : null),
    [slot.sourcePath, mode],
  );

  // 导出 PDF 不展示仅用于新版格式互转的内置引擎，避免无意义灰显噪点
  const visibleEngines = useMemo(
    () =>
      mode === "to-pdf"
        ? officeState.engines.filter((item) => item.engine !== "builtin")
        : officeState.engines,
    [officeState.engines, mode],
  );

  // 当前文件族下实际生效的已启用引擎（严格按用户排序的 slot.priority）
  const effectivePriority = useMemo(() => {
    const family = defaultTo(formatInfo?.family, null);
    const engineMap = new Map(visibleEngines.map((item) => [item.engine, item]));
    return slot.priority.filter((name) => {
      const found = engineMap.get(name);
      return found ? engineServesFamily(found, family, mode) : false;
    });
  }, [slot.priority, visibleEngines, mode, formatInfo]);

  // 展示顺序：已启用按优先级 #1..#N 排在最前，其次为未勾选但可用的引擎，最后为未安装/不可用
  const orderedEngines = useMemo(() => {
    const family = defaultTo(formatInfo?.family, null);
    const rankMap = new Map(effectivePriority.map((name, idx) => [name, idx]));
    return [...visibleEngines].sort((left, right) => {
      const leftRank = rankMap.get(left.engine);
      const rightRank = rankMap.get(right.engine);
      if (!isUndefined(leftRank) && !isUndefined(rightRank)) {
        return leftRank - rightRank;
      }
      if (!isUndefined(leftRank)) return -1;
      if (!isUndefined(rightRank)) return 1;
      const leftUsable = engineServesFamily(left, family, mode);
      const rightUsable = engineServesFamily(right, family, mode);
      if (leftUsable !== rightUsable) {
        return leftUsable ? -1 : 1;
      }
      return 0;
    });
  }, [visibleEngines, effectivePriority, formatInfo, mode]);

  const targetFileName = useMemo(() => {
    if (!slot.sourcePath || !formatInfo) {
      return "";
    }
    return `${displayStem(slot.sourcePath)}${formatInfo.targetExt}`;
  }, [slot.sourcePath, formatInfo]);

  useEffect(() => {
    if (!slot.sourcePath) {
      setDefaultParentDir("");
      setComputedOutput(null);
      return;
    }
    let cancelled = false;
    void resolveParentDir(slot.sourcePath).then((dir) => {
      if (!cancelled) {
        setDefaultParentDir(defaultTo(dir, ""));
      }
    });
    if (targetFileName) {
      void computeNamedOutput(slot.sourcePath, targetFileName, slot.outDirOverride).then(
        (resolved) => {
          if (!cancelled) {
            setComputedOutput(resolved);
          }
        },
      );
    } else {
      setComputedOutput(null);
    }
    return () => {
      cancelled = true;
    };
  }, [slot.sourcePath, targetFileName, slot.outDirOverride]);

  const handlePickDocument = async () => {
    const picked = await pickFiles({
      title:
        mode === "to-pdf"
          ? "选择要导出 PDF 的 Office / WPS 文档"
          : "选择要转为新版的旧版文档",
      multiple: false,
      directory: false,
      filters: mode === "to-pdf" ? OFFICE_TO_PDF_DIALOG_FILTERS : OFFICE_DIALOG_FILTERS,
    });
    if (picked.length > 0) {
      await selectOfficeFile(mode, picked);
    }
  };

  const handleBrowseOutDir = async () => {
    const picked = await pickFiles({ title: "选择输出位置", multiple: false, directory: true });
    if (picked.length > 0) {
      updateSlot({ outDirOverride: picked[0] });
    }
  };

  const toggleEngine = (engineName: string) => {
    setOfficeState((prev) => {
      const current = prev.slots[mode].priority;
      const exists = current.includes(engineName);
      const nextPriority = exists
        ? current.filter((item) => item !== engineName)
        : [...current, engineName];
      return {
        ...prev,
        slots: {
          ...prev.slots,
          [mode]: {
            ...prev.slots[mode],
            priority: nextPriority,
            priorityInitialized: true,
          },
        },
      };
    });
  };

  const reorderEffectivePriority = (fromIdx: number, toIdx: number) => {
    if (
      fromIdx < 0 ||
      toIdx < 0 ||
      fromIdx >= effectivePriority.length ||
      toIdx >= effectivePriority.length ||
      fromIdx === toIdx
    ) {
      return;
    }
    const reordered = [...effectivePriority];
    const [moved] = reordered.splice(fromIdx, 1);
    reordered.splice(toIdx, 0, moved);
    const reorderedSet = new Set(reordered);

    setOfficeState((prev) => {
      const untouched = prev.slots[mode].priority.filter((name) => !reorderedSet.has(name));
      return {
        ...prev,
        slots: {
          ...prev.slots,
          [mode]: {
            ...prev.slots[mode],
            priority: [...reordered, ...untouched],
            priorityInitialized: true,
          },
        },
      };
    });
  };

  const handleClear = () => {
    updateSlot({ sourcePath: "", sourceSize: null, outDirOverride: "" });
  };

  const isBuiltinDirect = formatInfo?.builtinDirect === true;

  const canConvert =
    Boolean(slot.sourcePath) &&
    !isNull(formatInfo) &&
    (isBuiltinDirect || effectivePriority.length > 0) &&
    !submitting;

  const handleStartConvert = async () => {
    if (!canConvert || !formatInfo) {
      return;
    }
    setSubmitting(true);
    try {
      const outputPath = await computeNamedOutput(
        slot.sourcePath,
        targetFileName,
        slot.outDirOverride,
      );
      if (!outputPath) {
        pushToast("error", "无法推导文档输出路径");
        return;
      }
      const args =
        mode === "to-pdf"
          ? ["office", "to-pdf", slot.sourcePath, outputPath]
          : ["office", "convert", slot.sourcePath, outputPath];
      const onlyBuiltin =
        isBuiltinDirect ||
        (mode === "upgrade" &&
          effectivePriority.length === 1 &&
          effectivePriority[0] === "builtin");
      if (!onlyBuiltin && effectivePriority.length > 0) {
        args.push("--engine-priority", effectivePriority.join(","));
      }
      const folder = await resolveParentDir(outputPath);
      await launchTask({
        title: displayLeafName(outputPath),
        verb: mode === "to-pdf" ? "导出 PDF" : "转为新版",
        summarizeKind: "office",
        args,
        folder,
        product: outputPath,
      });
    } finally {
      setSubmitting(false);
    }
  };

  if (!slot.sourcePath) {
    return (
      <EmptyDropHero
        title={
          mode === "to-pdf"
            ? "拖入 Office / WPS / OFD 文档导出为 PDF"
            : "拖入旧版或带宏/模板文档转为标准新版"
        }
        description={
          mode === "to-pdf"
            ? "内置零套件 OFD 电子发票转矢量 PDF（含印章与可选中文本），并支持 Word / Excel / PPT / ODF 调用本机套件导出 PDF"
            : "DOC/WPS/DOCM/DOTX → DOCX · XLS/ET/XLSM/XLTX → XLSX · PPT/DPS/PPTM/PPSX → PPTX（内置去宏引擎 + 本机套件级联回退）"
        }
        fileLabel="选择文档…"
        onPickFiles={handlePickDocument}
      />
    );
  }

  return (
    <PageContainer size="lg" className="pb-10">
      {/* 顶部文档标题行 */}
      <div className="flex flex-wrap items-center justify-between gap-2 pt-1 pb-1">
        <div className="flex flex-wrap items-center gap-2">
          <span className="text-[13px] font-medium text-[var(--foreground)]">当前文档</span>
          {formatInfo ? (
            <span className="inline-flex items-center gap-1 rounded-full bg-[color-mix(in_srgb,var(--primary)_11%,transparent)] px-2 py-0.5 font-mono text-[11px] font-semibold text-[var(--primary)]">
              {formatInfo.sourceExt}
              <ArrowRight className="h-3 w-3" />
              {formatInfo.targetExt.slice(1).toUpperCase()}
            </span>
          ) : (
            <span className="inline-flex items-center gap-1 rounded-full bg-[var(--danger-hover)] px-2 py-0.5 text-[11px] font-medium text-[var(--danger)]">
              <AlertCircle className="h-3 w-3" />
              {mode === "to-pdf"
                ? "不支持该格式（需 OFD / Office / WPS / ODF 文档）"
                : "不支持该格式（需旧版或带宏/模板 Office 文档）"}
            </span>
          )}
        </div>
        <FilePickActions size="sm" fileLabel="更换文件…" onPickFiles={handlePickDocument} />
      </div>

      {/* 统一单文件信息卡 */}
      <div className="mt-2.5">
        <SingleFileCard
          path={slot.sourcePath}
          sizeBytes={slot.sourceSize}
          metaBadge={
            computedOutput ? `预计产物：${displayLeafName(computedOutput)}` : undefined
          }
          onClear={handleClear}
        />
      </div>

      {/* 转换引擎：OFD 与 OOXML 宏/模板走纯 Rust 内置直通，其余格式支持拖拽排序本机套件优先级 */}
      {isBuiltinDirect ? (
        <SurfaceCard className="mt-5 flex items-start gap-2.5 px-3.5 py-3 text-[12.5px]">
          <ShieldCheck className="mt-0.5 h-4 w-4 shrink-0 text-[var(--primary)]" />
          <div className="space-y-0.5">
            <div className="font-medium text-[var(--foreground)]">
              {formatInfo?.family === "ofd"
                ? "内置 OFD 矢量与印章引擎（零外部套件依赖）"
                : "内置 OOXML 宏剥离与规范化引擎（零外部套件依赖）"}
            </div>
            <div className="text-[11.5px] text-[var(--muted-foreground)]">
              {formatInfo?.family === "ofd"
                ? "纯本地解析 GB/T 33190 页面路径、电子签章与文字层，直接输出可复制中文文本的矢量 PDF。"
                : "纯本地剥离 vbaProject.bin 宏工程并重写标准 Content-Type，无需安装任何办公软件即可秒转。"}
            </div>
          </div>
        </SurfaceCard>
      ) : (
      <section className="mt-5">
        <div className="flex flex-wrap items-center justify-between gap-2 pb-2">
          <div className="flex flex-wrap items-baseline gap-2">
            <span className="text-[13px] font-medium text-[var(--foreground)]">转换引擎</span>
            <span className="text-[11.5px] text-[var(--muted-foreground)]">
              按 #1 → #{Math.max(effectivePriority.length, 1)} 依次尝试，按住拖拽或点箭头调序
            </span>
          </div>
          <button
            type="button"
            disabled={officeState.detecting}
            onClick={() => void detectOfficeEngines()}
            className="inline-flex h-7 cursor-pointer items-center gap-1 rounded-md px-2 text-[12px] text-[var(--muted-foreground)] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)] disabled:opacity-50"
          >
            <RefreshCw
              className={cn("h-3.5 w-3.5", officeState.detecting && "animate-spin")}
            />
            {officeState.detecting ? "检测中…" : "重新检测"}
          </button>
        </div>

        <div className="overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_1px_2px_rgba(15,23,42,0.03)]">
          {officeState.detectError && (
            <div className="flex items-center gap-2 border-b border-[var(--border)]/75 bg-[var(--danger-hover)] px-3.5 py-2 text-[12px] text-[var(--danger)]">
              <AlertCircle className="h-3.5 w-3.5 shrink-0" />
              <span>{officeState.detectError}</span>
            </div>
          )}

          {orderedEngines.length === 0 ? (
            <div className="flex items-center gap-2 px-3.5 py-4 text-[12px] text-[var(--muted-foreground)]">
              <Loader2 className="h-3.5 w-3.5 animate-spin" />
              正在探测本机已安装的办公套件…
            </div>
          ) : (
            <SortableList
              items={effectivePriority}
              disabled={effectivePriority.length <= 1}
              onReorder={reorderEffectivePriority}
              renderOverlay={(activeEngineName) => {
                const engine = visibleEngines.find((item) => item.engine === activeEngineName);
                if (!engine) return null;
                const rankIdx = effectivePriority.indexOf(engine.engine);
                const noteText = shortenNote(engine.note);
                return (
                  <div className="flex select-none items-center gap-2.5 px-3.5 py-2.5">
                    <GripVertical className="h-3.5 w-3.5 shrink-0 text-[var(--primary)]" />
                    <span className="flex h-4 w-4 shrink-0 items-center justify-center rounded-[5px] border border-[var(--primary)] bg-[var(--primary)] text-white">
                      <Check className="h-3 w-3 stroke-[3]" />
                    </span>
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-1.5">
                        <span className="text-[13px] font-medium text-[var(--foreground)]">
                          {engine.label}
                        </span>
                        {engine.installs.map((install) => (
                          <span
                            key={`${install.label}-${defaultTo(install.family, "all")}`}
                            className={cn(
                              "rounded px-1.5 py-0.5 font-mono text-[10.5px]",
                              install.usable
                                ? "bg-[var(--surface-hover)] text-[var(--muted-foreground)]"
                                : "bg-[var(--danger-hover)] text-[var(--danger)]",
                            )}
                          >
                            {install.family ? install.family.toUpperCase() : "全族"}
                            {install.version ? ` v${install.version}` : ""}
                          </span>
                        ))}
                      </div>
                      {noteText && (
                        <div className="mt-0.5 truncate text-[11.5px] text-[var(--muted-foreground)]">
                          {noteText}
                        </div>
                      )}
                    </div>
                    {rankIdx >= 0 && (
                      <span className="inline-flex h-5 min-w-[26px] items-center justify-center rounded-full bg-[var(--primary)] px-1.5 font-mono text-[10.5px] font-semibold text-white tabular-nums">
                        #{rankIdx + 1}
                      </span>
                    )}
                  </div>
                );
              }}
            >
              <div className="divide-y divide-[var(--border)]/70">
                {orderedEngines.map((engine) => {
                  const usable = engineServesFamily(engine, defaultTo(formatInfo?.family, null), mode);
                  const rankIdx = effectivePriority.indexOf(engine.engine);
                  const checked = usable && rankIdx >= 0;
                  const canDrag = checked && effectivePriority.length > 1;
                  const noteText = shortenNote(engine.note);

                  const rowBody = (
                    <>
                      {canDrag ? (
                        <SortableDragHandle />
                      ) : (
                        <span className="w-3.5 shrink-0" />
                      )}

                      <button
                        type="button"
                        data-no-drag="true"
                        disabled={!usable}
                        onClick={() => toggleEngine(engine.engine)}
                        aria-label={checked ? `停用 ${engine.label}` : `启用 ${engine.label}`}
                        className={cn(
                          "flex h-4 w-4 shrink-0 cursor-pointer items-center justify-center rounded-[5px] border transition-colors disabled:cursor-not-allowed",
                          checked
                            ? "border-[var(--primary)] bg-[var(--primary)] text-white"
                            : "border-[var(--border-strong)] bg-[var(--surface)] hover:border-[var(--primary)]/70",
                        )}
                      >
                        {checked && <Check className="h-3 w-3 stroke-[3]" />}
                      </button>

                      <div
                        onClick={() => {
                          if (usable) {
                            toggleEngine(engine.engine);
                          }
                        }}
                        className={cn(
                          "min-w-0 flex-1",
                          usable && !canDrag && "cursor-pointer",
                        )}
                      >
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span className="text-[13px] font-medium text-[var(--foreground)]">
                            {engine.label}
                          </span>
                          {engine.installs.map((install) => (
                            <span
                              key={`${install.label}-${defaultTo(install.family, "all")}`}
                              className={cn(
                                "rounded px-1.5 py-0.5 font-mono text-[10.5px]",
                                install.usable
                                  ? "bg-[var(--surface-hover)] text-[var(--muted-foreground)]"
                                  : "bg-[var(--danger-hover)] text-[var(--danger)]",
                              )}
                            >
                              {install.family ? install.family.toUpperCase() : "全族"}
                              {install.version ? ` v${install.version}` : ""}
                            </span>
                          ))}
                          {!usable && engine.installs.length === 0 && (
                            <span className="text-[11px] text-[var(--muted-foreground)]">
                              未安装
                            </span>
                          )}
                        </div>
                        {noteText && (
                          <div className="mt-0.5 truncate text-[11.5px] text-[var(--muted-foreground)]">
                            {noteText}
                          </div>
                        )}
                      </div>

                      {checked && (
                        <div
                          data-no-drag="true"
                          className="flex shrink-0 items-center gap-0.5"
                        >
                          <button
                            type="button"
                            disabled={rankIdx <= 0}
                            onClick={() => reorderEffectivePriority(rankIdx, rankIdx - 1)}
                            title="提高优先级"
                            aria-label={`提高 ${engine.label} 优先级`}
                            className="flex h-6 w-6 cursor-pointer items-center justify-center rounded-md text-[var(--muted-foreground)] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)] disabled:cursor-not-allowed disabled:opacity-25"
                          >
                            <ArrowUp className="h-3.5 w-3.5" />
                          </button>
                          <button
                            type="button"
                            disabled={rankIdx >= effectivePriority.length - 1}
                            onClick={() => reorderEffectivePriority(rankIdx, rankIdx + 1)}
                            title="降低优先级"
                            aria-label={`降低 ${engine.label} 优先级`}
                            className="flex h-6 w-6 cursor-pointer items-center justify-center rounded-md text-[var(--muted-foreground)] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)] disabled:cursor-not-allowed disabled:opacity-25"
                          >
                            <ArrowDown className="h-3.5 w-3.5" />
                          </button>
                          <span className="ml-1 inline-flex h-5 min-w-[26px] items-center justify-center rounded-full bg-[var(--primary)] px-1.5 font-mono text-[10.5px] font-semibold text-white tabular-nums">
                            #{rankIdx + 1}
                          </span>
                        </div>
                      )}
                    </>
                  );

                  if (checked) {
                    return (
                      <SortableItem
                        key={engine.engine}
                        id={engine.engine}
                        disabled={!canDrag}
                        className="group flex items-center gap-2.5 bg-[var(--surface)] px-3.5 py-2.5 transition-colors hover:bg-[var(--surface-hover)]/45"
                      >
                        {rowBody}
                      </SortableItem>
                    );
                  }

                  return (
                    <div
                      key={engine.engine}
                      className={cn(
                        "flex select-none items-center gap-2.5 px-3.5 py-2.5 transition-colors",
                        usable
                          ? "bg-[var(--surface)]/65 hover:bg-[var(--surface-hover)]/45"
                          : "bg-[var(--bg)]/35 opacity-55",
                      )}
                    >
                      {rowBody}
                    </div>
                  );
                })}
              </div>
            </SortableList>
          )}
        </div>
      </section>
      )}

      {/* 输出位置 */}
      <div className="mt-4">
        <OpenSettingRow label="输出位置" hint="默认同目录" alignTop>
          <OutputDirField
            value={slot.outDirOverride}
            onChange={(outDirOverride) => updateSlot({ outDirOverride })}
            onPickDir={handleBrowseOutDir}
            defaultDir={defaultParentDir}
          />
        </OpenSettingRow>
      </div>

      {/* 主操作行 */}
      <div className="mt-6 flex items-center gap-2.5">
        <Button variant="danger-outline" size="lg" onClick={handleClear}>
          取消
        </Button>
        <Button
          variant="primary"
          size="lg"
          disabled={!canConvert}
          onClick={() => void handleStartConvert()}
        >
          {!formatInfo
            ? "不支持的文件格式"
            : !isBuiltinDirect && effectivePriority.length === 0
              ? "请至少勾选 1 个可用引擎"
              : mode === "to-pdf"
                ? "导出为 PDF"
                : `转为新版 (${formatInfo.targetExt.slice(1).toUpperCase()})`}
        </Button>
      </div>
    </PageContainer>
  );
}

/** 1. Office / WPS 文档导出为 PDF */
export function OfficeToPdfPage() {
  return <OfficeToolPage mode="to-pdf" />;
}

/** 2. 旧版文档转为新版格式（DOC/WPS→DOCX · XLS/ET→XLSX · PPT/DPS→PPTX） */
export function OfficeUpgradePage() {
  return <OfficeToolPage mode="upgrade" />;
}
