import { Progress as BaseProgress } from "@base-ui/react/progress";
import {
  ChevronDown,
  Copy,
  FolderOpen,
  RotateCw,
  Trash2,
} from "lucide-react";
import { useEffect, useState } from "react";
import { Button } from "@/components/ui/Button";
import { SurfaceCard } from "@/components/ui/Card";
import { PageContainer } from "@/components/ui/PageContainer";
import { EmptyDropHero } from "@/components/ui/SettingRow";
import { useApp } from "@/context/AppContext";
import { openFolderInExplorer, revealPathInExplorer } from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { humanDuration } from "@/lib/format";
import type { TaskItem, TaskStatus } from "@/types/app";
import { isNull, isNumber, isUndefined } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

const RING_RADIUS = 8.75;
const RING_CIRCUMFERENCE = 2 * Math.PI * RING_RADIUS;

/**
 * 双层同心圆状态徽章：
 * 外层柔和光晕环 + 内层带微高光的实心圆章（运行态为实时弧形进度环），替代原先粗糙的大号单线图标方块。
 */
function TaskStatusEmblem({
  status,
  percent,
}: {
  status: TaskStatus;
  percent: number | null;
}) {
  if (status === "running") {
    const dashOffset =
      !isNull(percent)
        ? RING_CIRCUMFERENCE * (1 - Math.max(0.06, Math.min(1, percent / 100)))
        : undefined;
    return (
      <div
        aria-hidden="true"
        className="mt-0.5 flex size-8.5 shrink-0 items-center justify-center rounded-full bg-[color-mix(in_srgb,var(--primary)_11%,transparent)] text-[var(--primary)]"
      >
        <svg viewBox="0 0 24 24" fill="none" className="size-6">
          <circle
            cx="12"
            cy="12"
            r={RING_RADIUS}
            stroke="currentColor"
            strokeOpacity="0.2"
            strokeWidth="2.15"
          />
          {!isUndefined(dashOffset) ? (
            <>
              <circle
                cx="12"
                cy="12"
                r={RING_RADIUS}
                stroke="currentColor"
                strokeWidth="2.15"
                strokeLinecap="round"
                strokeDasharray={RING_CIRCUMFERENCE}
                strokeDashoffset={dashOffset}
                className="origin-center -rotate-90 transition-[stroke-dashoffset] duration-300 ease-out"
              />
              <circle
                cx="12"
                cy="12"
                r="2.3"
                fill="currentColor"
                className="animate-pulse"
              />
            </>
          ) : (
            <>
              <circle
                cx="12"
                cy="12"
                r={RING_RADIUS}
                stroke="currentColor"
                strokeWidth="2.15"
                strokeLinecap="round"
                strokeDasharray="17 40"
                className="origin-center animate-spin"
              />
              <circle cx="12" cy="12" r="2.1" fill="currentColor" fillOpacity="0.7" />
            </>
          )}
        </svg>
      </div>
    );
  }

  if (status === "done") {
    return (
      <div
        aria-hidden="true"
        className="mt-0.5 flex size-8.5 shrink-0 items-center justify-center rounded-full bg-[color-mix(in_srgb,var(--success)_13%,transparent)]"
      >
        <span className="flex size-5.5 items-center justify-center rounded-full bg-[var(--success)] text-white shadow-[0_1px_2px_rgba(16,185,129,0.28),inset_0_1px_0_rgba(255,255,255,0.28)]">
          <svg viewBox="0 0 12 12" fill="none" className="size-3">
            <path
              d="M2.65 6.2L4.95 8.5L9.35 3.75"
              stroke="currentColor"
              strokeWidth="1.85"
              strokeLinecap="round"
              strokeLinejoin="round"
            />
          </svg>
        </span>
      </div>
    );
  }

  if (status === "failed") {
    return (
      <div
        aria-hidden="true"
        className="mt-0.5 flex size-8.5 shrink-0 items-center justify-center rounded-full bg-[color-mix(in_srgb,var(--danger)_13%,transparent)]"
      >
        <span className="flex size-5.5 items-center justify-center rounded-full bg-[var(--danger)] text-white shadow-[0_1px_2px_rgba(220,38,38,0.26),inset_0_1px_0_rgba(255,255,255,0.26)]">
          <svg viewBox="0 0 12 12" fill="none" className="size-3">
            <path
              d="M6 3.35V6.45"
              stroke="currentColor"
              strokeWidth="1.85"
              strokeLinecap="round"
            />
            <circle cx="6" cy="8.75" r="0.9" fill="currentColor" />
          </svg>
        </span>
      </div>
    );
  }

  if (status === "queued") {
    return (
      <div
        aria-hidden="true"
        className="mt-0.5 flex size-8.5 shrink-0 items-center justify-center rounded-full bg-[var(--rail)]"
      >
        <span className="flex size-5.5 items-center justify-center rounded-full border border-[var(--border-strong)] bg-[var(--surface)] text-[var(--muted-foreground)] shadow-2xs">
          <svg viewBox="0 0 12 12" fill="none" className="size-3">
            <path
              d="M6 3.5V6L7.65 7.05"
              stroke="currentColor"
              strokeWidth="1.5"
              strokeLinecap="round"
              strokeLinejoin="round"
            />
          </svg>
        </span>
      </div>
    );
  }

  return (
    <div
      aria-hidden="true"
      className="mt-0.5 flex size-8.5 shrink-0 items-center justify-center rounded-full bg-[var(--rail)]/85"
    >
      <span className="flex size-5.5 items-center justify-center rounded-full border border-[var(--border-strong)] bg-[var(--surface-hover)] text-[var(--muted-foreground)]">
        <svg viewBox="0 0 12 12" fill="none" className="size-3">
          <path
            d="M3.75 6H8.25"
            stroke="currentColor"
            strokeWidth="1.75"
            strokeLinecap="round"
          />
        </svg>
      </span>
    </div>
  );
}

