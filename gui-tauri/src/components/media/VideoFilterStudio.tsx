import { useAtom } from "jotai";
import { Eye, Film, Loader2, Play, RotateCcw, Sparkles } from "lucide-react";
import { useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import { VideoTimelineRangeBar } from "@/components/media/VideoRangeTimeline";
import { Button } from "@/components/ui/Button";
import { FieldRow, SurfaceCard } from "@/components/ui/Card";
import { NumberField } from "@/components/ui/NumberField";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { OutputDirField } from "@/components/ui/SettingRow";
import { Slider } from "@/components/ui/Slider";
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
import {
  extractFileExtension,
  isVideoFileExtension,
  type MediaInfoReport,
} from "@/lib/mediaSpec";
import { clampNumber } from "@/lib/timelineSpec";
import {
  DEFAULT_VIDEO_PREVIEW_HEIGHT,
  videoPreviewHeightAtom,
} from "@/store/preferences";
import { isNull } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

export interface VideoFilterStudioProps {
  sourcePath: string;
  info: MediaInfoReport | null;
  bakeMetadata: boolean;
  outDirOverride: string;
  defaultParentDir: string;
  onChangeOutDir: (dir: string) => void;
  onPickOutDir: () => void;
}

type PadRatioChoice = "" | "16:9" | "9:16" | "4:3" | "1:1";
type PadColorChoice = "black" | "white";

/** 预览监视器最小可拖高度（px） */
const MONITOR_MIN_HEIGHT = 200;

/** 预览监视器最大可拖高度（px） */
const MONITOR_MAX_HEIGHT = 680;

/** 舞台四周安全内边距（px） */
const STAGE_PADDING_PX = 12;

/** FFmpeg 静帧兜底最大宽度（px） */
const FALLBACK_MONITOR_WIDTH = 860;

/** 根据视频总时长推导单侧淡入/淡出合理上限（短片不超过全片时长，长片上限 30 秒） */
function totalDurationFn(nativeDur: number, probedDur?: number): number {
  const dur = nativeDur > 0 ? nativeDur : probedDur && probedDur > 0 ? probedDur : 0;
  return dur > 0 ? Number(Math.min(30, dur).toFixed(2)) : 30;
}

/** 与后端 `parse_pad_spec` 完全一致的画幅等比补边尺寸推导 */
function computePaddedDimensions(
  srcW: number,
  srcH: number,
  padRatio: PadRatioChoice,
): { outW: number; outH: number } {
  const baseW = Math.max(2, srcW);
  const baseH = Math.max(2, srcH);
  if (!padRatio) {
    return { outW: baseW, outH: baseH };
  }
  const [numStr, denStr] = padRatio.split(":");
  const num = Number(numStr);
  const den = Number(denStr);
  if (!Number.isFinite(num) || !Number.isFinite(den) || num <= 0 || den <= 0) {
    return { outW: baseW, outH: baseH };
  }
  const targetRatio = num / den;
  const currentRatio = baseW / baseH;
  if (currentRatio < targetRatio) {
    const w = Math.ceil(baseH * targetRatio);
    return { outW: w + (w % 2), outH: baseH + (baseH % 2) };
  }
  const h = Math.ceil(baseW / targetRatio);
  return { outW: baseW + (baseW % 2), outH: h + (h % 2) };
}

/**
 * 可视化视频滤镜与调色工作台：
 * - 实时视频预览舞台 + 胶片时间轴选帧，采用 sRGB SVG `<feComponentTransfer>` + `<feColorMatrix>` 1:1 复现 FFmpeg `vf_eq` 亮度/对比度/饱和度与灰度效果；
 * - 实时呈现画幅比例补边（16:9 / 9:16 / 4:3 / 1:1 黑边或白边）以及首尾黑场淡入淡出曲线；
 * - 「亮度」「对比度」「饱和度」各自独立分行并配备精确数值步进框与单项复位，支持按住「对比原图」。
 */
export function VideoFilterStudio({
  sourcePath,
  info,
  bakeMetadata,
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
}: VideoFilterStudioProps) {
  const { launchTask, launchTaskPipeline, pushToast } = useApp();
  const rawFilterId = useId();
  const svgFilterId = `zpack-eq-${rawFilterId.replace(/[^a-zA-Z0-9_-]/g, "")}`;

  const [storedHeight, setStoredHeight] = useAtom(videoPreviewHeightAtom);
  const [draftHeight, setDraftHeight] = useState<number | null>(null);
  const [resizingMonitor, setResizingMonitor] = useState(false);

  const [streamSession, setStreamSession] = useState<MediaStreamSession | null>(null);
  const [nativeDims, setNativeDims] = useState<{ width: number; height: number } | null>(null);
  const [nativeDuration, setNativeDuration] = useState(0);
  const [useFfmpegFallback, setUseFfmpegFallback] = useState(false);
  const [fallbackFrameUrl, setFallbackFrameUrl] = useState<string | null>(null);
  const [fallbackLoading, setFallbackLoading] = useState(false);

  const [playheadSec, setPlayheadSec] = useState(0);
  const [playing, setPlaying] = useState(false);
  const [muted, setMuted] = useState(false);
  const [compareOriginal, setCompareOriginal] = useState(false);

  // 滤镜与调色参数（数值输入允许编辑期暂空 null，避免受控输入框无法退格清空 0）
  const [fStabilize, setFStabilize] = useState(false);
  const [fDenoise, setFDenoise] = useState(false);
  const [fDeinterlace, setFDeinterlace] = useState(false);
  const [fGray, setFGray] = useState(false);
  const [fReverse, setFReverse] = useState(false);
  const [fPadRatio, setFPadRatio] = useState<PadRatioChoice>("");
  const [fPadColor, setFPadColor] = useState<PadColorChoice>("black");
  const [brightInput, setBrightInput] = useState<number | null>(0);
  const [contrastInput, setContrastInput] = useState<number | null>(100);
  const [satInput, setSatInput] = useState<number | null>(100);
  const [fadeInInput, setFadeInInput] = useState<number | null>(0);
  const [fadeOutInput, setFadeOutInput] = useState<number | null>(0);
  const [fadePreviewStopAt, setFadePreviewStopAt] = useState<number | null>(null);

  const fBright = clampNumber(Math.round(defaultTo(brightInput, 0)), -50, 50);
  const fContrast = clampNumber(Math.round(defaultTo(contrastInput, 100)), 50, 180);
  const fSat = clampNumber(Math.round(defaultTo(satInput, 100)), 0, 200);
  const maxAllowedFade = totalDurationFn(nativeDuration, info?.durationSeconds);
  const fadeInSec = clampNumber(Number((defaultTo(fadeInInput, 0)).toFixed(2)), 0, maxAllowedFade);
  const fadeOutSec = clampNumber(Number((defaultTo(fadeOutInput, 0)).toFixed(2)), 0, maxAllowedFade);

  const [viewportBox, setViewportBox] = useState<{ width: number; height: number }>({
    width: 640,
    height: DEFAULT_VIDEO_PREVIEW_HEIGHT,
  });
  const [submitting, setSubmitting] = useState(false);

  const videoRef = useRef<HTMLVideoElement | null>(null);
  const viewportRef = useRef<HTMLDivElement | null>(null);
  const resizeOriginRef = useRef<{ startY: number; startHeight: number } | null>(null);
  const latestHeightRef = useRef<number | null>(null);
  const pendingSeekRef = useRef<number | null>(null);
  const fallbackSeqRef = useRef(0);

  const monitorHeight = clampNumber(
    defaultTo(defaultTo(draftHeight, storedHeight), DEFAULT_VIDEO_PREVIEW_HEIGHT),
    MONITOR_MIN_HEIGHT,
    MONITOR_MAX_HEIGHT,
  );

  const frameDims = useMemo(() => {
    const infoW = info?.displayWidth || info?.video?.width || 0;
    const infoH = info?.displayHeight || info?.video?.height || 0;
    if (infoW > 0 && infoH > 0) {
      return { width: Math.round(infoW), height: Math.round(infoH) };
    }
    if (nativeDims && nativeDims.width > 0 && nativeDims.height > 0) {
      return { width: Math.round(nativeDims.width), height: Math.round(nativeDims.height) };
    }
    return null;
  }, [info, nativeDims]);

  const totalDuration =
    nativeDuration > 0
      ? nativeDuration
      : info?.durationSeconds && info.durationSeconds > 0
        ? info.durationSeconds
        : 0;

  // 监听预览容器宽高以计算画幅补边舞台缩放比
  useEffect(() => {
    const el = viewportRef.current;
    if (!el) {
      return;
    }
    const sync = () => {
      const rect = el.getBoundingClientRect();
      if (rect.width > 0 && rect.height > 0) {
        setViewportBox({ width: rect.width, height: rect.height });
      }
    };
    sync();
    const observer = new ResizeObserver(sync);
    observer.observe(el);
    return () => observer.disconnect();
  }, [monitorHeight]);

  // 切换视频源时打开 `zmedia` 流句柄
  useEffect(() => {
    pendingSeekRef.current = null;
    setPlaying(false);
    setPlayheadSec(0);
    setNativeDims(null);
    setNativeDuration(0);
    setUseFfmpegFallback(false);
    setFallbackFrameUrl(null);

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

  // 播放期间 60fps 同步时间轴指针、淡入片段试听自动停机与音画同步淡入淡出音量
  useEffect(() => {
    if (!playing || useFfmpegFallback) {
      if (videoRef.current) {
        videoRef.current.volume = 1;
      }
      return;
    }
    let rafId = 0;
    const sync = () => {
      const el = videoRef.current;
      if (el) {
        const cur = el.currentTime;
        setPlayheadSec(cur);

        if (!isNull(fadePreviewStopAt) && cur >= fadePreviewStopAt) {
          el.pause();
          setFadePreviewStopAt(null);
          setPlaying(false);
          el.volume = 1;
          return;
        }

        if (compareOriginal) {
          el.volume = 1;
        } else {
          let audioGain = 1;
          if (fadeInSec > 0 && cur < fadeInSec) {
            audioGain = Math.min(audioGain, clampNumber(cur / fadeInSec, 0, 1));
          }
          if (
            fadeOutSec > 0 &&
            totalDuration > fadeOutSec &&
            cur > totalDuration - fadeOutSec
          ) {
            audioGain = Math.min(
              audioGain,
              clampNumber((totalDuration - cur) / fadeOutSec, 0, 1),
            );
          }
          el.volume = clampNumber(audioGain, 0, 1);
        }
      }
      rafId = window.requestAnimationFrame(sync);
    };
    rafId = window.requestAnimationFrame(sync);
    return () => {
      window.cancelAnimationFrame(rafId);
      if (videoRef.current) {
        videoRef.current.volume = 1;
      }
    };
  }, [
    compareOriginal,
    fadeInSec,
    fadeOutSec,
    fadePreviewStopAt,
    playing,
    totalDuration,
    useFfmpegFallback,
  ]);

  const pausePlayback = useCallback(() => {
    const el = videoRef.current;
    if (el && !el.paused) {
      el.pause();
    }
    setFadePreviewStopAt(null);
    setPlaying(false);
  }, []);

  const togglePlay = useCallback(() => {
    setFadePreviewStopAt(null);
    if (useFfmpegFallback || totalDuration <= 0) {
      return;
    }
    const el = videoRef.current;
    if (!el) {
      return;
    }
    if (el.paused) {
      if (el.currentTime >= totalDuration - 0.04) {
        el.currentTime = 0;
        setPlayheadSec(0);
      }
      void el.play().catch(() => {});
    } else {
      el.pause();
    }
  }, [totalDuration, useFfmpegFallback]);

  // 一键试听/预览片头淡入或片尾淡出（对超长视频无需手工去时间轴末端找最后几秒）
  const previewFadeSegment = useCallback(
    (which: "in" | "out") => {
      if (useFfmpegFallback || totalDuration <= 0) {
        if (which === "in") {
          seekMonitorTo(Math.min(totalDuration, fadeInSec * 0.4));
        } else {
          seekMonitorTo(Math.max(0, totalDuration - fadeOutSec * 0.6));
        }
        return;
      }
      const el = videoRef.current;
      if (!el) {
        return;
      }
      if (which === "in" && fadeInSec > 0) {
        setFadePreviewStopAt(Math.min(totalDuration, fadeInSec + 1.0));
        el.currentTime = 0;
        setPlayheadSec(0);
        void el.play().catch(() => {});
      } else if (which === "out" && fadeOutSec > 0) {
        setFadePreviewStopAt(null);
        const leadIn = Math.max(0, totalDuration - fadeOutSec - 1.0);
        el.currentTime = leadIn;
        setPlayheadSec(leadIn);
        void el.play().catch(() => {});
      }
    },
    [fadeInSec, fadeOutSec, seekMonitorTo, totalDuration, useFfmpegFallback],
  );

  // 监视器底边拖拽缩放高度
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

  // 计算补边后外框与原画面内框在预览监视器中的精确像素尺寸
  const stageLayout = useMemo(() => {
    const availW = Math.max(120, viewportBox.width - STAGE_PADDING_PX * 2);
    const availH = Math.max(100, monitorHeight - STAGE_PADDING_PX * 2);
    if (!frameDims || frameDims.width <= 0 || frameDims.height <= 0) {
      return {
        canvasW: Math.round(availW * 0.78),
        canvasH: Math.round(availH * 0.86),
        innerW: Math.round(availW * 0.78),
        innerH: Math.round(availH * 0.86),
        isPadded: false,
      };
    }
    const activePadRatio: PadRatioChoice = compareOriginal ? "" : fPadRatio;
    const { outW, outH } = computePaddedDimensions(
      frameDims.width,
      frameDims.height,
      activePadRatio,
    );
    const outerScale = Math.min(availW / outW, availH / outH);
    const canvasW = Math.max(48, Math.round(outW * outerScale));
    const canvasH = Math.max(48, Math.round(outH * outerScale));
    const innerScale = Math.min(canvasW / frameDims.width, canvasH / frameDims.height);
    const innerW = Math.max(24, Math.round(frameDims.width * innerScale));
    const innerH = Math.max(24, Math.round(frameDims.height * innerScale));
    return {
      canvasW,
      canvasH,
      innerW,
      innerH,
      isPadded: Boolean(activePadRatio) && (outW !== frameDims.width || outH !== frameDims.height),
    };
  }, [compareOriginal, fPadRatio, frameDims, monitorHeight, viewportBox.width]);

  // FFmpeg `vf_eq` 线性传递参数：out = (in - 0.5) * contrast + 0.5 + brightness
  const brightNorm = clampNumber(fBright / 100, -1, 1);
  const contrastNorm = clampNumber(fContrast / 100, 0, 3);
  const satNorm = fGray ? 0 : clampNumber(fSat / 100, 0, 3);
  const eqSlope = Number(contrastNorm.toFixed(4));
  const eqIntercept = Number((0.5 * (1 - contrastNorm) + brightNorm).toFixed(4));

  const hasColorGrading = fBright !== 0 || fContrast !== 100 || fSat !== 100 || fGray;
  const hasAnyFilter =
    hasColorGrading ||
    fStabilize ||
    fDenoise ||
    fDeinterlace ||
    fReverse ||
    Boolean(fPadRatio) ||
    fadeInSec > 0 ||
    fadeOutSec > 0;

  // 首尾黑场淡入淡出实时预览不透明度（静止停在 00:00 调参时不强制全黑遮死画面，播放或拖动进入区间时实时过渡）
  const fadeBlackOpacity = useMemo(() => {
    if (compareOriginal) {
      return 0;
    }
    if (!playing && playheadSec <= 0.005) {
      return 0;
    }
    let visibleFactor = 1;
    if (fadeInSec > 0 && playheadSec < fadeInSec) {
      visibleFactor = Math.min(visibleFactor, clampNumber(playheadSec / fadeInSec, 0, 1));
    }
    if (
      fadeOutSec > 0 &&
      totalDuration > 0 &&
      playheadSec > Math.max(0, totalDuration - fadeOutSec)
    ) {
      const remain = Math.max(0, totalDuration - playheadSec);
      visibleFactor = Math.min(visibleFactor, clampNumber(remain / fadeOutSec, 0, 1));
    }
    return Number((1 - visibleFactor).toFixed(3));
  }, [compareOriginal, fadeInSec, fadeOutSec, playheadSec, playing, totalDuration]);

  const handleResetAll = () => {
    setFStabilize(false);
    setFDenoise(false);
    setFDeinterlace(false);
    setFGray(false);
    setFReverse(false);
    setFPadRatio("");
    setFPadColor("black");
    setBrightInput(0);
    setContrastInput(100);
    setSatInput(100);
    setFadeInInput(0);
    setFadeOutInput(0);
    setFadePreviewStopAt(null);
  };

  const handleRunFilter = async () => {
    if (!hasAnyFilter) {
      pushToast("warning", "请至少启用或调整一项滤镜调色参数");
      return;
    }
    pausePlayback();
    setSubmitting(true);
    try {
      const ext = extractFileExtension(sourcePath) || ".mp4";
      const outputPath = await computeSuffixedOutput(sourcePath, `-fx${ext}`, outDirOverride);
      if (!outputPath) {
        pushToast("error", "无法推导输出路径");
        return;
      }

      const args = ["media", "filter", sourcePath, outputPath];
      if (fReverse) args.push("--reverse");
      if (fDeinterlace) args.push("--deinterlace");
      if (fDenoise) args.push("--denoise");
      if (fGray) args.push("--grayscale");
      if (fStabilize) args.push("--stabilize");
      if (fPadRatio) args.push("--pad", `${fPadRatio}:${fPadColor}`);
      if (fadeInSec > 0) args.push("--fade-in", Number(fadeInSec.toFixed(2)).toString());
      if (fadeOutSec > 0) args.push("--fade-out", Number(fadeOutSec.toFixed(2)).toString());
      if (fBright !== 0) args.push("--brightness", (fBright / 100).toFixed(2));
      if (fContrast !== 100) args.push("--contrast", (fContrast / 100).toFixed(2));
      if (!fGray && fSat !== 100) args.push("--saturation", (fSat / 100).toFixed(2));

      const folder = await resolveParentDir(outputPath);
      const canBake = Boolean(bakeMetadata && info && info.bakeable.length > 0);
      const productExt = extractFileExtension(outputPath);

      if (canBake && isVideoFileExtension(productExt)) {
        await launchTaskPipeline({
          title: displayLeafName(sourcePath),
          verb: "滤镜调色并烘焙",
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
          verb: "滤镜调色",
          summarizeKind: "media-studio",
          args,
          workingDir: folder,
          folder,
          product: outputPath,
        });
      }
    } finally {
      setSubmitting(false);
    }
  };

  const mediaFilterStyle =
    hasColorGrading && !compareOriginal
      ? { filter: `url(#${svgFilterId})` }
      : undefined;

  return (
    <div className="mt-3.5 space-y-4">
      {/* 内联零尺寸 sRGB SVG 滤镜：1:1 对应 FFmpeg `vf_eq` 线性亮度偏移、中心对比度与饱和度矩阵 */}
      <svg
        width="0"
        height="0"
        aria-hidden="true"
        className="pointer-events-none fixed opacity-0"
      >
        <defs>
          <filter id={svgFilterId} colorInterpolationFilters="sRGB">
            <feComponentTransfer>
              <feFuncR type="linear" slope={eqSlope} intercept={eqIntercept} />
              <feFuncG type="linear" slope={eqSlope} intercept={eqIntercept} />
              <feFuncB type="linear" slope={eqSlope} intercept={eqIntercept} />
            </feComponentTransfer>
            <feColorMatrix type="saturate" values={String(satNorm)} />
          </filter>
        </defs>
      </svg>

      {/* 实时滤镜调色视频监视器 + 胶片时间轴 */}
      <SurfaceCard
        className={cn(
          "overflow-hidden transition-[border-color] duration-120",
          resizingMonitor &&
            "border-[var(--primary)] ring-2 ring-[color-mix(in_srgb,var(--primary)_14%,transparent)]",
        )}
      >
        <div
          ref={viewportRef}
          onClick={togglePlay}
          style={{ height: `${monitorHeight}px` }}
          className="group/monitor relative flex w-full cursor-pointer items-center justify-center overflow-hidden bg-[#0a0e16]"
        >
          {streamSession || fallbackFrameUrl ? (
            <div
              style={{
                width: `${stageLayout.canvasW}px`,
                height: `${stageLayout.canvasH}px`,
                backgroundColor:
                  !compareOriginal && fPadRatio
                    ? fPadColor === "white"
                      ? "#ffffff"
                      : "#000000"
                    : "transparent",
              }}
              className={cn(
                "relative flex items-center justify-center overflow-hidden select-none",
                stageLayout.isPadded && "ring-1 ring-white/18",
              )}
            >
              <div
                style={{
                  width: `${stageLayout.innerW}px`,
                  height: `${stageLayout.innerH}px`,
                }}
                className="relative overflow-hidden"
              >
                {!useFfmpegFallback && streamSession ? (
                  <video
                    ref={videoRef}
                    crossOrigin="anonymous"
                    src={streamSession.url}
                    muted={muted}
                    playsInline
                    preload="metadata"
                    style={mediaFilterStyle}
                    onLoadedMetadata={(event) => {
                      const el = event.currentTarget;
                      if (el.videoWidth > 0 && el.videoHeight > 0) {
                        setNativeDims({ width: el.videoWidth, height: el.videoHeight });
                      }
                      if (Number.isFinite(el.duration) && el.duration > 0) {
                        setNativeDuration(el.duration);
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
                    className="block h-full w-full select-none object-fill"
                  />
                ) : fallbackFrameUrl ? (
                  <img
                    src={fallbackFrameUrl}
                    alt="滤镜调色画面预览"
                    draggable={false}
                    style={mediaFilterStyle}
                    className="block h-full w-full select-none object-fill"
                  />
                ) : null}
              </div>

              {/* 实时黑场淡入 / 淡出遮罩预览 */}
              {fadeBlackOpacity > 0.005 && (
                <div
                  style={{ opacity: fadeBlackOpacity }}
                  className="pointer-events-none absolute inset-0 bg-black"
                />
              )}
            </div>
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
                  <span className="text-[12px]">拖动下方时间轴预览调色效果</span>
                </>
              )}
            </div>
          )}

          {!playing && (streamSession || fallbackFrameUrl) && !resizingMonitor && (
            <div className="pointer-events-none absolute top-1/2 left-1/2 z-10 flex h-11 w-11 -translate-x-1/2 -translate-y-1/2 items-center justify-center rounded-full bg-black/52 text-white ring-1 ring-white/20 backdrop-blur-sm transition-transform duration-150 group-hover/monitor:scale-105">
              <Play className="ml-0.5 h-5 w-5 fill-current" />
            </div>
          )}

          {/* 底边上下缩放拖拽条 */}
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
          rangeEnabled={false}
          extraRightSlot={
            hasAnyFilter ? (
              <div className="flex items-center gap-1.5">
                <button
                  type="button"
                  onPointerDown={() => setCompareOriginal(true)}
                  onPointerUp={() => setCompareOriginal(false)}
                  onPointerLeave={() => setCompareOriginal(false)}
                  onPointerCancel={() => setCompareOriginal(false)}
                  title="按住临时查看未调色原画面"
                  className={cn(
                    "inline-flex h-7 cursor-pointer items-center gap-1 rounded-md border px-2 text-[11.5px] transition-colors select-none",
                    compareOriginal
                      ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] font-medium text-[var(--primary)]"
                      : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:text-[var(--foreground)]",
                  )}
                >
                  <Eye className="size-3.5" />
                  对比原图
                </button>
                <button
                  type="button"
                  onClick={handleResetAll}
                  className="inline-flex h-7 cursor-pointer items-center gap-1 rounded-md border border-[var(--border)] bg-[var(--surface)] px-2 text-[11.5px] text-[var(--muted-foreground)] transition-colors hover:text-[var(--foreground)]"
                >
                  <RotateCcw className="size-3.25" />
                  全部重置
                </button>
              </div>
            ) : null
          }
        />
      </SurfaceCard>

      {/* 滤镜与独立色彩滑杆面板 */}
      <SurfaceCard className="divide-y divide-[var(--border)] overflow-hidden">
        <FieldRow label="画面增强" hint="可多选叠加">
          <div className="flex flex-wrap gap-1.5">
            {[
              { label: "视频防抖", active: fStabilize, toggle: () => setFStabilize((v) => !v) },
              { label: "画面降噪", active: fDenoise, toggle: () => setFDenoise((v) => !v) },
              { label: "去隔行", active: fDeinterlace, toggle: () => setFDeinterlace((v) => !v) },
              { label: "黑白灰度", active: fGray, toggle: () => setFGray((v) => !v) },
              { label: "视频倒放", active: fReverse, toggle: () => setFReverse((v) => !v) },
            ].map((item) => (
              <button
                key={item.label}
                type="button"
                onClick={item.toggle}
                className={cn(
                  "h-7.5 cursor-pointer rounded-md border px-2.5 text-[12px] transition-colors",
                  item.active
                    ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] font-medium text-[var(--primary)]"
                    : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:text-[var(--foreground)]",
                )}
              >
                {item.label}
              </button>
            ))}
          </div>
        </FieldRow>

        <FieldRow label="画幅填充" hint="等比补边不裁切">
          <div className="flex flex-wrap items-center gap-2">
            <SegmentedControl<PadRatioChoice>
              ariaLabel="目标画幅比例"
              value={fPadRatio}
              options={[
                { value: "", label: "不填充" },
                { value: "16:9", label: "16:9" },
                { value: "9:16", label: "9:16 竖屏" },
                { value: "4:3", label: "4:3" },
                { value: "1:1", label: "1:1" },
              ]}
              onChange={setFPadRatio}
            />
            {fPadRatio && (
              <SegmentedControl<PadColorChoice>
                ariaLabel="填充底色"
                value={fPadColor}
                options={[
                  { value: "black", label: "黑边" },
                  { value: "white", label: "白边" },
                ]}
                onChange={setFPadColor}
              />
            )}
          </div>
        </FieldRow>

        <FieldRow label="亮度">
          <div className="flex flex-wrap items-center gap-3">
            <Slider
              value={fBright}
              min={-50}
              max={50}
              step={1}
              ariaLabel="亮度调节"
              onChange={(val) => setBrightInput(val)}
              className="max-w-[240px] min-w-[140px] flex-1"
            />
            <div className="inline-flex items-center gap-1.5">
              <NumberField
                value={brightInput}
                onValueChange={(val) =>
                  setBrightInput(
                    isNull(val) ? null : clampNumber(Math.round(val), -50, 50),
                  )
                }
                min={-50}
                max={50}
                step={1}
                placeholder="0"
                ariaLabel="亮度百分比"
                className="w-[108px]"
              />
              <span className="text-[12px] text-[var(--muted-foreground)]">%</span>
            </div>
            {fBright !== 0 && (
              <button
                type="button"
                onClick={() => setBrightInput(0)}
                className="cursor-pointer text-[11.5px] text-[var(--muted-foreground)] hover:text-[var(--foreground)]"
              >
                复位
              </button>
            )}
          </div>
        </FieldRow>

        <FieldRow label="对比度">
          <div className="flex flex-wrap items-center gap-3">
            <Slider
              value={fContrast}
              min={50}
              max={180}
              step={1}
              ariaLabel="对比度调节"
              onChange={(val) => setContrastInput(val)}
              className="max-w-[240px] min-w-[140px] flex-1"
            />
            <div className="inline-flex items-center gap-1.5">
              <NumberField
                value={contrastInput}
                onValueChange={(val) =>
                  setContrastInput(
                    isNull(val) ? null : clampNumber(Math.round(val), 50, 180),
                  )
                }
                min={50}
                max={180}
                step={1}
                placeholder="100"
                ariaLabel="对比度百分比"
                className="w-[108px]"
              />
              <span className="text-[12px] text-[var(--muted-foreground)]">%</span>
            </div>
            {fContrast !== 100 && (
              <button
                type="button"
                onClick={() => setContrastInput(100)}
                className="cursor-pointer text-[11.5px] text-[var(--muted-foreground)] hover:text-[var(--foreground)]"
              >
                复位
              </button>
            )}
          </div>
        </FieldRow>

        <FieldRow label="饱和度" hint={fGray ? "黑白灰度下已置零" : undefined}>
          <div className="flex flex-wrap items-center gap-3">
            <Slider
              value={fGray ? 0 : fSat}
              min={0}
              max={200}
              step={1}
              disabled={fGray}
              ariaLabel="饱和度调节"
              onChange={(val) => setSatInput(val)}
              className="max-w-[240px] min-w-[140px] flex-1"
            />
            <div className="inline-flex items-center gap-1.5">
              <NumberField
                value={fGray ? 0 : satInput}
                onValueChange={(val) =>
                  setSatInput(
                    isNull(val) ? null : clampNumber(Math.round(val), 0, 200),
                  )
                }
                min={0}
                max={200}
                step={1}
                placeholder="100"
                disabled={fGray}
                ariaLabel="饱和度百分比"
                className="w-[108px]"
              />
              <span className="text-[12px] text-[var(--muted-foreground)]">%</span>
            </div>
            {!fGray && fSat !== 100 && (
              <button
                type="button"
                onClick={() => setSatInput(100)}
                className="cursor-pointer text-[11.5px] text-[var(--muted-foreground)] hover:text-[var(--foreground)]"
              >
                复位
              </button>
            )}
          </div>
        </FieldRow>

        <FieldRow label="片头淡入" hint="从黑场渐显并淡入声音">
          <div className="flex flex-wrap items-center gap-3">
            <Slider
              value={Math.min(15, fadeInSec)}
              min={0}
              max={Math.min(15, maxAllowedFade)}
              step={0.5}
              ariaLabel="片头淡入时长滑杆"
              onChange={(val) => setFadeInInput(val)}
              className="max-w-[240px] min-w-[140px] flex-1"
            />
            <div className="inline-flex items-center gap-1.5">
              <NumberField
                value={fadeInInput}
                onValueChange={(val) =>
                  setFadeInInput(
                    isNull(val) ? null : clampNumber(Number(val.toFixed(2)), 0, maxAllowedFade),
                  )
                }
                min={0}
                max={maxAllowedFade}
                step={0.5}
                smallStep={0.1}
                format={{ maximumFractionDigits: 2 }}
                placeholder="0"
                ariaLabel="片头淡入秒数"
                className="w-[108px]"
              />
              <span className="text-[12px] text-[var(--muted-foreground)]">秒</span>
            </div>
            {fadeInSec > 0 && (
              <>
                <button
                  type="button"
                  onClick={() => previewFadeSegment("in")}
                  className="inline-flex h-7 cursor-pointer items-center gap-1 rounded-md border border-[var(--border)] bg-[var(--surface)] px-2 text-[11.5px] text-[var(--foreground)] transition-colors hover:border-[var(--primary)] hover:text-[var(--primary)]"
                >
                  <Play className="size-3 fill-current" />
                  预览淡入
                </button>
                <button
                  type="button"
                  onClick={() => setFadeInInput(0)}
                  className="cursor-pointer text-[11.5px] text-[var(--muted-foreground)] hover:text-[var(--foreground)]"
                >
                  复位
                </button>
              </>
            )}
          </div>
        </FieldRow>

        <FieldRow label="片尾淡出" hint="渐隐至黑场并淡出声音">
          <div className="flex flex-wrap items-center gap-3">
            <Slider
              value={Math.min(15, fadeOutSec)}
              min={0}
              max={Math.min(15, maxAllowedFade)}
              step={0.5}
              ariaLabel="片尾淡出时长滑杆"
              onChange={(val) => setFadeOutInput(val)}
              className="max-w-[240px] min-w-[140px] flex-1"
            />
            <div className="inline-flex items-center gap-1.5">
              <NumberField
                value={fadeOutInput}
                onValueChange={(val) =>
                  setFadeOutInput(
                    isNull(val) ? null : clampNumber(Number(val.toFixed(2)), 0, maxAllowedFade),
                  )
                }
                min={0}
                max={maxAllowedFade}
                step={0.5}
                smallStep={0.1}
                format={{ maximumFractionDigits: 2 }}
                placeholder="0"
                ariaLabel="片尾淡出秒数"
                className="w-[108px]"
              />
              <span className="text-[12px] text-[var(--muted-foreground)]">秒</span>
            </div>
            {fadeOutSec > 0 && (
              <>
                <button
                  type="button"
                  onClick={() => previewFadeSegment("out")}
                  className="inline-flex h-7 cursor-pointer items-center gap-1 rounded-md border border-[var(--border)] bg-[var(--surface)] px-2 text-[11.5px] text-[var(--foreground)] transition-colors hover:border-[var(--primary)] hover:text-[var(--primary)]"
                >
                  <Play className="size-3 fill-current" />
                  预览淡出
                </button>
                <button
                  type="button"
                  onClick={() => setFadeOutInput(0)}
                  className="cursor-pointer text-[11.5px] text-[var(--muted-foreground)] hover:text-[var(--foreground)]"
                >
                  复位
                </button>
              </>
            )}
          </div>
        </FieldRow>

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
          disabled={submitting || !hasAnyFilter}
          onClick={() => void handleRunFilter()}
        >
          <Sparkles className="size-4" />
          {!hasAnyFilter
            ? "请选择滤镜或调整色彩"
            : bakeMetadata && info && info.bakeable.length > 0
              ? "应用滤镜调色（含烘焙）"
              : "应用滤镜调色"}
        </Button>
      </div>
    </div>
  );
}
