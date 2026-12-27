import {
  getDocument,
  GlobalWorkerOptions,
  PDFDataRangeTransport,
  PDFWorker,
  VerbosityLevel,
  type PDFDocumentProxy,
  type RenderTask,
} from "pdfjs-dist";
import PdfClassicWorker from "@/lib/pdfWorkerEntry?worker";
import pdfWorkerUrl from "@/lib/pdfWorkerEntry?worker&url";
import { closePdfStream, isTauriRuntime, openPdfStream, readPdfRange } from "@/lib/bridge";
import { isFunction } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

GlobalWorkerOptions.workerSrc = pdfWorkerUrl;

/** 单次按需读取块大小：128 KiB（大 PDF 仅拉取目录与当前可视页字节，绝不整文件读入） */
const RANGE_CHUNK_BYTES = 128 * 1024;

/** 并发渲染上限：避免百页文档同时占满 Worker 与 GPU 内存 */
const MAX_CONCURRENT_RENDERS = 2;

let activeRenderCount = 0;
const pendingRenderQueue: Array<() => void> = [];

function acquireRenderSlot(signal?: AbortSignal): Promise<void> {
  if (signal?.aborted) {
    return Promise.reject(new DOMException("Aborted", "AbortError"));
  }
  if (activeRenderCount < MAX_CONCURRENT_RENDERS) {
    activeRenderCount += 1;
    return Promise.resolve();
  }
  return new Promise<void>((resolve, reject) => {
    const start = () => {
      signal?.removeEventListener("abort", onAbort);
      if (signal?.aborted) {
        reject(new DOMException("Aborted", "AbortError"));
        return;
      }
      activeRenderCount += 1;
      resolve();
    };
    const onAbort = () => {
      const idx = pendingRenderQueue.indexOf(start);
      if (idx >= 0) {
        pendingRenderQueue.splice(idx, 1);
      }
      reject(new DOMException("Aborted", "AbortError"));
    };
    signal?.addEventListener("abort", onAbort, { once: true });
    pendingRenderQueue.push(start);
  });
}

function releaseRenderSlot(): void {
  activeRenderCount = Math.max(0, activeRenderCount - 1);
  const next = pendingRenderQueue.shift();
  if (next) {
    next();
  }
}

/**
 * 基于 Tauri 2 原始二进制 IPC 的零落盘 PDF Range 传输层：
 * 直接按字节偏移读取源 PDF，不写任何临时文件、不经过 Base64 编码。
 */
class TauriPdfRangeTransport extends PDFDataRangeTransport {
  private aborted = false;

  constructor(
    private readonly handle: string,
    length: number,
  ) {
    super(length, null);
  }

  override requestDataRange(begin: number, end: number): void {
    if (this.aborted) {
      return;
    }
    const requestedLength = Math.max(0, end - begin);
    void readPdfRange(this.handle, begin, requestedLength)
      .then((chunk) => {
        if (!this.aborted) {
          this.onDataRange(begin, chunk);
        }
      })
      .catch(() => {
        if (!this.aborted) {
          this.onDataRange(begin, null);
        }
      });
  }

  override abort(): void {
    this.aborted = true;
  }
}

export interface PdfPreviewSession {
  doc: PDFDocumentProxy;
  destroy: () => Promise<void>;
}

function resolveAssetUrl(pathname: string): string {
  return new URL(pathname, window.location.origin).href;
}

/**
 * 打开一份纯内存 PDF.js 预览会话：
 * - 零落盘、不锁文件（Windows 共享只读分块读取）；
 * - `disableAutoFetch: true` 保证大文档按需只读可视页；
 * - 调用方卸载或切换文档时必须调用 `destroy()` 释放 Worker 与句柄。
 */
