import { useAtom } from "jotai";
import { Film, FolderOpen, ImagePlus, Loader2, Play } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  VideoSingleTimeInput,
  VideoTimeRangeInputs,
  VideoTimelineRangeBar,
  isSpanTrimmed,
  resolveActiveTimeSpan,
  serializeActiveTimeSpan,
} from "@/components/media/VideoRangeTimeline";
import { Button } from "@/components/ui/Button";
import { FieldRow, SurfaceCard } from "@/components/ui/Card";
import { NumberField } from "@/components/ui/NumberField";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { OutputDirField } from "@/components/ui/SettingRow";
import { useApp } from "@/context/AppContext";
import {
  closeMediaStream,
  computeSuffixedOutput,
  createTransientBakeTarget,
  grabVideoFrameDataUrl,
  openMediaStreamUrl,
  pickFiles,
  resolveParentDir,
  type MediaStreamSession,
} from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { displayLeafName } from "@/lib/format";
import {
  extractFileExtension,
  IMAGE_DIALOG_FILTERS,
  isVideoFileExtension,
  type MediaInfoReport,
} from "@/lib/mediaSpec";
import { clampNumber, formatPreciseTimecode } from "@/lib/timelineSpec";
import {
  DEFAULT_VIDEO_PREVIEW_HEIGHT,
  videoPreviewHeightAtom,
} from "@/store/preferences";
import { isNull } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

export interface VideoFrameStudioProps {
  mode: "gif" | "screenshot" | "insert-frame";
  sourcePath: string;
  info: MediaInfoReport | null;
  bakeMetadata: boolean;
  outDirOverride: string;
  defaultParentDir: string;
  onChangeOutDir: (dir: string) => void;
  onPickOutDir: () => void;
}

/** 预览监视器最小可拖高度（px） */
const MONITOR_MIN_HEIGHT = 180;

/** 预览监视器最大可拖高度（px） */
const MONITOR_MAX_HEIGHT = 680;

/** FFmpeg 静帧兜底最大宽度（px） */
const FALLBACK_MONITOR_WIDTH = 820;

/**
 * 可视化视频转 GIF / 截图导帧 / 插入静帧工作台：
 * - `gif` 模式：双端 `[` / `]` 可拖动胶片时间轴选定动图截取时段 + 选区循环预览；
 * - `screenshot` / `insert-frame` 模式：胶片时间轴播放指针与逐帧微调直选目标画面帧。
 */
