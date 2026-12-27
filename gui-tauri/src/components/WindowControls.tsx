import { Copy, Minus, Square, X } from "lucide-react";
import { useEffect, useState } from "react";
import {
  closeWindow,
  isWindowMaximized,
  minimizeWindow,
  subscribeWindowMaximized,
  toggleMaximizeWindow,
} from "@/lib/bridge";
import { isBrowser } from "es-toolkit/predicate";

/**
 * Windows 11 原生标题栏字形（系统内置 Segoe Fluent Icons，Win10 自动回退 Segoe MDL2 Assets），
 * 与系统资源管理器 / Edge / 记事本完全同源。
 */
const WIN_CAPTION_FONT = '"Segoe Fluent Icons", "Segoe MDL2 Assets"';
const GLYPH_MINIMIZE = "\uE921";
const GLYPH_MAXIMIZE = "\uE922";
const GLYPH_RESTORE = "\uE923";
const GLYPH_CLOSE = "\uE8BB";

interface WindowControlsProps {
  /** 宿主平台：windows 走系统原生 Segoe Fluent Icons，其余（Linux）走 lucide-react */
  os?: string;
}

function isWindowsHost(os?: string): boolean {
  if (os) {
    return os === "windows";
  }
  return isBrowser() && /Windows/i.test(navigator.userAgent);
}

/**
 * Windows / Linux 沉浸式无顶栏右上角三键（最小化 / 最大化还原 / 关闭）。
 */
export function WindowControls({ os }: WindowControlsProps) {
  const [maximized, setMaximized] = useState(false);
  const useWindowsFluent = isWindowsHost(os);

  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | null = null;

    void isWindowMaximized().then((value) => {
      if (active) {
        setMaximized(value);
      }
    });

    void subscribeWindowMaximized((value) => {
      if (active) {
        setMaximized(value);
      }
    }).then((fn) => {
      if (active) {
        unlisten = fn;
      } else {
        fn();
      }
    });

    return () => {
      active = false;
      unlisten?.();
    };
  }, []);

  const glyphStyle = {
    fontFamily: WIN_CAPTION_FONT,
    fontSize: "10px",
    lineHeight: 1,
    fontWeight: 400,
  } as const;

  return (
    <div
      className="flex h-full shrink-0 items-stretch select-none"
      onDoubleClick={(event) => event.stopPropagation()}
    >
      <button
        type="button"
        aria-label="最小化窗口"
        title="最小化"
        onClick={() => void minimizeWindow()}
        className="flex h-full w-[44px] items-center justify-center text-[var(--foreground)]/85 transition-colors duration-100 hover:bg-[var(--rail-hover)] hover:text-[var(--foreground)] active:bg-[var(--rail-pressed)]"
      >
        {useWindowsFluent ? (
          <span aria-hidden="true" style={glyphStyle}>
            {GLYPH_MINIMIZE}
          </span>
        ) : (
          <Minus className="h-3.5 w-3.5 stroke-[1.75]" />
        )}
      </button>

      <button
        type="button"
        aria-label={maximized ? "还原窗口" : "最大化窗口"}
        title={maximized ? "还原" : "最大化"}
        onClick={() => void toggleMaximizeWindow()}
        className="flex h-full w-[44px] items-center justify-center text-[var(--foreground)]/85 transition-colors duration-100 hover:bg-[var(--rail-hover)] hover:text-[var(--foreground)] active:bg-[var(--rail-pressed)]"
      >
        {useWindowsFluent ? (
          <span aria-hidden="true" style={glyphStyle}>
            {maximized ? GLYPH_RESTORE : GLYPH_MAXIMIZE}
          </span>
        ) : maximized ? (
          <Copy className="h-3 w-3 stroke-[1.75]" />
        ) : (
          <Square className="h-3 w-3 stroke-[1.75]" />
        )}
      </button>

      <button
        type="button"
        aria-label="关闭窗口"
        title="关闭"
        onClick={() => void closeWindow()}
        className="flex h-full w-[44px] items-center justify-center text-[var(--foreground)]/85 transition-colors duration-100 hover:bg-[#C42B1C] hover:text-white active:bg-[#B22719] active:text-white"
      >
        {useWindowsFluent ? (
          <span aria-hidden="true" style={glyphStyle}>
            {GLYPH_CLOSE}
          </span>
        ) : (
          <X className="h-3.5 w-3.5 stroke-[1.75]" />
        )}
      </button>
    </div>
  );
}
