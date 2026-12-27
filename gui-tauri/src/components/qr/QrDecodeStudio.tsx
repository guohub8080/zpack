import {
  Check,
  ClipboardPaste,
  Copy,
  ExternalLink,
  FolderOpen,
  Loader2,
  QrCode,
  Trash2,
  X,
} from "lucide-react";
import { basename } from "pathe";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Button } from "@/components/ui/Button";
import { SurfaceCard } from "@/components/ui/Card";
import { EmptyDropHero } from "@/components/ui/SettingRow";
import { useApp } from "@/context/AppContext";
import {
  openExternalUrl,
  pickFiles,
  readImagePreviewBytes,
  runBriefCommand,
} from "@/lib/bridge";
import {
  pasteImageFromClipboardButton,
  useClipboardImagePaste,
} from "@/lib/clipboardImage";
import { cn } from "@/lib/cn";
import { IMAGE_DIALOG_FILTERS } from "@/lib/mediaSpec";
import { parseDecodedQrPayload } from "@/lib/qrSpec";
import { isNull } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

export interface DecodedQrCorner {
  x: number;
  y: number;
}

export interface DecodedQrCodeItem {
  text: string;
  version: number;
  ec_level: number;
  corners: DecodedQrCorner[];
}

export interface DecodedQrFileItem {
  input: string;
  width: number;
  height: number;
  count: number;
  codes: DecodedQrCodeItem[];
  error?: string;
}

