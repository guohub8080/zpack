import { useAtom } from "jotai";
import {
  Eraser,
  Eye,
  Loader2,
  Plus,
  Trash2,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  VideoTimeRangeInputs,
  VideoTimelineRangeBar,
  resolveActiveTimeSpan,
  serializeActiveTimeSpan,
} from "@/components/media/VideoRangeTimeline";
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
import { clampNumber, parseTimecodeText } from "@/lib/timelineSpec";
import {
  DEFAULT_VIDEO_PREVIEW_HEIGHT,
  videoPreviewHeightAtom,
} from "@/store/preferences";
import { isNull } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

export interface VideoDelogoStudioProps {
  sourcePath: string;
  info: MediaInfoReport | null;
  bakeMetadata: boolean;
  outDirOverride: string;
  defaultParentDir: string;
  onChangeOutDir: (dir: string) => void;
  onPickOutDir: () => void;
}

type DelogoWorkMode = "delogo" | "blur";

type BoxDragHandle =
  | "move"
  | "draw"
  | "nw"
  | "n"
  | "ne"
  | "e"
  | "se"
  | "s"
  | "sw"
  | "w";

interface MaskRegionItem {
  id: string;
  x: number;
  y: number;
  width: number;
  height: number;
  /** 留空表示从头生效 */
  fromText: string;
  /** 留空表示持续到片尾 */
  toText: string;
}

/** 预览监视器最小可拖高度（px） */
const MONITOR_MIN_HEIGHT = 200;

/** 预览监视器最大可拖高度（px） */
const MONITOR_MAX_HEIGHT = 680;

/** 舞台安全内边距（px） */
const STAGE_PADDING_PX = 12;

/** FFmpeg 兜底抽帧宽度上限（px） */
const FALLBACK_MONITOR_WIDTH = 860;

/** 引擎要求的最小遮盖宽高（与 `studio::delogo_video_regions` `>= 4` 对齐，交互取 12 更易点选） */
const MIN_REGION_SIDE_PX = 12;

/**
 * 钳制单个遮盖框在合法画幅范围内：
 * 注意 FFmpeg `vf_delogo` 需采样矩形外圈 `1px` 邻域像素做边界插值，若贴死 `0` 或 `frameW/frameH` 会触发越界报错，
 * 因此 `delogo` 模式自动保留 `1px` 安全边距；`blur` 局部裁剪模糊可贴满 `0..frameW`。
 */
function clampMaskBox(
  box: Pick<MaskRegionItem, "x" | "y" | "width" | "height">,
  frameW: number,
  frameH: number,
  mode: DelogoWorkMode,
): Pick<MaskRegionItem, "x" | "y" | "width" | "height"> {
  const margin = mode === "delogo" ? 1 : 0;
  const maxSpanW = Math.max(4, Math.floor(frameW) - margin * 2);
  const maxSpanH = Math.max(4, Math.floor(frameH) - margin * 2);
  const minW = Math.min(MIN_REGION_SIDE_PX, maxSpanW);
  const minH = Math.min(MIN_REGION_SIDE_PX, maxSpanH);

  const width = Math.round(clampNumber(box.width, minW, maxSpanW));
  const height = Math.round(clampNumber(box.height, minH, maxSpanH));
  const x = Math.round(
    clampNumber(box.x, margin, Math.max(margin, Math.floor(frameW) - margin - width)),
  );
  const y = Math.round(
    clampNumber(box.y, margin, Math.max(margin, Math.floor(frameH) - margin - height)),
  );
  return { x, y, width, height };
}

function applyBoxDragDelta(
  origin: Pick<MaskRegionItem, "x" | "y" | "width" | "height">,
  handle: Exclude<BoxDragHandle, "draw">,
  dxPx: number,
  dyPx: number,
  frameW: number,
  frameH: number,
  mode: DelogoWorkMode,
): Pick<MaskRegionItem, "x" | "y" | "width" | "height"> {
  if (handle === "move") {
    return clampMaskBox(
      {
        x: origin.x + dxPx,
        y: origin.y + dyPx,
        width: origin.width,
        height: origin.height,
      },
      frameW,
      frameH,
      mode,
    );
  }

  const margin = mode === "delogo" ? 1 : 0;
  const minW = Math.min(MIN_REGION_SIDE_PX, Math.max(4, frameW - margin * 2));
  const minH = Math.min(MIN_REGION_SIDE_PX, Math.max(4, frameH - margin * 2));
  const startLeft = origin.x;
  const startTop = origin.y;
  const startRight = origin.x + origin.width;
  const startBottom = origin.y + origin.height;

  let left = startLeft;
  let right = startRight;
  let top = startTop;
  let bottom = startBottom;

  if (handle.includes("w")) {
    left = clampNumber(startLeft + dxPx, margin, startRight - minW);
  }
  if (handle.includes("e")) {
    right = clampNumber(startRight + dxPx, startLeft + minW, frameW - margin);
  }
  if (handle.includes("n")) {
    top = clampNumber(startTop + dyPx, margin, startBottom - minH);
  }
  if (handle.includes("s")) {
    bottom = clampNumber(startBottom + dyPx, startTop + minH, frameH - margin);
  }

  return clampMaskBox(
    {
      x: Math.round(left),
      y: Math.round(top),
      width: Math.round(right - left),
      height: Math.round(bottom - top),
    },
    frameW,
    frameH,
    mode,
  );
}