export async function openPdfPreviewSession(
  path: string,
  password = "",
): Promise<PdfPreviewSession | null> {
  if (!isTauriRuntime() || !path) {
    return null;
  }
  const streamInfo = await openPdfStream(path);
  if (streamInfo.size === 0) {
    await closePdfStream(streamInfo.handle);
    return null;
  }
  const transport = new TauriPdfRangeTransport(streamInfo.handle, streamInfo.size);
  let rawWorker: Worker | null = null;
  let dedicatedPdfWorker: PDFWorker | null = null;
  if (isFunction(Worker)) {
    try {
      rawWorker = new PdfClassicWorker();
      dedicatedPdfWorker = PDFWorker.create({ port: rawWorker });
    } catch {
      rawWorker?.terminate();
      rawWorker = null;
      dedicatedPdfWorker = null;
    }
  }
  const loadingTask = getDocument({
    range: transport,
    rangeChunkSize: RANGE_CHUNK_BYTES,
    password: password || undefined,
    worker: defaultTo(dedicatedPdfWorker, undefined),
    disableAutoFetch: true,
    disableStream: true,
    disableWorkerRendering: true,
    cMapUrl: resolveAssetUrl("/pdfjs-cmaps/"),
    cMapPacked: true,
    standardFontDataUrl: resolveAssetUrl("/pdfjs-standard-fonts/"),
    wasmUrl: resolveAssetUrl("/pdfjs-wasm/"),
    useSystemFonts: true,
    verbosity: VerbosityLevel.ERRORS,
  });

  let destroyed = false;
  const destroy = async () => {
    if (destroyed) {
      return;
    }
    destroyed = true;
    transport.abort();
    try {
      await loadingTask.destroy();
    } catch {
      // 忽略销毁期竞态
    }
    try {
      dedicatedPdfWorker?.destroy();
    } catch {
      // 忽略 Worker 销毁异常
    }
    rawWorker?.terminate();
    await closePdfStream(streamInfo.handle);
  };

  try {
    const doc = await loadingTask.promise;
    return { doc, destroy };
  } catch (error) {
    await destroy();
    throw error;
  }
}

/**
 * 将 PDF 单页直接绘制到内存 `<canvas>`（全程不落盘、不转图片文件）：
 * - 按 HiDPI 设备像素比锐利输出；
 * - 目标 canvas 已有画面时默认先绘入内存离屏 canvas 再原子拷贝，拖动缩略图滑块无闪烁；
 * - 支持 `AbortSignal` 随时中断离屏任务；
 * - 绘制完立即 `page.cleanup()` 归还临时解码缓冲。
 */
export async function renderPdfPageToCanvas(options: {
  doc: PDFDocumentProxy;
  pageNumber: number;
  canvas: HTMLCanvasElement;
  maxCssWidth: number;
  maxCssHeight: number;
  extraRotation?: number;
  mirrorHorizontal?: boolean;
  applyCssSize?: boolean;
  signal?: AbortSignal;
}): Promise<boolean> {
  const {
    doc,
    pageNumber,
    canvas,
    maxCssWidth,
    maxCssHeight,
    extraRotation = 0,
    mirrorHorizontal = false,
    applyCssSize = true,
    signal,
  } = options;

  await acquireRenderSlot(signal);
  let renderTask: RenderTask | null = null;
  let cleanupPage: (() => void) | null = null;
  let scratchCanvas: HTMLCanvasElement | null = null;

  const onAbort = () => {
    renderTask?.cancel();
  };
  signal?.addEventListener("abort", onAbort, { once: true });

  try {
    if (signal?.aborted) {
      return false;
    }
    const page = await doc.getPage(pageNumber);
    cleanupPage = () => {
      try {
        page.cleanup();
      } catch {
        // 忽略清理异常
      }
    };
    if (signal?.aborted) {
      return false;
    }

    // 先镜像再旋转与先反方向旋转再水平镜像等价（R(θ) ∘ H = H ∘ R(-θ)）
    const effectiveExtraRotation = mirrorHorizontal ? -extraRotation : extraRotation;
    const baseRotation = (((page.rotate + effectiveExtraRotation) % 360) + 360) % 360;
    const unscaled = page.getViewport({ scale: 1, rotation: baseRotation });
    const fitScale = Math.min(
      maxCssWidth / Math.max(1, unscaled.width),
      maxCssHeight / Math.max(1, unscaled.height),
    );
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const cssViewport = page.getViewport({ scale: fitScale, rotation: baseRotation });
    const pixelWidth = Math.max(1, Math.floor(cssViewport.width * dpr));
    const pixelHeight = Math.max(1, Math.floor(cssViewport.height * dpr));

    // 目标 canvas 已有内容或需要水平镜像时用纯内存离屏缓冲，缩放重绘不闪白且零落盘
    const useOffscreenBuffer = mirrorHorizontal || (canvas.width > 0 && canvas.height > 0);
    const drawTarget = useOffscreenBuffer ? document.createElement("canvas") : canvas;
    if (useOffscreenBuffer) {
      scratchCanvas = drawTarget;
    }

    drawTarget.width = pixelWidth;
    drawTarget.height = pixelHeight;
    if (!useOffscreenBuffer && applyCssSize) {
      canvas.style.width = `${Math.round(cssViewport.width)}px`;
      canvas.style.height = `${Math.round(cssViewport.height)}px`;
    }

    const drawContext = drawTarget.getContext("2d", { alpha: false });
    if (drawContext) {
      drawContext.fillStyle = "#ffffff";
      drawContext.fillRect(0, 0, pixelWidth, pixelHeight);
    }

    renderTask = page.render({
      canvas: drawTarget,
      viewport: cssViewport,
      transform: dpr !== 1 ? [dpr, 0, 0, dpr, 0, 0] : undefined,
    });
    await renderTask.promise;
    if (signal?.aborted) {
      return false;
    }

    if (useOffscreenBuffer) {
      canvas.width = pixelWidth;
      canvas.height = pixelHeight;
      if (applyCssSize) {
        canvas.style.width = `${Math.round(cssViewport.width)}px`;
        canvas.style.height = `${Math.round(cssViewport.height)}px`;
      }
      const targetContext = canvas.getContext("2d", { alpha: false });
      if (targetContext) {
        if (mirrorHorizontal) {
          targetContext.save();
          targetContext.translate(pixelWidth, 0);
          targetContext.scale(-1, 1);
          targetContext.drawImage(drawTarget, 0, 0);
          targetContext.restore();
        } else {
          targetContext.drawImage(drawTarget, 0, 0);
        }
      }
    }
    return true;
  } catch (error) {
    if (
      signal?.aborted ||
      (error instanceof Error &&
        (error.name === "RenderingCancelledException" || error.name === "AbortError"))
    ) {
      return false;
    }
    return false;
  } finally {
    signal?.removeEventListener("abort", onAbort);
    if (scratchCanvas) {
      scratchCanvas.width = 0;
      scratchCanvas.height = 0;
    }
    cleanupPage?.();
    releaseRenderSlot();
  }
}

