import { AlertTriangle, ArrowRight, FolderPlus, Plus, RotateCcw, Trash2 } from "lucide-react";
import { dirname } from "pathe";
import { useEffect, useMemo, useState } from "react";
import { Button } from "@/components/ui/Button";
import { SurfaceCard } from "@/components/ui/Card";
import { PageContainer } from "@/components/ui/PageContainer";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { EmptyDropHero, OpenSettingRow } from "@/components/ui/SettingRow";
import { useApp } from "@/context/AppContext";
import { pickFiles, runBriefCommand } from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { displayLeafName } from "@/lib/format";
import { defaultTo } from "es-toolkit/compat";

interface RenamePreviewRow {
  from: string;
  to: string;
  changed: boolean;
  conflict: string | null;
}

const INPUT_CLASS =
  "h-8.5 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 text-[12.5px] text-[var(--foreground)] placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none";

/**
 * 批量文件重命名工作台：
 * 组合前缀/后缀、查找替换（含正则）、大小写、修改扩展名、递增序号、文件修改日期与 JPEG EXIF 拍摄日期；
 * 实时调用 `zpack rename --dry-run` 呈现「原文件名 → 新文件名」预览对照与冲突标红，支持执行后一键撤销。
 */
export function RenamePage() {
  const { renameState, setRenameState, addRenamePaths, pushToast } = useApp();
  const [findText, setFindText] = useState("");
  const [replaceText, setReplaceText] = useState("");
  const [useRegex, setUseRegex] = useState(false);
  const [prefix, setPrefix] = useState("");
  const [suffix, setSuffix] = useState("");
  const [caseMode, setCaseMode] = useState<"" | "lower" | "upper" | "title">("");
  const [newExt, setNewExt] = useState("");
  const [seqEnabled, setSeqEnabled] = useState(false);
  const [seqPlacement, setSeqPlacement] = useState<"suffix" | "prefix" | "replace">("suffix");
  const [seqStart, setSeqStart] = useState("1");
  const [seqPad, setSeqPad] = useState("3");
  const [dateMode, setDateMode] = useState<"none" | "file" | "exif">("none");
  const [dateFormat, setDateFormat] = useState<"YYYYMMDD" | "YYYY-MM-DD" | "YYYY_MM_DD">("YYYYMMDD");

  const [previewRows, setPreviewRows] = useState<RenamePreviewRow[]>([]);
  const [previewError, setPreviewError] = useState("");
  const [executing, setExecuting] = useState(false);
  const [lastUndoPairs, setLastUndoPairs] = useState<{ from: string; to: string }[]>([]);

  const buildRuleArgs = (): string[] => {
    const args: string[] = [];
    if (findText) {
      args.push("--find", findText, "--replace", replaceText);
      if (useRegex) args.push("--regex");
    }
    if (prefix) args.push("--prefix", prefix);
    if (suffix) args.push("--suffix", suffix);
    if (caseMode) args.push("--case", caseMode);
    if (newExt.trim()) args.push("--ext", newExt.trim());
    if (seqEnabled) {
      args.push(
        "--number",
        seqPlacement,
        "--number-start",
        seqStart.trim() || "1",
        "--number-width",
        seqPad.trim() || "3",
      );
    }
    if (dateMode === "file") {
      args.push("--date", "suffix", "--date-format", dateFormat);
    }
    if (dateMode === "exif") {
      args.push("--date", "suffix", "--exif-date", "--date-format", dateFormat);
    }
    return args;
  };

  // 防抖实时调用 `--dry-run` 刷新预览对照表
  useEffect(() => {
    if (renameState.paths.length === 0) {
      setPreviewRows([]);
      setPreviewError("");
      return;
    }
    let cancelled = false;
    const timer = window.setTimeout(() => {
      const args = ["rename", ...renameState.paths, ...buildRuleArgs(), "--dry-run"];
      void runBriefCommand(args).then((reply) => {
        if (cancelled) return;
        if (reply.exit_code !== 0 || !reply.data) {
          setPreviewError(reply.error_info || "预览计算失败");
          return;
        }
        try {
          const parsed = JSON.parse(reply.data) as {
            items?: RenamePreviewRow[];
          };
          setPreviewRows(defaultTo(parsed.items, []));
          setPreviewError("");
        } catch {
          setPreviewError("解析重命名预览失败");
        }
      });
    }, 180);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [
    renameState.paths,
    findText,
    replaceText,
    useRegex,
    prefix,
    suffix,
    caseMode,
    newExt,
    seqEnabled,
    seqPlacement,
    seqStart,
    seqPad,
    dateMode,
    dateFormat,
  ]);

  const handleBrowse = async () => {
    const picked = await pickFiles({ title: "选择要批量重命名的文件", multiple: true });
    if (picked.length > 0) {
      await addRenamePaths(picked);
    }
  };

  const handleBrowseFolders = async () => {
    const picked = await pickFiles({
      title: "选择要批量重命名其中文件的文件夹",
      multiple: true,
      directory: true,
    });
    if (picked.length > 0) {
      await addRenamePaths(picked);
    }
  };

  const hasMultipleParentDirs = useMemo(() => {
    const dirs = new Set(renameState.paths.map((item) => dirname(item)));
    return dirs.size > 1;
  }, [renameState.paths]);

  const conflictCount = previewRows.filter((row) => Boolean(row.conflict)).length;
  const changedCount = previewRows.filter((row) => row.changed).length;

  const handleExecute = async () => {
    if (renameState.paths.length === 0 || conflictCount > 0 || changedCount === 0) return;
    setExecuting(true);
    try {
      const args = ["rename", ...renameState.paths, ...buildRuleArgs()];
      const reply = await runBriefCommand(args);
      if (reply.exit_code !== 0 || !reply.data) {
        pushToast("error", reply.error_info || "批量重命名失败");
        return;
      }
      const parsed = JSON.parse(reply.data) as {
        changed_count?: number;
        items?: RenamePreviewRow[];
      };
      const items = defaultTo(parsed.items, []);
      const undoPairs = items
        .filter((item) => item.changed)
        .map((item) => ({ from: item.from, to: item.to }));
      setLastUndoPairs(undoPairs);
      // 将清单更新为改名后的新路径，方便继续叠加规则
      setRenameState({ paths: items.map((item) => item.to) });
      pushToast("success", `已成功重命名 ${defaultTo(parsed.changed_count, undoPairs.length)} 个文件`);
    } finally {
      setExecuting(false);
    }
  };

  const handleUndo = async () => {
    if (lastUndoPairs.length === 0) return;
    setExecuting(true);
    try {
      const args = ["rename"];
      for (const pair of lastUndoPairs) {
        args.push("--undo-pair", `${pair.from}=>${pair.to}`);
      }
      const reply = await runBriefCommand(args);
      if (reply.exit_code !== 0) {
        pushToast("error", reply.error_info || "撤销重命名失败");
        return;
      }
      const restored = lastUndoPairs.map((pair) => pair.from);
      setRenameState((prev) => ({
        paths: prev.paths.map((p) => {
          const hit = lastUndoPairs.find((pair) => pair.to === p);
          return hit ? hit.from : p;
        }),
      }));
      setLastUndoPairs([]);
      pushToast("success", `已撤销恢复 ${restored.length} 个文件原名`);
    } finally {
      setExecuting(false);
    }
  };

  if (renameState.paths.length === 0) {
    return (
      <EmptyDropHero
        title="拖入文件或文件夹批量重命名"
        description="拖入文件夹会自动展开里面的全部文件；支持查找替换（含正则）、前后缀、大小写、改扩展名、递增序号、修改日期与 EXIF 拍摄日期，实时预览防撞名并支持一键撤销"
        fileLabel="选择文件…"
        folderLabel="选择文件夹…"
        onPickFiles={handleBrowse}
        onPickFolders={handleBrowseFolders}
      />
    );
  }

  return (
    <PageContainer size="lg" className="flex flex-col gap-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="text-[13px] text-[var(--muted-foreground)]">
          已载入{" "}
          <span className="font-semibold text-[var(--foreground)] tabular-nums">
            {renameState.paths.length}
          </span>{" "}
          个文件 · 预计变更{" "}
          <span className="font-semibold text-[var(--primary)] tabular-nums">{changedCount}</span> 个
        </span>
        <div className="flex items-center gap-1.5">
          {lastUndoPairs.length > 0 && (
            <Button variant="outline" size="sm" disabled={executing} onClick={() => void handleUndo()}>
              <RotateCcw className="h-3.5 w-3.5" />
              撤销上次重命名（{lastUndoPairs.length}）
            </Button>
          )}
          <Button variant="outline" size="sm" onClick={() => void handleBrowse()}>
            <Plus className="h-3.5 w-3.5" />
            添加文件…
          </Button>
          <Button variant="outline" size="sm" onClick={() => void handleBrowseFolders()}>
            <FolderPlus className="h-3.5 w-3.5" />
            添加文件夹…
          </Button>
          <Button variant="ghost" size="sm" onClick={() => setRenameState({ paths: [] })}>
            清空
          </Button>
        </div>
      </div>

      {/* 规则编排区（贯穿式细线分隔） */}
      <SurfaceCard className="overflow-hidden divide-y divide-[var(--border)]/70">
        <div className="px-4 py-1">
          <OpenSettingRow label="查找替换" hint="作用于主文件名（不含扩展名）">
            <div className="flex flex-wrap items-center gap-2">
              <input
                value={findText}
                onChange={(e) => setFindText(e.target.value)}
                placeholder="查找内容"
                className={`${INPUT_CLASS} w-[144px]`}
              />
              <ArrowRight className="h-3.5 w-3.5 text-[var(--muted-foreground)]" />
              <input
                value={replaceText}
                onChange={(e) => setReplaceText(e.target.value)}
                placeholder="替换为"
                className={`${INPUT_CLASS} w-[144px]`}
              />
              <button
                type="button"
                onClick={() => setUseRegex((v) => !v)}
                className={cn(
                  "h-8 cursor-pointer rounded-lg border px-2.5 font-mono text-[11.5px] transition-colors",
                  useRegex
                    ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_11%,var(--surface))] font-medium text-[var(--primary)]"
                    : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)]",
                )}
              >
                .* 正则
              </button>
            </div>
          </OpenSettingRow>
        </div>

        <div className="px-4 py-1">
          <OpenSettingRow label="前缀 / 后缀" hint="在主文件名前后追加固定文本">
            <div className="flex flex-wrap items-center gap-2">
              <input
                value={prefix}
                onChange={(e) => setPrefix(e.target.value)}
                placeholder="前缀，如 2026_"
                className={`${INPUT_CLASS} w-[156px]`}
              />
              <input
                value={suffix}
                onChange={(e) => setSuffix(e.target.value)}
                placeholder="后缀，如 _final"
                className={`${INPUT_CLASS} w-[156px]`}
              />
            </div>
          </OpenSettingRow>
        </div>

        <div className="px-4 py-1">
          <OpenSettingRow label="递增序号" hint="支持前/后缀追加或整体重编号">
            <div className="flex flex-wrap items-center gap-2">
              <SegmentedControl<"off" | "on">
                ariaLabel="启用递增序号"
                value={seqEnabled ? "on" : "off"}
                options={[
                  { value: "off", label: "关闭" },
                  { value: "on", label: "开启" },
                ]}
                onChange={(v) => setSeqEnabled(v === "on")}
              />
              {seqEnabled && (
                <>
                  <SegmentedControl<"suffix" | "prefix" | "replace">
                    ariaLabel="序号位置"
                    value={seqPlacement}
                    options={[
                      { value: "suffix", label: "后缀" },
                      { value: "prefix", label: "前缀" },
                      { value: "replace", label: "替换名" },
                    ]}
                    onChange={setSeqPlacement}
                  />
                  <input
                    value={seqStart}
                    onChange={(e) => setSeqStart(e.target.value)}
                    placeholder="起始"
                    className={`${INPUT_CLASS} w-[68px] font-mono`}
                  />
                  <input
                    value={seqPad}
                    onChange={(e) => setSeqPad(e.target.value)}
                    placeholder="位数"
                    className={`${INPUT_CLASS} w-[68px] font-mono`}
                  />
                </>
              )}
            </div>
          </OpenSettingRow>
        </div>

        <div className="px-4 py-1">
          <OpenSettingRow label="大小写与日期" hint="支持读取 JPEG 拍摄日期 (EXIF)">
            <div className="flex flex-wrap items-center gap-2">
              <SegmentedControl<typeof caseMode>
                ariaLabel="大小写"
                value={caseMode}
                options={[
                  { value: "", label: "原样" },
                  { value: "lower", label: "小写" },
                  { value: "upper", label: "大写" },
                  { value: "title", label: "首字母大写" },
                ]}
                onChange={setCaseMode}
              />
              <SegmentedControl<typeof dateMode>
                ariaLabel="附加日期"
                value={dateMode}
                options={[
                  { value: "none", label: "无日期" },
                  { value: "file", label: "修改日期" },
                  { value: "exif", label: "EXIF 拍摄日" },
                ]}
                onChange={setDateMode}
              />
              {dateMode !== "none" && (
                <SegmentedControl<typeof dateFormat>
                  ariaLabel="日期格式"
                  value={dateFormat}
                  options={[
                    { value: "YYYYMMDD", label: "YYYYMMDD" },
                    { value: "YYYY-MM-DD", label: "YYYY-MM-DD" },
                    { value: "YYYY_MM_DD", label: "YYYY_MM_DD" },
                  ]}
                  onChange={setDateFormat}
                />
              )}
            </div>
          </OpenSettingRow>
        </div>

        <div className="px-4 py-1">
          <OpenSettingRow label="修改扩展名" hint="留空保持原扩展名不变">
            <input
              value={newExt}
              onChange={(e) => setNewExt(e.target.value)}
              placeholder="如 jpg（留空不变）"
              className={`${INPUT_CLASS} w-[160px] font-mono`}
            />
          </OpenSettingRow>
        </div>
      </SurfaceCard>

      {previewError && (
        <div className="flex items-center gap-2 rounded-lg bg-[var(--danger-hover)] px-3 py-2 text-[12px] text-[var(--danger)]">
          <AlertTriangle className="h-4 w-4 shrink-0" />
          <span>{previewError}</span>
        </div>
      )}

      {/* 实时预览对照表 */}
      <SurfaceCard className="overflow-hidden">
        <div className="flex items-center justify-between border-b border-[var(--border)] px-3.5 py-2 text-[12px] font-medium text-[var(--muted-foreground)]">
          <span>实时预览（原文件名 → 新文件名）</span>
          {conflictCount > 0 && (
            <span className="font-semibold text-[var(--danger)]">存在 {conflictCount} 处重名冲突</span>
          )}
        </div>
        <ul className="max-h-[300px] divide-y divide-[var(--border)]/70 overflow-y-auto">
          {renameState.paths.map((origPath, idx) => {
            const row = previewRows[idx];
            const fromName = displayLeafName(origPath);
            const parentName = hasMultipleParentDirs ? displayLeafName(dirname(origPath)) : "";
            const toName = row ? displayLeafName(row.to) : fromName;
            const hasConflict = Boolean(row?.conflict);
            const changed = Boolean(row?.changed);
            return (
              <li
                key={origPath}
                title={origPath}
                className={cn(
                  "flex items-center gap-2.5 px-3.5 py-2 text-[12px]",
                  hasConflict && "bg-[var(--danger-hover)]/65",
                )}
              >
                <span className="w-[42%] truncate font-mono text-[var(--muted-foreground)]">
                  {parentName && (
                    <span className="mr-1 text-[11px] opacity-65">[{parentName}]</span>
                  )}
                  {fromName}
                </span>
                <ArrowRight className="h-3.5 w-3.5 shrink-0 text-[var(--muted-foreground)]/60" />
                <span
                  className={cn(
                    "min-w-0 flex-1 truncate font-mono",
                    hasConflict
                      ? "font-semibold text-[var(--danger)]"
                      : changed
                        ? "font-medium text-[var(--success)]"
                        : "text-[var(--foreground)]/75",
                  )}
                >
                  {toName}
                  {hasConflict && `（${row?.conflict}）`}
                </span>
                <button
                  type="button"
                  onClick={() =>
                    setRenameState((prev) => ({
                      paths: prev.paths.filter((p) => p !== origPath),
                    }))
                  }
                  className="shrink-0 rounded p-1 text-[var(--muted-foreground)] hover:text-[var(--danger)]"
                >
                  <Trash2 className="h-3.5 w-3.5" />
                </button>
              </li>
            );
          })}
        </ul>
      </SurfaceCard>

      <div className="flex items-center gap-2.5">
        <Button
          variant="primary"
          size="lg"
          disabled={executing || changedCount === 0 || conflictCount > 0 || Boolean(previewError)}
          onClick={() => void handleExecute()}
        >
          {conflictCount > 0
            ? "请先解决重名冲突"
            : changedCount === 0
              ? "暂无文件名变化"
              : `执行重命名（${changedCount} 项）`}
        </Button>
      </div>
    </PageContainer>
  );
}
