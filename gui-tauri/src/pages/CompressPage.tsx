import { ChevronDown, Eye, EyeOff, Network } from "lucide-react";
import { useEffect, useMemo, useState, type ReactNode } from "react";
import { Button } from "@/components/ui/Button";
import { FileListCard } from "@/components/ui/FileListCard";
import { FilePickActions } from "@/components/ui/FilePickActions";
import { PageContainer } from "@/components/ui/PageContainer";
import { SegmentedControl, type SegmentOption } from "@/components/ui/SegmentedControl";
import { EmptyDropHero, OutputDirField } from "@/components/ui/SettingRow";
import { Select, type SelectOption } from "@/components/ui/Select";
import { useApp } from "@/context/AppContext";
import {
  computeCompressOutput,
  inspectStorageLocation,
  pickFiles,
  resolveParentDir,
  validateVolumeSize,
  type StorageLocationInfo,
} from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { displayLeafName, displayStem, humanSize } from "@/lib/format";
import {
  COMPRESS_FORMATS,
  VOLUME_PRESETS,
  type CompressFormat,
  type DonePolicy,
} from "@/types/app";
import { defaultTo } from "es-toolkit/compat";

/** 默认压缩级别（与引擎及原版 GUI 保持一致） */
const DEFAULT_COMPRESS_LEVEL = 6;

type CompressLevelTier = "0" | "1" | "6" | "9";

/** 4 档语义压缩级别（映射到引擎真实 level 0 / 1 / 6 / 9） */
const COMPRESS_LEVEL_PRESETS: { value: CompressLevelTier; level: number; label: string; hint: string }[] = [
  { value: "0", level: 0, label: "仅存储", hint: "不压缩，最快" },
  { value: "1", level: 1, label: "快速", hint: "速度优先" },
  { value: "6", level: 6, label: "均衡", hint: "默认 · 平衡" },
  { value: "9", level: 9, label: "极限", hint: "体积最小，最慢" },
];

const COMPRESS_LEVEL_OPTIONS: SegmentOption<CompressLevelTier>[] = COMPRESS_LEVEL_PRESETS.map(
  (preset) => ({ value: preset.value, label: preset.label }),
);

function resolveLevelPreset(level: number) {
  if (level <= 0) {
    return COMPRESS_LEVEL_PRESETS[0];
  }
  if (level <= 3) {
    return COMPRESS_LEVEL_PRESETS[1];
  }
  if (level <= 7) {
    return COMPRESS_LEVEL_PRESETS[2];
  }
  return COMPRESS_LEVEL_PRESETS[3];
}

const FORMAT_SELECT_OPTIONS: SelectOption<CompressFormat>[] = COMPRESS_FORMATS.map((item) => ({
  value: item.suffix,
  label: item.suffix,
}));

const DONE_POLICY_OPTIONS: SelectOption<DonePolicy>[] = [
  { value: "nothing", label: "无动作" },
  { value: "open-folder", label: "打开文件夹" },
];

const PASSWORD_MODE_OPTIONS: SelectOption<"none" | "encrypt">[] = [
  { value: "none", label: "无密码" },
  { value: "encrypt", label: "加密", hint: "AES-256" },
];

const VOLUME_SELECT_OPTIONS: SelectOption<string>[] = [
  { value: "none", label: "不分卷" },
  ...VOLUME_PRESETS.map((preset) => {
    const [name] = preset.label.split(" · ");
    return {
      value: preset.value,
      label: name,
      hint: preset.sizeText,
      triggerLabel: preset.label,
    };
  }),
  { value: "custom", label: "自定义", hint: "手动输入" },
];

/**
 * 开放式两列设置行（还原原版 rust-gui/src/ui/parts.rs setting_row 节奏）：
 * 左侧固定宽标签 + 浅一档副说明，右侧紧接控件，直接铺在画布底色上不套额外白框。
 */
function OpenSettingRow({
  label,
  hint,
  alignTop = false,
  children,
}: {
  label: string;
  hint?: string;
  alignTop?: boolean;
  children: ReactNode;
}) {
  return (
    <div
      className={cn(
        "flex flex-col gap-1.5 py-2 sm:flex-row sm:gap-3",
        alignTop ? "sm:items-start" : "sm:items-center",
      )}
    >
      <div className={cn("w-full shrink-0 sm:w-[96px]", alignTop && "sm:pt-1.5")}>
        <div className="text-[13px] font-medium text-[var(--foreground)]">{label}</div>
        {hint && (
          <div className="mt-0.5 text-[11.5px] leading-snug text-[var(--muted-foreground)]">
            {hint}
          </div>
        )}
      </div>
      <div className="min-w-0 flex-1">{children}</div>
    </div>
  );
}

