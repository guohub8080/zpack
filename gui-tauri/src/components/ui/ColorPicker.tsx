import { Check, ChevronDown, Pipette } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/Popover";
import { isTauriRuntime, pickScreenColor } from "@/lib/bridge";
import { cn } from "@/lib/cn";
import { isBrowser, isFunction } from "es-toolkit/predicate";

/** 透明底棋盘格样式 */
const CHECKERBOARD_STYLE: React.CSSProperties = {
  backgroundImage:
    "linear-gradient(45deg, rgba(148,163,184,0.22) 25%, transparent 25%), linear-gradient(-45deg, rgba(148,163,184,0.22) 25%, transparent 25%), linear-gradient(45deg, transparent 75%, rgba(148,163,184,0.22) 75%), linear-gradient(-45deg, transparent 75%, rgba(148,163,184,0.22) 75%)",
  backgroundSize: "10px 10px",
  backgroundPosition: "0 0, 0 5px, 5px -5px, -5px 0",
};

/** 引擎内置色名 → RGB 映射（与 `rust-core/src/image/newblank.rs` 对齐） */
const NAMED_RGB_MAP: Record<string, [number, number, number]> = {
  white: [255, 255, 255],
  black: [0, 0, 0],
  red: [255, 0, 0],
  green: [0, 128, 0],
  blue: [0, 0, 255],
  yellow: [255, 255, 0],
  cyan: [0, 255, 255],
  magenta: [255, 0, 255],
  gray: [128, 128, 128],
  grey: [128, 128, 128],
  orange: [255, 165, 0],
  purple: [128, 0, 128],
  pink: [255, 192, 203],
  brown: [165, 42, 42],
};

/** 弹层内置精选色板（含证件常用底色与基础设计色） */
const PALETTE_SWATCHES: { value: string; label: string }[] = [
  { value: "", label: "透明" },
  { value: "#FFFFFF", label: "纯白" },
  { value: "#F8FAFC", label: "冷白" },
  { value: "#E2E8F0", label: "浅灰" },
  { value: "#94A3B8", label: "中灰" },
  { value: "#334155", label: "深灰" },
  { value: "#111827", label: "墨黑" },
  { value: "#000000", label: "纯黑" },
  { value: "#D92D20", label: "证件红" },
  { value: "#F97316", label: "活力橙" },
  { value: "#FACC15", label: "明黄" },
  { value: "#10B981", label: "翠绿" },
  { value: "#0EA5E9", label: "天蓝" },
  { value: "#2563EB", label: "证件蓝" },
  { value: "#6366F1", label: "靛蓝" },
  { value: "#EC4899", label: "玫红" },
];

type ColorInputFormat = "hex" | "rgb" | "hsl";

interface HsvaColor {
  hue: number;
  saturation: number;
  value: number;
  alpha: number;
}

interface RgbaColor {
  red: number;
  green: number;
  blue: number;
  alpha: number;
}

interface HslaColor {
  hue: number;
  saturation: number;
  lightness: number;
  alpha: number;
}

interface EyeDropperInstance {
  open: () => Promise<{ sRGBHex: string }>;
}

interface WindowWithEyeDropper extends Window {
  EyeDropper?: new () => EyeDropperInstance;
}

function clampUnit(num: number): number {
  return Math.max(0, Math.min(1, num));
}

function clampByte(num: number): number {
  return Math.max(0, Math.min(255, Math.round(num)));
}

function byteToHex(byte: number): string {
  return clampByte(byte).toString(16).padStart(2, "0").toUpperCase();
}

function rgbaToHsva({ red, green, blue, alpha }: RgbaColor): HsvaColor {
  const redNorm = red / 255;
  const greenNorm = green / 255;
  const blueNorm = blue / 255;
  const maxChannel = Math.max(redNorm, greenNorm, blueNorm);
  const minChannel = Math.min(redNorm, greenNorm, blueNorm);
  const delta = maxChannel - minChannel;

  let hue = 0;
  if (delta > 0) {
    if (maxChannel === redNorm) {
      hue = 60 * (((greenNorm - blueNorm) / delta) % 6);
    } else if (maxChannel === greenNorm) {
      hue = 60 * ((blueNorm - redNorm) / delta + 2);
    } else {
      hue = 60 * ((redNorm - greenNorm) / delta + 4);
    }
  }
  if (hue < 0) {
    hue += 360;
  }

  const saturation = maxChannel === 0 ? 0 : delta / maxChannel;
  return { hue, saturation, value: maxChannel, alpha: clampUnit(alpha) };
}