function statusCardConfig(status: TaskStatus): {
  bodyClass: string;
  cardClass: string;
} {
  switch (status) {
    case "running":
      return {
        bodyClass: "bg-[color-mix(in_srgb,var(--primary)_3.5%,var(--surface))]",
        cardClass: "border-[color-mix(in_srgb,var(--primary)_38%,var(--border))]",
      };
    case "failed":
      return {
        bodyClass: "bg-[color-mix(in_srgb,var(--danger)_3%,var(--surface))]",
        cardClass: "border-[color-mix(in_srgb,var(--danger)_36%,var(--border))]",
      };
    case "cancelled":
      return {
        bodyClass: "",
        cardClass: "border-[var(--border)] opacity-90",
      };
    default:
      return {
        bodyClass: "",
        cardClass: "border-[var(--border)]",
      };
  }
}

/** 提取单行紧凑时间码（`YYYY-MM-DD HH:MM:SS` -> `HH:MM:SS`），悬停仍可看完整日期，彻底杜绝时间戳折行 */
function formatCompactLogTime(rawTime: string): string {
  return rawTime.trim().replace(/^\d{4}-\d{2}-\d{2}\s+/, "");
}

function formatSubtitle(task: TaskItem): string {
  if (task.status === "running") {
    const detail = task.detail.trim() || "正在处理…";
    return detail.startsWith(task.verb) ? detail : `${task.verb} · ${detail}`;
  }
  if (task.status === "queued") {
    return `${task.verb} · 排队等待前序任务`;
  }
  if (task.status === "cancelled") {
    return `${task.verb} · 已取消`;
  }
  if (task.status === "failed") {
    const reason = (defaultTo(task.result, "")).trim() || "执行出错";
    return reason.startsWith(task.verb) ? reason : `${task.verb}失败 · ${reason}`;
  }
  const summary = (defaultTo(task.result, "")).trim() || "已完成";
  return summary.startsWith(task.verb) ? summary : `${task.verb} · ${summary}`;
}

