import { useAtom } from "jotai";
import {
  Loader2,
  Pause,
  Play,
  Repeat,
  RotateCcw,
  SkipBack,
  SkipForward,
  StepBack,
  StepForward,
  Volume2,
  VolumeX,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { VideoPlayhead } from "@/components/media/VideoPlayhead";
import { Button } from "@/components/ui/Button";
import { FieldRow, SurfaceCard } from "@/components/ui/Card";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { Select } from "@/components/ui/Select";
import { OutputDirField } from "@/components/ui/SettingRow";
import { useApp } from "@/context/AppContext";
import {
  closeMediaStream,
  computeSuffixedOutput,
  extractAudioWaveformPeaks,
  openMediaStreamUrl,
  resolveParentDir,
  transcodeAudioPreviewBlobUrl,
  type AudioWaveformEnvelope,
  type MediaStreamSession,
} from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { displayLeafName } from "@/lib/format";
import {
  AUDIO_FORMAT_OPTIONS,
  extractFileExtension,
  type AudioFormatExt,
  type MediaInfoReport,
} from "@/lib/mediaSpec";
import {
  TIMECODE_INPUT_CLASS,
  buildRulerScale,
  clampNumber,
  formatPreciseTimecode,
  parseTimecodeText,
  splitPreciseTimecode,
  type TimelineDragKind,
} from "@/lib/timelineSpec";
import {
  DEFAULT_AUDIO_PREVIEW_HEIGHT,
  audioPreviewHeightAtom,
} from "@/store/preferences";
import { isNull } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

export interface AudioClipStudioProps {
  sourcePath: string;
  info: MediaInfoReport | null;
  outDirOverride: string;
  defaultParentDir: string;
  onChangeOutDir: (dir: string) => void;
  onPickOutDir: () => void;
}

/** 后端高分辨率波形包络采样槽数（高分屏 Canvas 按实际像素宽度重采样） */
const WAVEFORM_BUCKET_COUNT = 480;

/** 波形 Canvas 柱条像素宽度（px）与间隔（px） */
const WAVEFORM_BAR_PX = 2;
const WAVEFORM_GAP_PX = 1;

/** 将 HEX 主题色（如 `#376db5`）解析为 `r, g, b` 三元组，便于 Canvas 叠加多层透明度 */
function parseCssColorRgb(rawColor: string): [number, number, number] {
  const trimmed = rawColor.trim();
  const hexMatch = /^#([0-9a-f]{3}|[0-9a-f]{6})$/i.exec(trimmed);
  if (hexMatch) {
    const hex = hexMatch[1];
    if (hex.length === 3) {
      return [
        parseInt(hex[0] + hex[0], 16),
        parseInt(hex[1] + hex[1], 16),
        parseInt(hex[2] + hex[2], 16),
      ];
    }
    return [
      parseInt(hex.slice(0, 2), 16),
      parseInt(hex.slice(2, 4), 16),
      parseInt(hex.slice(4, 6), 16),
    ];
  }
  const rgbMatch = /rgba?\(\s*([\d.]+)\s*[,\s]\s*([\d.]+)\s*[,\s]\s*([\d.]+)/i.exec(trimmed);
  if (rgbMatch) {
    return [Number(rgbMatch[1]), Number(rgbMatch[2]), Number(rgbMatch[3])];
  }
  return [55, 109, 181];
}

function drawRoundedBar(
  ctx: CanvasRenderingContext2D,
  x: number,
  y: number,
  width: number,
  height: number,
  radius: number,
) {
  const r = Math.min(radius, width / 2, height / 2);
  ctx.beginPath();
  ctx.moveTo(x + r, y);
  ctx.lineTo(x + width - r, y);
  ctx.quadraticCurveTo(x + width, y, x + width, y + r);
  ctx.lineTo(x + width, y + height - r);
  ctx.quadraticCurveTo(x + width, y + height, x + width - r, y + height);
  ctx.lineTo(x + r, y + height);
  ctx.quadraticCurveTo(x, y + height, x, y + height - r);
  ctx.lineTo(x, y + r);
  ctx.quadraticCurveTo(x, y, x + r, y);
  ctx.closePath();
  ctx.fill();
}

/**
 * 专业 DAW 风格高分屏双层波形 Canvas：
 * - 自适应浅色 / 深色主题底色与柔和电平参考线；
 * - 每根 `2px` 锐利声波条同时绘制「外层瞬态峰值 + 内层 RMS 响度主体」，静音自然回落为细平基线；
 * - 实时区分「已裁掉区 / 选中未播 / 选中已播」三段视觉层次，60fps 零 DOM 节点抖动。
 */
function WaveformCanvas({
  envelope,
  startPercent,
  endPercent,
  playheadPercent,
}: {
  envelope: AudioWaveformEnvelope;
  startPercent: number;
  endPercent: number;
  playheadPercent: number;
}) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const [canvasSize, setCanvasSize] = useState({ width: 0, height: 0 });
  const [themeRevision, setThemeRevision] = useState(0);

  // 监听容器尺寸变化（含窗口缩放与底边拉伸高度）
  useEffect(() => {
    const node = containerRef.current;
    if (!node) {
      return;
    }
    const updateSize = () => {
      const rect = node.getBoundingClientRect();
      setCanvasSize((prev) =>
        prev.width === Math.round(rect.width) && prev.height === Math.round(rect.height)
          ? prev
          : { width: Math.round(rect.width), height: Math.round(rect.height) },
      );
    };
    updateSize();
    const observer = new ResizeObserver(updateSize);
    observer.observe(node);
    return () => observer.disconnect();
  }, []);

  // 监听浅色 / 深色主题切换，及时重绘 Canvas 配色
  useEffect(() => {
    const observer = new MutationObserver(() => {
      setThemeRevision((rev) => rev + 1);
    });
    observer.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["class", "style"],
    });
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    const canvas = canvasRef.current;
    const { width, height } = canvasSize;
    if (!canvas || width <= 0 || height <= 0) {
      return;
    }
    const dpr = Math.max(1, Math.min(3, window.devicePixelRatio || 1));
    const pixelWidth = Math.round(width * dpr);
    const pixelHeight = Math.round(height * dpr);
    if (canvas.width !== pixelWidth || canvas.height !== pixelHeight) {
      canvas.width = pixelWidth;
      canvas.height = pixelHeight;
    }
    const ctx = canvas.getContext("2d");
    if (!ctx) {
      return;
    }

    ctx.save();
    ctx.scale(dpr, dpr);
    ctx.clearRect(0, 0, width, height);

    const isDark = document.documentElement.classList.contains("dark");
    const rootStyle = getComputedStyle(document.documentElement);
    const [pr, pg, pb] = parseCssColorRgb(rootStyle.getPropertyValue("--primary") || "#376db5");

    const midY = height / 2;
    const padX = 6;
    const innerWidth = Math.max(1, width - padX * 2);
    const maxHalfH = Math.max(8, (height - 18) / 2);

    // 1. 选中区间极淡主题底晕（与未选区拉开层次）
    const selLeftX = (startPercent / 100) * width;
    const selRightX = (endPercent / 100) * width;
    if (selRightX > selLeftX) {
      ctx.fillStyle = isDark
        ? `rgba(${pr}, ${pg}, ${pb}, 0.08)`
        : `rgba(${pr}, ${pg}, ${pb}, 0.055)`;
      ctx.fillRect(selLeftX, 0, selRightX - selLeftX, height);
    }

    // 2. 柔和的 ±50% 水平参考虚线 + 中心零电平轴线
    ctx.save();
    ctx.strokeStyle = isDark ? "rgba(255, 255, 255, 0.05)" : "rgba(15, 23, 42, 0.055)";
    ctx.lineWidth = 1;
    ctx.setLineDash([2, 4]);
    for (const ratio of [-0.55, 0.55]) {
      const refY = Math.round(midY + ratio * maxHalfH) + 0.5;
      ctx.beginPath();
      ctx.moveTo(0, refY);
      ctx.lineTo(width, refY);
      ctx.stroke();
    }
    ctx.restore();

    const zeroY = Math.round(midY) + 0.5;
    ctx.strokeStyle = isDark ? "rgba(255, 255, 255, 0.10)" : "rgba(15, 23, 42, 0.10)";
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.moveTo(0, zeroY);
    ctx.lineTo(width, zeroY);
    ctx.stroke();

    // 3. 按精确像素步距重采样并绘制双层波形（外层 Peak + 内层 RMS）
    const stride = WAVEFORM_BAR_PX + WAVEFORM_GAP_PX;
    const barCount = Math.max(16, Math.floor((innerWidth + WAVEFORM_GAP_PX) / stride));
    const totalBarsWidth = barCount * stride - WAVEFORM_GAP_PX;
    const startOffsetX = (width - totalBarsWidth) / 2;

    const srcPeaks = envelope.peaks;
    const srcRms = envelope.rms;
    const srcLen = srcPeaks.length;

    const mutedPeakColor = isDark ? "rgba(148, 163, 184, 0.20)" : "rgba(100, 116, 139, 0.22)";
    const mutedRmsColor = isDark ? "rgba(148, 163, 184, 0.34)" : "rgba(100, 116, 139, 0.36)";
    const selectedPeakColor = isDark
      ? `rgba(${pr}, ${pg}, ${pb}, 0.34)`
      : `rgba(${pr}, ${pg}, ${pb}, 0.28)`;
    const selectedRmsColor = isDark
      ? `rgba(${pr}, ${pg}, ${pb}, 0.72)`
      : `rgba(${pr}, ${pg}, ${pb}, 0.64)`;
    const playedPeakColor = isDark
      ? `rgba(${pr}, ${pg}, ${pb}, 0.54)`
      : `rgba(${pr}, ${pg}, ${pb}, 0.46)`;
    const playedRmsColor = `rgb(${pr}, ${pg}, ${pb})`;

    for (let barIdx = 0; barIdx < barCount; barIdx += 1) {
      const fromSrc = Math.floor((barIdx / barCount) * srcLen);
      const toSrc = Math.max(
        fromSrc + 1,
        Math.min(srcLen, Math.floor(((barIdx + 1) / barCount) * srcLen)),
      );
      let peakVal = 0;
      let rmsSum = 0;
      for (let idx = fromSrc; idx < toSrc; idx += 1) {
        if (srcPeaks[idx] > peakVal) {
          peakVal = srcPeaks[idx];
        }
        rmsSum += defaultTo(srcRms[idx], 0);
      }
      const rmsVal = Math.min(peakVal, rmsSum / Math.max(1, toSrc - fromSrc));

      const x = startOffsetX + barIdx * stride;
      const barCenterPct = ((x + WAVEFORM_BAR_PX / 2) / width) * 100;
      const inSelected = barCenterPct >= startPercent && barCenterPct <= endPercent;
      const isPlayed = inSelected && barCenterPct <= playheadPercent;

      // 静音段仅画 1.5px 极细基线点，真实还原说话停顿与留白呼吸感
      const peakHeight = peakVal <= 0.001 ? 1.5 : Math.max(2, peakVal * maxHalfH * 2);
      const peakTop = midY - peakHeight / 2;

      ctx.fillStyle = !inSelected
        ? mutedPeakColor
        : isPlayed
          ? playedPeakColor
          : selectedPeakColor;
      drawRoundedBar(ctx, x, peakTop, WAVEFORM_BAR_PX, peakHeight, 1);

      if (rmsVal > 0.01) {
        const rmsHeight = Math.max(2, Math.min(peakHeight, rmsVal * maxHalfH * 2));
        const rmsTop = midY - rmsHeight / 2;
        ctx.fillStyle = !inSelected
          ? mutedRmsColor
          : isPlayed
            ? playedRmsColor
            : selectedRmsColor;
        drawRoundedBar(ctx, x, rmsTop, WAVEFORM_BAR_PX, rmsHeight, 1);
      }
    }

    ctx.restore();
  }, [envelope, startPercent, endPercent, playheadPercent, canvasSize, themeRevision]);

  return (
    <div ref={containerRef} className="relative h-full w-full">
      <canvas ref={canvasRef} className="block h-full w-full" />
    </div>
  );
}