function hsvaToRgba({ hue, saturation, value, alpha }: HsvaColor): RgbaColor {
  const chroma = value * saturation;
  const sector = (hue % 360) / 60;
  const secondary = chroma * (1 - Math.abs((sector % 2) - 1));
  const match = value - chroma;

  let redPrime = 0;
  let greenPrime = 0;
  let bluePrime = 0;
  if (sector >= 0 && sector < 1) {
    [redPrime, greenPrime, bluePrime] = [chroma, secondary, 0];
  } else if (sector >= 1 && sector < 2) {
    [redPrime, greenPrime, bluePrime] = [secondary, chroma, 0];
  } else if (sector >= 2 && sector < 3) {
    [redPrime, greenPrime, bluePrime] = [0, chroma, secondary];
  } else if (sector >= 3 && sector < 4) {
    [redPrime, greenPrime, bluePrime] = [0, secondary, chroma];
  } else if (sector >= 4 && sector < 5) {
    [redPrime, greenPrime, bluePrime] = [secondary, 0, chroma];
  } else {
    [redPrime, greenPrime, bluePrime] = [chroma, 0, secondary];
  }

  return {
    red: clampByte((redPrime + match) * 255),
    green: clampByte((greenPrime + match) * 255),
    blue: clampByte((bluePrime + match) * 255),
    alpha: clampUnit(alpha),
  };
}

function rgbaToHsla({ red, green, blue, alpha }: RgbaColor): HslaColor {
  const redNorm = red / 255;
  const greenNorm = green / 255;
  const blueNorm = blue / 255;
  const maxChannel = Math.max(redNorm, greenNorm, blueNorm);
  const minChannel = Math.min(redNorm, greenNorm, blueNorm);
  const delta = maxChannel - minChannel;
  const lightness = (maxChannel + minChannel) / 2;

  let hue = 0;
  if (delta > 0) {
    if (maxChannel === redNorm) {
      hue = 60 * (((greenNorm - blueNorm) / delta) % 6);
    } else if (maxChannel === greenNorm) {
      hue = 60 * ((blueNorm - redNorm) / delta + 2);
    } else {
      hue = 60 * ((redNorm - greenNorm) / delta + 4);
    }
  }
  if (hue < 0) {
    hue += 360;
  }

  const saturation = delta === 0 ? 0 : delta / (1 - Math.abs(2 * lightness - 1));
  return {
    hue: Math.round(hue),
    saturation: Math.round(saturation * 100),
    lightness: Math.round(lightness * 100),
    alpha: clampUnit(alpha),
  };
}

function hslaToRgba({ hue, saturation, lightness, alpha }: HslaColor): RgbaColor {
  const satNorm = clampUnit(saturation / 100);
  const lightNorm = clampUnit(lightness / 100);
  const chroma = (1 - Math.abs(2 * lightNorm - 1)) * satNorm;
  const sector = (((hue % 360) + 360) % 360) / 60;
  const secondary = chroma * (1 - Math.abs((sector % 2) - 1));
  const match = lightNorm - chroma / 2;

  let redPrime = 0;
  let greenPrime = 0;
  let bluePrime = 0;
  if (sector < 1) {
    [redPrime, greenPrime, bluePrime] = [chroma, secondary, 0];
  } else if (sector < 2) {
    [redPrime, greenPrime, bluePrime] = [secondary, chroma, 0];
  } else if (sector < 3) {
    [redPrime, greenPrime, bluePrime] = [0, chroma, secondary];
  } else if (sector < 4) {
    [redPrime, greenPrime, bluePrime] = [0, secondary, chroma];
  } else if (sector < 5) {
    [redPrime, greenPrime, bluePrime] = [secondary, 0, chroma];
  } else {
    [redPrime, greenPrime, bluePrime] = [chroma, 0, secondary];
  }

  return {
    red: clampByte((redPrime + match) * 255),
    green: clampByte((greenPrime + match) * 255),
    blue: clampByte((bluePrime + match) * 255),
    alpha: clampUnit(alpha),
  };
}

/** 解析字符串色值（空/transparent/色名/#RRGGBB[AA]）为 RGBA */
function parseColorValue(rawValue: string): RgbaColor | null {
  const trimmed = rawValue.trim().toLowerCase();
  if (!trimmed || trimmed === "transparent") {
    return { red: 255, green: 255, blue: 255, alpha: 0 };
  }
  if (trimmed in NAMED_RGB_MAP) {
    const [red, green, blue] = NAMED_RGB_MAP[trimmed];
    return { red, green, blue, alpha: 1 };
  }
  const digits = trimmed.startsWith("#") ? trimmed.slice(1) : trimmed;
  if (/^[0-9a-f]{6}$/.test(digits)) {
    return {
      red: Number.parseInt(digits.slice(0, 2), 16),
      green: Number.parseInt(digits.slice(2, 4), 16),
      blue: Number.parseInt(digits.slice(4, 6), 16),
      alpha: 1,
    };
  }
  if (/^[0-9a-f]{8}$/.test(digits)) {
    return {
      red: Number.parseInt(digits.slice(0, 2), 16),
      green: Number.parseInt(digits.slice(2, 4), 16),
      blue: Number.parseInt(digits.slice(4, 6), 16),
      alpha: Number.parseInt(digits.slice(6, 8), 16) / 255,
    };
  }
  return null;
}

