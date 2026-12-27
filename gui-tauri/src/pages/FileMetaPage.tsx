import { Check, Clock, RotateCcw, X } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ArtIcon } from "@/components/ui/ArtIcon";
import { Button } from "@/components/ui/Button";
import { FieldRow, SurfaceCard } from "@/components/ui/Card";
import { FilePickActions } from "@/components/ui/FilePickActions";
import { NumberField } from "@/components/ui/NumberField";
import { PageContainer } from "@/components/ui/PageContainer";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { Select } from "@/components/ui/Select";
import { EmptyDropHero } from "@/components/ui/SettingRow";
import { Switch } from "@/components/ui/Switch";
import { useApp } from "@/context/AppContext";
import {
  applyFileMeta,
  inspectFileMeta,
  pickFiles,
  restoreFileMeta,
  type FileMetaEntry,
  type FileMetaUndoSnapshot,
} from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { displayLeafName, humanSize } from "@/lib/format";
import { isNull } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

type TimeEditMode = "exact" | "sync" | "offset" | "none";
type ExactFieldPolicy = "keep" | "set";
type SyncAnchorField = "modified" | "created" | "accessed";
type OffsetUnit = "days" | "hours" | "minutes" | "seconds";
type TriAttrChoice = "keep" | "true" | "false";

const EXACT_POLICY_OPTIONS: { value: ExactFieldPolicy; label: string }[] = [
  { value: "keep", label: "保持不变" },
  { value: "set", label: "修改为" },
];

const SYNC_SOURCE_OPTIONS: { value: SyncAnchorField; label: string }[] = [
  { value: "modified", label: "以文件自身的「修改时间」为准" },
  { value: "created", label: "以文件自身的「创建时间」为准" },
  { value: "accessed", label: "以文件自身的「访问时间」为准" },
];

const OFFSET_UNIT_OPTIONS: { value: OffsetUnit; label: string }[] = [
  { value: "days", label: "天" },
  { value: "hours", label: "小时" },
  { value: "minutes", label: "分钟" },
  { value: "seconds", label: "秒" },
];

const READONLY_OPTIONS: { value: TriAttrChoice; label: string }[] = [
  { value: "keep", label: "保持不变" },
  { value: "true", label: "设为只读" },
  { value: "false", label: "取消只读" },
];

const HIDDEN_OPTIONS: { value: TriAttrChoice; label: string }[] = [
  { value: "keep", label: "保持不变" },
  { value: "true", label: "设为隐藏" },
  { value: "false", label: "取消隐藏" },
];

function pad2(num: number): string {
  return String(num).padStart(2, "0");
}

/** 将毫秒时间戳格式化为本地人类可读的 `YYYY-MM-DD HH:MM:SS` */
function formatLocalDateTimeText(epochMs: number | null): string {
  if (isNull(epochMs) || !Number.isFinite(epochMs)) {
    return "不可用";
  }
  const date = new Date(epochMs);
  if (Number.isNaN(date.getTime())) {
    return "不可用";
  }
  return `${date.getFullYear()}-${pad2(date.getMonth() + 1)}-${pad2(date.getDate())} ${pad2(
    date.getHours(),
  )}:${pad2(date.getMinutes())}:${pad2(date.getSeconds())}`;
}

/** 将毫秒时间戳转为 `<input type="datetime-local" step="1">` 所需的 `YYYY-MM-DDTHH:MM:SS` */
function epochMsToDateTimeInput(epochMs: number | null): string {
  const date =
    !isNull(epochMs) && Number.isFinite(epochMs) ? new Date(epochMs) : new Date();
  const safe = Number.isNaN(date.getTime()) ? new Date() : date;
  return `${safe.getFullYear()}-${pad2(safe.getMonth() + 1)}-${pad2(safe.getDate())}T${pad2(
    safe.getHours(),
  )}:${pad2(safe.getMinutes())}:${pad2(safe.getSeconds())}`;
}

