import { useAtom } from "jotai";
import {
  FolderOpen,
  ImagePlus,
  Loader2,
  Stamp,
  X,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  CanvasSmartGuides,
  solveBoxSnap1D,
  type SmartGuideLine,
} from "@/components/media/CanvasSmartGuides";
import {
  VideoTimeRangeInputs,
  VideoTimelineRangeBar,
  resolveActiveTimeSpan,
  serializeActiveTimeSpan,
} from "@/components/media/VideoRangeTimeline";
import { Button } from "@/components/ui/Button";
import { FieldRow, SurfaceCard } from "@/components/ui/Card";
import { ColorPicker } from "@/components/ui/ColorPicker";
import { NumberField } from "@/components/ui/NumberField";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { OutputDirField } from "@/components/ui/SettingRow";
import { Slider } from "@/components/ui/Slider";
import { useApp } from "@/context/AppContext";
import {
  closeMediaStream,
  computeSuffixedOutput,
  createTransientBakeTarget,
  createTransientPngBeside,
  grabVideoFrameDataUrl,
  openMediaStreamUrl,
  pickFiles,
  readImagePreviewBytes,
  registerNativeDropZone,
  resolveParentDir,
  type MediaStreamSession,
} from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { displayLeafName } from "@/lib/format";
import {
  detectPreviewMime,
  extractFileExtension,
  IMAGE_DIALOG_FILTERS,
  isVideoFileExtension,
  type MediaInfoReport,
} from "@/lib/mediaSpec";
import { clampNumber, parseTimecodeText } from "@/lib/timelineSpec";
import { renderTextWatermarkPng } from "@/lib/watermarkCanvas";
import {
  DEFAULT_VIDEO_PREVIEW_HEIGHT,
  videoPreviewHeightAtom,
} from "@/store/preferences";
import { isNull } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

export interface VideoWatermarkStudioProps {
  sourcePath: string;
  info: MediaInfoReport | null;
  bakeMetadata: boolean;
  outDirOverride: string;
  defaultParentDir: string;
  onChangeOutDir: (dir: string) => void;
  onPickOutDir: () => void;
}

type AnchorPresetId =
  | "top-left"
  | "top-center"
  | "top-right"
  | "center-left"
  | "center"
  | "center-right"
  | "bottom-left"
  | "bottom-center"
  | "bottom-right"
  | "custom";

type CornerHandle = "nw" | "ne" | "sw" | "se";

const ANCHOR_PRESETS: { id: Exclude<AnchorPresetId, "custom">; label: string }[] = [
  { id: "top-left", label: "左上" },
  { id: "top-center", label: "顶中" },
  { id: "top-right", label: "右上" },
  { id: "center-left", label: "左中" },
  { id: "center", label: "居中" },
  { id: "center-right", label: "右中" },
  { id: "bottom-left", label: "左下" },
  { id: "bottom-center", label: "底中" },
  { id: "bottom-right", label: "右下" },
];

/** 与引擎默认 `--margin 24` 一致的九宫格安全边距（像素） */
const DEFAULT_MARGIN_PX = 24;

/** 预览监视器最小可拖高度（px） */
const MONITOR_MIN_HEIGHT = 200;

/** 预览监视器最大可拖高度（px） */
const MONITOR_MAX_HEIGHT = 680;

/** 舞台四周内边距（px） */
const STAGE_PADDING_PX = 12;

/** FFmpeg 静帧兜底最大宽度（px） */
const FALLBACK_MONITOR_WIDTH = 860;

/** 根据九宫格预设、画面宽高与水印宽高计算左上角像素坐标 */
function computePresetCoords(
  preset: Exclude<AnchorPresetId, "custom">,
  frameW: number,
  frameH: number,
  wmW: number,
  wmH: number,
): { x: number; y: number } {
  const marginX = Math.min(DEFAULT_MARGIN_PX, Math.max(0, Math.floor((frameW - wmW) / 2)));
  const marginY = Math.min(DEFAULT_MARGIN_PX, Math.max(0, Math.floor((frameH - wmH) / 2)));
  const midX = Math.round((frameW - wmW) / 2);
  const midY = Math.round((frameH - wmH) / 2);
  const rightX = Math.max(0, frameW - wmW - marginX);
  const bottomY = Math.max(0, frameH - wmH - marginY);

  switch (preset) {
    case "top-left":
      return { x: marginX, y: marginY };
    case "top-center":
      return { x: midX, y: marginY };
    case "top-right":
      return { x: rightX, y: marginY };
    case "center-left":
      return { x: marginX, y: midY };
    case "center":
      return { x: midX, y: midY };
    case "center-right":
      return { x: rightX, y: midY };
    case "bottom-left":
      return { x: marginX, y: bottomY };
    case "bottom-center":
      return { x: midX, y: bottomY };
    case "bottom-right":
      return { x: rightX, y: bottomY };
  }
}