/** 将 RGBA 序列化为引擎接受的色值串（全透明 → 空串，不透明 → `#RRGGBB`，半透明 → `#RRGGBBAA`） */
function formatColorOutput(rgba: RgbaColor, supportsAlpha: boolean): string {
  const alphaByte = supportsAlpha ? clampByte(rgba.alpha * 255) : 255;
  if (supportsAlpha && alphaByte === 0) {
    return "";
  }
  const hexRgb = `#${byteToHex(rgba.red)}${byteToHex(rgba.green)}${byteToHex(rgba.blue)}`;
  return alphaByte < 255 ? `${hexRgb}${byteToHex(alphaByte)}` : hexRgb;
}

/** 判断颜色偏亮还是偏暗，用于在色块上放置高对比度勾选图标 */
function isLightColor(rgba: RgbaColor): boolean {
  const luminance = (0.299 * rgba.red + 0.587 * rgba.green + 0.114 * rgba.blue) / 255;
  return rgba.alpha < 0.45 || luminance > 0.68;
}

export interface ColorPickerProps {
  /** 当前色值（空串或 `transparent` 代表透明，否则 `#RRGGBB` / `#RRGGBBAA` / 色名） */
  value: string;
  /** 是否允许透明与 Alpha 通道 */
  supportsAlpha?: boolean;
  onChange: (value: string) => void;
  ariaLabel?: string;
  className?: string;
}

/**
 * coss ui 风格的弹层取色器（基于 `@base-ui/react/popover`）：
 * - 2D HSV 饱和度/明度画板 + 彩虹色相滑条 + 透明通道滑条（随格式自动启用/灰置）；
 * - 支持 HEX / RGB / HSL 三种数值编辑模式、Chromium 原生屏幕吸管（EyeDropper）与精选色板；
 * - 完全替代生硬的系统原生 `<input type="color">` 弹窗。
 */