export function VideoFrameStudio({
  mode,
  sourcePath,
  info,
  bakeMetadata,
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
}: VideoFrameStudioProps) {
  const { launchTask, launchTaskPipeline, pushToast } = useApp();

  const [storedHeight, setStoredHeight] = useAtom(videoPreviewHeightAtom);
  const [draftHeight, setDraftHeight] = useState<number | null>(null);
  const [resizingMonitor, setResizingMonitor] = useState(false);

  const [streamSession, setStreamSession] = useState<MediaStreamSession | null>(null);
  const [nativeDuration, setNativeDuration] = useState(0);
  const [useFfmpegFallback, setUseFfmpegFallback] = useState(false);
  const [fallbackFrameUrl, setFallbackFrameUrl] = useState<string | null>(null);
  const [fallbackLoading, setFallbackLoading] = useState(false);

  const [playheadSec, setPlayheadSec] = useState(0);
  const [playing, setPlaying] = useState(false);
  const [muted, setMuted] = useState(false);
  const [loopSegment, setLoopSegment] = useState(true);

  const [gifFps, setGifFps] = useState("15");
  const [gifWidth, setGifWidth] = useState("480");
  const [gifFromText, setGifFromText] = useState("");
  const [gifToText, setGifToText] = useState("");

  const [shotExt, setShotExt] = useState<".png" | ".jpg">(".png");
  const [imagePath, setImagePath] = useState("");
  const [insertDurationSec, setInsertDurationSec] = useState<number>(2);
  const [submitting, setSubmitting] = useState(false);

  const videoRef = useRef<HTMLVideoElement | null>(null);
  const resizeOriginRef = useRef<{ startY: number; startHeight: number } | null>(null);
  const latestHeightRef = useRef<number | null>(null);
  const pendingSeekRef = useRef<number | null>(null);
  const fallbackSeqRef = useRef(0);

  const monitorHeight = clampNumber(
    defaultTo(defaultTo(draftHeight, storedHeight), DEFAULT_VIDEO_PREVIEW_HEIGHT),
    MONITOR_MIN_HEIGHT,
    MONITOR_MAX_HEIGHT,
  );

  const probedDuration = info?.durationSeconds && info.durationSeconds > 0 ? info.durationSeconds : 0;
  const totalDuration = nativeDuration > 0 ? nativeDuration : probedDuration;

  const gifSpan = resolveActiveTimeSpan(gifFromText, gifToText, totalDuration);
  const boundsRef = useRef({
    startSec: gifSpan.startSec,
    endSec: gifSpan.endSec,
    loopSegment: true,
    isRangeMode: mode === "gif",
  });
  boundsRef.current = {
    startSec: gifSpan.startSec,
    endSec: gifSpan.endSec,
    loopSegment,
    isRangeMode: mode === "gif",
  };

  // 切换视频源时重置会话与时间区间
  useEffect(() => {
    pendingSeekRef.current = null;
    setPlaying(false);
    setNativeDuration(0);
    setUseFfmpegFallback(false);
    setFallbackFrameUrl(null);
    setPlayheadSec(mode === "screenshot" ? 1 : 0);
    setGifFromText("");
    setGifToText("");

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
  }, [sourcePath, mode]);

  // 截图模式下默认定位到 1s（若全片不足 1s 则钳制到中点）
  useEffect(() => {
    if (mode === "screenshot" && totalDuration > 0 && playheadSec > totalDuration) {
      setPlayheadSec(Number((totalDuration * 0.5).toFixed(3)));
    }
  }, [mode, totalDuration, playheadSec]);

  // 冷门编码回退抽帧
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

  const seekMonitorTo = useCallback(
    (targetSec: number) => {
      const clamped =
        totalDuration > 0 ? clampNumber(targetSec, 0, totalDuration) : Math.max(0, targetSec);
      setPlayheadSec(Number(clamped.toFixed(3)));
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
        // ignore
      }
    },
    [totalDuration, useFfmpegFallback],
  );

  // 播放期间 60fps 同步指针（GIF 模式支持在截取区间内循环预览）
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
          const { startSec, endSec, loopSegment: shouldLoop, isRangeMode } = boundsRef.current;
          const cap = isRangeMode && endSec > startSec ? endSec : totalDuration;
          const next = prev + deltaSec;
          if (cap > 0 && next >= cap) {
            if (isRangeMode && shouldLoop) {
              return startSec;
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
        const { startSec, endSec, loopSegment: shouldLoop, isRangeMode } = boundsRef.current;
        if (isRangeMode && endSec > startSec && current >= endSec - 0.015) {
          if (shouldLoop) {
            videoEl.currentTime = startSec;
            setPlayheadSec(startSec);
          } else {
            videoEl.pause();
            videoEl.currentTime = endSec;
            setPlayheadSec(endSec);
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
    if (mode === "gif") {
      if (resumeAt < gifSpan.startSec || resumeAt >= gifSpan.endSec - 0.04) {
        resumeAt = gifSpan.startSec;
        seekMonitorTo(gifSpan.startSec);
      }
    } else if (resumeAt >= totalDuration - 0.04) {
      resumeAt = 0;
      seekMonitorTo(0);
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
    gifSpan.endSec,
    gifSpan.startSec,
    mode,
    pausePlayback,
    playheadSec,
    playing,
    seekMonitorTo,
    totalDuration,
    useFfmpegFallback,
  ]);

  const handleGifRangeChange = useCallback(
    (nextStart: number, nextEnd: number) => {
      const serialized = serializeActiveTimeSpan(nextStart, nextEnd, totalDuration);
      setGifFromText(serialized.fromText);
      setGifToText(serialized.toText);
    },
    [totalDuration],
  );

  // 监视器高度缩放
  const startMonitorResize = (event: React.PointerEvent<HTMLDivElement>) => {
    if (event.button !== 0) {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    event.currentTarget.setPointerCapture(event.pointerId);
    resizeOriginRef.current = { startY: event.clientY, startHeight: monitorHeight };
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

  const handleRun = async () => {
    pausePlayback();
    setSubmitting(true);
    try {
      const canBake = Boolean(bakeMetadata && info && info.bakeable.length > 0);
      const ext = extractFileExtension(sourcePath) || ".mp4";

      if (mode === "gif") {
        const outputPath = await computeSuffixedOutput(sourcePath, ".gif", outDirOverride);
        if (!outputPath) {
          pushToast("error", "无法推导输出路径");
          return;
        }
        const buildGifArgs = (inputArg: string) => {
          const args = [
            "media",
            "gif",
            inputArg,
            outputPath,
            "--fps",
            gifFps,
            "--width",
            gifWidth,
          ];
          if (isSpanTrimmed(gifSpan.startSec, gifSpan.endSec, totalDuration)) {
            if (gifSpan.startSec > 0.025) {
              args.push("--from", gifSpan.startSec.toFixed(3));
            }
            if (totalDuration > 0 && gifSpan.endSec < totalDuration - 0.025) {
              args.push("--to", gifSpan.endSec.toFixed(3));
            }
          }
          return args;
        };
        const folder = await resolveParentDir(outputPath);
        const summaryHint = `${gifFps}fps · 宽 ${gifWidth === "0" ? "原尺寸" : `${gifWidth}px`}`;
        if (canBake) {
          const stagedInput = await createTransientBakeTarget(sourcePath, outputPath);
          await launchTaskPipeline({
            title: displayLeafName(sourcePath),
            verb: "生成 GIF（已烘焙）",
            summarizeKind: "media-studio",
            summaryHint,
            steps: [
              ["media", "bake", sourcePath, stagedInput],
              buildGifArgs(stagedInput),
            ],
            workingDir: folder,
            folder,
            product: outputPath,
            partialOutput: outputPath,
            cleanupFiles: [stagedInput],
          });
        } else {
          await launchTask({
            title: displayLeafName(sourcePath),
            verb: "生成 GIF",
            summarizeKind: "media-studio",
            summaryHint,
            args: buildGifArgs(sourcePath),
            workingDir: folder,
            folder,
            product: outputPath,
          });
        }
      } else if (mode === "screenshot") {
        const outputPath = await computeSuffixedOutput(
          sourcePath,
          `-frame${shotExt}`,
          outDirOverride,
        );
        if (!outputPath) {
          pushToast("error", "无法推导输出路径");
          return;
        }
        const buildShotArgs = (inputArg: string) => [
          "media",
          "screenshot",
          inputArg,
          "--output",
          outputPath,
          "--time",
          playheadSec.toFixed(3),
        ];
        const folder = await resolveParentDir(outputPath);
        const summaryHint = formatPreciseTimecode(playheadSec, false);
        if (canBake) {
          const stagedInput = await createTransientBakeTarget(sourcePath, outputPath);
          await launchTaskPipeline({
            title: displayLeafName(sourcePath),
            verb: "截取静帧（已烘焙）",
            summarizeKind: "media-studio",
            summaryHint,
            steps: [
              ["media", "bake", sourcePath, stagedInput],
              buildShotArgs(stagedInput),
            ],
            workingDir: folder,
            folder,
            product: outputPath,
            partialOutput: outputPath,
            cleanupFiles: [stagedInput],
          });
        } else {
          await launchTask({
            title: displayLeafName(sourcePath),
            verb: "截取静帧",
            summarizeKind: "media-studio",
            summaryHint,
            args: buildShotArgs(sourcePath),
            workingDir: folder,
            folder,
            product: outputPath,
          });
        }
      } else {
        const outputPath = await computeSuffixedOutput(
          sourcePath,
          `-inserted${ext}`,
          outDirOverride,
        );
        if (!outputPath) {
          pushToast("error", "无法推导输出路径");
          return;
        }
        const args = [
          "media",
          "insert-frame",
          sourcePath,
          imagePath,
          outputPath,
          "--at",
          playheadSec.toFixed(3),
          "--duration",
          String(clampNumber(insertDurationSec, 0.2, 120)),
        ];
        const folder = await resolveParentDir(outputPath);
        const productExt = extractFileExtension(outputPath);
        if (canBake && isVideoFileExtension(productExt)) {
          await launchTaskPipeline({
            title: displayLeafName(sourcePath),
            verb: "插入画面并烘焙",
            summarizeKind: "media-studio",
            steps: [args, ["media", "bake", outputPath, outputPath]],
            workingDir: folder,
            folder,
            product: outputPath,
            partialOutput: outputPath,
          });
        } else {
          await launchTask({
            title: displayLeafName(sourcePath),
            verb: "插入画面",
            summarizeKind: "media-studio",
            args,
            workingDir: folder,
            folder,
            product: outputPath,
          });
        }
      }
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="mt-3.5 space-y-4">
      {/* 视频画面监视器 + 胶片时间轴 */}
      <SurfaceCard
        className={cn(
          "overflow-hidden transition-[border-color] duration-120",
          resizingMonitor &&
            "border-[var(--primary)] ring-2 ring-[color-mix(in_srgb,var(--primary)_14%,transparent)]",
        )}
      >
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
                  if (mode === "screenshot" && playheadSec > 0) {
                    const target = Math.min(playheadSec, dur * 0.5);
                    event.currentTarget.currentTime = target;
                    setPlayheadSec(Number(target.toFixed(3)));
                  }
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

          {!playing && (streamSession || fallbackFrameUrl) && !resizingMonitor && (
            <div className="pointer-events-none absolute top-1/2 left-1/2 z-10 flex h-11 w-11 -translate-x-1/2 -translate-y-1/2 items-center justify-center rounded-full bg-black/52 text-white ring-1 ring-white/20 backdrop-blur-sm transition-transform duration-150 group-hover/monitor:scale-105">
              <Play className="ml-0.5 h-5 w-5 fill-current" />
            </div>
          )}

          {/* 底边高度拖拽条 */}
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
            onDoubleClick={(event) => {
              event.stopPropagation();
              setDraftHeight(null);
              setStoredHeight(DEFAULT_VIDEO_PREVIEW_HEIGHT);
            }}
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
          loopSegment={mode === "gif" ? loopSegment : undefined}
          onToggleLoop={mode === "gif" ? () => setLoopSegment((prev) => !prev) : undefined}
          rangeEnabled={mode === "gif"}
          startSec={gifSpan.startSec}
          endSec={gifSpan.endSec}
          onChangeRange={mode === "gif" ? handleGifRangeChange : undefined}
          rangeBadgePrefix="已选"
          fullSpanLabel="整段转 GIF"
        />
      </SurfaceCard>

      {/* 参数配置卡片 */}
      <SurfaceCard className="divide-y divide-[var(--border)] overflow-hidden">
        {mode === "gif" && (
          <>
            <FieldRow label="截取时段">
              <VideoTimeRangeInputs
                startSec={gifSpan.startSec}
                endSec={gifSpan.endSec}
                totalDuration={totalDuration}
                onChangeRange={handleGifRangeChange}
                onSeek={seekMonitorTo}
                resetLabel="恢复全片"
              />
            </FieldRow>

            <FieldRow label="动图帧率">
              <SegmentedControl<string>
                ariaLabel="GIF 帧率"
                value={gifFps}
                options={[
                  { value: "10", label: "10 fps" },
                  { value: "15", label: "15 fps" },
                  { value: "24", label: "24 fps" },
                ]}
                onChange={setGifFps}
              />
            </FieldRow>

            <FieldRow label="画面宽度" hint="双遍调色板防锯齿">
              <SegmentedControl<string>
                ariaLabel="GIF 宽度"
                value={gifWidth}
                options={[
                  { value: "320", label: "320px" },
                  { value: "480", label: "480px" },
                  { value: "640", label: "640px" },
                  { value: "0", label: "原宽" },
                ]}
                onChange={setGifWidth}
              />
            </FieldRow>
          </>
        )}

        {mode === "screenshot" && (
          <>
            <FieldRow label="截图时刻" hint="拖动上方时间轴选帧">
              <VideoSingleTimeInput
                timeSec={playheadSec}
                totalDuration={totalDuration}
                onChangeTime={(sec) => {
                  pausePlayback();
                  seekMonitorTo(sec);
                }}
                ariaLabel="截图时间码"
              />
            </FieldRow>

            <FieldRow label="图片格式">
              <SegmentedControl<".png" | ".jpg">
                ariaLabel="截图格式"
                value={shotExt}
                options={[
                  { value: ".png", label: "PNG 无损" },
                  { value: ".jpg", label: "JPG 轻巧" },
                ]}
                onChange={setShotExt}
              />
            </FieldRow>
          </>
        )}

        {mode === "insert-frame" && (
          <>
            <FieldRow label="插入图片" hint="PNG / JPG 静帧画面">
              <div className="flex flex-wrap items-center gap-2">
                <span className="flex h-8.5 min-w-0 max-w-sm flex-1 items-center truncate rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 text-[12.5px] text-[var(--foreground)]">
                  {imagePath ? (
                    displayLeafName(imagePath)
                  ) : (
                    <span className="text-[var(--muted-foreground)]">未选择图片</span>
                  )}
                </span>
                <Button
                  variant="outline"
                  size="md"
                  onClick={async () => {
                    const picked = await pickFiles({
                      title: "选择要插入的图片",
                      filters: IMAGE_DIALOG_FILTERS,
                    });
                    if (picked[0]) {
                      setImagePath(picked[0]);
                    }
                  }}
                >
                  {imagePath ? (
                    <FolderOpen className="size-3.5" />
                  ) : (
                    <ImagePlus className="size-3.5" />
                  )}
                  {imagePath ? "更换图片…" : "选择图片…"}
                </Button>
              </div>
            </FieldRow>

            <FieldRow label="插入时刻" hint="拖动上方时间轴选定位置">
              <VideoSingleTimeInput
                timeSec={playheadSec}
                totalDuration={totalDuration}
                onChangeTime={(sec) => {
                  pausePlayback();
                  seekMonitorTo(sec);
                }}
                ariaLabel="插入时刻"
              />
            </FieldRow>

            <FieldRow label="停留时长">
              <div className="inline-flex items-center gap-1.5">
                <NumberField
                  value={insertDurationSec}
                  onValueChange={(val) => {
                    if (!isNull(val) && Number.isFinite(val)) {
                      setInsertDurationSec(clampNumber(val, 0.2, 120));
                    }
                  }}
                  min={0.2}
                  max={120}
                  step={0.5}
                  ariaLabel="停留秒数"
                  className="w-[116px]"
                />
                <span className="text-[12px] text-[var(--muted-foreground)]">秒</span>
              </div>
            </FieldRow>
          </>
        )}

        <FieldRow label="输出位置" hint="默认源文件旁">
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
          disabled={submitting || (mode === "insert-frame" && !imagePath)}
          onClick={() => void handleRun()}
        >
          {mode === "gif"
            ? bakeMetadata && info && info.bakeable.length > 0
              ? "生成 GIF 动图（含烘焙）"
              : "生成 GIF 动图"
            : mode === "screenshot"
              ? bakeMetadata && info && info.bakeable.length > 0
                ? "导出当前帧截图（含烘焙）"
                : "导出当前帧截图"
              : !imagePath
                ? "请先选择图片"
                : bakeMetadata && info && info.bakeable.length > 0
                  ? "插入静帧画面（含烘焙）"
                  : "插入静帧画面"}
        </Button>
      </div>
    </div>
  );
}
