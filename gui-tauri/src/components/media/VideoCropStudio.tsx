import { useAtom } from "jotai";
import { Crop, Loader2, Maximize2 } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  CanvasSmartGuides,
  solveBoxSnap1D,
  type SmartGuideLine,
} from "@/components/media/CanvasSmartGuides";
import { VideoTimelineRangeBar } from "@/components/media/VideoRangeTimeline";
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

export interface VideoCropStudioProps {
  sourcePath: string;
  info: MediaInfoReport | null;
  bakeMetadata: boolean;
  outDirOverride: string;
  defaultParentDir: string;
  onChangeOutDir: (dir: string) => void;
  onPickOutDir: () => void;
}

type CropAspectId = "free" | "16:9" | "9:16" | "4:3" | "3:4" | "1:1" | "21:9";

type CropDragHandle =
  | "move"
  | "nw"
  | "n"
  | "ne"
  | "e"
  | "se"
  | "s"
  | "sw"
  | "w";

interface CropBoxPx {
  x: number;
  y: number;
  width: number;
  height: number;
}

const ASPECT_OPTIONS: { value: CropAspectId; label: string; ratio: number | null }[] = [
  { value: "free", label: "自由", ratio: null },
  { value: "16:9", label: "16:9", ratio: 16 / 9 },
  { value: "9:16", label: "9:16", ratio: 9 / 16 },
  { value: "4:3", label: "4:3", ratio: 4 / 3 },
  { value: "3:4", label: "3:4", ratio: 3 / 4 },
  { value: "1:1", label: "1:1", ratio: 1 },
  { value: "21:9", label: "21:9", ratio: 21 / 9 },
];

/** 预览监视器最小可拖高度（px） */
const MONITOR_MIN_HEIGHT = 200;

/** 预览监视器最大可拖高度（px） */
const MONITOR_MAX_HEIGHT = 680;

/** 舞台四周安全留白（px，为四角拖拽把手预留热区，不贴死边缘） */
const STAGE_PADDING_PX = 14;

/** FFmpeg 兜底静帧抽样最大宽度（px） */
const FALLBACK_MONITOR_WIDTH = 860;

/** 最小裁切边长（像素，偶数） */
const MIN_CROP_SIDE_PX = 16;

function toEvenDown(val: number): number {
  const floored = Math.max(2, Math.floor(val));
  return floored - (floored % 2);
}

/** 根据给定画面尺寸与宽高比计算居中最大偶数裁切框 */
function computeCenteredAspectBox(
  frameW: number,
  frameH: number,
  ratio: number | null,
): CropBoxPx {
  const evenFrameW = toEvenDown(frameW);
  const evenFrameH = toEvenDown(frameH);
  if (!ratio || ratio <= 0) {
    return { x: 0, y: 0, width: evenFrameW, height: evenFrameH };
  }
  let targetW = evenFrameW;
  let targetH = Math.round(targetW / ratio);
  if (targetH > evenFrameH) {
    targetH = evenFrameH;
    targetW = Math.round(targetH * ratio);
  }
  const width = Math.min(evenFrameW, toEvenDown(targetW));
  const height = Math.min(evenFrameH, toEvenDown(targetH));
  const x = Math.max(0, Math.round((evenFrameW - width) / 2));
  const y = Math.max(0, Math.round((evenFrameH - height) / 2));
  return { x, y, width, height };
}

/** 钳制裁切框在源视频画幅范围内，且宽高保持偶数 */
function clampCropBox(box: CropBoxPx, frameW: number, frameH: number): CropBoxPx {
  const maxW = toEvenDown(frameW);
  const maxH = toEvenDown(frameH);
  const minW = Math.min(MIN_CROP_SIDE_PX, maxW);
  const minH = Math.min(MIN_CROP_SIDE_PX, maxH);
  const width = clampNumber(toEvenDown(box.width), minW, maxW);
  const height = clampNumber(toEvenDown(box.height), minH, maxH);
  const x = Math.round(clampNumber(box.x, 0, Math.max(0, maxW - width)));
  const y = Math.round(clampNumber(box.y, 0, Math.max(0, maxH - height)));
  return { x, y, width, height };
}