export function QrDecodeStudio({
  active,
  onSendTextToGenerator,
}: {
  active: boolean;
  onSendTextToGenerator: (text: string) => void;
}) {
  const {
    engineInfo,
    qrDecodeState,
    addQrDecodeFiles,
    removeQrDecodeFile,
    clearQrDecodeFiles,
    pushToast,
  } = useApp();

  const isMac = engineInfo?.os === "macos";
  const pasteShortcut = isMac ? "⌘V" : "Ctrl+V";

  const [decoding, setDecoding] = useState(false);
  const [pasting, setPasting] = useState(false);
  const [results, setResults] = useState<DecodedQrFileItem[]>([]);
  const [selectedPath, setSelectedPath] = useState("");
  const [previewUrl, setPreviewUrl] = useState("");
  const [copiedKey, setCopiedKey] = useState("");
  const copyTimerRef = useRef<number | null>(null);
  const decodeSeqRef = useRef(0);

  const filePaths = useMemo(
    () => qrDecodeState.items.map((item) => item.path),
    [qrDecodeState.items],
  );

  // 选中当前展示的预览图
  useEffect(() => {
    if (filePaths.length === 0) {
      setSelectedPath("");
      setResults([]);
      return;
    }
    if (!selectedPath || !filePaths.includes(selectedPath)) {
      setSelectedPath(filePaths[filePaths.length - 1]);
    }
  }, [filePaths, selectedPath]);

  // 自动调用纯 Rust 引擎批量解码全部已载入图片
  useEffect(() => {
    if (filePaths.length === 0) {
      return;
    }
    const seq = decodeSeqRef.current + 1;
    decodeSeqRef.current = seq;
    setDecoding(true);

    void runBriefCommand(["qr", "decode", ...filePaths])
      .then((reply) => {
        if (decodeSeqRef.current !== seq) return;
        if (reply.exit_code !== 0 || !reply.data) {
          pushToast("error", reply.error_info?.trim() || "离线解码失败");
          return;
        }
        const parsed = JSON.parse(reply.data) as {
          files?: DecodedQrFileItem[];
          total_codes?: number;
        };
        const files = Array.isArray(parsed.files) ? parsed.files : [];
        setResults(files);
      })
      .catch((error) => {
        if (decodeSeqRef.current === seq) {
          pushToast("error", String(error));
        }
      })
      .finally(() => {
        if (decodeSeqRef.current === seq) {
          setDecoding(false);
        }
      });
  }, [filePaths, pushToast]);

  // 加载当前选中图片预览
  useEffect(() => {
    if (!selectedPath) {
      setPreviewUrl("");
      return;
    }
    let disposed = false;
    let createdUrl = "";
    void readImagePreviewBytes(selectedPath)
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
  }, [selectedPath]);

  useEffect(() => {
    return () => {
      if (!isNull(copyTimerRef.current)) {
        window.clearTimeout(copyTimerRef.current);
      }
    };
  }, []);

  useClipboardImagePaste(
    active,
    async (clip) => {
      await addQrDecodeFiles([clip.path], { fromClipboard: true });
    },
    () => {
      pushToast("warning", "剪贴板里没有图片，请先截图或复制二维码图片");
    },
  );

  const handlePasteButton = async () => {
    setPasting(true);
    try {
      const clip = await pasteImageFromClipboardButton();
      if (!clip) {
        pushToast("warning", "剪贴板里没有图片，请先截图或复制二维码图片");
        return;
      }
      await addQrDecodeFiles([clip.path], { fromClipboard: true });
    } catch (error) {
      pushToast("error", `读取剪贴板失败：${String(error)}`);
    } finally {
      setPasting(false);
    }
  };

  const handlePickImages = async () => {
    const picked = await pickFiles({
      title: "选择要离线识别的二维码图片（支持多选）",
      multiple: true,
      directory: false,
      filters: IMAGE_DIALOG_FILTERS,
    });
    if (picked.length > 0) {
      await addQrDecodeFiles(picked);
    }
  };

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

  const selectedResult = useMemo(
    () => defaultTo(results.find((item) => item.input === selectedPath), null),
    [results, selectedPath],
  );

  const allDecodedTexts = useMemo(
    () => results.flatMap((file) => file.codes.map((code) => code.text)),
    [results],
  );

  if (filePaths.length === 0) {
    return (
      <EmptyDropHero
        title="离线识别二维码"
        description={`支持一次拖入多张图片、自动识别单图多码与深色反相码，也可直接按 ${pasteShortcut} 粘贴截图秒解。`}
        actions={
          <>
            <Button variant="primary" size="md" onClick={() => void handlePickImages()}>
              <FolderOpen className="h-4 w-4" />
              选择图片（可多选）…
            </Button>
            <Button
              variant="outline"
              size="md"
              disabled={pasting}
              onClick={() => void handlePasteButton()}
            >
              <ClipboardPaste className="h-4 w-4" />
              粘贴截图（{pasteShortcut}）
            </Button>
          </>
        }
      />
    );
  }

  return (
    <div className="space-y-4">
      {/* 顶部工具栏 */}
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2">
          <Button size="sm" variant="outline" onClick={() => void handlePickImages()}>
            <FolderOpen className="h-3.5 w-3.5" />
            追加图片
          </Button>
          <Button
            size="sm"
            variant="outline"
            disabled={pasting}
            onClick={() => void handlePasteButton()}
          >
            <ClipboardPaste className="h-3.5 w-3.5" />
            粘贴截图（{pasteShortcut}）
          </Button>
        </div>

        <div className="flex items-center gap-2">
          {allDecodedTexts.length > 1 && (
            <Button
              size="sm"
              variant="outline"
              onClick={() =>
                void copyTextWithFeedback("all", allDecodedTexts.join("\n"))
              }
            >
              {copiedKey === "all" ? (
                <Check className="h-3.5 w-3.5 text-emerald-600" />
              ) : (
                <Copy className="h-3.5 w-3.5" />
              )}
              {copiedKey === "all" ? "已复制全部" : `复制全部（${allDecodedTexts.length}）`}
            </Button>
          )}
          <Button size="sm" variant="ghost" onClick={clearQrDecodeFiles}>
            <Trash2 className="h-3.5 w-3.5" />
            清空
          </Button>
        </div>
      </div>

      <div className="grid grid-cols-1 gap-4 lg:grid-cols-12">
        {/* 左侧纯图预览（框内绝不叠加胶囊或文字，仅勾勒二维码四角定位线） */}
        <div className="space-y-2.5 lg:col-span-5">
          <SurfaceCard className="overflow-hidden p-3">
            <div className="flex min-h-[260px] items-center justify-center overflow-hidden rounded-lg bg-[var(--bg)]/70">
              {previewUrl ? (
                <div className="relative inline-flex max-h-[340px] max-w-full items-center justify-center">
                  <img
                    src={previewUrl}
                    alt={basename(selectedPath)}
                    className="block max-h-[340px] max-w-full rounded-md object-contain"
                  />
                  {selectedResult &&
                    selectedResult.width > 0 &&
                    selectedResult.height > 0 &&
                    selectedResult.codes.length > 0 && (
                      <svg
                        viewBox={`0 0 ${selectedResult.width} ${selectedResult.height}`}
                        preserveAspectRatio="none"
                        className="pointer-events-none absolute inset-0 h-full w-full"
                        aria-hidden="true"
                      >
                        {selectedResult.codes.map((code, idx) => {
                          if (code.corners.length !== 4) return null;
                          const pts = code.corners
                            .map((pt) => `${pt.x},${pt.y}`)
                            .join(" ");
                          return (
                            <polygon
                              key={idx}
                              points={pts}
                              fill="rgba(37, 99, 235, 0.14)"
                              stroke="#2563EB"
                              strokeWidth={Math.max(
                                2,
                                Math.round(selectedResult.width / 160),
                              )}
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

          {/* 多图切换清单 */}
          <div className="space-y-1">
            {qrDecodeState.items.map((item) => {
              const fileRes = results.find((res) => res.input === item.path);
              const activeItem = item.path === selectedPath;
              const codeCount = defaultTo(fileRes?.codes.length, 0);
              return (
                <div
                  key={item.path}
                  className={cn(
                    "group flex items-center justify-between gap-2 rounded-lg border px-2.5 py-1.5 text-[12.5px] transition-colors",
                    activeItem
                      ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_8%,var(--surface))]"
                      : "border-[var(--border)] bg-[var(--surface)] hover:bg-[var(--surface-hover)]/65",
                  )}
                >
                  <button
                    type="button"
                    onClick={() => setSelectedPath(item.path)}
                    className="flex min-w-0 flex-1 cursor-pointer items-center justify-between gap-2 text-left"
                  >
                    <span className="truncate font-medium text-[var(--foreground)]">
                      {item.fromClipboard ? "剪贴板截图" : basename(item.path)}
                    </span>
                    <span className="shrink-0 font-mono text-[11px] tabular-nums text-[var(--muted-foreground)]">
                      {decoding ? "识别中…" : `${codeCount} 枚`}
                    </span>
                  </button>
                  <button
                    type="button"
                    aria-label="移除图片"
                    onClick={() => removeQrDecodeFile(item.path)}
                    className="flex h-5 w-5 shrink-0 cursor-pointer items-center justify-center rounded text-[var(--muted-foreground)] hover:text-[var(--danger)]"
                  >
                    <X className="h-3.5 w-3.5" />
                  </button>
                </div>
              );
            })}
          </div>
        </div>

        {/* 右侧结构化识别结果 */}
        <div className="space-y-2.5 lg:col-span-7">
          {decoding && results.length === 0 ? (
            <SurfaceCard className="flex items-center justify-center gap-2 py-12 text-[13px] text-[var(--muted-foreground)]">
              <Loader2 className="h-4 w-4 animate-spin" />
              正在离线解码全部图片…
            </SurfaceCard>
          ) : (
            results.map((file) => (
              <SurfaceCard key={file.input} className="divide-y divide-[var(--border)]">
                <div className="flex items-center justify-between gap-2 px-4 py-2.5">
                  <button
                    type="button"
                    onClick={() => setSelectedPath(file.input)}
                    className="min-w-0 flex-1 cursor-pointer truncate text-left text-[12.5px] font-medium text-[var(--foreground)] hover:text-[var(--primary)]"
                  >
                    {basename(file.input)}
                  </button>
                  <span className="shrink-0 font-mono text-[11.5px] tabular-nums text-[var(--muted-foreground)]">
                    {file.error
                      ? "读取失败"
                      : file.codes.length > 0
                        ? `检出 ${file.codes.length} 枚`
                        : "未检出二维码"}
                  </span>
                </div>

                {file.error && (
                  <div className="px-4 py-3 text-[12.5px] text-[var(--danger)]">
                    {file.error}
                  </div>
                )}

                {!file.error && file.codes.length === 0 && (
                  <div className="px-4 py-3 text-[12.5px] text-[var(--muted-foreground)]">
                    未在当前图片中识别到有效二维码（可尝试裁切放大码区后再试）
                  </div>
                )}

                {file.codes.map((code, codeIdx) => {
                  const parsed = parseDecodedQrPayload(code.text);
                  const itemKey = `${file.input}:${codeIdx}`;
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
                            onClick={() => onSendTextToGenerator(code.text)}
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
            ))
          )}
        </div>
      </div>
    </div>
  );
}