/** 波形轨道最小可拖高度（px） */
const WAVEFORM_MIN_HEIGHT = 92;

/** 波形轨道最大可拖高度（px） */
const WAVEFORM_MAX_HEIGHT = 280;

/** 音频微调步进秒数（100ms） */
const AUDIO_NUDGE_STEP_SEC = 0.1;

/** 选区最短允许时长（秒） */
const MIN_CLIP_SPAN_SECONDS = 0.1;

/** 冷门编码纯内存试听转码允许的最大时长（秒，超出时仅展示波形防占大内存） */
const MAX_FALLBACK_TRANSCODE_SECONDS = 1800;

/** 支持原格式直剪的音频扩展名集合 */
const KNOWN_AUDIO_EXTS = new Set<string>([
  ".mp3",
  ".m4a",
  ".flac",
  ".wav",
  ".aiff",
  ".caf",
  ".ogg",
  ".opus",
  ".aac",
  ".m4r",
  ".wma",
  ".ac3",
  ".dts",
  ".wv",
]);

function resolveNativeAudioClipExt(sourcePath: string): string | null {
  const ext = extractFileExtension(sourcePath).toLowerCase();
  return KNOWN_AUDIO_EXTS.has(ext) ? ext : null;
}

/**
 * 剪映 / Audition 风格可视化音频波形裁剪工作台：
 * - 经 `zpack ffmpeg` 纯内存管道提取真实双侧对称音频包络波形（零磁盘临时文件），并支持底边上下拖动放大波形高度；
 * - 经 `zmedia` HTTP Range 协议零内存压力流式试听（WebView 不支持的冷门音频自动回退内存 MP3 试听）；
 * - 精密主副刻度时间轴 + 左入点 `[` / 右出点 `]` 双端可拖动裁切把手 + 白色五边形播放指针 + 精确时间码双向同步。
 */