function TaskCard({ task, nowMs }: { task: TaskItem; nowMs: number }) {
  const { cancelTask, removeTask, launchTask, pushToast } = useApp();
  const [logsExpanded, setLogsExpanded] = useState(task.status === "failed");

  useEffect(() => {
    if (task.status === "failed") {
      setLogsExpanded(true);
    }
  }, [task.status]);

  const handleRetry = async () => {
    if (!task.retryArgs || task.retryArgs.length === 0) {
      return;
    }
    await launchTask({
      title: task.title,
      verb: task.verb,
      summarizeKind: task.summarizeKind,
      summaryHint: task.summaryHint,
      args: task.retryArgs,
      workingDir: defaultTo(task.retryWorkingDir, task.folder),
      folder: task.folder,
      product: task.product,
      openAfterOverride: task.openAfter,
      navigateToTasks: false,
    });
  };

  const handleLocateOutput = async () => {
    try {
      if (task.product) {
        await revealPathInExplorer(task.product);
      } else if (task.folder) {
        await openFolderInExplorer(task.folder);
      }
    } catch (error) {
      pushToast("error", String(error));
    }
  };

  const handleCopyLogs = async () => {
    try {
      const text = task.logs
        .map((line) => (line.time ? `[${line.time}] ${line.message}` : line.message))
        .join("\n");
      await navigator.clipboard.writeText(text);
      pushToast("success", "已复制引擎日志");
    } catch {
      pushToast("error", "复制日志失败");
    }
  };

  const { bodyClass, cardClass } = statusCardConfig(task.status);
  const isRunningOrQueued = task.status === "running" || task.status === "queued";
  const hasOutputLocation = Boolean(task.product || task.folder);
  const clampedPercent =
    isNumber(task.percent) && Number.isFinite(task.percent)
      ? Math.max(0, Math.min(100, task.percent))
      : null;
  const liveRunningSec =
    task.status === "running" && task.startedAt > 0
      ? Math.max(0, (nowMs - task.startedAt) / 1000)
      : null;

  return (
    <SurfaceCard className={cn("overflow-hidden", cardClass)}>
      <article aria-label={task.title}>
        {/* 上区：纯粹的信息展示（标题单行、摘要单行、运行态独立全宽进度条） */}
        <div className={cn("p-4", bodyClass)}>
          <div className="flex items-start justify-between gap-3">
            <div className="flex min-w-0 items-start gap-3">
              <TaskStatusEmblem status={task.status} percent={clampedPercent} />

              <div className="min-w-0">
                <h3
                  title={task.title}
                  className="truncate text-[14px] font-semibold text-[var(--foreground)]"
                >
                  {task.title}
                </h3>
                <p
                  className={cn(
                    "mt-0.5 text-[12.5px] leading-snug break-words select-text",
                    task.status === "failed"
                      ? "text-[var(--danger)]"
                      : "text-[var(--muted-foreground)]",
                  )}
                >
                  {formatSubtitle(task)}
                </p>
              </div>
            </div>

            {task.status === "running" ? (
              <div className="flex shrink-0 items-baseline gap-2 pt-0.5 text-right text-[12.5px] tabular-nums">
                {!isNull(clampedPercent) && (
                  <span className="font-semibold text-[var(--primary)]">
                    {clampedPercent.toFixed(1)}%
                  </span>
                )}
                {!isNull(liveRunningSec) && liveRunningSec >= 0.5 && (
                  <span className="text-[12px] text-[var(--muted-foreground)]">
                    {!isNull(clampedPercent)
                      ? `已用 ${humanDuration(liveRunningSec)}`
                      : humanDuration(liveRunningSec)}
                  </span>
                )}
              </div>
            ) : !isNull(task.elapsedSeconds) ? (
              <span className="shrink-0 pt-0.5 text-[12px] text-[var(--muted-foreground)] tabular-nums">
                {humanDuration(task.elapsedSeconds)}
              </span>
            ) : null}
          </div>

          {task.status === "running" && (
            <BaseProgress.Root
              value={clampedPercent}
              aria-label={`${task.title} 处理进度`}
              className="mt-3.5 w-full"
            >
              <BaseProgress.Track className="relative h-1.5 w-full overflow-hidden rounded-full bg-[var(--rail)]">
                <BaseProgress.Indicator className="h-full rounded-full bg-[var(--primary)] transition-[width] duration-300 ease-out data-[indeterminate]:w-1/3 data-[indeterminate]:animate-indeterminate" />
              </BaseProgress.Track>
            </BaseProgress.Root>
          )}
        </div>

        {/* 下区：浅灰底操作栏（与上方白色主体拉开层次，避免满屏白框堆白底；p-2 四边恒为 8px） */}
        <div className="flex flex-wrap items-center justify-between gap-2 border-t border-[var(--border)] bg-[var(--surface-hover)]/85 p-2 dark:bg-[color-mix(in_srgb,var(--bg)_58%,var(--surface))]">
          <div className="flex items-center gap-1">
            {task.logs.length > 0 ? (
              <>
                <Button
                  variant="ghost"
                  size="sm"
                  aria-expanded={logsExpanded}
                  onClick={() => setLogsExpanded((prev) => !prev)}
                  className={cn(
                    logsExpanded
                      ? "bg-[color-mix(in_srgb,var(--primary)_12%,transparent)] text-[var(--primary)] hover:bg-[color-mix(in_srgb,var(--primary)_16%,transparent)] hover:text-[var(--primary)]"
                      : "hover:bg-[var(--rail-hover)]",
                  )}
                >
                  <span>引擎日志</span>
                  <ChevronDown
                    className={cn(
                      "size-3.5 transition-transform duration-150",
                      logsExpanded && "rotate-180",
                    )}
                  />
                </Button>
                {logsExpanded && (
                  <Button
                    variant="ghost"
                    size="sm"
                    onClick={() => void handleCopyLogs()}
                    className="hover:bg-[var(--rail-hover)]"
                  >
                    <Copy className="size-3.5" />
                    复制日志
                  </Button>
                )}
              </>
            ) : (
              <span className="px-2.5 text-[12px] text-[var(--muted-foreground)]/70">
                暂无日志
              </span>
            )}
          </div>

          <div className="flex items-center gap-1.5">
            {!isRunningOrQueued && (
              <Button
                variant="ghost"
                size="sm"
                onClick={() => removeTask(task.id)}
                className="hover:bg-[var(--danger-hover)] hover:text-[var(--danger)]"
              >
                移除
              </Button>
            )}

            {isRunningOrQueued && (
              <Button
                variant="danger-outline"
                size="sm"
                onClick={() => void cancelTask(task.id)}
              >
                {task.status === "queued" ? "移出队列" : "取消"}
              </Button>
            )}

            {(task.status === "failed" || task.status === "cancelled") &&
              task.retryArgs &&
              task.retryArgs.length > 0 && (
                <Button variant="primary" size="sm" onClick={() => void handleRetry()}>
                  <RotateCw className="size-3.5" />
                  重试
                </Button>
              )}

            {task.status === "done" && hasOutputLocation && (
              <Button
                variant="primary"
                size="sm"
                title={defaultTo(defaultTo(task.product, task.folder), undefined)}
                onClick={() => void handleLocateOutput()}
              >
                <FolderOpen className="size-3.5" />
                {task.product ? "打开位置" : "打开目录"}
              </Button>
            )}
          </div>
        </div>

        {/* 贯穿式下沉灰底日志区（时间列单行不折行，长路径仅在消息列内断行） */}
        {logsExpanded && task.logs.length > 0 && (
          <div className="max-h-56 space-y-1 overflow-y-auto border-t border-[var(--border)] bg-[var(--rail)]/90 px-4 py-3 text-[12px] leading-relaxed tabular-nums select-text dark:bg-[#12171f]">
            {task.logs.map((entry, idx) => (
              <div key={idx} className="flex items-baseline gap-3">
                {entry.time && (
                  <span
                    title={entry.time}
                    className="shrink-0 whitespace-nowrap text-[var(--muted-foreground)]/75 select-none"
                  >
                    {formatCompactLogTime(entry.time)}
                  </span>
                )}
                <span
                  className={cn(
                    "min-w-0 flex-1 break-all",
                    entry.tone === "success"
                      ? "font-medium text-[var(--success)]"
                      : entry.tone === "error"
                        ? "text-[var(--danger)]"
                        : "text-[var(--foreground)]/90",
                  )}
                >
                  {entry.message}
                </span>
              </div>
            ))}
          </div>
        )}
      </article>
    </SurfaceCard>
  );
}

