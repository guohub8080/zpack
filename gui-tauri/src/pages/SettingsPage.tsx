import {
  AlignCenter,
  AlignLeft,
  CheckCircle2,
  Copy,
  Cpu,
  RefreshCw,
  XCircle,
} from "lucide-react";
import { useEffect, useState } from "react";
import { Button } from "@/components/ui/Button";
import { FieldRow, SurfaceCard } from "@/components/ui/Card";
import { PageContainer } from "@/components/ui/PageContainer";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { useApp } from "@/context/AppContext";
import { runBriefCommand } from "@/lib/bridge";
import { cn } from "@/lib/cn";
import {
  UI_SCALES,
  type ContentAlign,
  type DonePolicy,
  type MaxConcurrentTasks,
  type ThemeMode,
  type UiScaleKey,
} from "@/types/app";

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
          new Set((parsed.encoders ?? []).map((item) => item.family.toUpperCase())),
        );
        setFfmpegStatus({
          loading: false,
          available: parsed.ffmpeg_available === true,
          ffprobeAvailable: parsed.ffprobe_available === true,
          source: parsed.source ?? "none",
          path: parsed.ffmpeg_path ?? "",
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

  useEffect(() => {
    void probeMediaBackend();
  }, [engineInfo?.path]);

  const handleCopyPath = async () => {
    if (!engineInfo?.path) {
      return;
    }
    try {
      await navigator.clipboard.writeText(engineInfo.path);
      pushToast("success", "已复制引擎路径");
    } catch {
      pushToast("warning", "复制失败，请手动选中复制");
    }
  };

  const engineConnected = Boolean(engineInfo?.path && !engineInfo?.error);

  return (
    <PageContainer size="lg" className="flex flex-col gap-5">
      <SurfaceCard className="overflow-hidden divide-y divide-[var(--border)]">
        <FieldRow label="外观主题" hint="切换界面浅色或深色主题，默认跟随系统设置">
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

        <FieldRow
          label="内容对齐"
          hint="统一所有工具页内容区的水平对齐方式（自动记忆到本地）"
        >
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

        <FieldRow
          label="界面缩放"
          hint="全局等比缩放文字与控件；快捷键 Ctrl / Cmd + + / - / 0（Windows 默认 115%）"
        >
          <SegmentedControl<UiScaleKey>
            value={effectiveScaleKey}
            onChange={setScale}
            options={UI_SCALES.map((item) => ({
              value: item.key,
              label: item.label,
            }))}
          />
        </FieldRow>

        <FieldRow
          label="任务完成后"
          hint="压缩或解压成功后的默认动作（刻录无输出目录，不受此项影响）"
        >
          <SegmentedControl<DonePolicy>
            value={settings.donePolicy}
            onChange={setDonePolicy}
            options={[
              { value: "nothing", label: "什么都不做" },
              { value: "open-folder", label: "打开所在文件夹" },
            ]}
          />
        </FieldRow>

        <FieldRow
          label="并发任务数"
          hint="处理台同时执行的引擎子进程上限；超出时自动排队按序执行"
        >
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
                GUI 壳严格经 CLI stdout JSON 契约驱动引擎子进程
              </p>
            </div>
          </div>

          <Button
            variant="outline"
            size="sm"
            disabled={engineLoading}
            onClick={() => {
              void refreshEngineInfo();
              void probeMediaBackend();
            }}
          >
            <RefreshCw className={cn("h-3.5 w-3.5", engineLoading && "animate-spin")} />
            重新检测
          </Button>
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
                  onClick={() => void handleCopyPath()}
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
                      <span className="ml-2 text-[var(--danger)]">（缺少 ffprobe，媒体体检与部分操作需要同目录配备 ffprobe）</span>
                    )}
                    {ffmpegStatus.hwFamilies.length > 0 && (
                      <span className="ml-2 font-mono text-[11px] text-[var(--muted-foreground)]">
                        GPU: {ffmpegStatus.hwFamilies.join(" / ")}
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
                  未就绪——安装 ffmpeg/ffprobe 到 PATH，或设置环境变量 <code className="font-mono">ZPACK_FFMPEG_DIR</code> 即可启用音视频功能
                </span>
              )}
            </dd>
          </div>
        </dl>
      </SurfaceCard>
    </PageContainer>
  );
}