/** 判断指定时间点是否在区域生效时段内 */
function isRegionActiveAtTime(
  region: MaskRegionItem,
  currentTimeSec: number,
  totalDuration: number,
): boolean {
  const fromTrim = region.fromText.trim();
  const toTrim = region.toText.trim();
  if (!fromTrim && !toTrim) {
    return true;
  }
  const maxDur = totalDuration > 0 ? totalDuration : 86_400;
  const parsedStart = fromTrim ? parseTimecodeText(fromTrim) : null;
  const parsedEnd = toTrim ? parseTimecodeText(toTrim) : null;
  const start = !isNull(parsedStart) ? clampNumber(parsedStart, 0, maxDur) : 0;
  const end = !isNull(parsedEnd) ? clampNumber(parsedEnd, 0, maxDur) : maxDur;
  return currentTimeSec + 0.02 >= start && currentTimeSec - 0.02 <= end;
}

function formatShortSeconds(sec: number): string {
  return Number(sec.toFixed(2)).toString();
}

/**
 * 与 FFmpeg `libavfilter/vf_delogo.c` 同源的四边界距离反比加权双线性空间插值：
 * 取选框外圈 1px 邻域环（`u=0`, `u=pw-1`, `v=0`, `v=ph-1`），逐像素平滑擦除内部台标。
 */
function interpolateDelogoPatch(data: Uint8ClampedArray, pw: number, ph: number): void {
  if (pw < 3 || ph < 3) {
    return;
  }
  const logoW = pw - 1;
  const logoH = ph - 1;
  const rightCol = pw - 1;
  const bottomRowOffset = (ph - 1) * pw;

  for (let v = 1; v < logoH; v += 1) {
    const dt = v;
    const db = logoH - v;
    const dtDb = dt * db;
    const rowOffset = v * pw;
    const leftOff = rowOffset * 4;
    const rightOff = (rowOffset + rightCol) * 4;

    const lR = data[leftOff];
    const lG = data[leftOff + 1];
    const lB = data[leftOff + 2];
    const rR = data[rightOff];
    const rG = data[rightOff + 1];
    const rB = data[rightOff + 2];

    for (let u = 1; u < logoW; u += 1) {
      const dl = u;
      const dr = logoW - u;
      const dlDr = dl * dr;

      const weightL = dr * dtDb;
      const weightR = dl * dtDb;
      const weightT = dlDr * db;
      const weightB = dlDr * dt;
      const weightSum = weightL + weightR + weightT + weightB;
      if (weightSum <= 0) {
        continue;
      }

      const topOff = u * 4;
      const botOff = (bottomRowOffset + u) * 4;
      const dstOff = (rowOffset + u) * 4;

      data[dstOff] = Math.round(
        (lR * weightL + rR * weightR + data[topOff] * weightT + data[botOff] * weightB) /
          weightSum,
      );
      data[dstOff + 1] = Math.round(
        (lG * weightL + rG * weightR + data[topOff + 1] * weightT + data[botOff + 1] * weightB) /
          weightSum,
      );
      data[dstOff + 2] = Math.round(
        (lB * weightL + rB * weightR + data[topOff + 2] * weightT + data[botOff + 2] * weightB) /
          weightSum,
      );
      data[dstOff + 3] = 255;
    }
  }
}

/**
 * 可视化多区域视频去水印 / 马赛克工作台：
 * - 实时视频预览舞台上直接显示并操控全部遮盖矩形（支持八向缩放、框内拖动、空白处直接框选新建）；
 * - 框内实时呈现毛玻璃/马赛克遮挡效果，设置了生效起止时间段的区域会随播放进度实时亮起或虚化；
 * - 对标格式工厂 `CWizardDelogo`，支持单遍同时处理多个台标/字幕遮盖框。
 */
