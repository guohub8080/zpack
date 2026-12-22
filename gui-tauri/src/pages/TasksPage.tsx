import {
  Ban,
  ChevronDown,
  ChevronRight,
  Clock,
  Copy,
  FolderOpen,
  Loader2,
  RotateCw,
  Search,
  Terminal,
  Trash2,
  X,
} from "lucide-react";
import { useState } from "react";
import { ArtIcon } from "@/components/ui/ArtIcon";
import { Button } from "@/components/ui/Button";
import { SurfaceCard } from "@/components/ui/Card";
import { PageContainer } from "@/components/ui/PageContainer";
import { EmptyDropHero } from "@/components/ui/SettingRow";
import { useApp } from "@/context/AppContext";
import { openFolderInExplorer, revealPathInExplorer } from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { humanDuration } from "@/lib/format";
import type { TaskItem } from "@/types/app";

function TaskCard({ task }: { task: TaskItem }) {
  const { cancelTask, removeTask, launchTask, pushToast } = useApp();
  const [logsExpanded, setLogsExpanded] = useState(task.status === "failed");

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
      workingDir: task.retryWorkingDir ?? task.folder,
      folder: task.folder,
      product: task.product,
      openAfterOverride: task.openAfter,
      navigateToTasks: false,
    });
  };

  const handleReveal = async () => {
    if (!task.product) {
      return;
    }
    try {
      await revealPathInExplorer(task.product);
    } catch (error) {
      pushToast("error", String(error));
    }
  };

  const handleOpenFolder = async () => {
    if (!task.folder) {
      return;
    }
    try {
      await openFolderInExplorer(task.folder);
    } catch (error) {
      pushToast("error", String(error));
    }
  };

  const statusIcon =
    task.status === "queued" ? (
      <Clock className="h-4.5 w-4.5 shrink-0 text-[var(--muted-foreground)]" />
    ) : task.status === "running" ? (
      <Loader2 className="h-4.5 w-4.5 shrink-0 animate-spin text-[var(--primary)]" />
    ) : task.status === "done" ? (
      <ArtIcon kind="done" className="h-[18px] w-[18px]" />
    ) : task.status === "failed" ? (
      <ArtIcon kind="error" className="h-[18px] w-[18px]" />
    ) : (
      <Ban className="h-4.5 w-4.5 shrink-0 text-[var(--muted-foreground)]" />
    );

  return (
    <SurfaceCard className="overflow-hidden">
      <div className="p-4">
        <div className="flex items-start gap-3">
          <div className="mt-0.5">{statusIcon}</div>
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-2">
              <h3 className="break-all text-[14px] font-semibold text-[var(--foreground)]">
                {task.title}
              </h3>
              <span className="rounded-md bg-[var(--surface-hover)] px-1.5 py-0.5 text-[11px] font-medium text-[var(--muted-foreground)]">
                {task.verb}
              </span>
              {task.elapsedSeconds !== null && (
                <span className="font-mono text-[11.5px] tabular-nums text-[var(--muted-foreground)]">
                  {humanDuration(task.elapsedSeconds)}
                </span>
              )}
            </div>

            {task.status === "running" ? (
              <div className="mt-2.5 space-y-1.5">
                <div className="relative h-1.5 w-full overflow-hidden rounded-full bg-[var(--surface-hover)]">
                  {typeof task.percent === "number" ? (
                    <div
                      className="h-full rounded-full bg-[var(--primary)] transition-all duration-300"
                      style={{ width: `${Math.max(2, Math.min(100, task.percent))}%` }}
                    />
                  ) : (
                    <div className="animate-indeterminate h-full w-1/3 rounded-full bg-[var(--primary)]" />
                  )}
                </div>
                <div className="flex items-center justify-between gap-2 text-[12px] text-[var(--muted-foreground)]">
                  <span className="truncate">{task.detail || "执行中…"}</span>
                  {typeof task.percent === "number" && (
                    <span className="shrink-0 font-mono tabular-nums text-[var(--foreground)]">
                      {task.percent.toFixed(1)}%
                    </span>
                  )}
                </div>
              </div>
            ) : (
              <p
                className={cn(
                  "mt-1 select-text break-words text-[12.5px] leading-relaxed",
                  task.status === "failed"
                    ? "text-[var(--danger)]"
                    : "text-[var(--muted-foreground)]",
                )}
              >
                {task.result ?? "已完成"}
              </p>
            )}
          </div>

          {/* 右侧操作按钮 */}
          <div className="flex shrink-0 items-center gap-1.5">
            {(task.status === "running" || task.status === "queued") && (
              <Button
                variant="danger-outline"
                size="sm"
                onClick={() => void cancelTask(task.id)}
              >
                {task.status === "queued" ? "移出队列" : "取消"}
              </Button>
            )}
            {task.status === "done" && task.product && (
              <Button variant="outline" size="sm" onClick={() => void handleReveal()}>
                <Search className="h-3.5 w-3.5" />
                显示
              </Button>
            )}
            {task.status === "done" && task.folder && (
              <Button variant="outline" size="sm" onClick={() => void handleOpenFolder()}>
                <FolderOpen className="h-3.5 w-3.5" />
                打开文件夹
              </Button>
            )}
            {(task.status === "failed" || task.status === "cancelled") &&
              task.retryArgs &&
              task.retryArgs.length > 0 && (
                <Button variant="outline" size="sm" onClick={() => void handleRetry()}>
                  <RotateCw className="h-3.5 w-3.5" />
                  重试
                </Button>
              )}
            {task.status !== "running" && task.status !== "queued" && (
              <button
                type="button"
                onClick={() => removeTask(task.id)}
                title="清除此条记录"
                aria-label={`清除任务记录 ${task.title}`}
                className="flex h-7 w-7 items-center justify-center rounded-lg text-[var(--muted-foreground)] transition-colors duration-120 hover:bg-[var(--danger-hover)] hover:text-[var(--danger)] active:translate-y-[0.5px]"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            )}
          </div>
        </div>

        {/* 引擎过程日志抽屉 */}
        {task.logs.length > 0 && (
          <div className="mt-3 border-t border-[var(--border)]/70 pt-2.5">
            <button
              type="button"
              onClick={() => setLogsExpanded((prev) => !prev)}
              className="inline-flex items-center gap-1.5 text-[11.5px] font-medium text-[var(--muted-foreground)] transition-colors hover:text-[var(--foreground)]"
            >
              {logsExpanded ? (
                <ChevronDown className="h-3.5 w-3.5" />
              ) : (
                <ChevronRight className="h-3.5 w-3.5" />
              )}
              <Terminal className="h-3 w-3" />
              <span>引擎日志（{task.logs.length} 行）</span>
            </button>

            {logsExpanded && (
              <div className="mt-2 max-h-48 overflow-y-auto rounded-lg border border-[var(--border)] bg-[var(--bg)] p-2.5 font-mono text-[11px] leading-relaxed select-text">
                {task.logs.map((entry, idx) => (
                  <div key={idx} className="break-all text-[var(--muted-foreground)]">
                    {entry.time && (
                      <span className="mr-2 tabular-nums opacity-60">{entry.time}{" "}</span>
                    )}
                    <span
                      className={cn(
                        entry.tone === "success"
                          ? "font-medium text-[var(--success)]"
                          : entry.tone === "error"
                            ? "text-[var(--danger)]"
                            : "text-[var(--foreground)]",
                      )}
                    >
                      {entry.message}
                    </span>
                  </div>
                ))}
              </div>
            )}
          </div>
        )}
      </div>
    </SurfaceCard>
  );
}

