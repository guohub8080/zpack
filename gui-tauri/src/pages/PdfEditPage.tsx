import { FilePenLine, Undo2 } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { PdfPageGrid } from "@/components/pdf/PdfPageGrid";
import { PdfResizeDialog } from "@/components/pdf/PdfResizeDialog";
import { PdfSourceBanner } from "@/components/pdf/PdfSourceBanner";
import { Button } from "@/components/ui/Button";
import { FieldRow, SurfaceCard } from "@/components/ui/Card";
import { EmptyDropHero, OutputDirField } from "@/components/ui/SettingRow";
import { useApp } from "@/context/AppContext";
import {
  computeSuffixedOutput,
  pickFiles,
  resolveParentDir,
  validatePageDimensionRemote,
} from "@/lib/bridge";
import { displayLeafName } from "@/lib/format";
import {
  formatPageSetToSpec,
  normalizeOrientation,
  parsePagesSpecToSet,
  PDF_DIALOG_FILTERS,
  type PdfOrientation,
} from "@/lib/pdfSpec";
import type { PdfPageDetail } from "@/types/app";
import { isUndefined } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

const CUSTOM_PRESET_KEY = "custom";

/** 判断原始页码数组是否严格升序（无需 reorder，可直接用 extract） */
function isStrictlyAscending(numbers: number[]): boolean {
  for (let idx = 1; idx < numbers.length; idx += 1) {
    if (numbers[idx] <= numbers[idx - 1]) {
      return false;
    }
  }
  return true;
}

/**
 * 极简可视化 PDF 编辑工作台：
 * - 无冗余模式标签页：直接展现纯内存真缩略图画布，顶栏仅留「全选 / 反选 / 取消选择」与缩放控制；
 * - 拖拽页面自由排序（支持单页或多选成块移动），右键任意页面或选区呼出菜单完成方向（A 四向）、
 *   左右镜像（R / Я）、提取为新 PDF、统一页面尺寸与删页/恢复；
 * - 导出严格经 `zpack pdf` CLI 管线落盘（reorder/extract → mirror → rotate-* → resize），绝不改动原文件。
 */