export function VideoDelogoStudio({
  sourcePath,
  info,
  bakeMetadata,
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
}: VideoDelogoStudioProps) {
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

  const [mode, setMode] = useState<DelogoWorkMode>("delogo");
  const [blurRadiusPx, setBlurRadiusPx] = useState<number>(14);
  const [compareOriginal, setCompareOriginal] = useState(false);
  const [canvasPreviewReady, setCanvasPreviewReady] = useState(false);
  const [frameTick, setFrameTick] = useState(0);
  const regionSeqRef = useRef(1);
  const [regions, setRegions] = useState<MaskRegionItem[]>([
    {
      id: "mask-1",
      x: 24,
      y: 24,
      width: 180,
      height: 64,
      fromText: "",
      toText: "",
    },
  ]);
  const [selectedId, setSelectedId] = useState<string>("mask-1");
  const [viewportBox, setViewportBox] = useState<{ width: number; height: number }>({
    width: 640,
    height: DEFAULT_VIDEO_PREVIEW_HEIGHT,
  });
  const [submitting, setSubmitting] = useState(false);

  const videoRef = useRef<HTMLVideoElement | null>(null);
  const fallbackImgRef = useRef<HTMLImageElement | null>(null);
  const previewCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const bufferCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const viewportRef = useRef<HTMLDivElement | null>(null);
  const stageRef = useRef<HTMLDivElement | null>(null);
  const resizeOriginRef = useRef<{ startY: number; startHeight: number } | null>(null);
  const latestHeightRef = useRef<number | null>(null);
  const fallbackSeqRef = useRef(0);
  const initializedSourceRef = useRef<string>("");
  const dragRef = useRef<{
    regionId: string;
    handle: BoxDragHandle;
    startClientX: number;
    startClientY: number;
    anchorFrameX: number;
    anchorFrameY: number;
    originBox: Pick<MaskRegionItem, "x" | "y" | "width" | "height">;
  } | null>(null);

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

  // 监听监视器容器尺寸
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

  // 切换视频源时打开 `zmedia` 流
  useEffect(() => {
    initializedSourceRef.current = "";
    setPlaying(false);
    setPlayheadSec(0);
    setNativeDims(null);
    setNativeDuration(0);
    setUseFfmpegFallback(false);
    setFallbackFrameUrl(null);
    setCanvasPreviewReady(false);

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

  // 首次拿到视频宽高时，在右上角默认放置一个合理比例的初始台标遮盖框
  useEffect(() => {
    if (!frameDims || !sourcePath) {
      return;
    }
    if (initializedSourceRef.current === sourcePath) {
      setRegions((prev) =>
        prev.map((item) => ({
          ...item,
          ...clampMaskBox(item, frameDims.width, frameDims.height, mode),
        })),
      );
      return;
    }
    initializedSourceRef.current = sourcePath;
    const defaultW = Math.round(clampNumber(frameDims.width * 0.2, 48, 280));
    const defaultH = Math.round(clampNumber(frameDims.height * 0.1, 28, 120));
    const marginX = Math.max(4, Math.round(frameDims.width * 0.03));
    const marginY = Math.max(4, Math.round(frameDims.height * 0.035));
    const initial = clampMaskBox(
      {
        x: frameDims.width - defaultW - marginX,
        y: marginY,
        width: defaultW,
        height: defaultH,
      },
      frameDims.width,
      frameDims.height,
      mode,
    );
    regionSeqRef.current = 1;
    setRegions([
      {
        id: "mask-1",
        ...initial,
        fromText: "",
        toText: "",
      },
    ]);
    setSelectedId("mask-1");
  }, [frameDims, sourcePath, mode]);

  // 切换 `delogo` / `blur` 模式时重新校验 1px 边界安全距离
  const handleChangeMode = (nextMode: DelogoWorkMode) => {
    setMode(nextMode);
    if (frameDims) {
      setRegions((prev) =>
        prev.map((item) => ({
          ...item,
          ...clampMaskBox(item, frameDims.width, frameDims.height, nextMode),
        })),
      );
    }
  };

  // FFmpeg 静帧兜底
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

  const selectedRegion = useMemo(
    () => defaultTo(defaultTo(regions.find((item) => item.id === selectedId), regions[0]), null),
    [regions, selectedId],
  );

  const selectedIndex = useMemo(
    () => regions.findIndex((item) => item.id === selectedRegion?.id),
    [regions, selectedRegion?.id],
  );

  // 将当前视频帧与所有生效区域的真实 `vf_delogo` 空间插值 / 指定像素半径模糊实时绘制到叠加 Canvas
  const paintRealtimeEffect = useCallback(() => {
    const overlayCanvas = previewCanvasRef.current;
    if (!overlayCanvas) {
      return;
    }
    const stageW = Math.max(1, Math.round(stageSize.width));
    const stageH = Math.max(1, Math.round(stageSize.height));
    if (overlayCanvas.width !== stageW || overlayCanvas.height !== stageH) {
      overlayCanvas.width = stageW;
      overlayCanvas.height = stageH;
    }
    const overlayCtx = overlayCanvas.getContext("2d");
    if (!overlayCtx) {
      return;
    }
    overlayCtx.clearRect(0, 0, stageW, stageH);

    if (compareOriginal || !frameDims || regions.length === 0) {
      return;
    }

    const sourceMedia = !useFfmpegFallback ? videoRef.current : fallbackImgRef.current;
    if (!sourceMedia) {
      return;
    }
    if (sourceMedia instanceof HTMLVideoElement && sourceMedia.readyState < 2) {
      return;
    }
    if (
      sourceMedia instanceof HTMLImageElement &&
      (!sourceMedia.complete || sourceMedia.naturalWidth <= 0)
    ) {
      return;
    }

    let bufCanvas = bufferCanvasRef.current;
    if (!bufCanvas) {
      bufCanvas = document.createElement("canvas");
      bufferCanvasRef.current = bufCanvas;
    }
    if (bufCanvas.width !== stageW || bufCanvas.height !== stageH) {
      bufCanvas.width = stageW;
      bufCanvas.height = stageH;
    }
    const bufCtx = bufCanvas.getContext("2d", { willReadFrequently: true });
    if (!bufCtx) {
      return;
    }

    try {
      bufCtx.drawImage(sourceMedia, 0, 0, stageW, stageH);
      const scaleX = stageW / frameDims.width;
      const scaleY = stageH / frameDims.height;
      const currentSec =
        !useFfmpegFallback && videoRef.current ? videoRef.current.currentTime : playheadSec;

      for (const region of regions) {
        if (!isRegionActiveAtTime(region, currentSec, totalDuration)) {
          continue;
        }
        const sx = clampNumber(Math.round(region.x * scaleX), 0, stageW - 1);
        const sy = clampNumber(Math.round(region.y * scaleY), 0, stageH - 1);
        const sw = clampNumber(Math.round(region.width * scaleX), 1, stageW - sx);
        const sh = clampNumber(Math.round(region.height * scaleY), 1, stageH - sy);

        if (mode === "delogo") {
          const px1 = Math.max(0, sx - 1);
          const py1 = Math.max(0, sy - 1);
          const px2 = Math.min(stageW - 1, sx + sw);
          const py2 = Math.min(stageH - 1, sy + sh);
          const pw = px2 - px1 + 1;
          const ph = py2 - py1 + 1;
          if (pw >= 3 && ph >= 3) {
            const patch = bufCtx.getImageData(px1, py1, pw, ph);
            interpolateDelogoPatch(patch.data, pw, ph);
            bufCtx.putImageData(patch, px1, py1);
            overlayCtx.putImageData(patch, px1, py1);
          }
        } else {
          // 按后端同源规则限制最大亮度模糊半径并折算到当前预览舞台缩放比
          const maxLuma = Math.max(
            1,
            Math.floor(Math.min(region.width, region.height) / 2) - 1,
          );
          const effectivePx = clampNumber(blurRadiusPx, 1, maxLuma);
          const stageBlur = Math.max(0.8, effectivePx * scaleX);

          overlayCtx.save();
          overlayCtx.beginPath();
          overlayCtx.rect(sx, sy, sw, sh);
          overlayCtx.clip();
          overlayCtx.filter = "none";
          overlayCtx.drawImage(bufCanvas, 0, 0);
          overlayCtx.filter = `blur(${stageBlur.toFixed(2)}px)`;
          overlayCtx.drawImage(bufCanvas, 0, 0);
          overlayCtx.restore();
        }
      }
      setCanvasPreviewReady(true);
    } catch {
      setCanvasPreviewReady(false);
    }
  }, [
    blurRadiusPx,
    compareOriginal,
    frameDims,
    mode,
    playheadSec,
    regions,
    stageSize.height,
    stageSize.width,
    totalDuration,
    useFfmpegFallback,
  ]);

  // 静态参数或单帧跳转时立即重绘效果层
  useEffect(() => {
    paintRealtimeEffect();
  }, [paintRealtimeEffect, frameTick]);

  // 视频播放期间逐帧同步刷新效果层
  useEffect(() => {
    if (!playing || useFfmpegFallback) {
      return;
    }
    let rafId = 0;
    const loop = () => {
      paintRealtimeEffect();
      rafId = window.requestAnimationFrame(loop);
    };
    rafId = window.requestAnimationFrame(loop);
    return () => window.cancelAnimationFrame(rafId);
  }, [playing, useFfmpegFallback, paintRealtimeEffect]);

  const handleAddRegion = () => {
    regionSeqRef.current += 1;
    const newId = `mask-${regionSeqRef.current}`;
    const baseW = frameDims ? Math.round(clampNumber(frameDims.width * 0.18, 48, 260)) : 160;
    const baseH = frameDims ? Math.round(clampNumber(frameDims.height * 0.1, 28, 110)) : 60;
    const offsetStep = (regions.length % 5) * 22;
    const rawBox = {
      x: 24 + offsetStep,
      y: 24 + offsetStep,
      width: baseW,
      height: baseH,
    };
    const clamped = frameDims
      ? clampMaskBox(rawBox, frameDims.width, frameDims.height, mode)
      : rawBox;
    setRegions((prev) => [
      ...prev,
      {
        id: newId,
        ...clamped,
        fromText: "",
        toText: "",
      },
    ]);
    setSelectedId(newId);
  };

  const handleRemoveRegion = useCallback((targetId: string) => {
    setRegions((prev) => {
      const removeIdx = prev.findIndex((item) => item.id === targetId);
      if (removeIdx < 0) {
        return prev;
      }
      const nextList = prev.filter((item) => item.id !== targetId);
      const fallbackNext =
        defaultTo(nextList[Math.min(removeIdx, nextList.length - 1)]?.id, "");
      setSelectedId((curSelected) =>
        curSelected === targetId ? fallbackNext : curSelected,
      );
      return nextList;
    });
  }, []);

  // 键盘 Backspace / Delete 删除当前选中的遮盖区域（聚焦在文本/数值输入框内时不抢按键）
  useEffect(() => {
    const handleKeyDown = (event: KeyboardEvent) => {
      if (
        event.defaultPrevented ||
        event.isComposing ||
        (event.key !== "Backspace" && event.key !== "Delete")
      ) {
        return;
      }
      const activeEl = document.activeElement;
      if (
        activeEl instanceof HTMLElement &&
        activeEl.closest('input, textarea, [contenteditable="true"]')
      ) {
        return;
      }
      if (selectedRegion) {
        event.preventDefault();
        handleRemoveRegion(selectedRegion.id);
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [handleRemoveRegion, selectedRegion]);

  const updateRegionPatch = (
    targetId: string,
    patch: Partial<MaskRegionItem>,
  ) => {
    setRegions((prev) =>
      prev.map((item) => {
        if (item.id !== targetId) {
          return item;
        }
        const merged = { ...item, ...patch };
        if (!frameDims) {
          return merged;
        }
        const clamped = clampMaskBox(merged, frameDims.width, frameDims.height, mode);
        return { ...merged, ...clamped };
      }),
    );
  };

  // 在空白视频画面上按住拖拽直接拉出一个新遮盖区域
  const handleStageDrawStart = (event: React.PointerEvent<HTMLDivElement>) => {
    if (!frameDims || event.button !== 0 || event.target !== event.currentTarget) {
      return;
    }
    const stageEl = stageRef.current;
    if (!stageEl || stageSize.width <= 0 || stageSize.height <= 0) {
      return;
    }
    event.preventDefault();
    event.currentTarget.setPointerCapture(event.pointerId);
    const rect = stageEl.getBoundingClientRect();
    const anchorFrameX = ((event.clientX - rect.left) / stageSize.width) * frameDims.width;
    const anchorFrameY = ((event.clientY - rect.top) / stageSize.height) * frameDims.height;

    regionSeqRef.current += 1;
    const newId = `mask-${regionSeqRef.current}`;
    const seed = clampMaskBox(
      {
        x: anchorFrameX,
        y: anchorFrameY,
        width: MIN_REGION_SIDE_PX,
        height: MIN_REGION_SIDE_PX,
      },
      frameDims.width,
      frameDims.height,
      mode,
    );
    setRegions((prev) => [
      ...prev,
      {
        id: newId,
        ...seed,
        fromText: "",
        toText: "",
      },
    ]);
    setSelectedId(newId);
    dragRef.current = {
      regionId: newId,
      handle: "draw",
      startClientX: event.clientX,
      startClientY: event.clientY,
      anchorFrameX,
      anchorFrameY,
      originBox: seed,
    };
  };

  const beginBoxDrag = (
    region: MaskRegionItem,
    handle: Exclude<BoxDragHandle, "draw">,
    event: React.PointerEvent<HTMLElement>,
  ) => {
    if (!frameDims || event.button !== 0) {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    event.currentTarget.setPointerCapture(event.pointerId);
    setSelectedId(region.id);
    dragRef.current = {
      regionId: region.id,
      handle,
      startClientX: event.clientX,
      startClientY: event.clientY,
      anchorFrameX: region.x,
      anchorFrameY: region.y,
      originBox: {
        x: region.x,
        y: region.y,
        width: region.width,
        height: region.height,
      },
    };
  };

  const movePointerDrag = (event: React.PointerEvent<HTMLElement>) => {
    const session = dragRef.current;
    if (!session || !frameDims || stageSize.width <= 0 || stageSize.height <= 0) {
      return;
    }
    const scaleX = frameDims.width / stageSize.width;
    const scaleY = frameDims.height / stageSize.height;

    if (session.handle === "draw") {
      const stageEl = stageRef.current;
      if (!stageEl) {
        return;
      }
      const rect = stageEl.getBoundingClientRect();
      const curX = ((event.clientX - rect.left) / stageSize.width) * frameDims.width;
      const curY = ((event.clientY - rect.top) / stageSize.height) * frameDims.height;
      const left = Math.min(session.anchorFrameX, curX);
      const top = Math.min(session.anchorFrameY, curY);
      const width = Math.max(MIN_REGION_SIDE_PX, Math.abs(curX - session.anchorFrameX));
      const height = Math.max(MIN_REGION_SIDE_PX, Math.abs(curY - session.anchorFrameY));
      const clamped = clampMaskBox(
        { x: left, y: top, width, height },
        frameDims.width,
        frameDims.height,
        mode,
      );
      setRegions((prev) =>
        prev.map((item) =>
          item.id === session.regionId ? { ...item, ...clamped } : item,
        ),
      );
      return;
    }

    const dxPx = (event.clientX - session.startClientX) * scaleX;
    const dyPx = (event.clientY - session.startClientY) * scaleY;
    const nextBox = applyBoxDragDelta(
      session.originBox,
      session.handle,
      dxPx,
      dyPx,
      frameDims.width,
      frameDims.height,
      mode,
    );
    setRegions((prev) =>
      prev.map((item) =>
        item.id === session.regionId ? { ...item, ...nextBox } : item,
      ),
    );
  };

  const endPointerDrag = (event: React.PointerEvent<HTMLElement>) => {
    if (dragRef.current) {
      if (event.currentTarget.hasPointerCapture(event.pointerId)) {
        event.currentTarget.releasePointerCapture(event.pointerId);
      }
      dragRef.current = null;
    }
  };

  // 监视器高度拖拽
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

  const pausePlayback = useCallback(() => {
    const el = videoRef.current;
    if (el && !el.paused) {
      el.pause();
    }
    setPlaying(false);
  }, []);

  const togglePlay = () => {
    if (useFfmpegFallback) {
      return;
    }
    const el = videoRef.current;
    if (!el) {
      return;
    }
    if (el.paused) {
      void el.play().catch(() => {});
    } else {
      el.pause();
    }
  };

  // 播放期间 60fps 顺滑同步胶片播放指针
  useEffect(() => {
    if (!playing || useFfmpegFallback) {
      return;
    }
    let rafId = 0;
    const sync = () => {
      if (videoRef.current) {
        setPlayheadSec(videoRef.current.currentTime);
      }
      rafId = window.requestAnimationFrame(sync);
    };
    rafId = window.requestAnimationFrame(sync);
    return () => window.cancelAnimationFrame(rafId);
  }, [playing, useFfmpegFallback]);

  const handleScrub = useCallback(
    (nextSec: number) => {
      const clamped = clampNumber(nextSec, 0, Math.max(0, totalDuration));
      setPlayheadSec(clamped);
      if (!useFfmpegFallback && videoRef.current) {
        videoRef.current.currentTime = clamped;
      }
    },
    [totalDuration, useFfmpegFallback],
  );

  const selectedTimeSpan = useMemo(
    () =>
      selectedRegion
        ? resolveActiveTimeSpan(selectedRegion.fromText, selectedRegion.toText, totalDuration)
        : { startSec: 0, endSec: totalDuration, isTrimmed: false },
    [selectedRegion, totalDuration],
  );

  const handleSelectedRegionRangeChange = useCallback(
    (nextStart: number, nextEnd: number) => {
      if (!selectedRegion) {
        return;
      }
      const serialized = serializeActiveTimeSpan(nextStart, nextEnd, totalDuration);
      setRegions((prev) =>
        prev.map((item) =>
          item.id === selectedRegion.id
            ? { ...item, fromText: serialized.fromText, toText: serialized.toText }
            : item,
        ),
      );
    },
    [selectedRegion, totalDuration],
  );

  const handleRunDelogo = async () => {
    if (!frameDims || regions.length === 0) {
      return;
    }
    setSubmitting(true);
    try {
      const ext = extractFileExtension(sourcePath) || ".mp4";
      const outputPath = await computeSuffixedOutput(sourcePath, `-delogo${ext}`, outDirOverride);
      if (!outputPath) {
        pushToast("error", "无法推导输出路径");
        return;
      }
      const folder = await resolveParentDir(outputPath);

      const buildArgs = (inputArg: string): string[] => {
        const cmd = ["media", "delogo", inputArg, outputPath, "--mode", mode];
        if (mode === "blur") {
          cmd.push("--blur-radius", String(clampNumber(Math.round(blurRadiusPx), 1, 120)));
        }
        for (const box of regions) {
          const safe = clampMaskBox(box, frameDims.width, frameDims.height, mode);
          const base = `${safe.x},${safe.y},${safe.width},${safe.height}`;
          const fromTrim = box.fromText.trim();
          const toTrim = box.toText.trim();
          const maxDur = totalDuration > 0 ? totalDuration : 86_400;
          const rawFrom = fromTrim ? parseTimecodeText(fromTrim) : null;
          const rawTo = toTrim ? parseTimecodeText(toTrim) : null;
          const parsedFrom = !isNull(rawFrom) ? clampNumber(rawFrom, 0, maxDur) : null;
          const parsedTo = !isNull(rawTo) ? clampNumber(rawTo, 0, maxDur) : null;
          const fromStr = !isNull(parsedFrom) ? formatShortSeconds(parsedFrom) : fromTrim;
          const toStr = !isNull(parsedTo) ? formatShortSeconds(parsedTo) : toTrim;
          const spec = fromStr || toStr ? `${base},${fromStr},${toStr}` : base;
          cmd.push("--box", spec);
        }
        return cmd;
      };

      const verb = mode === "delogo" ? "去除水印" : "区域马赛克";
      const summaryHint = `${regions.length} 个区域`;
      const canBake = Boolean(bakeMetadata && info && info.bakeable.length > 0);
      const productExt = extractFileExtension(outputPath);

      if (canBake && isVideoFileExtension(productExt)) {
        const hasNonRotation = Boolean(
          info?.bakeable.some((kind) => kind !== "rotation"),
        );
        if (hasNonRotation) {
          const stagedInput = await createTransientBakeTarget(sourcePath, outputPath);
          await launchTaskPipeline({
            title: displayLeafName(sourcePath),
            verb: `${verb}（已烘焙）`,
            summarizeKind: "media-studio",
            summaryHint,
            steps: [
              ["media", "bake", sourcePath, stagedInput],
              buildArgs(stagedInput),
            ],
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
        verb,
        summarizeKind: "media-studio",
        summaryHint,
        args: buildArgs(sourcePath),
        workingDir: folder,
        folder,
        product: outputPath,
      });
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="mt-4 space-y-4">
      {/* 可视化多区域遮盖实时预览监视器 */}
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
            onPointerDown={handleStageDrawStart}
            onPointerMove={movePointerDrag}
            onPointerUp={endPointerDrag}
            onPointerCancel={endPointerDrag}
            title="在画面空白处拖拽可直接框选新增遮盖区域"
            className="relative cursor-crosshair touch-none select-none"
          >
            {!useFfmpegFallback && streamSession ? (
              <video
                ref={videoRef}
                src={streamSession.url}
                crossOrigin="anonymous"
                muted={muted}
                playsInline
                preload="auto"
                onLoadedMetadata={(event) => {
                  const el = event.currentTarget;
                  if (el.videoWidth > 0 && el.videoHeight > 0) {
                    setNativeDims({ width: el.videoWidth, height: el.videoHeight });
                  }
                  if (Number.isFinite(el.duration) && el.duration > 0) {
                    setNativeDuration(el.duration);
                  }
                }}
                onLoadedData={() => setFrameTick((n) => n + 1)}
                onSeeked={() => setFrameTick((n) => n + 1)}
                onTimeUpdate={(event) => {
                  setPlayheadSec(event.currentTarget.currentTime);
                }}
                onPlay={() => setPlaying(true)}
                onPause={() => {
                  setPlaying(false);
                  setFrameTick((n) => n + 1);
                }}
                onEnded={() => setPlaying(false)}
                onError={() => {
                  setPlaying(false);
                  setUseFfmpegFallback(true);
                }}
                className="pointer-events-none block h-full w-full object-fill"
              />
            ) : fallbackFrameUrl ? (
              <img
                ref={fallbackImgRef}
                src={fallbackFrameUrl}
                alt="视频去水印预览帧"
                draggable={false}
                onLoad={() => setFrameTick((n) => n + 1)}
                className="pointer-events-none block h-full w-full object-fill"
              />
            ) : (
              <div className="pointer-events-none flex h-full w-full items-center justify-center text-[12px] text-white/60">
                <Loader2 className="mr-2 h-4 w-4 animate-spin" />
                正在加载视频画面…
              </div>
            )}

            {/* 真像素级去台标插值 / 指定半径高斯模糊实时合成画布 */}
            <canvas
              ref={previewCanvasRef}
              aria-hidden="true"
              className={cn(
                "pointer-events-none absolute inset-0 h-full w-full",
                compareOriginal && "opacity-0",
              )}
            />

            {fallbackLoading && (
              <div className="pointer-events-none absolute top-2 right-2 rounded bg-black/60 px-2 py-0.5 text-[11px] text-white/80">
                抽帧刷新中…
              </div>
            )}

            {/* 渲染全部遮盖矩形（实时预览模糊/去台标遮挡 + 八向调节把手） */}
            {frameDims &&
              regions.map((region, idx) => {
                const isSelected = region.id === selectedRegion?.id;
                const activeNow = isRegionActiveAtTime(region, playheadSec, totalDuration);
                const leftPct = (region.x / frameDims.width) * 100;
                const topPct = (region.y / frameDims.height) * 100;
                const widthPct = (region.width / frameDims.width) * 100;
                const heightPct = (region.height / frameDims.height) * 100;

                return (
                  <div
                    key={region.id}
                    role="button"
                    tabIndex={0}
                    aria-label={`遮盖区域 ${idx + 1}`}
                    title="左键拖动，右键或按 Del / 退格键删除"
                    style={{
                      left: `${leftPct}%`,
                      top: `${topPct}%`,
                      width: `${widthPct}%`,
                      height: `${heightPct}%`,
                    }}
                    onContextMenu={(event) => {
                      event.preventDefault();
                      event.stopPropagation();
                      handleRemoveRegion(region.id);
                    }}
                    onPointerDown={(event) => beginBoxDrag(region, "move", event)}
                    onPointerMove={movePointerDrag}
                    onPointerUp={endPointerDrag}
                    onPointerCancel={endPointerDrag}
                    className={cn(
                      "absolute cursor-move touch-none transition-opacity duration-150",
                      !activeNow &&
                        "border border-dashed border-white/55 bg-black/15 opacity-55",
                      activeNow &&
                        !canvasPreviewReady &&
                        !compareOriginal &&
                        mode === "blur" &&
                        "bg-white/[0.06] backdrop-blur-md",
                      isSelected
                        ? "z-20 ring-1 ring-[#5b9bd5] shadow-[0_0_0_1px_rgba(0,0,0,0.35)]"
                        : "z-10 ring-1 ring-white/45 hover:ring-white/85",
                    )}
                  >
                    {/* 编号角标 */}
                    <span
                      className={cn(
                        "pointer-events-none absolute -top-5 left-0 inline-flex items-center gap-1 rounded px-1.5 py-0.25 font-mono text-[10.5px] font-semibold whitespace-nowrap text-white shadow-sm",
                        isSelected ? "bg-[var(--primary)]" : "bg-black/70",
                      )}
                    >
                      #{idx + 1}
                      {!activeNow && <span className="font-sans font-normal opacity-80">未生效</span>}
                    </span>

                    {/* 选中态八向缩放把手 */}
                    {isSelected && (
                      <>
                        {(
                          [
                            { id: "nw", pos: "-top-1.5 -left-1.5 cursor-nwse-resize" },
                            { id: "ne", pos: "-top-1.5 -right-1.5 cursor-nesw-resize" },
                            { id: "sw", pos: "-bottom-1.5 -left-1.5 cursor-nesw-resize" },
                            { id: "se", pos: "-right-1.5 -bottom-1.5 cursor-nwse-resize" },
                            {
                              id: "n",
                              pos: "-top-1.5 left-1/2 -translate-x-1/2 cursor-ns-resize",
                            },
                            {
                              id: "s",
                              pos: "-bottom-1.5 left-1/2 -translate-x-1/2 cursor-ns-resize",
                            },
                            {
                              id: "w",
                              pos: "top-1/2 -left-1.5 -translate-y-1/2 cursor-ew-resize",
                            },
                            {
                              id: "e",
                              pos: "top-1/2 -right-1.5 -translate-y-1/2 cursor-ew-resize",
                            },
                          ] as const
                        ).map((handle) => (
                          <div
                            key={handle.id}
                            onPointerDown={(event) => beginBoxDrag(region, handle.id, event)}
                            onPointerMove={movePointerDrag}
                            onPointerUp={endPointerDrag}
                            onPointerCancel={endPointerDrag}
                            className={cn(
                              "absolute z-30 flex h-3.5 w-3.5 touch-none items-center justify-center",
                              handle.pos,
                            )}
                          >
                            <span className="h-2 w-2 rounded-[2px] border border-[var(--primary)] bg-white shadow-xs" />
                          </div>
                        ))}
                      </>
                    )}
                  </div>
                );
              })}
          </div>
        </div>

        {/* 底边高度拖拽分隔条 */}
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

        {/* 胶片双端可拖动生效时段控制器（绑定当前选中遮盖区域） */}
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
          rangeEnabled={Boolean(selectedRegion)}
          startSec={selectedTimeSpan.startSec}
          endSec={selectedTimeSpan.endSec}
          onChangeRange={selectedRegion ? handleSelectedRegionRangeChange : undefined}
          rangeBadgePrefix={selectedRegion ? `#${selectedIndex + 1} 生效` : "生效"}
          fullSpanLabel={selectedRegion ? `#${selectedIndex + 1} 全程` : "全程"}
          extraRightSlot={
            <div className="flex items-center gap-1.5">
              {regions.length > 0 && (
                <button
                  type="button"
                  onPointerDown={() => setCompareOriginal(true)}
                  onPointerUp={() => setCompareOriginal(false)}
                  onPointerLeave={() => setCompareOriginal(false)}
                  onPointerCancel={() => setCompareOriginal(false)}
                  title="按住临时查看遮盖前原画面"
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
              )}
              <Button variant="outline" size="sm" onClick={handleAddRegion}>
                <Plus className="size-3.5" />
                添加区域
              </Button>
            </div>
          }
        />
      </SurfaceCard>

      {/* 算法模式、选中区域精调与输出设置 */}
      <SurfaceCard className="divide-y divide-[var(--border)] overflow-hidden">
        <FieldRow
          label="遮盖算法"
          hint={
            mode === "delogo"
              ? "取边框外圈像素插值抹平，适合小台标"
              : "局部像素模糊覆盖，适合字幕与复杂背景"
          }
        >
          <SegmentedControl<DelogoWorkMode>
            ariaLabel="遮盖方式"
            value={mode}
            options={[
              { value: "delogo", label: "智能去台标" },
              { value: "blur", label: "区域马赛克模糊" },
            ]}
            onChange={handleChangeMode}
          />
        </FieldRow>

        {mode === "blur" && (
          <FieldRow label="模糊像素" hint="数值越大模糊越强">
            <div className="flex flex-wrap items-center gap-3">
              <Slider
                value={blurRadiusPx}
                min={2}
                max={60}
                step={1}
                ariaLabel="模糊像素半径"
                onChange={setBlurRadiusPx}
                className="max-w-[220px] min-w-[140px] flex-1"
              />
              <div className="inline-flex items-center gap-1.5">
                <NumberField
                  value={blurRadiusPx}
                  onValueChange={(val) => {
                    if (!isNull(val) && Number.isFinite(val)) {
                      setBlurRadiusPx(clampNumber(Math.round(val), 1, 120));
                    }
                  }}
                  min={1}
                  max={120}
                  step={1}
                  ariaLabel="模糊像素数值"
                  className="w-[112px]"
                />
                <span className="text-[12px] text-[var(--muted-foreground)]">px</span>
              </div>
            </div>
          </FieldRow>
        )}

        {selectedRegion ? (
          <FieldRow
            label={`遮盖区域（${regions.length}）`}
            hint="右键选框或按退格/Del 键可删除"
          >
            <div className="space-y-3">
              {/* 区域切换标签栏 */}
              <div className="flex flex-wrap items-center gap-1.5">
                {regions.map((item, idx) => {
                  const active = item.id === selectedRegion.id;
                  const timed = Boolean(item.fromText.trim() || item.toText.trim());
                  return (
                    <button
                      key={item.id}
                      type="button"
                      onClick={() => setSelectedId(item.id)}
                      onContextMenu={(event) => {
                        event.preventDefault();
                        event.stopPropagation();
                        handleRemoveRegion(item.id);
                      }}
                      title="左键切换，右键删除该区域"
                      className={cn(
                        "inline-flex h-7 cursor-pointer items-center gap-1.5 rounded-md border px-2.5 font-mono text-[12px] transition-colors",
                        active
                          ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] font-medium text-[var(--primary)]"
                          : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:text-[var(--foreground)]",
                      )}
                    >
                      <span>#{idx + 1}</span>
                      <span className="text-[11px] opacity-80">
                        {item.width}×{item.height}
                      </span>
                      {timed && (
                        <span className="rounded bg-[var(--surface-hover)] px-1 font-sans text-[10px]">
                          定时
                        </span>
                      )}
                    </button>
                  );
                })}
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => handleRemoveRegion(selectedRegion.id)}
                  className="h-7 px-2 text-[12px] text-[var(--danger)] hover:bg-[var(--danger-hover)] hover:text-[var(--danger)]"
                >
                  <Trash2 className="size-3.5" />
                  删除 #{selectedIndex + 1}
                </Button>
              </div>

              {/* 当前选中区域的坐标与宽高 */}
              <div className="grid max-w-xl grid-cols-2 gap-2.5 sm:grid-cols-4">
                <div className="space-y-1">
                  <div className="text-[11px] text-[var(--muted-foreground)]">起点 X</div>
                  <NumberField
                    value={selectedRegion.x}
                    onValueChange={(val) => {
                      if (!isNull(val)) updateRegionPatch(selectedRegion.id, { x: val });
                    }}
                    min={mode === "delogo" ? 1 : 0}
                    max={frameDims ? Math.max(0, frameDims.width - selectedRegion.width) : undefined}
                    step={1}
                    showStepper={false}
                    suffix="px"
                    ariaLabel="遮盖起点 X"
                    className="w-full"
                  />
                </div>
                <div className="space-y-1">
                  <div className="text-[11px] text-[var(--muted-foreground)]">起点 Y</div>
                  <NumberField
                    value={selectedRegion.y}
                    onValueChange={(val) => {
                      if (!isNull(val)) updateRegionPatch(selectedRegion.id, { y: val });
                    }}
                    min={mode === "delogo" ? 1 : 0}
                    max={frameDims ? Math.max(0, frameDims.height - selectedRegion.height) : undefined}
                    step={1}
                    showStepper={false}
                    suffix="px"
                    ariaLabel="遮盖起点 Y"
                    className="w-full"
                  />
                </div>
                <div className="space-y-1">
                  <div className="text-[11px] text-[var(--muted-foreground)]">宽度</div>
                  <NumberField
                    value={selectedRegion.width}
                    onValueChange={(val) => {
                      if (!isNull(val)) updateRegionPatch(selectedRegion.id, { width: val });
                    }}
                    min={MIN_REGION_SIDE_PX}
                    max={frameDims ? frameDims.width : undefined}
                    step={1}
                    showStepper={false}
                    suffix="px"
                    ariaLabel="遮盖宽度"
                    className="w-full"
                  />
                </div>
                <div className="space-y-1">
                  <div className="text-[11px] text-[var(--muted-foreground)]">高度</div>
                  <NumberField
                    value={selectedRegion.height}
                    onValueChange={(val) => {
                      if (!isNull(val)) updateRegionPatch(selectedRegion.id, { height: val });
                    }}
                    min={MIN_REGION_SIDE_PX}
                    max={frameDims ? frameDims.height : undefined}
                    step={1}
                    showStepper={false}
                    suffix="px"
                    ariaLabel="遮盖高度"
                    className="w-full"
                  />
                </div>
              </div>

              {/* 生效时段（与上方胶片时间轴双端把手实时联动） */}
              <div className="flex flex-wrap items-center gap-2 pt-0.5">
                <span className="text-[12px] text-[var(--muted-foreground)]">生效时段：</span>
                <VideoTimeRangeInputs
                  startSec={selectedTimeSpan.startSec}
                  endSec={selectedTimeSpan.endSec}
                  totalDuration={totalDuration}
                  onChangeRange={handleSelectedRegionRangeChange}
                  onSeek={handleScrub}
                  resetLabel="恢复全程"
                />
              </div>
            </div>
          </FieldRow>
        ) : (
          <FieldRow label="遮盖区域">
            <div className="flex items-center gap-2.5 pt-0.5 text-[12.5px] text-[var(--muted-foreground)]">
              <span>暂未添加区域，直接在上方画面按住左键拖拽即可框选</span>
              <Button variant="outline" size="sm" onClick={handleAddRegion}>
                <Plus className="size-3.5" />
                添加区域
              </Button>
            </div>
          </FieldRow>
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
          disabled={submitting || !frameDims || regions.length === 0}
          onClick={() => void handleRunDelogo()}
        >
          <Eraser className="size-4" />
          {regions.length === 0
            ? "请先在画面上框选区域"
            : mode === "delogo"
              ? `开始去除水印（${regions.length} 个区域${bakeMetadata && info && info.bakeable.length > 0 ? " · 含烘焙" : ""}）`
              : `开始打马赛克（${regions.length} 个区域${bakeMetadata && info && info.bakeable.length > 0 ? " · 含烘焙" : ""}）`}
        </Button>
      </div>
    </div>
  );
}
