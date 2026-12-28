import {
  AlignCenter,
  AlignLeft,
  CheckCircle2,
  Copy,
  Cpu,
  ExternalLink,
  FolderOpen,
  Heart,
  RefreshCw,
  XCircle,
} from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { Button } from "@/components/ui/Button";
import { FieldRow, SurfaceCard } from "@/components/ui/Card";
import { PageContainer } from "@/components/ui/PageContainer";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { useApp } from "@/context/AppContext";
import {
  openExternalUrl,
  openFolderInExplorer,
  resolveDebugDir,
  runBriefCommand,
} from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { formatHwAccelFamilyLabel } from "@/lib/mediaSpec";
import {
  APP_RELEASE_VERSION,
  APP_REPOSITORY_URL,
  OPEN_SOURCE_CREDITS,
  type CreditStackKey,
} from "@/lib/openSourceCredits";
import {
  UI_SCALES,
  type ContentAlign,
  type DonePolicy,
  type MaxConcurrentTasks,
  type ThemeMode,
  type UiScaleKey,
} from "@/types/app";
import { defaultTo } from "es-toolkit/compat";

export function SettingsPage() {
  const {
    settings,
    effectiveScaleKey,
    setTheme,
    setScale,
    setDonePolicy,
    setContentAlign,
    setMaxConcurrentTasks,
    engineInfo,
    engineLoading,
    refreshEngineInfo,
    pushToast,
  } = useApp();

  const [ffmpegStatus, setFfmpegStatus] = useState<{
    loading: boolean;
    available: boolean;
    ffprobeAvailable: boolean;
    source: string;
    path: string;
    hwFamilies: string[];
  }>({
    loading: true,
    available: false,
    ffprobeAvailable: false,
    source: "none",
    path: "",
    hwFamilies: [],
  });

  const probeMediaBackend = async () => {
    setFfmpegStatus((prev) => ({ ...prev, loading: true }));
    try {
      const reply = await runBriefCommand(["media", "hwaccel"]);
      if (reply.exit_code === 0 && reply.data) {
        const parsed = JSON.parse(reply.data) as {
          ffmpeg_available?: boolean;
          ffprobe_available?: boolean;
          source?: string;
          ffmpeg_path?: string;
          encoders?: { family: string }[];
        };
        const hwFamilies = Array.from(
          new Set(
            (defaultTo(parsed.encoders, []))
              .map((item) => item.family)
              .filter((family): family is string => Boolean(family))
              .map((family) => formatHwAccelFamilyLabel(family)),
          ),
        );
        setFfmpegStatus({
          loading: false,
          available: parsed.ffmpeg_available === true,
          ffprobeAvailable: parsed.ffprobe_available === true,
          source: defaultTo(parsed.source, "none"),
          path: defaultTo(parsed.ffmpeg_path, ""),
          hwFamilies,
        });
        return;
      }
    } catch {
      // 忽略探测异常
    }
    setFfmpegStatus({
      loading: false,
      available: false,
      ffprobeAvailable: false,
      source: "none",
      path: "",
      hwFamilies: [],
    });
  };

  const [debugDir, setDebugDir] = useState("");
  const [openingDebugDir, setOpeningDebugDir] = useState(false);

  const loadDebugDir = async () => {
    try {
      const dir = await resolveDebugDir();
      setDebugDir(dir);
    } catch {
      setDebugDir("");
    }
  };

  useEffect(() => {
    void probeMediaBackend();
    void loadDebugDir();
  }, [engineInfo?.path]);

  const handleOpenDebugDir = async () => {
    setOpeningDebugDir(true);
    try {
      const dir = debugDir || (await resolveDebugDir());
      if (!dir) {
        pushToast("warning", "未能定位到 Debug 排障日志目录");
        return;
      }
      setDebugDir(dir);
      await openFolderInExplorer(dir);
    } catch (error) {
      const detail = error instanceof Error ? error.message : String(error);
      pushToast("error", `打开 Debug 文件夹失败：${detail}`);
    } finally {
      setOpeningDebugDir(false);
    }
  };

  const handleCopyText = async (text: string, label: string) => {
    if (!text) {
      return;
    }
    try {
      await navigator.clipboard.writeText(text);
      pushToast("success", `已复制${label}`);
    } catch {
      pushToast("warning", "复制失败，请手动选中复制");
    }
  };

  const [creditFilter, setCreditFilter] = useState<"all" | CreditStackKey>("all");

  const creditCounts = useMemo(() => {
    let rustCount = 0;
    let typescriptCount = 0;
    let nativeCount = 0;
    for (const item of OPEN_SOURCE_CREDITS) {
      if (item.stack === "rust") rustCount += 1;
      else if (item.stack === "typescript") typescriptCount += 1;
      else nativeCount += 1;
    }
    return {
      all: OPEN_SOURCE_CREDITS.length,
      rust: rustCount,
      typescript: typescriptCount,
      native: nativeCount,
    };
  }, []);

  const visibleCredits = useMemo(
    () =>
      creditFilter === "all"
        ? OPEN_SOURCE_CREDITS
        : OPEN_SOURCE_CREDITS.filter((item) => item.stack === creditFilter),
    [creditFilter],
  );

  const handleOpenCreditUrl = async (url: string) => {
    try {
      await openExternalUrl(url);
    } catch (error) {
      const detail = error instanceof Error ? error.message : String(error);
      pushToast("warning", `无法打开外部链接：${detail}`);
    }
  };

  const engineConnected = Boolean(engineInfo?.path && !engineInfo?.error);

  return (
    <PageContainer size="lg" className="flex flex-col gap-5 pb-8">
      <SurfaceCard className="overflow-hidden divide-y divide-[var(--border)]">
        <FieldRow label="外观主题" hint="默认跟随系统">
          <SegmentedControl<ThemeMode>
            value={settings.theme}
            onChange={setTheme}
            options={[
              { value: "system", label: "跟随系统" },
              { value: "light", label: "浅色" },
              { value: "dark", label: "深色" },
            ]}
          />
        </FieldRow>

        <FieldRow label="内容对齐" hint="各工具页水平对齐">
          <SegmentedControl<ContentAlign>
            ariaLabel="内容对齐方式"
            value={settings.contentAlign}
            onChange={setContentAlign}
            options={[
              {
                value: "center",
                label: (
                  <span className="inline-flex items-center gap-1.5">
                    <AlignCenter className="h-3.5 w-3.5" />
                    居中
                  </span>
                ),
              },
              {
                value: "left",
                label: (
                  <span className="inline-flex items-center gap-1.5">
                    <AlignLeft className="h-3.5 w-3.5" />
                    居左
                  </span>
                ),
              },
            ]}
          />
        </FieldRow>

        <FieldRow label="界面缩放" hint="支持 Ctrl / ⌘ + - 0">
          <SegmentedControl<UiScaleKey>
            value={effectiveScaleKey}
            onChange={setScale}
            options={UI_SCALES.map((item) => ({
              value: item.key,
              label: item.label,
            }))}
          />
        </FieldRow>

        <FieldRow label="任务完成后" hint="成功后的默认动作">
          <SegmentedControl<DonePolicy>
            value={settings.donePolicy}
            onChange={setDonePolicy}
            options={[
              { value: "nothing", label: "什么都不做" },
              { value: "open-folder", label: "打开所在文件夹" },
            ]}
          />
        </FieldRow>

        <FieldRow label="并发任务数" hint="超出上限自动排队">
          <SegmentedControl<"1" | "2" | "4">
            ariaLabel="最大并发任务数"
            value={String(settings.maxConcurrentTasks) as "1" | "2" | "4"}
            onChange={(value) => setMaxConcurrentTasks(Number(value) as MaxConcurrentTasks)}
            options={[
              { value: "1", label: "1（单任务）" },
              { value: "2", label: "2（推荐）" },
              { value: "4", label: "4（高并发）" },
            ]}
          />
        </FieldRow>
      </SurfaceCard>

      {/* 引擎状态与诊断卡片 */}
      <SurfaceCard className="p-5">
        <div className="flex items-start justify-between gap-4">
          <div className="flex items-center gap-2.5">
            <div className="flex h-9 w-9 items-center justify-center rounded-xl bg-[var(--surface-hover)] text-[var(--primary)]">
              <Cpu className="h-4.5 w-4.5" />
            </div>
            <div>
              <div className="flex items-center gap-2">
                <h3 className="text-[14px] font-semibold text-[var(--foreground)]">
                  zpack 核心引擎
                </h3>
                {engineConnected ? (
                  <span className="inline-flex items-center gap-1 rounded-full bg-[color-mix(in_srgb,var(--success)_14%,transparent)] px-2 py-0.5 text-[11px] font-medium text-[var(--success)]">
                    <CheckCircle2 className="h-3 w-3" />
                    已连接
                  </span>
                ) : (
                  <span className="inline-flex items-center gap-1 rounded-full bg-[var(--danger-hover)] px-2 py-0.5 text-[11px] font-medium text-[var(--danger)]">
                    <XCircle className="h-3 w-3" />
                    未就绪
                  </span>
                )}
              </div>
              <p className="text-[12px] text-[var(--muted-foreground)]">
                本地引擎与音视频后端状态
              </p>
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            <Button
              variant="outline"
              size="sm"
              disabled={openingDebugDir}
              onClick={() => void handleOpenDebugDir()}
            >
              <FolderOpen className="h-3.5 w-3.5" />
              打开 Debug 文件夹
            </Button>
            <Button
              variant="outline"
              size="sm"
              disabled={engineLoading}
              onClick={() => {
                void refreshEngineInfo();
                void probeMediaBackend();
                void loadDebugDir();
              }}
            >
              <RefreshCw className={cn("h-3.5 w-3.5", engineLoading && "animate-spin")} />
              重新检测
            </Button>
          </div>
        </div>

        <dl className="mt-4 grid gap-3 rounded-xl border border-[var(--border)] bg-[var(--bg)] p-3.5 text-[12.5px]">
          <div className="flex flex-col gap-1 sm:flex-row sm:items-center sm:gap-4">
            <dt className="w-24 shrink-0 text-[var(--muted-foreground)]">引擎版本</dt>
            <dd className="select-text font-mono text-[var(--foreground)]">
              {engineLoading ? "查询中…" : engineInfo?.version || "不可用"}
            </dd>
          </div>
          <div className="flex flex-col gap-1 sm:flex-row sm:items-center sm:gap-4">
            <dt className="w-24 shrink-0 text-[var(--muted-foreground)]">运行平台</dt>
            <dd className="select-text font-mono text-[var(--foreground)]">
              {engineInfo ? `${engineInfo.os} / ${engineInfo.arch}` : "未知"}
            </dd>
          </div>
          <div className="flex flex-col gap-1 sm:flex-row sm:items-start sm:gap-4">
            <dt className="w-24 shrink-0 pt-0.5 text-[var(--muted-foreground)]">引擎路径</dt>
            <dd className="flex min-w-0 flex-1 items-start justify-between gap-2">
              <span className="select-text break-all font-mono text-[12px] text-[var(--foreground)]">
                {engineInfo?.path || engineInfo?.error || "未找到 zpack 二进制"}
              </span>
              {engineInfo?.path && (
                <button
                  type="button"
                  onClick={() => void handleCopyText(defaultTo(engineInfo.path, ""), "引擎路径")}
                  title="复制路径"
                  className="shrink-0 rounded-md p-1 text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]"
                >
                  <Copy className="h-3.5 w-3.5" />
                </button>
              )}
            </dd>
          </div>
          <div className="flex flex-col gap-1 sm:flex-row sm:items-start sm:gap-4">
            <dt className="w-24 shrink-0 pt-0.5 text-[var(--muted-foreground)]">音视频引擎</dt>
            <dd className="min-w-0 flex-1 text-[12px] text-[var(--foreground)]">
              {ffmpegStatus.loading ? (
                <span className="text-[var(--muted-foreground)]">检测中…</span>
              ) : ffmpegStatus.available ? (
                <div className="space-y-0.5">
                  <div>
                    <span className="font-medium text-[var(--success)]">
                      {ffmpegStatus.source === "builtin" ? "已静态内置 FFmpeg" : "已通过本机 FFmpeg 回退就绪"}
                    </span>
                    {!ffmpegStatus.ffprobeAvailable && (
                      <span className="ml-2 text-[var(--danger)]">（缺少 ffprobe）</span>
                    )}
                    {ffmpegStatus.hwFamilies.length > 0 && (
                      <span className="ml-2 text-[11px] text-[var(--muted-foreground)]">
                        硬件加速：{ffmpegStatus.hwFamilies.join(" / ")}
                      </span>
                    )}
                  </div>
                  {ffmpegStatus.path && (
                    <div className="select-text break-all font-mono text-[11px] text-[var(--muted-foreground)]">
                      {ffmpegStatus.path}
                    </div>
                  )}
                </div>
              ) : (
                <span className="text-[var(--muted-foreground)]">
                  未就绪（需内置或配置 <code className="font-mono">ZPACK_FFMPEG_DIR</code>）
                </span>
              )}
            </dd>
          </div>
          <div className="flex flex-col gap-1 sm:flex-row sm:items-start sm:gap-4">
            <dt className="w-24 shrink-0 pt-0.5 text-[var(--muted-foreground)]">排障日志</dt>
            <dd className="flex min-w-0 flex-1 items-start justify-between gap-2">
              <span className="select-text break-all font-mono text-[12px] text-[var(--foreground)]">
                {debugDir || "点击右上角「打开 Debug 文件夹」创建并查看"}
              </span>
              {debugDir && (
                <button
                  type="button"
                  onClick={() => void handleCopyText(debugDir, "Debug 目录路径")}
                  title="复制 Debug 目录路径"
                  className="shrink-0 rounded-md p-1 text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]"
                >
                  <Copy className="h-3.5 w-3.5" />
                </button>
              )}
            </dd>
          </div>
        </dl>
      </SurfaceCard>

      {/* 关于与开源致谢 */}
      <SurfaceCard className="p-5">
        <div className="flex flex-wrap items-start justify-between gap-4">
          <div className="flex items-center gap-2.5">
            <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-[var(--surface-hover)] text-[var(--primary)]">
              <Heart className="h-4.5 w-4.5" />
            </div>
            <div>
              <div className="flex flex-wrap items-center gap-2">
                <h3 className="text-[14px] font-semibold text-[var(--foreground)]">
                  关于 zpack
                </h3>
                <span className="inline-flex items-center rounded-full bg-[var(--surface-hover)] px-2 py-0.5 font-mono text-[11px] font-medium text-[var(--muted-foreground)]">
                  v{APP_RELEASE_VERSION}
                </span>
              </div>
              <p className="text-[12px] text-[var(--muted-foreground)]">
                单文件、离线本地的压缩、文档、媒体、字体与加密工具箱 · 谨向以下开源项目致敬
              </p>
            </div>
          </div>

          <Button
            variant="outline"
            size="sm"
            onClick={() => void handleOpenCreditUrl(APP_REPOSITORY_URL)}
          >
            <ExternalLink className="h-3.5 w-3.5" />
            项目仓库
          </Button>
        </div>

        <div className="mt-4 flex flex-wrap items-center gap-2">
          <SegmentedControl<"all" | CreditStackKey>
            ariaLabel="开源依赖技术栈筛选"
            value={creditFilter}
            onChange={setCreditFilter}
            options={[
              { value: "all", label: `全部 (${creditCounts.all})` },
              { value: "rust", label: `Rust 端 (${creditCounts.rust})` },
              { value: "typescript", label: `TypeScript 端 (${creditCounts.typescript})` },
              { value: "native", label: `内置引擎与模型 (${creditCounts.native})` },
            ]}
          />
        </div>

        <div className="mt-3 grid grid-cols-1 gap-2 sm:grid-cols-2">
          {visibleCredits.map((credit) => {
            const stackLabel =
              credit.stack === "rust"
                ? "Rust"
                : credit.stack === "typescript"
                  ? "TypeScript"
                  : "原生 / 模型";
            return (
              <div
                key={`${credit.stack}:${credit.name}`}
                className="flex flex-col items-start rounded-xl border border-[var(--border)] bg-[var(--bg)] px-3.5 py-2.5 text-left"
              >
                <div className="flex w-full items-center justify-between gap-2">
                  <span className="truncate text-[12.5px] font-semibold text-[var(--foreground)]">
                    {credit.name}
                  </span>
                  <div className="flex shrink-0 items-center gap-1.5">
                    {creditFilter === "all" && (
                      <span className="rounded bg-[var(--surface-hover)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--muted-foreground)]">
                        {stackLabel}
                      </span>
                    )}
                    <span className="rounded border border-[var(--border)] bg-[var(--surface)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--muted-foreground)]">
                      {credit.license}
                    </span>
                  </div>
                </div>
                {credit.packages && (
                  <div className="mt-0.5 w-full truncate font-mono text-[10.5px] text-[var(--muted-foreground)]/80">
                    {credit.packages}
                  </div>
                )}
                <p className="mt-1 text-[11.5px] leading-relaxed text-[var(--muted-foreground)]">
                  {credit.role}
                </p>
              </div>
            );
          })}
        </div>
      </SurfaceCard>
    </PageContainer>
  );
}