/** 根据拖拽把手、像素位移与锁定比例计算新裁切框 */
function applyHandleDelta(
  origin: CropBoxPx,
  handle: CropDragHandle,
  dxPx: number,
  dyPx: number,
  frameW: number,
  frameH: number,
  ratio: number | null,
): CropBoxPx {
  const maxW = toEvenDown(frameW);
  const maxH = toEvenDown(frameH);
  const minSideW = Math.min(MIN_CROP_SIDE_PX, maxW);
  const minSideH = Math.min(MIN_CROP_SIDE_PX, maxH);

  if (handle === "move") {
    return clampCropBox(
      {
        x: origin.x + dxPx,
        y: origin.y + dyPx,
        width: origin.width,
        height: origin.height,
      },
      maxW,
      maxH,
    );
  }

  const startLeft = origin.x;
  const startTop = origin.y;
  const startRight = origin.x + origin.width;
  const startBottom = origin.y + origin.height;
  const centerX = origin.x + origin.width / 2;
  const centerY = origin.y + origin.height / 2;

  if (!ratio) {
    let left = startLeft;
    let right = startRight;
    let top = startTop;
    let bottom = startBottom;

    if (handle.includes("w")) {
      left = clampNumber(startLeft + dxPx, 0, startRight - minSideW);
    }
    if (handle.includes("e")) {
      right = clampNumber(startRight + dxPx, startLeft + minSideW, maxW);
    }
    if (handle.includes("n")) {
      top = clampNumber(startTop + dyPx, 0, startBottom - minSideH);
    }
    if (handle.includes("s")) {
      bottom = clampNumber(startBottom + dyPx, startTop + minSideH, maxH);
    }

    const width = toEvenDown(right - left);
    const height = toEvenDown(bottom - top);
    const x = handle.includes("w") ? startRight - width : left;
    const y = handle.includes("n") ? startBottom - height : top;
    return clampCropBox({ x, y, width, height }, maxW, maxH);
  }

  // 锁定比例缩放：按固定锚点（对角或对边中心）等比约束在画幅边界内
  if (handle === "e" || handle === "w") {
    const anchorX = handle === "e" ? startLeft : startRight;
    const rawW =
      handle === "e" ? startRight + dxPx - anchorX : anchorX - (startLeft + dxPx);
    const maxAvailByX = handle === "e" ? maxW - anchorX : anchorX;
    const maxAvailByY = Math.min(centerY, maxH - centerY) * 2 * ratio;
    const maxAllowedW = Math.max(minSideW, Math.min(maxAvailByX, maxAvailByY, maxH * ratio));
    let width = toEvenDown(clampNumber(rawW, minSideW, maxAllowedW));
    let height = toEvenDown(Math.max(minSideH, Math.round(width / ratio)));
    if (height > maxH) {
      height = maxH;
      width = toEvenDown(Math.round(height * ratio));
    }
    const x = handle === "e" ? anchorX : anchorX - width;
    const y = clampNumber(Math.round(centerY - height / 2), 0, maxH - height);
    return clampCropBox({ x, y, width, height }, maxW, maxH);
  }

  if (handle === "n" || handle === "s") {
    const anchorY = handle === "s" ? startTop : startBottom;
    const rawH =
      handle === "s" ? startBottom + dyPx - anchorY : anchorY - (startTop + dyPx);
    const maxAvailByY = handle === "s" ? maxH - anchorY : anchorY;
    const maxAvailByX = (Math.min(centerX, maxW - centerX) * 2) / ratio;
    const maxAllowedH = Math.max(minSideH, Math.min(maxAvailByY, maxAvailByX, maxW / ratio));
    let height = toEvenDown(clampNumber(rawH, minSideH, maxAllowedH));
    let width = toEvenDown(Math.max(minSideW, Math.round(height * ratio)));
    if (width > maxW) {
      width = maxW;
      height = toEvenDown(Math.round(width / ratio));
    }
    const y = handle === "s" ? anchorY : anchorY - height;
    const x = clampNumber(Math.round(centerX - width / 2), 0, maxW - width);
    return clampCropBox({ x, y, width, height }, maxW, maxH);
  }

  // 四角等比拖拽（对角顶点固定）
  const anchorRight = handle.includes("w");
  const anchorBottom = handle.includes("n");
  const anchorX = anchorRight ? startRight : startLeft;
  const anchorY = anchorBottom ? startBottom : startTop;
  const maxAvailW = anchorRight ? anchorX : maxW - anchorX;
  const maxAvailH = anchorBottom ? anchorY : maxH - anchorY;

  const proposedW = anchorRight ? anchorX - (startLeft + dxPx) : startRight + dxPx - anchorX;
  const proposedH = anchorBottom ? anchorY - (startTop + dyPx) : startBottom + dyPx - anchorY;
  const scaleByW = proposedW / Math.max(1, origin.width);
  const scaleByH = proposedH / Math.max(1, origin.height);
  const dominantW =
    Math.abs(scaleByW - 1) >= Math.abs(scaleByH - 1) ? proposedW : proposedH * ratio;

  const hardMaxW = Math.max(minSideW, Math.min(maxAvailW, maxAvailH * ratio));
  const minAllowedW = Math.max(minSideW, Math.ceil(minSideH * ratio));
  const width = toEvenDown(clampNumber(dominantW, Math.min(minAllowedW, hardMaxW), hardMaxW));
  const height = toEvenDown(Math.max(minSideH, Math.round(width / ratio)));
  const x = anchorRight ? anchorX - width : anchorX;
  const y = anchorBottom ? anchorY - height : anchorY;
  return clampCropBox({ x, y, width, height }, maxW, maxH);
}

/**
 * 可视化视频画面裁切工作台：
 * - 实时视频预览监视器 + 像素级等比贴合舞台 + 八向可拖拽九宫三分线裁切框；
 * - 底部内置播放/静音与进度检视条，可拖动到任意时刻确认运动主体不越界；
 * - 裁切框与下方 `X / Y / 宽 / 高` 数值步进框及比例预设双向实时联动。
 */