export function PdfEditPage() {
  const {
    pdfEditState,
    setPdfEditState,
    loadPdfEditSource,
    launchTaskPipeline,
    pushToast,
  } = useApp();
  const [dimIssue, setDimIssue] = useState("");
  const [computedOutput, setComputedOutput] = useState<string | null>(null);
  const [resizeDialogOpen, setResizeDialogOpen] = useState(false);
  const [submitting, setSubmitting] = useState(false);

  const rawPages = defaultTo(pdfEditState.report?.pages, []);
  const totalPages = defaultTo(pdfEditState.report?.pageCount, 0);

  const pageDetailMap = useMemo(() => {
    const map = new Map<number, PdfPageDetail>();
    for (const page of rawPages) {
      map.set(page.page, page);
    }
    return map;
  }, [rawPages]);

  // 规范化后的视觉页序：若尚未初始化或长度不匹配，回落为原始自然顺序 1..N
  const effectiveOrder = useMemo(() => {
    if (rawPages.length === 0) {
      return [];
    }
    if (
      pdfEditState.pageOrder.length === rawPages.length &&
      pdfEditState.pageOrder.every((pageNum) => pageDetailMap.has(pageNum))
    ) {
      return pdfEditState.pageOrder;
    }
    return rawPages.map((page) => page.page);
  }, [rawPages, pdfEditState.pageOrder, pageDetailMap]);

  const orderedPages = useMemo(
    () =>
      effectiveOrder
        .map((pageNum) => pageDetailMap.get(pageNum))
        .filter((item): item is PdfPageDetail => !isUndefined(item)),
    [effectiveOrder, pageDetailMap],
  );

  const selectedPages = useMemo(
    () => parsePagesSpecToSet(pdfEditState.pagesSpec, totalPages),
    [pdfEditState.pagesSpec, totalPages],
  );

  const deletedSet = useMemo(
    () =>
      new Set(
        pdfEditState.deletedPages.filter((pageNum) => pageNum >= 1 && pageNum <= totalPages),
      ),
    [pdfEditState.deletedPages, totalPages],
  );

  // 按当前视觉顺序排列的保留页
  const keptPages = useMemo(
    () => effectiveOrder.filter((pageNum) => !deletedSet.has(pageNum)),
    [effectiveOrder, deletedSet],
  );

  // 判断保留页是否发生了相对顺序变化（拖拽重排）
  const hasReorder = useMemo(() => !isStrictlyAscending(keptPages), [keptPages]);

  // 保留页中的有效旋转（四向：0 / -90 / 90 / 180，绝不出现 270）
  const rotatedKeptPages = useMemo(() => {
    const right: number[] = [];
    const left: number[] = [];
    const flip180: number[] = [];
    for (const origPage of keptPages) {
      const orientation = normalizeOrientation(defaultTo(pdfEditState.pageRotations[origPage], 0));
      if (orientation === 90) {
        right.push(origPage);
      } else if (orientation === -90) {
        left.push(origPage);
      } else if (orientation === 180) {
        flip180.push(origPage);
      }
    }
    return {
      right,
      left,
      flip180,
      total: right.length + left.length + flip180.length,
    };
  }, [keptPages, pdfEditState.pageRotations]);

  const mirroredKeptPages = useMemo(
    () => keptPages.filter((origPage) => Boolean(pdfEditState.pageMirrors[origPage])),
    [keptPages, pdfEditState.pageMirrors],
  );

  const selectedKeptPages = useMemo(
    () => keptPages.filter((pageNum) => selectedPages.has(pageNum)),
    [keptPages, selectedPages],
  );

  // 尺寸统一作用的原始页码集合
  const resizeTargetOrigPages = useMemo(() => {
    if (!pdfEditState.resizeEnabled && !resizeDialogOpen) {
      return [];
    }
    if (pdfEditState.resizeScope === "selected") {
      return selectedKeptPages;
    }
    return keptPages;
  }, [
    pdfEditState.resizeEnabled,
    resizeDialogOpen,
    pdfEditState.resizeScope,
    selectedKeptPages,
    keptPages,
  ]);

  const resolvedSizeSpec =
    pdfEditState.resizePreset === CUSTOM_PRESET_KEY
      ? `${pdfEditState.resizeCustomWidth.trim()}x${pdfEditState.resizeCustomHeight.trim()}mm`
      : pdfEditState.resizePreset;

  const customDimMissing =
    pdfEditState.resizeEnabled &&
    pdfEditState.resizePreset === CUSTOM_PRESET_KEY &&
    (!pdfEditState.resizeCustomWidth.trim() || !pdfEditState.resizeCustomHeight.trim());

  const hasDelete = deletedSet.size > 0;
  const hasRotate = rotatedKeptPages.total > 0;
  const hasMirror = mirroredKeptPages.length > 0;
  const hasTransform = hasRotate || hasMirror;
  const hasResize = pdfEditState.resizeEnabled;
  const hasAnyEdit = hasReorder || hasDelete || hasTransform || hasResize;

  // 当前导出会被尺寸统一处理的页集合（仅开启尺寸统一时传入，用于点亮卡片左上角已修改圆点）
  const resizedPageSet = useMemo(
    () => (hasResize ? new Set(resizeTargetOrigPages) : undefined),
    [hasResize, resizeTargetOrigPages],
  );

  const outputSuffix = useMemo(() => {
    if (hasReorder && !hasDelete && !hasTransform && !hasResize) {
      return "-reordered.pdf";
    }
    if (hasMirror && !hasRotate && !hasReorder && !hasDelete && !hasResize) {
      return "-mirrored.pdf";
    }
    if (hasRotate && !hasMirror && !hasReorder && !hasDelete && !hasResize) {
      return "-rotated.pdf";
    }
    if (hasResize && !hasReorder && !hasDelete && !hasTransform) {
      return "-resized.pdf";
    }
    return "-edited.pdf";
  }, [hasReorder, hasMirror, hasRotate, hasTransform, hasDelete, hasResize]);

  // 实时校验自定义纸型宽高
  useEffect(() => {
    if ((!pdfEditState.resizeEnabled && !resizeDialogOpen) || pdfEditState.resizePreset !== CUSTOM_PRESET_KEY) {
      setDimIssue("");
      return;
    }
    let cancelled = false;
    void (async () => {
      const widthErr = await validatePageDimensionRemote(pdfEditState.resizeCustomWidth, "宽");
      if (cancelled) {
        return;
      }
      if (widthErr) {
        setDimIssue(widthErr);
        return;
      }
      const heightErr = await validatePageDimensionRemote(pdfEditState.resizeCustomHeight, "高");
      if (!cancelled) {
        setDimIssue(heightErr);
      }
    })();
    return () => {
      cancelled = true;
    };
  }, [
    pdfEditState.resizeEnabled,
    resizeDialogOpen,
    pdfEditState.resizePreset,
    pdfEditState.resizeCustomWidth,
    pdfEditState.resizeCustomHeight,
  ]);

  // 实时推导自动编号输出路径
  useEffect(() => {
    if (!pdfEditState.sourcePath) {
      setComputedOutput(null);
      return;
    }
    let cancelled = false;
    void computeSuffixedOutput(
      pdfEditState.sourcePath,
      outputSuffix,
      pdfEditState.outDirOverride,
    ).then((resolved) => {
      if (!cancelled) {
        setComputedOutput(resolved);
      }
    });
    return () => {
      cancelled = true;
    };
  }, [pdfEditState.sourcePath, outputSuffix, pdfEditState.outDirOverride]);

  const handlePickPdf = async () => {
    const picked = await pickFiles({
      title: "选择要编辑的 PDF",
      multiple: false,
      directory: false,
      filters: PDF_DIALOG_FILTERS,
    });
    if (picked.length > 0) {
      await loadPdfEditSource(picked[0], "");
    }
  };

  const handleBrowseOutDir = async () => {
    const picked = await pickFiles({ title: "选择保存目录", multiple: false, directory: true });
    if (picked.length > 0) {
      setPdfEditState((prev) => ({ ...prev, outDirOverride: picked[0] }));
    }
  };

  const handleGridSelection = (next: Set<number>) => {
    setPdfEditState((prev) => ({
      ...prev,
      pagesSpec: formatPageSetToSpec(next),
    }));
  };

  const handleReorderPages = (nextOrder: number[]) => {
    setPdfEditState((prev) => ({
      ...prev,
      pageOrder: nextOrder,
    }));
  };

  const handleSetPagesOrientation = (targets: number[], orientation: PdfOrientation) => {
    if (targets.length === 0) {
      return;
    }
    setPdfEditState((prev) => {
      const nextRotations = { ...prev.pageRotations };
      for (const pageNum of targets) {
        if (orientation === 0) {
          delete nextRotations[pageNum];
        } else {
          nextRotations[pageNum] = orientation;
        }
      }
      return { ...prev, pageRotations: nextRotations };
    });
  };

  const handleSetPagesMirrored = (targets: number[], mirrored: boolean) => {
    if (targets.length === 0) {
      return;
    }
    setPdfEditState((prev) => {
      const nextMirrors = { ...prev.pageMirrors };
      for (const pageNum of targets) {
        if (mirrored) {
          nextMirrors[pageNum] = true;
        } else {
          delete nextMirrors[pageNum];
        }
      }
      return { ...prev, pageMirrors: nextMirrors };
    });
  };

  const handleResetPagesTransform = (targets: number[]) => {
    if (targets.length === 0) {
      return;
    }
    setPdfEditState((prev) => {
      const nextRotations = { ...prev.pageRotations };
      const nextMirrors = { ...prev.pageMirrors };
      for (const pageNum of targets) {
        delete nextRotations[pageNum];
        delete nextMirrors[pageNum];
      }
      return { ...prev, pageRotations: nextRotations, pageMirrors: nextMirrors };
    });
  };

  const handleDeletePages = (targets: number[]) => {
    if (targets.length === 0) {
      return;
    }
    const nextDeleted = new Set(deletedSet);
    for (const pageNum of targets) {
      nextDeleted.add(pageNum);
    }
    if (totalPages > 0 && nextDeleted.size >= totalPages) {
      pushToast("warning", "不能删除全部页面，文档至少需要保留 1 页");
      return;
    }
    setPdfEditState((prev) => {
      const remainingSelected = parsePagesSpecToSet(prev.pagesSpec, totalPages);
      for (const pageNum of targets) {
        remainingSelected.delete(pageNum);
      }
      return {
        ...prev,
        deletedPages: Array.from(nextDeleted).sort((a, b) => a - b),
        pagesSpec: formatPageSetToSpec(remainingSelected),
      };
    });
  };

  const handleRestorePages = (targets: number[]) => {
    if (targets.length === 0) {
      return;
    }
    const restoreSet = new Set(targets);
    setPdfEditState((prev) => ({
      ...prev,
      deletedPages: prev.deletedPages.filter((pageNum) => !restoreSet.has(pageNum)),
    }));
  };

  const handleToggleDeleteSinglePage = (pageNumber: number) => {
    if (deletedSet.has(pageNumber)) {
      handleRestorePages([pageNumber]);
    } else {
      handleDeletePages([pageNumber]);
    }
  };

  const handleResetAllEdits = () => {
    setPdfEditState((prev) => ({
      ...prev,
      pageOrder: rawPages.map((page) => page.page),
      pageRotations: {},
      pageMirrors: {},
      deletedPages: [],
      resizeEnabled: false,
    }));
  };

  const handleClearDocument = () => {
    setPdfEditState({
      sourcePath: "",
      password: "",
      inspecting: false,
      report: null,
      error: "",
      needsPassword: false,
      outDirOverride: "",
      pageOrder: [],
      pageRotations: {},
      pageMirrors: {},
      deletedPages: [],
      pagesSpec: "",
      resizeEnabled: false,
      resizeScope: "all",
      resizePreset: "a4",
      resizeCustomWidth: "",
      resizeCustomHeight: "",
    });
  };

  // 从右键菜单直接提取所选页为独立新 PDF（严格保留视觉顺序、镜像与旋转）
  const handleExtractPages = async (targetsInOrder: number[]) => {
    if (!pdfEditState.sourcePath || targetsInOrder.length === 0 || submitting) {
      return;
    }
    setSubmitting(true);
    try {
      const outputPath = await computeSuffixedOutput(
        pdfEditState.sourcePath,
        "-extract.pdf",
        pdfEditState.outDirOverride,
      );
      if (!outputPath) {
        pushToast("error", "无法推导输出路径");
        return;
      }

      const steps: string[][] = [];
      let currentInput = pdfEditState.sourcePath;
      let passwordConsumed = false;
      const attachPasswordIfNeeded = (args: string[]) => {
        if (!passwordConsumed && pdfEditState.password) {
          args.push("--password", pdfEditState.password);
          passwordConsumed = true;
        }
      };

      const needsOrderedExtract = !isStrictlyAscending(targetsInOrder);
      const extractCmd = needsOrderedExtract ? "reorder" : "extract";
      const pagesArg = needsOrderedExtract
        ? targetsInOrder.join(",")
        : formatPageSetToSpec(targetsInOrder);
      const extractArgs = ["pdf", extractCmd, currentInput, "--pages", pagesArg, "--output", outputPath];
      attachPasswordIfNeeded(extractArgs);
      steps.push(extractArgs);
      currentInput = outputPath;

      const origToNew = new Map<number, number>();
      targetsInOrder.forEach((origPage, idx) => origToNew.set(origPage, idx + 1));

      const mirroredMapped = targetsInOrder
        .filter((origPage) => Boolean(pdfEditState.pageMirrors[origPage]))
        .map((origPage) => origToNew.get(origPage))
        .filter((val): val is number => !isUndefined(val));
      if (mirroredMapped.length > 0) {
        const mirrorArgs = ["pdf", "mirror", currentInput, "--output", outputPath];
        if (mirroredMapped.length < targetsInOrder.length) {
          mirrorArgs.push("--pages", formatPageSetToSpec(mirroredMapped));
        }
        steps.push(mirrorArgs);
      }

      const buckets: [string, number[]][] = [
        ["rotate-right", []],
        ["rotate-left", []],
        ["rotate-180", []],
      ];
      let transformedCount = 0;
      for (const origPage of targetsInOrder) {
        const orientation = normalizeOrientation(defaultTo(pdfEditState.pageRotations[origPage], 0));
        const isMirrored = Boolean(pdfEditState.pageMirrors[origPage]);
        if (orientation !== 0 || isMirrored) {
          transformedCount += 1;
        }
        const mapped = origToNew.get(origPage);
        if (!mapped) {
          continue;
        }
        if (orientation === 90) {
          buckets[0][1].push(mapped);
        } else if (orientation === -90) {
          buckets[1][1].push(mapped);
        } else if (orientation === 180) {
          buckets[2][1].push(mapped);
        }
      }
      for (const [cmd, mappedList] of buckets) {
        if (mappedList.length === 0) {
          continue;
        }
        const rotateArgs = ["pdf", cmd, currentInput, "--output", outputPath];
        if (mappedList.length < targetsInOrder.length) {
          rotateArgs.push("--pages", formatPageSetToSpec(mappedList));
        }
        steps.push(rotateArgs);
      }

      const folder = await resolveParentDir(outputPath);
      const started = await launchTaskPipeline({
        title: displayLeafName(outputPath),
        verb: "提取 PDF 页面",
        summarizeKind: "pdf-edit",
        summaryHint:
          transformedCount > 0
            ? `提取 ${targetsInOrder.length}/${totalPages} 页 · 含方向/镜像 ${transformedCount} 页`
            : `提取 ${targetsInOrder.length}/${totalPages} 页`,
        steps,
        folder,
        product: outputPath,
        partialOutput: outputPath,
      });
      if (started && pdfEditState.password) {
        setPdfEditState((prev) => ({ ...prev, password: "" }));
      }
    } finally {
      setSubmitting(false);
    }
  };

  // 待生效修改摘要胶囊
  const editSummaryParts = useMemo(() => {
    const parts: string[] = [];
    if (hasReorder) {
      parts.push("调整页序");
    }
    if (hasRotate) {
      parts.push(`旋转 ${rotatedKeptPages.total} 页`);
    }
    if (hasMirror) {
      parts.push(`镜像 ${mirroredKeptPages.length} 页`);
    }
    if (hasDelete) {
      parts.push(`删除 ${deletedSet.size} 页`);
    }
    if (hasResize) {
      parts.push(`尺寸 ${resolvedSizeSpec.toUpperCase()}`);
    }
    return parts;
  }, [
    hasReorder,
    hasRotate,
    rotatedKeptPages.total,
    hasMirror,
    mirroredKeptPages.length,
    hasDelete,
    deletedSet.size,
    hasResize,
    resolvedSizeSpec,
  ]);

  const resizeScopeEmpty = hasResize && resizeTargetOrigPages.length === 0;

  const canSubmit =
    Boolean(pdfEditState.sourcePath) &&
    hasAnyEdit &&
    keptPages.length > 0 &&
    !dimIssue &&
    !customDimMissing &&
    !resizeScopeEmpty &&
    !pdfEditState.needsPassword &&
    !submitting;

  // 统一编辑导出：重排/删页 → 左右镜像 → 按方向分组旋转 → 统一页面尺寸
  const handleExport = async () => {
    if (!canSubmit) {
      return;
    }
    setSubmitting(true);
    try {
      const outputPath = await computeSuffixedOutput(
        pdfEditState.sourcePath,
        outputSuffix,
        pdfEditState.outDirOverride,
      );
      if (!outputPath) {
        pushToast("error", "无法推导输出路径");
        return;
      }

      const steps: string[][] = [];
      let currentInput = pdfEditState.sourcePath;
      let passwordConsumed = false;
      const attachPasswordIfNeeded = (args: string[]) => {
        if (!passwordConsumed && pdfEditState.password) {
          args.push("--password", pdfEditState.password);
          passwordConsumed = true;
        }
      };

      const origToNew = new Map<number, number>();
      keptPages.forEach((origPage, idx) => origToNew.set(origPage, idx + 1));

      if (hasReorder) {
        const reorderArgs = [
          "pdf",
          "reorder",
          currentInput,
          "--pages",
          keptPages.join(","),
          "--output",
          outputPath,
        ];
        attachPasswordIfNeeded(reorderArgs);
        steps.push(reorderArgs);
        currentInput = outputPath;
      } else if (hasDelete) {
        const extractArgs = [
          "pdf",
          "extract",
          currentInput,
          "--pages",
          formatPageSetToSpec(keptPages),
          "--output",
          outputPath,
        ];
        attachPasswordIfNeeded(extractArgs);
        steps.push(extractArgs);
        currentInput = outputPath;
      }

      if (hasMirror) {
        const mappedMirrors = mirroredKeptPages
          .map((orig) => origToNew.get(orig))
          .filter((val): val is number => !isUndefined(val));
        if (mappedMirrors.length > 0) {
          const mirrorArgs = ["pdf", "mirror", currentInput, "--output", outputPath];
          if (mappedMirrors.length < keptPages.length) {
            mirrorArgs.push("--pages", formatPageSetToSpec(mappedMirrors));
          }
          attachPasswordIfNeeded(mirrorArgs);
          steps.push(mirrorArgs);
          currentInput = outputPath;
        }
      }

      const rotateBuckets: [string, number[]][] = [
        [
          "rotate-right",
          rotatedKeptPages.right
            .map((orig) => origToNew.get(orig))
            .filter((val): val is number => !isUndefined(val)),
        ],
        [
          "rotate-left",
          rotatedKeptPages.left
            .map((orig) => origToNew.get(orig))
            .filter((val): val is number => !isUndefined(val)),
        ],
        [
          "rotate-180",
          rotatedKeptPages.flip180
            .map((orig) => origToNew.get(orig))
            .filter((val): val is number => !isUndefined(val)),
        ],
      ];
      for (const [cmd, mappedList] of rotateBuckets) {
        if (mappedList.length === 0) {
          continue;
        }
        const rotateArgs = ["pdf", cmd, currentInput, "--output", outputPath];
        if (mappedList.length < keptPages.length) {
          rotateArgs.push("--pages", formatPageSetToSpec(mappedList));
        }
        attachPasswordIfNeeded(rotateArgs);
        steps.push(rotateArgs);
        currentInput = outputPath;
      }

      if (hasResize) {
        const mappedResizePages = resizeTargetOrigPages
          .map((orig) => origToNew.get(orig))
          .filter((val): val is number => !isUndefined(val));
        const resizeArgs = [
          "pdf",
          "resize",
          currentInput,
          "--size",
          resolvedSizeSpec,
          "--force",
          "--output",
          outputPath,
        ];
        if (mappedResizePages.length > 0 && mappedResizePages.length < keptPages.length) {
          resizeArgs.push("--pages", formatPageSetToSpec(mappedResizePages));
        }
        attachPasswordIfNeeded(resizeArgs);
        steps.push(resizeArgs);
      }

      let verb = "编辑 PDF";
      if (hasReorder && !hasDelete && !hasTransform && !hasResize) {
        verb = "重排 PDF 页面";
      } else if (hasMirror && !hasRotate && !hasReorder && !hasDelete && !hasResize) {
        verb = "镜像 PDF";
      } else if (hasRotate && !hasMirror && !hasReorder && !hasDelete && !hasResize) {
        verb = "旋转 PDF";
      } else if (hasResize && !hasReorder && !hasDelete && !hasTransform) {
        verb = "统一页面尺寸";
      } else if (hasDelete && !hasReorder && !hasTransform && !hasResize) {
        verb = "删除 PDF 页面";
      }

      const folder = await resolveParentDir(outputPath);
      const started = await launchTaskPipeline({
        title: displayLeafName(outputPath),
        verb,
        summarizeKind: "pdf-edit",
        summaryHint: editSummaryParts.join(" · "),
        steps,
        folder,
        product: outputPath,
        partialOutput: outputPath,
      });
      if (started && pdfEditState.password) {
        setPdfEditState((prev) => ({ ...prev, password: "" }));
      }
    } finally {
      setSubmitting(false);
    }
  };

  if (!pdfEditState.sourcePath) {
    return (
      <EmptyDropHero
        title="拖入 PDF 进入可视化页面编辑"
        description="纯内存真缩略图预览，拖拽即可调整页序，选中后右键设置旋转镜像、删页、提取与页面尺寸"
        fileLabel="选择 PDF…"
        onPickFiles={handlePickPdf}
      />
    );
  }

  const submitLabel = (() => {
    if (!hasAnyEdit) {
      return "拖拽排序，或右键页面设置编辑操作";
    }
    if (customDimMissing) {
      return "请先完善自定义页面宽高";
    }
    if (resizeScopeEmpty) {
      return "所选尺寸作用范围内无保留页";
    }
    return `导出编辑后的 PDF（${editSummaryParts.join(" · ")}）`;
  })();

  return (
    <div className="flex w-full flex-col gap-3 pb-8">
      {/* 文档体检概览条 */}
      <PdfSourceBanner
        sourcePath={pdfEditState.sourcePath}
        inspecting={pdfEditState.inspecting}
        report={pdfEditState.report}
        error={pdfEditState.error}
        needsPassword={pdfEditState.needsPassword}
        password={pdfEditState.password}
        onPasswordChange={(password) => setPdfEditState((prev) => ({ ...prev, password }))}
        onUnlock={() => void loadPdfEditSource(pdfEditState.sourcePath, pdfEditState.password)}
        onRepick={() => void handlePickPdf()}
        onRefresh={() => void loadPdfEditSource(pdfEditState.sourcePath, pdfEditState.password)}
      />

      {/* 核心画布：满宽等高自由宽度缩略图流式舞台 */}
      {orderedPages.length > 0 && (
        <SurfaceCard className="p-3">
          <PdfPageGrid
            sourcePath={pdfEditState.sourcePath}
            password={pdfEditState.password}
            orderedPages={orderedPages}
            selectedPages={selectedPages}
            onChangeSelected={handleGridSelection}
            onReorderPages={handleReorderPages}
            pageRotations={pdfEditState.pageRotations}
            pageMirrors={pdfEditState.pageMirrors}
            deletedPages={deletedSet}
            onSetPagesOrientation={handleSetPagesOrientation}
            onSetPagesMirrored={handleSetPagesMirrored}
            onResetPagesTransform={handleResetPagesTransform}
            onDeletePages={handleDeletePages}
            onRestorePages={handleRestorePages}
            onToggleDeletePage={handleToggleDeleteSinglePage}
            onExtractPages={(targets) => void handleExtractPages(targets)}
            onOpenResizeDialog={() => {
              setPdfEditState((prev) => ({
                ...prev,
                resizeScope:
                  !prev.resizeEnabled && selectedKeptPages.length > 0 && selectedKeptPages.length < keptPages.length
                    ? "selected"
                    : prev.resizeScope,
              }));
              setResizeDialogOpen(true);
            }}
            resizeBadge={hasResize ? resolvedSizeSpec.toUpperCase() : null}
            resizedPageSet={resizedPageSet}
          />
        </SurfaceCard>
      )}

      {/* 输出目录与落点预览 */}
      <SurfaceCard className="overflow-hidden">
        <FieldRow
          label="输出目录"
          hint={`留空落在原 PDF 同级目录，自动生成 <名>${outputSuffix}（同名自动编号不覆盖原文件）`}
        >
          <div className="space-y-2">
            <OutputDirField
              value={pdfEditState.outDirOverride}
              onChange={(outDirOverride) =>
                setPdfEditState((prev) => ({ ...prev, outDirOverride }))
              }
              onPickDir={handleBrowseOutDir}
              defaultDir=""
              placeholder="默认落在原 PDF 所在目录"
            />
            {computedOutput && (
              <div className="select-text break-all rounded-lg bg-[var(--surface-hover)]/75 px-3 py-1.5 font-mono text-[11.5px] text-[var(--muted-foreground)]">
                落点预览：{computedOutput}
              </div>
            )}
          </div>
        </FieldRow>
      </SurfaceCard>

      {/* 底部主操作栏 */}
      <div className="flex flex-wrap items-center gap-2.5 pt-0.5">
        <Button variant="danger-outline" size="lg" onClick={handleClearDocument}>
          关闭文档
        </Button>
        <Button
          variant="primary"
          size="lg"
          disabled={!canSubmit}
          onClick={() => void handleExport()}
        >
          <FilePenLine className="h-4 w-4" />
          {submitLabel}
        </Button>
        {hasAnyEdit && (
          <>
            <Button variant="ghost" size="sm" onClick={handleResetAllEdits}>
              <Undo2 className="h-3.5 w-3.5" />
              重置修改
            </Button>
            {hasResize && (
              <button
                type="button"
                onClick={() => setResizeDialogOpen(true)}
                className="rounded-full bg-[color-mix(in_srgb,var(--primary)_12%,transparent)] px-2.5 py-0.5 font-mono text-[11.5px] font-medium text-[var(--primary)] transition-colors hover:bg-[color-mix(in_srgb,var(--primary)_20%,transparent)]"
              >
                尺寸：{resolvedSizeSpec.toUpperCase()}（点击修改）
              </button>
            )}
          </>
        )}
      </div>

      {/* 从右键菜单唤起的页面尺寸统一配置弹层 */}
      <PdfResizeDialog
        open={resizeDialogOpen}
        resizeEnabled={pdfEditState.resizeEnabled}
        resizeScope={pdfEditState.resizeScope}
        resizePreset={pdfEditState.resizePreset}
        resizeCustomWidth={pdfEditState.resizeCustomWidth}
        resizeCustomHeight={pdfEditState.resizeCustomHeight}
        keptCount={keptPages.length}
        selectedKeptCount={selectedKeptPages.length}
        dimIssue={dimIssue}
        onChangeScope={(scope) => setPdfEditState((prev) => ({ ...prev, resizeScope: scope }))}
        onChangePreset={(preset) => setPdfEditState((prev) => ({ ...prev, resizePreset: preset }))}
        onChangeCustomWidth={(value) =>
          setPdfEditState((prev) => ({ ...prev, resizeCustomWidth: value }))
        }
        onChangeCustomHeight={(value) =>
          setPdfEditState((prev) => ({ ...prev, resizeCustomHeight: value }))
        }
        onDisableResize={() => {
          setPdfEditState((prev) => ({ ...prev, resizeEnabled: false }));
          setResizeDialogOpen(false);
        }}
        onConfirm={() => {
          setPdfEditState((prev) => ({ ...prev, resizeEnabled: true }));
          setResizeDialogOpen(false);
        }}
        onClose={() => setResizeDialogOpen(false)}
      />
    </div>
  );
}
