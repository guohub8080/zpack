import { useAtomValue } from "jotai";
import {
  Check,
  ClipboardPaste,
  Copy,
  ExternalLink,
  EyeOff,
  FileText,
  FolderOpen,
  Loader2,
  QrCode,
  RefreshCw,
  ScanLine,
  ScanText,
} from "lucide-react";
import { basename, extname, join } from "pathe";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  QrDecodeStudio,
  type DecodedQrFileItem,
} from "@/components/qr/QrDecodeStudio";
import { Button } from "@/components/ui/Button";
import { SurfaceCard } from "@/components/ui/Card";
import { PageContainer } from "@/components/ui/PageContainer";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { Select } from "@/components/ui/Select";
import { EmptyDropHero, SingleFileCard } from "@/components/ui/SettingRow";
import {
  useApp,
  type ImageRecognizeMode,
  type OcrEngineChoice,
} from "@/context/AppContext";
import {
  openExternalUrl,
  pickFiles,
  pickSaveFile,
  readImagePreviewBytes,
  resolveDesktopDir,
  resolveParentDir,
  runBriefCommand,
  writeTextFile,
} from "@/lib/bridge";
import {
  pasteImageFromClipboardButton,
  useClipboardImagePaste,
} from "@/lib/clipboardImage";
import { cn } from "@/lib/cn";
import { IMAGE_DIALOG_FILTERS } from "@/lib/mediaSpec";
import { parseDecodedQrPayload } from "@/lib/qrSpec";
import { ImagePreviewBox } from "@/pages/ImagePages";
import { contentAlignAtom } from "@/store/preferences";
import { isNull, isNumber, isString } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

interface OcrDetectState {
  loaded: boolean;
  available: boolean;
  engine: string;
  builtinAvailable: boolean;
  systemAvailable: boolean;
  systemEngine: string;
  languages: string[];
  note: string;
}

const RECOGNIZE_TABS: {
  id: ImageRecognizeMode;
  label: string;
  icon: typeof ScanText;
}[] = [
  { id: "single", label: "识字与扫码", icon: ScanText },
  { id: "batch-qr", label: "批量扫二维码", icon: ScanLine },
];

function formatSystemEngineName(engine: string, os?: string): string {
  switch (engine) {
    case "windows-winrt":
      return "Windows WinRT";
    case "macos-vision":
      return "Apple Vision";
    case "tesseract":
      return "Tesseract";
    default:
      if (os === "macos") return "Apple Vision";
      if (os === "linux") return "Tesseract";
      return "Windows WinRT";
  }
}

function formatUsedEngineLabel(engine: string): string {
  switch (engine) {
    case "builtin-ppocrv5":
      return "内置 PaddleOCR v5";
    case "windows-winrt":
      return "Windows WinRT";
    case "macos-vision":
      return "Apple Vision";
    case "tesseract":
      return "Tesseract";
    default:
      return engine || "内置 PaddleOCR v5";
  }
}

function buildDefaultTxtFileName(sourcePath: string, fromClipboard: boolean): string {
  if (fromClipboard || !sourcePath) {
    const now = new Date();
    const pad = (num: number) => String(num).padStart(2, "0");
    const stamp = `${now.getFullYear()}${pad(now.getMonth() + 1)}${pad(now.getDate())}-${pad(now.getHours())}${pad(now.getMinutes())}${pad(now.getSeconds())}`;
    return `剪贴板识字-${stamp}.txt`;
  }
  const leaf = basename(sourcePath);
  const ext = extname(leaf);
  const stem = ext ? leaf.slice(0, -ext.length) : leaf;
  return `${stem || "识字结果"}-ocr.txt`;
}