function formatShortSeconds(sec: number): string {
  return Number(sec.toFixed(2)).toString();
}

function isWatermarkActiveAtTime(
  fromText: string,
  toText: string,
  currentTimeSec: number,
  totalDuration: number,
): boolean {
  const fromTrim = fromText.trim();
  const toTrim = toText.trim();
  if (!fromTrim && !toTrim) {
    return true;
  }
  const maxDur = totalDuration > 0 ? totalDuration : 86_400;
  const rawStart = fromTrim ? parseTimecodeText(fromTrim) : null;
  const rawEnd = toTrim ? parseTimecodeText(toTrim) : null;
  const start = !isNull(rawStart) ? clampNumber(rawStart, 0, maxDur) : 0;
  const end = !isNull(rawEnd) ? clampNumber(rawEnd, 0, maxDur) : maxDur;
  return currentTimeSec + 0.02 >= start && currentTimeSec - 0.02 <= end;
}

/**
 * 可视化视频加水印工作台：
 * - 实时视频预览舞台上直接渲染真实抗锯齿文字水印或透明 Logo 图层；
 * - 支持在画面上按住水印自由拖拽定位、拉动四角控制柄直接缩放大小，亦支持九宫格一键对齐；
 * - 「水印大小」与「不透明度」分属独立设置行，互不挤压。
 */
