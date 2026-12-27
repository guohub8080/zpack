import { useEffect, useRef } from "react";
import {
  readOsClipboardImageTemp,
  saveClipboardImageTemp,
  type ClipboardImageResult,
} from "@/lib/bridge";
import { isBrowser, isNull } from "es-toolkit/predicate";

function mimeToImageExt(mime: string): string {
  const lower = mime.toLowerCase();
  if (lower.includes("jpeg") || lower.includes("jpg")) return "jpg";
  if (lower.includes("webp")) return "webp";
  if (lower.includes("bmp")) return "bmp";
  if (lower.includes("gif")) return "gif";
  return "png";
}

/** 判断当前焦点是否位于可编辑文本控件中（避免拦截输入框正常的文字粘贴） */
export function isEditableTarget(target: EventTarget | null): boolean {
  const el = target instanceof HTMLElement ? target : document.activeElement;
  if (!(el instanceof HTMLElement)) {
    return false;
  }
  return Boolean(
    el.closest(
      'textarea, [contenteditable="true"], input:not([type="button"]):not([type="submit"]):not([type="reset"]):not([type="checkbox"]):not([type="radio"]):not([type="range"]):not([type="file"]):not([type="color"])',
    ),
  );
}

/** 从浏览器 paste 事件优先提取图片二进制（毫秒级免子进程），无位图时自动回退原生系统剪贴板（兼容文件管理器复制的图片文件） */
export async function pasteImageFromClipboardEvent(
  event: ClipboardEvent,
): Promise<ClipboardImageResult | null> {
  const data = event.clipboardData;
  if (data) {
    for (const item of Array.from(data.items)) {
      if (item.kind === "file" && item.type.startsWith("image/")) {
        const blob = item.getAsFile();
        if (blob && blob.size > 0) {
          const buffer = await blob.arrayBuffer();
          return saveClipboardImageTemp(new Uint8Array(buffer), mimeToImageExt(blob.type));
        }
      }
    }
    for (const file of Array.from(data.files)) {
      if (file.type.startsWith("image/") && file.size > 0) {
        const buffer = await file.arrayBuffer();
        return saveClipboardImageTemp(new Uint8Array(buffer), mimeToImageExt(file.type));
      }
    }
  }
  return readOsClipboardImageTemp();
}

/** 点击「粘贴剪贴板图片」按钮时读取剪贴板（先尝试标准 Clipboard API，无权限或为复制文件路径时走 Tauri 原生剪贴板） */
export async function pasteImageFromClipboardButton(): Promise<ClipboardImageResult | null> {
  if (isBrowser() && navigator.clipboard?.read) {
    try {
      const items = await navigator.clipboard.read();
      for (const item of items) {
        const imageType = item.types.find((type) => type.startsWith("image/"));
        if (imageType) {
          const blob = await item.getType(imageType);
          if (blob.size > 0) {
            const buffer = await blob.arrayBuffer();
            return saveClipboardImageTemp(new Uint8Array(buffer), mimeToImageExt(imageType));
          }
        }
      }
    } catch {
      // 回退系统原生剪贴板读取
    }
  }
  return readOsClipboardImageTemp();
}

/**
 * 绑定全局 Ctrl+V / ⌘+V 剪贴板图片粘贴监听：
 * - 焦点在可编辑文本框内时放行原生文字粘贴；
 * - 优先消费浏览器 `paste` 事件二进制图片；若 WebView 未触发 `paste`（如系统文件管理器复制了图片文件或焦点在空白处），
 *   则在 45ms 后自动回退调用 Tauri 原生剪贴板读取，且保证单次按键绝不重复触发。
 */
export function useClipboardImagePaste(
  enabled: boolean,
  onImage: (result: ClipboardImageResult) => void | Promise<void>,
  onEmpty?: () => void,
) {
  const onImageRef = useRef(onImage);
  onImageRef.current = onImage;
  const onEmptyRef = useRef(onEmpty);
  onEmptyRef.current = onEmpty;

  useEffect(() => {
    if (!enabled) {
      return;
    }
    let lastPasteAt = 0;
    let fallbackTimer: number | null = null;
    let busy = false;

    const deliver = async (loader: () => Promise<ClipboardImageResult | null>) => {
      if (busy) {
        return;
      }
      busy = true;
      try {
        const result = await loader();
        if (result) {
          await onImageRef.current(result);
        } else {
          onEmptyRef.current?.();
        }
      } finally {
        busy = false;
      }
    };

    const handlePaste = (event: ClipboardEvent) => {
      if (isEditableTarget(event.target)) {
        return;
      }
      lastPasteAt = Date.now();
      if (!isNull(fallbackTimer)) {
        window.clearTimeout(fallbackTimer);
        fallbackTimer = null;
      }
      event.preventDefault();
      void deliver(() => pasteImageFromClipboardEvent(event));
    };

    const handleKeyDown = (event: KeyboardEvent) => {
      if (
        !(event.ctrlKey || event.metaKey) ||
        event.altKey ||
        event.shiftKey ||
        event.key.toLowerCase() !== "v"
      ) {
        return;
      }
      if (isEditableTarget(event.target)) {
        return;
      }
      const pressedAt = Date.now();
      if (!isNull(fallbackTimer)) {
        window.clearTimeout(fallbackTimer);
      }
      fallbackTimer = window.setTimeout(() => {
        fallbackTimer = null;
        if (lastPasteAt >= pressedAt - 20) {
          return;
        }
        void deliver(() => pasteImageFromClipboardButton());
      }, 45);
    };

    window.addEventListener("paste", handlePaste);
    window.addEventListener("keydown", handleKeyDown);
    return () => {
      window.removeEventListener("paste", handlePaste);
      window.removeEventListener("keydown", handleKeyDown);
      if (!isNull(fallbackTimer)) {
        window.clearTimeout(fallbackTimer);
      }
    };
  }, [enabled]);
}