/** 仅在检出二维码时使用的纯图预览（框内只勾勒二维码四角细线，绝不放任何胶囊或文字） */
function ImagePreviewWithQrOverlay({
  path,
  qrFile,
}: {
  path: string;
  qrFile: DecodedQrFileItem;
}) {
  const [previewUrl, setPreviewUrl] = useState("");

  useEffect(() => {
    let disposed = false;
    let createdUrl = "";
    void readImagePreviewBytes(path)
      .then((bytes) => {
        if (disposed || bytes.byteLength === 0) return;
        const copy = new Uint8Array(bytes.byteLength);
        copy.set(bytes);
        createdUrl = URL.createObjectURL(new Blob([copy]));
        setPreviewUrl(createdUrl);
      })
      .catch(() => {
        if (!disposed) setPreviewUrl("");
      });
    return () => {
      disposed = true;
      if (createdUrl) {
        URL.revokeObjectURL(createdUrl);
      }
    };
  }, [path]);

  return (
    <SurfaceCard className="overflow-hidden p-3">
      <div className="flex min-h-[220px] items-center justify-center overflow-hidden rounded-lg bg-[var(--bg)]/65">
        {previewUrl ? (
          <div className="relative inline-flex max-h-[340px] max-w-full items-center justify-center">
            <img
              src={previewUrl}
              alt={basename(path)}
              className="block max-h-[340px] max-w-full rounded-md object-contain"
            />
            {qrFile.width > 0 && qrFile.height > 0 && qrFile.codes.length > 0 && (
              <svg
                viewBox={`0 0 ${qrFile.width} ${qrFile.height}`}
                preserveAspectRatio="none"
                className="pointer-events-none absolute inset-0 h-full w-full"
                aria-hidden="true"
              >
                {qrFile.codes.map((code, idx) => {
                  if (code.corners.length !== 4) return null;
                  const pts = code.corners.map((pt) => `${pt.x},${pt.y}`).join(" ");
                  return (
                    <polygon
                      key={idx}
                      points={pts}
                      fill="rgba(37, 99, 235, 0.14)"
                      stroke="#2563EB"
                      strokeWidth={Math.max(2, Math.round(qrFile.width / 160))}
                      strokeLinejoin="round"
                    />
                  );
                })}
              </svg>
            )}
          </div>
        ) : (
          <Loader2 className="h-5 w-5 animate-spin text-[var(--muted-foreground)]" />
        )}
      </div>
    </SurfaceCard>
  );
}

/** 记录最近一次自动触发识图的（路径 + 引擎）组合，避免切换页面返回重复跑 OCR */
let lastAutoRecognizedKey = "";

/**
 * 统一离线图片识别工作台（`zpack image ocr` + `zpack qr decode`）：
 * - 「识字与扫码」：拖入、选图或按 Ctrl+V / ⌘V 粘贴截图，并行执行纯 Rust PP-OCRv5 离线识字与二维码解码；
 * - 「批量扫二维码」：一次拖入或多选多张图片批量离线解码（单图多码、深色反相码、网址/Wi-Fi/名片解析与美化重制）。
 */