export function AudioClipStudio({
  sourcePath,
  info,
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
}: AudioClipStudioProps) {
  const { launchTask, pushToast } = useApp();

  const [storedHeight, setStoredHeight] = useAtom(audioPreviewHeightAtom);
  const [draftHeight, setDraftHeight] = useState<number | null>(null);
  const [resizingWaveform, setResizingWaveform] = useState(false);

  const [streamSession, setStreamSession] = useState<MediaStreamSession | null>(null);
  const [fallbackAudioUrl, setFallbackAudioUrl] = useState<string | null>(null);
  const [transcodingPreview, setTranscodingPreview] = useState(false);
  const [nativeDuration, setNativeDuration] = useState(0);
  const [waveformEnvelope, setWaveformEnvelope] = useState<AudioWaveformEnvelope | null>(null);
  const [waveformLoading, setWaveformLoading] = useState(false);
  const [hoverPercent, setHoverPercent] = useState<number | null>(null);

  const [startSec, setStartSec] = useState(0);
  const [endSec, setEndSec] = useState(0);
  const [playheadSec, setPlayheadSec] = useState(0);
  const [startDraft, setStartDraft] = useState("00:00:00.00");
  const [endDraft, setEndDraft] = useState("00:00:00.00");
  const [editingField, setEditingField] = useState<"start" | "end" | null>(null);

  const [playing, setPlaying] = useState(false);
  const [muted, setMuted] = useState(false);
  const [loopSegment, setLoopSegment] = useState(true);
  const [activeDrag, setActiveDrag] = useState<TimelineDragKind | null>(null);
  const [liveAnnouncement, setLiveAnnouncement] = useState("");
  const [copyFast, setCopyFast] = useState(true);
  const [extractTargetExt, setExtractTargetExt] = useState<AudioFormatExt>(".mp3");
  const [submitting, setSubmitting] = useState(false);

  const audioRef = useRef<HTMLAudioElement | null>(null);
  const trackRef = useRef<HTMLDivElement | null>(null);
  const rangeSlideOriginRef = useRef<{
    startClientX: number;
    originStart: number;
    originEnd: number;
  } | null>(null);
  const resizeOriginRef = useRef<{ startY: number; startHeight: number } | null>(null);
  const latestHeightRef = useRef<number | null>(null);
  const userTouchedRangeRef = useRef(false);
  const fallbackAttemptedRef = useRef(false);
  const boundsRef = useRef({ startSec: 0, endSec: 0, loopSegment: true });
  boundsRef.current = { startSec, endSec, loopSegment };

  const waveformHeight = clampNumber(
    defaultTo(defaultTo(draftHeight, storedHeight), DEFAULT_AUDIO_PREVIEW_HEIGHT),
    WAVEFORM_MIN_HEIGHT,
    WAVEFORM_MAX_HEIGHT,
  );

  const probedDuration = info?.durationSeconds && info.durationSeconds > 0 ? info.durationSeconds : 0;
  const totalDuration = nativeDuration > 0 ? nativeDuration : probedDuration;
  const minClipSpan =
    totalDuration > 0 ? Math.min(MIN_CLIP_SPAN_SECONDS, totalDuration * 0.5) : MIN_CLIP_SPAN_SECONDS;

  const nativeAudioExt = resolveNativeAudioClipExt(sourcePath);
  const isVideoContainerInput = Boolean(info?.video) || !nativeAudioExt;

  // 切换音源时重置状态并登记 `zmedia` 流式试听句柄
  useEffect(() => {
    userTouchedRangeRef.current = false;
    fallbackAttemptedRef.current = false;
    setPlaying(false);
    setNativeDuration(0);
    setWaveformEnvelope(null);
    setHoverPercent(null);
    setTranscodingPreview(false);
    setFallbackAudioUrl((prevUrl) => {
      if (prevUrl) {
        URL.revokeObjectURL(prevUrl);
      }
      return null;
    });
    setStartSec(0);
    setEndSec(0);
    setPlayheadSec(0);
    setStartDraft("00:00:00.00");
    setEndDraft("00:00:00.00");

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
      })
      .catch(() => {
        if (!cancelled) {
          setStreamSession(null);
        }
      });

    return () => {
      cancelled = true;
      if (openedHandle) {
        void closeMediaStream(openedHandle);
      }
    };
  }, [sourcePath]);

  // 组件卸载时释放可能创建的内存试听 Blob URL
  useEffect(() => {
    return () => {
      if (fallbackAudioUrl) {
        URL.revokeObjectURL(fallbackAudioUrl);
      }
    };
  }, [fallbackAudioUrl]);

  // 首次拿到总时长时自动将终点铺满整条音频
  useEffect(() => {
    if (totalDuration > 0 && !userTouchedRangeRef.current) {
      setStartSec(0);
      setEndSec(totalDuration);
      setStartDraft(formatPreciseTimecode(0));
      setEndDraft(formatPreciseTimecode(totalDuration));
    } else if (totalDuration > 0 && endSec > totalDuration) {
      setEndSec(totalDuration);
      setEndDraft(formatPreciseTimecode(totalDuration));
    }
  }, [totalDuration, endSec]);

  // 同步滑块位置到起止输入框
  useEffect(() => {
    if (editingField !== "start") {
      setStartDraft(formatPreciseTimecode(startSec));
    }
  }, [startSec, editingField]);

  useEffect(() => {
    if (editingField !== "end") {
      setEndDraft(formatPreciseTimecode(endSec));
    }
  }, [endSec, editingField]);

  // 异步提取整条音频的全频段双层包络波形（仅随 sourcePath 触发一次，避免 metadata 到达时二次闪烁）
  useEffect(() => {
    if (!sourcePath) {
      return;
    }
    let cancelled = false;
    setWaveformLoading(true);
    void extractAudioWaveformPeaks(sourcePath, probedDuration || 60, WAVEFORM_BUCKET_COUNT)
      .then((envelope) => {
        if (!cancelled && envelope) {
          setWaveformEnvelope(envelope);
        }
      })
      .catch(() => {})
      .finally(() => {
        if (!cancelled) {
          setWaveformLoading(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [sourcePath]);

  // 当 WebView `<audio>` 无法原生硬解冷门音频（如 WMA / AC3 / AMR / WV）时，自动回退纯内存 MP3 试听流
  const activateFallbackPreview = useCallback(() => {
    if (
      fallbackAttemptedRef.current ||
      !sourcePath ||
      (totalDuration > MAX_FALLBACK_TRANSCODE_SECONDS && totalDuration > 0)
    ) {
      return;
    }
    fallbackAttemptedRef.current = true;
    setTranscodingPreview(true);
    void transcodeAudioPreviewBlobUrl(sourcePath)
      .then((blobUrl) => {
        if (blobUrl) {
          setFallbackAudioUrl((prev) => {
            if (prev) URL.revokeObjectURL(prev);
            return blobUrl;
          });
        }
      })
      .catch(() => {})
      .finally(() => {
        setTranscodingPreview(false);
      });
  }, [sourcePath, totalDuration]);

  // 波形高度底边上下拖拽调整
  const startWaveformResize = (event: React.PointerEvent<HTMLDivElement>) => {
    if (event.button !== 0) {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    event.currentTarget.setPointerCapture(event.pointerId);
    resizeOriginRef.current = {
      startY: event.clientY,
      startHeight: waveformHeight,
    };
    latestHeightRef.current = waveformHeight;
    setResizingWaveform(true);
  };

  const moveWaveformResize = (event: React.PointerEvent<HTMLDivElement>) => {
    const origin = resizeOriginRef.current;
    if (!origin || !event.currentTarget.hasPointerCapture(event.pointerId)) {
      return;
    }
    const nextHeight = Math.round(
      clampNumber(
        origin.startHeight + (event.clientY - origin.startY),
        WAVEFORM_MIN_HEIGHT,
        WAVEFORM_MAX_HEIGHT,
      ),
    );
    latestHeightRef.current = nextHeight;
    setDraftHeight(nextHeight);
  };

  const endWaveformResize = () => {
    const committed = latestHeightRef.current;
    resizeOriginRef.current = null;
    latestHeightRef.current = null;
    setDraftHeight(null);
    setResizingWaveform(false);
    if (!isNull(committed)) {
      setStoredHeight(committed);
    }
  };

  const resetWaveformHeight = (event: React.MouseEvent<HTMLDivElement>) => {
    event.stopPropagation();
    resizeOriginRef.current = null;
    latestHeightRef.current = null;
    setDraftHeight(null);
    setResizingWaveform(false);
    setStoredHeight(DEFAULT_AUDIO_PREVIEW_HEIGHT);
  };

  const seekAudioTo = useCallback(
    (targetSec: number) => {
      const clamped =
        totalDuration > 0 ? clampNumber(targetSec, 0, totalDuration) : Math.max(0, targetSec);
      setPlayheadSec(clamped);
      const audioEl = audioRef.current;
      if (!audioEl) {
        return;
      }
      try {
        audioEl.currentTime = clamped;
      } catch {
        // 媒体尚未就绪时忽略
      }
    },
    [totalDuration],
  );

  // 播放期间 60fps 实时推进白色播放指针与已播波形染色，到达出点 `endSec` 时精准停住或循环回入点
  useEffect(() => {
    if (!playing) {
      return;
    }
    let rafId = 0;
    const tick = () => {
      const audioEl = audioRef.current;
      if (audioEl) {
        const current = audioEl.currentTime;
        const { startSec: inSec, endSec: outSec, loopSegment: shouldLoop } = boundsRef.current;
        if (outSec > inSec && current >= outSec - 0.015) {
          if (shouldLoop) {
            audioEl.currentTime = inSec;
            setPlayheadSec(inSec);
          } else {
            audioEl.pause();
            audioEl.currentTime = outSec;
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
  }, [playing]);

  const pausePlayback = useCallback(() => {
    const audioEl = audioRef.current;
    if (audioEl && !audioEl.paused) {
      audioEl.pause();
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
    const audioEl = audioRef.current;
    if (!audioEl) {
      return;
    }
    let resumeAt = playheadSec;
    if (resumeAt < startSec || resumeAt >= endSec - 0.04) {
      resumeAt = startSec;
      seekAudioTo(startSec);
    }
    try {
      if (Math.abs(audioEl.currentTime - resumeAt) > 0.03) {
        audioEl.currentTime = resumeAt;
      }
      void audioEl
        .play()
        .then(() => setPlaying(true))
        .catch(() => {
          activateFallbackPreview();
        });
    } catch {
      activateFallbackPreview();
    }
  }, [
    totalDuration,
    playing,
    pausePlayback,
    playheadSec,
    startSec,
    endSec,
    seekAudioTo,
    activateFallbackPreview,
  ]);

  const updateStartBound = useCallback(
    (candidateSec: number, shouldSeek = true) => {
      if (totalDuration <= 0) return;
      userTouchedRangeRef.current = true;
      const upper = Math.max(0, endSec - minClipSpan);
      const nextStart = Number(clampNumber(candidateSec, 0, upper).toFixed(3));
      setStartSec(nextStart);
      if (shouldSeek) {
        pausePlayback();
        seekAudioTo(nextStart);
      }
    },
    [totalDuration, endSec, minClipSpan, pausePlayback, seekAudioTo],
  );

  const updateEndBound = useCallback(
    (candidateSec: number, shouldSeek = true) => {
      if (totalDuration <= 0) return;
      userTouchedRangeRef.current = true;
      const lower = Math.min(totalDuration, startSec + minClipSpan);
      const nextEnd = Number(clampNumber(candidateSec, lower, totalDuration).toFixed(3));
      setEndSec(nextEnd);
      if (shouldSeek) {
        pausePlayback();
        seekAudioTo(nextEnd);
      }
    },
    [totalDuration, startSec, minClipSpan, pausePlayback, seekAudioTo],
  );

  const markInAtPlayhead = useCallback(() => {
    if (totalDuration <= 0) return;
    userTouchedRangeRef.current = true;
    if (playheadSec >= endSec - minClipSpan) {
      const shiftedEnd = Math.min(totalDuration, playheadSec + Math.max(1, minClipSpan));
      const clampedIn = Math.max(0, shiftedEnd - minClipSpan);
      setEndSec(Number(shiftedEnd.toFixed(3)));
      setStartSec(Number(clampedIn.toFixed(3)));
    } else {
      setStartSec(Number(clampNumber(playheadSec, 0, endSec - minClipSpan).toFixed(3)));
    }
    setLiveAnnouncement(`起点已设为 ${formatPreciseTimecode(playheadSec, false)}`);
  }, [totalDuration, playheadSec, endSec, minClipSpan]);

  const markOutAtPlayhead = useCallback(() => {
    if (totalDuration <= 0) return;
    userTouchedRangeRef.current = true;
    if (playheadSec <= startSec + minClipSpan) {
      const shiftedStart = Math.max(0, playheadSec - Math.max(1, minClipSpan));
      const clampedOut = Math.min(totalDuration, shiftedStart + minClipSpan);
      setStartSec(Number(shiftedStart.toFixed(3)));
      setEndSec(Number(clampedOut.toFixed(3)));
    } else {
      setEndSec(Number(clampNumber(playheadSec, startSec + minClipSpan, totalDuration).toFixed(3)));
    }
    setLiveAnnouncement(`终点已设为 ${formatPreciseTimecode(playheadSec, false)}`);
  }, [totalDuration, playheadSec, startSec, minClipSpan]);

  const resetFullRange = useCallback(() => {
    if (totalDuration <= 0) return;
    userTouchedRangeRef.current = false;
    pausePlayback();
    setStartSec(0);
    setEndSec(totalDuration);
    seekAudioTo(0);
    setLiveAnnouncement("已重置为整段音频");
  }, [totalDuration, pausePlayback, seekAudioTo]);

  const clientXToSeconds = useCallback(
    (clientX: number): number => {
      const trackEl = trackRef.current;
      if (!trackEl || totalDuration <= 0) {
        return 0;
      }
      const rect = trackEl.getBoundingClientRect();
      if (rect.width <= 0) {
        return 0;
      }
      const ratio = clampNumber((clientX - rect.left) / rect.width, 0, 1);
      return ratio * totalDuration;
    },
    [totalDuration],
  );

  const beginPointerDrag =
    (kind: TimelineDragKind) => (event: React.PointerEvent<HTMLElement>) => {
      if (event.button !== 0 || totalDuration <= 0) {
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      event.currentTarget.setPointerCapture(event.pointerId);
      pausePlayback();
      setActiveDrag(kind);
      if (kind === "range") {
        rangeSlideOriginRef.current = {
          startClientX: event.clientX,
          originStart: startSec,
          originEnd: endSec,
        };
        return;
      }
      const pointerSec = clientXToSeconds(event.clientX);
      if (kind === "start") {
        updateStartBound(pointerSec, true);
      } else if (kind === "end") {
        updateEndBound(pointerSec, true);
      } else {
        seekAudioTo(pointerSec);
      }
    };

  const movePointerDrag =
    (kind: TimelineDragKind) => (event: React.PointerEvent<HTMLElement>) => {
      if (!event.currentTarget.hasPointerCapture(event.pointerId) || totalDuration <= 0) {
        return;
      }
      if (kind === "range") {
        const origin = rangeSlideOriginRef.current;
        const trackEl = trackRef.current;
        if (!origin || !trackEl) {
          return;
        }
        const rect = trackEl.getBoundingClientRect();
        if (rect.width <= 0) {
          return;
        }
        userTouchedRangeRef.current = true;
        const span = Math.max(minClipSpan, origin.originEnd - origin.originStart);
        const deltaSec = ((event.clientX - origin.startClientX) / rect.width) * totalDuration;
        const nextStart = Number(
          clampNumber(origin.originStart + deltaSec, 0, Math.max(0, totalDuration - span)).toFixed(
            3,
          ),
        );
        const nextEnd = Number(Math.min(totalDuration, nextStart + span).toFixed(3));
        setStartSec(nextStart);
        setEndSec(nextEnd);
        seekAudioTo(nextStart);
        return;
      }
      const pointerSec = clientXToSeconds(event.clientX);
      if (kind === "start") {
        updateStartBound(pointerSec, true);
      } else if (kind === "end") {
        updateEndBound(pointerSec, true);
      } else {
        seekAudioTo(pointerSec);
      }
    };

  const endPointerDrag = (kind: TimelineDragKind) => () => {
    rangeSlideOriginRef.current = null;
    setActiveDrag((prev) => (prev === kind ? null : prev));
    if (kind === "start") {
      setLiveAnnouncement(`裁剪起点已调整至 ${formatPreciseTimecode(startSec, false)}`);
    } else if (kind === "end") {
      setLiveAnnouncement(`裁剪终点已调整至 ${formatPreciseTimecode(endSec, false)}`);
    } else if (kind === "range") {
      setLiveAnnouncement(
        `裁剪区间已平移至 ${formatPreciseTimecode(startSec, false)} – ${formatPreciseTimecode(endSec, false)}`,
      );
    }
  };

  const handleBracketKeyDown =
    (bound: "start" | "end") => (event: React.KeyboardEvent<HTMLButtonElement>) => {
      if (totalDuration <= 0) return;
      const step = event.shiftKey ? 1 : AUDIO_NUDGE_STEP_SEC;
      const current = bound === "start" ? startSec : endSec;
      let target: number | null = null;
      if (event.key === "ArrowLeft") {
        target = current - step;
      } else if (event.key === "ArrowRight") {
        target = current + step;
      } else if (event.key === "Home") {
        target = 0;
      } else if (event.key === "End") {
        target = totalDuration;
      }
      if (!isNull(target)) {
        event.preventDefault();
        if (bound === "start") {
          updateStartBound(target, true);
        } else {
          updateEndBound(target, true);
        }
      }
    };

  const handleWorkspaceKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    const tag = (event.target as HTMLElement)?.tagName;
    if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") {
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
      const delta =
        (event.shiftKey ? 1 : AUDIO_NUDGE_STEP_SEC) * (event.key === "ArrowLeft" ? -1 : 1);
      seekAudioTo(playheadSec + delta);
    }
  };

  const commitStartDraft = () => {
    setEditingField(null);
    const parsed = parseTimecodeText(startDraft);
    if (isNull(parsed) || totalDuration <= 0) {
      setStartDraft(formatPreciseTimecode(startSec));
      return;
    }
    updateStartBound(parsed, true);
  };

  const commitEndDraft = () => {
    setEditingField(null);
    const parsed = parseTimecodeText(endDraft);
    if (isNull(parsed) || totalDuration <= 0) {
      setEndDraft(formatPreciseTimecode(endSec));
      return;
    }
    updateEndBound(parsed, true);
  };

  const rulerScale = useMemo(() => buildRulerScale(totalDuration), [totalDuration]);

  const startPercent = totalDuration > 0 ? clampNumber((startSec / totalDuration) * 100, 0, 100) : 0;
  const endPercent = totalDuration > 0 ? clampNumber((endSec / totalDuration) * 100, 0, 100) : 100;
  const playheadPercent =
    totalDuration > 0 ? clampNumber((playheadSec / totalDuration) * 100, 0, 100) : 0;
  const selectedSpanSec = Math.max(0, endSec - startSec);
  const isRangeTrimmed =
    totalDuration > 0 && (startSec > 0.02 || endSec < totalDuration - 0.02);

  const showHours = totalDuration >= 3600;
  const playheadDisplay = splitPreciseTimecode(playheadSec, showHours);
  const totalDisplay = splitPreciseTimecode(totalDuration, showHours);
  const selectedDisplay = splitPreciseTimecode(selectedSpanSec, selectedSpanSec >= 3600);

  const activeAudioSrc = defaultTo(defaultTo(fallbackAudioUrl, streamSession?.url), "");
  const canExport = Boolean(sourcePath) && !submitting && endSec > startSec + 0.01;

  const handleExportClip = async () => {
    if (!canExport) {
      return;
    }
    pausePlayback();
    setSubmitting(true);
    try {
      const targetExt = isVideoContainerInput
        ? extractTargetExt
        : (defaultTo(nativeAudioExt, ".mp3"));
      const outputPath = await computeSuffixedOutput(sourcePath, `-clip${targetExt}`, outDirOverride);
      if (!outputPath) {
        pushToast("error", "无法推导输出路径");
        return;
      }
      const args = [
        "audio",
        "clip",
        sourcePath,
        outputPath,
        "--from",
        startSec.toFixed(3),
        "--to",
        endSec.toFixed(3),
      ];
      if (!isVideoContainerInput && copyFast) {
        args.push("--copy");
      }
      const folder = await resolveParentDir(outputPath);
      await launchTask({
        title: displayLeafName(sourcePath),
        verb: isVideoContainerInput
          ? "截取音轨"
          : copyFast
            ? "无损快剪"
            : "音频裁剪",
        summarizeKind: "media-studio",
        summaryHint: `${formatPreciseTimecode(startSec, false)} → ${formatPreciseTimecode(endSec, false)}`,
        args,
        workingDir: folder,
        folder,
        product: outputPath,
      });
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
      <div className="sr-only" aria-live="polite">
        {liveAnnouncement}
      </div>

      {/* 隐藏原生音频流播放器 */}
      {activeAudioSrc && (
        <audio
          ref={audioRef}
          src={activeAudioSrc}
          muted={muted}
          preload="metadata"
          onLoadedMetadata={(event) => {
            const dur = event.currentTarget.duration;
            if (Number.isFinite(dur) && dur > 0) {
              setNativeDuration(dur);
            }
          }}
          onPlay={() => setPlaying(true)}
          onPause={() => setPlaying(false)}
          onEnded={() => setPlaying(false)}
          onError={() => {
            setPlaying(false);
            activateFallbackPreview();
          }}
        />
      )}

      {/* 剪映 / Audition 风格一体式试听控制栏 + 可上下拉伸的双端拖动波形时间轴 */}
      <div
        className={cn(
          "overflow-hidden rounded-xl border bg-[var(--surface)] shadow-[0_1px_3px_rgba(15,23,42,0.05)] transition-[border-color] duration-120",
          resizingWaveform
            ? "border-[var(--primary)] ring-2 ring-[color-mix(in_srgb,var(--primary)_14%,transparent)]"
            : "border-[var(--border)]",
        )}
      >
        {/* 1. 试听走带控制、快捷打点与已选时长栏 */}
        <div className="flex flex-wrap items-center justify-between gap-2 bg-[var(--surface)] px-3.5 py-2.5">
          <div className="flex flex-wrap items-center gap-1">
            <button
              type="button"
              onClick={togglePlay}
              disabled={totalDuration <= 0 || transcodingPreview}
              aria-label={playing ? "暂停试听" : "试听所选片段"}
              title={playing ? "暂停 (Space)" : "试听所选片段 (Space)"}
              className="inline-flex h-7 w-8 cursor-pointer items-center justify-center rounded-md bg-[var(--primary)] text-white transition-opacity hover:opacity-92 disabled:opacity-45"
            >
              {transcodingPreview ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin" />
              ) : playing ? (
                <Pause className="h-3.5 w-3.5 fill-current" />
              ) : (
                <Play className="ml-0.5 h-3.5 w-3.5 fill-current" />
              )}
            </button>

            <button
              type="button"
              disabled={totalDuration <= 0}
              onClick={() => {
                pausePlayback();
                seekAudioTo(startSec);
              }}
              title="跳至裁剪起点"
              aria-label="跳至裁剪起点"
              className="inline-flex h-7 w-7 cursor-pointer items-center justify-center rounded-md text-[var(--muted-foreground)] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)] disabled:opacity-40"
            >
              <SkipBack className="h-3.5 w-3.5" />
            </button>

            <button
              type="button"
              disabled={totalDuration <= 0}
              onClick={() => {
                pausePlayback();
                seekAudioTo(playheadSec - AUDIO_NUDGE_STEP_SEC);
              }}
              title="退后 0.1 秒 (←)"
              aria-label="退后 0.1 秒"
              className="inline-flex h-7 w-7 cursor-pointer items-center justify-center rounded-md text-[var(--muted-foreground)] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)] disabled:opacity-40"
            >
              <StepBack className="h-3.5 w-3.5" />
            </button>

            <button
              type="button"
              disabled={totalDuration <= 0}
              onClick={() => {
                pausePlayback();
                seekAudioTo(playheadSec + AUDIO_NUDGE_STEP_SEC);
              }}
              title="前进 0.1 秒 (→)"
              aria-label="前进 0.1 秒"
              className="inline-flex h-7 w-7 cursor-pointer items-center justify-center rounded-md text-[var(--muted-foreground)] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)] disabled:opacity-40"
            >
              <StepForward className="h-3.5 w-3.5" />
            </button>

            <button
              type="button"
              disabled={totalDuration <= 0}
              onClick={() => {
                pausePlayback();
                seekAudioTo(endSec);
              }}
              title="跳至裁剪终点"
              aria-label="跳至裁剪终点"
              className="inline-flex h-7 w-7 cursor-pointer items-center justify-center rounded-md text-[var(--muted-foreground)] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)] disabled:opacity-40"
            >
              <SkipForward className="h-3.5 w-3.5" />
            </button>

            <span className="mx-1 h-4 w-px bg-[var(--border)]" />

            <button
              type="button"
              disabled={totalDuration <= 0}
              onClick={markInAtPlayhead}
              title="将当前播放位置设为裁剪起点 (快捷键 [ 或 I)"
              className="inline-flex h-7 cursor-pointer items-center gap-1 rounded-md border border-[var(--border)] bg-[var(--surface)] px-2 text-[11.5px] font-medium text-[var(--foreground)] transition-colors hover:border-[var(--primary)] hover:text-[var(--primary)] disabled:opacity-40"
            >
              <span className="font-semibold text-[var(--primary)]">[</span>
              设起点
            </button>

            <button
              type="button"
              disabled={totalDuration <= 0}
              onClick={markOutAtPlayhead}
              title="将当前播放位置设为裁剪终点 (快捷键 ] 或 O)"
              className="inline-flex h-7 cursor-pointer items-center gap-1 rounded-md border border-[var(--border)] bg-[var(--surface)] px-2 text-[11.5px] font-medium text-[var(--foreground)] transition-colors hover:border-[var(--primary)] hover:text-[var(--primary)] disabled:opacity-40"
            >
              设终点
              <span className="font-semibold text-[var(--primary)]">]</span>
            </button>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            <div className="flex items-baseline font-sans text-[12.5px] tracking-[0.01em] tabular-nums">
              <span className="font-semibold text-[var(--foreground)]">{playheadDisplay.main}</span>
              <span className="text-[11px] font-medium text-[var(--muted-foreground)]">
                {playheadDisplay.centis}
              </span>
              <span className="mx-1.5 text-[11.5px] text-[var(--muted-foreground)]/65">/</span>
              <span className="text-[12px] font-medium text-[var(--muted-foreground)]">
                {totalDisplay.main}
              </span>
            </div>

            <div className="inline-flex h-6 items-center gap-1 rounded-md border border-[color-mix(in_srgb,var(--primary)_26%,var(--border))] bg-[color-mix(in_srgb,var(--primary)_9%,var(--surface))] px-2 font-sans text-[11.5px] font-medium tabular-nums text-[var(--primary)]">
              <span>已选</span>
              <span>
                {selectedDisplay.main}
                {selectedDisplay.centis}
              </span>
            </div>

            <button
              type="button"
              onClick={() => setLoopSegment((prev) => !prev)}
              aria-pressed={loopSegment}
              title={loopSegment ? "已开启选区循环试听" : "试听到终点自动停止"}
              className={cn(
                "inline-flex h-7 w-7 cursor-pointer items-center justify-center rounded-md border transition-colors",
                loopSegment
                  ? "border-[var(--primary)]/45 bg-[color-mix(in_srgb,var(--primary)_11%,var(--surface))] text-[var(--primary)]"
                  : "border-transparent text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]",
              )}
            >
              <Repeat className="h-3.5 w-3.5" />
            </button>

            <button
              type="button"
              onClick={() => setMuted((prev) => !prev)}
              aria-pressed={muted}
              title={muted ? "取消静音" : "静音"}
              className="inline-flex h-7 w-7 cursor-pointer items-center justify-center rounded-md text-[var(--muted-foreground)] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]"
            >
              {muted ? <VolumeX className="h-3.5 w-3.5" /> : <Volume2 className="h-3.5 w-3.5" />}
            </button>
          </div>
        </div>

        {/* 2. 主副分级时间刻度尺 + 真实双侧对称音频波形轨道 */}
        <div className="group/wave relative border-t border-[var(--border)] bg-[color-mix(in_srgb,var(--surface-hover)_48%,var(--surface))] px-4 pt-2.5 pb-4">
          <div className="px-3">
            {/* 顶部主/副分级时间刻度尺 */}
            <div
              onPointerDown={beginPointerDrag("playhead")}
              onPointerMove={movePointerDrag("playhead")}
              onPointerUp={endPointerDrag("playhead")}
              onLostPointerCapture={endPointerDrag("playhead")}
              className="relative mb-1.5 h-6 cursor-pointer select-none touch-none"
            >
              {rulerScale.minorTicks.map((minorSec, idx) => {
                const pct = totalDuration > 0 ? (minorSec / totalDuration) * 100 : 0;
                return (
                  <span
                    key={`m-${idx}`}
                    style={{ left: `${pct}%` }}
                    className="pointer-events-none absolute bottom-0 h-1.5 w-px -translate-x-1/2 bg-[var(--border-strong)]/60"
                  />
                );
              })}

              {rulerScale.majorTicks.map((tick, idx) => {
                const pct = totalDuration > 0 ? (tick.sec / totalDuration) * 100 : 0;
                const isFirst = idx === 0;
                const isAtRightEdge = pct > 94;
                return (
                  <div
                    key={`M-${idx}-${tick.sec}`}
                    style={{ left: `${pct}%` }}
                    className="pointer-events-none absolute inset-y-0"
                  >
                    {tick.label && (
                      <span
                        className={cn(
                          "absolute top-0 block font-sans text-[11px] leading-none font-medium tracking-[0.015em] whitespace-nowrap tabular-nums text-[var(--muted-foreground)]",
                          isFirst
                            ? "left-0"
                            : isAtRightEdge
                              ? "right-0"
                              : "left-0 -translate-x-1/2",
                        )}
                      >
                        {tick.label}
                      </span>
                    )}
                    <span className="absolute bottom-0 left-0 h-2 w-px -translate-x-1/2 bg-[var(--border-strong)]" />
                  </div>
                );
              })}
            </div>

            {/* 波形轨道主体 */}
            <div
              ref={trackRef}
              style={{ height: `${waveformHeight}px` }}
              onPointerDown={beginPointerDrag("playhead")}
              onPointerMove={(event) => {
                movePointerDrag("playhead")(event);
                const rect = trackRef.current?.getBoundingClientRect();
                if (rect && rect.width > 0) {
                  setHoverPercent(clampNumber(((event.clientX - rect.left) / rect.width) * 100, 0, 100));
                }
              }}
              onPointerLeave={() => setHoverPercent(null)}
              onPointerUp={endPointerDrag("playhead")}
              onLostPointerCapture={endPointerDrag("playhead")}
              className="relative w-full cursor-pointer select-none touch-none"
            >
              {/* 波形画布底板：浅/深主题融合的柔和声波槽 */}
              <div className="relative flex h-full w-full items-center overflow-hidden rounded-lg border border-[var(--border)] bg-[var(--bg)] shadow-[inset_0_1px_2px_rgba(15,23,42,0.03)] dark:bg-[#131820]">
                {waveformEnvelope ? (
                  <WaveformCanvas
                    envelope={waveformEnvelope}
                    startPercent={startPercent}
                    endPercent={endPercent}
                    playheadPercent={playheadPercent}
                  />
                ) : (
                  <div className="relative flex h-full w-full items-center justify-center gap-2 text-[var(--muted-foreground)]">
                    <div className="pointer-events-none absolute inset-x-0 top-1/2 h-px -translate-y-1/2 bg-[var(--border)]" />
                    {waveformLoading ? (
                      <span className="relative inline-flex items-center gap-1.5 rounded-full border border-[var(--border)] bg-[var(--surface)]/92 px-2.5 py-1 text-[11.5px] shadow-xs backdrop-blur-xs">
                        <Loader2 className="h-3.5 w-3.5 animate-spin text-[var(--primary)]" />
                        <span>正在分析音频波形…</span>
                      </span>
                    ) : (
                      <span className="relative rounded-full bg-[var(--bg)] px-2.5 py-0.5 text-[11.5px]">
                        拖动左右把手选择音频裁剪范围
                      </span>
                    )}
                  </div>
                )}
              </div>

              {/* 左侧被裁掉区域的柔和半透遮罩 */}
              {startPercent > 0 && (
                <div
                  style={{ width: `${startPercent}%` }}
                  className="pointer-events-none absolute inset-y-0 left-0 rounded-l-lg bg-[var(--bg)]/52 dark:bg-black/40"
                />
              )}

              {/* 右侧被裁掉区域的柔和半透遮罩 */}
              {endPercent < 100 && (
                <div
                  style={{ left: `${endPercent}%`, width: `${100 - endPercent}%` }}
                  className="pointer-events-none absolute inset-y-0 rounded-r-lg bg-[var(--bg)]/52 dark:bg-black/40"
                />
              )}

              {/* 悬停定位游标细线与实时时间提示 */}
              {!isNull(hoverPercent) && !activeDrag && totalDuration > 0 && (
                <div
                  style={{ left: `${hoverPercent}%` }}
                  className="pointer-events-none absolute inset-y-0 z-10 w-px -translate-x-1/2 bg-[var(--foreground)]/28"
                >
                  <span className="absolute -top-6 left-1/2 -translate-x-1/2 rounded bg-[var(--foreground)]/88 px-1.5 py-0.5 font-sans text-[10.5px] leading-none font-medium whitespace-nowrap text-[var(--surface)] tabular-nums shadow-xs">
                    {formatPreciseTimecode((hoverPercent / 100) * totalDuration, showHours)}
                  </span>
                </div>
              )}

              {/* 选中区间上下高亮导轨 */}
              <div
                style={{
                  left: `${startPercent}%`,
                  width: `${Math.max(0, endPercent - startPercent)}%`,
                }}
                className="pointer-events-none absolute inset-y-0 border-y-2 border-[var(--primary)]"
              />

              {/* 裁剪收缩后顶部可拖拽跨段平移条 */}
              {isRangeTrimmed && (
                <div
                  role="button"
                  tabIndex={0}
                  aria-label={`左右拖动平移已选音频区间，当前 ${formatPreciseTimecode(startSec, false)} 至 ${formatPreciseTimecode(endSec, false)}`}
                  title="按住左右拖动可整体平移所选区间"
                  onPointerDown={beginPointerDrag("range")}
                  onPointerMove={movePointerDrag("range")}
                  onPointerUp={endPointerDrag("range")}
                  onLostPointerCapture={endPointerDrag("range")}
                  style={{
                    left: `${startPercent}%`,
                    width: `${Math.max(2, endPercent - startPercent)}%`,
                  }}
                  className="group/pan absolute top-0 z-15 flex h-3.5 cursor-grab items-start justify-center select-none touch-none active:cursor-grabbing focus-visible:outline-none"
                >
                  <span
                    className={cn(
                      "mt-[1px] flex h-2.5 min-w-[22px] max-w-full items-center justify-center rounded-b-[4px] bg-[var(--primary)] px-1.5 shadow-xs transition-opacity",
                      activeDrag === "range"
                        ? "opacity-100"
                        : "opacity-82 group-hover/pan:opacity-100",
                    )}
                  >
                    <span className="h-[2px] w-3 rounded-full bg-white/90" />
                  </span>
                  {activeDrag === "range" && (
                    <span className="pointer-events-none absolute -top-7.5 left-1/2 -translate-x-1/2 rounded-md bg-[var(--foreground)]/94 px-2 py-0.5 font-sans text-[11px] font-medium tracking-[0.01em] whitespace-nowrap tabular-nums text-[var(--surface)] shadow-md">
                      {formatPreciseTimecode(startSec, showHours)} –{" "}
                      {formatPreciseTimecode(endSec, showHours)}
                    </span>
                  )}
                </div>
              )}

              {/* 左端入点双竖纹把手 `[` */}
              <button
                type="button"
                aria-label={`拖动调整裁剪起始时间，当前 ${formatPreciseTimecode(startSec, false)}，可用左右方向键微调`}
                onKeyDown={handleBracketKeyDown("start")}
                onPointerDown={beginPointerDrag("start")}
                onPointerMove={movePointerDrag("start")}
                onPointerUp={endPointerDrag("start")}
                onLostPointerCapture={endPointerDrag("start")}
                style={{ left: `${startPercent}%` }}
                className={cn(
                  "absolute inset-y-0 z-20 flex w-3.5 -translate-x-full cursor-ew-resize items-center justify-center gap-[2px] rounded-l-[7px] bg-[var(--primary)] text-white shadow-md transition-[filter] select-none touch-none hover:brightness-108 focus-visible:ring-2 focus-visible:ring-white focus-visible:outline-none",
                  activeDrag === "start" && "brightness-112",
                )}
              >
                <span className="h-4 w-[1.5px] rounded-full bg-white/92" />
                <span className="h-4 w-[1.5px] rounded-full bg-white/65" />
                {activeDrag === "start" && (
                  <span className="pointer-events-none absolute -top-7.5 left-1/2 -translate-x-1/2 rounded-md bg-[var(--foreground)]/94 px-2 py-0.5 font-sans text-[11px] font-medium tracking-[0.01em] whitespace-nowrap tabular-nums text-[var(--surface)] shadow-md">
                    {formatPreciseTimecode(startSec, showHours)}
                  </span>
                )}
              </button>

              {/* 右端出点双竖纹把手 `]` */}
              <button
                type="button"
                aria-label={`拖动调整裁剪结束时间，当前 ${formatPreciseTimecode(endSec, false)}，可用左右方向键微调`}
                onKeyDown={handleBracketKeyDown("end")}
                onPointerDown={beginPointerDrag("end")}
                onPointerMove={movePointerDrag("end")}
                onPointerUp={endPointerDrag("end")}
                onLostPointerCapture={endPointerDrag("end")}
                style={{ left: `${endPercent}%` }}
                className={cn(
                  "absolute inset-y-0 z-20 flex w-3.5 cursor-ew-resize items-center justify-center gap-[2px] rounded-r-[7px] bg-[var(--primary)] text-white shadow-md transition-[filter] select-none touch-none hover:brightness-108 focus-visible:ring-2 focus-visible:ring-white focus-visible:outline-none",
                  activeDrag === "end" && "brightness-112",
                )}
              >
                <span className="h-4 w-[1.5px] rounded-full bg-white/65" />
                <span className="h-4 w-[1.5px] rounded-full bg-white/92" />
                {activeDrag === "end" && (
                  <span className="pointer-events-none absolute -top-7.5 left-1/2 -translate-x-1/2 rounded-md bg-[var(--foreground)]/94 px-2 py-0.5 font-sans text-[11px] font-medium tracking-[0.01em] whitespace-nowrap tabular-nums text-[var(--surface)] shadow-md">
                    {formatPreciseTimecode(endSec, showHours)}
                  </span>
                )}
              </button>

              {/* 全站统一五边形顶帽播放头组件 */}
              <VideoPlayhead
                tone="surface"
                percent={playheadPercent}
                timecodeText={formatPreciseTimecode(playheadSec, showHours)}
                isDragging={activeDrag === "playhead"}
                disabled={totalDuration <= 0}
                onKeyboardStep={(direction, shiftKey) => {
                  pausePlayback();
                  seekAudioTo(playheadSec + direction * (shiftKey ? 1 : AUDIO_NUDGE_STEP_SEC));
                }}
                onPointerDown={beginPointerDrag("playhead")}
                onPointerMove={movePointerDrag("playhead")}
                onPointerUp={endPointerDrag("playhead")}
                onLostPointerCapture={endPointerDrag("playhead")}
              />
            </div>
          </div>

          {/* 波形台底边上下拉伸调整高度手柄（双击恢复默认高度） */}
          <div
            role="separator"
            aria-orientation="horizontal"
            aria-label="上下拖动调整波形高度，双击恢复默认大小"
            title="上下拖动调整波形高度，双击复位"
            onPointerDown={startWaveformResize}
            onPointerMove={moveWaveformResize}
            onPointerUp={endWaveformResize}
            onPointerCancel={endWaveformResize}
            onLostPointerCapture={endWaveformResize}
            onDoubleClick={resetWaveformHeight}
            className="group/resizer absolute inset-x-0 bottom-0 z-20 flex h-3.5 cursor-ns-resize items-center justify-center select-none touch-none"
          >
            <span
              className={cn(
                "h-1 w-10 rounded-full transition-all duration-120",
                resizingWaveform
                  ? "w-14 bg-[var(--primary)]"
                  : "bg-[var(--border-strong)]/65 group-hover/wave:bg-[var(--muted-foreground)]/45 group-hover/resizer:w-14 group-hover/resizer:bg-[var(--primary)]",
              )}
            />
          </div>
        </div>
      </div>

      {/* 3. 精确时间码同步输入 + 裁剪模式/格式 + 输出位置卡片 */}
      <SurfaceCard className="overflow-hidden divide-y divide-[var(--border)]">
        <FieldRow
          label="起止时间"
          hint={`片段时长 ${selectedDisplay.main}${selectedDisplay.centis}`}
        >
          <div className="flex flex-wrap items-center gap-2">
            <input
              type="text"
              aria-label="裁剪起始时间"
              value={startDraft}
              onFocus={() => setEditingField("start")}
              onChange={(event) => setStartDraft(event.target.value)}
              onBlur={commitStartDraft}
              onKeyDown={(event) => {
                if (event.key === "Enter") {
                  event.currentTarget.blur();
                }
              }}
              className={TIMECODE_INPUT_CLASS}
            />
            <span className="text-[12px] text-[var(--muted-foreground)]">至</span>
            <input
              type="text"
              aria-label="裁剪结束时间"
              value={endDraft}
              onFocus={() => setEditingField("end")}
              onChange={(event) => setEndDraft(event.target.value)}
              onBlur={commitEndDraft}
              onKeyDown={(event) => {
                if (event.key === "Enter") {
                  event.currentTarget.blur();
                }
              }}
              className={TIMECODE_INPUT_CLASS}
            />
            {isRangeTrimmed && (
              <button
                type="button"
                onClick={resetFullRange}
                className="inline-flex h-8 cursor-pointer items-center gap-1 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2.5 text-[12px] text-[var(--muted-foreground)] transition-colors hover:border-[var(--border-strong)] hover:text-[var(--foreground)]"
              >
                <RotateCcw className="h-3.5 w-3.5" />
                重置全段
              </button>
            )}
          </div>
        </FieldRow>

        {isVideoContainerInput ? (
          <FieldRow label="输出格式" hint="从视频截取并导出音频">
            <Select<AudioFormatExt>
              ariaLabel="输出音频格式"
              value={extractTargetExt}
              className="w-[184px]"
              options={AUDIO_FORMAT_OPTIONS.map((item) => ({
                value: item.value,
                label: item.label,
                hint: item.lossless ? "无损" : undefined,
              }))}
              onChange={setExtractTargetExt}
            />
          </FieldRow>
        ) : (
          <FieldRow
            label="裁剪模式"
            hint={copyFast ? "帧流直拷 · 秒出零损" : "重编码采样级对齐"}
          >
            <SegmentedControl<"copy" | "precise">
              ariaLabel="裁剪模式"
              value={copyFast ? "copy" : "precise"}
              options={[
                { value: "copy", label: "无损快剪" },
                { value: "precise", label: "精准裁剪" },
              ]}
              onChange={(val) => setCopyFast(val === "copy")}
            />
          </FieldRow>
        )}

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
          {isVideoContainerInput
            ? `截取并导出 ${extractTargetExt.slice(1).toUpperCase()}`
            : copyFast
              ? "无损导出选中音频"
              : "精准导出选中音频"}
        </Button>
      </div>
    </div>
  );
}