/**
 * 纯内存将 PDF 单页按目标 DPI 渲染为 PNG / JPEG / WebP 原始字节（供「PDF 转图片」直接落盘，绝不经由临时预览图）。
 */
export async function renderPdfPageToImageBytes(options: {
  doc: PDFDocumentProxy;
  pageNumber: number;
  dpi: number;
  format: "png" | "jpg" | "webp";
  quality?: number;
  signal?: AbortSignal;
}): Promise<Uint8Array> {
  const { doc, pageNumber, dpi, format, quality = 0.9, signal } = options;
  await acquireRenderSlot(signal);
  let renderTask: RenderTask | null = null;
  let cleanupPage: (() => void) | null = null;
  const offscreen = document.createElement("canvas");

  const onAbort = () => {
    try {
      renderTask?.cancel();
    } catch {
      // 忽略取消竞态
    }
  };
  signal?.addEventListener("abort", onAbort, { once: true });

  try {
    const page = await doc.getPage(pageNumber);
    cleanupPage = () => {
      try {
        page.cleanup();
      } catch {
        // 忽略释放异常
      }
    };
    if (signal?.aborted) {
      throw new DOMException("Aborted", "AbortError");
    }
    const scale = Math.max(0.5, Math.min(6, dpi / 72));
    const viewport = page.getViewport({ scale });
    offscreen.width = Math.max(1, Math.round(viewport.width));
    offscreen.height = Math.max(1, Math.round(viewport.height));
    const ctx = offscreen.getContext("2d", { alpha: format !== "jpg" });
    if (!ctx) {
      throw new Error("无法创建离屏画布渲染 PDF 页面");
    }
    ctx.fillStyle = "#ffffff";
    ctx.fillRect(0, 0, offscreen.width, offscreen.height);

    renderTask = page.render({
      canvas: offscreen,
      canvasContext: ctx,
      viewport,
    });
    await renderTask.promise;
    if (signal?.aborted) {
      throw new DOMException("Aborted", "AbortError");
    }

    const mime =
      format === "jpg" ? "image/jpeg" : format === "webp" ? "image/webp" : "image/png";
    const blob = await new Promise<Blob>((resolve, reject) => {
      offscreen.toBlob(
        (result) => {
          if (result) {
            resolve(result);
          } else {
            reject(new Error("编码页面图片失败"));
          }
        },
        mime,
        format === "png" ? undefined : quality,
      );
    });
    const buffer = await blob.arrayBuffer();
    return new Uint8Array(buffer);
  } finally {
    signal?.removeEventListener("abort", onAbort);
    offscreen.width = 0;
    offscreen.height = 0;
    cleanupPage?.();
    releaseRenderSlot();
  }
}