export function TasksPage() {
  const { tasks, finishedCount, clearFinishedTasks, setActivePage, pushToast } = useApp();

  const handleCopyTasksJson = async () => {
    try {
      const payload = tasks.map((item) => ({
        title: item.title,
        verb: item.verb,
        status: item.status,
        result: item.result,
        product: item.product,
        folder: item.folder,
        elapsedSeconds: item.elapsedSeconds,
        args: item.retryArgs,
      }));
      await navigator.clipboard.writeText(JSON.stringify(payload, null, 2));
      pushToast("success", `已复制 ${tasks.length} 条任务记录 (JSON)`);
    } catch {
      pushToast("error", "复制到剪贴板失败");
    }
  };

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
    <PageContainer size="lg" className="flex flex-col gap-4">
      <div className="flex items-center justify-between">
        <div className="text-[12.5px] text-[var(--muted-foreground)]">
          共 <span className="font-semibold text-[var(--foreground)] tabular-nums">{tasks.length}</span> 条任务记录
        </div>
        <div className="flex items-center gap-1.5">
          <Button variant="outline" size="sm" onClick={() => void handleCopyTasksJson()}>
            <Copy className="h-3.5 w-3.5" />
            导出记录
          </Button>
          {finishedCount > 0 && (
            <Button variant="ghost" size="sm" onClick={clearFinishedTasks}>
              <Trash2 className="h-3.5 w-3.5" />
              清除已完成（{finishedCount}）
            </Button>
          )}
        </div>
      </div>

      <div className="flex flex-col gap-3">
        {tasks.map((task) => (
          <TaskCard key={task.id} task={task} />
        ))}
      </div>
    </PageContainer>
  );
}
