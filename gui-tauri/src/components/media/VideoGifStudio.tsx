import { useAtomValue } from "jotai";
import {
  AlignCenter,
  AlignLeft,
  AlignRight,
  Bold,
  ChevronLeft,
  ChevronRight,
  Diamond,
  Download,
  Film,
  FolderOpen,
  Loader2,
  Minus,
  MoveHorizontal,
  MoveVertical,
  Pause,
  Play,
  Plus,
  Repeat,
  RotateCcw,
  RotateCw,
  SkipBack,
  SkipForward,
  Square,
  StepBack,
  StepForward,
  Trash2,
  Type,
  X,
} from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  CanvasSmartGuides,
  solveBoxSnap1D,
  solveScalarSnap,
  type BoxSnapTarget,
  type SmartGuideLine,
} from "@/components/media/CanvasSmartGuides";
import {
  VideoPlayhead,
  VideoTimeRangeInputs,
  isSpanTrimmed,
} from "@/components/media/VideoRangeTimeline";
import { Button } from "@/components/ui/Button";
import { ColorPicker } from "@/components/ui/ColorPicker";
import { NumberField } from "@/components/ui/NumberField";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { Select } from "@/components/ui/Select";
import { OutputDirField } from "@/components/ui/SettingRow";
import { Slider } from "@/components/ui/Slider";
import { useApp } from "@/context/AppContext";
import {
  abortGifEncodeSession,
  beginGifEncodeSession,
  closeMediaStream,
  computeSuffixedOutput,
  fetchSystemFonts,
  finishGifEncodeSession,
  grabVideoFrameDataUrl,
  openMediaStreamUrl,
  pushGifEncodeRgbaChunk,
  revealPathInExplorer,
  type MediaStreamSession,
  type SystemFontEntry,
} from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { displayLeafName, humanSize } from "@/lib/format";
import {
  DEFAULT_VIDEO_POSE,
  GIF_CANVAS_PRESETS,
  convertTextAlignPreservingBox,
  defaultGifLineSpacingPx,
  evaluateVideoPoseAt,
  findKeyframeNear,
  measureGifTextBounds,
  renderGifCompositeFrame,
  sortVideoKeyframes,
  type GifBackgroundMode,
  type GifKeyEasing,
  type GifTextAlign,
  type GifTextBounds,
  type GifTextTrack,
  type GifVideoKeyframe,
  type GifVideoPose,
} from "@/lib/gifComposer";
import type { MediaInfoReport } from "@/lib/mediaSpec";
import {
  buildViewportRulerScale,
  clampNumber,
  formatPreciseTimecode,
  splitPreciseTimecode,
} from "@/lib/timelineSpec";
import { donePolicyAtom } from "@/store/preferences";
import { isNull } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

export interface VideoGifStudioProps {
  sourcePath: string;
  info: MediaInfoReport | null;
  outDirOverride: string;
  defaultParentDir: string;
  onChangeOutDir: (dir: string) => void;
  onPickOutDir: () => void;
  onBrowseSource?: () => void;
  onClearSource?: () => void;
}

type InspectorTab = "video" | "text" | "canvas";
type SelectedLayerKind = "video" | "text";
type NleActiveDragKind =
  | "scrub"
  | "clip-start"
  | "clip-end"
  | "clip-range"
  | "kf-move"
  | "text";

/** 底部多轨时间轴默认高度（px） */
const DEFAULT_TIMELINE_PANE_HEIGHT = 240;

/** 底部多轨时间轴最小高度（px） */
const MIN_TIMELINE_PANE_HEIGHT = 184;

/** 底部多轨时间轴最大高度（px） */
const MAX_TIMELINE_PANE_HEIGHT = 360;

/** 播放器舞台四周留白（px） */
const STAGE_PADDING_PX = 24;

/** 片段胶片轨道采样缩略图格数 */
const CLIP_FILMSTRIP_SLOTS = 10;

/** 新载入长视频时默认截取前 8 秒作为初始创作片段 */
const DEFAULT_INITIAL_CLIP_SECONDS = 8;

/** 单批次二进制 IPC 推送帧数 */
const EXPORT_BATCH_FRAMES = 4;

/** 推荐流畅帧数预警阈值 */
const HIGH_FRAME_WARNING_THRESHOLD = 360;

/** 硬性最大导出帧数护栏 */
const MAX_ALLOWED_EXPORT_FRAMES = 900;

/** 单帧定位超时（毫秒） */
const VIDEO_SEEK_TIMEOUT_MS = 2500;

function seekVideoElement(videoEl: HTMLVideoElement, timeSec: number): Promise<void> {
  return new Promise((resolve, reject) => {
    const clamped = clampNumber(
      timeSec,
      0,
      Number.isFinite(videoEl.duration) && videoEl.duration > 0
        ? Math.max(0, videoEl.duration - 0.001)
        : Math.max(0, timeSec),
    );
    if (Math.abs(videoEl.currentTime - clamped) < 0.002 && videoEl.readyState >= 2) {
      resolve();
      return;
    }
    let settled = false;
    const timer = window.setTimeout(() => {
      if (!settled) {
        settled = true;
        cleanup();
        resolve();
      }
    }, VIDEO_SEEK_TIMEOUT_MS);

    const handleSeeked = () => {
      if (!settled) {
        settled = true;
        cleanup();
        resolve();
      }
    };
    const handleError = () => {
      if (!settled) {
        settled = true;
        cleanup();
        reject(new Error("视频解码定位失败"));
      }
    };
    const cleanup = () => {
      window.clearTimeout(timer);
      videoEl.removeEventListener("seeked", handleSeeked);
      videoEl.removeEventListener("error", handleError);
    };

    videoEl.addEventListener("seeked", handleSeeked, { once: true });
    videoEl.addEventListener("error", handleError, { once: true });
    try {
      videoEl.currentTime = clamped;
    } catch (err) {
      cleanup();
      reject(err instanceof Error ? err : new Error(String(err)));
    }
  });
}

function loadImageFromDataUrl(dataUrl: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const img = new Image();
    img.onload = () => resolve(img);
    img.onerror = () => reject(new Error("解码回退帧图像失败"));
    img.src = dataUrl;
  });
}

/** 将多条文字片段按区间不重叠原则自动排入最少子行（模仿剪映多轨字幕自动叠轨） */
function packTextTracksIntoLanes(tracks: GifTextTrack[]): GifTextTrack[][] {
  if (tracks.length === 0) {
    return [];
  }
  const lanes: { end: number; items: GifTextTrack[] }[] = [];
  for (const track of tracks) {
    let placed = false;
    for (const lane of lanes) {
      if (track.startOffsetSec >= lane.end - 0.02) {
        lane.items.push(track);
        lane.end = Math.max(lane.end, track.endOffsetSec);
        placed = true;
        break;
      }
    }
    if (!placed) {
      lanes.push({ end: track.endOffsetSec, items: [track] });
    }
  }
  return lanes.map((lane) => lane.items);
}

/**
 * 剪映桌面版（NLE）风格全视口视频转 GIF 独立工作台：
 * - 顶栏：当前媒体源切换、固定画布分辨率快捷弹窗、原片区间粗剪开关、成片规格统计与右上角「导出 GIF」浮层；
 * - 左中舞台：深色专业监看区 + 固定 `W × H` 所见即所得画布 + 画面四角缩放/顶部旋转棒棒糖控制框 + 中心磁吸辅助线 + 走带控制栏；
 * - 右侧属性栏：按选中对象自动联动「画面（带单属性 `◆` 关键帧开关） / 文字（系统字体+描边+对齐） / 画布与导出」；
 * - 底部贯穿式多轨时间轴：统一竖向播放指针贯穿「时间刻度尺 + 多层字幕文字轨 + 片段胶片视频主轨 + 关键帧菱形动画轨」，支持水平缩放。
 */
