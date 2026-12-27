import { useAtom } from "jotai";
import { Film, Loader2, Play } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  VideoTimeRangeInputs,
  VideoTimelineRangeBar,
} from "@/components/media/VideoRangeTimeline";
import { Button } from "@/components/ui/Button";
import { FieldRow, SurfaceCard } from "@/components/ui/Card";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { OutputDirField } from "@/components/ui/SettingRow";
import { useApp } from "@/context/AppContext";
import {
  closeMediaStream,
  computeSuffixedOutput,
  grabVideoFrameDataUrl,
  openMediaStreamUrl,
  resolveParentDir,
  type MediaStreamSession,
} from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { displayLeafName } from "@/lib/format";
import { extractFileExtension, type MediaInfoReport } from "@/lib/mediaSpec";
import {
  clampNumber,
  formatPreciseTimecode,
  splitPreciseTimecode,
} from "@/lib/timelineSpec";
import {
  DEFAULT_VIDEO_PREVIEW_HEIGHT,
  videoPreviewHeightAtom,
} from "@/store/preferences";
import { isNull } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

export interface VideoClipStudioProps {
  sourcePath: string;
  info: MediaInfoReport | null;
  bakeMetadata: boolean;
  outDirOverride: string;
  defaultParentDir: string;
  onChangeOutDir: (dir: string) => void;
  onPickOutDir: () => void;
}

/** FFmpeg 兜底帧预览宽度上限（px） */
const FALLBACK_MONITOR_WIDTH = 820;

/** 预览监视器最小可拖高度（px） */
const MONITOR_MIN_HEIGHT = 180;

/** 预览监视器最大可拖高度（px） */
const MONITOR_MAX_HEIGHT = 680;

/** 选区最短允许时长（秒） */
const MIN_CLIP_SPAN_SECONDS = 0.1;

/** 缺省帧率（未探测到源视频帧率时用于逐帧微调） */
const DEFAULT_VIDEO_FPS = 30;

/**
 * 剪映风格可视化视频剪辑工作台：
 * - 纯净无遮挡视频画面监视器，支持底边上下拖拽自由调节预览高度（跨会话持久化，双击复位）；
 * - 走带控制栏集中展示播放/逐帧/打点与已选片段时长；
 * - 精密主副刻度时间轴 + 10 格真实胶片缩略图 + 左入点 `[` / 右出点 `]` 双端可拖动裁切把手 + 雕塑感播放指针。
 */