/** 解析 `<input type="datetime-local">` 字符串为本地毫秒时间戳 */
function parseDateTimeInputToMs(inputText: string): number | null {
  const trimmed = inputText.trim();
  if (!trimmed) {
    return null;
  }
  const parsed = new Date(trimmed).getTime();
  return Number.isFinite(parsed) ? parsed : null;
}

function formatAttrSummary(entry: FileMetaEntry): string {
  const tags: string[] = [];
  if (entry.readonly) {
    tags.push("只读");
  }
  if (entry.hidden === true) {
    tags.push("隐藏");
  }
  return tags.length > 0 ? tags.join(" · ") : "正常读写";
}

function offsetUnitToMs(unit: OffsetUnit): number {
  switch (unit) {
    case "days":
      return 86_400_000;
    case "hours":
      return 3_600_000;
    case "minutes":
      return 60_000;
    case "seconds":
      return 1_000;
  }
}

/**
 * 通用文件时间与系统属性工作台：
 * 支持任意文件与文件夹查看/批量修改创建时间、修改时间、访问时间，以及只读与隐藏属性，带一键撤销。
 */
export function FileMetaPage() {
  const { fileMetaState, setFileMetaState, addFileMetaPaths, pushToast } = useApp();
  const [entries, setEntries] = useState<FileMetaEntry[]>([]);
  const [loading, setLoading] = useState(false);
  const [applying, setApplying] = useState(false);
  const [undoSnapshots, setUndoSnapshots] = useState<FileMetaUndoSnapshot[]>([]);

  const [timeMode, setTimeMode] = useState<TimeEditMode>("exact");
  const [createdPolicy, setCreatedPolicy] = useState<ExactFieldPolicy>("keep");
  const [modifiedPolicy, setModifiedPolicy] = useState<ExactFieldPolicy>("set");
  const [accessedPolicy, setAccessedPolicy] = useState<ExactFieldPolicy>("keep");

  const [createdInput, setCreatedInput] = useState(() => epochMsToDateTimeInput(null));
  const [modifiedInput, setModifiedInput] = useState(() => epochMsToDateTimeInput(null));
  const [accessedInput, setAccessedInput] = useState(() => epochMsToDateTimeInput(null));

  const [syncSource, setSyncSource] = useState<SyncAnchorField>("modified");
  const [syncCreated, setSyncCreated] = useState(true);
  const [syncModified, setSyncModified] = useState(false);
  const [syncAccessed, setSyncAccessed] = useState(true);

  const [offsetDirection, setOffsetDirection] = useState<"-1" | "1">("-1");
  const [offsetAmount, setOffsetAmount] = useState<number | null>(1);
  const [offsetUnit, setOffsetUnit] = useState<OffsetUnit>("hours");
  const [offsetCreated, setOffsetCreated] = useState(true);
  const [offsetModified, setOffsetModified] = useState(true);
  const [offsetAccessed, setOffsetAccessed] = useState(false);

  const [readonlyChoice, setReadonlyChoice] = useState<TriAttrChoice>("keep");
  const [hiddenChoice, setHiddenChoice] = useState<TriAttrChoice>("keep");
  const [recursive, setRecursive] = useState(false);

  const seededFirstPathRef = useRef("");

  const refreshInspection = useCallback(
    async (targetPaths: string[], reseedInputs = false) => {
      if (targetPaths.length === 0) {
        setEntries([]);
        seededFirstPathRef.current = "";
        return;
      }
      setLoading(true);
      try {
        const inspected = await inspectFileMeta(targetPaths);
        setEntries(inspected);
        const first = inspected[0];
        if (first && (reseedInputs || seededFirstPathRef.current !== first.path)) {
          seededFirstPathRef.current = first.path;
          setCreatedInput(epochMsToDateTimeInput(defaultTo(first.createdMs, first.modifiedMs)));
          setModifiedInput(epochMsToDateTimeInput(first.modifiedMs));
          setAccessedInput(epochMsToDateTimeInput(defaultTo(first.accessedMs, first.modifiedMs)));
        }
      } catch (err) {
        pushToast("error", String(err));
      } finally {
        setLoading(false);
      }
    },
    [pushToast],
  );

  useEffect(() => {
    void refreshInspection(fileMetaState.paths);
  }, [fileMetaState.paths, refreshInspection]);

  const supportsSetCreated = defaultTo(entries[0]?.supportsSetCreated, true);
  const supportsSetHidden = defaultTo(entries[0]?.supportsSetHidden, true);
  const hasAnyDir = useMemo(() => entries.some((item) => item.isDir), [entries]);

  const handleBrowseFiles = async (mode: "replace" | "append") => {
    const picked = await pickFiles({
      title: mode === "append" ? "继续添加文件" : "选择要修改时间与属性的文件",
      multiple: true,
      directory: false,
    });
    if (picked.length > 0) {
      if (mode === "replace") {
        setFileMetaState({ paths: [] });
      }
      await addFileMetaPaths(picked);
    }
  };

  const handleBrowseFolders = async (mode: "replace" | "append") => {
    const picked = await pickFiles({
      title: mode === "append" ? "继续添加文件夹" : "选择文件夹",
      multiple: true,
      directory: true,
    });
    if (picked.length > 0) {
      if (mode === "replace") {
        setFileMetaState({ paths: [] });
      }
      await addFileMetaPaths(picked);
    }
  };

  const handleRemovePath = (targetPath: string) => {
    setFileMetaState((prev) => ({
      paths: prev.paths.filter((item) => item !== targetPath),
    }));
  };

  const handleClearAll = () => {
    setFileMetaState({ paths: [] });
    setEntries([]);
    setUndoSnapshots([]);
    seededFirstPathRef.current = "";
  };

  const handleFillNowAll = () => {
    const nowText = epochMsToDateTimeInput(Date.now());
    if (supportsSetCreated) {
      setCreatedPolicy("set");
      setCreatedInput(nowText);
    }
    setModifiedPolicy("set");
    setModifiedInput(nowText);
    setAccessedPolicy("set");
    setAccessedInput(nowText);
  };

  const parsedCreatedMs = parseDateTimeInputToMs(createdInput);
  const parsedModifiedMs = parseDateTimeInputToMs(modifiedInput);
  const parsedAccessedMs = parseDateTimeInputToMs(accessedInput);

  const hasTimeChange = useMemo(() => {
    if (timeMode === "none") {
      return false;
    }
    if (timeMode === "exact") {
      const cOk = supportsSetCreated && createdPolicy === "set" && !isNull(parsedCreatedMs);
      const mOk = modifiedPolicy === "set" && !isNull(parsedModifiedMs);
      const aOk = accessedPolicy === "set" && !isNull(parsedAccessedMs);
      return cOk || mOk || aOk;
    }
    if (timeMode === "sync") {
      const cTarget = supportsSetCreated && syncSource !== "created" && syncCreated;
      const mTarget = syncSource !== "modified" && syncModified;
      const aTarget = syncSource !== "accessed" && syncAccessed;
      return cTarget || mTarget || aTarget;
    }
    const validAmt = !isNull(offsetAmount) && Number.isFinite(offsetAmount) && offsetAmount > 0;
    const anyTarget =
      (supportsSetCreated && offsetCreated) || offsetModified || offsetAccessed;
    return validAmt && anyTarget;
  }, [
    accessedPolicy,
    createdPolicy,
    modifiedPolicy,
    offsetAccessed,
    offsetAmount,
    offsetCreated,
    offsetModified,
    parsedAccessedMs,
    parsedCreatedMs,
    parsedModifiedMs,
    supportsSetCreated,
    syncAccessed,
    syncCreated,
    syncModified,
    syncSource,
    timeMode,
  ]);

  const hasAttrChange =
    readonlyChoice !== "keep" || (supportsSetHidden && hiddenChoice !== "keep");
  const canApply = fileMetaState.paths.length > 0 && !applying && (hasTimeChange || hasAttrChange);

  const handleApply = async () => {
    if (!canApply) return;
    setApplying(true);
    try {
      const sign = offsetDirection === "-1" ? -1 : 1;
      const amt = Math.max(0, Math.round(defaultTo(offsetAmount, 0)));
      const offsetMs = sign * amt * offsetUnitToMs(offsetUnit);

      const report = await applyFileMeta({
        paths: fileMetaState.paths,
        recursive: hasAnyDir && recursive,
        timeMode,
        createdMs:
          timeMode === "exact" && supportsSetCreated && createdPolicy === "set"
            ? parsedCreatedMs
            : null,
        modifiedMs: timeMode === "exact" && modifiedPolicy === "set" ? parsedModifiedMs : null,
        accessedMs: timeMode === "exact" && accessedPolicy === "set" ? parsedAccessedMs : null,
        syncSource,
        offsetMs,
        applyCreated:
          timeMode === "sync"
            ? supportsSetCreated && syncSource !== "created" && syncCreated
            : supportsSetCreated && offsetCreated,
        applyModified:
          timeMode === "sync" ? syncSource !== "modified" && syncModified : offsetModified,
        applyAccessed:
          timeMode === "sync" ? syncSource !== "accessed" && syncAccessed : offsetAccessed,
        readonly: readonlyChoice === "keep" ? null : readonlyChoice === "true",
        hidden:
          !supportsSetHidden || hiddenChoice === "keep" ? null : hiddenChoice === "true",
      });

      if (report.undoSnapshots.length > 0) {
        setUndoSnapshots(report.undoSnapshots);
      }
      await refreshInspection(fileMetaState.paths, true);

      if (report.failures.length === 0) {
        pushToast("success", `已更新 ${report.updatedCount} 项的时间与属性`);
      } else if (report.updatedCount > 0) {
        pushToast(
          "warning",
          `已成功 ${report.updatedCount} 项，${report.failures.length} 项失败：${report.failures[0].reason}`,
        );
      } else {
        pushToast("error", report.failures[0]?.reason || "修改时间与属性失败");
      }
    } catch (err) {
      pushToast("error", String(err));
    } finally {
      setApplying(false);
    }
  };

  const handleUndo = async () => {
    if (undoSnapshots.length === 0 || applying) return;
    setApplying(true);
    try {
      const report = await restoreFileMeta(undoSnapshots);
      setUndoSnapshots([]);
      await refreshInspection(fileMetaState.paths, true);
      if (report.failures.length === 0) {
        pushToast("success", `已撤销并恢复 ${report.updatedCount} 项原始时间与属性`);
      } else {
        pushToast(
          "warning",
          `已恢复 ${report.updatedCount} 项，${report.failures.length} 项未能恢复`,
        );
      }
    } catch (err) {
      pushToast("error", String(err));
    } finally {
      setApplying(false);
    }
  };

  if (fileMetaState.paths.length === 0) {
    return (
      <EmptyDropHero
        title="拖入任意文件或文件夹修改时间与属性"
        description="支持查看并批量修改创建时间、修改时间、访问时间，以及只读与隐藏属性，修改后支持一键撤销"
        fileLabel="选择文件…"
        folderLabel="选择文件夹…"
        onPickFiles={() => handleBrowseFiles("replace")}
        onPickFolders={() => handleBrowseFolders("replace")}
      />
    );
  }

  const singleEntry = entries.length === 1 ? entries[0] : null;
  const dateInputClass =
    "h-8.5 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2.5 text-[13px] text-[var(--foreground)] tabular-nums outline-none transition-colors focus:border-[var(--primary)] disabled:opacity-55";

  return (
    <PageContainer size="lg" className="space-y-4 pb-10">
      {/* 顶栏 */}
      <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
        <div className="flex items-baseline gap-2">
          <span className="text-[13px] font-medium text-[var(--foreground)]">
            {singleEntry
              ? singleEntry.isDir
                ? "当前文件夹"
                : "当前文件"
              : `已载入 ${fileMetaState.paths.length} 项`}
          </span>
          {loading && (
            <span className="text-[12px] text-[var(--muted-foreground)]">正在刷新属性…</span>
          )}
        </div>
        <div className="flex items-center gap-1.5">
          <FilePickActions
            size="sm"
            fileLabel="继续添加…"
            folderLabel="加文件夹…"
            onPickFiles={() => handleBrowseFiles("append")}
            onPickFolders={() => handleBrowseFolders("append")}
          />
          <Button variant="ghost" size="sm" onClick={handleClearAll}>
            清空
          </Button>
        </div>
      </div>

      {/* 1. 当前文件/批量列表时间体检卡 */}
      {singleEntry ? (
        <SurfaceCard className="overflow-hidden">
          <div className="group relative flex items-center gap-2.5 px-3.5 py-2.5 transition-colors hover:bg-[var(--surface-hover)]/60">
            <ArtIcon
              kind={singleEntry.isDir ? "folder" : "file"}
              className="size-[18px]"
            />
            <div className="min-w-0 flex-1">
              <div className="truncate text-[13.5px] font-semibold text-[var(--foreground)]">
                {displayLeafName(singleEntry.path)}
              </div>
              <div className="mt-0.5 break-all text-[11.5px] text-[var(--muted-foreground)] select-text">
                {singleEntry.path}
              </div>
            </div>
            <div className="relative flex h-6 min-w-[68px] shrink-0 items-center justify-end">
              <span className="text-[12px] text-[var(--muted-foreground)] tabular-nums transition-opacity duration-120 group-hover:opacity-0">
                {singleEntry.isDir
                  ? "文件夹"
                  : !isNull(singleEntry.size)
                    ? humanSize(singleEntry.size)
                    : "—"}
              </span>
              <button
                type="button"
                onClick={handleClearAll}
                aria-label="移除当前路径"
                className="absolute right-0 flex size-6 translate-x-1 cursor-pointer items-center justify-center rounded-md opacity-0 transition-all duration-120 group-hover:translate-x-0 group-hover:opacity-100 hover:scale-125"
              >
                <ArtIcon kind="remove-badge" className="size-[15px]" />
              </button>
            </div>
          </div>

          <div className="grid grid-cols-2 border-t border-[var(--border)]/80 bg-[color-mix(in_srgb,var(--bg)_55%,var(--surface))] sm:grid-cols-4">
            {[
              { label: "创建时间", value: formatLocalDateTimeText(singleEntry.createdMs) },
              { label: "修改时间", value: formatLocalDateTimeText(singleEntry.modifiedMs) },
              { label: "访问时间", value: formatLocalDateTimeText(singleEntry.accessedMs) },
              { label: "系统属性", value: formatAttrSummary(singleEntry) },
            ].map((cell, idx) => (
              <div
                key={cell.label}
                className={cn(
                  "min-w-0 px-3.5 py-2.5",
                  idx === 1 && "border-l border-[var(--border)]/80",
                  idx === 2 && "border-t border-[var(--border)]/80 sm:border-t-0 sm:border-l",
                  idx === 3 && "border-t border-l border-[var(--border)]/80 sm:border-t-0",
                )}
              >
                <div className="text-[11px] font-medium text-[var(--muted-foreground)]">
                  {cell.label}
                </div>
                <div className="mt-0.5 truncate text-[12.5px] font-semibold text-[var(--foreground)] tabular-nums select-text">
                  {cell.value}
                </div>
              </div>
            ))}
          </div>
        </SurfaceCard>
      ) : (
        <SurfaceCard className="max-h-60 divide-y divide-[var(--border)]/75 overflow-y-auto">
          {entries.map((entry) => (
            <div
              key={entry.path}
              className="group flex items-center justify-between gap-3 px-3.5 py-2.5 hover:bg-[var(--surface-hover)]/50"
            >
              <div className="flex min-w-0 items-center gap-2.5">
                <ArtIcon kind={entry.isDir ? "folder" : "file"} className="size-4" />
                <div className="min-w-0">
                  <div className="truncate text-[13px] font-medium text-[var(--foreground)]">
                    {displayLeafName(entry.path)}
                  </div>
                  <div className="mt-0.5 flex flex-wrap items-center gap-x-2.5 gap-y-0.5 text-[11.5px] text-[var(--muted-foreground)] tabular-nums">
                    <span>创建 {formatLocalDateTimeText(entry.createdMs)}</span>
                    <span>·</span>
                    <span>修改 {formatLocalDateTimeText(entry.modifiedMs)}</span>
                    {(entry.readonly || entry.hidden) && (
                      <>
                        <span>·</span>
                        <span className="text-[var(--primary)]">{formatAttrSummary(entry)}</span>
                      </>
                    )}
                  </div>
                </div>
              </div>
              <button
                type="button"
                onClick={() => handleRemovePath(entry.path)}
                aria-label={`移除 ${displayLeafName(entry.path)}`}
                className="flex size-6.5 shrink-0 cursor-pointer items-center justify-center rounded-md text-[var(--muted-foreground)]/65 opacity-70 transition-colors group-hover:opacity-100 hover:bg-[var(--danger-hover)] hover:text-[var(--danger)]"
              >
                <X className="size-3.5" />
              </button>
            </div>
          ))}
        </SurfaceCard>
      )}

      {/* 2. 修改规则卡片（全部平铺，无冗余折叠） */}
      <SurfaceCard className="divide-y divide-[var(--border)]/80 overflow-hidden">
        <FieldRow label="时间模式">
          <div className="flex flex-wrap items-center gap-2">
            <SegmentedControl<TimeEditMode>
              ariaLabel="时间修改模式"
              value={timeMode}
              onChange={setTimeMode}
              options={[
                { value: "exact", label: "逐项指定" },
                { value: "sync", label: "按自身时间同步" },
                { value: "offset", label: "批量时间偏移" },
                { value: "none", label: "不改时间" },
              ]}
            />
            {timeMode === "exact" && (
              <Button variant="outline" size="sm" onClick={handleFillNowAll}>
                <Clock className="size-3.5" />
                三项填入当前时间
              </Button>
            )}
          </div>
        </FieldRow>

        {timeMode === "exact" && (
          <>
            <FieldRow
              label="创建时间"
              hint={!supportsSetCreated ? "当前系统内核不支持改创建时间" : undefined}
            >
              {supportsSetCreated ? (
                <div className="flex flex-wrap items-center gap-2">
                  <Select<ExactFieldPolicy>
                    ariaLabel="创建时间策略"
                    value={createdPolicy}
                    options={EXACT_POLICY_OPTIONS}
                    onChange={setCreatedPolicy}
                    minMenuWidth={112}
                    className="w-[116px]"
                  />
                  <input
                    type="datetime-local"
                    step={1}
                    aria-label="目标创建时间"
                    value={createdInput}
                    onChange={(event) => {
                      setCreatedInput(event.target.value);
                      setCreatedPolicy("set");
                    }}
                    className={dateInputClass}
                  />
                  <Button
                    variant="ghost"
                    size="sm"
                    onClick={() => {
                      setCreatedInput(epochMsToDateTimeInput(Date.now()));
                      setCreatedPolicy("set");
                    }}
                  >
                    此刻
                  </Button>
                </div>
              ) : (
                <span className="text-[12.5px] text-[var(--muted-foreground)]">
                  Linux 文件系统不支持直接写入创建时间
                </span>
              )}
            </FieldRow>

            <FieldRow label="修改时间">
              <div className="flex flex-wrap items-center gap-2">
                <Select<ExactFieldPolicy>
                  ariaLabel="修改时间策略"
                  value={modifiedPolicy}
                  options={EXACT_POLICY_OPTIONS}
                  onChange={setModifiedPolicy}
                  minMenuWidth={112}
                  className="w-[116px]"
                />
                <input
                  type="datetime-local"
                  step={1}
                  aria-label="目标修改时间"
                  value={modifiedInput}
                  onChange={(event) => {
                    setModifiedInput(event.target.value);
                    setModifiedPolicy("set");
                  }}
                  className={dateInputClass}
                />
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => {
                    setModifiedInput(epochMsToDateTimeInput(Date.now()));
                    setModifiedPolicy("set");
                  }}
                >
                  此刻
                </Button>
              </div>
            </FieldRow>

            <FieldRow label="访问时间">
              <div className="flex flex-wrap items-center gap-2">
                <Select<ExactFieldPolicy>
                  ariaLabel="访问时间策略"
                  value={accessedPolicy}
                  options={EXACT_POLICY_OPTIONS}
                  onChange={setAccessedPolicy}
                  minMenuWidth={112}
                  className="w-[116px]"
                />
                <input
                  type="datetime-local"
                  step={1}
                  aria-label="目标访问时间"
                  value={accessedInput}
                  onChange={(event) => {
                    setAccessedInput(event.target.value);
                    setAccessedPolicy("set");
                  }}
                  className={dateInputClass}
                />
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => {
                    setAccessedInput(epochMsToDateTimeInput(Date.now()));
                    setAccessedPolicy("set");
                  }}
                >
                  此刻
                </Button>
              </div>
            </FieldRow>
          </>
        )}

        {timeMode === "sync" && (
          <>
            <FieldRow label="基准时间">
              <Select<SyncAnchorField>
                ariaLabel="同步基准时间"
                value={syncSource}
                options={
                  supportsSetCreated
                    ? SYNC_SOURCE_OPTIONS
                    : SYNC_SOURCE_OPTIONS.filter((opt) => opt.value !== "created")
                }
                onChange={(nextSource) => {
                  setSyncSource(nextSource);
                  if (nextSource !== "created") setSyncCreated(true);
                  if (nextSource !== "modified") setSyncModified(true);
                }}
                minMenuWidth={256}
                className="w-[264px] max-w-full"
              />
            </FieldRow>

            <FieldRow label="同步到">
              <div className="flex flex-wrap items-center gap-2">
                {(
                  [
                    {
                      key: "created" as const,
                      label: "创建时间",
                      checked: syncCreated,
                      toggle: () => setSyncCreated((prev) => !prev),
                      disabled: !supportsSetCreated || syncSource === "created",
                    },
                    {
                      key: "modified" as const,
                      label: "修改时间",
                      checked: syncModified,
                      toggle: () => setSyncModified((prev) => !prev),
                      disabled: syncSource === "modified",
                    },
                    {
                      key: "accessed" as const,
                      label: "访问时间",
                      checked: syncAccessed,
                      toggle: () => setSyncAccessed((prev) => !prev),
                      disabled: syncSource === "accessed",
                    },
                  ]
                ).map((item) => {
                  const active = !item.disabled && item.checked;
                  return (
                    <button
                      key={item.key}
                      type="button"
                      disabled={item.disabled}
                      onClick={item.toggle}
                      className={cn(
                        "inline-flex h-8 cursor-pointer items-center gap-1.5 rounded-lg border px-3 text-[12.5px] font-medium transition-colors disabled:opacity-45",
                        active
                          ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] text-[var(--primary)]"
                          : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:text-[var(--foreground)]",
                      )}
                    >
                      {active && <Check className="size-3.5 stroke-[2.5]" />}
                      <span>{item.label}</span>
                    </button>
                  );
                })}
              </div>
            </FieldRow>
          </>
        )}

        {timeMode === "offset" && (
          <>
            <FieldRow label="时间偏移">
              <div className="flex flex-wrap items-center gap-2">
                <SegmentedControl<"-1" | "1">
                  ariaLabel="时间偏移方向"
                  value={offsetDirection}
                  onChange={setOffsetDirection}
                  options={[
                    { value: "-1", label: "往前提前 (-)" },
                    { value: "1", label: "往后推迟 (+)" },
                  ]}
                />
                <NumberField
                  value={offsetAmount}
                  onValueChange={setOffsetAmount}
                  min={1}
                  max={36500}
                  step={1}
                  ariaLabel="偏移数值"
                  className="w-[104px]"
                />
                <Select<OffsetUnit>
                  ariaLabel="偏移时间单位"
                  value={offsetUnit}
                  options={OFFSET_UNIT_OPTIONS}
                  onChange={setOffsetUnit}
                  minMenuWidth={88}
                  className="w-[92px]"
                />
              </div>
            </FieldRow>

            <FieldRow label="作用对象">
              <div className="flex flex-wrap items-center gap-2">
                {(
                  [
                    {
                      key: "created" as const,
                      label: "创建时间",
                      checked: offsetCreated,
                      toggle: () => setOffsetCreated((prev) => !prev),
                      disabled: !supportsSetCreated,
                    },
                    {
                      key: "modified" as const,
                      label: "修改时间",
                      checked: offsetModified,
                      toggle: () => setOffsetModified((prev) => !prev),
                      disabled: false,
                    },
                    {
                      key: "accessed" as const,
                      label: "访问时间",
                      checked: offsetAccessed,
                      toggle: () => setOffsetAccessed((prev) => !prev),
                      disabled: false,
                    },
                  ]
                ).map((item) => {
                  const active = !item.disabled && item.checked;
                  return (
                    <button
                      key={item.key}
                      type="button"
                      disabled={item.disabled}
                      onClick={item.toggle}
                      className={cn(
                        "inline-flex h-8 cursor-pointer items-center gap-1.5 rounded-lg border px-3 text-[12.5px] font-medium transition-colors disabled:opacity-45",
                        active
                          ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] text-[var(--primary)]"
                          : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:text-[var(--foreground)]",
                      )}
                    >
                      {active && <Check className="size-3.5 stroke-[2.5]" />}
                      <span>{item.label}</span>
                    </button>
                  );
                })}
              </div>
            </FieldRow>
          </>
        )}

        <FieldRow label="只读属性">
          <Select<TriAttrChoice>
            ariaLabel="只读属性"
            value={readonlyChoice}
            options={READONLY_OPTIONS}
            onChange={setReadonlyChoice}
            minMenuWidth={136}
            className="w-[144px]"
          />
        </FieldRow>

        {supportsSetHidden && (
          <FieldRow label="隐藏属性">
            <Select<TriAttrChoice>
              ariaLabel="隐藏属性"
              value={hiddenChoice}
              options={HIDDEN_OPTIONS}
              onChange={setHiddenChoice}
              minMenuWidth={136}
              className="w-[144px]"
            />
          </FieldRow>
        )}

        {hasAnyDir && (
          <FieldRow label="文件夹范围">
            <Switch
              checked={recursive}
              onCheckedChange={setRecursive}
              label="同时递归应用到文件夹内的所有子文件与子文件夹"
            />
          </FieldRow>
        )}
      </SurfaceCard>

      {/* 3. 底部主操作区 */}
      <div className="flex flex-wrap items-center gap-2.5 pt-1">
        <Button
          variant="primary"
          size="lg"
          disabled={!canApply}
          onClick={() => void handleApply()}
        >
          应用时间与属性修改
        </Button>

        {undoSnapshots.length > 0 && (
          <Button
            variant="outline"
            size="lg"
            disabled={applying}
            onClick={() => void handleUndo()}
          >
            <RotateCcw className="size-4" />
            撤销上次修改（{undoSnapshots.length} 项）
          </Button>
        )}
      </div>
    </PageContainer>
  );
}