/** 压缩台：极简主流程（清单 + 保存位置 / 包名后缀 / 完成后）+ 默认折叠的高级设置（级别 / 密码 / 分卷） */
export function CompressPage() {
  const {
    compressState,
    setCompressState,
    addCompressPaths,
    launchTask,
    settings,
    setDonePolicy,
    pushToast,
  } = useApp();
  const [showPassword, setShowPassword] = useState(false);
  const [storageLoc, setStorageLoc] = useState<StorageLocationInfo | null>(null);
  const [volumeError, setVolumeError] = useState("");
  const [submitting, setSubmitting] = useState(false);

  const inputPaths = useMemo(
    () => compressState.entries.map((item) => item.path),
    [compressState.entries],
  );

  const selectedFormat = useMemo(
    () =>
      defaultTo(COMPRESS_FORMATS.find((item) => item.suffix === compressState.format), COMPRESS_FORMATS[0]),
    [compressState.format],
  );

  const totalBytes = useMemo(
    () => compressState.entries.reduce((acc, item) => acc + (defaultTo(item.size, 0)), 0),
    [compressState.entries],
  );

  const anySizing = useMemo(
    () => compressState.entries.some((item) => item.sizing),
    [compressState.entries],
  );

  const defaultBaseName = useMemo(
    () => (inputPaths.length > 0 ? displayStem(inputPaths[0]) : ""),
    [inputPaths],
  );

  // 探测输入是否位于 SMB / 网络共享并计算安全默认落点（UNC 共享根自动回退至本机桌面）
  useEffect(() => {
    if (inputPaths.length === 0) {
      setStorageLoc(null);
      return;
    }
    let cancelled = false;
    void inspectStorageLocation(inputPaths).then((info) => {
      if (!cancelled) {
        setStorageLoc(info);
      }
    });
    return () => {
      cancelled = true;
    };
  }, [inputPaths]);

  // 校验自定义分卷体积
  useEffect(() => {
    if (compressState.volumeValue !== "custom") {
      setVolumeError("");
      return;
    }
    const raw = compressState.customVolume.trim();
    if (!raw) {
      setVolumeError("");
      return;
    }
    let cancelled = false;
    void validateVolumeSize(raw).then((issue) => {
      if (!cancelled) {
        setVolumeError(issue);
      }
    });
    return () => {
      cancelled = true;
    };
  }, [compressState.volumeValue, compressState.customVolume]);

  const handleBrowseFiles = async () => {
    const picked = await pickFiles({ title: "选择要压缩的文件", multiple: true, directory: false });
    await addCompressPaths(picked);
  };

  const handleBrowseFolders = async () => {
    const picked = await pickFiles({ title: "选择要压缩的文件夹", multiple: true, directory: true });
    await addCompressPaths(picked);
  };

  const handleBrowseOutDir = async () => {
    const picked = await pickFiles({ title: "选择保存位置", multiple: false, directory: true });
    if (picked.length > 0) {
      setCompressState((prev) => ({ ...prev, outDirOverride: picked[0] }));
    }
  };

  const handleRemove = (targetPath: string) => {
    setCompressState((prev) => ({
      ...prev,
      entries: prev.entries.filter((item) => item.path !== targetPath),
    }));
  };

  const handleMove = (fromIndex: number, toIndex: number) => {
    setCompressState((prev) => {
      if (toIndex < 0 || toIndex >= prev.entries.length || fromIndex === toIndex) {
        return prev;
      }
      const next = [...prev.entries];
      const [moved] = next.splice(fromIndex, 1);
      next.splice(toIndex, 0, moved);
      return { ...prev, entries: next };
    });
  };

  // 取消压缩：清空清单、重置名称/目录/密码/分卷，保留格式与高级设置折叠偏好
  const handleCancelClear = () => {
    setCompressState((prev) => ({
      ...prev,
      entries: [],
      nameOverride: "",
      outDirOverride: "",
      encryptEnabled: false,
      password: "",
      volumeValue: "none",
      customVolume: "",
    }));
  };

  const customVolumeMissing =
    compressState.volumeValue === "custom" && compressState.customVolume.trim().length === 0;
  const passwordMissing =
    selectedFormat.encryptable &&
    compressState.encryptEnabled &&
    compressState.password.length === 0;

  const canStart =
    inputPaths.length > 0 &&
    !submitting &&
    !volumeError &&
    !customVolumeMissing &&
    !passwordMissing;

  // 高级设置中非默认生效项计数（折叠时在头行提示「已启用 N 项」）
  const activeAdvancedCount =
    (compressState.format !== ".tar" && compressState.level !== DEFAULT_COMPRESS_LEVEL ? 1 : 0) +
    (selectedFormat.encryptable && compressState.encryptEnabled ? 1 : 0) +
    (compressState.volumeValue !== "none" ? 1 : 0);

  const handleStartCompress = async () => {
    if (!canStart) {
      return;
    }
    setSubmitting(true);
    try {
      const outputPath = await computeCompressOutput(
        inputPaths,
        compressState.format,
        compressState.nameOverride,
        compressState.outDirOverride,
      );
      if (!outputPath) {
        pushToast("error", "无法推导归档输出路径");
        return;
      }

      const args: string[] = ["compress", ...inputPaths, "--output", outputPath];
      if (compressState.format !== ".tar") {
        args.push("--level", String(compressState.level));
      }

      const volumeArg =
        compressState.volumeValue === "none"
          ? ""
          : compressState.volumeValue === "custom"
            ? compressState.customVolume.trim()
            : compressState.volumeValue;
      if (volumeArg) {
        args.push("--volume-size", volumeArg);
      }

      if (selectedFormat.encryptable && compressState.encryptEnabled && compressState.password) {
        args.push("--password", compressState.password);
      }

      const folder = await resolveParentDir(outputPath);
      const started = await launchTask({
        title: displayLeafName(outputPath),
        verb: "压缩",
        summarizeKind: "compress",
        args,
        folder,
        product: outputPath,
        partialArchive: outputPath,
      });
      if (started) {
        // 密码用完即清空，不滞留内存
        setCompressState((prev) => ({ ...prev, password: "" }));
      }
    } finally {
      setSubmitting(false);
    }
  };

  // 空态：跟随全局内容对齐设置
  if (compressState.entries.length === 0) {
    return (
      <EmptyDropHero
        title="拖入文件或文件夹"
        description="支持多选，默认保存在文件旁，同名自动加序号"
        fileLabel="选择文件…"
        folderLabel="选择文件夹…"
        onPickFiles={handleBrowseFiles}
        onPickFolders={handleBrowseFolders}
      />
    );
  }

  const volumeHint =
    compressState.volumeValue === "none"
      ? "只生成 1 个完整压缩包"
      : compressState.volumeValue === "custom"
        ? "支持 KB / MB / GB 或模板名（如 300MB、dvd）"
        : `超过 ${
            defaultTo(VOLUME_PRESETS.find((preset) => preset.value === compressState.volumeValue)?.sizeText, "")
          } 自动切为多卷（.001、.002…）`;

  return (
    <PageContainer size="md">
      {/* 顶栏：左侧完整统计句，右侧独立添加钮（不断句、不跨按钮拼句子） */}
      <div className="flex flex-wrap items-center justify-between gap-2 pt-1 pb-1">
        <span className="text-[13px] text-[var(--muted-foreground)]">
          已选{" "}
          <span className="font-medium text-[var(--foreground)] tabular-nums">
            {compressState.entries.length}
          </span>{" "}
          项 ·{" "}
          <span className="font-mono text-[var(--foreground)] tabular-nums">
            {humanSize(totalBytes)}
          </span>
          {anySizing ? "（计算中…）" : ""}
        </span>
        <FilePickActions
          size="sm"
          fileLabel="添加文件…"
          folderLabel="添加文件夹…"
          onPickFiles={handleBrowseFiles}
          onPickFolders={handleBrowseFolders}
          className="shrink-0"
        />
      </div>

      {/* 单卡片文件清单 */}
      <div className="mt-3">
        <FileListCard
          entries={compressState.entries}
          onRemove={handleRemove}
          onMove={handleMove}
        />
      </div>

      {/* 开放式主参数区：直接铺在画布底色上，仅保留 3 项日常核心设置 */}
      <div className="mt-5 space-y-1">
        <OpenSettingRow label="保存位置" hint="默认为文件旁" alignTop>
          <div className="space-y-1.5">
            <OutputDirField
              value={compressState.outDirOverride}
              onChange={(outDirOverride) =>
                setCompressState((prev) => ({ ...prev, outDirOverride }))
              }
              onPickDir={handleBrowseOutDir}
              defaultDir={defaultTo(storageLoc?.defaultOutDir, "")}
              placeholder="保存到文件旁"
            />
            {storageLoc?.rootFallbackToDesktop && !compressState.outDirOverride.trim() && (
              <p className="text-[11.5px] text-[var(--muted-foreground)]">
                输入为共享或磁盘根目录，默认保存至本机桌面以避免写回根内
              </p>
            )}
            {storageLoc?.hasNetwork &&
              !compressState.outDirOverride.trim() &&
              storageLoc.defaultOutIsNetwork && (
                <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-[color-mix(in_srgb,var(--primary)_26%,var(--border))] bg-[color-mix(in_srgb,var(--primary)_7%,var(--surface))] px-2.5 py-1.5 text-[11.5px] text-[var(--muted-foreground)]">
                  <span className="inline-flex items-center gap-1.5">
                    <Network className="h-3.5 w-3.5 shrink-0 text-[var(--primary)]" />
                    <span>来源位于网络共享，写回本机目录更快且可避开只读权限</span>
                  </span>
                  {storageLoc.desktopDir && (
                    <button
                      type="button"
                      onClick={() =>
                        setCompressState((prev) => ({
                          ...prev,
                          outDirOverride: storageLoc.desktopDir,
                        }))
                      }
                      className="shrink-0 cursor-pointer font-medium text-[var(--primary)] hover:underline"
                    >
                      改到桌面
                    </button>
                  )}
                </div>
              )}
          </div>
        </OpenSettingRow>

        <OpenSettingRow label="新压缩包名字" hint="后缀随格式">
          <div className="flex w-full items-center overflow-hidden rounded-lg border border-[var(--border)] bg-[var(--surface)] transition-colors focus-within:border-[var(--primary)]">
            <input
              type="text"
              value={compressState.nameOverride}
              onChange={(event) =>
                setCompressState((prev) => ({
                  ...prev,
                  nameOverride: event.target.value.replace(/[\r\n]/g, ""),
                }))
              }
              placeholder={defaultBaseName ? `${defaultBaseName}（默认）` : "压缩包名字"}
              aria-label="新压缩包名字"
              className="h-8.5 min-w-0 flex-1 bg-transparent px-3 text-[13px] text-[var(--foreground)] placeholder:text-[var(--muted-foreground)] focus:outline-none"
            />
            <Select<CompressFormat>
              variant="attached"
              align="end"
              mono
              minMenuWidth={112}
              ariaLabel="压缩格式"
              value={compressState.format}
              options={FORMAT_SELECT_OPTIONS}
              onChange={(nextFormat) => {
                const encryptable = Boolean(
                  COMPRESS_FORMATS.find((item) => item.suffix === nextFormat)?.encryptable,
                );
                setCompressState((prev) => ({
                  ...prev,
                  format: nextFormat,
                  encryptEnabled: encryptable ? prev.encryptEnabled : false,
                }));
              }}
            />
          </div>
        </OpenSettingRow>

        <OpenSettingRow label="完成后" hint="任务成功的动作">
          <Select<DonePolicy>
            value={settings.donePolicy}
            options={DONE_POLICY_OPTIONS}
            onChange={setDonePolicy}
            ariaLabel="任务成功后的动作"
            minMenuWidth={172}
            className="w-full max-w-[180px]"
          />
        </OpenSettingRow>
      </div>

      {/* 高级设置折叠卡：默认收起，压缩级别 / 添加密码 / 分卷压缩收拢于此 */}
      <div
        className={cn(
          "mt-3 overflow-hidden rounded-[10px] border border-[var(--border)] transition-colors duration-150",
          compressState.advancedOpen ? "bg-[var(--surface)]" : "bg-transparent",
        )}
      >
        <button
          type="button"
          aria-expanded={compressState.advancedOpen}
          onClick={() =>
            setCompressState((prev) => ({ ...prev, advancedOpen: !prev.advancedOpen }))
          }
          className="flex w-full items-center gap-2 px-3.5 py-2.5 text-left transition-colors duration-120 hover:bg-[var(--surface-hover)]/80"
        >
          <span className="text-[13px] text-[var(--foreground)]">高级设置</span>
          {!compressState.advancedOpen && activeAdvancedCount > 0 && (
            <span className="text-[12px] text-[var(--muted-foreground)]">
              已启用 {activeAdvancedCount} 项
            </span>
          )}
          <span className="flex-1" />
          <ChevronDown
            className={cn(
              "h-3.5 w-3.5 text-[var(--muted-foreground)] transition-transform duration-150",
              compressState.advancedOpen && "rotate-180",
            )}
          />
        </button>

        {compressState.advancedOpen && (
          <div className="space-y-1 border-t border-[var(--border)] px-3.5 pt-1.5 pb-2.5">
            {compressState.format !== ".tar" && (() => {
              const activePreset = resolveLevelPreset(compressState.level);
              return (
                <OpenSettingRow label="压缩级别" hint={activePreset.hint}>
                  <SegmentedControl<CompressLevelTier>
                    ariaLabel="压缩级别"
                    value={activePreset.value}
                    options={COMPRESS_LEVEL_OPTIONS}
                    onChange={(tier) =>
                      setCompressState((prev) => ({
                        ...prev,
                        level: Number(tier),
                      }))
                    }
                  />
                </OpenSettingRow>
              );
            })()}

            {selectedFormat.encryptable && (
              <OpenSettingRow label="添加密码" hint="保护压缩包内容">
                <div className="flex flex-wrap items-center gap-2.5">
                  <Select<"none" | "encrypt">
                    value={compressState.encryptEnabled ? "encrypt" : "none"}
                    options={PASSWORD_MODE_OPTIONS}
                    ariaLabel="添加密码"
                    minMenuWidth={156}
                    className="min-w-[104px]"
                    onChange={(mode) => {
                      const enabled = mode === "encrypt";
                      setCompressState((prev) => ({
                        ...prev,
                        encryptEnabled: enabled,
                        password: enabled ? prev.password : "",
                      }));
                    }}
                  />

                  {compressState.encryptEnabled && (
                    <div className="relative flex min-w-[160px] flex-1 items-center">
                      <input
                        type={showPassword ? "text" : "password"}
                        value={compressState.password}
                        onChange={(event) =>
                          setCompressState((prev) => ({ ...prev, password: event.target.value }))
                        }
                        placeholder="输入密码"
                        aria-label="密码"
                        className="h-8.5 w-full rounded-lg border border-[var(--border)] bg-[var(--surface)] pr-9 pl-3 text-[13px] text-[var(--foreground)] placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none"
                      />
                      <button
                        type="button"
                        onClick={() => setShowPassword((prev) => !prev)}
                        aria-label={showPassword ? "隐藏密码" : "显示密码"}
                        className="absolute right-2 rounded-md p-1 text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]"
                      >
                        {showPassword ? (
                          <EyeOff className="h-3.5 w-3.5" />
                        ) : (
                          <Eye className="h-3.5 w-3.5" />
                        )}
                      </button>
                    </div>
                  )}
                </div>
              </OpenSettingRow>
            )}

            <OpenSettingRow label="分卷压缩" hint="切分成多个小包" alignTop>
              <div>
                <div className="flex flex-wrap items-center gap-2.5">
                  <Select<string>
                    value={compressState.volumeValue}
                    options={VOLUME_SELECT_OPTIONS}
                    ariaLabel="分卷压缩"
                    minMenuWidth={204}
                    className="min-w-[152px]"
                    onChange={(nextVolume) =>
                      setCompressState((prev) => ({
                        ...prev,
                        volumeValue: nextVolume,
                      }))
                    }
                  />

                  {compressState.volumeValue === "custom" && (
                    <input
                      type="text"
                      value={compressState.customVolume}
                      onChange={(event) =>
                        setCompressState((prev) => ({
                          ...prev,
                          customVolume: event.target.value,
                        }))
                      }
                      placeholder="如 300MB / 2GB"
                      aria-label="自定义分卷体积"
                      className="h-8.5 min-w-[130px] flex-1 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 font-mono text-[12.5px] text-[var(--foreground)] placeholder:font-sans placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none"
                    />
                  )}
                </div>

                {volumeError ? (
                  <p className="mt-1 text-[12px] text-[var(--danger)]">{volumeError}</p>
                ) : (
                  <p className="mt-1 text-[12px] text-[var(--muted-foreground)]">{volumeHint}</p>
                )}
              </div>
            </OpenSettingRow>
          </div>
        )}
      </div>

      {/* 主行动行：取消压缩 + 创建压缩包 */}
      <div className="mt-6 flex items-center gap-2.5">
        <Button variant="danger-outline" size="lg" onClick={handleCancelClear}>
          取消压缩
        </Button>
        <Button
          variant="primary"
          size="lg"
          disabled={!canStart}
          onClick={() => void handleStartCompress()}
        >
          {passwordMissing
            ? "请填写密码"
            : customVolumeMissing
              ? "请填写分卷体积"
              : "创建压缩包"}
        </Button>
      </div>
    </PageContainer>
  );
}