export function VideoGifStudio({
  sourcePath,
  info,
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
  onBrowseSource,
  onClearSource,
}: VideoGifStudioProps) {
  const { pushToast } = useApp();
  const donePolicy = useAtomValue(donePolicyAtom);

  const [timelineHeight, setTimelineHeight] = useState(DEFAULT_TIMELINE_PANE_HEIGHT);
  const [timelineZoomPct, setTimelineZoomPct] = useState(100);
  const [focusClipView, setFocusClipView] = useState(false);
  const [frozenViewport, setFrozenViewport] = useState<{ start: number; end: number } | null>(
    null,
  );
  const [activeNleDragKind, setActiveNleDragKind] = useState<NleActiveDragKind | null>(null);

  const [streamSession, setStreamSession] = useState<MediaStreamSession | null>(null);
  const [nativeDims, setNativeDims] = useState<{ width: number; height: number } | null>(null);
  const [nativeDuration, setNativeDuration] = useState(0);
  const [useFfmpegFallback, setUseFfmpegFallback] = useState(false);
  const [fallbackImg, setFallbackImg] = useState<HTMLImageElement | null>(null);
  const [fallbackLoading, setFallbackLoading] = useState(false);
  const [clipFilmstrip, setClipFilmstrip] = useState<(string | null)[]>(() =>
    Array.from({ length: CLIP_FILMSTRIP_SLOTS }, () => null),
  );

  const [playheadSec, setPlayheadSec] = useState(0);
  const [playing, setPlaying] = useState(false);
  const [loopSegment, setLoopSegment] = useState(true);
  const [clipStartSec, setClipStartSec] = useState(0);
  const [clipEndSec, setClipEndSec] = useState(0);

  // 1. 始终固定的 GIF 输出画布分辨率与背景
  const [widthInput, setWidthInput] = useState<number | null>(320);
  const [heightInput, setHeightInput] = useState<number | null>(320);
  const [bgMode, setBgMode] = useState<GifBackgroundMode>("black");
  const [bgColor, setBgColor] = useState("#1E293B");

  const canvasW = clampNumber(Math.round(defaultTo(widthInput, 320)), 48, 1280);
  const canvasH = clampNumber(Math.round(defaultTo(heightInput, 320)), 48, 1280);

  // 2. 视频层几何姿态与关键帧
  const [staticPose, setStaticPose] = useState<GifVideoPose>(DEFAULT_VIDEO_POSE);
  const [keyframes, setKeyframes] = useState<GifVideoKeyframe[]>([]);
  const [selectedKfId, setSelectedKfId] = useState<string | null>(null);
  const [defaultEasing, setDefaultEasing] = useState<GifKeyEasing>("smooth");

  // 3. 系统字体清单与多段文字轨道
  const [systemFonts, setSystemFonts] = useState<SystemFontEntry[]>([
    { family: "MiSans Z", displayName: "MiSans（内置）", isCjk: true },
  ]);
  const [textTracks, setTextTracks] = useState<GifTextTrack[]>([]);
  const [selectedTextId, setSelectedTextId] = useState<string | null>(null);

  // 4. 选中图层、磁吸线与右侧属性面板
  const [selectedLayer, setSelectedLayer] = useState<SelectedLayerKind>("video");
  const [inspectorTab, setInspectorTab] = useState<InspectorTab>("video");
  const [smartGuides, setSmartGuides] = useState<SmartGuideLine[]>([]);
  const [snapBadge, setSnapBadge] = useState<string | null>(null);

  // 5. 抽帧帧率（每秒截取画面数 1~30）、色板颜色上限（PS Web 色板 8~256 色）、倍速与实时编码进度
  const [fpsValue, setFpsValue] = useState<number>(12);
  const [paletteColors, setPaletteColors] = useState<string>("256");
  const [speedInput, setSpeedInput] = useState<number | null>(1);
  const [exportProgress, setExportProgress] = useState<{
    doneFrames: number;
    totalFrames: number;
    stage: "rendering" | "palette";
  } | null>(null);
  const [lastFinishedGif, setLastFinishedGif] = useState<{
    path: string;
    sizeBytes: number;
  } | null>(null);

  const [viewportBox, setViewportBox] = useState<{ width: number; height: number }>({
    width: 640,
    height: 360,
  });

  const videoRef = useRef<HTMLVideoElement | null>(null);
  const viewportRef = useRef<HTMLDivElement | null>(null);
  const stageWrapperRef = useRef<HTMLDivElement | null>(null);
  const previewCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const nleTrackInnerRef = useRef<HTMLDivElement | null>(null);
  const latestTextBoundsRef = useRef<GifTextBounds[]>([]);
  const kfSeqRef = useRef(0);
  const textSeqRef = useRef(0);
  const clipInitSourceRef = useRef("");
  const pendingSeekRef = useRef<number | null>(null);
  const fallbackSeqRef = useRef(0);
  const splitterOriginRef = useRef<{ startY: number; startH: number } | null>(null);
  const activeExportSessionRef = useRef<string | null>(null);
  const exportAbortFlagRef = useRef(false);

  const gizmoDragRef = useRef<
    | {
        kind: "video-pan";
        startClientX: number;
        startClientY: number;
        originX: number;
        originY: number;
      }
    | {
        kind: "video-scale";
        centerClientX: number;
        centerClientY: number;
        startDist: number;
        originScale: number;
      }
    | {
        kind: "video-rotate";
        centerClientX: number;
        centerClientY: number;
        startAngleRad: number;
        originDeg: number;
      }
    | {
        kind: "text-move";
        trackId: string;
        startClientX: number;
        startClientY: number;
        originXRatio: number;
        originYRatio: number;
        originBoxLeft: number;
        originBoxTop: number;
        boxW: number;
        boxH: number;
      }
    | null
  >(null);

  const timelineDragRef = useRef<
    | { kind: "scrub"; viewStart: number; viewEnd: number }
    | { kind: "clip-start" | "clip-end"; viewStart: number; viewEnd: number }
    | {
        kind: "clip-range";
        startClientX: number;
        originStart: number;
        originEnd: number;
        viewStart: number;
        viewEnd: number;
      }
    | { kind: "kf-move"; kfId: string; viewStart: number; viewEnd: number }
    | {
        kind: "text-start" | "text-end" | "text-slide";
        trackId: string;
        startClientX: number;
        originStart: number;
        originEnd: number;
        viewStart: number;
        viewEnd: number;
      }
    | null
  >(null);

  const sourceDims = useMemo(() => {
    if (nativeDims && nativeDims.width > 0 && nativeDims.height > 0) {
      return nativeDims;
    }
    const infoW = info?.displayWidth || info?.video?.width || 0;
    const infoH = info?.displayHeight || info?.video?.height || 0;
    if (infoW > 0 && infoH > 0) {
      return { width: Math.round(infoW), height: Math.round(infoH) };
    }
    if (fallbackImg && fallbackImg.naturalWidth > 0 && fallbackImg.naturalHeight > 0) {
      return { width: fallbackImg.naturalWidth, height: fallbackImg.naturalHeight };
    }
    return { width: 1280, height: 720 };
  }, [fallbackImg, info, nativeDims]);

  const totalDuration =
    nativeDuration > 0
      ? nativeDuration
      : info?.durationSeconds && info.durationSeconds > 0
        ? info.durationSeconds
        : 0;

  const effectiveFps =
    info?.video?.fps && info.video.fps > 1 && info.video.fps <= 240 ? info.video.fps : 30;
  const frameStepSec = 1 / effectiveFps;

  const clipSpanSec = Math.max(0.1, clipEndSec - clipStartSec);
  const clipOffsetSec = clampNumber(playheadSec - clipStartSec, 0, clipSpanSec);

  const currentPose = useMemo(
    () => evaluateVideoPoseAt(keyframes, staticPose, clipOffsetSec),
    [clipOffsetSec, keyframes, staticPose],
  );

  const activeKeyframeAtPlayhead = useMemo(
    () => findKeyframeNear(keyframes, clipOffsetSec),
    [clipOffsetSec, keyframes],
  );

  const selectedTextTrack = useMemo(
    () => defaultTo(defaultTo(textTracks.find((item) => item.id === selectedTextId), textTracks[0]), null),
    [selectedTextId, textTracks],
  );

  // 加载本机系统字体列表
  useEffect(() => {
    let cancelled = false;
    void fetchSystemFonts()
      .then((fonts) => {
        if (cancelled) return;
        const builtin: SystemFontEntry = {
          family: "MiSans Z",
          displayName: "MiSans（内置）",
          isCjk: true,
        };
        setSystemFonts([
          builtin,
          ...fonts.filter((item) => item.family.toLowerCase() !== "misans z"),
        ]);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, []);

  // 监听舞台容器宽高
  useEffect(() => {
    const el = viewportRef.current;
    if (!el) return;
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
  }, [timelineHeight]);

  // 切换视频源时重置会话与创作轨道
  useEffect(() => {
    clipInitSourceRef.current = "";
    pendingSeekRef.current = null;
    setPlaying(false);
    setPlayheadSec(0);
    setClipStartSec(0);
    setClipEndSec(0);
    setFocusClipView(false);
    setFrozenViewport(null);
    setActiveNleDragKind(null);
    setNativeDims(null);
    setNativeDuration(0);
    setUseFfmpegFallback(false);
    setFallbackImg(null);
    setStaticPose(DEFAULT_VIDEO_POSE);
    setKeyframes([]);
    setSelectedKfId(null);
    setTextTracks([]);
    setSelectedTextId(null);
    setSelectedLayer("video");
    setInspectorTab("video");
    setLastFinishedGif(null);
    setClipFilmstrip(Array.from({ length: CLIP_FILMSTRIP_SLOTS }, () => null));

    if (!sourcePath) {
      setStreamSession(null);
      return;
    }

    let cancelled = false;
    let openedHandle = "";
    void openMediaStreamUrl(sourcePath)
      .then((session) => {
        if (cancelled) {
          if (session) void closeMediaStream(session.handle);
          return;
        }
        openedHandle = defaultTo(session?.handle, "");
        setStreamSession(session);
        if (!session) setUseFfmpegFallback(true);
      })
      .catch(() => {
        if (!cancelled) {
          setStreamSession(null);
          setUseFfmpegFallback(true);
        }
      });

    return () => {
      cancelled = true;
      if (openedHandle) void closeMediaStream(openedHandle);
    };
  }, [sourcePath]);

  // 初始化默认片段范围与匹配画幅的固定画布预设
  useEffect(() => {
    if (totalDuration <= 0 || !sourcePath || clipInitSourceRef.current === sourcePath) {
      return;
    }
    clipInitSourceRef.current = sourcePath;
    const initEnd = Number(Math.min(totalDuration, DEFAULT_INITIAL_CLIP_SECONDS).toFixed(3));
    setClipStartSec(0);
    setClipEndSec(initEnd);
    setPlayheadSec(0);

    const w = info?.displayWidth || info?.video?.width || 0;
    const h = info?.displayHeight || info?.video?.height || 0;
    if (w > 0 && h > 0) {
      const ratio = w / h;
      if (ratio > 1.45) {
        setWidthInput(480);
        setHeightInput(270);
      } else if (ratio < 0.75) {
        setWidthInput(270);
        setHeightInput(480);
      } else {
        setWidthInput(320);
        setHeightInput(320);
      }
    }
  }, [info, sourcePath, totalDuration]);

  const safeTotalDuration =
    totalDuration > 0 ? totalDuration : Math.max(clipEndSec, 0.1);
  const minClipSpan =
    totalDuration > 0 ? Math.min(0.1, totalDuration * 0.5) : 0.1;
  const clipTrimmed = isSpanTrimmed(clipStartSec, clipEndSec, totalDuration);

  useEffect(() => {
    if (!clipTrimmed && focusClipView) {
      setFocusClipView(false);
    }
  }, [clipTrimmed, focusClipView]);

  // 时间轴可见视窗：「整段原片」展示 0..totalDuration（便于拖拽 `[` `]` 或平移截取框）；「只看截取段」100% 铺满已选 GIF 区间便于排字幕与打关键帧
  const baseViewport = useMemo(() => {
    if (!focusClipView || !clipTrimmed) {
      return { start: 0, end: safeTotalDuration };
    }
    return {
      start: clipStartSec,
      end: Math.max(clipStartSec + 0.05, clipEndSec),
    };
  }, [clipEndSec, clipStartSec, clipTrimmed, focusClipView, safeTotalDuration]);

  const activeViewStart = frozenViewport ? frozenViewport.start : baseViewport.start;
  const activeViewEnd = frozenViewport ? frozenViewport.end : baseViewport.end;
  const activeViewSpan = Math.max(0.05, activeViewEnd - activeViewStart);

  // 针对当前时间轴可见视窗 `[baseViewport.start, baseViewport.end]` 采样 10 格真实胶片缩略图（全片拖拽截取范围时零闪烁）
  useEffect(() => {
    if (!sourcePath || baseViewport.end <= baseViewport.start) {
      return;
    }
    let cancelled = false;
    const viewStart = baseViewport.start;
    const viewSpan = Math.max(0.1, baseViewport.end - baseViewport.start);
    const timer = window.setTimeout(() => {
      void (async () => {
        for (let idx = 0; idx < CLIP_FILMSTRIP_SLOTS; idx += 1) {
          if (cancelled) return;
          const sampleSec = viewStart + ((idx + 0.5) / CLIP_FILMSTRIP_SLOTS) * viewSpan;
          try {
            const url = await grabVideoFrameDataUrl(sourcePath, sampleSec, 160);
            if (cancelled) return;
            if (url) {
              setClipFilmstrip((prev) => {
                const next = [...prev];
                next[idx] = url;
                return next;
              });
            }
          } catch {
            // ignore
          }
        }
      })();
    }, 180);

    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [baseViewport.end, baseViewport.start, sourcePath]);

  // 冷门编码 FFmpeg 静帧兜底
  const quantizedFallbackTick = Math.round(playheadSec * 12);
  useEffect(() => {
    if (!useFfmpegFallback || !sourcePath) return;
    const seq = fallbackSeqRef.current + 1;
    fallbackSeqRef.current = seq;
    const targetSec = quantizedFallbackTick / 12;
    const timer = window.setTimeout(() => {
      setFallbackLoading(true);
      void grabVideoFrameDataUrl(
        sourcePath,
        targetSec,
        Math.max(640, Math.max(canvasW, canvasH) * 2),
      )
        .then(async (url) => {
          if (fallbackSeqRef.current === seq && url) {
            const decoded = await loadImageFromDataUrl(url);
            if (fallbackSeqRef.current === seq) setFallbackImg(decoded);
          }
        })
        .catch(() => {})
        .finally(() => {
          if (fallbackSeqRef.current === seq) setFallbackLoading(false);
        });
    }, 85);
    return () => window.clearTimeout(timer);
  }, [canvasH, canvasW, quantizedFallbackTick, sourcePath, useFfmpegFallback]);

  // 计算固定画布在深色舞台中的等比显示尺寸
  const stageDisplaySize = useMemo(() => {
    const availW = Math.max(120, viewportBox.width - STAGE_PADDING_PX * 2);
    const availH = Math.max(120, viewportBox.height - STAGE_PADDING_PX * 2);
    const scale = Math.min(availW / canvasW, availH / canvasH);
    return {
      width: Math.max(64, Math.round(canvasW * scale)),
      height: Math.max(64, Math.round(canvasH * scale)),
      scale,
    };
  }, [canvasH, canvasW, viewportBox.height, viewportBox.width]);

  // 实时绘制固定画布
  const paintStageCanvas = useCallback(() => {
    const canvas = previewCanvasRef.current;
    if (!canvas) return;
    if (canvas.width !== canvasW || canvas.height !== canvasH) {
      canvas.width = canvasW;
      canvas.height = canvasH;
    }
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const mediaEl = !useFfmpegFallback ? videoRef.current : fallbackImg;
    const readyMedia =
      mediaEl instanceof HTMLVideoElement
        ? mediaEl.readyState >= 2
          ? mediaEl
          : null
        : mediaEl;

    const activeSec =
      playing && !useFfmpegFallback && videoRef.current
        ? clampNumber(videoRef.current.currentTime - clipStartSec, 0, clipSpanSec)
        : clipOffsetSec;
    const pose = evaluateVideoPoseAt(keyframes, staticPose, activeSec);

    latestTextBoundsRef.current = renderGifCompositeFrame({
      ctx,
      canvasWidth: canvasW,
      canvasHeight: canvasH,
      sourceMedia: readyMedia,
      sourceWidth: sourceDims.width,
      sourceHeight: sourceDims.height,
      pose,
      textTracks,
      offsetSec: activeSec,
      bgMode,
      bgColor,
      forPreview: true,
    });
  }, [
    bgColor,
    bgMode,
    canvasH,
    canvasW,
    clipOffsetSec,
    clipSpanSec,
    clipStartSec,
    fallbackImg,
    keyframes,
    playing,
    sourceDims.height,
    sourceDims.width,
    staticPose,
    textTracks,
    useFfmpegFallback,
  ]);

  useEffect(() => {
    if (!playing) {
      paintStageCanvas();
    }
  }, [paintStageCanvas, playing]);

  const seekMonitorTo = useCallback(
    (targetSec: number) => {
      const clamped =
        totalDuration > 0 ? clampNumber(targetSec, 0, totalDuration) : Math.max(0, targetSec);
      setPlayheadSec(Number(clamped.toFixed(3)));
      const videoEl = videoRef.current;
      if (!videoEl || useFfmpegFallback) return;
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

  const effectiveSpeed = clampNumber(defaultTo(speedInput, 1), 0.25, 4);
  const numericFps = clampNumber(Math.round(fpsValue || 12), 1, 30);
  const numericColors = clampNumber(Number.parseInt(paletteColors, 10) || 256, 4, 256);

  const boundsRef = useRef({
    clipStartSec,
    clipEndSec,
    loopSegment,
    effectiveSpeed,
    numericFps,
  });
  boundsRef.current = { clipStartSec, clipEndSec, loopSegment, effectiveSpeed, numericFps };

  useEffect(() => {
    if (videoRef.current && !useFfmpegFallback) {
      videoRef.current.playbackRate = effectiveSpeed;
    }
  }, [effectiveSpeed, useFfmpegFallback]);

  useEffect(() => {
    if (!playing) return;
    if (useFfmpegFallback) {
      const intervalMs = Math.max(33, Math.round(1000 / Math.max(1, numericFps)));
      let lastStamp = performance.now();
      const timer = window.setInterval(() => {
        const now = performance.now();
        const {
          clipStartSec: inSec,
          clipEndSec: outSec,
          loopSegment: shouldLoop,
          effectiveSpeed: spd,
        } = boundsRef.current;
        const delta = ((now - lastStamp) / 1000) * spd;
        lastStamp = now;
        setPlayheadSec((prev) => {
          const next = prev + delta;
          if (outSec > inSec && next >= outSec) {
            if (shouldLoop) return inSec;
            setPlaying(false);
            return outSec;
          }
          return next;
        });
      }, intervalMs);
      return () => window.clearInterval(timer);
    }

    let rafId = 0;
    let lastSampleBucket = -1;
    const loop = () => {
      const el = videoRef.current;
      if (el) {
        const cur = el.currentTime;
        const {
          clipStartSec: inSec,
          clipEndSec: outSec,
          loopSegment: shouldLoop,
          effectiveSpeed: spd,
          numericFps: fpsCap,
        } = boundsRef.current;
        if (outSec > inSec && cur >= outSec - 0.015) {
          if (shouldLoop) {
            el.currentTime = inSec;
            setPlayheadSec(inSec);
            lastSampleBucket = -1;
            paintStageCanvas();
          } else {
            el.pause();
            el.currentTime = outSec;
            setPlayheadSec(outSec);
            setPlaying(false);
            paintStageCanvas();
            return;
          }
        } else {
          setPlayheadSec(cur);
          // 播放头以 60fps 顺滑走带，画布按「每秒截取 fpsCap 个画面」的真实 GIF 抽帧节拍刷新
          const relOutSec = Math.max(0, cur - inSec) / Math.max(0.25, spd);
          const bucket = Math.floor(relOutSec * fpsCap);
          if (bucket !== lastSampleBucket) {
            lastSampleBucket = bucket;
            paintStageCanvas();
          }
        }
      }
      rafId = window.requestAnimationFrame(loop);
    };
    rafId = window.requestAnimationFrame(loop);
    return () => window.cancelAnimationFrame(rafId);
  }, [numericFps, paintStageCanvas, playing, useFfmpegFallback]);

  const pausePlayback = useCallback(() => {
    const el = videoRef.current;
    if (el && !el.paused) el.pause();
    setPlaying(false);
  }, []);

  const togglePlay = useCallback(() => {
    if (totalDuration <= 0 || !isNull(exportProgress)) return;
    if (playing) {
      pausePlayback();
      return;
    }
    let resumeAt = playheadSec;
    if (resumeAt < clipStartSec || resumeAt >= clipEndSec - 0.04) {
      resumeAt = clipStartSec;
      seekMonitorTo(clipStartSec);
    }
    if (useFfmpegFallback) {
      setPlaying(true);
      return;
    }
    const el = videoRef.current;
    if (!el) return;
    el.playbackRate = effectiveSpeed;
    if (Math.abs(el.currentTime - resumeAt) > 0.03) {
      el.currentTime = resumeAt;
    }
    void el
      .play()
      .then(() => setPlaying(true))
      .catch(() => {
        setUseFfmpegFallback(true);
        setPlaying(true);
      });
  }, [
    clipEndSec,
    clipStartSec,
    effectiveSpeed,
    exportProgress,
    pausePlayback,
    playheadSec,
    playing,
    seekMonitorTo,
    totalDuration,
    useFfmpegFallback,
  ]);

  // 修改视频层姿态（若已进入关键帧模式，则在当前时刻自动插入/更新关键帧）
  const applyPosePatch = useCallback(
    (patch: Partial<GifVideoPose>) => {
      if (keyframes.length === 0) {
        setStaticPose((prev) => ({ ...prev, ...patch }));
        return;
      }
      const base = evaluateVideoPoseAt(keyframes, staticPose, clipOffsetSec);
      const merged: GifVideoPose = {
        x: Math.round((defaultTo(patch.x, base.x)) * 10) / 10,
        y: Math.round((defaultTo(patch.y, base.y)) * 10) / 10,
        scale: clampNumber(Number((defaultTo(patch.scale, base.scale)).toFixed(4)), 0.1, 8),
        rotationDeg: clampNumber(
          Number((defaultTo(patch.rotationDeg, base.rotationDeg)).toFixed(1)),
          -360,
          360,
        ),
      };
      const near = findKeyframeNear(keyframes, clipOffsetSec);
      if (near) {
        setKeyframes((prev) =>
          sortVideoKeyframes(
            prev.map((item) => (item.id === near.id ? { ...item, ...merged } : item)),
          ),
        );
        setSelectedKfId(near.id);
      } else {
        kfSeqRef.current += 1;
        const newId = `kf-${kfSeqRef.current}`;
        const created: GifVideoKeyframe = {
          id: newId,
          offsetSec: Number(clipOffsetSec.toFixed(3)),
          easing: defaultEasing,
          ...merged,
        };
        setKeyframes((prev) => sortVideoKeyframes([...prev, created]));
        setSelectedKfId(newId);
      }
    },
    [clipOffsetSec, defaultEasing, keyframes, staticPose],
  );

  // 剪映风格：在当前时刻切换关键帧（已有则移除，未有则打帧）
  const handleToggleKeyframeAtPlayhead = () => {
    pausePlayback();
    setSelectedLayer("video");
    setInspectorTab("video");
    if (activeKeyframeAtPlayhead) {
      setKeyframes((prev) => prev.filter((item) => item.id !== activeKeyframeAtPlayhead.id));
      setSelectedKfId(null);
      return;
    }
    kfSeqRef.current += 1;
    const newId = `kf-${kfSeqRef.current}`;
    const created: GifVideoKeyframe = {
      id: newId,
      offsetSec: Number(clipOffsetSec.toFixed(3)),
      easing: defaultEasing,
      ...currentPose,
    };
    setKeyframes((prev) => sortVideoKeyframes([...prev, created]));
    setSelectedKfId(newId);
  };

  const handleAddKeyframeIfMissing = () => {
    pausePlayback();
    setSelectedLayer("video");
    setInspectorTab("video");
    if (activeKeyframeAtPlayhead) {
      setSelectedKfId(activeKeyframeAtPlayhead.id);
      return;
    }
    kfSeqRef.current += 1;
    const newId = `kf-${kfSeqRef.current}`;
    const created: GifVideoKeyframe = {
      id: newId,
      offsetSec: Number(clipOffsetSec.toFixed(3)),
      easing: defaultEasing,
      ...currentPose,
    };
    setKeyframes((prev) => sortVideoKeyframes([...prev, created]));
    setSelectedKfId(newId);
  };

  const handleRemoveKeyframe = useCallback((targetId: string) => {
    setKeyframes((prev) => prev.filter((item) => item.id !== targetId));
    setSelectedKfId((cur) => (cur === targetId ? null : cur));
  }, []);

  const jumpToAdjacentKeyframe = (direction: -1 | 1) => {
    if (keyframes.length === 0) return;
    const sorted = sortVideoKeyframes(keyframes);
    const target =
      direction < 0
        ? (defaultTo([...sorted].reverse().find((kf) => kf.offsetSec < clipOffsetSec - 0.04), sorted[0]))
        : (defaultTo(sorted.find((kf) => kf.offsetSec > clipOffsetSec + 0.04), sorted[sorted.length - 1]));
    setSelectedKfId(target.id);
    setSelectedLayer("video");
    setInspectorTab("video");
    pausePlayback();
    seekMonitorTo(clipStartSec + target.offsetSec);
  };

  // 新增一条文字轨道片段
  const handleAddTextTrack = () => {
    textSeqRef.current += 1;
    const newId = `txt-${textSeqRef.current}`;
    const startOff = Number(
      clampNumber(clipOffsetSec, 0, Math.max(0, clipSpanSec - 0.2)).toFixed(2),
    );
    const endOff = Number(
      clampNumber(
        textTracks.length === 0 && startOff < 0.15 ? clipSpanSec : startOff + 2.5,
        startOff + 0.2,
        clipSpanSec,
      ).toFixed(2),
    );
    const defaultFont = defaultTo(systemFonts[0], {
      family: "MiSans Z",
      displayName: "MiSans（内置）",
      isCjk: true,
    });
    const defaultSize = clampNumber(Math.round(Math.min(canvasW, canvasH) * 0.1), 16, 64);

    const created: GifTextTrack = {
      id: newId,
      text: textTracks.length === 0 ? "输入台词文字" : `文字 #${textSeqRef.current}`,
      startOffsetSec: startOff,
      endOffsetSec: endOff,
      xRatio: 0.5,
      yRatio: clampNumber(0.84 - (textTracks.length % 3) * 0.15, 0.18, 0.88),
      fontFamily: defaultFont.family,
      fontDisplayName: defaultFont.displayName,
      fontSizePx: defaultSize,
      lineSpacingPx: defaultGifLineSpacingPx(defaultSize),
      bold: true,
      fillColor: "#FFFFFF",
      strokeColor: "#000000",
      strokeWidthPx: Math.max(2, Math.round(defaultSize * 0.1)),
      align: "center",
    };

    setTextTracks((prev) => [...prev, created]);
    setSelectedTextId(newId);
    setSelectedLayer("text");
    setInspectorTab("text");
  };

  const updateTextTrack = useCallback((targetId: string, patch: Partial<GifTextTrack>) => {
    setTextTracks((prev) =>
      prev.map((item) => (item.id === targetId ? { ...item, ...patch } : item)),
    );
  }, []);

  const handleRemoveTextTrack = useCallback((targetId: string) => {
    setTextTracks((prev) => {
      const next = prev.filter((item) => item.id !== targetId);
      setSelectedTextId((cur) => {
        if (cur !== targetId) return cur;
        const fallback = defaultTo(next[0]?.id, null);
        if (!fallback) {
          setSelectedLayer("video");
          setInspectorTab("video");
        }
        return fallback;
      });
      return next;
    });
  }, []);

  const handleDeleteSelected = useCallback(() => {
    if (selectedLayer === "text" && selectedTextTrack) {
      handleRemoveTextTrack(selectedTextTrack.id);
    } else if (selectedLayer === "video" && (selectedKfId || activeKeyframeAtPlayhead)) {
      handleRemoveKeyframe(defaultTo(selectedKfId, activeKeyframeAtPlayhead!.id));
    }
  }, [
    activeKeyframeAtPlayhead,
    handleRemoveKeyframe,
    handleRemoveTextTrack,
    selectedKfId,
    selectedLayer,
    selectedTextTrack,
  ]);

  // 原片截取区间变更（区分单边修剪与整段跨段平移）
  const handleClipRangeChange = useCallback(
    (nextStart: number, nextEnd: number, mode: "trim" | "slide" = "trim") => {
      const maxDur = totalDuration > 0 ? totalDuration : Math.max(nextEnd, 0.1);
      const safeStart = Number(
        clampNumber(nextStart, 0, Math.max(0, maxDur - minClipSpan)).toFixed(3),
      );
      const safeEnd = Number(
        clampNumber(nextEnd, safeStart + minClipSpan, maxDur).toFixed(3),
      );
      const nextSpan = Math.max(minClipSpan, safeEnd - safeStart);

      const prevStart = boundsRef.current.clipStartSec;
      const prevEnd = boundsRef.current.clipEndSec;
      const onlyStartTrimmed =
        mode === "trim" &&
        Math.abs(safeEnd - prevEnd) < 1e-3 &&
        Math.abs(safeStart - prevStart) > 1e-3;
      const deltaStart = onlyStartTrimmed ? safeStart - prevStart : 0;

      setClipStartSec(safeStart);
      setClipEndSec(safeEnd);

      if (mode !== "slide") {
        setKeyframes((prev) =>
          sortVideoKeyframes(
            prev.map((kf) => ({
              ...kf,
              offsetSec: Number(clampNumber(kf.offsetSec - deltaStart, 0, nextSpan).toFixed(3)),
            })),
          ),
        );
        setTextTracks((prev) =>
          prev.map((track) => {
            const s = clampNumber(
              track.startOffsetSec - deltaStart,
              0,
              Math.max(0, nextSpan - 0.1),
            );
            const e = clampNumber(track.endOffsetSec - deltaStart, s + 0.1, nextSpan);
            return {
              ...track,
              startOffsetSec: Number(s.toFixed(2)),
              endOffsetSec: Number(e.toFixed(2)),
            };
          }),
        );
      }
    },
    [minClipSpan, totalDuration],
  );

  const markInAtPlayhead = useCallback(() => {
    if (totalDuration <= 0) return;
    pausePlayback();
    const prevSpan = Math.max(minClipSpan, clipEndSec - clipStartSec);
    if (playheadSec >= clipEndSec - minClipSpan) {
      const shiftedEnd = Math.min(totalDuration, playheadSec + Math.max(1, prevSpan));
      const clampedIn = Math.max(0, Math.min(playheadSec, shiftedEnd - minClipSpan));
      handleClipRangeChange(clampedIn, shiftedEnd, "slide");
    } else {
      handleClipRangeChange(playheadSec, clipEndSec, "trim");
    }
  }, [clipEndSec, clipStartSec, handleClipRangeChange, minClipSpan, pausePlayback, playheadSec, totalDuration]);

  const markOutAtPlayhead = useCallback(() => {
    if (totalDuration <= 0) return;
    pausePlayback();
    const prevSpan = Math.max(minClipSpan, clipEndSec - clipStartSec);
    if (playheadSec <= clipStartSec + minClipSpan) {
      const shiftedStart = Math.max(0, playheadSec - Math.max(1, prevSpan));
      const clampedOut = Math.min(totalDuration, Math.max(playheadSec, shiftedStart + minClipSpan));
      handleClipRangeChange(shiftedStart, clampedOut, "slide");
    } else {
      handleClipRangeChange(clipStartSec, playheadSec, "trim");
    }
  }, [clipEndSec, clipStartSec, handleClipRangeChange, minClipSpan, pausePlayback, playheadSec, totalDuration]);

  // 全局键盘快捷键：Space 播放/暂停、←/→ 全片单帧步进、[/I 设起点、]/O 设终点、Del/Backspace 删除选中文字或关键帧
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing) return;
      const activeEl = document.activeElement;
      if (
        activeEl instanceof HTMLElement &&
        (activeEl.closest('input, textarea, select, [contenteditable="true"]') ||
          activeEl.getAttribute("role") === "slider")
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
      } else if (event.key === "Backspace" || event.key === "Delete") {
        event.preventDefault();
        handleDeleteSelected();
      } else if (event.key === "ArrowLeft") {
        event.preventDefault();
        pausePlayback();
        seekMonitorTo(Math.max(0, playheadSec - (event.shiftKey ? 1 : frameStepSec)));
      } else if (event.key === "ArrowRight") {
        event.preventDefault();
        pausePlayback();
        seekMonitorTo(
          Math.min(
            totalDuration > 0 ? totalDuration : clipEndSec,
            playheadSec + (event.shiftKey ? 1 : frameStepSec),
          ),
        );
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    clipEndSec,
    frameStepSec,
    handleDeleteSelected,
    markInAtPlayhead,
    markOutAtPlayhead,
    pausePlayback,
    playheadSec,
    seekMonitorTo,
    togglePlay,
    totalDuration,
  ]);

  // 计算视频图层在预览舞台 CSS 像素坐标系中的变换几何框（用于渲染剪映四角缩放与顶部旋转手柄）
  const videoGizmoLayout = useMemo(() => {
    const fitScale = Math.min(canvasW / sourceDims.width, canvasH / sourceDims.height);
    const dispScale = stageDisplaySize.scale;
    const widthCss = sourceDims.width * fitScale * currentPose.scale * dispScale;
    const heightCss = sourceDims.height * fitScale * currentPose.scale * dispScale;
    const centerXCss = (canvasW / 2 + currentPose.x) * dispScale;
    const centerYCss = (canvasH / 2 + currentPose.y) * dispScale;
    return {
      centerXCss,
      centerYCss,
      widthCss: Math.max(24, widthCss),
      heightCss: Math.max(24, heightCss),
      rotationDeg: currentPose.rotationDeg,
    };
  }, [
    canvasH,
    canvasW,
    currentPose.rotationDeg,
    currentPose.scale,
    currentPose.x,
    currentPose.y,
    sourceDims.height,
    sourceDims.width,
    stageDisplaySize.scale,
  ]);

  // 画布鼠标按下：优先命中可见文字图层，否则选中并平移视频画面
  const handleStagePointerDown = (event: React.PointerEvent<HTMLCanvasElement>) => {
    if (event.button !== 0 || !isNull(exportProgress)) return;
    const canvas = previewCanvasRef.current;
    if (!canvas) return;
    const rect = canvas.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return;

    const canvasX = ((event.clientX - rect.left) / rect.width) * canvasW;
    const canvasY = ((event.clientY - rect.top) / rect.height) * canvasH;

    const boxes = latestTextBoundsRef.current;
    for (let idx = boxes.length - 1; idx >= 0; idx -= 1) {
      const box = boxes[idx];
      if (
        canvasX >= box.left &&
        canvasX <= box.left + box.width &&
        canvasY >= box.top &&
        canvasY <= box.top + box.height
      ) {
        const matched = textTracks.find((item) => item.id === box.id);
        if (matched) {
          event.preventDefault();
          event.currentTarget.setPointerCapture(event.pointerId);
          pausePlayback();
          setSelectedTextId(matched.id);
          setSelectedLayer("text");
          setInspectorTab("text");
          gizmoDragRef.current = {
            kind: "text-move",
            trackId: matched.id,
            startClientX: event.clientX,
            startClientY: event.clientY,
            originXRatio: matched.xRatio,
            originYRatio: matched.yRatio,
            originBoxLeft: box.left,
            originBoxTop: box.top,
            boxW: box.width,
            boxH: box.height,
          };
          return;
        }
      }
    }

    event.preventDefault();
    event.currentTarget.setPointerCapture(event.pointerId);
    pausePlayback();
    setSelectedLayer("video");
    if (inspectorTab === "text") {
      setInspectorTab("video");
    }
    gizmoDragRef.current = {
      kind: "video-pan",
      startClientX: event.clientX,
      startClientY: event.clientY,
      originX: currentPose.x,
      originY: currentPose.y,
    };
  };

  // 四角缩放手柄与顶部旋转手柄按下
  const beginVideoCornerScale = (event: React.PointerEvent<HTMLDivElement>) => {
    if (event.button !== 0 || !stageWrapperRef.current) return;
    event.preventDefault();
    event.stopPropagation();
    event.currentTarget.setPointerCapture(event.pointerId);
    pausePlayback();
    setSelectedLayer("video");
    const rect = stageWrapperRef.current.getBoundingClientRect();
    const centerClientX = rect.left + videoGizmoLayout.centerXCss;
    const centerClientY = rect.top + videoGizmoLayout.centerYCss;
    const startDist = Math.max(
      12,
      Math.hypot(event.clientX - centerClientX, event.clientY - centerClientY),
    );
    gizmoDragRef.current = {
      kind: "video-scale",
      centerClientX,
      centerClientY,
      startDist,
      originScale: currentPose.scale,
    };
  };

  const beginVideoRotationDrag = (event: React.PointerEvent<HTMLDivElement>) => {
    if (event.button !== 0 || !stageWrapperRef.current) return;
    event.preventDefault();
    event.stopPropagation();
    event.currentTarget.setPointerCapture(event.pointerId);
    pausePlayback();
    setSelectedLayer("video");
    const rect = stageWrapperRef.current.getBoundingClientRect();
    const centerClientX = rect.left + videoGizmoLayout.centerXCss;
    const centerClientY = rect.top + videoGizmoLayout.centerYCss;
    const startAngleRad = Math.atan2(
      event.clientY - centerClientY,
      event.clientX - centerClientX,
    );
    gizmoDragRef.current = {
      kind: "video-rotate",
      centerClientX,
      centerClientY,
      startAngleRad,
      originDeg: currentPose.rotationDeg,
    };
  };

  const moveGizmoPointer = (event: React.PointerEvent<HTMLElement>) => {
    const drag = gizmoDragRef.current;
    if (!drag || stageDisplaySize.width <= 0 || stageDisplaySize.height <= 0) return;

    // 按住 Alt 键时与 Photoshop 一致临时跳过磁吸，便于 1px 自由微调
    const snapEnabled = !event.altKey;
    const threshX = (6.5 / stageDisplaySize.width) * canvasW;
    const threshY = (6.5 / stageDisplaySize.height) * canvasH;

    const fitScale = Math.min(
      canvasW / Math.max(1, sourceDims.width),
      canvasH / Math.max(1, sourceDims.height),
    );
    const baseVideoW = sourceDims.width * fitScale;
    const baseVideoH = sourceDims.height * fitScale;
    const rotRad = (currentPose.rotationDeg * Math.PI) / 180;
    const curVideoW = baseVideoW * currentPose.scale;
    const curVideoH = baseVideoH * currentPose.scale;
    const videoHalfW =
      (Math.abs(curVideoW * Math.cos(rotRad)) + Math.abs(curVideoH * Math.sin(rotRad))) / 2;
    const videoHalfH =
      (Math.abs(curVideoW * Math.sin(rotRad)) + Math.abs(curVideoH * Math.cos(rotRad))) / 2;

    if (drag.kind === "text-move") {
      const dxRatio = (event.clientX - drag.startClientX) / stageDisplaySize.width;
      const dyRatio = (event.clientY - drag.startClientY) / stageDisplaySize.height;
      const dxCanvas = dxRatio * canvasW;
      const dyCanvas = dyRatio * canvasH;
      const candLeft = drag.originBoxLeft + dxCanvas;
      const candTop = drag.originBoxTop + dyCanvas;

      let corrX = 0;
      let corrY = 0;
      const guides: SmartGuideLine[] = [];

      if (snapEnabled) {
        const xTargets: BoxSnapTarget[] = [
          { coord: canvasW / 2, match: "center", tone: "primary" },
          { coord: 0, match: "edge", tone: "primary" },
          { coord: canvasW, match: "edge", tone: "primary" },
          { coord: canvasW * 0.06, match: "edge", tone: "secondary" },
          { coord: canvasW * 0.94, match: "edge", tone: "secondary" },
        ];
        const yTargets: BoxSnapTarget[] = [
          { coord: canvasH / 2, match: "center", tone: "primary" },
          { coord: 0, match: "edge", tone: "primary" },
          { coord: canvasH, match: "edge", tone: "primary" },
          { coord: canvasH * 0.08, match: "edge", tone: "secondary" },
          { coord: canvasH * 0.92, match: "edge", tone: "secondary" },
        ];

        // 内嵌视频画面四边对齐（如 16:9 视频在方形画布内上下留黑边时，字幕可精准贴边对齐）
        const vLeft = canvasW / 2 + currentPose.x - videoHalfW;
        const vRight = canvasW / 2 + currentPose.x + videoHalfW;
        const vTop = canvasH / 2 + currentPose.y - videoHalfH;
        const vBottom = canvasH / 2 + currentPose.y + videoHalfH;
        if (vLeft > 4 && vLeft < canvasW - 4) {
          xTargets.push({ coord: vLeft, match: "edge", tone: "secondary" });
        }
        if (vRight > 4 && vRight < canvasW - 4) {
          xTargets.push({ coord: vRight, match: "edge", tone: "secondary" });
        }
        if (vTop > 4 && vTop < canvasH - 4) {
          yTargets.push({ coord: vTop, match: "edge", tone: "secondary" });
        }
        if (vBottom > 4 && vBottom < canvasH - 4) {
          yTargets.push({ coord: vBottom, match: "edge", tone: "secondary" });
        }

        // 其他同屏可见文字图层的中心与四边互相对齐（PS 图层智能参考线）
        for (const other of latestTextBoundsRef.current) {
          if (other.id === drag.trackId) continue;
          xTargets.push(
            { coord: other.left + other.width / 2, match: "center", tone: "secondary" },
            { coord: other.left, match: "edge", tone: "secondary" },
            { coord: other.left + other.width, match: "edge", tone: "secondary" },
          );
          yTargets.push(
            { coord: other.top + other.height / 2, match: "center", tone: "secondary" },
            { coord: other.top, match: "edge", tone: "secondary" },
            { coord: other.top + other.height, match: "edge", tone: "secondary" },
          );
        }

        const snapX = solveBoxSnap1D(candLeft, drag.boxW, canvasW, threshX, xTargets);
        const snapY = solveBoxSnap1D(candTop, drag.boxH, canvasH, threshY, yTargets);
        corrX = snapX.delta;
        corrY = snapY.delta;
        if (!isNull(snapX.guidePercent)) {
          guides.push({ axis: "x", percent: snapX.guidePercent, tone: snapX.guideTone });
        }
        if (!isNull(snapY.guidePercent)) {
          guides.push({ axis: "y", percent: snapY.guidePercent, tone: snapY.guideTone });
        }
      }

      const rawDeltaX = dxCanvas + corrX;
      const rawDeltaY = dyCanvas + corrY;
      const origCenterX = drag.originBoxLeft + drag.boxW / 2;
      const origCenterY = drag.originBoxTop + drag.boxH / 2;
      const clampedDeltaX = clampNumber(origCenterX + rawDeltaX, 4, canvasW - 4) - origCenterX;
      const clampedDeltaY = clampNumber(origCenterY + rawDeltaY, 4, canvasH - 4) - origCenterY;
      const nextX = clampNumber(drag.originXRatio + clampedDeltaX / canvasW, -0.5, 1.5);
      const nextY = clampNumber(drag.originYRatio + clampedDeltaY / canvasH, -0.5, 1.5);
      setSmartGuides(guides);
      setSnapBadge(null);
      updateTextTrack(drag.trackId, {
        xRatio: Number(nextX.toFixed(5)),
        yRatio: Number(nextY.toFixed(5)),
      });
      return;
    }

    if (drag.kind === "video-pan") {
      const dxCanvas = ((event.clientX - drag.startClientX) / stageDisplaySize.width) * canvasW;
      const dyCanvas = ((event.clientY - drag.startClientY) / stageDisplaySize.height) * canvasH;
      const rawX = drag.originX + dxCanvas;
      const rawY = drag.originY + dyCanvas;

      let nextX = rawX;
      let nextY = rawY;
      const guides: SmartGuideLine[] = [];

      if (snapEnabled) {
        const candLeft = canvasW / 2 + rawX - videoHalfW;
        const candTop = canvasH / 2 + rawY - videoHalfH;
        const snapX = solveBoxSnap1D(candLeft, videoHalfW * 2, canvasW, threshX, [
          { coord: canvasW / 2, match: "center", tone: "primary" },
          { coord: 0, match: "edge", tone: "primary" },
          { coord: canvasW, match: "edge", tone: "primary" },
        ]);
        const snapY = solveBoxSnap1D(candTop, videoHalfH * 2, canvasH, threshY, [
          { coord: canvasH / 2, match: "center", tone: "primary" },
          { coord: 0, match: "edge", tone: "primary" },
          { coord: canvasH, match: "edge", tone: "primary" },
        ]);
        nextX = rawX + snapX.delta;
        nextY = rawY + snapY.delta;
        if (!isNull(snapX.guidePercent)) {
          guides.push({ axis: "x", percent: snapX.guidePercent, tone: "primary" });
        }
        if (!isNull(snapY.guidePercent)) {
          guides.push({ axis: "y", percent: snapY.guidePercent, tone: "primary" });
        }
      }

      setSmartGuides(guides);
      setSnapBadge(
        guides.length >= 2 && Math.abs(nextX) < 0.2 && Math.abs(nextY) < 0.2
          ? "画布正中"
          : null,
      );
      applyPosePatch({
        x: Math.round(nextX * 10) / 10,
        y: Math.round(nextY * 10) / 10,
      });
      return;
    }

    if (drag.kind === "video-scale") {
      const curDist = Math.max(
        6,
        Math.hypot(event.clientX - drag.centerClientX, event.clientY - drag.centerClientY),
      );
      let nextScale = clampNumber(
        Number((drag.originScale * (curDist / drag.startDist)).toFixed(4)),
        0.15,
        6,
      );
      const guides: SmartGuideLine[] = [];
      let badge: string | null = null;

      if (snapEnabled) {
        const scaleSnapThresh = Math.max(
          0.022,
          (6.5 / Math.max(28, drag.startDist)) * drag.originScale,
        );
        const candidates: {
          scale: number;
          badge: string;
          guides: SmartGuideLine[];
        }[] = [{ scale: 1, badge: "100%", guides: [] }];

        const quarter = Math.round(currentPose.rotationDeg / 90);
        if (Math.abs(currentPose.rotationDeg - quarter * 90) < 0.05) {
          const swapped = Math.abs(quarter) % 2 === 1;
          const rotBaseW = Math.max(1, swapped ? baseVideoH : baseVideoW);
          const rotBaseH = Math.max(1, swapped ? baseVideoW : baseVideoH);
          const fillWScale = Number((canvasW / rotBaseW).toFixed(4));
          const fillHScale = Number((canvasH / rotBaseH).toFixed(4));
          candidates.push({
            scale: fillWScale,
            badge: "横向撑满",
            guides:
              Math.abs(currentPose.x) < 1
                ? [
                    { axis: "x", percent: 0, tone: "primary" },
                    { axis: "x", percent: 100, tone: "primary" },
                  ]
                : [],
          });
          candidates.push({
            scale: fillHScale,
            badge: "纵向撑满",
            guides:
              Math.abs(currentPose.y) < 1
                ? [
                    { axis: "y", percent: 0, tone: "primary" },
                    { axis: "y", percent: 100, tone: "primary" },
                  ]
                : [],
          });
        }

        let bestDiff = scaleSnapThresh;
        for (const cand of candidates) {
          const diff = Math.abs(nextScale - cand.scale);
          if (diff <= bestDiff) {
            bestDiff = diff;
            nextScale = cand.scale;
            badge = cand.badge;
            guides.splice(0, guides.length, ...cand.guides);
          }
        }
      }

      setSmartGuides(guides);
      setSnapBadge(badge);
      applyPosePatch({ scale: nextScale });
      return;
    }

    if (drag.kind === "video-rotate") {
      const curRad = Math.atan2(
        event.clientY - drag.centerClientY,
        event.clientX - drag.centerClientX,
      );
      let deltaDeg = ((curRad - drag.startAngleRad) * 180) / Math.PI;
      if (deltaDeg > 180) deltaDeg -= 360;
      if (deltaDeg < -180) deltaDeg += 360;
      let nextDeg = clampNumber(drag.originDeg + deltaDeg, -360, 360);
      const guides: SmartGuideLine[] = [];
      let snappedAngle = false;

      if (snapEnabled) {
        for (const rightAngle of [-360, -270, -180, -90, 0, 90, 180, 270, 360]) {
          if (Math.abs(nextDeg - rightAngle) <= 3) {
            nextDeg = rightAngle;
            snappedAngle = true;
            guides.push(
              { axis: "x", percent: 50, tone: "primary" },
              { axis: "y", percent: 50, tone: "primary" },
            );
            break;
          }
        }
        if (!snappedAngle) {
          for (const diagAngle of [-315, -225, -135, -45, 45, 135, 225, 315]) {
            if (Math.abs(nextDeg - diagAngle) <= 2) {
              nextDeg = diagAngle;
              snappedAngle = true;
              break;
            }
          }
        }
      }

      const roundedDeg = Number(nextDeg.toFixed(1));
      setSmartGuides(guides);
      setSnapBadge(`${roundedDeg}°`);
      applyPosePatch({ rotationDeg: roundedDeg });
    }
  };

  const endGizmoPointer = (event: React.PointerEvent<HTMLElement>) => {
    if (gizmoDragRef.current) {
      if (event.currentTarget.hasPointerCapture(event.pointerId)) {
        event.currentTarget.releasePointerCapture(event.pointerId);
      }
      gizmoDragRef.current = null;
      setSmartGuides([]);
      setSnapBadge(null);
    }
  };

  const handleStageWheel = (event: React.WheelEvent<HTMLCanvasElement>) => {
    if (!isNull(exportProgress)) return;
    event.preventDefault();
    pausePlayback();
    const factor = event.deltaY < 0 ? 1.06 : 1 / 1.06;
    const nextScale = clampNumber(Number((currentPose.scale * factor).toFixed(3)), 0.15, 6);
    applyPosePatch({ scale: nextScale });
  };

  // 多轨时间轴横坐标转原片绝对秒数 `activeViewStart..activeViewEnd`
  const nleClientXToAbsSec = useCallback(
    (clientX: number, viewStart = activeViewStart, viewEnd = activeViewEnd): number => {
      const el = nleTrackInnerRef.current;
      const span = Math.max(0.05, viewEnd - viewStart);
      if (!el) return viewStart;
      const rect = el.getBoundingClientRect();
      if (rect.width <= 0) return viewStart;
      const ratio = clampNumber((clientX - rect.left) / rect.width, 0, 1);
      return clampNumber(viewStart + ratio * span, 0, safeTotalDuration);
    },
    [activeViewEnd, activeViewStart, safeTotalDuration],
  );

  const secToViewPct = useCallback(
    (absSec: number): number =>
      clampNumber(((absSec - activeViewStart) / activeViewSpan) * 100, 0, 100),
    [activeViewSpan, activeViewStart],
  );

  const clearNleDragState = useCallback(() => {
    timelineDragRef.current = null;
    setActiveNleDragKind(null);
    setFrozenViewport(null);
  }, []);

  const beginNleScrubDrag = (event: React.PointerEvent<HTMLElement>) => {
    if (event.button !== 0 || totalDuration <= 0) return;
    event.preventDefault();
    event.stopPropagation();
    event.currentTarget.setPointerCapture(event.pointerId);
    pausePlayback();
    timelineDragRef.current = {
      kind: "scrub",
      viewStart: activeViewStart,
      viewEnd: activeViewEnd,
    };
    setActiveNleDragKind("scrub");
    seekMonitorTo(nleClientXToAbsSec(event.clientX, activeViewStart, activeViewEnd));
  };

  const moveNleScrubDrag = (event: React.PointerEvent<HTMLElement>) => {
    const drag = timelineDragRef.current;
    if (
      drag?.kind !== "scrub" ||
      !event.currentTarget.hasPointerCapture(event.pointerId)
    ) {
      return;
    }
    seekMonitorTo(nleClientXToAbsSec(event.clientX, drag.viewStart, drag.viewEnd));
  };

  const endNleDrag = (event: React.PointerEvent<HTMLElement>) => {
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
    clearNleDragState();
  };

  const beginClipBoundDrag =
    (bound: "clip-start" | "clip-end") => (event: React.PointerEvent<HTMLButtonElement>) => {
      if (event.button !== 0 || totalDuration <= 0) return;
      event.preventDefault();
      event.stopPropagation();
      event.currentTarget.setPointerCapture(event.pointerId);
      pausePlayback();
      const vStart = activeViewStart;
      const vEnd = activeViewEnd;
      if (focusClipView) {
        setFrozenViewport({ start: vStart, end: vEnd });
      }
      timelineDragRef.current = { kind: bound, viewStart: vStart, viewEnd: vEnd };
      setActiveNleDragKind(bound);
      const pointerSec = nleClientXToAbsSec(event.clientX, vStart, vEnd);
      if (bound === "clip-start") {
        const nextS = clampNumber(pointerSec, 0, Math.max(0, clipEndSec - minClipSpan));
        handleClipRangeChange(nextS, clipEndSec, "trim");
        seekMonitorTo(nextS);
      } else {
        const nextE = clampNumber(pointerSec, Math.min(totalDuration, clipStartSec + minClipSpan), totalDuration);
        handleClipRangeChange(clipStartSec, nextE, "trim");
        seekMonitorTo(nextE);
      }
    };

  const moveClipBoundDrag =
    (bound: "clip-start" | "clip-end") => (event: React.PointerEvent<HTMLButtonElement>) => {
      const drag = timelineDragRef.current;
      if (
        drag?.kind !== bound ||
        !event.currentTarget.hasPointerCapture(event.pointerId) ||
        totalDuration <= 0
      ) {
        return;
      }
      const pointerSec = nleClientXToAbsSec(event.clientX, drag.viewStart, drag.viewEnd);
      if (bound === "clip-start") {
        const nextS = clampNumber(pointerSec, 0, Math.max(0, clipEndSec - minClipSpan));
        handleClipRangeChange(nextS, clipEndSec, "trim");
        seekMonitorTo(nextS);
      } else {
        const nextE = clampNumber(
          pointerSec,
          Math.min(totalDuration, clipStartSec + minClipSpan),
          totalDuration,
        );
        handleClipRangeChange(clipStartSec, nextE, "trim");
        seekMonitorTo(nextE);
      }
    };

  const handleClipBracketKeyDown =
    (bound: "start" | "end") => (event: React.KeyboardEvent<HTMLButtonElement>) => {
      if (totalDuration <= 0) return;
      const step = event.shiftKey ? 1 : frameStepSec;
      const current = bound === "start" ? clipStartSec : clipEndSec;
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
        pausePlayback();
        if (bound === "start") {
          const nextS = clampNumber(target, 0, Math.max(0, clipEndSec - minClipSpan));
          handleClipRangeChange(nextS, clipEndSec, "trim");
          seekMonitorTo(nextS);
        } else {
          const nextE = clampNumber(
            target,
            Math.min(totalDuration, clipStartSec + minClipSpan),
            totalDuration,
          );
          handleClipRangeChange(clipStartSec, nextE, "trim");
          seekMonitorTo(nextE);
        }
      }
    };

  const beginClipRangeSlide = (event: React.PointerEvent<HTMLDivElement>) => {
    if (event.button !== 0 || totalDuration <= 0 || !clipTrimmed) return;
    event.preventDefault();
    event.stopPropagation();
    event.currentTarget.setPointerCapture(event.pointerId);
    pausePlayback();
    const vStart = activeViewStart;
    const vEnd = activeViewEnd;
    if (focusClipView) {
      setFrozenViewport({ start: vStart, end: vEnd });
    }
    timelineDragRef.current = {
      kind: "clip-range",
      startClientX: event.clientX,
      originStart: clipStartSec,
      originEnd: clipEndSec,
      viewStart: vStart,
      viewEnd: vEnd,
    };
    setActiveNleDragKind("clip-range");
  };

  const moveClipRangeSlide = (event: React.PointerEvent<HTMLDivElement>) => {
    const drag = timelineDragRef.current;
    const barEl = nleTrackInnerRef.current;
    if (
      drag?.kind !== "clip-range" ||
      !barEl ||
      !event.currentTarget.hasPointerCapture(event.pointerId) ||
      totalDuration <= 0
    ) {
      return;
    }
    const barW = barEl.getBoundingClientRect().width;
    if (barW <= 0) return;
    const vSpan = Math.max(0.05, drag.viewEnd - drag.viewStart);
    const deltaSec = ((event.clientX - drag.startClientX) / barW) * vSpan;
    const span = Math.max(minClipSpan, drag.originEnd - drag.originStart);
    const nextS = Number(
      clampNumber(drag.originStart + deltaSec, 0, Math.max(0, totalDuration - span)).toFixed(3),
    );
    const nextE = Number(Math.min(totalDuration, nextS + span).toFixed(3));
    handleClipRangeChange(nextS, nextE, "slide");
    seekMonitorTo(nextS);
  };

  // 时间轴顶部分隔条上下拖拽调整时间轴面板高度
  const beginTimelineResize = (event: React.PointerEvent<HTMLDivElement>) => {
    if (event.button !== 0) return;
    event.preventDefault();
    event.currentTarget.setPointerCapture(event.pointerId);
    splitterOriginRef.current = { startY: event.clientY, startH: timelineHeight };
  };

  const moveTimelineResize = (event: React.PointerEvent<HTMLDivElement>) => {
    const orig = splitterOriginRef.current;
    if (!orig || !event.currentTarget.hasPointerCapture(event.pointerId)) return;
    const next = clampNumber(
      Math.round(orig.startH - (event.clientY - orig.startY)),
      MIN_TIMELINE_PANE_HEIGHT,
      MAX_TIMELINE_PANE_HEIGHT,
    );
    setTimelineHeight(next);
  };

  const endTimelineResize = (event: React.PointerEvent<HTMLDivElement>) => {
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
    splitterOriginRef.current = null;
  };

  // 导出计算与流式双遍调色板 GIF 编码
  const outputDurationSec = clipSpanSec / effectiveSpeed;
  const totalOutputFrames = Math.max(1, Math.round(outputDurationSec * numericFps));

  const handleCancelExport = async () => {
    exportAbortFlagRef.current = true;
    const activeSession = activeExportSessionRef.current;
    if (activeSession) {
      activeExportSessionRef.current = null;
      await abortGifEncodeSession(activeSession);
    }
    setExportProgress(null);
    pushToast("info", "已停止 GIF 导出");
  };

  useEffect(() => {
    return () => {
      exportAbortFlagRef.current = true;
      if (activeExportSessionRef.current) {
        void abortGifEncodeSession(activeExportSessionRef.current);
        activeExportSessionRef.current = null;
      }
    };
  }, []);

  const handleExportGif = async () => {
    if (!sourcePath || !isNull(exportProgress)) return;
    if (totalOutputFrames > MAX_ALLOWED_EXPORT_FRAMES) {
      pushToast(
        "warning",
        `当前设置共 ${totalOutputFrames} 帧（上限 ${MAX_ALLOWED_EXPORT_FRAMES} 帧），请缩短截取区间、降帧率或调快倍速`,
      );
      return;
    }

    pausePlayback();
    setLastFinishedGif(null);
    exportAbortFlagRef.current = false;

    const outputPath = await computeSuffixedOutput(sourcePath, ".gif", outDirOverride);
    if (!outputPath) {
      pushToast("error", "无法推导 GIF 输出路径");
      return;
    }

    setExportProgress({
      doneFrames: 0,
      totalFrames: totalOutputFrames,
      stage: "rendering",
    });

    let sessionId = "";
    let dedicatedVideo: HTMLVideoElement | null = null;
    let exportStream: MediaStreamSession | null = null;

    try {
      sessionId = await beginGifEncodeSession({
        outputPath,
        width: canvasW,
        height: canvasH,
        fps: numericFps,
        maxColors: numericColors,
        transparentBg: bgMode === "transparent",
      });
      activeExportSessionRef.current = sessionId;

      let offscreen = document.createElement("canvas");
      offscreen.width = canvasW;
      offscreen.height = canvasH;
      let offCtx = offscreen.getContext("2d", { willReadFrequently: true });
      if (!offCtx) throw new Error("无法创建离屏合成画布");

      let useFallbackForExport = useFfmpegFallback || !streamSession;
      if (!useFallbackForExport) {
        exportStream = await openMediaStreamUrl(sourcePath).catch(() => null);
        if (exportStream) {
          dedicatedVideo = document.createElement("video");
          dedicatedVideo.crossOrigin = "anonymous";
          dedicatedVideo.muted = true;
          dedicatedVideo.playsInline = true;
          dedicatedVideo.preload = "auto";
          dedicatedVideo.src = exportStream.url;
          try {
            await new Promise<void>((resolve, reject) => {
              if (!dedicatedVideo) {
                reject(new Error("no video"));
                return;
              }
              dedicatedVideo.onloadeddata = () => resolve();
              dedicatedVideo.onerror = () => reject(new Error("decode error"));
            });
          } catch {
            useFallbackForExport = true;
          }
        } else {
          useFallbackForExport = true;
        }
      }

      const frameByteLen = canvasW * canvasH * 4;
      const batchBuf = new Uint8Array(frameByteLen * EXPORT_BATCH_FRAMES);
      let bufferedInBatch = 0;

      for (let frameIdx = 0; frameIdx < totalOutputFrames; frameIdx += 1) {
        if (exportAbortFlagRef.current) return;
        const offsetInClip = Math.min(
          Math.max(0, clipSpanSec - 0.001),
          (frameIdx / numericFps) * effectiveSpeed,
        );
        const sourceTimeSec = clipStartSec + offsetInClip;

        let frameSource: CanvasImageSource | null = null;
        let frameSrcW = sourceDims.width;
        let frameSrcH = sourceDims.height;

        if (!useFallbackForExport && dedicatedVideo) {
          await seekVideoElement(dedicatedVideo, sourceTimeSec);
          frameSource = dedicatedVideo;
          if (dedicatedVideo.videoWidth > 0 && dedicatedVideo.videoHeight > 0) {
            frameSrcW = dedicatedVideo.videoWidth;
            frameSrcH = dedicatedVideo.videoHeight;
          }
        } else {
          const dataUrl = await grabVideoFrameDataUrl(
            sourcePath,
            sourceTimeSec,
            Math.max(640, Math.max(canvasW, canvasH) * 2),
          );
          if (dataUrl) {
            const img = await loadImageFromDataUrl(dataUrl);
            frameSource = img;
            if (img.naturalWidth > 0 && img.naturalHeight > 0) {
              frameSrcW = img.naturalWidth;
              frameSrcH = img.naturalHeight;
            }
          }
        }

        if (exportAbortFlagRef.current) return;

        const pose = evaluateVideoPoseAt(keyframes, staticPose, offsetInClip);
        renderGifCompositeFrame({
          ctx: offCtx,
          canvasWidth: canvasW,
          canvasHeight: canvasH,
          sourceMedia: frameSource,
          sourceWidth: frameSrcW,
          sourceHeight: frameSrcH,
          pose,
          textTracks,
          offsetSec: offsetInClip,
          bgMode,
          bgColor,
          forPreview: false,
        });

        let rgba: Uint8ClampedArray;
        try {
          rgba = offCtx.getImageData(0, 0, canvasW, canvasH).data;
        } catch {
          // 兼容部分 WebKit 自定义协议跨域标记：重建洁净离屏画布并切换至同源 DataURL 抽帧
          useFallbackForExport = true;
          offscreen = document.createElement("canvas");
          offscreen.width = canvasW;
          offscreen.height = canvasH;
          const cleanCtx = offscreen.getContext("2d", { willReadFrequently: true });
          if (!cleanCtx) throw new Error("无法重建离屏合成画布");
          offCtx = cleanCtx;

          let fallbackSource: CanvasImageSource | null = null;
          let fbW = sourceDims.width;
          let fbH = sourceDims.height;
          const dataUrl = await grabVideoFrameDataUrl(
            sourcePath,
            sourceTimeSec,
            Math.max(640, Math.max(canvasW, canvasH) * 2),
          );
          if (dataUrl) {
            const img = await loadImageFromDataUrl(dataUrl);
            fallbackSource = img;
            if (img.naturalWidth > 0 && img.naturalHeight > 0) {
              fbW = img.naturalWidth;
              fbH = img.naturalHeight;
            }
          }
          renderGifCompositeFrame({
            ctx: offCtx,
            canvasWidth: canvasW,
            canvasHeight: canvasH,
            sourceMedia: fallbackSource,
            sourceWidth: fbW,
            sourceHeight: fbH,
            pose,
            textTracks,
            offsetSec: offsetInClip,
            bgMode,
            bgColor,
            forPreview: false,
          });
          rgba = offCtx.getImageData(0, 0, canvasW, canvasH).data;
        }
        batchBuf.set(rgba, bufferedInBatch * frameByteLen);
        bufferedInBatch += 1;

        const isLastFrame = frameIdx === totalOutputFrames - 1;
        if (bufferedInBatch >= EXPORT_BATCH_FRAMES || isLastFrame) {
          const slice =
            bufferedInBatch === EXPORT_BATCH_FRAMES
              ? batchBuf
              : batchBuf.subarray(0, bufferedInBatch * frameByteLen);
          await pushGifEncodeRgbaChunk(sessionId, slice);
          bufferedInBatch = 0;
        }

        setExportProgress({
          doneFrames: frameIdx + 1,
          totalFrames: totalOutputFrames,
          stage: frameIdx + 1 >= totalOutputFrames ? "palette" : "rendering",
        });

        await new Promise((resolve) => window.setTimeout(resolve, 0));
      }

      if (exportAbortFlagRef.current) return;

      setExportProgress({
        doneFrames: totalOutputFrames,
        totalFrames: totalOutputFrames,
        stage: "palette",
      });

      const report = await finishGifEncodeSession(sessionId);
      activeExportSessionRef.current = null;
      setExportProgress(null);
      setLastFinishedGif({
        path: report.outputPath,
        sizeBytes: report.sizeBytes,
      });
      pushToast(
        "success",
        `GIF 导出完成（${canvasW}×${canvasH} · ${numericColors}色 · ${humanSize(report.sizeBytes)}）`,
      );

      if (donePolicy === "open-folder") {
        void revealPathInExplorer(report.outputPath).catch(() => {});
      }
    } catch (err) {
      if (!exportAbortFlagRef.current) {
        if (sessionId) await abortGifEncodeSession(sessionId);
        activeExportSessionRef.current = null;
        setExportProgress(null);
        const msg = err instanceof Error ? err.message : String(err);
        pushToast("error", msg || "导出 GIF 失败");
      }
    } finally {
      if (dedicatedVideo) {
        dedicatedVideo.removeAttribute("src");
        dedicatedVideo.load();
      }
      if (exportStream) {
        void closeMediaStream(exportStream.handle);
      }
    }
  };

  const fontOptions = useMemo(
    () =>
      systemFonts.map((font) => ({
        value: font.family,
        label:
          font.displayName.toLowerCase() !== font.family.toLowerCase() && !font.isCjk
            ? `${font.displayName} (${font.family})`
            : font.displayName,
      })),
    [systemFonts],
  );

  const selectedTextBoundsOverlay = useMemo(() => {
    if (!selectedTextTrack || !selectedTextTrack.text.trim()) return null;
    if (
      clipOffsetSec + 0.015 < selectedTextTrack.startOffsetSec ||
      clipOffsetSec - 0.015 > selectedTextTrack.endOffsetSec
    ) {
      return null;
    }
    return measureGifTextBounds(selectedTextTrack, canvasW, canvasH);
  }, [canvasH, canvasW, clipOffsetSec, selectedTextTrack]);

  const packedTextLanes = useMemo(() => packTextTracksIntoLanes(textTracks), [textTracks]);
  const viewRulerScale = useMemo(
    () => buildViewportRulerScale(activeViewStart, activeViewEnd),
    [activeViewEnd, activeViewStart],
  );
  const viewPlayheadPct = secToViewPct(playheadSec);
  const playheadInViewport =
    playheadSec >= activeViewStart - 0.02 && playheadSec <= activeViewEnd + 0.02;
  const clipStartViewPct = secToViewPct(clipStartSec);
  const clipEndViewPct = secToViewPct(clipEndSec);
  const sortedKeyframes = useMemo(() => sortVideoKeyframes(keyframes), [keyframes]);

  const showHours = totalDuration >= 3600;
  const playheadDisplay = splitPreciseTimecode(playheadSec, showHours);
  const totalDisplay = splitPreciseTimecode(totalDuration, showHours);
  const selectedDisplay = splitPreciseTimecode(clipSpanSec, clipSpanSec >= 3600);

  // 当且仅当旋转角度为 90° 的整数倍（0° / ±90° / ±180° / ±270° / ±360°）时，计算精确的横向撑满 / 纵向撑满缩放倍率
  const nearestQuarterTurn = Math.round(currentPose.rotationDeg / 90);
  const isOrthogonalRotation =
    Math.abs(currentPose.rotationDeg - nearestQuarterTurn * 90) < 0.05;
  const isQuarterSwapped = Math.abs(nearestQuarterTurn) % 2 === 1;
  const baseFitScale = Math.min(
    canvasW / Math.max(1, sourceDims.width),
    canvasH / Math.max(1, sourceDims.height),
  );
  const baseDrawW = Math.max(1, sourceDims.width * baseFitScale);
  const baseDrawH = Math.max(1, sourceDims.height * baseFitScale);
  const rotatedBaseW = isQuarterSwapped ? baseDrawH : baseDrawW;
  const rotatedBaseH = isQuarterSwapped ? baseDrawW : baseDrawH;
  const fillHorizontalScale = clampNumber(
    Number((canvasW / rotatedBaseW).toFixed(4)),
    0.1,
    8,
  );
  const fillVerticalScale = clampNumber(
    Number((canvasH / rotatedBaseH).toFixed(4)),
    0.1,
    8,
  );
  const isFilledHorizontally =
    isOrthogonalRotation &&
    Math.abs(currentPose.x) < 0.5 &&
    Math.abs(currentPose.scale - fillHorizontalScale) < 0.004;
  const isFilledVertically =
    isOrthogonalRotation &&
    Math.abs(currentPose.y) < 0.5 &&
    Math.abs(currentPose.scale - fillVerticalScale) < 0.004;

  const textTrackAreaHeight = Math.max(38, Math.max(1, packedTextLanes.length) * 34 + 4);

  return (
    <div className="flex h-full w-full flex-col overflow-hidden bg-[var(--bg)] select-none">
      {/* 隐藏解码源 `<video>` */}
      {!useFfmpegFallback && streamSession && (
        <video
          ref={videoRef}
          crossOrigin="anonymous"
          src={streamSession.url}
          muted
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
            paintStageCanvas();
          }}
          onLoadedData={paintStageCanvas}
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
            paintStageCanvas();
          }}
          onPause={() => setPlaying(false)}
          onPlay={() => setPlaying(true)}
          onEnded={() => setPlaying(false)}
          onError={() => {
            setPlaying(false);
            setUseFfmpegFallback(true);
          }}
          className="pointer-events-none fixed -left-[9999px] h-px w-px opacity-0"
        />
      )}

      {/* ═══════════════════ 1. 简洁工作台顶栏（左：源文件切换；右：纯文本规格摘要 + 一键导出） ═══════════════════ */}
      <div className="flex h-12 shrink-0 items-center justify-between gap-3 border-b border-[var(--border)] bg-[var(--surface)] px-3.5">
        {/* 左侧：当前媒体源信息与更换/关闭 */}
        <div className="flex min-w-0 items-center gap-2">
          <div
            title={sourcePath}
            className="inline-flex h-8 max-w-[320px] items-center gap-2 rounded-lg border border-[var(--border)] bg-[color-mix(in_srgb,var(--surface-hover)_45%,var(--surface))] px-3 text-[13px]"
          >
            <Film className="size-3.75 shrink-0 text-[var(--primary)]" />
            <span className="truncate font-medium text-[var(--foreground)]">
              {displayLeafName(sourcePath)}
            </span>
            <span className="shrink-0 text-[12px] text-[var(--muted-foreground)] tabular-nums">
              {sourceDims.width}×{sourceDims.height}
            </span>
          </div>
          {onBrowseSource && (
            <Button variant="ghost" size="sm" onClick={onBrowseSource}>
              更换视频
            </Button>
          )}
          {onClearSource && (
            <button
              type="button"
              onClick={onClearSource}
              aria-label="关闭当前视频"
              title="关闭当前视频"
              className="inline-flex size-7.5 cursor-pointer items-center justify-center rounded-lg text-[var(--muted-foreground)] transition-colors hover:bg-[var(--surface-hover)] hover:text-[var(--danger)]"
            >
              <X className="size-4" />
            </button>
          )}
        </div>

        {/* 右侧：纯文本输出规格提示（非按钮，无歧义）+ 产物定位 + 一键导出 */}
        <div className="flex items-center gap-2.5">
          {exportProgress ? (
            <div className="flex items-center gap-2 rounded-lg border border-[var(--primary)]/40 bg-[color-mix(in_srgb,var(--primary)_8%,var(--surface))] px-3 py-1 text-[12.5px]">
              <Loader2 className="size-3.5 animate-spin text-[var(--primary)]" />
              <span className="font-medium text-[var(--primary)] tabular-nums">
                {exportProgress.stage === "palette"
                  ? `生成 ${numericColors} 色调色板…`
                  : `${exportProgress.doneFrames}/${exportProgress.totalFrames} 帧`}
              </span>
              <button
                type="button"
                onClick={() => void handleCancelExport()}
                className="cursor-pointer font-medium text-[var(--danger)] hover:underline"
              >
                停止
              </button>
            </div>
          ) : (
            <span className="hidden text-[12.5px] text-[var(--muted-foreground)] tabular-nums md:inline">
              输出 {canvasW}×{canvasH} · {numericFps}帧/s · {numericColors}色 · 共 {totalOutputFrames} 帧
            </span>
          )}

          {lastFinishedGif && !exportProgress && (
            <Button
              variant="outline"
              size="md"
              onClick={() => void revealPathInExplorer(lastFinishedGif.path)}
            >
              <FolderOpen className="size-3.75" />
              {humanSize(lastFinishedGif.sizeBytes)}
            </Button>
          )}

          <Button
            variant="primary"
            size="md"
            disabled={
              !isNull(exportProgress) ||
              !sourcePath ||
              totalDuration <= 0 ||
              totalOutputFrames > MAX_ALLOWED_EXPORT_FRAMES
            }
            onClick={() => void handleExportGif()}
          >
            <Download className="size-3.75" />
            导出 GIF
          </Button>
        </div>
      </div>

      {/* ═══════════════════ 2. 上半区：左中播放器画布舞台 + 右侧停靠属性栏 ═══════════════════ */}
      <div className="flex min-h-0 flex-1 overflow-hidden">
        {/* 2A. 深色专业播放器舞台 */}
        <div className="flex min-w-0 flex-1 flex-col bg-[#0c0f16]">
          <div
            ref={viewportRef}
            onPointerDown={(event) => {
              if (event.target === event.currentTarget) {
                setSelectedLayer("video");
                setInspectorTab("video");
              }
            }}
            className="relative flex min-h-0 flex-1 items-center justify-center overflow-hidden"
          >
            {streamSession || fallbackImg ? (
              <div
                ref={stageWrapperRef}
                style={{
                  width: `${stageDisplaySize.width}px`,
                  height: `${stageDisplaySize.height}px`,
                }}
                className="relative shadow-[0_12px_36px_rgba(0,0,0,0.62)] ring-1 ring-white/20"
              >
                <canvas
                  ref={previewCanvasRef}
                  width={canvasW}
                  height={canvasH}
                  onPointerDown={handleStagePointerDown}
                  onPointerMove={moveGizmoPointer}
                  onPointerUp={endGizmoPointer}
                  onPointerCancel={endGizmoPointer}
                  onWheel={handleStageWheel}
                  className="block h-full w-full cursor-grab touch-none active:cursor-grabbing"
                />

                {/* Photoshop 风格画布智能磁吸参考线（中心 / 四边 / 安全边距 / 多图层互相对齐） */}
                <CanvasSmartGuides guides={smartGuides} badgeText={snapBadge} />

                {/* 剪映风格视频层四角缩放 + 顶部旋转棒棒糖控制框 */}
                {selectedLayer === "video" && !playing && (
                  <div className="pointer-events-none absolute inset-0 overflow-visible">
                    <div
                      style={{
                        left: `${videoGizmoLayout.centerXCss}px`,
                        top: `${videoGizmoLayout.centerYCss}px`,
                        width: `${videoGizmoLayout.widthCss}px`,
                        height: `${videoGizmoLayout.heightCss}px`,
                        transform: `translate(-50%, -50%) rotate(${videoGizmoLayout.rotationDeg}deg)`,
                      }}
                      className="pointer-events-none absolute border border-[#5b9bd5]/85"
                    >
                      {/* 顶部旋转连杆与旋转手柄 */}
                      <span className="pointer-events-none absolute -top-5 left-1/2 h-5 w-px -translate-x-1/2 bg-[#5b9bd5]" />
                      <div
                        title="按住拖动旋转画面"
                        onPointerDown={beginVideoRotationDrag}
                        onPointerMove={moveGizmoPointer}
                        onPointerUp={endGizmoPointer}
                        onPointerCancel={endGizmoPointer}
                        className="pointer-events-auto absolute -top-8 left-1/2 flex size-4.5 -translate-x-1/2 cursor-grab items-center justify-center rounded-full border border-[#5b9bd5] bg-[#0f172a] text-[#5b9bd5] shadow active:cursor-grabbing"
                      >
                        <RotateCw className="size-2.75" />
                      </div>

                      {/* 四角等比缩放控制柄 */}
                      {(
                        [
                          { id: "nw", cls: "-top-1.5 -left-1.5 cursor-nwse-resize" },
                          { id: "ne", cls: "-top-1.5 -right-1.5 cursor-nesw-resize" },
                          { id: "sw", cls: "-bottom-1.5 -left-1.5 cursor-nesw-resize" },
                          { id: "se", cls: "-right-1.5 -bottom-1.5 cursor-nwse-resize" },
                        ] as const
                      ).map((corner) => (
                        <div
                          key={corner.id}
                          onPointerDown={beginVideoCornerScale}
                          onPointerMove={moveGizmoPointer}
                          onPointerUp={endGizmoPointer}
                          onPointerCancel={endGizmoPointer}
                          className={cn(
                            "pointer-events-auto absolute flex size-3.5 touch-none items-center justify-center",
                            corner.cls,
                          )}
                        >
                          <span className="size-2 rounded-[2px] border border-[#5b9bd5] bg-white shadow" />
                        </div>
                      ))}
                    </div>
                  </div>
                )}

                {/* 当前选中文字图层的高亮边框 */}
                {selectedLayer === "text" && !playing && selectedTextBoundsOverlay && (
                  <div
                    style={{
                      left: `${(selectedTextBoundsOverlay.left / canvasW) * 100}%`,
                      top: `${(selectedTextBoundsOverlay.top / canvasH) * 100}%`,
                      width: `${(selectedTextBoundsOverlay.width / canvasW) * 100}%`,
                      height: `${(selectedTextBoundsOverlay.height / canvasH) * 100}%`,
                    }}
                    className="pointer-events-none absolute rounded-[3px] border border-[#f59e0b] shadow-[0_0_0_1px_rgba(0,0,0,0.4)]"
                  />
                )}
              </div>
            ) : (
              <div className="flex flex-col items-center gap-2 text-slate-400">
                {fallbackLoading || !streamSession ? (
                  <>
                    <Loader2 className="size-5 animate-spin text-[#5b9bd5]" />
                    <span className="text-[13px]">正在载入播放器画布…</span>
                  </>
                ) : (
                  <span className="text-[13px]">未就绪</span>
                )}
              </div>
            )}
          </div>

          {/* 播放器底部走带控制栏（与全站视频时间轴统一时间码与 `[ 设起点` / `设终点 ]` 打点体验） */}
          <div className="flex min-h-10.5 shrink-0 flex-wrap items-center justify-between gap-2 border-t border-white/10 bg-[#121621] px-3.5 py-1.5 text-slate-200">
            <div className="flex items-center gap-2 text-[13px] tabular-nums">
              <div className="flex items-baseline font-sans">
                <span className="font-semibold text-white">{playheadDisplay.main}</span>
                <span className="text-[11.5px] text-slate-400">{playheadDisplay.centis}</span>
                <span className="mx-1.5 text-slate-500">/</span>
                <span className="text-[12.5px] text-slate-400">{totalDisplay.main}</span>
              </div>
              <span className="inline-flex h-6 items-center gap-1 rounded-md border border-[#5b9bd5]/35 bg-[#5b9bd5]/14 px-2 text-[12px] font-medium text-[#7db4e8]">
                已截取 {selectedDisplay.main}
                {selectedDisplay.centis}
              </span>
            </div>

            <div className="flex items-center gap-1">
              <button
                type="button"
                onClick={() => {
                  pausePlayback();
                  seekMonitorTo(clipStartSec);
                }}
                title="跳至截取起点"
                className="inline-flex size-7 cursor-pointer items-center justify-center rounded-md text-slate-300 hover:bg-white/10 hover:text-white"
              >
                <SkipBack className="size-3.5" />
              </button>
              <button
                type="button"
                onClick={() => {
                  pausePlayback();
                  seekMonitorTo(Math.max(0, playheadSec - frameStepSec));
                }}
                title="上一帧 (←)"
                className="inline-flex size-7 cursor-pointer items-center justify-center rounded-md text-slate-300 hover:bg-white/10 hover:text-white"
              >
                <StepBack className="size-3.5" />
              </button>
              <button
                type="button"
                onClick={togglePlay}
                title={playing ? "暂停 (Space)" : "播放截取片段 (Space)"}
                className="inline-flex h-7 w-8 cursor-pointer items-center justify-center rounded-md bg-[var(--primary)] text-white hover:opacity-92"
              >
                {playing ? (
                  <Pause className="size-3.5 fill-current" />
                ) : (
                  <Play className="ml-0.5 size-3.5 fill-current" />
                )}
              </button>
              <button
                type="button"
                onClick={() => {
                  pausePlayback();
                  seekMonitorTo(
                    Math.min(
                      totalDuration > 0 ? totalDuration : clipEndSec,
                      playheadSec + frameStepSec,
                    ),
                  );
                }}
                title="下一帧 (→)"
                className="inline-flex size-7 cursor-pointer items-center justify-center rounded-md text-slate-300 hover:bg-white/10 hover:text-white"
              >
                <StepForward className="size-3.5" />
              </button>
              <button
                type="button"
                onClick={() => {
                  pausePlayback();
                  seekMonitorTo(clipEndSec);
                }}
                title="跳至截取终点"
                className="inline-flex size-7 cursor-pointer items-center justify-center rounded-md text-slate-300 hover:bg-white/10 hover:text-white"
              >
                <SkipForward className="size-3.5" />
              </button>

              <span className="mx-1 h-4 w-px bg-white/14" />

              <button
                type="button"
                disabled={totalDuration <= 0}
                onClick={markInAtPlayhead}
                title="将当前播放头位置设为 GIF 截取起点 (快捷键 [ 或 I)"
                className="inline-flex h-7 cursor-pointer items-center gap-1 rounded-md border border-white/16 bg-white/6 px-2.5 text-[12px] font-medium text-slate-200 transition-colors hover:border-[#5b9bd5] hover:text-white disabled:opacity-40"
              >
                <span className="font-semibold text-[#5b9bd5]">[</span>
                设起点
              </button>
              <button
                type="button"
                disabled={totalDuration <= 0}
                onClick={markOutAtPlayhead}
                title="将当前播放头位置设为 GIF 截取终点 (快捷键 ] 或 O)"
                className="inline-flex h-7 cursor-pointer items-center gap-1 rounded-md border border-white/16 bg-white/6 px-2.5 text-[12px] font-medium text-slate-200 transition-colors hover:border-[#5b9bd5] hover:text-white disabled:opacity-40"
              >
                设终点
                <span className="font-semibold text-[#5b9bd5]">]</span>
              </button>
            </div>

            <div className="flex items-center gap-2 text-[12.5px] text-slate-400">
              <button
                type="button"
                onClick={() => setLoopSegment((v) => !v)}
                title={loopSegment ? "循环预览已开启" : "单次播放"}
                className={cn(
                  "inline-flex size-7 cursor-pointer items-center justify-center rounded-md transition-colors",
                  loopSegment
                    ? "bg-white/12 text-[#5b9bd5]"
                    : "text-slate-400 hover:bg-white/8 hover:text-white",
                )}
              >
                <Repeat className="size-3.5" />
              </button>
              <span className="tabular-nums">
                适配 {Math.round(stageDisplaySize.scale * 100)}%
              </span>
            </div>
          </div>
        </div>

        {/* 2B. 剪映风格右侧停靠属性面板（与全站 FieldRow / SegmentedControl / 13px 字号体系严格对齐） */}
        <aside className="flex w-[348px] shrink-0 flex-col border-l border-[var(--border)] bg-[var(--surface)]">
          {/* 属性面板顶部三栏标签（复用全站统一的 SegmentedControl） */}
          <div className="shrink-0 border-b border-[var(--border)] px-3.5 py-2">
            <SegmentedControl<InspectorTab>
              ariaLabel="属性面板分类"
              fullWidth
              value={inspectorTab}
              options={[
                { value: "video", label: "画面变换" },
                {
                  value: "text",
                  label:
                    textTracks.length > 0 ? `文字 (${textTracks.length})` : "文字字幕",
                },
                { value: "canvas", label: "画布与导出" },
              ]}
              onChange={(tab) => {
                setInspectorTab(tab);
                if (tab === "video") setSelectedLayer("video");
                if (tab === "text" && textTracks.length > 0) setSelectedLayer("text");
              }}
            />
          </div>

          {/* 属性面板内部独立滚动区 */}
          <div className="flex-1 space-y-4 overflow-y-auto p-4">
            {inspectorTab === "video" && (
              <>
                {/* 剪映风格变换区块头：关键帧步进器 + 一键打帧/撤帧 */}
                <div className="flex items-center justify-between border-b border-[var(--border)] pb-2.5">
                  <span className="text-[13.5px] font-semibold text-[var(--foreground)]">
                    位置缩放与旋转
                  </span>
                  <div className="flex items-center gap-1">
                    <button
                      type="button"
                      disabled={keyframes.length === 0}
                      onClick={() => jumpToAdjacentKeyframe(-1)}
                      title="上一关键帧"
                      className="inline-flex size-7 cursor-pointer items-center justify-center rounded-md text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)] disabled:opacity-35"
                    >
                      <ChevronLeft className="size-4" />
                    </button>
                    <button
                      type="button"
                      onClick={handleToggleKeyframeAtPlayhead}
                      title={
                        activeKeyframeAtPlayhead
                          ? "移除当前时刻关键帧"
                          : "在当前播放时刻添加关键帧"
                      }
                      className={cn(
                        "inline-flex size-7 cursor-pointer items-center justify-center rounded-md transition-colors",
                        activeKeyframeAtPlayhead
                          ? "bg-[color-mix(in_srgb,var(--primary)_14%,var(--surface))] text-[var(--primary)]"
                          : "text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)] hover:text-[var(--primary)]",
                      )}
                    >
                      <Diamond
                        className={cn(
                          "size-3.75",
                          activeKeyframeAtPlayhead && "fill-current",
                        )}
                      />
                    </button>
                    <button
                      type="button"
                      disabled={keyframes.length === 0}
                      onClick={() => jumpToAdjacentKeyframe(1)}
                      title="下一关键帧"
                      className="inline-flex size-7 cursor-pointer items-center justify-center rounded-md text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)] disabled:opacity-35"
                    >
                      <ChevronRight className="size-4" />
                    </button>
                    <button
                      type="button"
                      onClick={() =>
                        applyPosePatch({ x: 0, y: 0, scale: 1, rotationDeg: 0 })
                      }
                      title="复位当前时刻画面姿态"
                      className="inline-flex size-7 cursor-pointer items-center justify-center rounded-md text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]"
                    >
                      <RotateCcw className="size-3.5" />
                    </button>
                  </div>
                </div>

                {/* 位置 X / Y */}
                <div className="space-y-2">
                  <div className="flex items-center justify-between">
                    <span className="text-[13px] font-medium text-[var(--foreground)]">
                      位置偏移 (px)
                    </span>
                    <button
                      type="button"
                      onClick={handleAddKeyframeIfMissing}
                      title="为位置打关键帧"
                      className={cn(
                        "cursor-pointer p-0.5",
                        activeKeyframeAtPlayhead
                          ? "text-[var(--primary)]"
                          : "text-[var(--muted-foreground)]/60 hover:text-[var(--primary)]",
                      )}
                    >
                      <Diamond
                        className={cn(
                          "size-3.5",
                          activeKeyframeAtPlayhead && "fill-current",
                        )}
                      />
                    </button>
                  </div>
                  <div className="grid grid-cols-2 gap-2">
                    <div className="flex items-center gap-1.5">
                      <span className="text-[12.5px] text-[var(--muted-foreground)]">X</span>
                      <NumberField
                        value={Math.round(currentPose.x)}
                        onValueChange={(val) => {
                          if (!isNull(val) && Number.isFinite(val)) {
                            applyPosePatch({ x: clampNumber(val, -2000, 2000) });
                          }
                        }}
                        min={-2000}
                        max={2000}
                        step={2}
                        ariaLabel="水平位置 X"
                        className="w-full"
                      />
                    </div>
                    <div className="flex items-center gap-1.5">
                      <span className="text-[12.5px] text-[var(--muted-foreground)]">Y</span>
                      <NumberField
                        value={Math.round(currentPose.y)}
                        onValueChange={(val) => {
                          if (!isNull(val) && Number.isFinite(val)) {
                            applyPosePatch({ y: clampNumber(val, -2000, 2000) });
                          }
                        }}
                        min={-2000}
                        max={2000}
                        step={2}
                        ariaLabel="垂直位置 Y"
                        className="w-full"
                      />
                    </div>
                  </div>
                </div>

                {/* 缩放 + 90°整数倍旋转专属横/纵向撑满快捷方式 */}
                <div className="space-y-2">
                  <div className="flex items-center justify-between">
                    <span className="text-[13px] font-medium text-[var(--foreground)]">
                      画面放大
                    </span>
                    <button
                      type="button"
                      onClick={handleAddKeyframeIfMissing}
                      title="为缩放打关键帧"
                      className={cn(
                        "cursor-pointer p-0.5",
                        activeKeyframeAtPlayhead
                          ? "text-[var(--primary)]"
                          : "text-[var(--muted-foreground)]/60 hover:text-[var(--primary)]",
                      )}
                    >
                      <Diamond
                        className={cn(
                          "size-3.5",
                          activeKeyframeAtPlayhead && "fill-current",
                        )}
                      />
                    </button>
                  </div>
                  <div className="flex items-center gap-2.5">
                    <Slider
                      value={clampNumber(Math.round(currentPose.scale * 100), 20, 400)}
                      min={20}
                      max={400}
                      step={2}
                      ariaLabel="画面缩放滑杆"
                      onChange={(pct) => applyPosePatch({ scale: pct / 100 })}
                      className="flex-1"
                    />
                    <NumberField
                      value={Math.round(currentPose.scale * 100)}
                      onValueChange={(val) => {
                        if (!isNull(val) && Number.isFinite(val)) {
                          applyPosePatch({ scale: clampNumber(val / 100, 0.1, 8) });
                        }
                      }}
                      min={10}
                      max={800}
                      step={5}
                      showStepper={false}
                      suffix="%"
                      ariaLabel="画面缩放百分比"
                      className="w-[78px]"
                    />
                  </div>

                  {/* 当且仅当旋转角度为 90° 的整数倍时，提供横向撑满画布 / 纵向撑满画布快捷适配 */}
                  {isOrthogonalRotation && (
                    <div className="grid grid-cols-2 gap-2 pt-0.5">
                      <button
                        type="button"
                        onClick={() =>
                          applyPosePatch({
                            x: 0,
                            y: 0,
                            scale: fillHorizontalScale,
                            rotationDeg: nearestQuarterTurn * 90,
                          })
                        }
                        className={cn(
                          "inline-flex h-8 cursor-pointer items-center justify-center gap-1.5 rounded-lg border px-2.5 text-[12.5px] font-medium transition-colors",
                          isFilledHorizontally
                            ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] text-[var(--primary)]"
                            : "border-[var(--border)] bg-[var(--surface)] text-[var(--foreground)] hover:border-[var(--border-strong)] hover:bg-[var(--surface-hover)]/60",
                        )}
                      >
                        <MoveHorizontal className="size-3.75 text-[var(--primary)]" />
                        横向撑满画布
                      </button>
                      <button
                        type="button"
                        onClick={() =>
                          applyPosePatch({
                            x: 0,
                            y: 0,
                            scale: fillVerticalScale,
                            rotationDeg: nearestQuarterTurn * 90,
                          })
                        }
                        className={cn(
                          "inline-flex h-8 cursor-pointer items-center justify-center gap-1.5 rounded-lg border px-2.5 text-[12.5px] font-medium transition-colors",
                          isFilledVertically
                            ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] text-[var(--primary)]"
                            : "border-[var(--border)] bg-[var(--surface)] text-[var(--foreground)] hover:border-[var(--border-strong)] hover:bg-[var(--surface-hover)]/60",
                        )}
                      >
                        <MoveVertical className="size-3.75 text-[var(--primary)]" />
                        纵向撑满画布
                      </button>
                    </div>
                  )}
                </div>

                {/* 旋转 */}
                <div className="space-y-2">
                  <div className="flex items-center justify-between">
                    <span className="text-[13px] font-medium text-[var(--foreground)]">
                      旋转角度
                    </span>
                    <button
                      type="button"
                      onClick={handleAddKeyframeIfMissing}
                      title="为旋转打关键帧"
                      className={cn(
                        "cursor-pointer p-0.5",
                        activeKeyframeAtPlayhead
                          ? "text-[var(--primary)]"
                          : "text-[var(--muted-foreground)]/60 hover:text-[var(--primary)]",
                      )}
                    >
                      <Diamond
                        className={cn(
                          "size-3.5",
                          activeKeyframeAtPlayhead && "fill-current",
                        )}
                      />
                    </button>
                  </div>
                  <div className="flex items-center gap-2.5">
                    <Slider
                      value={clampNumber(Math.round(currentPose.rotationDeg), -180, 180)}
                      min={-180}
                      max={180}
                      step={1}
                      ariaLabel="画面旋转滑杆"
                      onChange={(deg) => applyPosePatch({ rotationDeg: deg })}
                      className="flex-1"
                    />
                    <NumberField
                      value={Number(currentPose.rotationDeg.toFixed(1))}
                      onValueChange={(val) => {
                        if (!isNull(val) && Number.isFinite(val)) {
                          applyPosePatch({ rotationDeg: clampNumber(val, -360, 360) });
                        }
                      }}
                      min={-360}
                      max={360}
                      step={1}
                      showStepper={false}
                      suffix="°"
                      format={{ maximumFractionDigits: 1 }}
                      ariaLabel="画面旋转度数"
                      className="w-[78px]"
                    />
                  </div>
                </div>

                {/* 关键帧过渡曲线与列表 */}
                <div className="space-y-2.5 border-t border-[var(--border)] pt-3.5">
                  <div className="flex items-center justify-between">
                    <span className="text-[13px] font-medium text-[var(--foreground)]">
                      关键帧过渡
                    </span>
                    {keyframes.length > 0 && (
                      <button
                        type="button"
                        onClick={() => {
                          setKeyframes([]);
                          setSelectedKfId(null);
                        }}
                        className="cursor-pointer text-[12px] text-[var(--muted-foreground)] hover:text-[var(--danger)]"
                      >
                        清空 {keyframes.length} 帧
                      </button>
                    )}
                  </div>
                  <SegmentedControl<GifKeyEasing>
                    ariaLabel="关键帧插值曲线"
                    value={defaultTo(activeKeyframeAtPlayhead?.easing, defaultEasing)}
                    options={[
                      { value: "smooth", label: "平滑缓动" },
                      { value: "linear", label: "匀速线性" },
                    ]}
                    onChange={(curve) => {
                      setDefaultEasing(curve);
                      if (activeKeyframeAtPlayhead) {
                        setKeyframes((prev) =>
                          prev.map((kf) =>
                            kf.id === activeKeyframeAtPlayhead.id
                              ? { ...kf, easing: curve }
                              : kf,
                          ),
                        );
                      }
                    }}
                  />
                  {sortedKeyframes.length > 0 ? (
                    <div className="flex flex-wrap gap-1.5 pt-1">
                      {sortedKeyframes.map((kf, idx) => {
                        const active = activeKeyframeAtPlayhead?.id === kf.id;
                        return (
                          <button
                            key={kf.id}
                            type="button"
                            onClick={() => {
                              pausePlayback();
                              setSelectedKfId(kf.id);
                              seekMonitorTo(clipStartSec + kf.offsetSec);
                            }}
                            onContextMenu={(event) => {
                              event.preventDefault();
                              handleRemoveKeyframe(kf.id);
                            }}
                            className={cn(
                              "inline-flex h-7.5 cursor-pointer items-center gap-1 rounded-md border px-2.5 text-[12px] tabular-nums",
                              active
                                ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] font-medium text-[var(--primary)]"
                                : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:text-[var(--foreground)]",
                            )}
                          >
                            <Diamond className="size-3 fill-current" />
                            <span>
                              #{idx + 1} {kf.offsetSec.toFixed(2)}s
                            </span>
                          </button>
                        );
                      })}
                    </div>
                  ) : (
                    <p className="text-[12px] leading-relaxed text-[var(--muted-foreground)]">
                      点击上方菱形 <strong className="text-[var(--foreground)]">◆</strong> 打下第 1 个关键帧，移动时间轴指针后再拖动或缩放画面，即可自动生成推拉摇移与旋转动画。
                    </p>
                  )}
                </div>
              </>
            )}

            {inspectorTab === "text" && (
              <>
                <div className="flex items-center justify-between border-b border-[var(--border)] pb-2.5">
                  <span className="text-[13.5px] font-semibold text-[var(--foreground)]">
                    文字与描边
                  </span>
                  <div className="flex items-center gap-1.5">
                    <Button variant="outline" size="sm" onClick={handleAddTextTrack}>
                      <Plus className="size-3.5" />
                      添加文字
                    </Button>
                    {selectedTextTrack && (
                      <button
                        type="button"
                        onClick={() => handleRemoveTextTrack(selectedTextTrack.id)}
                        title="删除当前文字"
                        className="inline-flex size-7.5 cursor-pointer items-center justify-center rounded-lg text-[var(--muted-foreground)] hover:bg-[var(--danger-hover)] hover:text-[var(--danger)]"
                      >
                        <Trash2 className="size-3.75" />
                      </button>
                    )}
                  </div>
                </div>

                {textTracks.length > 1 && (
                  <div className="flex flex-wrap gap-1.5">
                    {textTracks.map((t, idx) => {
                      const active = selectedTextTrack?.id === t.id;
                      return (
                        <button
                          key={t.id}
                          type="button"
                          onClick={() => {
                            setSelectedTextId(t.id);
                            setSelectedLayer("text");
                          }}
                          className={cn(
                            "h-7.5 max-w-[144px] cursor-pointer truncate rounded-lg border px-2.5 text-[12.5px]",
                            active
                              ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] font-medium text-[var(--primary)]"
                              : "border-[var(--border)] text-[var(--muted-foreground)] hover:text-[var(--foreground)]",
                          )}
                        >
                          #{idx + 1} {t.text || "空"}
                        </button>
                      );
                    })}
                  </div>
                )}

                {selectedTextTrack ? (
                  <div className="space-y-4">
                    <div className="space-y-1.5">
                      <div className="text-[13px] font-medium text-[var(--foreground)]">
                        文本内容
                      </div>
                      <textarea
                        rows={2}
                        value={selectedTextTrack.text}
                        onChange={(event) =>
                          updateTextTrack(selectedTextTrack.id, { text: event.target.value })
                        }
                        placeholder="输入字幕或表情包台词（回车可换行）"
                        className="w-full rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 py-2 text-[13px] text-[var(--foreground)] outline-none focus:border-[var(--primary)]"
                      />
                    </div>

                    <div className="space-y-1.5">
                      <div className="text-[13px] font-medium text-[var(--foreground)]">
                        系统字体
                      </div>
                      <Select<string>
                        ariaLabel="系统字体"
                        value={selectedTextTrack.fontFamily}
                        options={fontOptions}
                        onChange={(fam) => {
                          const matched = systemFonts.find((item) => item.family === fam);
                          updateTextTrack(selectedTextTrack.id, {
                            fontFamily: fam,
                            fontDisplayName: defaultTo(matched?.displayName, fam),
                          });
                        }}
                        minMenuWidth={280}
                        className="w-full"
                      />
                    </div>

                    <div className="space-y-1.5">
                      <div className="text-[13px] font-medium text-[var(--foreground)]">
                        对齐与字重
                      </div>
                      <div className="flex items-center gap-2">
                        <SegmentedControl<GifTextAlign>
                          ariaLabel="文字对齐"
                          value={selectedTextTrack.align}
                          options={[
                            { value: "left", label: <AlignLeft className="size-3.75" /> },
                            { value: "center", label: <AlignCenter className="size-3.75" /> },
                            { value: "right", label: <AlignRight className="size-3.75" /> },
                          ]}
                          onChange={(nextAlign) =>
                            updateTextTrack(
                              selectedTextTrack.id,
                              convertTextAlignPreservingBox(
                                selectedTextTrack,
                                nextAlign,
                                canvasW,
                                canvasH,
                              ),
                            )
                          }
                        />
                        <button
                          type="button"
                          onClick={() =>
                            updateTextTrack(selectedTextTrack.id, {
                              bold: !selectedTextTrack.bold,
                            })
                          }
                          className={cn(
                            "inline-flex h-8.5 cursor-pointer items-center gap-1.5 rounded-lg border px-3 text-[12.5px] font-medium",
                            selectedTextTrack.bold
                              ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] font-semibold text-[var(--primary)]"
                              : "border-[var(--border)] text-[var(--muted-foreground)] hover:text-[var(--foreground)]",
                          )}
                        >
                          <Bold className="size-3.5" />
                          粗体
                        </button>
                      </div>
                    </div>

                    <div className="space-y-1.5">
                      <div className="text-[13px] font-medium text-[var(--foreground)]">
                        字号大小
                      </div>
                      <div className="flex items-center gap-2.5">
                        <Slider
                          value={clampNumber(selectedTextTrack.fontSizePx, 12, 120)}
                          min={12}
                          max={120}
                          step={1}
                          ariaLabel="字号滑杆"
                          onChange={(fontSizePx) =>
                            updateTextTrack(selectedTextTrack.id, { fontSizePx })
                          }
                          className="flex-1"
                        />
                        <NumberField
                          key={`font-size-${selectedTextTrack.id}`}
                          value={selectedTextTrack.fontSizePx}
                          onValueChange={(val) => {
                            if (!isNull(val) && Number.isFinite(val)) {
                              updateTextTrack(selectedTextTrack.id, {
                                fontSizePx: clampNumber(Math.round(val), 10, 200),
                              });
                            }
                          }}
                          min={10}
                          max={200}
                          step={1}
                          showStepper={false}
                          suffix="px"
                          ariaLabel="字号像素"
                          className="w-[78px]"
                        />
                      </div>
                    </div>

                    <div className="space-y-1.5">
                      <div className="flex items-center justify-between">
                        <span className="text-[13px] font-medium text-[var(--foreground)]">
                          换行间距
                        </span>
                        {!selectedTextTrack.text.includes("\n") && (
                          <span className="text-[11.5px] text-[var(--muted-foreground)]">
                            多行生效
                          </span>
                        )}
                      </div>
                      <div className="flex items-center gap-2.5">
                        <Slider
                          value={clampNumber(
                            Number.isFinite(selectedTextTrack.lineSpacingPx)
                              ? selectedTextTrack.lineSpacingPx
                              : defaultGifLineSpacingPx(selectedTextTrack.fontSizePx),
                            -16,
                            64,
                          )}
                          min={-16}
                          max={64}
                          step={1}
                          ariaLabel="换行间距滑杆"
                          onChange={(lineSpacingPx) =>
                            updateTextTrack(selectedTextTrack.id, { lineSpacingPx })
                          }
                          className="flex-1"
                        />
                        <NumberField
                          key={`line-spacing-${selectedTextTrack.id}`}
                          value={
                            Number.isFinite(selectedTextTrack.lineSpacingPx)
                              ? selectedTextTrack.lineSpacingPx
                              : defaultGifLineSpacingPx(selectedTextTrack.fontSizePx)
                          }
                          onValueChange={(val) => {
                            if (!isNull(val) && Number.isFinite(val)) {
                              updateTextTrack(selectedTextTrack.id, {
                                lineSpacingPx: clampNumber(Math.round(val), -40, 120),
                              });
                            }
                          }}
                          min={-40}
                          max={120}
                          step={1}
                          showStepper={false}
                          suffix="px"
                          ariaLabel="换行间距像素"
                          className="w-[78px]"
                        />
                      </div>
                    </div>

                    <div className="grid grid-cols-2 gap-3">
                      <div className="space-y-1.5">
                        <div className="text-[13px] font-medium text-[var(--foreground)]">
                          文字颜色
                        </div>
                        <ColorPicker
                          value={selectedTextTrack.fillColor}
                          supportsAlpha={false}
                          ariaLabel="文字填充色"
                          onChange={(fillColor) =>
                            updateTextTrack(selectedTextTrack.id, { fillColor })
                          }
                        />
                      </div>
                      <div className="space-y-1.5">
                        <div className="text-[13px] font-medium text-[var(--foreground)]">
                          描边颜色
                        </div>
                        <ColorPicker
                          value={selectedTextTrack.strokeColor}
                          supportsAlpha={false}
                          ariaLabel="文字描边色"
                          onChange={(strokeColor) =>
                            updateTextTrack(selectedTextTrack.id, { strokeColor })
                          }
                        />
                      </div>
                    </div>

                    <div className="space-y-1.5">
                      <div className="text-[13px] font-medium text-[var(--foreground)]">
                        描边粗细
                      </div>
                      <div className="flex items-center gap-2.5">
                        <Slider
                          value={clampNumber(selectedTextTrack.strokeWidthPx, 0, 16)}
                          min={0}
                          max={16}
                          step={0.5}
                          ariaLabel="描边粗细滑杆"
                          onChange={(strokeWidthPx) =>
                            updateTextTrack(selectedTextTrack.id, { strokeWidthPx })
                          }
                          className="flex-1"
                        />
                        <NumberField
                          key={`stroke-width-${selectedTextTrack.id}`}
                          value={selectedTextTrack.strokeWidthPx}
                          onValueChange={(val) => {
                            if (!isNull(val) && Number.isFinite(val)) {
                              updateTextTrack(selectedTextTrack.id, {
                                strokeWidthPx: clampNumber(Number(val.toFixed(1)), 0, 24),
                              });
                            }
                          }}
                          min={0}
                          max={24}
                          step={0.5}
                          showStepper={false}
                          suffix="px"
                          format={{ maximumFractionDigits: 1 }}
                          ariaLabel="描边粗细像素"
                          className="w-[78px]"
                        />
                      </div>
                    </div>
                  </div>
                ) : (
                  <div className="flex flex-col items-center justify-center gap-3 rounded-xl border border-dashed border-[var(--border)] py-9 text-center">
                    <Type className="size-6 text-[var(--muted-foreground)]/60" />
                    <div className="text-[13px] text-[var(--muted-foreground)]">
                      点击添加文字，支持系统字体与外描边
                    </div>
                    <Button variant="outline" size="md" onClick={handleAddTextTrack}>
                      <Plus className="size-3.75" />
                      添加第一条文字
                    </Button>
                  </div>
                )}
              </>
            )}

            {inspectorTab === "canvas" && (
              <div className="space-y-4">
                <div className="space-y-2.5">
                  <div className="text-[13.5px] font-semibold text-[var(--foreground)]">
                    固定画布分辨率
                  </div>
                  <div className="grid grid-cols-2 gap-1.5">
                    {GIF_CANVAS_PRESETS.map((preset) => {
                      const active = canvasW === preset.width && canvasH === preset.height;
                      return (
                        <button
                          key={preset.id}
                          type="button"
                          onClick={() => {
                            setWidthInput(preset.width);
                            setHeightInput(preset.height);
                          }}
                          className={cn(
                            "h-8 cursor-pointer rounded-lg border px-2.5 text-left text-[12.5px] transition-colors",
                            active
                              ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] font-medium text-[var(--primary)]"
                              : "border-[var(--border)] text-[var(--muted-foreground)] hover:text-[var(--foreground)]",
                          )}
                        >
                          {preset.label}
                        </button>
                      );
                    })}
                  </div>
                  <div className="flex items-center gap-2 pt-0.5">
                    <NumberField
                      value={widthInput}
                      onValueChange={(val) =>
                        setWidthInput(isNull(val) ? null : clampNumber(Math.round(val), 48, 1280))
                      }
                      min={48}
                      max={1280}
                      step={10}
                      ariaLabel="画布宽度"
                      className="w-[116px]"
                    />
                    <span className="text-[13px] text-[var(--muted-foreground)]">×</span>
                    <NumberField
                      value={heightInput}
                      onValueChange={(val) =>
                        setHeightInput(isNull(val) ? null : clampNumber(Math.round(val), 48, 1280))
                      }
                      min={48}
                      max={1280}
                      step={10}
                      ariaLabel="画布高度"
                      className="w-[116px]"
                    />
                    <span className="text-[12.5px] text-[var(--muted-foreground)]">px</span>
                  </div>
                </div>

                <div className="space-y-2 border-t border-[var(--border)] pt-3.5">
                  <div className="text-[13px] font-medium text-[var(--foreground)]">画布底色</div>
                  <div className="flex items-center gap-2">
                    <SegmentedControl<GifBackgroundMode>
                      ariaLabel="画布底色"
                      value={bgMode}
                      options={[
                        { value: "black", label: "纯黑" },
                        { value: "white", label: "纯白" },
                        { value: "color", label: "纯色" },
                        { value: "transparent", label: "透明" },
                      ]}
                      onChange={setBgMode}
                    />
                    {bgMode === "color" && (
                      <ColorPicker
                        value={bgColor}
                        supportsAlpha={false}
                        ariaLabel="画布自定义底色"
                        onChange={setBgColor}
                      />
                    )}
                  </div>
                </div>

                <div className="space-y-2 border-t border-[var(--border)] pt-3.5">
                  <div className="flex items-center justify-between">
                    <span className="text-[13px] font-medium text-[var(--foreground)]">
                      抽帧帧率
                    </span>
                    <span className="text-[12px] text-[var(--muted-foreground)] tabular-nums">
                      每秒截取 {numericFps} 个画面
                    </span>
                  </div>
                  <div className="flex items-center gap-2.5">
                    <Slider
                      value={numericFps}
                      min={1}
                      max={30}
                      step={1}
                      ariaLabel="每秒截取画面帧数滑块"
                      onChange={(val) => setFpsValue(clampNumber(Math.round(val), 1, 30))}
                      className="flex-1"
                    />
                    <NumberField
                      value={numericFps}
                      onValueChange={(val) => {
                        if (!isNull(val) && Number.isFinite(val)) {
                          setFpsValue(clampNumber(Math.round(val), 1, 30));
                        }
                      }}
                      min={1}
                      max={30}
                      step={1}
                      showStepper={false}
                      suffix="帧/s"
                      ariaLabel="每秒截取画面数"
                      className="w-[82px]"
                    />
                  </div>
                </div>

                <div className="space-y-2 border-t border-[var(--border)] pt-3.5">
                  <div className="flex items-center justify-between">
                    <span className="text-[13px] font-medium text-[var(--foreground)]">
                      色板颜色限制
                    </span>
                    <span className="text-[12px] text-[var(--muted-foreground)]">
                      颜色越少体积越小
                    </span>
                  </div>
                  <Select<string>
                    ariaLabel="GIF 色板最大颜色数"
                    value={paletteColors}
                    options={[
                      { value: "256", label: "256 色（标准全彩）" },
                      { value: "128", label: "128 色（画质均衡）" },
                      { value: "64", label: "64 色（动图与录屏推荐）" },
                      { value: "32", label: "32 色（显著缩小体积）" },
                      { value: "16", label: "16 色（极简低体积）" },
                      { value: "8", label: "8 色（极限色块压缩）" },
                    ]}
                    onChange={setPaletteColors}
                    className="w-full"
                  />
                </div>

                <div className="space-y-2 border-t border-[var(--border)] pt-3.5">
                  <div className="text-[13px] font-medium text-[var(--foreground)]">播放倍速</div>
                  <div className="flex flex-wrap items-center gap-1.5">
                    <NumberField
                      value={speedInput}
                      onValueChange={(val) =>
                        setSpeedInput(
                          isNull(val) ? null : clampNumber(Number(val.toFixed(2)), 0.25, 4),
                        )
                      }
                      min={0.25}
                      max={4}
                      step={0.05}
                      format={{ maximumFractionDigits: 2 }}
                      ariaLabel="播放倍速"
                      className="w-[112px]"
                    />
                    {[0.5, 1, 1.5, 2].map((spd) => (
                      <button
                        key={spd}
                        type="button"
                        onClick={() => setSpeedInput(spd)}
                        className={cn(
                          "h-8.5 cursor-pointer rounded-lg border px-2.5 text-[12.5px] tabular-nums",
                          Math.abs(effectiveSpeed - spd) < 1e-4
                            ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] font-medium text-[var(--primary)]"
                            : "border-[var(--border)] text-[var(--muted-foreground)] hover:text-[var(--foreground)]",
                        )}
                      >
                        {spd}×
                      </button>
                    ))}
                  </div>
                </div>

                <div className="space-y-2 border-t border-[var(--border)] pt-3.5">
                  <div className="text-[13px] font-medium text-[var(--foreground)]">输出位置</div>
                  <OutputDirField
                    value={outDirOverride}
                    onChange={onChangeOutDir}
                    onPickDir={onPickOutDir}
                    defaultDir={defaultParentDir}
                  />
                </div>

                <div className="space-y-2.5 border-t border-[var(--border)] pt-3.5">
                  <div className="rounded-lg border border-[var(--border)] bg-[color-mix(in_srgb,var(--surface-hover)_40%,var(--surface))] px-3 py-2.5 text-[12.5px] tabular-nums">
                    <div className="flex items-center justify-between text-[var(--foreground)]">
                      <span>成片规格</span>
                      <span className="font-medium">
                        {outputDurationSec.toFixed(1)}s · 共 {totalOutputFrames} 帧 · {numericColors} 色
                      </span>
                    </div>
                    {totalOutputFrames > HIGH_FRAME_WARNING_THRESHOLD && (
                      <div className="mt-1 text-[12px] text-[var(--warning)]">
                        {totalOutputFrames > MAX_ALLOWED_EXPORT_FRAMES
                          ? `超出 ${MAX_ALLOWED_EXPORT_FRAMES} 帧上限，请缩短截取范围或降低帧率`
                          : "总帧数较多，可调低帧率或色板颜色数减小体积"}
                      </div>
                    )}
                  </div>

                  {exportProgress && (
                    <div className="space-y-2">
                      <div className="flex items-center justify-between text-[12.5px]">
                        <span>
                          {exportProgress.stage === "palette"
                            ? `正在生成 ${numericColors} 色最优调色板…`
                            : `正在合成 ${exportProgress.doneFrames} / ${exportProgress.totalFrames} 帧`}
                        </span>
                        <span className="tabular-nums">
                          {Math.round(
                            (exportProgress.doneFrames /
                              Math.max(1, exportProgress.totalFrames)) *
                              100,
                          )}
                          %
                        </span>
                      </div>
                      <div className="h-1.5 overflow-hidden rounded-full bg-[var(--surface-hover)]">
                        <div
                          style={{
                            width: `${Math.min(
                              100,
                              (exportProgress.doneFrames /
                                Math.max(1, exportProgress.totalFrames)) *
                                100,
                            )}%`,
                          }}
                          className="h-full bg-[var(--primary)] transition-[width] duration-75"
                        />
                      </div>
                      <Button
                        variant="outline"
                        size="md"
                        onClick={() => void handleCancelExport()}
                        className="w-full text-[var(--danger)]"
                      >
                        <Square className="size-3.25 fill-current" />
                        停止导出
                      </Button>
                    </div>
                  )}
                </div>
              </div>
            )}
          </div>
        </aside>
      </div>

      {/* ═══════════════════ 3. 底部剪映风格贯穿式多轨时间轴面板（常驻全片可跨越截取范围 + 全站统一播放头） ═══════════════════ */}
      <div
        style={{ height: `${timelineHeight}px` }}
        className="relative flex shrink-0 flex-col border-t border-[var(--border)] bg-[var(--surface)]"
      >
        {/* 顶边上下高度拖拽分隔线 */}
        <div
          role="separator"
          aria-orientation="horizontal"
          aria-label="上下拖动调整多轨时间轴高度"
          onPointerDown={beginTimelineResize}
          onPointerMove={moveTimelineResize}
          onPointerUp={endTimelineResize}
          onPointerCancel={endTimelineResize}
          className="absolute inset-x-0 -top-1 z-30 h-2 cursor-ns-resize touch-none hover:bg-[var(--primary)]/35"
        />

        {/* 多轨工具栏：轨道工具 + 精确截取起止输入框 + 全片/聚焦视图与横向缩放 */}
        <div className="flex min-h-10.5 shrink-0 flex-wrap items-center justify-between gap-2 border-b border-[var(--border)] bg-[color-mix(in_srgb,var(--surface-hover)_30%,var(--surface))] px-3.5 py-1.5">
          <div className="flex flex-wrap items-center gap-1.5">
            <button
              type="button"
              onClick={handleAddTextTrack}
              className="inline-flex h-7.5 cursor-pointer items-center gap-1.5 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2.5 text-[12.5px] font-medium text-[var(--foreground)] hover:border-[var(--primary)] hover:text-[var(--primary)]"
            >
              <Type className="size-3.5 text-[#f59e0b]" />
              添加文字
            </button>
            <button
              type="button"
              onClick={handleToggleKeyframeAtPlayhead}
              className={cn(
                "inline-flex h-7.5 cursor-pointer items-center gap-1.5 rounded-lg border px-2.5 text-[12.5px] font-medium transition-colors",
                activeKeyframeAtPlayhead
                  ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_12%,var(--surface))] text-[var(--primary)]"
                  : "border-[var(--border)] bg-[var(--surface)] text-[var(--foreground)] hover:border-[var(--primary)] hover:text-[var(--primary)]",
              )}
            >
              <Diamond
                className={cn(
                  "size-3.25 text-[var(--primary)]",
                  activeKeyframeAtPlayhead && "fill-current",
                )}
              />
              {activeKeyframeAtPlayhead ? "移除关键帧" : "打关键帧"}
            </button>
            <button
              type="button"
              disabled={
                !(selectedLayer === "text" && selectedTextTrack) &&
                !(selectedLayer === "video" && (selectedKfId || activeKeyframeAtPlayhead))
              }
              onClick={handleDeleteSelected}
              title="删除当前选中的文字或关键帧 (Del)"
              className="inline-flex h-7.5 cursor-pointer items-center gap-1 rounded-lg px-2.5 text-[12.5px] text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)] hover:text-[var(--danger)] disabled:pointer-events-none disabled:opacity-35"
            >
              <Trash2 className="size-3.5" />
              删除
            </button>

            <span className="mx-1 h-4 w-px bg-[var(--border)]" />

            <span className="text-[12.5px] font-medium text-[var(--muted-foreground)]">
              截取时段
            </span>
            <VideoTimeRangeInputs
              startSec={clipStartSec}
              endSec={clipEndSec}
              totalDuration={totalDuration}
              onChangeRange={(nextS, nextE) => handleClipRangeChange(nextS, nextE, "trim")}
              onSeek={(sec) => {
                pausePlayback();
                seekMonitorTo(sec);
              }}
              resetLabel="恢复全片"
              compact
            />
          </div>

          {/* 时间轴显示范围（整段原片 vs 只看截取段）+ 横向缩放 */}
          <div className="flex items-center gap-2.5">
            {clipTrimmed && (
              <div className="flex items-center gap-1.5">
                <span className="hidden text-[12px] text-[var(--muted-foreground)] xl:inline">
                  时间轴显示
                </span>
                <SegmentedControl<"full" | "clip">
                  ariaLabel="时间轴显示范围"
                  value={focusClipView ? "clip" : "full"}
                  options={[
                    { value: "full", label: "整段原片" },
                    { value: "clip", label: "只看截取段" },
                  ]}
                  onChange={(mode) => {
                    const onlyClip = mode === "clip";
                    setFocusClipView(onlyClip);
                    if (onlyClip && (playheadSec < clipStartSec || playheadSec > clipEndSec)) {
                      seekMonitorTo(clipStartSec);
                    }
                  }}
                />
              </div>
            )}

            <button
              type="button"
              onClick={() => setTimelineZoomPct((z) => clampNumber(z - 25, 100, 600))}
              aria-label="缩小时间轴"
              className="inline-flex size-7 cursor-pointer items-center justify-center rounded-md text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]"
            >
              <Minus className="size-3.5" />
            </button>
            <Slider
              value={timelineZoomPct}
              min={100}
              max={600}
              step={10}
              size="sm"
              ariaLabel="时间轴缩放"
              onChange={setTimelineZoomPct}
              className="w-[92px]"
            />
            <button
              type="button"
              onClick={() => setTimelineZoomPct((z) => clampNumber(z + 25, 100, 600))}
              aria-label="放大时间轴"
              className="inline-flex size-7 cursor-pointer items-center justify-center rounded-md text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]"
            >
              <Plus className="size-3.5" />
            </button>
            <span className="w-10 text-right text-[12px] text-[var(--muted-foreground)] tabular-nums">
              {timelineZoomPct}%
            </span>
          </div>
        </div>

        {/* 多轨主体：左侧固定轨道头 + 右侧同步滚动多轨道画布 */}
        <div className="flex min-h-0 flex-1 overflow-y-auto">
          {/* 左侧轨道标签列 */}
          <div className="flex w-[116px] shrink-0 flex-col border-r border-[var(--border)] bg-[color-mix(in_srgb,var(--surface-hover)_38%,var(--surface))] text-[12.5px]">
            <div className="flex h-6.5 shrink-0 items-center border-b border-[var(--border)] px-3 text-[11.5px] text-[var(--muted-foreground)]">
              时间刻度
            </div>
            <div
              style={{ height: `${textTrackAreaHeight}px` }}
              className="flex shrink-0 items-center justify-between border-b border-[var(--border)] px-3 font-medium text-[var(--foreground)]/85"
            >
              <span className="inline-flex items-center gap-1.5">
                <Type className="size-3.5 text-[#f59e0b]" />
                文字轨
              </span>
              <button
                type="button"
                onClick={handleAddTextTrack}
                title="新增文字"
                className="cursor-pointer rounded p-0.5 text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]"
              >
                <Plus className="size-3.5" />
              </button>
            </div>
            <div className="flex h-12.5 shrink-0 items-center gap-1.5 border-b border-[var(--border)] px-3 font-medium text-[var(--foreground)]/85">
              <Film className="size-3.5 text-[var(--primary)]" />
              <span>视频截取</span>
            </div>
            <div className="flex h-8 shrink-0 items-center justify-between px-3 font-medium text-[var(--foreground)]/85">
              <span className="inline-flex items-center gap-1.5">
                <Diamond className="size-3 text-[var(--primary)]" />
                关键帧
              </span>
              <span className="text-[11.5px] text-[var(--muted-foreground)] tabular-nums">
                {keyframes.length}
              </span>
            </div>
          </div>

          {/* 右侧横向可缩放多轨时间轴画布 */}
          <div className="min-w-0 flex-1 overflow-x-auto bg-[color-mix(in_srgb,var(--surface-hover)_20%,var(--surface))]">
            <div
              style={{ width: `${timelineZoomPct}%` }}
              className="relative min-w-full px-3.5"
            >
              <div ref={nleTrackInnerRef} className="relative">
                {/* 贯穿全轨道的全站唯一共享播放头组件 */}
                {playheadInViewport && (
                  <VideoPlayhead
                    percent={viewPlayheadPct}
                    timecodeText={formatPreciseTimecode(playheadSec, showHours)}
                    isDragging={activeNleDragKind === "scrub"}
                    disabled={totalDuration <= 0}
                    positionClassName="top-0 bottom-0"
                    onKeyboardStep={(direction, shiftKey) => {
                      pausePlayback();
                      seekMonitorTo(playheadSec + direction * (shiftKey ? 1 : frameStepSec));
                    }}
                    onPointerDown={beginNleScrubDrag}
                    onPointerMove={moveNleScrubDrag}
                    onPointerUp={endNleDrag}
                    onLostPointerCapture={endNleDrag}
                  />
                )}

                {/* 0. 顶部时间刻度尺（按住任意处拖动播放头） */}
                <div
                  onPointerDown={beginNleScrubDrag}
                  onPointerMove={moveNleScrubDrag}
                  onPointerUp={endNleDrag}
                  onLostPointerCapture={endNleDrag}
                  className="relative h-6.5 cursor-pointer border-b border-[var(--border)] select-none touch-none"
                >
                  {viewRulerScale.minorTicks.map((minorSec, idx) => (
                    <span
                      key={`cm-${idx}`}
                      style={{ left: `${secToViewPct(minorSec)}%` }}
                      className="pointer-events-none absolute bottom-0 h-1.5 w-px -translate-x-1/2 bg-[var(--border-strong)]/55"
                    />
                  ))}
                  {viewRulerScale.majorTicks.map((tick, idx) => {
                    const pct = secToViewPct(tick.sec);
                    return (
                      <div
                        key={`cM-${idx}-${tick.sec}`}
                        style={{ left: `${pct}%` }}
                        className="pointer-events-none absolute inset-y-0"
                      >
                        {tick.label && (
                          <span
                            className={cn(
                              "absolute top-1 block font-sans text-[11px] leading-none font-medium tracking-[0.015em] whitespace-nowrap text-[var(--muted-foreground)] tabular-nums",
                              idx === 0
                                ? "left-0"
                                : pct > 94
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

                {/* 1. 多层字幕文字轨（重叠文字自动叠轨，拖拽边缘改起止、拖中部平移） */}
                <div
                  style={{ height: `${textTrackAreaHeight}px` }}
                  onClick={(event) => {
                    if (event.target === event.currentTarget) {
                      pausePlayback();
                      seekMonitorTo(nleClientXToAbsSec(event.clientX));
                    }
                  }}
                  className="relative border-b border-[var(--border)] py-1"
                >
                  {clipStartViewPct > 0 && (
                    <div
                      style={{ width: `${clipStartViewPct}%` }}
                      className="pointer-events-none absolute inset-y-0 left-0 bg-black/10 dark:bg-black/28"
                    />
                  )}
                  {clipEndViewPct < 100 && (
                    <div
                      style={{
                        left: `${clipEndViewPct}%`,
                        width: `${100 - clipEndViewPct}%`,
                      }}
                      className="pointer-events-none absolute inset-y-0 bg-black/10 dark:bg-black/28"
                    />
                  )}

                  {packedTextLanes.length === 0 ? (
                    <button
                      type="button"
                      onClick={handleAddTextTrack}
                      className="relative z-10 flex h-full w-full cursor-pointer items-center px-2.5 text-[12px] text-[var(--muted-foreground)]/75 hover:text-[var(--muted-foreground)]"
                    >
                      + 点击添加字幕文字片段（仅在已选 GIF 截取范围内生效）
                    </button>
                  ) : (
                    <div className="relative z-10 space-y-1">
                      {packedTextLanes.map((laneItems, laneIdx) => (
                        <div key={laneIdx} className="relative h-7.5 w-full">
                          {laneItems.map((track) => {
                            const absStart = clipStartSec + track.startOffsetSec;
                            const absEnd = clipStartSec + track.endOffsetSec;
                            if (absEnd < activeViewStart || absStart > activeViewEnd) {
                              return null;
                            }
                            const leftPct = secToViewPct(absStart);
                            const rightPct = secToViewPct(absEnd);
                            const widthPct = Math.max(1.4, rightPct - leftPct);
                            const isSelected =
                              selectedLayer === "text" && selectedTextTrack?.id === track.id;

                            const beginTextDrag =
                              (kind: "text-start" | "text-end" | "text-slide") =>
                              (event: React.PointerEvent<HTMLElement>) => {
                                if (event.button !== 0) return;
                                event.preventDefault();
                                event.stopPropagation();
                                event.currentTarget.setPointerCapture(event.pointerId);
                                pausePlayback();
                                setSelectedTextId(track.id);
                                setSelectedLayer("text");
                                setInspectorTab("text");
                                timelineDragRef.current = {
                                  kind,
                                  trackId: track.id,
                                  startClientX: event.clientX,
                                  originStart: track.startOffsetSec,
                                  originEnd: track.endOffsetSec,
                                  viewStart: activeViewStart,
                                  viewEnd: activeViewEnd,
                                };
                                setActiveNleDragKind("text");
                              };

                            const moveTextDrag = (event: React.PointerEvent<HTMLElement>) => {
                              const drag = timelineDragRef.current;
                              const barEl = nleTrackInnerRef.current;
                              if (
                                !drag ||
                                (drag.kind !== "text-start" &&
                                  drag.kind !== "text-end" &&
                                  drag.kind !== "text-slide") ||
                                drag.trackId !== track.id ||
                                !barEl ||
                                !event.currentTarget.hasPointerCapture(event.pointerId)
                              ) {
                                return;
                              }
                              const barW = barEl.getBoundingClientRect().width;
                              if (barW <= 0) return;
                              const vSpan = Math.max(0.05, drag.viewEnd - drag.viewStart);
                              const deltaSec =
                                ((event.clientX - drag.startClientX) / barW) * vSpan;
                              const timeSnapThresh = event.altKey ? 0 : (6 / barW) * vSpan;
                              const snapOffsets = [
                                0,
                                clipSpanSec,
                                clampNumber(playheadSec - clipStartSec, 0, clipSpanSec),
                                ...keyframes.map((kf) => kf.offsetSec),
                                ...textTracks
                                  .filter((item) => item.id !== track.id)
                                  .flatMap((item) => [item.startOffsetSec, item.endOffsetSec]),
                              ];

                              if (drag.kind === "text-start") {
                                const rawS = clampNumber(
                                  drag.originStart + deltaSec,
                                  0,
                                  drag.originEnd - 0.15,
                                );
                                const snappedS = clampNumber(
                                  solveScalarSnap(rawS, snapOffsets, timeSnapThresh).value,
                                  0,
                                  drag.originEnd - 0.15,
                                );
                                updateTextTrack(track.id, {
                                  startOffsetSec: Number(snappedS.toFixed(2)),
                                });
                                seekMonitorTo(clipStartSec + snappedS);
                              } else if (drag.kind === "text-end") {
                                const rawE = clampNumber(
                                  drag.originEnd + deltaSec,
                                  drag.originStart + 0.15,
                                  clipSpanSec,
                                );
                                const snappedE = clampNumber(
                                  solveScalarSnap(rawE, snapOffsets, timeSnapThresh).value,
                                  drag.originStart + 0.15,
                                  clipSpanSec,
                                );
                                updateTextTrack(track.id, {
                                  endOffsetSec: Number(snappedE.toFixed(2)),
                                });
                                seekMonitorTo(clipStartSec + snappedE);
                              } else {
                                const span = drag.originEnd - drag.originStart;
                                const rawS = clampNumber(
                                  drag.originStart + deltaSec,
                                  0,
                                  Math.max(0, clipSpanSec - span),
                                );
                                const snapStart = solveScalarSnap(rawS, snapOffsets, timeSnapThresh);
                                const snapEnd = solveScalarSnap(
                                  rawS + span,
                                  snapOffsets,
                                  timeSnapThresh,
                                );
                                const chosenS = snapStart.snapped
                                  ? snapStart.value
                                  : snapEnd.snapped
                                    ? snapEnd.value - span
                                    : rawS;
                                const nextS = clampNumber(
                                  chosenS,
                                  0,
                                  Math.max(0, clipSpanSec - span),
                                );
                                updateTextTrack(track.id, {
                                  startOffsetSec: Number(nextS.toFixed(2)),
                                  endOffsetSec: Number((nextS + span).toFixed(2)),
                                });
                              }
                            };

                            return (
                              <div
                                key={track.id}
                                onContextMenu={(event) => {
                                  event.preventDefault();
                                  event.stopPropagation();
                                  handleRemoveTextTrack(track.id);
                                }}
                                onPointerDown={beginTextDrag("text-slide")}
                                onPointerMove={moveTextDrag}
                                onPointerUp={endNleDrag}
                                onLostPointerCapture={endNleDrag}
                                style={{ left: `${leftPct}%`, width: `${widthPct}%` }}
                                title={`${track.text} (${formatPreciseTimecode(absStart, false)} – ${formatPreciseTimecode(absEnd, false)}) · 右键删除`}
                                className={cn(
                                  "absolute inset-y-0 z-20 flex cursor-grab items-center overflow-hidden rounded-[5px] border px-2.5 text-[12px] touch-none active:cursor-grabbing",
                                  isSelected
                                    ? "border-[#f59e0b] bg-[#f59e0b]/22 font-semibold text-[var(--foreground)] ring-1 ring-[#f59e0b]"
                                    : "border-[#f59e0b]/55 bg-[#f59e0b]/12 text-[var(--foreground)] hover:border-[#f59e0b]",
                                )}
                              >
                                <span
                                  onPointerDown={beginTextDrag("text-start")}
                                  onPointerMove={moveTextDrag}
                                  onPointerUp={endNleDrag}
                                  onLostPointerCapture={endNleDrag}
                                  className="absolute inset-y-0 left-0 w-2 cursor-ew-resize bg-[#f59e0b]/45 hover:bg-[#f59e0b]"
                                />
                                <span className="truncate">{track.text || "（空文字）"}</span>
                                <span
                                  onPointerDown={beginTextDrag("text-end")}
                                  onPointerMove={moveTextDrag}
                                  onPointerUp={endNleDrag}
                                  onLostPointerCapture={endNleDrag}
                                  className="absolute inset-y-0 right-0 w-2 cursor-ew-resize bg-[#f59e0b]/45 hover:bg-[#f59e0b]"
                                />
                              </div>
                            );
                          })}
                        </div>
                      ))}
                    </div>
                  )}
                </div>

                {/* 2. 原片胶片视频主轨 + 可左右跨越平移及双端拖拽的 `[` `]` GIF 截取范围 */}
                <div
                  onPointerDown={(event) => {
                    if (event.button !== 0 || totalDuration <= 0) return;
                    event.preventDefault();
                    event.currentTarget.setPointerCapture(event.pointerId);
                    pausePlayback();
                    setSelectedLayer("video");
                    if (inspectorTab === "text") setInspectorTab("video");
                    timelineDragRef.current = {
                      kind: "scrub",
                      viewStart: activeViewStart,
                      viewEnd: activeViewEnd,
                    };
                    setActiveNleDragKind("scrub");
                    seekMonitorTo(
                      nleClientXToAbsSec(event.clientX, activeViewStart, activeViewEnd),
                    );
                  }}
                  onPointerMove={moveNleScrubDrag}
                  onPointerUp={endNleDrag}
                  onLostPointerCapture={endNleDrag}
                  className="relative flex h-12.5 cursor-pointer items-center border-b border-[var(--border)] py-1 select-none touch-none"
                >
                  <div className="relative h-full w-full">
                    {/* 底层 10 格真实视频帧胶片条 */}
                    <div
                      className={cn(
                        "grid h-full w-full grid-cols-10 overflow-hidden rounded-[6px] border bg-[#0f172a] transition-shadow",
                        focusClipView && clipTrimmed
                          ? "border-[var(--primary)] ring-1 ring-[var(--primary)]/45"
                          : selectedLayer === "video"
                            ? "border-[var(--border-strong)]"
                            : "border-[var(--border)]",
                      )}
                    >
                      {clipFilmstrip.map((url, idx) => (
                        <div
                          key={idx}
                          className="h-full overflow-hidden border-r border-white/8 last:border-r-0"
                        >
                          {url ? (
                            <img
                              src={url}
                              alt=""
                              draggable={false}
                              className="pointer-events-none h-full w-full object-cover"
                            />
                          ) : (
                            <div className="h-full w-full bg-slate-800/75" />
                          )}
                        </div>
                      ))}
                    </div>

                    {/* 仅在「整段原片」视图下展示双端 `[` `]` 截取框、未截取暗区与跨段平移条 */}
                    {!focusClipView && (
                      <>
                        {clipStartViewPct > 0 && (
                          <div
                            style={{ width: `${clipStartViewPct}%` }}
                            className="pointer-events-none absolute inset-y-0 left-0 rounded-l-[6px] bg-black/62"
                          />
                        )}

                        {clipEndViewPct < 100 && (
                          <div
                            style={{
                              left: `${clipEndViewPct}%`,
                              width: `${100 - clipEndViewPct}%`,
                            }}
                            className="pointer-events-none absolute inset-y-0 rounded-r-[6px] bg-black/62"
                          />
                        )}

                        <div
                          style={{
                            left: `${clipStartViewPct}%`,
                            width: `${Math.max(0, clipEndViewPct - clipStartViewPct)}%`,
                          }}
                          className="pointer-events-none absolute inset-y-0 border-y-[2.5px] border-[var(--primary)] shadow-[inset_0_0_0_1px_rgba(255,255,255,0.16)]"
                        />

                        {clipTrimmed && (
                          <div
                            role="button"
                            tabIndex={0}
                            aria-label={`左右拖动平移 GIF 截取时段，当前 ${formatPreciseTimecode(clipStartSec, false)} 至 ${formatPreciseTimecode(clipEndSec, false)}`}
                            title="按住左右拖动可整体平移 GIF 截取时段"
                            onKeyDown={(event) => {
                              if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
                              event.preventDefault();
                              const step =
                                (event.shiftKey ? 1 : frameStepSec) *
                                (event.key === "ArrowLeft" ? -1 : 1);
                              const span = Math.max(minClipSpan, clipEndSec - clipStartSec);
                              const nextS = Number(
                                clampNumber(
                                  clipStartSec + step,
                                  0,
                                  Math.max(0, totalDuration - span),
                                ).toFixed(3),
                              );
                              const nextE = Number(Math.min(totalDuration, nextS + span).toFixed(3));
                              pausePlayback();
                              handleClipRangeChange(nextS, nextE, "slide");
                              seekMonitorTo(nextS);
                            }}
                            onPointerDown={beginClipRangeSlide}
                            onPointerMove={moveClipRangeSlide}
                            onPointerUp={endNleDrag}
                            onLostPointerCapture={endNleDrag}
                            style={{
                              left: `${clipStartViewPct}%`,
                              width: `${Math.max(2, clipEndViewPct - clipStartViewPct)}%`,
                            }}
                            className="group/pan absolute top-0 z-15 flex h-3.5 cursor-grab items-start justify-center select-none touch-none active:cursor-grabbing focus-visible:outline-none"
                          >
                            <span
                              className={cn(
                                "mt-[1px] flex h-2.5 min-w-[22px] max-w-full items-center justify-center rounded-b-[4px] bg-[var(--primary)] px-1.5 shadow-xs transition-opacity",
                                activeNleDragKind === "clip-range"
                                  ? "opacity-100"
                                  : "opacity-85 group-hover/pan:opacity-100",
                              )}
                            >
                              <span className="h-[2px] w-3 rounded-full bg-white/92" />
                            </span>
                            {activeNleDragKind === "clip-range" && (
                              <span className="pointer-events-none absolute -top-7 left-1/2 z-40 -translate-x-1/2 rounded-md bg-[var(--foreground)]/94 px-2 py-0.5 font-sans text-[11.5px] font-medium whitespace-nowrap tabular-nums text-[var(--surface)] shadow-md">
                                {formatPreciseTimecode(clipStartSec, showHours)} –{" "}
                                {formatPreciseTimecode(clipEndSec, showHours)}
                              </span>
                            )}
                          </div>
                        )}

                        {clipStartSec >= activeViewStart - 0.02 &&
                          clipStartSec <= activeViewEnd + 0.02 && (
                            <button
                              type="button"
                              aria-label={`拖动调整 GIF 截取起点，当前 ${formatPreciseTimecode(clipStartSec, false)}`}
                              onKeyDown={handleClipBracketKeyDown("start")}
                              onPointerDown={beginClipBoundDrag("clip-start")}
                              onPointerMove={moveClipBoundDrag("clip-start")}
                              onPointerUp={endNleDrag}
                              onLostPointerCapture={endNleDrag}
                              style={{ left: `${clipStartViewPct}%` }}
                              className={cn(
                                "absolute inset-y-0 z-20 flex w-3.5 -translate-x-full cursor-ew-resize items-center justify-center gap-[2px] rounded-l-[6px] bg-[var(--primary)] text-white shadow-md transition-[filter] select-none touch-none hover:brightness-108 focus-visible:ring-2 focus-visible:ring-white focus-visible:outline-none",
                                activeNleDragKind === "clip-start" && "brightness-112",
                              )}
                            >
                              <span className="h-3.5 w-[1.5px] rounded-full bg-white/92" />
                              <span className="h-3.5 w-[1.5px] rounded-full bg-white/65" />
                              {activeNleDragKind === "clip-start" && (
                                <span className="pointer-events-none absolute -top-7 left-1/2 z-40 -translate-x-1/2 rounded-md bg-[var(--foreground)]/94 px-2 py-0.5 font-sans text-[11.5px] font-medium whitespace-nowrap tabular-nums text-[var(--surface)] shadow-md">
                                  {formatPreciseTimecode(clipStartSec, showHours)}
                                </span>
                              )}
                            </button>
                          )}

                        {clipEndSec >= activeViewStart - 0.02 &&
                          clipEndSec <= activeViewEnd + 0.02 && (
                            <button
                              type="button"
                              aria-label={`拖动调整 GIF 截取终点，当前 ${formatPreciseTimecode(clipEndSec, false)}`}
                              onKeyDown={handleClipBracketKeyDown("end")}
                              onPointerDown={beginClipBoundDrag("clip-end")}
                              onPointerMove={moveClipBoundDrag("clip-end")}
                              onPointerUp={endNleDrag}
                              onLostPointerCapture={endNleDrag}
                              style={{ left: `${clipEndViewPct}%` }}
                              className={cn(
                                "absolute inset-y-0 z-20 flex w-3.5 cursor-ew-resize items-center justify-center gap-[2px] rounded-r-[6px] bg-[var(--primary)] text-white shadow-md transition-[filter] select-none touch-none hover:brightness-108 focus-visible:ring-2 focus-visible:ring-white focus-visible:outline-none",
                                activeNleDragKind === "clip-end" && "brightness-112",
                              )}
                            >
                              <span className="h-3.5 w-[1.5px] rounded-full bg-white/65" />
                              <span className="h-3.5 w-[1.5px] rounded-full bg-white/92" />
                              {activeNleDragKind === "clip-end" && (
                                <span className="pointer-events-none absolute -top-7 left-1/2 z-40 -translate-x-1/2 rounded-md bg-[var(--foreground)]/94 px-2 py-0.5 font-sans text-[11.5px] font-medium whitespace-nowrap tabular-nums text-[var(--surface)] shadow-md">
                                  {formatPreciseTimecode(clipEndSec, showHours)}
                                </span>
                              )}
                            </button>
                          )}
                      </>
                    )}
                  </div>
                </div>

                {/* 3. 画面位置/缩放/旋转关键帧菱形动画轨 */}
                <div
                  onClick={(event) => {
                    if (event.target === event.currentTarget) {
                      pausePlayback();
                      setSelectedLayer("video");
                      setInspectorTab("video");
                      seekMonitorTo(nleClientXToAbsSec(event.clientX));
                    }
                  }}
                  onDoubleClick={(event) => {
                    if (event.target === event.currentTarget) {
                      const absSec = nleClientXToAbsSec(event.clientX);
                      const off = clampNumber(absSec - clipStartSec, 0, clipSpanSec);
                      pausePlayback();
                      seekMonitorTo(clipStartSec + off);
                      kfSeqRef.current += 1;
                      const newId = `kf-${kfSeqRef.current}`;
                      const pose = evaluateVideoPoseAt(keyframes, staticPose, off);
                      setKeyframes((prev) =>
                        sortVideoKeyframes([
                          ...prev,
                          {
                            id: newId,
                            offsetSec: Number(off.toFixed(3)),
                            easing: defaultEasing,
                            ...pose,
                          },
                        ]),
                      );
                      setSelectedKfId(newId);
                      setSelectedLayer("video");
                      setInspectorTab("video");
                    }
                  }}
                  className="relative flex h-8 cursor-pointer items-center"
                >
                  {clipStartViewPct > 0 && (
                    <div
                      style={{ width: `${clipStartViewPct}%` }}
                      className="pointer-events-none absolute inset-y-0 left-0 bg-black/10 dark:bg-black/28"
                    />
                  )}
                  {clipEndViewPct < 100 && (
                    <div
                      style={{
                        left: `${clipEndViewPct}%`,
                        width: `${100 - clipEndViewPct}%`,
                      }}
                      className="pointer-events-none absolute inset-y-0 bg-black/10 dark:bg-black/28"
                    />
                  )}

                  {/* 相邻关键帧动画区间连线 */}
                  {sortedKeyframes.length >= 2 && (
                    <div
                      style={{
                        left: `${secToViewPct(clipStartSec + sortedKeyframes[0].offsetSec)}%`,
                        width: `${Math.max(
                          0,
                          secToViewPct(
                            clipStartSec +
                              sortedKeyframes[sortedKeyframes.length - 1].offsetSec,
                          ) - secToViewPct(clipStartSec + sortedKeyframes[0].offsetSec),
                        )}%`,
                      }}
                      className="pointer-events-none absolute top-1/2 h-[2px] -translate-y-1/2 bg-[var(--primary)]/45"
                    />
                  )}

                  {sortedKeyframes.length === 0 && (
                    <span className="pointer-events-none relative z-10 px-2.5 text-[12px] text-[var(--muted-foreground)]/70">
                      双击截取区间内此轨道或点上方「打关键帧」添加画面位置 / 缩放 / 旋转关键帧
                    </span>
                  )}

                  {sortedKeyframes.map((kf) => {
                    const absKfSec = clipStartSec + kf.offsetSec;
                    if (absKfSec < activeViewStart - 0.02 || absKfSec > activeViewEnd + 0.02) {
                      return null;
                    }
                    const pct = secToViewPct(absKfSec);
                    const isSelected =
                      kf.id === selectedKfId || activeKeyframeAtPlayhead?.id === kf.id;
                    return (
                      <button
                        key={kf.id}
                        type="button"
                        title={`关键帧 ${formatPreciseTimecode(absKfSec, false)} (片段内 +${kf.offsetSec.toFixed(2)}s) · 左键拖动改时间，右键删除`}
                        onContextMenu={(event) => {
                          event.preventDefault();
                          event.stopPropagation();
                          handleRemoveKeyframe(kf.id);
                        }}
                        onPointerDown={(event) => {
                          if (event.button !== 0) return;
                          event.preventDefault();
                          event.stopPropagation();
                          event.currentTarget.setPointerCapture(event.pointerId);
                          pausePlayback();
                          setSelectedKfId(kf.id);
                          setSelectedLayer("video");
                          setInspectorTab("video");
                          seekMonitorTo(absKfSec);
                          timelineDragRef.current = {
                            kind: "kf-move",
                            kfId: kf.id,
                            viewStart: activeViewStart,
                            viewEnd: activeViewEnd,
                          };
                          setActiveNleDragKind("kf-move");
                        }}
                        onPointerMove={(event) => {
                          const drag = timelineDragRef.current;
                          if (
                            drag?.kind !== "kf-move" ||
                            drag.kfId !== kf.id ||
                            !event.currentTarget.hasPointerCapture(event.pointerId)
                          ) {
                            return;
                          }
                          const nextAbs = nleClientXToAbsSec(
                            event.clientX,
                            drag.viewStart,
                            drag.viewEnd,
                          );
                          const rawOff = clampNumber(nextAbs - clipStartSec, 0, clipSpanSec);
                          const barW = defaultTo(nleTrackInnerRef.current?.getBoundingClientRect().width, 0);
                          const vSpan = Math.max(0.05, drag.viewEnd - drag.viewStart);
                          const kfSnapThresh =
                            !event.altKey && barW > 0 ? (6 / barW) * vSpan : 0;
                          const kfSnapTargets = [
                            0,
                            clipSpanSec,
                            ...textTracks.flatMap((t) => [t.startOffsetSec, t.endOffsetSec]),
                          ];
                          const snappedOff = clampNumber(
                            solveScalarSnap(rawOff, kfSnapTargets, kfSnapThresh).value,
                            0,
                            clipSpanSec,
                          );
                          const nextOff = Number(snappedOff.toFixed(3));
                          setKeyframes((prev) =>
                            sortVideoKeyframes(
                              prev.map((item) =>
                                item.id === kf.id ? { ...item, offsetSec: nextOff } : item,
                              ),
                            ),
                          );
                          seekMonitorTo(clipStartSec + nextOff);
                        }}
                        onPointerUp={endNleDrag}
                        onLostPointerCapture={endNleDrag}
                        style={{ left: `${pct}%` }}
                        className="absolute top-1/2 z-20 flex size-5 -translate-x-1/2 -translate-y-1/2 cursor-ew-resize items-center justify-center touch-none outline-none"
                      >
                        <span
                          className={cn(
                            "block size-2.75 rotate-45 rounded-[1.5px] border transition-transform",
                            isSelected
                              ? "scale-120 border-white bg-[var(--primary)] shadow"
                              : "border-[var(--primary)] bg-[var(--surface)] hover:scale-110",
                          )}
                        />
                      </button>
                    );
                  })}
                </div>
              </div>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