export function ImageOcrPage() {
  const {
    activePage,
    engineInfo,
    imageOcrState,
    setImageOcrState,
    selectImageOcrFile,
    clearImageOcrFile,
    handoffImageToRedact,
    handoffQrTextToStudio,
    pushToast,
  } = useApp();

  const contentAlign = useAtomValue(contentAlignAtom);
  const isMac = engineInfo?.os === "macos";
  const pasteShortcut = isMac ? "⌘V" : "Ctrl+V";
  const mode = imageOcrState.mode;

  const [detectState, setDetectState] = useState<OcrDetectState>({
    loaded: false,
    available: true,
    engine: "builtin-ppocrv5",
    builtinAvailable: true,
    systemAvailable: true,
    systemEngine: "",
    languages: ["zh-Hans", "zh-Hant", "en", "ja"],
    note: "",
  });
  const [detecting, setDetecting] = useState(false);
  const [recognizing, setRecognizing] = useState(false);
  const [pasting, setPasting] = useState(false);
  const [exportingTxt, setExportingTxt] = useState(false);

  const [singleQrResult, setSingleQrResult] = useState<DecodedQrFileItem | null>(null);
  const [copiedKey, setCopiedKey] = useState("");
  const copyTimerRef = useRef<number | null>(null);
  const recognizeSeqRef = useRef(0);
  const qrSeqRef = useRef(0);

  useEffect(() => {
    return () => {
      if (!isNull(copyTimerRef.current)) {
        window.clearTimeout(copyTimerRef.current);
      }
    };
  }, []);

  const copyTextWithFeedback = useCallback(
    async (key: string, text: string) => {
      try {
        await navigator.clipboard.writeText(text);
        setCopiedKey(key);
        if (!isNull(copyTimerRef.current)) {
          window.clearTimeout(copyTimerRef.current);
        }
        copyTimerRef.current = window.setTimeout(() => {
          setCopiedKey("");
        }, 1800);
      } catch {
        pushToast("error", "写入剪贴板失败");
      }
    },
    [pushToast],
  );

  const runDetect = useCallback(async () => {
    setDetecting(true);
    try {
      const reply = await runBriefCommand(["image", "ocr-detect"]);
      if (reply.exit_code === 0 && reply.data) {
        const parsed = JSON.parse(reply.data) as {
          available?: boolean;
          engine?: string;
          builtin_available?: boolean;
          system_available?: boolean;
          system_engine?: string;
          languages?: unknown[];
          note?: string;
        };
        const builtinAvailable = parsed.builtin_available === true;
        const systemAvailable = parsed.system_available === true;
        setDetectState({
          loaded: true,
          available: parsed.available === true,
          engine: isString(parsed.engine) ? parsed.engine : "",
          builtinAvailable,
          systemAvailable,
          systemEngine: isString(parsed.system_engine) ? parsed.system_engine : "",
          languages: Array.isArray(parsed.languages)
            ? parsed.languages.filter((item): item is string => isString(item))
            : [],
          note: isString(parsed.note) ? parsed.note : "",
        });
        if (!builtinAvailable && systemAvailable) {
          setImageOcrState((prev) =>
            prev.engineChoice === "builtin" ? { ...prev, engineChoice: "system" } : prev,
          );
        }
      }
    } catch {
      // 忽略探测异常
    } finally {
      setDetecting(false);
    }
  }, [setImageOcrState]);

  useEffect(() => {
    if (activePage === "image-ocr") {
      void runDetect();
    }
  }, [activePage, runDetect]);

  const runSingleQrDecode = useCallback(async (targetPath: string): Promise<number> => {
    if (!targetPath) {
      setSingleQrResult(null);
      return 0;
    }
    const seq = qrSeqRef.current + 1;
    qrSeqRef.current = seq;
    try {
      const reply = await runBriefCommand(["qr", "decode", targetPath]);
      if (qrSeqRef.current !== seq) {
        return 0;
      }
      if (reply.exit_code === 0 && reply.data) {
        const parsed = JSON.parse(reply.data) as { files?: DecodedQrFileItem[] };
        const first = Array.isArray(parsed.files) ? defaultTo(parsed.files[0], null) : null;
        setSingleQrResult(first);
        return defaultTo(first?.codes.length, 0);
      }
      setSingleQrResult(null);
      return 0;
    } catch {
      if (qrSeqRef.current === seq) {
        setSingleQrResult(null);
      }
      return 0;
    }
  }, []);

  const runRecognize = useCallback(
    async (
      targetPath: string,
      engineChoice: OcrEngineChoice,
      notifyEmpty = true,
      alsoDecodeQr = true,
    ) => {
      if (!targetPath) {
        return;
      }
      const seq = recognizeSeqRef.current + 1;
      recognizeSeqRef.current = seq;
      setRecognizing(true);
      const qrPromise = alsoDecodeQr ? runSingleQrDecode(targetPath) : Promise.resolve(0);
      try {
        const reply = await runBriefCommand([
          "image",
          "ocr",
          targetPath,
          "--engine",
          engineChoice,
        ]);
        const qrCount = await qrPromise;
        if (recognizeSeqRef.current !== seq) {
          return;
        }
        if (reply.exit_code !== 0 || !reply.data) {
          if (qrCount > 0) {
            pushToast("success", `已识别 ${qrCount} 枚二维码`);
          } else {
            pushToast("error", reply.error_info?.trim() || "离线文字识别失败");
          }
          return;
        }
        const parsed = JSON.parse(reply.data) as {
          text?: string;
          line_count?: number;
          engine?: string;
        };
        const text = isString(parsed.text) ? parsed.text : "";
        const lineCount = isNumber(parsed.line_count) ? parsed.line_count : 0;
        const engine = isString(parsed.engine) ? parsed.engine : "";
        if (engine === "builtin-ppocrv5") {
          setDetectState((prev) =>
            prev.builtinAvailable ? prev : { ...prev, available: true, builtinAvailable: true },
          );
        }
        setImageOcrState((prev) =>
          prev.sourcePath === targetPath
            ? {
                ...prev,
                recognizedText: text,
                lineCount,
                engine,
              }
            : prev,
        );
        if (text.trim().length === 0) {
          if (qrCount > 0) {
            pushToast("success", `已识别 ${qrCount} 枚二维码`);
          } else if (notifyEmpty) {
            pushToast("info", "图片中未检出可识别文字或二维码");
          }
        } else if (qrCount > 0) {
          pushToast(
            "success",
            `已识别 ${qrCount} 枚二维码与 ${lineCount} 行文字（${formatUsedEngineLabel(engine)}）`,
          );
        } else {
          pushToast(
            "success",
            `已识别 ${lineCount} 行文字（${formatUsedEngineLabel(engine)}）`,
          );
        }
      } catch (error) {
        if (recognizeSeqRef.current === seq) {
          pushToast("error", String(error));
        }
      } finally {
        if (recognizeSeqRef.current === seq) {
          setRecognizing(false);
        }
      }
    },
    [pushToast, runSingleQrDecode, setImageOcrState],
  );

  // 载入新图后并行自动离线识字 + 扫码
  useEffect(() => {
    const path = imageOcrState.sourcePath;
    if (!path) {
      lastAutoRecognizedKey = "";
      setSingleQrResult(null);
      return;
    }
    const key = `${path}::${imageOcrState.engineChoice}`;
    if (lastAutoRecognizedKey === key) {
      return;
    }
    lastAutoRecognizedKey = key;
    if (imageOcrState.recognizedText && imageOcrState.engine) {
      void runSingleQrDecode(path);
      return;
    }
    void runRecognize(path, imageOcrState.engineChoice, true, true);
  }, [
    imageOcrState.sourcePath,
    imageOcrState.engineChoice,
    imageOcrState.recognizedText,
    imageOcrState.engine,
    runRecognize,
    runSingleQrDecode,
  ]);

  // 单图模式绑定 Ctrl+V / ⌘V 全局剪贴板图片粘贴（批量模式由 QrDecodeStudio 接管）
  useClipboardImagePaste(
    activePage === "image-ocr" && mode === "single",
    async (clip) => {
      await selectImageOcrFile([clip.path], { fromClipboard: true, forceSingle: true });
    },
    () => {
      pushToast("warning", "剪贴板里没有图片，请先截图或复制图片文件");
    },
  );

  const handleEngineChoiceChange = (nextChoice: OcrEngineChoice) => {
    setImageOcrState((prev) => ({ ...prev, engineChoice: nextChoice }));
    if (imageOcrState.sourcePath) {
      lastAutoRecognizedKey = `${imageOcrState.sourcePath}::${nextChoice}`;
      void runRecognize(imageOcrState.sourcePath, nextChoice, true, false);
    }
  };

  const handlePasteButton = async () => {
    setPasting(true);
    try {
      const clip = await pasteImageFromClipboardButton();
      if (!clip) {
        pushToast("warning", "剪贴板里没有图片，请先截图或复制图片文件");
        return;
      }
      await selectImageOcrFile([clip.path], { fromClipboard: true, forceSingle: true });
    } catch (error) {
      pushToast("error", `读取剪贴板图片失败：${String(error)}`);
    } finally {
      setPasting(false);
    }
  };

  const handleBrowse = async () => {
    const picked = await pickFiles({
      title: "选择要识别的图片（多选自动进入批量扫二维码）",
      multiple: true,
      directory: false,
      filters: IMAGE_DIALOG_FILTERS,
    });
    if (picked.length > 0) {
      await selectImageOcrFile(picked, { fromClipboard: false });
    }
  };

  const handleClear = () => {
    recognizeSeqRef.current += 1;
    qrSeqRef.current += 1;
    lastAutoRecognizedKey = "";
    setRecognizing(false);
    setSingleQrResult(null);
    clearImageOcrFile();
  };

  const handleCopyAll = async () => {
    if (!imageOcrState.recognizedText) {
      return;
    }
    await navigator.clipboard.writeText(imageOcrState.recognizedText);
    pushToast("success", "已复制识别文字到剪贴板");
  };

  const handleExportTxt = async () => {
    if (!imageOcrState.recognizedText) {
      return;
    }
    setExportingTxt(true);
    try {
      const baseDir = imageOcrState.fromClipboard
        ? await resolveDesktopDir()
        : await resolveParentDir(imageOcrState.sourcePath);
      const fileName = buildDefaultTxtFileName(
        imageOcrState.sourcePath,
        imageOcrState.fromClipboard,
      );
      const defaultPath = baseDir ? join(baseDir, fileName) : fileName;
      const pickedPath = await pickSaveFile({
        title: "导出识字结果为 TXT",
        defaultPath,
        filters: [{ name: "纯文本文件", extensions: ["txt"] }],
      });
      if (!pickedPath) {
        return;
      }
      const savedPath = await writeTextFile(pickedPath, imageOcrState.recognizedText);
      pushToast("success", `已导出 TXT：${basename(savedPath)}`);
    } catch (error) {
      pushToast("error", `导出 TXT 失败：${String(error)}`);
    } finally {
      setExportingTxt(false);
    }
  };

  const systemEngineName = formatSystemEngineName(detectState.systemEngine, engineInfo?.os);
  const engineOptions = [
    {
      value: "builtin" as const,
      label: "内置 PaddleOCR v5（离线，支持简繁中英日）",
      hint: detectState.loaded && !detectState.builtinAvailable ? "未内嵌" : undefined,
      disabled: detectState.loaded && !detectState.builtinAvailable,
    },
    {
      value: "system" as const,
      label: `${systemEngineName}（系统原生）`,
      hint: detectState.loaded && !detectState.systemAvailable ? "不可用" : undefined,
      disabled: detectState.loaded && !detectState.systemAvailable,
    },
  ];

  const liveLineCount = imageOcrState.recognizedText
    ? imageOcrState.recognizedText.split(/\r?\n/).length
    : 0;
  const detectedQrCodes = defaultTo(singleQrResult?.codes, []);

  const modeTabBar = (
    <div className="mb-4 flex items-center justify-between gap-3">
      <SegmentedControl<ImageRecognizeMode>
        ariaLabel="图片识别模式"
        value={mode}
        onChange={(nextMode) => setImageOcrState((prev) => ({ ...prev, mode: nextMode }))}
        options={RECOGNIZE_TABS.map((tab) => {
          const Icon = tab.icon;
          return {
            value: tab.id,
            label: (
              <span className="inline-flex items-center gap-1.5">
                <Icon className="h-3.5 w-3.5" />
                {tab.label}
              </span>
            ),
          };
        })}
      />
    </div>
  );

  if (mode === "batch-qr") {
    return (
      <div
        className={cn(
          "w-full max-w-[960px] pb-12",
          contentAlign === "center" && "mx-auto",
        )}
      >
        {modeTabBar}
        <QrDecodeStudio
          active={activePage === "image-ocr" && mode === "batch-qr"}
          onSendTextToGenerator={handoffQrTextToStudio}
        />
      </div>
    );
  }

  return (
    <PageContainer size="lg" className="flex flex-col pb-10">
      {modeTabBar}

      {!imageOcrState.sourcePath ? (
        <EmptyDropHero
          className="min-h-[calc(100vh-170px)]"
          title="拖入图片或粘贴截图，同步识字与扫二维码"
          description={`支持拖放、选图或按 ${pasteShortcut} 粘贴截图；单图自动并行执行离线 OCR 识字与二维码解码，一次拖入多图自动进入批量扫码。`}
          actions={
            <>
              <Button variant="primary" size="md" onClick={() => void handleBrowse()}>
                <FolderOpen className="h-4 w-4" />
                选择图片…
              </Button>
              <Button
                variant="outline"
                size="md"
                disabled={pasting}
                onClick={() => void handlePasteButton()}
              >
                <ClipboardPaste className="h-4 w-4" />
                {pasting ? "读取剪贴板…" : `粘贴剪贴板图片 (${pasteShortcut})`}
              </Button>
            </>
          }
        />
      ) : (
        <div className="flex flex-col gap-4">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="text-[12px] text-[var(--muted-foreground)]">
              随时按{" "}
              <kbd className="rounded border border-[var(--border)] bg-[var(--surface)] px-1.5 py-0.5 font-mono text-[11px] text-[var(--foreground)]">
                {pasteShortcut}
              </kbd>{" "}
              粘贴新截图并自动识别文字与二维码
            </span>
            <div className="flex flex-wrap items-center gap-2">
              <Button
                variant="outline"
                size="sm"
                disabled={pasting}
                onClick={() => void handlePasteButton()}
              >
                <ClipboardPaste className="h-3.5 w-3.5" />
                粘贴截图
              </Button>
              <Button variant="outline" size="sm" onClick={() => void handleBrowse()}>
                <FolderOpen className="h-3.5 w-3.5" />
                更换图片…
              </Button>
              <Button
                variant="outline"
                size="sm"
                onClick={() =>
                  handoffImageToRedact(
                    imageOcrState.sourcePath,
                    imageOcrState.sourceSize,
                    imageOcrState.fromClipboard,
                  )
                }
              >
                <EyeOff className="h-3.5 w-3.5" />
                去图片打码
              </Button>
            </div>
          </div>

          {singleQrResult && detectedQrCodes.length > 0 ? (
            <ImagePreviewWithQrOverlay
              path={imageOcrState.sourcePath}
              qrFile={singleQrResult}
            />
          ) : (
            <ImagePreviewBox path={imageOcrState.sourcePath} />
          )}

          <SingleFileCard
            path={imageOcrState.sourcePath}
            displayLabel={imageOcrState.fromClipboard ? "剪贴板图片" : undefined}
            metaBadge={
              imageOcrState.fromClipboard ? "来自剪贴板 · 清空或退出软件后自动清理" : undefined
            }
            sizeBytes={imageOcrState.sourceSize}
            onClear={handleClear}
          />

          {/* 检出二维码结果卡（仅当图中存在二维码时显示，支持单图多码、Wi-Fi/名片解析与美化重制） */}
          {detectedQrCodes.length > 0 && (
            <SurfaceCard className="divide-y divide-[var(--border)]">
              <div className="flex items-center justify-between gap-2 px-4 py-2.5">
                <span className="inline-flex items-center gap-1.5 text-[12.5px] font-medium text-[var(--foreground)]">
                  <QrCode className="h-3.5 w-3.5 text-[var(--primary)]" />
                  检出二维码（{detectedQrCodes.length} 枚）
                </span>
                {detectedQrCodes.length > 1 && (
                  <Button
                    size="sm"
                    variant="ghost"
                    onClick={() =>
                      void copyTextWithFeedback(
                        "qr-all",
                        detectedQrCodes.map((item) => item.text).join("\n"),
                      )
                    }
                  >
                    {copiedKey === "qr-all" ? (
                      <Check className="h-3.5 w-3.5 text-emerald-600" />
                    ) : (
                      <Copy className="h-3.5 w-3.5" />
                    )}
                    {copiedKey === "qr-all" ? "已复制全部" : "复制全部码"}
                  </Button>
                )}
              </div>

              {detectedQrCodes.map((code, codeIdx) => {
                const parsed = parseDecodedQrPayload(code.text);
                const itemKey = `single-qr:${codeIdx}`;
                return (
                  <div key={itemKey} className="space-y-2.5 px-4 py-3">
                    <div className="flex flex-wrap items-center justify-between gap-2">
                      <div className="flex items-center gap-2 text-[12px]">
                        <span className="rounded-md bg-[color-mix(in_srgb,var(--primary)_11%,var(--surface))] px-2 py-0.5 font-medium text-[var(--primary)]">
                          {parsed.kindLabel}
                        </span>
                        <span className="font-mono text-[11.5px] tabular-nums text-[var(--muted-foreground)]">
                          V{code.version}
                        </span>
                      </div>
                      <div className="flex items-center gap-1.5">
                        <Button
                          size="sm"
                          variant="outline"
                          onClick={() => void copyTextWithFeedback(itemKey, code.text)}
                        >
                          {copiedKey === itemKey ? (
                            <Check className="h-3.5 w-3.5 text-emerald-600" />
                          ) : (
                            <Copy className="h-3.5 w-3.5" />
                          )}
                          {copiedKey === itemKey ? "已复制" : "复制"}
                        </Button>
                        {parsed.openableUrl && (
                          <Button
                            size="sm"
                            variant="outline"
                            onClick={() => {
                              void openExternalUrl(parsed.openableUrl!).catch((err) =>
                                pushToast("error", String(err)),
                              );
                            }}
                          >
                            <ExternalLink className="h-3.5 w-3.5" />
                            打开
                          </Button>
                        )}
                        <Button
                          size="sm"
                          variant="ghost"
                          onClick={() => handoffQrTextToStudio(code.text)}
                        >
                          <QrCode className="h-3.5 w-3.5" />
                          美化重制
                        </Button>
                      </div>
                    </div>

                    {parsed.fields && parsed.fields.length > 0 && (
                      <div className="space-y-1 rounded-lg bg-[var(--bg)]/60 px-3 py-2 text-[12.5px]">
                        {parsed.fields.map((field) => {
                          const fieldKey = `${itemKey}:${field.label}`;
                          return (
                            <div
                              key={field.label}
                              className="flex items-center justify-between gap-2"
                            >
                              <span className="text-[var(--muted-foreground)]">
                                {field.label}
                              </span>
                              <div className="flex min-w-0 items-center gap-1.5">
                                <span className="select-text truncate font-mono text-[var(--foreground)]">
                                  {field.value}
                                </span>
                                <button
                                  type="button"
                                  aria-label={`复制 ${field.label}`}
                                  onClick={() =>
                                    void copyTextWithFeedback(fieldKey, field.value)
                                  }
                                  className="flex h-6 w-6 shrink-0 cursor-pointer items-center justify-center rounded text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]"
                                >
                                  {copiedKey === fieldKey ? (
                                    <Check className="h-3 w-3 text-emerald-600" />
                                  ) : (
                                    <Copy className="h-3 w-3" />
                                  )}
                                </button>
                              </div>
                            </div>
                          );
                        })}
                      </div>
                    )}

                    <div className="select-text break-all rounded-lg border border-[var(--border)]/75 bg-[var(--bg)]/45 px-3 py-2 font-mono text-[12px] leading-relaxed text-[var(--foreground)]">
                      {code.text}
                    </div>
                  </div>
                );
              })}
            </SurfaceCard>
          )}

          {/* 识字引擎选择（默认内置 PP-OCRv5，切换即刻重识） */}
          <SurfaceCard className="py-2.5 pl-4 pr-2.5">
            <div className="flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between sm:gap-3">
              <div className="shrink-0 text-[13px] font-medium text-[var(--foreground)]">
                识字引擎
              </div>
              <div className="flex min-w-0 flex-wrap items-center justify-end gap-3">
                {!detectState.available && (
                  <span className="inline-flex items-center gap-2 text-[12px] text-[var(--danger)]">
                    <span>{detectState.note || "未检测到可用离线 OCR 引擎"}</span>
                    <button
                      type="button"
                      disabled={detecting}
                      onClick={() => void runDetect()}
                      className="cursor-pointer underline underline-offset-2 hover:opacity-80 disabled:opacity-50"
                    >
                      {detecting ? "检测中…" : "重新检测"}
                    </button>
                  </span>
                )}
                <Select<OcrEngineChoice>
                  ariaLabel="切换离线 OCR 引擎"
                  value={imageOcrState.engineChoice}
                  options={engineOptions}
                  onChange={handleEngineChoiceChange}
                  align="end"
                  minMenuWidth={320}
                  className="w-full sm:w-[320px]"
                />
              </div>
            </div>
          </SurfaceCard>

          {/* 文字识别结果 */}
          <SurfaceCard className="p-3.5">
            <div className="mb-2.5 flex flex-wrap items-center justify-between gap-2">
              <span className="text-[12.5px] font-medium text-[var(--foreground)]">
                {recognizing
                  ? "正在离线识字…"
                  : imageOcrState.recognizedText
                    ? `文字识别（${liveLineCount} 行 · ${imageOcrState.recognizedText.length} 字符）`
                    : "文字识别"}
              </span>
              <Button
                variant="ghost"
                size="sm"
                disabled={!detectState.available || recognizing}
                onClick={() =>
                  void runRecognize(imageOcrState.sourcePath, imageOcrState.engineChoice, true, true)
                }
              >
                <RefreshCw className={cn("h-3.5 w-3.5", recognizing && "animate-spin")} />
                重新识别
              </Button>
            </div>

            {recognizing ? (
              <div className="flex min-h-[140px] items-center justify-center gap-2 rounded-lg border border-[var(--border)] bg-[var(--bg)] text-[12.5px] text-[var(--muted-foreground)]">
                <Loader2 className="h-4 w-4 animate-spin text-[var(--primary)]" />
                <span>正在提取文字…</span>
              </div>
            ) : imageOcrState.recognizedText ? (
              <textarea
                value={imageOcrState.recognizedText}
                onChange={(event) => {
                  const nextText = event.target.value;
                  setImageOcrState((prev) => ({
                    ...prev,
                    recognizedText: nextText,
                    lineCount: nextText ? nextText.split(/\r?\n/).length : 0,
                  }));
                }}
                rows={detectedQrCodes.length > 0 ? 6 : 10}
                spellCheck={false}
                aria-label="识别出的文字内容"
                className="min-h-[120px] max-h-[380px] w-full resize-y rounded-lg border border-[var(--border)] bg-[var(--bg)] p-3 font-sans text-[13px] leading-relaxed text-[var(--foreground)] focus:border-[var(--primary)] focus:outline-none"
              />
            ) : (
              <div className="flex min-h-[84px] items-center justify-center rounded-lg border border-dashed border-[var(--border)] bg-[var(--bg)]/60 text-[12.5px] text-[var(--muted-foreground)]">
                {detectedQrCodes.length > 0
                  ? "当前图片未检出额外文字（上方已解析出二维码）"
                  : "未检出可识别文字，可切换引擎或点击右上角「重新识别」"}
              </div>
            )}
          </SurfaceCard>

          {/* 输出操作栏 */}
          <div className="flex flex-wrap items-center gap-2.5 pt-1">
            <Button variant="danger-outline" size="lg" onClick={handleClear}>
              清空
            </Button>
            <Button
              variant="primary"
              size="lg"
              disabled={recognizing || !imageOcrState.recognizedText}
              onClick={() => void handleCopyAll()}
            >
              <Copy className="h-4 w-4" />
              复制文字
            </Button>
            <Button
              variant="outline"
              size="lg"
              disabled={recognizing || exportingTxt || !imageOcrState.recognizedText}
              onClick={() => void handleExportTxt()}
            >
              <FileText className="h-4 w-4" />
              {exportingTxt ? "正在保存…" : "导出 TXT…"}
            </Button>
          </div>
        </div>
      )}
    </PageContainer>
  );
}
