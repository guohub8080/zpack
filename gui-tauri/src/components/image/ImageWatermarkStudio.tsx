import { FolderOpen, ImagePlus, Stamp, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { ImagePreviewEffect } from "@/components/image/ImageToolPanels";
import { Button } from "@/components/ui/Button";
import { SurfaceCard } from "@/components/ui/Card";
import { ColorPicker } from "@/components/ui/ColorPicker";
import { NumberField } from "@/components/ui/NumberField";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { OutputDirField } from "@/components/ui/SettingRow";
import { Slider } from "@/components/ui/Slider";
import { useApp, type ImageStudioEntry } from "@/context/AppContext";
import {
  computeBatchSuffixedOutputs,
  createTransientPngBeside,
  pickFiles,
  readImagePreviewBytes,
  registerNativeDropZone,
  resolveParentDir,
} from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { displayLeafName } from "@/lib/format";
import {
  detectPreviewMime,
  extractFileExtension,
  IMAGE_DIALOG_FILTERS,
  type WatermarkPosition,
} from "@/lib/mediaSpec";
import { clampNumber } from "@/lib/timelineSpec";
import { renderTextWatermarkPng } from "@/lib/watermarkCanvas";
import { isNull } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

export interface ImageWatermarkStudioProps {
  entries: ImageStudioEntry[];
  outDirOverride: string;
  defaultParentDir: string;
  onChangeOutDir: (dir: string) => void;
  onPickOutDir: () => void;
  onChangePreviewEffect?: (effect: ImagePreviewEffect | null) => void;
}

// 图片水印位置 8 宫格排列（2 行 × 4 列，与引擎 anchor_coords / tile 一一对应）
const IMAGE_WATERMARK_POSITIONS: { value: WatermarkPosition; label: string }[] = [
  { value: "top-left", label: "左上角" },
  { value: "top-center", label: "顶居中" },
  { value: "top-right", label: "右上角" },
  { value: "center", label: "居中" },
  { value: "bottom-left", label: "左下角" },
  { value: "bottom-center", label: "底居中" },
  { value: "bottom-right", label: "右下角" },
  { value: "tile", label: "全图平铺" },
];

// 支持作为水印 Logo 拖入的图片扩展名
const LOGO_IMAGE_EXTENSIONS = new Set([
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

function safeWatermarkOutputExt(path: string): string {
  const ext = extractFileExtension(path).toLowerCase();
  if ([".png", ".jpg", ".jpeg", ".webp", ".bmp", ".tiff", ".gif"].includes(ext)) {
    return ext;
  }
  return ".png";
}

/**
 * 图片水印配置面板：
 * - 实时水印叠加直接复用页面顶部的标准原图预览框（ImagePreviewBox），页面仅保留唯一一张预览图；
 * - 图片 / Logo 模式内置专属原生拖放区域，直接拖图到 Logo 框即可载入或替换水印，不误加入待处理图片列表；
 * - 水印大小、不透明度、斜铺角度各占独立清晰行，滑杆与 NumberField 联动。
 */
export function ImageWatermarkStudio({
  entries,
  outDirOverride,
  defaultParentDir,
  onChangeOutDir,
  onPickOutDir,
  onChangePreviewEffect,
}: ImageWatermarkStudioProps) {
  const { launchTask, pushToast } = useApp();

  const [wmType, setWmType] = useState<"text" | "image">("text");
  const [wmText, setWmText] = useState("仅供审核使用");
  const [wmColor, setWmColor] = useState("#FFFFFF");
  const [wmImagePath, setWmImagePath] = useState("");
  const [wmPos, setWmPos] = useState<WatermarkPosition>("bottom-right");
  const [wmScale, setWmScale] = useState(22);
  const [wmOpacity, setWmOpacity] = useState(60);
  const [wmAngle, setWmAngle] = useState(-20);
  const [submitting, setSubmitting] = useState(false);

  const [wmPreviewUrl, setWmPreviewUrl] = useState<string | null>(null);
  const [wmNaturalDims, setWmNaturalDims] = useState<{ width: number; height: number } | null>(
    null,
  );
  const [logoDropHovering, setLogoDropHovering] = useState(false);

  const logoDropZoneRef = useRef<HTMLDivElement | null>(null);

  // 注册水印 Logo 局部原生拖放区：拖到此框内直接设为 Logo，不干扰整窗批量添加图片
  useEffect(() => {
    if (wmType !== "image") {
      setLogoDropHovering(false);
      return;
    }
    return registerNativeDropZone({
      id: "image-watermark-logo-zone",
      getRect: () => defaultTo(logoDropZoneRef.current?.getBoundingClientRect(), null),
      onHoverChange: setLogoDropHovering,
      onDrop: (paths) => {
        const picked = paths.find((rawPath) =>
          LOGO_IMAGE_EXTENSIONS.has(extractFileExtension(rawPath).toLowerCase()),
        );
        if (!picked) {
          pushToast("warning", "请拖入 PNG / JPG / WebP 等图片文件作为水印 Logo");
          return;
        }
        setWmImagePath(picked);
      },
    });
  }, [wmType, pushToast]);

  // 实时生成文字水印 PNG 或加载 Logo 图片内存预览
  useEffect(() => {
    let cancelled = false;
    let createdUrl: string | null = null;

    if (wmType === "image") {
      if (!wmImagePath) {
        setWmPreviewUrl(null);
        setWmNaturalDims(null);
        return;
      }
      void readImagePreviewBytes(wmImagePath)
        .then((bytes) => {
          if (cancelled) return;
          const mime = detectPreviewMime(bytes);
          if (mime && bytes.length > 0) {
            const copy = new Uint8Array(bytes.byteLength);
            copy.set(bytes);
            createdUrl = URL.createObjectURL(new Blob([copy], { type: mime }));
            setWmPreviewUrl(createdUrl);
          } else {
            setWmPreviewUrl(null);
            setWmNaturalDims(null);
          }
        })
        .catch(() => {
          if (!cancelled) {
            setWmPreviewUrl(null);
            setWmNaturalDims(null);
          }
        });
      return () => {
        cancelled = true;
        if (createdUrl) URL.revokeObjectURL(createdUrl);
      };
    }

    const trimmed = wmText.trim();
    if (!trimmed) {
      setWmPreviewUrl(null);
      setWmNaturalDims(null);
      return;
    }
    const effectiveAngle = wmPos === "tile" ? wmAngle : 0;
    const timer = window.setTimeout(() => {
      void renderTextWatermarkPng({
        text: trimmed,
        fontSizePx: 46,
        color: wmColor,
        angleDeg: effectiveAngle,
      })
        .then((bytes) => {
          if (cancelled) return;
          const copy = new Uint8Array(bytes.byteLength);
          copy.set(bytes);
          createdUrl = URL.createObjectURL(new Blob([copy], { type: "image/png" }));
          setWmPreviewUrl(createdUrl);
        })
        .catch(() => {
          if (!cancelled) setWmPreviewUrl(null);
        });
    }, 80);

    return () => {
      cancelled = true;
      window.clearTimeout(timer);
      if (createdUrl) URL.revokeObjectURL(createdUrl);
    };
  }, [wmType, wmText, wmColor, wmImagePath, wmPos, wmAngle]);

  // 探测当前水印图片/渲染 PNG 的真实宽高，用于 1:1 匹配引擎比例计算
  useEffect(() => {
    if (!wmPreviewUrl) {
      setWmNaturalDims(null);
      return;
    }
    let cancelled = false;
    const probeImg = new Image();
    probeImg.onload = () => {
      if (!cancelled && probeImg.naturalWidth > 0 && probeImg.naturalHeight > 0) {
        setWmNaturalDims({ width: probeImg.naturalWidth, height: probeImg.naturalHeight });
      }
    };
    probeImg.src = wmPreviewUrl;
    return () => {
      cancelled = true;
    };
  }, [wmPreviewUrl]);

  const wmNaturalW = defaultTo(wmNaturalDims?.width, 0);
  const wmNaturalH = defaultTo(wmNaturalDims?.height, 0);

  // 将水印叠加态实时同步给顶部唯一 ImagePreviewBox（全部依赖均为原始值，避免循环重渲染）
  useEffect(() => {
    if (!onChangePreviewEffect) {
      return;
    }
    if (!wmPreviewUrl || wmNaturalW <= 0 || wmNaturalH <= 0) {
      onChangePreviewEffect(null);
      return;
    }
    onChangePreviewEffect({
      watermark: {
        overlayUrl: wmPreviewUrl,
        overlayWidth: wmNaturalW,
        overlayHeight: wmNaturalH,
        position: wmPos,
        scalePct: wmScale,
        opacityPct: wmOpacity,
      },
    });
  }, [onChangePreviewEffect, wmPreviewUrl, wmNaturalW, wmNaturalH, wmPos, wmScale, wmOpacity]);

  useEffect(() => {
    return () => {
      onChangePreviewEffect?.(null);
    };
  }, [onChangePreviewEffect]);

  const handlePickLogoImage = async () => {
    const picked = await pickFiles({
      title: "选择水印图片 / Logo",
      multiple: false,
      directory: false,
      filters: IMAGE_DIALOG_FILTERS,
    });
    if (picked[0]) {
      setWmImagePath(picked[0]);
    }
  };

  const hasValidWatermark =
    wmType === "text" ? wmText.trim().length > 0 : wmImagePath.trim().length > 0;

  const handleRunWatermark = async () => {
    if (entries.length === 0 || !hasValidWatermark) {
      return;
    }
    setSubmitting(true);
    try {
      const sources = entries.map((entry) => entry.path);
      const suffixes = sources.map((srcPath) => `-watermark${safeWatermarkOutputExt(srcPath)}`);
      const outputs = await computeBatchSuffixedOutputs(sources, suffixes, outDirOverride);
      if (outputs.length !== sources.length) {
        pushToast("error", "无法推导输出路径");
        return;
      }

      let renderedPngBytes: Uint8Array | null = null;
      if (wmType === "text") {
        renderedPngBytes = await renderTextWatermarkPng({
          text: wmText,
          fontSizePx: 46,
          color: wmColor,
          angleDeg: wmPos === "tile" ? wmAngle : 0,
        });
      }

      for (let idx = 0; idx < sources.length; idx += 1) {
        const src = sources[idx];
        const out = outputs[idx];
        if (!out) continue;
        const folder = await resolveParentDir(out);
        const cleanupFiles: string[] = [];
        let overlayPath = wmImagePath;
        if (wmType === "text" && renderedPngBytes) {
          overlayPath = await createTransientPngBeside(out, renderedPngBytes);
          cleanupFiles.push(overlayPath);
        }
        await launchTask({
          title: displayLeafName(src),
          verb: "添加水印",
          summarizeKind: "image-studio",
          args: [
            "image",
            "watermark",
            src,
            out,
            "--image",
            overlayPath,
            "--position",
            wmPos,
            "--opacity",
            String(wmOpacity),
            "--scale",
            String(wmScale),
          ],
          workingDir: folder,
          folder,
          product: out,
          cleanupFiles,
        });
      }
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="space-y-4">
      {/* 水印参数配置卡（左列紧凑 76px，每个滑杆独立成行不挤压） */}
      <SurfaceCard className="divide-y divide-[var(--border)]/80 overflow-hidden">
        <div className="flex flex-col gap-2 px-4 py-3 sm:flex-row sm:items-center sm:gap-3">
          <div className="shrink-0 text-[13px] font-medium text-[var(--foreground)] sm:w-[76px]">
            水印类型
          </div>
          <div className="min-w-0 flex-1">
            <SegmentedControl<"text" | "image">
              ariaLabel="水印来源"
              value={wmType}
              options={[
                { value: "text", label: "文字水印" },
                { value: "image", label: "图片 / Logo" },
              ]}
              onChange={setWmType}
            />
          </div>
        </div>

        {wmType === "text" ? (
          <div className="flex flex-col gap-2 px-4 py-3 sm:flex-row sm:items-center sm:gap-3">
            <div className="shrink-0 text-[13px] font-medium text-[var(--foreground)] sm:w-[76px]">
              水印文字
            </div>
            <div className="flex min-w-0 flex-1 flex-wrap items-center gap-2.5">
              <input
                type="text"
                value={wmText}
                onChange={(event) => setWmText(event.target.value)}
                placeholder="输入水印文字"
                className="h-8.5 min-w-[180px] flex-1 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 text-[13px] text-[var(--foreground)] outline-none placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)]"
              />
              <ColorPicker
                value={wmColor}
                supportsAlpha={false}
                ariaLabel="水印文字颜色"
                onChange={setWmColor}
              />
            </div>
          </div>
        ) : (
          <div className="flex flex-col gap-2 px-4 py-3 sm:flex-row sm:items-center sm:gap-3">
            <div className="shrink-0 text-[13px] font-medium text-[var(--foreground)] sm:w-[76px]">
              水印图片
            </div>
            <div className="min-w-0 flex-1">
              <div
                ref={logoDropZoneRef}
                onClick={() => {
                  if (!wmImagePath) {
                    void handlePickLogoImage();
                  }
                }}
                className={cn(
                  "flex items-center justify-between gap-3 rounded-lg border border-dashed px-3 py-2 transition-colors",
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
                      ? wmImagePath
                        ? "松开替换为新 Logo"
                        : "松开设为水印 Logo"
                      : wmImagePath
                        ? displayLeafName(wmImagePath)
                        : "拖入 Logo 图片到此处，或点击选择（推荐透明 PNG）"}
                  </span>
                </div>
                <div className="flex shrink-0 items-center gap-1.5">
                  <Button
                    variant="outline"
                    size="sm"
                    onClick={(event) => {
                      event.stopPropagation();
                      void handlePickLogoImage();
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
            </div>
          </div>
        )}

        <div className="flex flex-col gap-2 px-4 py-3 sm:flex-row sm:items-start sm:gap-3">
          <div className="shrink-0 text-[13px] font-medium text-[var(--foreground)] sm:w-[76px] sm:pt-1.5">
            摆放位置
          </div>
          <div className="grid min-w-0 flex-1 grid-cols-2 gap-1.5 sm:grid-cols-4">
            {IMAGE_WATERMARK_POSITIONS.map((item) => {
              const active = wmPos === item.value;
              return (
                <button
                  key={item.value}
                  type="button"
                  onClick={() => setWmPos(item.value)}
                  className={cn(
                    "h-8 cursor-pointer rounded-lg border px-2 text-[12px] transition-colors",
                    active
                      ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] font-medium text-[var(--primary)]"
                      : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:border-[var(--border-strong)] hover:text-[var(--foreground)]",
                  )}
                >
                  {item.label}
                </button>
              );
            })}
          </div>
        </div>

        <div className="flex flex-col gap-2 px-4 py-3 sm:flex-row sm:items-center sm:gap-3">
          <div className="shrink-0 text-[13px] font-medium text-[var(--foreground)] sm:w-[76px]">
            水印大小
          </div>
          <div className="flex min-w-0 flex-1 flex-wrap items-center gap-3">
            <Slider
              value={clampNumber(wmScale, 5, 60)}
              min={5}
              max={60}
              step={1}
              ariaLabel="水印大小比例"
              onChange={setWmScale}
              className="min-w-[140px] flex-1"
            />
            <div className="inline-flex items-center gap-1.5">
              <NumberField
                value={wmScale}
                onValueChange={(val) => {
                  if (!isNull(val) && Number.isFinite(val)) {
                    setWmScale(clampNumber(Math.round(val), 5, 100));
                  }
                }}
                min={5}
                max={100}
                step={1}
                ariaLabel="水印大小百分比"
                className="w-[104px]"
              />
              <span className="text-[12px] text-[var(--muted-foreground)]">%</span>
            </div>
          </div>
        </div>

        <div className="flex flex-col gap-2 px-4 py-3 sm:flex-row sm:items-center sm:gap-3">
          <div className="shrink-0 text-[13px] font-medium text-[var(--foreground)] sm:w-[76px]">
            不透明度
          </div>
          <div className="flex min-w-0 flex-1 flex-wrap items-center gap-3">
            <Slider
              value={wmOpacity}
              min={10}
              max={100}
              step={1}
              ariaLabel="水印不透明度"
              onChange={setWmOpacity}
              className="min-w-[140px] flex-1"
            />
            <div className="inline-flex items-center gap-1.5">
              <NumberField
                value={wmOpacity}
                onValueChange={(val) => {
                  if (!isNull(val) && Number.isFinite(val)) {
                    setWmOpacity(clampNumber(Math.round(val), 1, 100));
                  }
                }}
                min={1}
                max={100}
                step={1}
                ariaLabel="水印不透明度数值"
                className="w-[104px]"
              />
              <span className="text-[12px] text-[var(--muted-foreground)]">%</span>
            </div>
          </div>
        </div>

        {wmType === "text" && wmPos === "tile" && (
          <div className="flex flex-col gap-2 px-4 py-3 sm:flex-row sm:items-center sm:gap-3">
            <div className="shrink-0 text-[13px] font-medium text-[var(--foreground)] sm:w-[76px]">
              斜铺角度
            </div>
            <div className="flex min-w-0 flex-1 flex-wrap items-center gap-3">
              <Slider
                value={wmAngle}
                min={-45}
                max={45}
                step={5}
                ariaLabel="斜铺倾斜角度"
                onChange={setWmAngle}
                className="min-w-[140px] flex-1"
              />
              <div className="inline-flex items-center gap-1.5">
                <NumberField
                  value={wmAngle}
                  onValueChange={(val) => {
                    if (!isNull(val) && Number.isFinite(val)) {
                      setWmAngle(clampNumber(Math.round(val), -45, 45));
                    }
                  }}
                  min={-45}
                  max={45}
                  step={5}
                  smallStep={1}
                  ariaLabel="斜铺角度数值"
                  className="w-[104px]"
                />
                <span className="text-[12px] text-[var(--muted-foreground)]">°</span>
              </div>
            </div>
          </div>
        )}

        <div className="flex flex-col gap-2 px-4 py-3 sm:flex-row sm:items-start sm:gap-3">
          <div className="shrink-0 text-[13px] font-medium text-[var(--foreground)] sm:w-[76px] sm:pt-1.5">
            输出位置
          </div>
          <div className="min-w-0 flex-1">
            <OutputDirField
              value={outDirOverride}
              onChange={onChangeOutDir}
              onPickDir={onPickOutDir}
              defaultDir={defaultParentDir}
            />
          </div>
        </div>
      </SurfaceCard>

      <div>
        <Button
          variant="primary"
          size="lg"
          disabled={submitting || entries.length === 0 || !hasValidWatermark}
          onClick={() => void handleRunWatermark()}
        >
          <Stamp className="size-4" />
          为 {entries.length} 张图片加水印
        </Button>
      </div>
    </div>
  );
}