export function ColorPicker({
  value,
  supportsAlpha = true,
  onChange,
  ariaLabel = "选择颜色",
  className,
}: ColorPickerProps) {
  const [open, setOpen] = useState(false);
  const [inputFormat, setInputFormat] = useState<ColorInputFormat>("hex");
  const [hexDraft, setHexDraft] = useState(value);
  const [hsva, setHsva] = useState<HsvaColor>(() => {
    const parsed = parseColorValue(value);
    if (!parsed) {
      return { hue: 217, saturation: 0.84, value: 0.92, alpha: supportsAlpha ? 0 : 1 };
    }
    const converted = rgbaToHsva(parsed);
    return {
      ...converted,
      hue: converted.saturation === 0 ? 217 : converted.hue,
      alpha: supportsAlpha ? converted.alpha : 1,
    };
  });

  const boardRef = useRef<HTMLDivElement | null>(null);
  const hueTrackRef = useRef<HTMLDivElement | null>(null);
  const alphaTrackRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    setHexDraft(value);
    const parsed = parseColorValue(value);
    if (!parsed) {
      return;
    }
    const next = rgbaToHsva(parsed);
    setHsva((prev) => ({
      hue: next.saturation > 0.001 && next.value > 0.001 ? next.hue : prev.hue,
      saturation: next.alpha === 0 ? prev.saturation : next.saturation,
      value: next.alpha === 0 ? prev.value : next.value,
      alpha: supportsAlpha ? next.alpha : 1,
    }));
  }, [value, supportsAlpha]);

  const commitHsva = useCallback(
    (next: HsvaColor) => {
      const normalized: HsvaColor = {
        hue: ((next.hue % 360) + 360) % 360,
        saturation: clampUnit(next.saturation),
        value: clampUnit(next.value),
        alpha: supportsAlpha ? clampUnit(next.alpha) : 1,
      };
      setHsva(normalized);
      const rgba = hsvaToRgba(normalized);
      const output = formatColorOutput(rgba, supportsAlpha);
      setHexDraft(output);
      onChange(output);
    },
    [onChange, supportsAlpha],
  );

  const commitRgba = useCallback(
    (nextRgba: RgbaColor) => {
      const clamped: RgbaColor = {
        red: clampByte(nextRgba.red),
        green: clampByte(nextRgba.green),
        blue: clampByte(nextRgba.blue),
        alpha: supportsAlpha ? clampUnit(nextRgba.alpha) : 1,
      };
      const nextHsva = rgbaToHsva(clamped);
      setHsva((prev) => ({
        ...nextHsva,
        hue: nextHsva.saturation > 0.001 && nextHsva.value > 0.001 ? nextHsva.hue : prev.hue,
      }));
      const output = formatColorOutput(clamped, supportsAlpha);
      setHexDraft(output);
      onChange(output);
    },
    [onChange, supportsAlpha],
  );

  const rgba = hsvaToRgba(hsva);
  const hsla = rgbaToHsla(rgba);
  const alphaPercent = Math.round((supportsAlpha ? hsva.alpha : 1) * 100);
  const isTransparent = supportsAlpha && alphaPercent === 0;
  const opaqueCss = `rgb(${rgba.red}, ${rgba.green}, ${rgba.blue})`;
  const previewCss = `rgba(${rgba.red}, ${rgba.green}, ${rgba.blue}, ${supportsAlpha ? hsva.alpha : 1})`;
  const displayLabel = isTransparent
    ? "透明"
    : value.trim() || formatColorOutput(rgba, supportsAlpha) || "#FFFFFF";

  const updateBoardFromClientPoint = (clientX: number, clientY: number) => {
    const rect = boardRef.current?.getBoundingClientRect();
    if (!rect || rect.width <= 0 || rect.height <= 0) {
      return;
    }
    const nextSaturation = clampUnit((clientX - rect.left) / rect.width);
    const nextValue = clampUnit(1 - (clientY - rect.top) / rect.height);
    const nextAlpha = supportsAlpha && hsva.alpha === 0 ? 1 : hsva.alpha;
    commitHsva({ ...hsva, saturation: nextSaturation, value: nextValue, alpha: nextAlpha });
  };

  const updateHueFromClientX = (clientX: number) => {
    const rect = hueTrackRef.current?.getBoundingClientRect();
    if (!rect || rect.width <= 0) {
      return;
    }
    const ratio = clampUnit((clientX - rect.left) / rect.width);
    const nextAlpha = supportsAlpha && hsva.alpha === 0 ? 1 : hsva.alpha;
    commitHsva({ ...hsva, hue: ratio * 360, alpha: nextAlpha });
  };

  const updateAlphaFromClientX = (clientX: number) => {
    if (!supportsAlpha) {
      return;
    }
    const rect = alphaTrackRef.current?.getBoundingClientRect();
    if (!rect || rect.width <= 0) {
      return;
    }
    const ratio = clampUnit((clientX - rect.left) / rect.width);
    commitHsva({ ...hsva, alpha: ratio });
  };

  const hasEyeDropper =
    isTauriRuntime() ||
    (isBrowser() &&
      isFunction((window as WindowWithEyeDropper).EyeDropper));

  const handleEyeDropper = async () => {
    try {
      const hex = await pickScreenColor();
      if (hex) {
        const parsed = parseColorValue(hex);
        if (parsed) {
          commitRgba({ ...parsed, alpha: 1 });
        }
      }
    } catch {
      // 用户按 Esc 取消屏幕取色
    }
  };

  const handleHexInputChange = (nextText: string) => {
    setHexDraft(nextText);
    const trimmed = nextText.trim();
    if (!trimmed) {
      if (supportsAlpha) {
        onChange("");
      }
      return;
    }
    const parsed = parseColorValue(trimmed);
    if (parsed) {
      const next = rgbaToHsva(parsed);
      setHsva((prev) => ({
        hue: next.saturation > 0.001 && next.value > 0.001 ? next.hue : prev.hue,
        saturation: next.alpha === 0 ? prev.saturation : next.saturation,
        value: next.alpha === 0 ? prev.value : next.value,
        alpha: supportsAlpha ? next.alpha : 1,
      }));
    }
    onChange(nextText);
  };

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <button
          type="button"
          aria-label={ariaLabel}
          className={cn(
            "relative inline-flex h-8.5 min-w-[152px] cursor-pointer items-center justify-between gap-2.5 rounded-lg border border-[var(--border)] bg-[var(--surface)] not-dark:bg-clip-padding px-2.5 text-[12.5px] text-[var(--foreground)] shadow-xs/5 transition-shadow outline-none before:pointer-events-none before:absolute before:inset-0 before:rounded-[7px] focus-visible:border-[var(--primary)] focus-visible:shadow-none focus-visible:ring-[3px] focus-visible:ring-[var(--ring)] dark:bg-[var(--surface-hover)]/40",
            open
              ? "border-[var(--primary)] shadow-none ring-[3px] ring-[var(--ring)]"
              : "not-dark:before:shadow-[0_1px_rgba(0,0,0,0.04)] dark:before:shadow-[0_-1px_rgba(255,255,255,0.06)]",
            className,
          )}
        >
          <span className="flex min-w-0 items-center gap-2">
            <span className="relative h-4.5 w-4.5 shrink-0 overflow-hidden rounded-[5px] bg-white dark:bg-[#2a3441]">
              <span className="absolute inset-0" style={CHECKERBOARD_STYLE} />
              <span
                className="absolute inset-0"
                style={{ backgroundColor: isTransparent ? "transparent" : previewCss }}
              />
              <span className="pointer-events-none absolute inset-0 rounded-[5px] shadow-[inset_0_0_0_1px_rgba(15,23,42,0.14)] dark:shadow-[inset_0_0_0_1px_rgba(255,255,255,0.16)]" />
            </span>
            <span className="truncate font-mono text-[12.5px] tabular-nums">{displayLabel}</span>
          </span>
          <ChevronDown
            className={cn(
              "h-3.5 w-3.5 shrink-0 text-[var(--muted-foreground)] transition-transform duration-150",
              open && "rotate-180 text-[var(--primary)]",
            )}
          />
        </button>
      </PopoverTrigger>

      <PopoverContent className="w-[274px] space-y-3 p-3 select-none">
        {/* 2D HSV 饱和度 / 明度取色画板（无半透明 border 防止背景色渗边） */}
        <div
          ref={boardRef}
          role="slider"
          tabIndex={0}
          aria-label="饱和度与明度"
          aria-valuetext={`饱和度 ${Math.round(hsva.saturation * 100)}%，明度 ${Math.round(hsva.value * 100)}%`}
          onPointerDown={(event) => {
            event.currentTarget.setPointerCapture(event.pointerId);
            updateBoardFromClientPoint(event.clientX, event.clientY);
          }}
          onPointerMove={(event) => {
            if (event.buttons === 1) {
              updateBoardFromClientPoint(event.clientX, event.clientY);
            }
          }}
          onKeyDown={(event) => {
            const step = event.shiftKey ? 0.1 : 0.02;
            if (event.key === "ArrowLeft") {
              event.preventDefault();
              commitHsva({ ...hsva, saturation: hsva.saturation - step });
            } else if (event.key === "ArrowRight") {
              event.preventDefault();
              commitHsva({ ...hsva, saturation: hsva.saturation + step });
            } else if (event.key === "ArrowUp") {
              event.preventDefault();
              commitHsva({ ...hsva, value: hsva.value + step });
            } else if (event.key === "ArrowDown") {
              event.preventDefault();
              commitHsva({ ...hsva, value: hsva.value - step });
            }
          }}
          className="relative h-[146px] w-full cursor-crosshair overflow-hidden rounded-lg focus:outline-none focus-visible:ring-2 focus-visible:ring-[var(--primary)]"
        >
          <div
            className="pointer-events-none absolute inset-0"
            style={{
              backgroundColor: `hsl(${hsva.hue}, 100%, 50%)`,
              backgroundImage:
                "linear-gradient(to top, #000, transparent), linear-gradient(to right, #fff, transparent)",
            }}
          />
          <div className="pointer-events-none absolute inset-0 rounded-lg shadow-[inset_0_0_0_1px_rgba(15,23,42,0.10)] dark:shadow-[inset_0_0_0_1px_rgba(255,255,255,0.12)]" />
          <span
            style={{
              left: `${hsva.saturation * 100}%`,
              top: `${(1 - hsva.value) * 100}%`,
            }}
            className="pointer-events-none absolute flex h-4 w-4 -translate-x-1/2 -translate-y-1/2 items-center justify-center rounded-full bg-white shadow-[0_1px_4px_rgba(0,0,0,0.42),0_0_0_1px_rgba(0,0,0,0.12)]"
          >
            <span
              style={{ backgroundColor: opaqueCss }}
              className="h-2.5 w-2.5 rounded-full"
            />
          </span>
        </div>

        {/* 吸管 + 色相 / 透明度滑条 */}
        <div className="flex items-center gap-2.5">
          {hasEyeDropper ? (
            <button
              type="button"
              onClick={() => void handleEyeDropper()}
              title="屏幕吸管取色"
              aria-label="屏幕吸管取色"
              className="flex h-8 w-8 shrink-0 cursor-pointer items-center justify-center rounded-lg border border-[var(--border)] bg-[var(--bg)] text-[var(--muted-foreground)] transition-colors hover:border-[var(--border-strong)] hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]"
            >
              <Pipette className="h-3.5 w-3.5" />
            </button>
          ) : (
            <div className="relative h-8 w-8 shrink-0 overflow-hidden rounded-lg bg-white dark:bg-[#2a3441]">
              <div className="absolute inset-0" style={CHECKERBOARD_STYLE} />
              <div
                className="absolute inset-0"
                style={{ backgroundColor: isTransparent ? "transparent" : previewCss }}
              />
              <div className="pointer-events-none absolute inset-0 rounded-lg shadow-[inset_0_0_0_1px_rgba(15,23,42,0.14)] dark:shadow-[inset_0_0_0_1px_rgba(255,255,255,0.16)]" />
            </div>
          )}

          <div className="flex-1 space-y-2.5">
            {/* 色相滑条 */}
            <div
              ref={hueTrackRef}
              role="slider"
              tabIndex={0}
              aria-label="色相"
              aria-valuemin={0}
              aria-valuemax={360}
              aria-valuenow={Math.round(hsva.hue)}
              onPointerDown={(event) => {
                event.currentTarget.setPointerCapture(event.pointerId);
                updateHueFromClientX(event.clientX);
              }}
              onPointerMove={(event) => {
                if (event.buttons === 1) {
                  updateHueFromClientX(event.clientX);
                }
              }}
              onKeyDown={(event) => {
                const delta = event.shiftKey ? 15 : 3;
                if (event.key === "ArrowLeft") {
                  event.preventDefault();
                  commitHsva({ ...hsva, hue: hsva.hue - delta });
                } else if (event.key === "ArrowRight") {
                  event.preventDefault();
                  commitHsva({ ...hsva, hue: hsva.hue + delta });
                }
              }}
              className="relative h-3 w-full cursor-pointer rounded-full focus:outline-none focus-visible:ring-2 focus-visible:ring-[var(--primary)]"
            >
              <div
                className="pointer-events-none absolute inset-0 overflow-hidden rounded-full"
                style={{
                  backgroundImage:
                    "linear-gradient(to right, #ff0000 0%, #ffff00 17%, #00ff00 33%, #00ffff 50%, #0000ff 67%, #ff00ff 83%, #ff0000 100%)",
                }}
              />
              <div className="pointer-events-none absolute inset-0 rounded-full shadow-[inset_0_0_0_1px_rgba(15,23,42,0.10)] dark:shadow-[inset_0_0_0_1px_rgba(255,255,255,0.12)]" />
              <span
                style={{ left: `${(hsva.hue / 360) * 100}%` }}
                className="pointer-events-none absolute top-1/2 flex h-4 w-4 -translate-x-1/2 -translate-y-1/2 items-center justify-center rounded-full bg-white shadow-[0_1px_3px_rgba(0,0,0,0.36),0_0_0_1px_rgba(0,0,0,0.12)]"
              >
                <span
                  style={{ backgroundColor: `hsl(${hsva.hue}, 100%, 50%)` }}
                  className="h-2.5 w-2.5 rounded-full"
                />
              </span>
            </div>

            {/* 透明度滑条 */}
            <div
              ref={alphaTrackRef}
              role="slider"
              tabIndex={supportsAlpha ? 0 : -1}
              aria-label="不透明度"
              aria-disabled={!supportsAlpha}
              aria-valuemin={0}
              aria-valuemax={100}
              aria-valuenow={alphaPercent}
              onPointerDown={(event) => {
                if (!supportsAlpha) {
                  return;
                }
                event.currentTarget.setPointerCapture(event.pointerId);
                updateAlphaFromClientX(event.clientX);
              }}
              onPointerMove={(event) => {
                if (supportsAlpha && event.buttons === 1) {
                  updateAlphaFromClientX(event.clientX);
                }
              }}
              onKeyDown={(event) => {
                if (!supportsAlpha) {
                  return;
                }
                const delta = event.shiftKey ? 0.1 : 0.02;
                if (event.key === "ArrowLeft") {
                  event.preventDefault();
                  commitHsva({ ...hsva, alpha: hsva.alpha - delta });
                } else if (event.key === "ArrowRight") {
                  event.preventDefault();
                  commitHsva({ ...hsva, alpha: hsva.alpha + delta });
                }
              }}
              className={cn(
                "relative h-3 w-full rounded-full focus:outline-none focus-visible:ring-2 focus-visible:ring-[var(--primary)]",
                supportsAlpha ? "cursor-pointer" : "cursor-not-allowed opacity-45",
              )}
            >
              <div className="pointer-events-none absolute inset-0 overflow-hidden rounded-full bg-white dark:bg-[#2a3441]">
                <div className="absolute inset-0" style={CHECKERBOARD_STYLE} />
                <div
                  className="absolute inset-0"
                  style={{
                    backgroundImage: `linear-gradient(to right, transparent, ${opaqueCss})`,
                  }}
                />
              </div>
              <div className="pointer-events-none absolute inset-0 rounded-full shadow-[inset_0_0_0_1px_rgba(15,23,42,0.10)] dark:shadow-[inset_0_0_0_1px_rgba(255,255,255,0.12)]" />
              <span
                style={{ left: `${alphaPercent}%` }}
                className="pointer-events-none absolute top-1/2 flex h-4 w-4 -translate-x-1/2 -translate-y-1/2 items-center justify-center rounded-full bg-white shadow-[0_1px_3px_rgba(0,0,0,0.36),0_0_0_1px_rgba(0,0,0,0.12)]"
              >
                <span className="relative h-2.5 w-2.5 overflow-hidden rounded-full bg-white dark:bg-[#2a3441]">
                  <span className="absolute inset-0" style={CHECKERBOARD_STYLE} />
                  <span className="absolute inset-0" style={{ backgroundColor: previewCss }} />
                </span>
              </span>
            </div>
          </div>
        </div>

        {/* HEX / RGB / HSL 模式切换与精确输入 */}
        <div className="space-y-2">
          <div className="flex items-center justify-between gap-2">
            <div className="inline-flex items-center rounded-md border border-[var(--border)] bg-[var(--bg)] p-0.5">
              {(["hex", "rgb", "hsl"] as const).map((mode) => (
                <button
                  key={mode}
                  type="button"
                  onClick={() => setInputFormat(mode)}
                  className={cn(
                    "h-5.5 cursor-pointer rounded-[4px] px-2 text-[11px] font-medium uppercase transition-colors",
                    inputFormat === mode
                      ? "bg-[var(--surface)] text-[var(--foreground)] shadow-2xs"
                      : "text-[var(--muted-foreground)] hover:text-[var(--foreground)]",
                  )}
                >
                  {mode}
                </button>
              ))}
            </div>
            <span className="font-mono text-[11px] tabular-nums text-[var(--muted-foreground)]">
              不透明度 {alphaPercent}%
            </span>
          </div>

          {inputFormat === "hex" && (
            <div className="flex items-center gap-1.5">
              <input
                type="text"
                value={hexDraft}
                onChange={(event) => handleHexInputChange(event.target.value)}
                placeholder={supportsAlpha ? "transparent 或 #RRGGBB" : "#FFFFFF"}
                aria-label="HEX 色值"
                className="h-8 min-w-0 flex-1 rounded-lg border border-[var(--border)] bg-[var(--bg)]/60 px-2.5 font-mono text-[12px] text-[var(--foreground)] placeholder:font-sans placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:bg-[var(--surface)] focus:outline-none"
              />
              {supportsAlpha && (
                <button
                  type="button"
                  onClick={() => {
                    setHexDraft("");
                    setHsva((prev) => ({ ...prev, alpha: 0 }));
                    onChange("");
                  }}
                  className={cn(
                    "h-8 shrink-0 cursor-pointer rounded-lg border px-2 text-[11.5px] transition-colors",
                    isTransparent
                      ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_11%,var(--surface))] font-medium text-[var(--primary)]"
                      : "border-[var(--border)] bg-[var(--bg)]/60 text-[var(--muted-foreground)] hover:border-[var(--border-strong)] hover:text-[var(--foreground)]",
                  )}
                >
                  透明
                </button>
              )}
            </div>
          )}

          {inputFormat === "rgb" && (
            <div className="grid grid-cols-4 gap-1.5">
              {(
                [
                  { label: "R", val: rgba.red, max: 255, apply: (num: number) => commitRgba({ ...rgba, red: num }) },
                  { label: "G", val: rgba.green, max: 255, apply: (num: number) => commitRgba({ ...rgba, green: num }) },
                  { label: "B", val: rgba.blue, max: 255, apply: (num: number) => commitRgba({ ...rgba, blue: num }) },
                  {
                    label: "A%",
                    val: alphaPercent,
                    max: 100,
                    disabled: !supportsAlpha,
                    apply: (num: number) =>
                      commitRgba({ ...rgba, alpha: Math.max(0, Math.min(100, num)) / 100 }),
                  },
                ] as const
              ).map((channel) => (
                <label key={channel.label} className="space-y-0.5 text-center">
                  <input
                    type="number"
                    min={0}
                    max={channel.max}
                    disabled={"disabled" in channel ? channel.disabled : false}
                    value={channel.val}
                    onChange={(event) => {
                      const parsed = Number.parseInt(event.target.value, 10);
                      if (Number.isFinite(parsed)) {
                        channel.apply(parsed);
                      }
                    }}
                    className="h-7.5 w-full rounded-md border border-[var(--border)] bg-[var(--bg)]/60 px-1.5 text-center font-mono text-[12px] tabular-nums text-[var(--foreground)] focus:border-[var(--primary)] focus:bg-[var(--surface)] focus:outline-none disabled:cursor-not-allowed disabled:opacity-45"
                  />
                  <span className="block text-[10px] text-[var(--muted-foreground)]">
                    {channel.label}
                  </span>
                </label>
              ))}
            </div>
          )}

          {inputFormat === "hsl" && (
            <div className="grid grid-cols-4 gap-1.5">
              {(
                [
                  {
                    label: "H°",
                    val: hsla.hue,
                    max: 360,
                    apply: (num: number) => commitRgba(hslaToRgba({ ...hsla, hue: num })),
                  },
                  {
                    label: "S%",
                    val: hsla.saturation,
                    max: 100,
                    apply: (num: number) => commitRgba(hslaToRgba({ ...hsla, saturation: num })),
                  },
                  {
                    label: "L%",
                    val: hsla.lightness,
                    max: 100,
                    apply: (num: number) => commitRgba(hslaToRgba({ ...hsla, lightness: num })),
                  },
                  {
                    label: "A%",
                    val: alphaPercent,
                    max: 100,
                    disabled: !supportsAlpha,
                    apply: (num: number) =>
                      commitRgba({ ...rgba, alpha: Math.max(0, Math.min(100, num)) / 100 }),
                  },
                ] as const
              ).map((channel) => (
                <label key={channel.label} className="space-y-0.5 text-center">
                  <input
                    type="number"
                    min={0}
                    max={channel.max}
                    disabled={"disabled" in channel ? channel.disabled : false}
                    value={channel.val}
                    onChange={(event) => {
                      const parsed = Number.parseInt(event.target.value, 10);
                      if (Number.isFinite(parsed)) {
                        channel.apply(parsed);
                      }
                    }}
                    className="h-7.5 w-full rounded-md border border-[var(--border)] bg-[var(--bg)]/60 px-1.5 text-center font-mono text-[12px] tabular-nums text-[var(--foreground)] focus:border-[var(--primary)] focus:bg-[var(--surface)] focus:outline-none disabled:cursor-not-allowed disabled:opacity-45"
                  />
                  <span className="block text-[10px] text-[var(--muted-foreground)]">
                    {channel.label}
                  </span>
                </label>
              ))}
            </div>
          )}
        </div>

        {/* 精选预设色板 */}
        <div className="border-t border-[var(--border)] pt-2.5">
          <div className="grid grid-cols-8 gap-1.5">
            {PALETTE_SWATCHES.map((swatch) => {
              const isTransSwatch = swatch.value === "";
              const disabled = isTransSwatch && !supportsAlpha;
              const swatchRgba = parseColorValue(swatch.value);
              const selected = isTransSwatch
                ? isTransparent
                : !isTransparent &&
                  formatColorOutput(rgba, supportsAlpha).toUpperCase() ===
                    swatch.value.toUpperCase();
              const lightBg = swatchRgba ? isLightColor(swatchRgba) : true;
              return (
                <button
                  key={swatch.label}
                  type="button"
                  disabled={disabled}
                  title={swatch.label}
                  aria-label={swatch.label}
                  onClick={() => {
                    if (isTransSwatch) {
                      setHexDraft("");
                      setHsva((prev) => ({ ...prev, alpha: 0 }));
                      onChange("");
                    } else if (swatchRgba) {
                      commitRgba({ ...swatchRgba, alpha: 1 });
                    }
                  }}
                  className={cn(
                    "relative flex h-6 w-full cursor-pointer items-center justify-center overflow-hidden rounded-md bg-white transition-transform duration-100 hover:scale-110 disabled:cursor-not-allowed disabled:opacity-30 disabled:hover:scale-100 dark:bg-[#2a3441]",
                    selected &&
                      "ring-2 ring-[var(--primary)] ring-offset-2 ring-offset-[var(--surface)]",
                  )}
                >
                  <span
                    className="pointer-events-none absolute inset-0"
                    style={isTransSwatch ? CHECKERBOARD_STYLE : { backgroundColor: swatch.value }}
                  />
                  <span className="pointer-events-none absolute inset-0 rounded-md shadow-[inset_0_0_0_1px_rgba(15,23,42,0.14)] dark:shadow-[inset_0_0_0_1px_rgba(255,255,255,0.16)]" />
                  {selected && (
                    <Check
                      className={cn(
                        "relative z-10 h-3 w-3 stroke-[2.8]",
                        lightBg ? "text-[#111827]" : "text-white",
                      )}
                    />
                  )}
                </button>
              );
            })}
          </div>
        </div>
      </PopoverContent>
    </Popover>
  );
}