export function VideoCropStudio({
  sourcePath,
  info,
  bakeMetadata,
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
}: VideoCropStudioProps) {
  const { launchTask, launchTaskPipeline, pushToast } = useApp();

  const [storedHeight, setStoredHeight] = useAtom(videoPreviewHeightAtom);
  const [draftHeight, setDraftHeight] = useState<number | null>(null);
  const [resizingMonitor, setResizingMonitor] = useState(false);

  const [streamSession, setStreamSession] = useState<MediaStreamSession | null>(null);
  const [nativeDims, setNativeDims] = useState<{ width: number; height: number } | null>(null);
  const [nativeDuration, setNativeDuration] = useState(0);
  const [useFfmpegFallback, setUseFfmpegFallback] = useState(false);
  const [fallbackFrameUrl, setFallbackFrameUrl] = useState<string | null>(null);
  const [fallbackLoading, setFallbackLoading] = useState(false);

  const [playing, setPlaying] = useState(false);
  const [muted, setMuted] = useState(false);
  const [playheadSec, setPlayheadSec] = useState(0);

  const [aspectId, setAspectId] = useState<CropAspectId>("free");
  const [cropBox, setCropBox] = useState<CropBoxPx>({
    x: 0,
    y: 0,
    width: 1280,
    height: 720,
  });
  const [activeDrag, setActiveDrag] = useState<CropDragHandle | null>(null);
  const [smartGuides, setSmartGuides] = useState<SmartGuideLine[]>([]);
  const [viewportBox, setViewportBox] = useState<{ width: number; height: number }>({
    width: 640,
    height: DEFAULT_VIDEO_PREVIEW_HEIGHT,
  });
  const [submitting, setSubmitting] = useState(false);

  const videoRef = useRef<HTMLVideoElement | null>(null);
  const viewportRef = useRef<HTMLDivElement | null>(null);
  const stageRef = useRef<HTMLDivElement | null>(null);
  const resizeOriginRef = useRef<{ startY: number; startHeight: number } | null>(null);
  const latestHeightRef = useRef<number | null>(null);
  const pendingSeekRef = useRef<number | null>(null);
  const fallbackSeqRef = useRef(0);
  const initializedForSourceRef = useRef<string>("");
  const dragSessionRef = useRef<{
    handle: CropDragHandle;
    startClientX: number;
    startClientY: number;
    originBox: CropBoxPx;
  } | null>(null);

  const monitorHeight = clampNumber(
    defaultTo(defaultTo(draftHeight, storedHeight), DEFAULT_VIDEO_PREVIEW_HEIGHT),
    MONITOR_MIN_HEIGHT,
    MONITOR_MAX_HEIGHT,
  );

  // 源视频真实显示像素宽高（优先取 media info 显示宽高，回退到 <video> 原始宽高）
  const frameDims = useMemo(() => {
    const infoW = info?.displayWidth || info?.video?.width || 0;
    const infoH = info?.displayHeight || info?.video?.height || 0;
    if (infoW > 0 && infoH > 0) {
      return { width: toEvenDown(infoW), height: toEvenDown(infoH) };
    }
    if (nativeDims && nativeDims.width > 0 && nativeDims.height > 0) {
      return { width: toEvenDown(nativeDims.width), height: toEvenDown(nativeDims.height) };
    }
    return null;
  }, [info, nativeDims]);

  const totalDuration =
    nativeDuration > 0
      ? nativeDuration
      : info?.durationSeconds && info.durationSeconds > 0
        ? info.durationSeconds
        : 0;

  const activeRatio = useMemo(
    () => defaultTo(ASPECT_OPTIONS.find((item) => item.value === aspectId)?.ratio, null),
    [aspectId],
  );

  // 监听预览容器真实像素尺寸，精确换算等比内接视频舞台矩形
  useEffect(() => {
    const el = viewportRef.current;
    if (!el) {
      return;
    }
    const updateSize = () => {
      const rect = el.getBoundingClientRect();
      if (rect.width > 0 && rect.height > 0) {
        setViewportBox({ width: rect.width, height: rect.height });
      }
    };
    updateSize();
    const observer = new ResizeObserver(updateSize);
    observer.observe(el);
    return () => observer.disconnect();
  }, [monitorHeight]);

  // 切换视频源时打开 `zmedia` 流会话并初始化默认裁切框
  useEffect(() => {
    initializedForSourceRef.current = "";
    pendingSeekRef.current = null;
    setPlaying(false);
    setPlayheadSec(0);
    setNativeDims(null);
    setNativeDuration(0);
    setUseFfmpegFallback(false);
    setFallbackFrameUrl(null);
    setAspectId("free");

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

  // 首次拿到源视频显示尺寸时，初始化一个带微内缩的居中默认裁切框，一眼就能看到可拖把手
  useEffect(() => {
    if (!frameDims || !sourcePath) {
      return;
    }
    if (initializedForSourceRef.current === sourcePath) {
      setCropBox((prev) => clampCropBox(prev, frameDims.width, frameDims.height));
      return;
    }
    initializedForSourceRef.current = sourcePath;
    const initW = toEvenDown(Math.max(MIN_CROP_SIDE_PX, frameDims.width * 0.8));
    const initH = toEvenDown(Math.max(MIN_CROP_SIDE_PX, frameDims.height * 0.8));
    setCropBox(
      clampCropBox(
        {
          x: Math.round((frameDims.width - initW) / 2),
          y: Math.round((frameDims.height - initH) / 2),
          width: initW,
          height: initH,
        },
        frameDims.width,
        frameDims.height,
      ),
    );
  }, [frameDims, sourcePath]);

  // FFmpeg 静帧兜底（针对 WebView2 原生不解码的封装/编码）
  const requestFallbackFrame = useCallback(
    (timeSec: number) => {
      if (!sourcePath) {
        return;
      }
      fallbackSeqRef.current += 1;
      const seq = fallbackSeqRef.current;
      setFallbackLoading(true);
      void grabVideoFrameDataUrl(sourcePath, Math.max(0, timeSec), FALLBACK_MONITOR_WIDTH)
        .then((url) => {
          if (fallbackSeqRef.current === seq) {
            setFallbackFrameUrl(url);
            setFallbackLoading(false);
          }
        })
        .catch(() => {
          if (fallbackSeqRef.current === seq) {
            setFallbackLoading(false);
          }
        });
    },
    [sourcePath],
  );

  useEffect(() => {
    if (useFfmpegFallback && sourcePath) {
      requestFallbackFrame(playheadSec);
    }
  }, [useFfmpegFallback, sourcePath, playheadSec, requestFallbackFrame]);

  // 计算监视器内的等比贴合舞台像素宽高
  const stageSize = useMemo(() => {
    const availW = Math.max(120, viewportBox.width - STAGE_PADDING_PX * 2);
    const availH = Math.max(100, monitorHeight - STAGE_PADDING_PX * 2);
    if (!frameDims || frameDims.width <= 0 || frameDims.height <= 0) {
      return { width: Math.round(availW * 0.75), height: Math.round(availH * 0.85) };
    }
    const scale = Math.min(availW / frameDims.width, availH / frameDims.height);
    return {
      width: Math.max(48, Math.round(frameDims.width * scale)),
      height: Math.max(48, Math.round(frameDims.height * scale)),
    };
  }, [frameDims, monitorHeight, viewportBox.width]);

  const pausePlayback = useCallback(() => {
    const el = videoRef.current;
    if (el && !el.paused) {
      el.pause();
    }
    setPlaying(false);
  }, []);

  const handleScrub = useCallback(
    (nextSec: number) => {
      const clamped =
        totalDuration > 0 ? clampNumber(nextSec, 0, totalDuration) : Math.max(0, nextSec);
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
        // ignore
      }
    },
    [totalDuration, useFfmpegFallback],
  );

  const togglePlay = useCallback(() => {
    if (totalDuration <= 0) {
      return;
    }
    if (playing) {
      pausePlayback();
      return;
    }
    if (playheadSec >= totalDuration - 0.04) {
      handleScrub(0);
    }
    if (useFfmpegFallback) {
      setPlaying(true);
      return;
    }
    const el = videoRef.current;
    if (!el) {
      return;
    }
    void el
      .play()
      .then(() => setPlaying(true))
      .catch(() => {
        setUseFfmpegFallback(true);
        setPlaying(true);
      });
  }, [handleScrub, pausePlayback, playheadSec, playing, totalDuration, useFfmpegFallback]);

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
          const next = prev + deltaSec;
          if (totalDuration > 0 && next >= totalDuration) {
            setPlaying(false);
            return totalDuration;
          }
          return next;
        });
      }, 80);
      return () => window.clearInterval(timer);
    }

    let rafId = 0;
    const tick = () => {
      const el = videoRef.current;
      if (el) {
        setPlayheadSec(el.currentTime);
      }
      rafId = window.requestAnimationFrame(tick);
    };
    rafId = window.requestAnimationFrame(tick);
    return () => window.cancelAnimationFrame(rafId);
  }, [playing, totalDuration, useFfmpegFallback]);

  const handleSelectAspect = (nextAspect: CropAspectId) => {
    setAspectId(nextAspect);
    if (!frameDims) {
      return;
    }
    const spec = ASPECT_OPTIONS.find((item) => item.value === nextAspect);
    if (spec?.ratio) {
      setCropBox(computeCenteredAspectBox(frameDims.width, frameDims.height, spec.ratio));
    }
  };

  const handleResetFullFrame = () => {
    if (!frameDims) {
      return;
    }
    setAspectId("free");
    setCropBox({
      x: 0,
      y: 0,
      width: frameDims.width,
      height: frameDims.height,
    });
  };

  // 八向把手 + 框内平移 Pointer 拖拽交互
  const beginCropDrag = (
    handle: CropDragHandle,
    event: React.PointerEvent<HTMLElement>,
  ) => {
    if (!frameDims || event.button !== 0) {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    event.currentTarget.setPointerCapture(event.pointerId);
    dragSessionRef.current = {
      handle,
      startClientX: event.clientX,
      startClientY: event.clientY,
      originBox: cropBox,
    };
    setActiveDrag(handle);
  };

  const moveCropDrag = (event: React.PointerEvent<HTMLElement>) => {
    const session = dragSessionRef.current;
    if (!session || !frameDims || stageSize.width <= 0 || stageSize.height <= 0) {
      return;
    }
    const scaleX = frameDims.width / stageSize.width;
    const scaleY = frameDims.height / stageSize.height;
    const dxPx = (event.clientX - session.startClientX) * scaleX;
    const dyPx = (event.clientY - session.startClientY) * scaleY;
    let nextBox = applyHandleDelta(
      session.originBox,
      session.handle,
      dxPx,
      dyPx,
      frameDims.width,
      frameDims.height,
      activeRatio,
    );

    const guides: SmartGuideLine[] = [];
    if (session.handle === "move" && !event.altKey) {
      const snapX = solveBoxSnap1D(
        nextBox.x,
        nextBox.width,
        frameDims.width,
        6.5 * scaleX,
        [{ coord: frameDims.width / 2, match: "center", tone: "primary" }],
      );
      const snapY = solveBoxSnap1D(
        nextBox.y,
        nextBox.height,
        frameDims.height,
        6.5 * scaleY,
        [{ coord: frameDims.height / 2, match: "center", tone: "primary" }],
      );
      nextBox = clampCropBox(
        {
          ...nextBox,
          x: Math.round(nextBox.x + snapX.delta),
          y: Math.round(nextBox.y + snapY.delta),
        },
        frameDims.width,
        frameDims.height,
      );
      if (!isNull(snapX.guidePercent)) {
        guides.push({ axis: "x", percent: snapX.guidePercent, tone: "primary" });
      }
      if (!isNull(snapY.guidePercent)) {
        guides.push({ axis: "y", percent: snapY.guidePercent, tone: "primary" });
      }
    }

    setSmartGuides(guides);
    setCropBox(nextBox);
  };

  const endCropDrag = (event: React.PointerEvent<HTMLElement>) => {
    if (dragSessionRef.current) {
      if (event.currentTarget.hasPointerCapture(event.pointerId)) {
        event.currentTarget.releasePointerCapture(event.pointerId);
      }
      dragSessionRef.current = null;
      setActiveDrag(null);
      setSmartGuides([]);
    }
  };

  // 监视器高度拖拽调整（与视频剪辑页共用跨会话偏好高度）
  const handleMonitorResizeStart = (event: React.PointerEvent<HTMLDivElement>) => {
    if (event.button !== 0) {
      return;
    }
    event.preventDefault();
    event.currentTarget.setPointerCapture(event.pointerId);
    resizeOriginRef.current = { startY: event.clientY, startHeight: monitorHeight };
    latestHeightRef.current = monitorHeight;
    setResizingMonitor(true);
  };

  const handleMonitorResizeMove = (event: React.PointerEvent<HTMLDivElement>) => {
    const origin = resizeOriginRef.current;
    if (!origin) {
      return;
    }
    const next = Math.round(
      clampNumber(
        origin.startHeight + (event.clientY - origin.startY),
        MONITOR_MIN_HEIGHT,
        MONITOR_MAX_HEIGHT,
      ),
    );
    latestHeightRef.current = next;
    setDraftHeight(next);
  };

  const handleMonitorResizeEnd = (event: React.PointerEvent<HTMLDivElement>) => {
    if (!resizeOriginRef.current) {
      return;
    }
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
    resizeOriginRef.current = null;
    setResizingMonitor(false);
    if (!isNull(latestHeightRef.current)) {
      setStoredHeight(latestHeightRef.current);
    }
    setDraftHeight(null);
  };

  const updateNumericField = (field: keyof CropBoxPx, nextVal: number | null) => {
    if (isNull(nextVal) || !Number.isFinite(nextVal) || !frameDims) {
      return;
    }
    if (field === "width" || field === "height") {
      setAspectId("free");
    }
    setCropBox((prev) =>
      clampCropBox(
        {
          ...prev,
          [field]: Math.round(nextVal),
        },
        frameDims.width,
        frameDims.height,
      ),
    );
  };

  const handleRunCrop = async () => {
    if (!frameDims || cropBox.width < 2 || cropBox.height < 2) {
      return;
    }
    setSubmitting(true);
    try {
      const ext = extractFileExtension(sourcePath) || ".mp4";
      const outputPath = await computeSuffixedOutput(sourcePath, `-crop${ext}`, outDirOverride);
      if (!outputPath) {
        pushToast("error", "无法推导输出路径");
        return;
      }
      const folder = await resolveParentDir(outputPath);
      const cropArgs = [
        "media",
        "crop",
        sourcePath,
        outputPath,
        "--x",
        String(cropBox.x),
        "--y",
        String(cropBox.y),
        "--width",
        String(cropBox.width),
        "--height",
        String(cropBox.height),
      ];
      const summaryHint = `${cropBox.width}×${cropBox.height}`;
      const canBake = Boolean(bakeMetadata && info && info.bakeable.length > 0);
      const productExt = extractFileExtension(outputPath);

      if (canBake && isVideoFileExtension(productExt)) {
        const hasNonRotation = Boolean(
          info?.bakeable.some((kind) => kind !== "rotation"),
        );
        if (hasNonRotation) {
          const stagedInput = await createTransientBakeTarget(sourcePath, outputPath);
          const stagedCropArgs = [
            "media",
            "crop",
            stagedInput,
            outputPath,
            "--x",
            String(cropBox.x),
            "--y",
            String(cropBox.y),
            "--width",
            String(cropBox.width),
            "--height",
            String(cropBox.height),
          ];
          await launchTaskPipeline({
            title: displayLeafName(sourcePath),
            verb: "裁切视频（已烘焙）",
            summarizeKind: "media-studio",
            summaryHint,
            steps: [["media", "bake", sourcePath, stagedInput], stagedCropArgs],
            workingDir: folder,
            folder,
            product: outputPath,
            partialOutput: outputPath,
            cleanupFiles: [stagedInput],
          });
          return;
        }
      }

      await launchTask({
        title: displayLeafName(sourcePath),
        verb: "裁切视频",
        summarizeKind: "media-studio",
        summaryHint,
        args: cropArgs,
        workingDir: folder,
        folder,
        product: outputPath,
      });
    } finally {
      setSubmitting(false);
    }
  };

  // 将源像素裁切框映射为舞台百分比坐标
  const overlayPct = useMemo(() => {
    if (!frameDims || frameDims.width <= 0 || frameDims.height <= 0) {
      return { left: 0, top: 0, width: 100, height: 100 };
    }
    return {
      left: (cropBox.x / frameDims.width) * 100,
      top: (cropBox.y / frameDims.height) * 100,
      width: (cropBox.width / frameDims.width) * 100,
      height: (cropBox.height / frameDims.height) * 100,
    };
  }, [cropBox, frameDims]);

  const isFullFrame = Boolean(
    frameDims &&
      cropBox.x === 0 &&
      cropBox.y === 0 &&
      cropBox.width === frameDims.width &&
      cropBox.height === frameDims.height,
  );

  return (
    <div className="mt-4 space-y-4">
      {/* 可视化视频裁切监视器 */}
      <SurfaceCard className="overflow-hidden">
        <div
          ref={viewportRef}
          style={{ height: `${monitorHeight}px` }}
          className="relative flex w-full items-center justify-center overflow-hidden bg-[#0c1016]"
        >
          <div
            ref={stageRef}
            style={{
              width: `${stageSize.width}px`,
              height: `${stageSize.height}px`,
            }}
            className="relative select-none"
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
                onPlay={() => setPlaying(true)}
                onPause={() => setPlaying(false)}
                onEnded={() => setPlaying(false)}
                onError={() => {
                  setPlaying(false);
                  setUseFfmpegFallback(true);
                }}
                className="pointer-events-none block h-full w-full object-fill"
              />
            ) : fallbackFrameUrl ? (
              <img
                src={fallbackFrameUrl}
                alt="视频裁切预览帧"
                draggable={false}
                className="pointer-events-none block h-full w-full object-fill"
              />
            ) : (
              <div className="flex h-full w-full items-center justify-center text-[12px] text-white/60">
                <Loader2 className="mr-2 h-4 w-4 animate-spin" />
                正在加载视频画面…
              </div>
            )}

            {fallbackLoading && (
              <div className="pointer-events-none absolute top-2 right-2 rounded bg-black/60 px-2 py-0.5 text-[11px] text-white/80">
                抽帧刷新中…
              </div>
            )}

            {/* Photoshop 风格画布中心磁吸参考线 */}
            <CanvasSmartGuides guides={smartGuides} />

            {/* 四周遮罩（精准勾勒裁切亮区，不溢出、不虚边） */}
            {frameDims && (
              <>
                <div
                  aria-hidden="true"
                  style={{
                    left: 0,
                    top: 0,
                    width: "100%",
                    height: `${overlayPct.top}%`,
                  }}
                  className="pointer-events-none absolute bg-black/58"
                />
                <div
                  aria-hidden="true"
                  style={{
                    left: 0,
                    top: `${overlayPct.top + overlayPct.height}%`,
                    width: "100%",
                    height: `${Math.max(0, 100 - overlayPct.top - overlayPct.height)}%`,
                  }}
                  className="pointer-events-none absolute bg-black/58"
                />
                <div
                  aria-hidden="true"
                  style={{
                    left: 0,
                    top: `${overlayPct.top}%`,
                    width: `${overlayPct.left}%`,
                    height: `${overlayPct.height}%`,
                  }}
                  className="pointer-events-none absolute bg-black/58"
                />
                <div
                  aria-hidden="true"
                  style={{
                    left: `${overlayPct.left + overlayPct.width}%`,
                    top: `${overlayPct.top}%`,
                    width: `${Math.max(0, 100 - overlayPct.left - overlayPct.width)}%`,
                    height: `${overlayPct.height}%`,
                  }}
                  className="pointer-events-none absolute bg-black/58"
                />

                {/* 交互式裁切选框（支持框内平移 + 九宫三分参考线 + 八向缩放把手） */}
                <div
                  role="application"
                  aria-label="拖拽移动或缩放视频裁切区域"
                  style={{
                    left: `${overlayPct.left}%`,
                    top: `${overlayPct.top}%`,
                    width: `${overlayPct.width}%`,
                    height: `${overlayPct.height}%`,
                  }}
                  onPointerDown={(event) => beginCropDrag("move", event)}
                  onPointerMove={moveCropDrag}
                  onPointerUp={endCropDrag}
                  onPointerCancel={endCropDrag}
                  className="absolute cursor-move touch-none ring-1 ring-white/90 ring-inset"
                >
                  {/* 九宫格三分辅助线 */}
                  <div
                    aria-hidden="true"
                    className={cn(
                      "pointer-events-none absolute inset-0 transition-opacity duration-150",
                      activeDrag ? "opacity-85" : "opacity-40",
                    )}
                  >
                    <div className="absolute top-0 bottom-0 left-1/3 w-px bg-white/55 shadow-[0_0_1px_rgba(0,0,0,0.6)]" />
                    <div className="absolute top-0 bottom-0 left-2/3 w-px bg-white/55 shadow-[0_0_1px_rgba(0,0,0,0.6)]" />
                    <div className="absolute top-1/3 right-0 left-0 h-px bg-white/55 shadow-[0_0_1px_rgba(0,0,0,0.6)]" />
                    <div className="absolute top-2/3 right-0 left-0 h-px bg-white/55 shadow-[0_0_1px_rgba(0,0,0,0.6)]" />
                  </div>

                  {/* 四角 L 型精雕控制柄 */}
                  {(
                    [
                      {
                        id: "nw",
                        pos: "-top-2 -left-2 cursor-nwse-resize",
                        arm: "top-1.5 left-1.5 border-t-[2.5px] border-l-[2.5px]",
                      },
                      {
                        id: "ne",
                        pos: "-top-2 -right-2 cursor-nesw-resize",
                        arm: "top-1.5 right-1.5 border-t-[2.5px] border-r-[2.5px]",
                      },
                      {
                        id: "sw",
                        pos: "-bottom-2 -left-2 cursor-nesw-resize",
                        arm: "bottom-1.5 left-1.5 border-b-[2.5px] border-l-[2.5px]",
                      },
                      {
                        id: "se",
                        pos: "-right-2 -bottom-2 cursor-nwse-resize",
                        arm: "right-1.5 bottom-1.5 border-r-[2.5px] border-b-[2.5px]",
                      },
                    ] as const
                  ).map((corner) => (
                    <div
                      key={corner.id}
                      onPointerDown={(event) => beginCropDrag(corner.id, event)}
                      onPointerMove={moveCropDrag}
                      onPointerUp={endCropDrag}
                      onPointerCancel={endCropDrag}
                      className={cn("absolute z-10 h-4.5 w-4.5 touch-none", corner.pos)}
                    >
                      <span
                        className={cn(
                          "pointer-events-none absolute h-2.5 w-2.5 border-white drop-shadow-[0_1px_1.5px_rgba(0,0,0,0.75)]",
                          corner.arm,
                        )}
                      />
                    </div>
                  ))}

                  {/* 四边中点拉伸柄 */}
                  {(
                    [
                      {
                        id: "n",
                        pos: "-top-2 left-1/2 -translate-x-1/2 h-4 w-7 cursor-ns-resize",
                        bar: "h-[2.5px] w-4",
                      },
                      {
                        id: "s",
                        pos: "-bottom-2 left-1/2 -translate-x-1/2 h-4 w-7 cursor-ns-resize",
                        bar: "h-[2.5px] w-4",
                      },
                      {
                        id: "w",
                        pos: "top-1/2 -left-2 -translate-y-1/2 h-7 w-4 cursor-ew-resize",
                        bar: "h-4 w-[2.5px]",
                      },
                      {
                        id: "e",
                        pos: "top-1/2 -right-2 -translate-y-1/2 h-7 w-4 cursor-ew-resize",
                        bar: "h-4 w-[2.5px]",
                      },
                    ] as const
                  ).map((edge) => (
                    <div
                      key={edge.id}
                      onPointerDown={(event) => beginCropDrag(edge.id, event)}
                      onPointerMove={moveCropDrag}
                      onPointerUp={endCropDrag}
                      onPointerCancel={endCropDrag}
                      className={cn(
                        "absolute z-10 flex touch-none items-center justify-center",
                        edge.pos,
                      )}
                    >
                      <span
                        className={cn(
                          "pointer-events-none rounded-full bg-white shadow-[0_1px_2px_rgba(0,0,0,0.75)]",
                          edge.bar,
                        )}
                      />
                    </div>
                  ))}
                </div>
              </>
            )}
          </div>
        </div>

        {/* 底边高度拖拽分隔条（双击恢复默认高度） */}
        <div
          role="separator"
          aria-orientation="horizontal"
          aria-label="上下拖动调节预览窗高度"
          title="上下拖动调节预览窗高度（双击恢复默认）"
          onPointerDown={handleMonitorResizeStart}
          onPointerMove={handleMonitorResizeMove}
          onPointerUp={handleMonitorResizeEnd}
          onPointerCancel={handleMonitorResizeEnd}
          onDoubleClick={() => {
            setDraftHeight(null);
            setStoredHeight(DEFAULT_VIDEO_PREVIEW_HEIGHT);
          }}
          className={cn(
            "group flex h-2.5 w-full cursor-ns-resize touch-none items-center justify-center border-t border-[var(--border)] bg-[var(--surface)] transition-colors hover:bg-[var(--surface-hover)]",
            resizingMonitor && "bg-[var(--surface-hover)]",
          )}
        >
          <span
            className={cn(
              "h-1 w-9 rounded-full bg-[var(--border-strong)] transition-colors group-hover:bg-[var(--primary)]",
              resizingMonitor && "bg-[var(--primary)]",
            )}
          />
        </div>

        {/* 统一胶片时间轴与共享播放头组件 + 实时裁切尺寸读数 */}
        <VideoTimelineRangeBar
          sourcePath={sourcePath}
          totalDuration={totalDuration}
          fps={info?.video?.fps}
          playheadSec={playheadSec}
          onSeek={handleScrub}
          playing={playing}
          onTogglePlay={togglePlay}
          onPause={pausePlayback}
          muted={muted}
          onToggleMute={() => setMuted((prev) => !prev)}
          showMuteButton={!useFfmpegFallback}
          rangeEnabled={false}
          extraRightSlot={
            <div className="flex items-center gap-2">
              <span className="rounded-md bg-[var(--surface-hover)] px-2 py-0.5 font-sans text-[11.5px] font-medium text-[var(--foreground)] tabular-nums">
                {cropBox.width} × {cropBox.height}
              </span>
              <Button
                variant="ghost"
                size="sm"
                disabled={isFullFrame}
                onClick={handleResetFullFrame}
                className="h-7 px-2 text-[12px]"
              >
                <Maximize2 className="size-3.25" />
                全画幅
              </Button>
            </div>
          }
        />
      </SurfaceCard>

      {/* 比例预设、精确坐标与输出配置 */}
      <SurfaceCard className="divide-y divide-[var(--border)] overflow-hidden">
        <FieldRow label="画面比例" hint="点选比例自动居中适配">
          <SegmentedControl<CropAspectId>
            ariaLabel="裁切画面比例"
            fullWidth
            value={aspectId}
            options={ASPECT_OPTIONS.map((opt) => ({
              value: opt.value,
              label: opt.label,
            }))}
            onChange={handleSelectAspect}
          />
        </FieldRow>

        <FieldRow
          label="位置与尺寸"
          hint={
            frameDims
              ? `原画幅 ${frameDims.width} × ${frameDims.height} px`
              : "像素坐标与宽高（自动偶数对齐）"
          }
        >
          <div className="grid max-w-xl grid-cols-2 gap-2.5 sm:grid-cols-4">
            <div className="space-y-1">
              <div className="text-[11px] text-[var(--muted-foreground)]">起点 X</div>
              <NumberField
                value={cropBox.x}
                onValueChange={(val) => updateNumericField("x", val)}
                min={0}
                max={frameDims ? Math.max(0, frameDims.width - cropBox.width) : undefined}
                step={2}
                showStepper={false}
                suffix="px"
                ariaLabel="裁切起点 X"
                className="w-full"
              />
            </div>
            <div className="space-y-1">
              <div className="text-[11px] text-[var(--muted-foreground)]">起点 Y</div>
              <NumberField
                value={cropBox.y}
                onValueChange={(val) => updateNumericField("y", val)}
                min={0}
                max={frameDims ? Math.max(0, frameDims.height - cropBox.height) : undefined}
                step={2}
                showStepper={false}
                suffix="px"
                ariaLabel="裁切起点 Y"
                className="w-full"
              />
            </div>
            <div className="space-y-1">
              <div className="text-[11px] text-[var(--muted-foreground)]">宽度</div>
              <NumberField
                value={cropBox.width}
                onValueChange={(val) => updateNumericField("width", val)}
                min={MIN_CROP_SIDE_PX}
                max={frameDims ? frameDims.width : undefined}
                step={2}
                showStepper={false}
                suffix="px"
                ariaLabel="裁切宽度"
                className="w-full"
              />
            </div>
            <div className="space-y-1">
              <div className="text-[11px] text-[var(--muted-foreground)]">高度</div>
              <NumberField
                value={cropBox.height}
                onValueChange={(val) => updateNumericField("height", val)}
                min={MIN_CROP_SIDE_PX}
                max={frameDims ? frameDims.height : undefined}
                step={2}
                showStepper={false}
                suffix="px"
                ariaLabel="裁切高度"
                className="w-full"
              />
            </div>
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
          disabled={submitting || !frameDims}
          onClick={() => void handleRunCrop()}
        >
          <Crop className="size-4" />
          开始裁切（{cropBox.width} × {cropBox.height}
          {bakeMetadata && info && info.bakeable.length > 0 ? " · 含烘焙" : ""}）
        </Button>
      </div>
    </div>
  );
}
