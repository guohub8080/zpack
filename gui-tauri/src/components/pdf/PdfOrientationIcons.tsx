import { cn } from "@/lib/cn";
import { orientationTooltip, type PdfOrientation } from "@/lib/pdfSpec";

/** 四个合法方向顺序（严禁出现 270） */
export const PDF_ORIENTATIONS: PdfOrientation[] = [0, -90, 90, 180];

interface OrientationAIconProps {
  orientation: PdfOrientation;
  className?: string;
  strokeWidth?: number;
}

/**
 * 方向指示小图标：用几何字母「A」表达正向 / 向左 / 向右 / 上下倒立，
 * 不含任何「90 / 180 / 270」文字，在 11px 徽标到 16px 工具栏按钮尺寸下均清晰锐利。
 */
export function OrientationAIcon({
  orientation,
  className,
  strokeWidth = 1.75,
}: OrientationAIconProps) {
  return (
    <svg
      viewBox="0 0 16 16"
      fill="none"
      aria-hidden="true"
      className={cn("shrink-0", className)}
    >
      <g transform={orientation !== 0 ? `rotate(${orientation} 8 8)` : undefined}>
        <path
          d="M 4.1 12.6 L 8 3.2 L 11.9 12.6"
          stroke="currentColor"
          strokeWidth={strokeWidth}
          strokeLinecap="round"
          strokeLinejoin="round"
        />
        <path
          d="M 5.45 9.8 L 10.55 9.8"
          stroke="currentColor"
          strokeWidth={strokeWidth}
          strokeLinecap="round"
        />
      </g>
    </svg>
  );
}

interface MirrorRIconProps {
  mirrored?: boolean;
  className?: string;
  strokeWidth?: number;
}

/**
 * 左右镜像指示小图标：用非对称几何字母「R」（正常）与「Я」（左右镜像）表达镜像状态，
 * 与 OrientationAIcon 保持完全一致的字高、基线与笔画粗细。
 */
export function MirrorRIcon({
  mirrored = false,
  className,
  strokeWidth = 1.75,
}: MirrorRIconProps) {
  return (
    <svg
      viewBox="0 0 16 16"
      fill="none"
      aria-hidden="true"
      className={cn("shrink-0", className)}
    >
      <g transform={mirrored ? "translate(16 0) scale(-1 1)" : undefined}>
        <path
          d="M 4.6 12.6 V 3.4 H 8.4 C 10.25 3.4 11.35 4.45 11.35 5.95 C 11.35 7.45 10.25 8.45 8.4 8.45 H 4.6"
          stroke="currentColor"
          strokeWidth={strokeWidth}
          strokeLinecap="round"
          strokeLinejoin="round"
        />
        <path
          d="M 8.15 8.45 L 11.4 12.6"
          stroke="currentColor"
          strokeWidth={strokeWidth}
          strokeLinecap="round"
          strokeLinejoin="round"
        />
      </g>
    </svg>
  );
}

interface OrientationControlBarProps {
  /** 当前目标页的统一方向；多页状态不一致时传 `"mixed"` */
  orientation: PdfOrientation | "mixed";
  /** 当前目标页的统一左右镜像状态；多页状态不一致时传 `"mixed"` */
  mirrored: boolean | "mixed";
  onSelectOrientation: (orientation: PdfOrientation) => void;
  onSelectMirrored: (mirrored: boolean) => void;
  size?: "sm" | "md";
}

/**
 * 紧凑图标式「方向（A 四态）+ 左右镜像（R / Я 两态）」选择器：
 * 纯图标零数字文字；默认态（正向 / 无镜像）以柔和浮起态表示，非默认编辑态以主色高亮。
 */
export function OrientationControlBar({
  orientation,
  mirrored,
  onSelectOrientation,
  onSelectMirrored,
  size = "md",
}: OrientationControlBarProps) {
  const buttonBox = size === "sm" ? "h-6 w-6" : "h-7 w-7";
  const iconBox = size === "sm" ? "h-3.5 w-3.5" : "h-4 w-4";

  return (
    <div className="inline-flex items-center gap-2">
      {/* A 四向：正向 / 左 / 右 / 倒立 */}
      <div
        role="group"
        aria-label="页面方向"
        className="inline-flex items-center gap-0.5 rounded-lg border border-[var(--border)] bg-[var(--surface-hover)]/75 p-0.5"
      >
        {PDF_ORIENTATIONS.map((item) => {
          const active = orientation === item;
          const isEdited = item !== 0;
          const label = orientationTooltip(item);
          return (
            <button
              key={item}
              type="button"
              title={label}
              aria-label={label}
              aria-pressed={active}
              onClick={() => onSelectOrientation(item)}
              className={cn(
                "flex items-center justify-center rounded-md transition-all duration-120 active:translate-y-[0.5px]",
                buttonBox,
                active
                  ? isEdited
                    ? "bg-[var(--primary)] text-white shadow-[0_1px_3px_rgba(55,109,181,0.3)]"
                    : "bg-[var(--surface)] text-[var(--foreground)] shadow-[0_1px_2px_rgba(15,23,42,0.08)]"
                  : "text-[var(--muted-foreground)] hover:bg-[var(--surface)]/80 hover:text-[var(--foreground)]",
              )}
            >
              <OrientationAIcon orientation={item} className={iconBox} />
            </button>
          );
        })}
      </div>

      {/* R 两态：无镜像 / 左右镜像 */}
      <div
        role="group"
        aria-label="左右镜像"
        className="inline-flex items-center gap-0.5 rounded-lg border border-[var(--border)] bg-[var(--surface-hover)]/75 p-0.5"
      >
        {(
          [
            { value: false, label: "无镜像" },
            { value: true, label: "左右镜像" },
          ] as const
        ).map((option) => {
          const active = mirrored === option.value;
          return (
            <button
              key={String(option.value)}
              type="button"
              title={option.label}
              aria-label={option.label}
              aria-pressed={active}
              onClick={() => onSelectMirrored(option.value)}
              className={cn(
                "flex items-center justify-center rounded-md transition-all duration-120 active:translate-y-[0.5px]",
                buttonBox,
                active
                  ? option.value
                    ? "bg-[var(--primary)] text-white shadow-[0_1px_3px_rgba(55,109,181,0.3)]"
                    : "bg-[var(--surface)] text-[var(--foreground)] shadow-[0_1px_2px_rgba(15,23,42,0.08)]"
                  : "text-[var(--muted-foreground)] hover:bg-[var(--surface)]/80 hover:text-[var(--foreground)]",
              )}
            >
              <MirrorRIcon mirrored={option.value} className={iconBox} />
            </button>
          );
        })}
      </div>
    </div>
  );
}