export function VideoWatermarkStudio({
  sourcePath,
  info,
  bakeMetadata,
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
}: VideoWatermarkStudioProps) {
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

  const [wmSource, setWmSource] = useState<"text" | "image">("text");
  const [wmText, setWmText] = useState("zpack");
  const [wmColor, setWmColor] = useState("#FFFFFF");
  const [wmImagePath, setWmImagePath] = useState("");

  const [wmPreviewUrl, setWmPreviewUrl] = useState<string | null>(null);
  const [wmAspect, setWmAspect] = useState<number>(2.6);

  const [anchorPreset, setAnchorPreset] = useState<AnchorPresetId>("bottom-right");
  const [customPos, setCustomPos] = useState<{ x: number; y: number }>({ x: 24, y: 24 });
  const [wmScale, setWmScale] = useState<number>(18);
  const [wmOpacity, setWmOpacity] = useState<number>(75);
  const [wmFrom, setWmFrom] = useState("");
  const [wmTo, setWmTo] = useState("");

  const [viewportBox, setViewportBox] = useState<{ width: number; height: number }>({
    width: 640,
    height: DEFAULT_VIDEO_PREVIEW_HEIGHT,
  });
  const [submitting, setSubmitting] = useState(false);
  const [smartGuides, setSmartGuides] = useState<SmartGuideLine[]>([]);
  const [logoDropHovering, setLogoDropHovering] = useState(false);

  const videoRef = useRef<HTMLVideoElement | null>(null);
  const viewportRef = useRef<HTMLDivElement | null>(null);
  const logoDropZoneRef = useRef<HTMLDivElement | null>(null);
  const resizeOriginRef = useRef<{ startY: number; startHeight: number } | null>(null);
  const latestHeightRef = useRef<number | null>(null);
  const fallbackSeqRef = useRef(0);
  const dragSessionRef = useRef<
    | {
        kind: "move";
        startClientX: number;
        startClientY: number;
        originX: number;
        originY: number;
      }
    | {
        kind: "scale";
        corner: CornerHandle;
        startClientX: number;
        anchorRightX: number;
        anchorBottomY: number;
        originX: number;
        originY: number;
        originW: number;
        originH: number;
      }
    | null
  >(null);

  const monitorHeight = clampNumber(
    defaultTo(defaultTo(draftHeight, storedHeight), DEFAULT_VIDEO_PREVIEW_HEIGHT),
    MONITOR_MIN_HEIGHT,
    MONITOR_MAX_HEIGHT,
  );

  // 注册视频水印 Logo 局部拖放区：拖到此框直接载入或替换 Logo 图片，不误替换源视频
  useEffect(() => {
    if (wmSource !== "image") {
      setLogoDropHovering(false);
      return;
    }
    const logoExts = new Set([
      ".png",
      ".jpg",
      ".jpeg",
      ".webp",
      ".bmp",
      ".gif",
      ".tif",
      ".tiff",
      ".heic",
      ".heif",
      ".avif",
      ".svg",
    ]);
    return registerNativeDropZone({
      id: "video-watermark-logo-zone",
      getRect: () => defaultTo(logoDropZoneRef.current?.getBoundingClientRect(), null),
      onHoverChange: setLogoDropHovering,
      onDrop: (paths) => {
        const picked = paths.find((rawPath) =>
          logoExts.has(extractFileExtension(rawPath).toLowerCase()),
        );
        if (!picked) {
          pushToast("warning", "请拖入 PNG / JPG / WebP 等图片文件作为水印 Logo");
          return;
        }
        setWmImagePath(picked);
      },
    });
  }, [wmSource, pushToast]);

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

  // 监听监视器视口宽高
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

  // 实时生成文字水印或加载所选图片水印用于画面叠加预览
  useEffect(() => {
    let cancelled = false;
    let createdUrl: string | null = null;

    if (wmSource === "text") {
      const trimmed = wmText.trim();
      if (!trimmed) {
        setWmPreviewUrl(null);
        return;
      }
      void renderTextWatermarkPng({
        text: trimmed,
        fontSizePx: 64,
        color: wmColor || "#FFFFFF",
      })
        .then((bytes) => {
          if (cancelled) {
            return;
          }
          const copy = new Uint8Array(bytes.byteLength);
          copy.set(bytes);
          createdUrl = URL.createObjectURL(new Blob([copy], { type: "image/png" }));
          setWmPreviewUrl(createdUrl);
        })
        .catch(() => {
          if (!cancelled) {
            setWmPreviewUrl(null);
          }
        });
    } else {
      if (!wmImagePath) {
        setWmPreviewUrl(null);
        return;
      }
      void readImagePreviewBytes(wmImagePath)
        .then((bytes) => {
          if (cancelled) {
            return;
          }
          const mime = detectPreviewMime(bytes);
          if (mime && bytes.length > 0) {
            const copy = new Uint8Array(bytes.byteLength);
            copy.set(bytes);
            createdUrl = URL.createObjectURL(new Blob([copy], { type: mime }));
            setWmPreviewUrl(createdUrl);
          } else {
            setWmPreviewUrl(null);
          }
        })
        .catch(() => {
          if (!cancelled) {
            setWmPreviewUrl(null);
          }
        });
    }

    return () => {
      cancelled = true;
      if (createdUrl) {
        URL.revokeObjectURL(createdUrl);
      }
    };
  }, [wmSource, wmText, wmColor, wmImagePath]);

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

  // 计算水印在源视频像素坐标系中的真实矩形（与引擎 FFmpeg `scale=W*pct:-1` + `overlay` 完全一致）
  const wmRectPx = useMemo(() => {
    if (!frameDims) {
      return null;
    }
    const safeAspect = Number.isFinite(wmAspect) && wmAspect > 0.05 ? wmAspect : 2;
    const width = Math.max(
      16,
      Math.round((frameDims.width * clampNumber(wmScale, 1, 100)) / 100),
    );
    const height = Math.max(8, Math.round(width / safeAspect));

    if (anchorPreset !== "custom") {
      const coords = computePresetCoords(
        anchorPreset,
        frameDims.width,
        frameDims.height,
        width,
        height,
      );
      return { x: coords.x, y: coords.y, width, height };
    }

    const x = Math.round(
      clampNumber(customPos.x, 0, Math.max(0, frameDims.width - width)),
    );
    const y = Math.round(
      clampNumber(customPos.y, 0, Math.max(0, frameDims.height - height)),
    );
    return { x, y, width, height };
  }, [anchorPreset, customPos.x, customPos.y, frameDims, wmAspect, wmScale]);

  const hasValidWatermark =
    wmSource === "text" ? wmText.trim().length > 0 : wmImagePath.length > 0;

  const activeAtPlayhead = isWatermarkActiveAtTime(
    wmFrom,
    wmTo,
    playheadSec,
    totalDuration,
  );

  // 水印拖拽移动与四角拖拽缩放
  const beginWatermarkMove = (event: React.PointerEvent<HTMLDivElement>) => {
    if (!frameDims || !wmRectPx || event.button !== 0) {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    event.currentTarget.setPointerCapture(event.pointerId);
    setAnchorPreset("custom");
    setCustomPos({ x: wmRectPx.x, y: wmRectPx.y });
    dragSessionRef.current = {
      kind: "move",
      startClientX: event.clientX,
      startClientY: event.clientY,
      originX: wmRectPx.x,
      originY: wmRectPx.y,
    };
  };

  const beginWatermarkScale = (
    corner: CornerHandle,
    event: React.PointerEvent<HTMLDivElement>,
  ) => {
    if (!frameDims || !wmRectPx || event.button !== 0) {
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    event.currentTarget.setPointerCapture(event.pointerId);
    dragSessionRef.current = {
      kind: "scale",
      corner,
      startClientX: event.clientX,
      anchorRightX: wmRectPx.x + wmRectPx.width,
      anchorBottomY: wmRectPx.y + wmRectPx.height,
      originX: wmRectPx.x,
      originY: wmRectPx.y,
      originW: wmRectPx.width,
      originH: wmRectPx.height,
    };
  };

  const moveWatermarkDrag = (event: React.PointerEvent<HTMLDivElement>) => {
    const session = dragSessionRef.current;
    if (!session || !frameDims || stageSize.width <= 0 || stageSize.height <= 0) {
      return;
    }
    const scaleX = frameDims.width / stageSize.width;
    const scaleY = frameDims.height / stageSize.height;

    if (session.kind === "move") {
      if (!wmRectPx) {
        return;
      }
      const dx = (event.clientX - session.startClientX) * scaleX;
      const dy = (event.clientY - session.startClientY) * scaleY;
      let candX = clampNumber(
        session.originX + dx,
        0,
        Math.max(0, frameDims.width - wmRectPx.width),
      );
      let candY = clampNumber(
        session.originY + dy,
        0,
        Math.max(0, frameDims.height - wmRectPx.height),
      );
      const guides: SmartGuideLine[] = [];

      if (!event.altKey) {
        const snapX = solveBoxSnap1D(
          candX,
          wmRectPx.width,
          frameDims.width,
          6.5 * scaleX,
          [
            { coord: frameDims.width / 2, match: "center", tone: "primary" },
            { coord: 0, match: "edge", tone: "primary" },
            { coord: frameDims.width, match: "edge", tone: "primary" },
            { coord: frameDims.width * 0.04, match: "edge", tone: "secondary" },
            { coord: frameDims.width * 0.96, match: "edge", tone: "secondary" },
          ],
        );
        const snapY = solveBoxSnap1D(
          candY,
          wmRectPx.height,
          frameDims.height,
          6.5 * scaleY,
          [
            { coord: frameDims.height / 2, match: "center", tone: "primary" },
            { coord: 0, match: "edge", tone: "primary" },
            { coord: frameDims.height, match: "edge", tone: "primary" },
            { coord: frameDims.height * 0.04, match: "edge", tone: "secondary" },
            { coord: frameDims.height * 0.96, match: "edge", tone: "secondary" },
          ],
        );
        candX = clampNumber(
          candX + snapX.delta,
          0,
          Math.max(0, frameDims.width - wmRectPx.width),
        );
        candY = clampNumber(
          candY + snapY.delta,
          0,
          Math.max(0, frameDims.height - wmRectPx.height),
        );
        if (!isNull(snapX.guidePercent)) {
          guides.push({ axis: "x", percent: snapX.guidePercent, tone: snapX.guideTone });
        }
        if (!isNull(snapY.guidePercent)) {
          guides.push({ axis: "y", percent: snapY.guidePercent, tone: snapY.guideTone });
        }
      }

      setSmartGuides(guides);
      setCustomPos({
        x: Math.round(candX),
        y: Math.round(candY),
      });
      return;
    }

    const dx = (event.clientX - session.startClientX) * scaleX;
    const growDir = session.corner.includes("e") ? 1 : -1;
    const nextWidthPx = clampNumber(
      session.originW + dx * growDir,
      frameDims.width * 0.04,
      frameDims.width * 0.9,
    );
    const nextPct = clampNumber(Math.round((nextWidthPx / frameDims.width) * 100), 4, 90);
    setWmScale(nextPct);

    if (anchorPreset === "custom") {
      const safeAspect = Number.isFinite(wmAspect) && wmAspect > 0.05 ? wmAspect : 2;
      const computedW = Math.max(16, Math.round((frameDims.width * nextPct) / 100));
      const computedH = Math.max(8, Math.round(computedW / safeAspect));
      const nextX = session.corner.includes("w")
        ? session.anchorRightX - computedW
        : session.originX;
      const nextY = session.corner.includes("n")
        ? session.anchorBottomY - computedH
        : session.originY;
      setCustomPos({
        x: Math.round(clampNumber(nextX, 0, Math.max(0, frameDims.width - computedW))),
        y: Math.round(clampNumber(nextY, 0, Math.max(0, frameDims.height - computedH))),
      });
    }
  };

  const endWatermarkDrag = (event: React.PointerEvent<HTMLDivElement>) => {
    if (dragSessionRef.current) {
      if (event.currentTarget.hasPointerCapture(event.pointerId)) {
        event.currentTarget.releasePointerCapture(event.pointerId);
      }
      dragSessionRef.current = null;
      setSmartGuides([]);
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

  const activeTimeSpan = useMemo(
    () => resolveActiveTimeSpan(wmFrom, wmTo, totalDuration),
    [wmFrom, wmTo, totalDuration],
  );

  const handleRangeChange = useCallback(
    (nextStart: number, nextEnd: number) => {
      const serialized = serializeActiveTimeSpan(nextStart, nextEnd, totalDuration);
      setWmFrom(serialized.fromText);
      setWmTo(serialized.toText);
    },
    [totalDuration],
  );

  const handlePickWatermarkImage = async () => {
    const picked = await pickFiles({
      title: "选择水印图片",
      multiple: false,
      directory: false,
      filters: IMAGE_DIALOG_FILTERS,
    });
    if (picked[0]) {
      setWmImagePath(picked[0]);
    }
  };

  const handleRunWatermark = async () => {
    if (!frameDims || !wmRectPx || !hasValidWatermark) {
      return;
    }
    setSubmitting(true);
    try {
      const ext = extractFileExtension(sourcePath) || ".mp4";
      const outputPath = await computeSuffixedOutput(sourcePath, `-wm${ext}`, outDirOverride);
      if (!outputPath) {
        pushToast("error", "无法推导输出路径");
        return;
      }

      let imageArg = wmImagePath;
      const cleanupFiles: string[] = [];
      if (wmSource === "text") {
        const pngBytes = await renderTextWatermarkPng({
          text: wmText,
          fontSizePx: 64,
          color: wmColor || "#FFFFFF",
        });
        imageArg = await createTransientPngBeside(outputPath, pngBytes);
        cleanupFiles.push(imageArg);
      }

      const posArg =
        anchorPreset === "custom" ? `${wmRectPx.x},${wmRectPx.y}` : anchorPreset;

      const buildArgs = (inputArg: string): string[] => {
        const cmd = [
          "media",
          "watermark",
          inputArg,
          outputPath,
          "--image",
          imageArg,
          "--position",
          posArg,
          "--opacity",
          String(clampNumber(Math.round(wmOpacity), 1, 100)),
          "--scale",
          String(clampNumber(Math.round(wmScale), 1, 100)),
        ];
        const maxDur = totalDuration > 0 ? totalDuration : 86_400;
        if (wmFrom.trim()) {
          const parsed = parseTimecodeText(wmFrom.trim());
          cmd.push(
            "--from",
            !isNull(parsed)
              ? formatShortSeconds(clampNumber(parsed, 0, maxDur))
              : wmFrom.trim(),
          );
        }
        if (wmTo.trim()) {
          const parsed = parseTimecodeText(wmTo.trim());
          cmd.push(
            "--to",
            !isNull(parsed)
              ? formatShortSeconds(clampNumber(parsed, 0, maxDur))
              : wmTo.trim(),
          );
        }
        return cmd;
      };

      const folder = await resolveParentDir(outputPath);
      const canBake = Boolean(bakeMetadata && info && info.bakeable.length > 0);
      const productExt = extractFileExtension(outputPath);

      if (canBake && isVideoFileExtension(productExt)) {
        const hasNonRotation = Boolean(
          info?.bakeable.some((kind) => kind !== "rotation"),
        );
        if (hasNonRotation) {
          const stagedInput = await createTransientBakeTarget(sourcePath, outputPath);
          cleanupFiles.push(stagedInput);
          await launchTaskPipeline({
            title: displayLeafName(sourcePath),
            verb: "添加水印（已烘焙）",
            summarizeKind: "media-studio",
            steps: [
              ["media", "bake", sourcePath, stagedInput],
              buildArgs(stagedInput),
            ],
            workingDir: folder,
            folder,
            product: outputPath,
            partialOutput: outputPath,
            cleanupFiles,
          });
          return;
        }
      }

      await launchTask({
        title: displayLeafName(sourcePath),
        verb: "添加水印",
        summarizeKind: "media-studio",
        args: buildArgs(sourcePath),
        workingDir: folder,
        folder,
        product: outputPath,
        cleanupFiles,
      });
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="mt-4 space-y-4">
      {/* 实时视频水印预览与自由拖拽舞台 */}
      <SurfaceCard className="overflow-hidden">
        <div
          ref={viewportRef}
          style={{ height: `${monitorHeight}px` }}
          className="relative flex w-full items-center justify-center overflow-hidden bg-[#0c1016]"
        >
          <div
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
                onTimeUpdate={(event) => {
                  setPlayheadSec(event.currentTarget.currentTime);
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
                alt="视频水印预览帧"
                draggable={false}
                className="pointer-events-none block h-full w-full object-fill"
              />
            ) : (
              <div className="pointer-events-none flex h-full w-full items-center justify-center text-[12px] text-white/60">
                <Loader2 className="mr-2 h-4 w-4 animate-spin" />
                正在加载视频画面…
              </div>
            )}

            {fallbackLoading && (
              <div className="pointer-events-none absolute top-2 right-2 rounded bg-black/60 px-2 py-0.5 text-[11px] text-white/80">
                抽帧刷新中…
              </div>
            )}

            {/* Photoshop 风格智能参考线（中心 / 四边 / 4% 安全边距自动吸附） */}
            <CanvasSmartGuides guides={smartGuides} />

            {/* 可交互实时水印图层（按住拖动位置、拉动四角缩放大小） */}
            {frameDims && wmRectPx && hasValidWatermark && (
              <div
                role="application"
                aria-label="拖动调整水印位置或拉动四角缩放大小"
                title="按住拖动位置，拉动四角缩放水印大小"
                style={{
                  left: `${(wmRectPx.x / frameDims.width) * 100}%`,
                  top: `${(wmRectPx.y / frameDims.height) * 100}%`,
                  width: `${(wmRectPx.width / frameDims.width) * 100}%`,
                  height: `${(wmRectPx.height / frameDims.height) * 100}%`,
                }}
                onPointerDown={beginWatermarkMove}
                onPointerMove={moveWatermarkDrag}
                onPointerUp={endWatermarkDrag}
                onPointerCancel={endWatermarkDrag}
                className={cn(
                  "group/wm absolute z-20 cursor-move touch-none rounded-[2px] ring-1 transition-shadow",
                  activeAtPlayhead
                    ? "ring-white/55 hover:ring-[#5b9bd5]"
                    : "border border-dashed border-white/55 ring-0",
                )}
              >
                {wmPreviewUrl ? (
                  <img
                    src={wmPreviewUrl}
                    alt="水印实时预览"
                    draggable={false}
                    onLoad={(event) => {
                      const img = event.currentTarget;
                      if (img.naturalWidth > 0 && img.naturalHeight > 0) {
                        setWmAspect(img.naturalWidth / img.naturalHeight);
                      }
                    }}
                    style={{
                      opacity: activeAtPlayhead ? wmOpacity / 100 : 0.22,
                    }}
                    className="pointer-events-none block h-full w-full object-contain"
                  />
                ) : (
                  <div
                    style={{ opacity: activeAtPlayhead ? wmOpacity / 100 : 0.25 }}
                    className="pointer-events-none flex h-full w-full items-center justify-center bg-black/35 px-2 text-[11px] text-white"
                  >
                    {wmSource === "image" ? displayLeafName(wmImagePath) : wmText}
                  </div>
                )}

                {!activeAtPlayhead && (
                  <span className="pointer-events-none absolute -top-5 left-0 rounded bg-black/70 px-1.5 py-0.25 text-[10px] whitespace-nowrap text-white/85">
                    当前时刻未显示
                  </span>
                )}

                {/* 四角等比缩放把手 */}
                {(
                  [
                    { id: "nw", pos: "-top-1.5 -left-1.5 cursor-nwse-resize" },
                    { id: "ne", pos: "-top-1.5 -right-1.5 cursor-nesw-resize" },
                    { id: "sw", pos: "-bottom-1.5 -left-1.5 cursor-nesw-resize" },
                    { id: "se", pos: "-right-1.5 -bottom-1.5 cursor-nwse-resize" },
                  ] as const
                ).map((corner) => (
                  <div
                    key={corner.id}
                    onPointerDown={(event) => beginWatermarkScale(corner.id, event)}
                    onPointerMove={moveWatermarkDrag}
                    onPointerUp={endWatermarkDrag}
                    onPointerCancel={endWatermarkDrag}
                    className={cn(
                      "absolute z-30 flex h-3.5 w-3.5 touch-none items-center justify-center opacity-85 transition-opacity group-hover/wm:opacity-100",
                      corner.pos,
                    )}
                  >
                    <span className="h-2 w-2 rounded-[2px] border border-[var(--primary)] bg-white shadow-xs" />
                  </div>
                ))}
              </div>
            )}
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

        {/* 胶片双端可拖动生效时段控制器 */}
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
          rangeEnabled
          startSec={activeTimeSpan.startSec}
          endSec={activeTimeSpan.endSec}
          onChangeRange={handleRangeChange}
          rangeBadgePrefix="生效"
          fullSpanLabel="全程显示"
          extraRightSlot={
            wmRectPx && hasValidWatermark ? (
              <span className="font-mono text-[11.5px] text-[var(--muted-foreground)] tabular-nums">
                X {wmRectPx.x} · Y {wmRectPx.y} · {wmRectPx.width}×{wmRectPx.height}
              </span>
            ) : null
          }
        />
      </SurfaceCard>

      {/* 水印参数面板（各控件独立分行，互不挤压） */}
      <SurfaceCard className="divide-y divide-[var(--border)] overflow-hidden">
        <FieldRow label="水印类型">
          <SegmentedControl<"text" | "image">
            ariaLabel="水印类型"
            value={wmSource}
            options={[
              { value: "text", label: "文字水印" },
              { value: "image", label: "图片 / Logo" },
            ]}
            onChange={setWmSource}
          />
        </FieldRow>

        {wmSource === "text" ? (
          <FieldRow label="文字与颜色">
            <div className="flex flex-wrap items-center gap-2.5">
              <input
                type="text"
                value={wmText}
                onChange={(event) => setWmText(event.target.value)}
                placeholder="输入水印文字"
                className="h-8.5 w-full max-w-[260px] rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 text-[13px] text-[var(--foreground)] outline-none placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)]"
              />
              <ColorPicker
                value={wmColor}
                supportsAlpha={false}
                ariaLabel="水印文字颜色"
                onChange={setWmColor}
              />
            </div>
          </FieldRow>
        ) : (
          <FieldRow label="水印图片" hint="建议透明底 PNG">
            <div
              ref={logoDropZoneRef}
              onClick={() => {
                if (!wmImagePath) {
                  void handlePickWatermarkImage();
                }
              }}
              className={cn(
                "flex items-center justify-between gap-2.5 rounded-lg border border-dashed px-3 py-2 transition-colors",
                logoDropHovering
                  ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] ring-2 ring-[var(--ring)]"
                  : wmImagePath
                    ? "border-[var(--border)] bg-[color-mix(in_srgb,var(--bg)_45%,var(--surface))]"
                    : "cursor-pointer border-[var(--border-strong)] bg-[color-mix(in_srgb,var(--bg)_45%,var(--surface))] hover:border-[var(--primary)] hover:bg-[var(--surface)]",
              )}
            >
              <div className="flex min-w-0 flex-1 items-center gap-2">
                <ImagePlus className="size-4 shrink-0 text-[var(--primary)]" />
                <span className="truncate text-[12.5px] text-[var(--foreground)]">
                  {logoDropHovering
                    ? "松开设为水印 Logo"
                    : wmImagePath
                      ? displayLeafName(wmImagePath)
                      : "拖入 Logo 图片到此处，或点击选择"}
                </span>
              </div>
              <div className="flex shrink-0 items-center gap-1.5">
                <Button
                  variant="outline"
                  size="sm"
                  onClick={(event) => {
                    event.stopPropagation();
                    void handlePickWatermarkImage();
                  }}
                >
                  {wmImagePath ? (
                    <FolderOpen className="size-3.5" />
                  ) : (
                    <ImagePlus className="size-3.5" />
                  )}
                  {wmImagePath ? "更换…" : "选择…"}
                </Button>
                {wmImagePath && (
                  <Button
                    variant="ghost"
                    size="sm"
                    aria-label="移除水印图片"
                    onClick={(event) => {
                      event.stopPropagation();
                      setWmImagePath("");
                    }}
                  >
                    <X className="size-3.5" />
                  </Button>
                )}
              </div>
            </div>
          </FieldRow>
        )}

        <FieldRow label="摆放位置" hint="也可直接在画面拖动水印">
          <div className="flex flex-wrap items-center gap-1.5">
            {ANCHOR_PRESETS.map((preset) => {
              const active = anchorPreset === preset.id;
              return (
                <button
                  key={preset.id}
                  type="button"
                  onClick={() => setAnchorPreset(preset.id)}
                  className={cn(
                    "h-7.5 cursor-pointer rounded-md border px-2.5 text-[12px] transition-colors",
                    active
                      ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] font-medium text-[var(--primary)]"
                      : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:text-[var(--foreground)]",
                  )}
                >
                  {preset.label}
                </button>
              );
            })}
            {anchorPreset === "custom" && wmRectPx && (
              <span className="inline-flex h-7.5 items-center rounded-md border border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] px-2.5 font-mono text-[12px] font-medium text-[var(--primary)] tabular-nums">
                自由坐标 ({wmRectPx.x}, {wmRectPx.y})
              </span>
            )}
          </div>
        </FieldRow>

        <FieldRow label="水印大小" hint="占视频画面宽度的百分比">
          <div className="flex flex-wrap items-center gap-3">
            <Slider
              value={wmScale}
              min={4}
              max={80}
              step={1}
              ariaLabel="水印大小百分比"
              onChange={setWmScale}
              className="max-w-[240px] min-w-[140px] flex-1"
            />
            <div className="inline-flex items-center gap-1.5">
              <NumberField
                value={wmScale}
                onValueChange={(val) => {
                  if (!isNull(val) && Number.isFinite(val)) {
                    setWmScale(clampNumber(Math.round(val), 2, 100));
                  }
                }}
                min={2}
                max={100}
                step={1}
                ariaLabel="水印大小数值"
                className="w-[108px]"
              />
              <span className="text-[12px] text-[var(--muted-foreground)]">%</span>
            </div>
          </div>
        </FieldRow>

        <FieldRow label="不透明度">
          <div className="flex flex-wrap items-center gap-3">
            <Slider
              value={wmOpacity}
              min={10}
              max={100}
              step={1}
              ariaLabel="水印不透明度"
              onChange={setWmOpacity}
              className="max-w-[240px] min-w-[140px] flex-1"
            />
            <div className="inline-flex items-center gap-1.5">
              <NumberField
                value={wmOpacity}
                onValueChange={(val) => {
                  if (!isNull(val) && Number.isFinite(val)) {
                    setWmOpacity(clampNumber(Math.round(val), 5, 100));
                  }
                }}
                min={5}
                max={100}
                step={1}
                ariaLabel="不透明度数值"
                className="w-[108px]"
              />
              <span className="text-[12px] text-[var(--muted-foreground)]">%</span>
            </div>
          </div>
        </FieldRow>

        <FieldRow label="生效时段" hint="可拖上方时间轴两端">
          <VideoTimeRangeInputs
            startSec={activeTimeSpan.startSec}
            endSec={activeTimeSpan.endSec}
            totalDuration={totalDuration}
            onChangeRange={handleRangeChange}
            onSeek={handleScrub}
            resetLabel="恢复全程"
          />
        </FieldRow>

        <FieldRow label="输出位置">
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
          disabled={submitting || !frameDims || !hasValidWatermark}
          onClick={() => void handleRunWatermark()}
        >
          <Stamp className="size-4" />
          {!hasValidWatermark
            ? wmSource === "image"
              ? "请先选择水印图片"
              : "请输入水印文字"
            : bakeMetadata && info && info.bakeable.length > 0
              ? "开始添加水印（含烘焙）"
              : "开始添加水印"}
        </Button>
      </div>
    </div>
  );
}