export function VideoClipStudio({
  sourcePath,
  info,
  bakeMetadata,
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
}: VideoClipStudioProps) {
  const { launchTask, launchTaskPipeline, pushToast } = useApp();

  const [storedHeight, setStoredHeight] = useAtom(videoPreviewHeightAtom);
  const [draftHeight, setDraftHeight] = useState<number | null>(null);
  const [resizingMonitor, setResizingMonitor] = useState(false);

  const [streamSession, setStreamSession] = useState<MediaStreamSession | null>(null);
  const [nativeDuration, setNativeDuration] = useState(0);
  const [useFfmpegFallback, setUseFfmpegFallback] = useState(false);
  const [fallbackFrameUrl, setFallbackFrameUrl] = useState<string | null>(null);
  const [fallbackLoading, setFallbackLoading] = useState(false);

  const [startSec, setStartSec] = useState(0);
  const [endSec, setEndSec] = useState(0);
  const [playheadSec, setPlayheadSec] = useState(0);

  const [playing, setPlaying] = useState(false);
  const [muted, setMuted] = useState(false);
  const [loopSegment, setLoopSegment] = useState(true);
  const [liveAnnouncement, setLiveAnnouncement] = useState("");
  const [copyFast, setCopyFast] = useState(true);
  const [submitting, setSubmitting] = useState(false);

  const videoRef = useRef<HTMLVideoElement | null>(null);
  const resizeOriginRef = useRef<{ startY: number; startHeight: number } | null>(null);
  const latestHeightRef = useRef<number | null>(null);
  const pendingSeekRef = useRef<number | null>(null);
  const userTouchedRangeRef = useRef(false);
  const fallbackSeqRef = useRef(0);
  const boundsRef = useRef({ startSec: 0, endSec: 0, loopSegment: true });
  boundsRef.current = { startSec, endSec, loopSegment };

  const monitorHeight = clampNumber(
    defaultTo(defaultTo(draftHeight, storedHeight), DEFAULT_VIDEO_PREVIEW_HEIGHT),
    MONITOR_MIN_HEIGHT,
    MONITOR_MAX_HEIGHT,
  );

  const probedDuration = info?.durationSeconds && info.durationSeconds > 0 ? info.durationSeconds : 0;
  const totalDuration = nativeDuration > 0 ? nativeDuration : probedDuration;
  const effectiveFps =
    info?.video?.fps && info.video.fps > 1 && info.video.fps <= 240
      ? info.video.fps
      : DEFAULT_VIDEO_FPS;
  const frameStepSec = 1 / effectiveFps;
  const minClipSpan =
    totalDuration > 0 ? Math.min(MIN_CLIP_SPAN_SECONDS, totalDuration * 0.5) : MIN_CLIP_SPAN_SECONDS;

  // 切换视频源时重置会话、打开 `zmedia` Range 流句柄并在卸载时释放
  useEffect(() => {
    userTouchedRangeRef.current = false;
    pendingSeekRef.current = null;
    setPlaying(false);
    setNativeDuration(0);
    setUseFfmpegFallback(false);
    setFallbackFrameUrl(null);
    setStartSec(0);
    setEndSec(0);
    setPlayheadSec(0);

    if (!sourcePath) {
      setStreamSession(null);
      return;
    }

    let cancelled = false;
    let openedHandle = "";
    void openMediaStreamUrl(sourcePath)
      .then((session) => {
        if (cancelled) {
          if (session) {
            void closeMediaStream(session.handle);
          }
          return;
        }
        openedHandle = defaultTo(session?.handle, "");
        setStreamSession(session);
        if (!session) {
          setUseFfmpegFallback(true);
        }
      })
      .catch(() => {
        if (!cancelled) {
          setStreamSession(null);
          setUseFfmpegFallback(true);
        }
      });

    return () => {
      cancelled = true;
      if (openedHandle) {
        void closeMediaStream(openedHandle);
      }
    };
  }, [sourcePath]);

  // 首次拿到有效总时长时，若用户尚未手改区间，自动把终点铺满全片
  useEffect(() => {
    if (totalDuration > 0 && !userTouchedRangeRef.current) {
      setStartSec(0);
      setEndSec(totalDuration);
    } else if (totalDuration > 0 && endSec > totalDuration) {
      setEndSec(totalDuration);
    }
  }, [totalDuration, endSec]);

  // 冷门编码回退模式：当 WebView `<video>` 无法原生解码时，拖动时间轴防抖抽取高清预览帧
  const quantizedFallbackTick = Math.round(playheadSec * 12);
  useEffect(() => {
    if (!useFfmpegFallback || !sourcePath) {
      return;
    }
    const seq = fallbackSeqRef.current + 1;
    fallbackSeqRef.current = seq;
    const targetSec = quantizedFallbackTick / 12;
    const timer = window.setTimeout(() => {
      setFallbackLoading(true);
      void grabVideoFrameDataUrl(sourcePath, targetSec, FALLBACK_MONITOR_WIDTH)
        .then((url) => {
          if (fallbackSeqRef.current === seq && url) {
            setFallbackFrameUrl(url);
          }
        })
        .catch(() => {})
        .finally(() => {
          if (fallbackSeqRef.current === seq) {
            setFallbackLoading(false);
          }
        });
    }, 85);
    return () => {
      window.clearTimeout(timer);
    };
  }, [useFfmpegFallback, sourcePath, quantizedFallbackTick]);

  // 预览窗口底边上下拖动缩放高度
  const startMonitorResize = (event: React.PointerEvent<HTMLDivElement>) => {
    if (event.button !== 0) {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    event.currentTarget.setPointerCapture(event.pointerId);
    resizeOriginRef.current = {
      startY: event.clientY,
      startHeight: monitorHeight,
    };
    latestHeightRef.current = monitorHeight;
    setResizingMonitor(true);
  };

  const moveMonitorResize = (event: React.PointerEvent<HTMLDivElement>) => {
    const origin = resizeOriginRef.current;
    if (!origin || !event.currentTarget.hasPointerCapture(event.pointerId)) {
      return;
    }
    const nextHeight = Math.round(
      clampNumber(
        origin.startHeight + (event.clientY - origin.startY),
        MONITOR_MIN_HEIGHT,
        MONITOR_MAX_HEIGHT,
      ),
    );
    latestHeightRef.current = nextHeight;
    setDraftHeight(nextHeight);
  };

  const endMonitorResize = () => {
    const committed = latestHeightRef.current;
    resizeOriginRef.current = null;
    latestHeightRef.current = null;
    setDraftHeight(null);
    setResizingMonitor(false);
    if (!isNull(committed)) {
      setStoredHeight(committed);
    }
  };

  const resetMonitorHeight = (event: React.MouseEvent<HTMLDivElement>) => {
    event.stopPropagation();
    resizeOriginRef.current = null;
    latestHeightRef.current = null;
    setDraftHeight(null);
    setResizingMonitor(false);
    setStoredHeight(DEFAULT_VIDEO_PREVIEW_HEIGHT);
  };

  // 节流顺滑定位原生 `<video>`：解码未完成时缓存最新目标，解码完立即跳到最新指针
  const seekMonitorTo = useCallback(
    (targetSec: number) => {
      const clamped =
        totalDuration > 0 ? clampNumber(targetSec, 0, totalDuration) : Math.max(0, targetSec);
      setPlayheadSec(clamped);
      const videoEl = videoRef.current;
      if (!videoEl || useFfmpegFallback) {
        return;
      }
      if (videoEl.seeking) {
        pendingSeekRef.current = clamped;
        return;
      }
      pendingSeekRef.current = null;
      try {
        videoEl.currentTime = clamped;
      } catch {
        // 媒体尚未就绪时忽略
      }
    },
    [totalDuration, useFfmpegFallback],
  );

  // 播放期间 60fps 同步白色播放指针，到达出点 `endSec` 时精准停住或循环回入点
  useEffect(() => {
    if (!playing) {
      return;
    }
    if (useFfmpegFallback) {
      let lastStamp = performance.now();
      const timer = window.setInterval(() => {
        const now = performance.now();
        const deltaSec = (now - lastStamp) / 1000;
        lastStamp = now;
        setPlayheadSec((prev) => {
          const { startSec: inSec, endSec: outSec, loopSegment: shouldLoop } = boundsRef.current;
          const cap = outSec > inSec ? outSec : totalDuration;
          const next = prev + deltaSec;
          if (cap > 0 && next >= cap) {
            if (shouldLoop) {
              return inSec;
            }
            setPlaying(false);
            return cap;
          }
          return next;
        });
      }, 80);
      return () => window.clearInterval(timer);
    }

    let rafId = 0;
    const tick = () => {
      const videoEl = videoRef.current;
      if (videoEl) {
        const current = videoEl.currentTime;
        const { startSec: inSec, endSec: outSec, loopSegment: shouldLoop } = boundsRef.current;
        if (outSec > inSec && current >= outSec - 0.015) {
          if (shouldLoop) {
            videoEl.currentTime = inSec;
            setPlayheadSec(inSec);
          } else {
            videoEl.pause();
            videoEl.currentTime = outSec;
            setPlayheadSec(outSec);
            setPlaying(false);
            return;
          }
        } else {
          setPlayheadSec(current);
        }
      }
      rafId = window.requestAnimationFrame(tick);
    };
    rafId = window.requestAnimationFrame(tick);
    return () => window.cancelAnimationFrame(rafId);
  }, [playing, useFfmpegFallback, totalDuration]);

  const pausePlayback = useCallback(() => {
    const videoEl = videoRef.current;
    if (videoEl && !videoEl.paused) {
      videoEl.pause();
    }
    setPlaying(false);
  }, []);

  const togglePlay = useCallback(() => {
    if (totalDuration <= 0) {
      return;
    }
    if (playing) {
      pausePlayback();
      return;
    }
    let resumeAt = playheadSec;
    if (resumeAt < startSec || resumeAt >= endSec - 0.04) {
      resumeAt = startSec;
      seekMonitorTo(startSec);
    }
    if (useFfmpegFallback) {
      setPlaying(true);
      return;
    }
    const videoEl = videoRef.current;
    if (!videoEl) {
      return;
    }
    try {
      if (Math.abs(videoEl.currentTime - resumeAt) > 0.03) {
        videoEl.currentTime = resumeAt;
      }
      void videoEl
        .play()
        .then(() => setPlaying(true))
        .catch(() => {
          setUseFfmpegFallback(true);
          setPlaying(true);
        });
    } catch {
      setUseFfmpegFallback(true);
    }
  }, [
    totalDuration,
    playing,
    pausePlayback,
    playheadSec,
    startSec,
    endSec,
    seekMonitorTo,
    useFfmpegFallback,
  ]);

  const handleRangeChange = useCallback(
    (nextStart: number, nextEnd: number) => {
      if (totalDuration <= 0) {
        return;
      }
      const isFullReset = nextStart <= 0.025 && nextEnd >= totalDuration - 0.025;
      userTouchedRangeRef.current = !isFullReset;
      setStartSec(nextStart);
      setEndSec(nextEnd);
    },
    [totalDuration],
  );

  const markInAtPlayhead = useCallback(() => {
    if (totalDuration <= 0) return;
    userTouchedRangeRef.current = true;
    const prevSpan = Math.max(minClipSpan, endSec - startSec);
    if (playheadSec >= endSec - minClipSpan) {
      const shiftedEnd = Math.min(totalDuration, playheadSec + Math.max(1, prevSpan));
      const clampedIn = Math.max(0, Math.min(playheadSec, shiftedEnd - minClipSpan));
      setEndSec(Number(shiftedEnd.toFixed(3)));
      setStartSec(Number(clampedIn.toFixed(3)));
    } else {
      setStartSec(Number(clampNumber(playheadSec, 0, endSec - minClipSpan).toFixed(3)));
    }
    setLiveAnnouncement(`起点已设为 ${formatPreciseTimecode(playheadSec, false)}`);
  }, [totalDuration, playheadSec, endSec, startSec, minClipSpan]);

  const markOutAtPlayhead = useCallback(() => {
    if (totalDuration <= 0) return;
    userTouchedRangeRef.current = true;
    const prevSpan = Math.max(minClipSpan, endSec - startSec);
    if (playheadSec <= startSec + minClipSpan) {
      const shiftedStart = Math.max(0, playheadSec - Math.max(1, prevSpan));
      const clampedOut = Math.min(totalDuration, Math.max(playheadSec, shiftedStart + minClipSpan));
      setStartSec(Number(shiftedStart.toFixed(3)));
      setEndSec(Number(clampedOut.toFixed(3)));
    } else {
      setEndSec(Number(clampNumber(playheadSec, startSec + minClipSpan, totalDuration).toFixed(3)));
    }
    setLiveAnnouncement(`终点已设为 ${formatPreciseTimecode(playheadSec, false)}`);
  }, [totalDuration, playheadSec, startSec, endSec, minClipSpan]);

  // 快捷键：Space 播放/暂停、左右键单帧步进、I / [ 设入点、O / ] 设出点
  const handleWorkspaceKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    const targetEl = event.target as HTMLElement | null;
    const tag = targetEl?.tagName;
    if (
      tag === "INPUT" ||
      tag === "TEXTAREA" ||
      tag === "SELECT" ||
      targetEl?.getAttribute("role") === "slider"
    ) {
      return;
    }
    if (event.key === " ") {
      event.preventDefault();
      togglePlay();
    } else if (event.key === "[" || event.key === "i" || event.key === "I") {
      event.preventDefault();
      markInAtPlayhead();
    } else if (event.key === "]" || event.key === "o" || event.key === "O") {
      event.preventDefault();
      markOutAtPlayhead();
    } else if (
      (event.key === "ArrowLeft" || event.key === "ArrowRight") &&
      tag !== "BUTTON"
    ) {
      event.preventDefault();
      pausePlayback();
      const delta = (event.shiftKey ? 1 : frameStepSec) * (event.key === "ArrowLeft" ? -1 : 1);
      seekMonitorTo(playheadSec + delta);
    }
  };

  const selectedSpanSec = Math.max(0, endSec - startSec);
  const selectedDisplay = splitPreciseTimecode(selectedSpanSec, selectedSpanSec >= 3600);

  const canExport = Boolean(sourcePath) && !submitting && endSec > startSec + 0.01;
  const willBakeOnExport = Boolean(bakeMetadata && info && info.bakeable.length > 0);

  const handleExportClip = async () => {
    if (!canExport) {
      return;
    }
    pausePlayback();
    setSubmitting(true);
    try {
      const ext = extractFileExtension(sourcePath) || ".mp4";
      const outputPath = await computeSuffixedOutput(sourcePath, `-clip${ext}`, outDirOverride);
      if (!outputPath) {
        pushToast("error", "无法推导输出路径");
        return;
      }
      const clipArgs = [
        "media",
        "clip",
        sourcePath,
        outputPath,
        "--from",
        startSec.toFixed(3),
        "--to",
        endSec.toFixed(3),
      ];
      if (copyFast) {
        clipArgs.push("--copy");
      }
      const folder = await resolveParentDir(outputPath);
      const summaryHint = `${formatPreciseTimecode(startSec, false)} → ${formatPreciseTimecode(endSec, false)}`;
      if (willBakeOnExport) {
        await launchTaskPipeline({
          title: displayLeafName(sourcePath),
          verb: "剪辑并烘焙",
          summarizeKind: "media-studio",
          summaryHint,
          steps: [clipArgs, ["media", "bake", outputPath, outputPath]],
          workingDir: folder,
          folder,
          product: outputPath,
          partialOutput: outputPath,
        });
      } else {
        await launchTask({
          title: displayLeafName(sourcePath),
          verb: copyFast ? "无损快剪" : "剪辑",
          summarizeKind: "media-studio",
          summaryHint,
          args: clipArgs,
          workingDir: folder,
          folder,
          product: outputPath,
        });
      }
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div
      tabIndex={-1}
      onKeyDown={handleWorkspaceKeyDown}
      className="mt-3.5 space-y-4 focus:outline-none"
    >
      {/* 屏幕阅读器无障碍实时播报区 */}
      <div className="sr-only" aria-live="polite">
        {liveAnnouncement}
      </div>

      {/* 剪映风格一体式预览监视器 + 双端可拖动胶片时间轴 */}
      <div
        className={cn(
          "overflow-hidden rounded-xl border bg-[var(--surface)] shadow-[0_1px_3px_rgba(15,23,42,0.05)] transition-[border-color] duration-120",
          resizingMonitor
            ? "border-[var(--primary)] ring-2 ring-[color-mix(in_srgb,var(--primary)_14%,transparent)]"
            : "border-[var(--border)]",
        )}
      >
        {/* 1. 纯净画面监视器（屏幕内零文字角标干扰，支持拖底边上下拉高/收拢画幅） */}
        <div
          onClick={togglePlay}
          style={{ height: `${monitorHeight}px` }}
          className="group/monitor relative flex w-full cursor-pointer items-center justify-center overflow-hidden bg-[#0a0e16]"
        >
          {!useFfmpegFallback && streamSession ? (
            <video
              ref={videoRef}
              crossOrigin="anonymous"
              src={streamSession.url}
              muted={muted}
              playsInline
              preload="metadata"
              onLoadedMetadata={(event) => {
                const dur = event.currentTarget.duration;
                if (Number.isFinite(dur) && dur > 0) {
                  setNativeDuration(dur);
                }
              }}
              onSeeked={(event) => {
                const queued = pendingSeekRef.current;
                if (!isNull(queued)) {
                  pendingSeekRef.current = null;
                  try {
                    event.currentTarget.currentTime = queued;
                  } catch {
                    // ignore
                  }
                }
              }}
              onPause={() => setPlaying(false)}
              onPlay={() => setPlaying(true)}
              onEnded={() => setPlaying(false)}
              onError={() => {
                setPlaying(false);
                setUseFfmpegFallback(true);
              }}
              className="h-full w-full select-none object-contain"
            />
          ) : fallbackFrameUrl ? (
            <img
              src={fallbackFrameUrl}
              alt="当前时刻画面预览"
              draggable={false}
              className="h-full w-full select-none object-contain"
            />
          ) : (
            <div className="flex flex-col items-center gap-2 text-slate-400">
              {fallbackLoading || !streamSession ? (
                <>
                  <Loader2 className="h-5 w-5 animate-spin text-[var(--primary)]" />
                  <span className="text-[12px]">正在载入画面预览…</span>
                </>
              ) : (
                <>
                  <Film className="h-6 w-6 opacity-60" />
                  <span className="text-[12px]">拖动下方时间轴预览帧画面</span>
                </>
              )}
            </div>
          )}

          {/* 暂停态中央悬浮播放圆标 */}
          {!playing && (streamSession || fallbackFrameUrl) && !resizingMonitor && (
            <div className="pointer-events-none absolute top-1/2 left-1/2 z-10 flex h-11 w-11 -translate-x-1/2 -translate-y-1/2 items-center justify-center rounded-full bg-black/52 text-white ring-1 ring-white/20 backdrop-blur-sm transition-transform duration-150 group-hover/monitor:scale-105">
              <Play className="ml-0.5 h-5 w-5 fill-current" />
            </div>
          )}

          {/* 拖动改变监视器高度时仅在拖拽瞬间提示当前高度 */}
          {resizingMonitor && (
            <div className="pointer-events-none absolute bottom-3 left-1/2 z-20 -translate-x-1/2 rounded-md bg-black/75 px-2.5 py-0.5 font-sans text-[11px] font-medium tabular-nums text-white/95 shadow backdrop-blur-sm">
              预览高度 {monitorHeight}px
            </div>
          )}

          {/* 底边上下缩放拖拽条（双击恢复默认高度） */}
          <div
            role="separator"
            aria-orientation="horizontal"
            aria-label="上下拖动调整预览窗口高度，双击恢复默认大小"
            title="上下拖动调整预览高度，双击复位"
            onClick={(event) => event.stopPropagation()}
            onPointerDown={startMonitorResize}
            onPointerMove={moveMonitorResize}
            onPointerUp={endMonitorResize}
            onPointerCancel={endMonitorResize}
            onLostPointerCapture={endMonitorResize}
            onDoubleClick={resetMonitorHeight}
            className="group/resizer absolute inset-x-0 bottom-0 z-20 flex h-3.5 cursor-ns-resize items-center justify-center select-none touch-none"
          >
            <span
              className={cn(
                "h-1 w-11 rounded-full transition-all duration-120",
                resizingMonitor
                  ? "w-14 bg-[var(--primary)]"
                  : "bg-white/28 group-hover/monitor:bg-white/48 group-hover/resizer:w-14 group-hover/resizer:bg-white/80",
              )}
            />
          </div>
        </div>

        {/* 2. 全站统一胶片时间轴、双端裁剪把手与统一播放头组件 */}
        <VideoTimelineRangeBar
          sourcePath={sourcePath}
          totalDuration={totalDuration}
          fps={info?.video?.fps}
          playheadSec={playheadSec}
          onSeek={seekMonitorTo}
          playing={playing}
          onTogglePlay={togglePlay}
          onPause={pausePlayback}
          muted={muted}
          onToggleMute={() => setMuted((prev) => !prev)}
          showMuteButton={!useFfmpegFallback}
          loopSegment={loopSegment}
          onToggleLoop={() => setLoopSegment((prev) => !prev)}
          rangeEnabled
          startSec={startSec}
          endSec={endSec}
          onChangeRange={handleRangeChange}
          rangeBadgePrefix="已选"
          fullSpanLabel=""
          onAnnouncement={setLiveAnnouncement}
        />
      </div>

      {/* 3. 精确时间码同步输入 + 剪辑模式 + 输出位置卡片 */}
      <SurfaceCard className="overflow-hidden divide-y divide-[var(--border)]">
        <FieldRow
          label="起止时间"
          hint={`片段时长 ${selectedDisplay.main}${selectedDisplay.centis}`}
        >
          <VideoTimeRangeInputs
            startSec={startSec}
            endSec={endSec}
            totalDuration={totalDuration}
            onChangeRange={handleRangeChange}
            onSeek={(sec) => {
              pausePlayback();
              seekMonitorTo(sec);
            }}
            resetLabel="重置全片"
          />
        </FieldRow>

        <FieldRow
          label="剪辑模式"
          hint={
            willBakeOnExport
              ? "剪出片段后同步烘焙像素"
              : copyFast
                ? "关键帧直拷 · 秒出无损"
                : "重编码对齐精确帧"
          }
        >
          <SegmentedControl<"copy" | "precise">
            ariaLabel="剪辑模式"
            value={copyFast ? "copy" : "precise"}
            options={[
              { value: "copy", label: "无损快剪" },
              { value: "precise", label: "逐帧精准" },
            ]}
            onChange={(val) => setCopyFast(val === "copy")}
          />
        </FieldRow>

        <FieldRow
          label="输出位置"
          hint={outDirOverride ? "保存到指定目录" : "保存到源文件旁"}
        >
          <OutputDirField
            value={outDirOverride}
            onChange={onChangeOutDir}
            onPickDir={onPickOutDir}
            defaultDir={defaultParentDir}
          />
        </FieldRow>
      </SurfaceCard>

      <div className="pt-1">
        <Button
          variant="primary"
          size="lg"
          disabled={!canExport}
          onClick={() => void handleExportClip()}
        >
          {willBakeOnExport
            ? "导出并烘焙选中片段"
            : copyFast
              ? "无损导出选中片段"
              : "精准导出选中片段"}
        </Button>
      </div>
    </div>
  );
}