export function TasksPage() {
  const { tasks, runningCount, finishedCount, clearFinishedTasks, setActivePage } = useApp();
  const [nowMs, setNowMs] = useState(() => Date.now());

  useEffect(() => {
    if (runningCount <= 0) {
      return;
    }
    setNowMs(Date.now());
    const timer = window.setInterval(() => setNowMs(Date.now()), 500);
    return () => window.clearInterval(timer);
  }, [runningCount]);

  if (tasks.length === 0) {
    return (
      <EmptyDropHero
        title="当前没有正在运行或已完成的任务"
        description="从压缩台、解压台、PDF、Office 或音视频工具发起操作后，实时进度与引擎日志会汇总到这里"
        actions={
          <Button variant="pill-outline" size="md" onClick={() => setActivePage("compress")}>
            前往压缩台
          </Button>
        }
      />
    );
  }

  return (
    <PageContainer size="lg" className="flex flex-col gap-3.5">
      <div className="flex items-center justify-between gap-3">
        <div className="flex items-center gap-2 text-[13px] text-[var(--muted-foreground)]">
          <span>
            共{" "}
            <span className="font-semibold text-[var(--foreground)] tabular-nums">
              {tasks.length}
            </span>{" "}
            项任务
          </span>
          {runningCount > 0 && (
            <span className="text-[var(--primary)] tabular-nums">
              · {runningCount} 项进行中
            </span>
          )}
        </div>

        {finishedCount > 0 && (
          <Button variant="ghost" size="sm" onClick={clearFinishedTasks}>
            <Trash2 className="size-3.5" />
            清空已结束
          </Button>
        )}
      </div>

      <div className="flex flex-col gap-3">
        {tasks.map((task) => (
          <TaskCard key={task.id} task={task} nowMs={nowMs} />
        ))}
      </div>
    </PageContainer>
  );
}
