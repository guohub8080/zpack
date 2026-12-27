import {
  Eye,
  EyeOff,
  FolderOutput,
  Loader2,
  Lock,
  Network,
  RefreshCw,
  TriangleAlert,
} from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { ArtIcon } from "@/components/ui/ArtIcon";
import { Button } from "@/components/ui/Button";
import { FieldRow, SurfaceCard } from "@/components/ui/Card";
import { FilePickActions } from "@/components/ui/FilePickActions";
import { PageContainer } from "@/components/ui/PageContainer";
import { EmptyDropHero, OutputDirField } from "@/components/ui/SettingRow";
import { useApp } from "@/context/AppContext";
import {
  countArchiveVolumes,
  inspectStorageLocation,
  measurePaths,
  pickFiles,
  resolveParentDir,
  runBriefCommand,
  type StorageLocationInfo,
} from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { displayLeafName, humanSize } from "@/lib/format";
import type { ExtractInspect } from "@/types/app";
import { isNull, isNumber, isString } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

export function ExtractPage() {
  const { extractState, setExtractState, launchTask } = useApp();
  const [showPassword, setShowPassword] = useState(false);
  const [storageLoc, setStorageLoc] = useState<StorageLocationInfo | null>(null);
  const [submitting, setSubmitting] = useState(false);

  const inspectArchive = useCallback(
    async (archivePath: string) => {
      if (!archivePath) {
        return;
      }
      setExtractState((prev) => ({
        ...prev,
        archivePath,
        inspecting: true,
        inspect: null,
      }));

      const infos = await measurePaths([archivePath], false);
      const firstInfo = infos[0];
      if (firstInfo && !firstInfo.exists && firstInfo.error) {
        setExtractState((prev) =>
          prev.archivePath === archivePath
            ? {
                ...prev,
                archiveSize: null,
                inspecting: false,
                inspect: {
                  format: "",
                  fileCount: 0,
                  totalBytes: 0,
                  encrypted: false,
                  volumes: 1,
                  error: defaultTo(firstInfo.error, "路径无法读取"),
                },
              }
            : prev,
        );
        return;
      }

      const resolvedArchivePath = firstInfo?.path || archivePath;
      const volumes = await countArchiveVolumes(resolvedArchivePath);
      const archiveSize = defaultTo(firstInfo?.size, null);

      try {
        const reply = await runBriefCommand(["info", resolvedArchivePath]);
        let inspect: ExtractInspect;
        if (reply.exit_code !== 0) {
          inspect = {
            format: "",
            fileCount: 0,
            totalBytes: 0,
            encrypted: false,
            volumes,
            error: reply.error_info || "预览不可用",
          };
        } else {
          const parsed = reply.data ? (JSON.parse(reply.data) as Record<string, unknown>) : null;
          if (parsed && isString(parsed.format)) {
            inspect = {
              format: parsed.format,
              fileCount: isNumber(parsed.file_count) ? parsed.file_count : 0,
              totalBytes:
                isNumber(parsed.total_uncompressed) ? parsed.total_uncompressed : 0,
              encrypted: parsed.encrypted === true,
              volumes,
              error: "",
            };
          } else {
            inspect = {
              format: "",
              fileCount: 0,
              totalBytes: 0,
              encrypted: false,
              volumes,
              error: "无法识别的归档",
            };
          }
        }
        setExtractState((prev) =>
          prev.archivePath === archivePath || prev.archivePath === resolvedArchivePath
            ? { ...prev, archivePath: resolvedArchivePath, archiveSize, inspecting: false, inspect }
            : prev,
        );
      } catch (error) {
        setExtractState((prev) =>
          prev.archivePath === archivePath || prev.archivePath === resolvedArchivePath
            ? {
                ...prev,
                archivePath: resolvedArchivePath,
                archiveSize,
                inspecting: false,
                inspect: {
                  format: "",
                  fileCount: 0,
                  totalBytes: 0,
                  encrypted: false,
                  volumes,
                  error: String(error),
                },
              }
            : prev,
        );
      }
    },
    [setExtractState],
  );

  // 探测归档是否位于 SMB / 网络共享，用于提示切回本机解压目录提速并避开只读共享
  useEffect(() => {
    if (!extractState.archivePath) {
      setStorageLoc(null);
      return;
    }
    let cancelled = false;
    void inspectStorageLocation([extractState.archivePath]).then((info) => {
      if (!cancelled) {
        setStorageLoc(info);
      }
    });
    return () => {
      cancelled = true;
    };
  }, [extractState.archivePath]);

  // 拖入新文件由外壳写入 archivePath 但尚未 inspect 时自动触发体检
  useEffect(() => {
    if (extractState.archivePath && !extractState.inspect && !extractState.inspecting) {
      void inspectArchive(extractState.archivePath);
    }
  }, [extractState.archivePath, extractState.inspect, extractState.inspecting, inspectArchive]);

  const handleChooseArchive = async () => {
    const picked = await pickFiles({ title: "选择归档文件", multiple: false, directory: false });
    if (picked.length > 0) {
      void inspectArchive(picked[0]);
    }
  };

  const handleChooseOutDir = async () => {
    const picked = await pickFiles({ title: "选择解压目录", multiple: false, directory: true });
    if (picked.length > 0) {
      setExtractState((prev) => ({ ...prev, outDir: picked[0] }));
    }
  };

  const handleReset = () => {
    setExtractState({
      archivePath: "",
      archiveSize: null,
      inspecting: false,
      inspect: null,
      outDir: "",
      password: "",
    });
  };

  const handleStartExtract = async () => {
    if (!extractState.archivePath || submitting) {
      return;
    }
    setSubmitting(true);
    try {
      const cleanedOutDir = extractState.outDir.replace(/[\r\n]/g, "").trim();
      const args = ["extract", extractState.archivePath];
      let workingDir: string | null = null;
      let folder: string;

      if (cleanedOutDir) {
        args.push("--output", cleanedOutDir);
        folder = cleanedOutDir;
      } else {
        folder = await resolveParentDir(extractState.archivePath);
        workingDir = folder;
      }

      if (extractState.password) {
        args.push("--password", extractState.password);
      }

      const started = await launchTask({
        title: `解压 ${displayLeafName(extractState.archivePath)}`,
        verb: "解压",
        summarizeKind: "extract",
        args,
        workingDir,
        folder,
      });
      if (started) {
        setExtractState((prev) => ({ ...prev, password: "" }));
      }
    } finally {
      setSubmitting(false);
    }
  };

  if (!extractState.archivePath) {
    return (
      <EmptyDropHero
        title="拖入归档文件开始解压"
        description="魔数自动识别 ZIP / 7Z / RAR / TAR 系 / ISO / CAB / WIM / ASAR / AR 及分卷集"
        fileLabel="选择归档…"
        onPickFiles={handleChooseArchive}
      />
    );
  }

  const inspect = extractState.inspect;
  const isEncrypted = Boolean(
    inspect &&
      (inspect.encrypted ||
        inspect.error.includes("加密") ||
        inspect.error.includes("密码")),
  );
  const isExtractableWithoutListing = Boolean(
    inspect && (isEncrypted || inspect.error.includes("没有内容清单")),
  );
  const hasFatalArchiveError = Boolean(inspect?.error && !isExtractableWithoutListing);
  const showPasswordField = isEncrypted || extractState.password.length > 0;

  const inspectSummaryText = (() => {
    if (!inspect) {
      return "";
    }
    if (inspect.error) {
      return isEncrypted ? `${inspect.error}（请在下方输入密码后解压）` : inspect.error;
    }
    const parts = [
      inspect.format.toUpperCase(),
      `${inspect.fileCount} 个文件`,
      `解压后 ${humanSize(inspect.totalBytes)}`,
    ];
    if (inspect.volumes > 1) {
      parts.push(`共 ${inspect.volumes} 卷`);
    }
    if (inspect.encrypted) {
      parts.push("已加密");
    }
    return parts.join(" · ");
  })();

  return (
    <PageContainer size="lg" className="flex flex-col gap-5">
      {/* 归档主体与实时体检卡 */}
      <SurfaceCard className="p-4.5">
        <div className="flex items-start gap-3.5">
          <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-xl bg-[var(--surface-hover)]/70">
            <ArtIcon kind="file" className="h-6 w-6" />
          </div>
          <div className="min-w-0 flex-1">
            <div className="flex items-center gap-2">
              <h3 className="truncate text-[14px] font-semibold text-[var(--foreground)]">
                {displayLeafName(extractState.archivePath)}
              </h3>
              {inspect && inspect.volumes > 1 ? (
                <span className="rounded-md bg-[var(--surface-hover)] px-2 py-0.5 font-mono text-[11px] text-[var(--muted-foreground)]">
                  共 {inspect.volumes} 卷
                </span>
              ) : !isNull(extractState.archiveSize) ? (
                <span className="rounded-md bg-[var(--surface-hover)] px-2 py-0.5 font-mono text-[11px] tabular-nums text-[var(--muted-foreground)]">
                  {humanSize(extractState.archiveSize)}
                </span>
              ) : null}
            </div>
            <div className="mt-1 select-text break-all font-mono text-[12px] text-[var(--muted-foreground)]">
              {extractState.archivePath}
            </div>
          </div>
          <div className="flex shrink-0 items-center gap-1.5">
            <Button
              variant="outline"
              size="sm"
              onClick={() => void inspectArchive(extractState.archivePath)}
              disabled={extractState.inspecting}
              title="重新体检"
            >
              <RefreshCw
                className={cn("h-3.5 w-3.5", extractState.inspecting && "animate-spin")}
              />
            </Button>
            <FilePickActions
              size="sm"
              fileLabel="更换归档…"
              onPickFiles={handleChooseArchive}
            />
          </div>
        </div>

        {/* 体检状态条 */}
        <div className="mt-3.5 flex items-center gap-2 rounded-lg border border-[var(--border)] bg-[var(--surface-hover)]/60 px-3 py-2 text-[12.5px]">
          {extractState.inspecting ? (
            <>
              <Loader2 className="h-3.5 w-3.5 animate-spin text-[var(--primary)]" />
              <span className="text-[var(--muted-foreground)]">正在调用引擎识别归档内容…</span>
            </>
          ) : inspect?.error ? (
            <>
              <TriangleAlert
                className={cn(
                  "h-3.5 w-3.5 shrink-0",
                  hasFatalArchiveError ? "text-[var(--danger)]" : "text-[var(--warning)]",
                )}
              />
              <span
                className={
                  hasFatalArchiveError ? "text-[var(--danger)]" : "text-[var(--muted-foreground)]"
                }
              >
                {inspectSummaryText}
              </span>
            </>
          ) : inspect ? (
            <>
              <ArtIcon kind="done" className="h-3.5 w-3.5" />
              <span className="font-medium text-[var(--foreground)]">{inspectSummaryText}</span>
            </>
          ) : null}
        </div>
      </SurfaceCard>

      {/* 解压选项卡片（贯穿式细线分隔） */}
      <SurfaceCard className="overflow-hidden divide-y divide-[var(--border)]">
        <FieldRow
          label="解压位置"
          hint="留空走智能解压：单根目录直接落在归档旁，散装文件自动新建同名目录"
        >
          <div className="space-y-1.5">
            <OutputDirField
              value={extractState.outDir}
              onChange={(outDir) => setExtractState((prev) => ({ ...prev, outDir }))}
              onPickDir={handleChooseOutDir}
              defaultDir={defaultTo(storageLoc?.defaultOutDir, "")}
              placeholder="默认智能解压到归档同级目录"
            />
            {storageLoc?.hasNetwork &&
              !extractState.outDir.trim() &&
              storageLoc.defaultOutIsNetwork && (
                <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-[color-mix(in_srgb,var(--primary)_26%,var(--border))] bg-[color-mix(in_srgb,var(--primary)_7%,var(--surface))] px-2.5 py-1.5 text-[11.5px] text-[var(--muted-foreground)]">
                  <span className="inline-flex items-center gap-1.5">
                    <Network className="h-3.5 w-3.5 shrink-0 text-[var(--primary)]" />
                    <span>归档位于网络共享，解压到本机目录可大幅提速并避开只读权限</span>
                  </span>
                  {storageLoc.desktopDir && (
                    <button
                      type="button"
                      onClick={() =>
                        setExtractState((prev) => ({ ...prev, outDir: storageLoc.desktopDir }))
                      }
                      className="shrink-0 cursor-pointer font-medium text-[var(--primary)] hover:underline"
                    >
                      解压到桌面
                    </button>
                  )}
                </div>
              )}
          </div>
        </FieldRow>

        {showPasswordField && (
          <FieldRow label="解压密码" hint="此归档已加密，请输入密码">
            <div className="relative flex items-center sm:max-w-xs">
              <Lock className="pointer-events-none absolute left-3 h-3.5 w-3.5 text-[var(--warning)]" />
              <input
                type={showPassword ? "text" : "password"}
                value={extractState.password}
                onChange={(event) =>
                  setExtractState((prev) => ({ ...prev, password: event.target.value }))
                }
                placeholder="输入解压密码"
                className="h-8.5 w-full rounded-lg border border-[color-mix(in_srgb,var(--warning)_60%,var(--border))] bg-[var(--surface)] pr-9 pl-8.5 text-[13px] text-[var(--foreground)] placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none"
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
          </FieldRow>
        )}
      </SurfaceCard>

      {/* 底部操作条（与全站左侧成对主行动行统一） */}
      <div className="flex items-center gap-2.5 pt-1">
        <Button variant="danger-outline" size="lg" onClick={handleReset}>
          取消
        </Button>
        <Button
          variant="primary"
          size="lg"
          disabled={submitting || extractState.inspecting || hasFatalArchiveError}
          onClick={() => void handleStartExtract()}
        >
          <FolderOutput className="h-4 w-4" />
          开始解压
        </Button>
      </div>
    </PageContainer>
  );
}
