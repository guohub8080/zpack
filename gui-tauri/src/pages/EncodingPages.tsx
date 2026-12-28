import {
  ArrowDownUp,
  Check,
  CheckCircle2,
  Copy,
  Dices,
  FileCheck2,
  FileDown,
  FolderOpen,
  Hash as HashIcon,
  Loader2,
  RefreshCw,
  SlidersHorizontal,
  Trash2,
  X,
  XCircle,
} from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { ArtIcon } from "@/components/ui/ArtIcon";
import { Button } from "@/components/ui/Button";
import { SurfaceCard } from "@/components/ui/Card";
import { FileListCard } from "@/components/ui/FileListCard";
import { FilePickActions } from "@/components/ui/FilePickActions";
import { PageContainer } from "@/components/ui/PageContainer";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/Popover";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { Select } from "@/components/ui/Select";
import {
  EmptyDropHero,
  OpenSettingRow,
  OutputDirField,
  SingleFileCard,
} from "@/components/ui/SettingRow";
import { Slider } from "@/components/ui/Slider";
import { Switch } from "@/components/ui/Switch";
import { useApp } from "@/context/AppContext";
import {
  computeBase64Output,
  computeNamedOutput,
  pickFiles,
  resolveParentDir,
  revealPathInExplorer,
  runBriefCommand,
  validateMediaFieldRemote,
} from "@/lib/bridge";
import { cn } from "@/lib/cn";
import {
  HASH_ALGORITHM_SPECS,
  HASH_MANIFEST_DIALOG_FILTERS,
  PASSWORD_CHARSET_SPECS,
  PASSWORD_LENGTH_CHIPS,
  PASSWORD_SYMBOL_GROUPS,
  RANDOM_COUNT_OPTIONS,
  base64DecodedByteLength,
  estimatePasswordStrength,
  parseFileOutputResult,
  parseHashComputeResult,
  parseHashManifestCheck,
  type Base64Record,
  type Base64WorkMode,
  type HashAlgorithmId,
  type HashWorkMode,
  type RandomCountPreset,
  type UuidFormatVariant,
} from "@/lib/cryptoSpec";
import { displayLeafName, humanSize } from "@/lib/format";
import { isNull } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

/** 文件 Base64 直接复制到剪贴板的大小上限（16 MiB，超出建议落盘保存） */
const MAX_CLIPBOARD_BASE64_BYTES = 16 * 1024 * 1024;

/** 剪贴板写入封装 */
async function copyTextSafe(text: string): Promise<boolean> {
  if (!text) {
    return false;
  }
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}

/**
 * Base64 编解码页（`zpack base64 encode|decode`）：
 * 支持文本双向互转（带可点击复制的历史记录卡片）以及文件编解码落盘。
 */
export function Base64Page() {
  const { base64State, setBase64State, selectBase64File, pushToast } = useApp();
  const [runningAction, setRunningAction] = useState<"encode" | "encode-copy" | "decode" | null>(
    null,
  );
  const [defaultOutDir, setDefaultOutDir] = useState("");
  const [copiedId, setCopiedId] = useState("");
  const [copiedFileBase64, setCopiedFileBase64] = useState<{
    sourcePath: string;
    value: string;
  } | null>(null);

  useEffect(() => {
    setCopiedFileBase64((prev) =>
      prev && prev.sourcePath === base64State.filePath ? prev : null,
    );
    if (!base64State.filePath) {
      setDefaultOutDir("");
      return;
    }
    let cancelled = false;
    void resolveParentDir(base64State.filePath).then((dir) => {
      if (!cancelled) {
        setDefaultOutDir(defaultTo(dir, ""));
      }
    });
    return () => {
      cancelled = true;
    };
  }, [base64State.filePath]);

  const handleCopy = async (id: string, text: string, label: string) => {
    const ok = await copyTextSafe(text);
    if (ok) {
      setCopiedId(id);
      pushToast("success", `已复制${label}`);
      window.setTimeout(() => {
        setCopiedId((current) => (current === id ? "" : current));
      }, 1400);
    }
  };

  const handleTextConvert = async (direction: "encode" | "decode") => {
    const sourceText = base64State.textInput;
    if (!sourceText.trim() || runningAction) {
      return;
    }
    setRunningAction(direction);
    setBase64State((prev) => ({ ...prev, error: "" }));
    try {
      const reply = await runBriefCommand(["base64", direction], {
        stdinText: direction === "decode" ? sourceText.trim() : sourceText,
      });
      if (reply.exit_code !== 0) {
        setBase64State((prev) => ({
          ...prev,
          error: reply.error_info || (direction === "encode" ? "编码失败" : "解码失败"),
        }));
        return;
      }
      const isBinary = isNull(reply.stdout) && Boolean(reply.stdout_base64);
      const outputText = isBinary ? (defaultTo(reply.stdout_base64, "")) : (defaultTo(reply.stdout, ""));
      if (!outputText) {
        return;
      }
      const record: Base64Record = {
        id: `b64-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
        from: sourceText,
        to: outputText,
        encoded: direction === "encode",
        isBinary,
        byteCount: isBinary ? base64DecodedByteLength(outputText) : undefined,
      };
      setBase64State((prev) => ({
        ...prev,
        history: [record, ...prev.history].slice(0, 30),
        textInput: prev.textInput === sourceText ? "" : prev.textInput,
        error: "",
      }));
    } catch (err) {
      setBase64State((prev) => ({ ...prev, error: String(err) }));
    } finally {
      setRunningAction(null);
    }
  };

  const handlePickFile = async () => {
    const picked = await pickFiles({ title: "选择文件进行 Base64 编解码", multiple: false });
    if (picked.length > 0) {
      await selectBase64File(picked);
    }
  };

  const handlePickOutDir = async () => {
    const picked = await pickFiles({ title: "选择输出目录", multiple: false, directory: true });
    if (picked.length > 0) {
      setBase64State((prev) => ({ ...prev, outDirOverride: picked[0] }));
    }
  };

  const handleFileEncodeToClipboard = async () => {
    if (!base64State.filePath || runningAction) {
      return;
    }
    if (
      !isNull(base64State.fileSize) &&
      base64State.fileSize > MAX_CLIPBOARD_BASE64_BYTES
    ) {
      pushToast("warning", "文件超过 16MB，建议改用「编码为 .b64.txt」保存");
      return;
    }
    const targetPath = base64State.filePath;
    setRunningAction("encode-copy");
    setBase64State((prev) => ({ ...prev, error: "" }));
    try {
      const reply = await runBriefCommand(["base64", "encode", "--file", targetPath]);
      if (reply.exit_code !== 0) {
        setBase64State((prev) => ({
          ...prev,
          error: reply.error_info || "文件 Base64 编码失败",
        }));
        return;
      }
      const encoded = defaultTo(reply.stdout, "");
      if (!encoded) {
        setBase64State((prev) => ({ ...prev, error: "文件为空，未生成 Base64 内容" }));
        return;
      }
      setCopiedFileBase64({ sourcePath: targetPath, value: encoded });
      const ok = await copyTextSafe(encoded);
      if (ok) {
        setCopiedId("b64-file-clip");
        pushToast("success", `已复制 Base64 到剪贴板（${encoded.length.toLocaleString()} 字符）`);
        window.setTimeout(() => {
          setCopiedId((current) => (current === "b64-file-clip" ? "" : current));
        }, 1600);
      } else {
        pushToast("warning", "已编码完成，但写入系统剪贴板失败，可点击下方按钮重试复制");
      }
    } catch (err) {
      setBase64State((prev) => ({ ...prev, error: String(err) }));
    } finally {
      setRunningAction(null);
    }
  };

  const handleFileConvert = async (direction: "encode" | "decode") => {
    if (!base64State.filePath || runningAction) {
      return;
    }
    setRunningAction(direction);
    setBase64State((prev) => ({ ...prev, error: "" }));
    try {
      const outputPath = await computeBase64Output(
        base64State.filePath,
        direction,
        base64State.outDirOverride,
      );
      if (!outputPath) {
        setBase64State((prev) => ({ ...prev, error: "无法推导输出文件路径" }));
        return;
      }
      const reply = await runBriefCommand([
        "base64",
        direction,
        "--file",
        base64State.filePath,
        "--output",
        outputPath,
      ]);
      if (reply.exit_code !== 0) {
        setBase64State((prev) => ({
          ...prev,
          fileResult: null,
          error: reply.error_info || (direction === "encode" ? "文件编码失败" : "文件解码失败"),
        }));
        return;
      }
      const parsed = parseFileOutputResult(reply.data);
      setBase64State((prev) => ({
        ...prev,
        fileResult: defaultTo(parsed, { output: outputPath, sizeBytes: 0 }),
        error: "",
      }));
      pushToast("success", direction === "encode" ? "文件已编码为 Base64" : "文件已解码还原");
    } catch (err) {
      setBase64State((prev) => ({ ...prev, error: String(err) }));
    } finally {
      setRunningAction(null);
    }
  };

  return (
    <PageContainer size="lg">
      <div className="flex flex-wrap items-center justify-between gap-2 pb-4">
        <SegmentedControl<Base64WorkMode>
          ariaLabel="Base64 模式"
          value={base64State.mode}
          options={[
            { value: "text", label: "文本互转" },
            { value: "file", label: "文件编解码" },
          ]}
          onChange={(mode) => setBase64State((prev) => ({ ...prev, mode, error: "" }))}
        />
        <span className="text-[12px] text-[var(--muted-foreground)]">
          标准 RFC 4648 Base64 · 拖入文件自动切到文件模式
        </span>
      </div>

      {base64State.mode === "text" ? (
        <div>
          <textarea
            rows={5}
            value={base64State.textInput}
            onChange={(event) =>
              setBase64State((prev) => ({ ...prev, textInput: event.target.value, error: "" }))
            }
            placeholder="输入待编码文本或粘贴 Base64 字符串…"
            aria-label="Base64 输入框"
            className="block w-full resize-y rounded-xl border border-[var(--border)] bg-[var(--surface)] p-3.5 font-mono text-[12.5px] leading-relaxed text-[var(--foreground)] placeholder:font-sans placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none"
          />

          <div className="mt-3 flex flex-wrap items-center justify-between gap-2">
            <div className="flex flex-wrap items-center gap-2">
              <Button
                variant="primary"
                size="md"
                disabled={!base64State.textInput.trim() || !isNull(runningAction)}
                onClick={() => void handleTextConvert("encode")}
              >
                {runningAction === "encode" && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                文本 → Base64
              </Button>
              <Button
                variant="outline"
                size="md"
                disabled={!base64State.textInput.trim() || !isNull(runningAction)}
                onClick={() => void handleTextConvert("decode")}
              >
                {runningAction === "decode" && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                Base64 → 文本
              </Button>
            </div>
            <div className="flex items-center gap-3 text-[12px] text-[var(--muted-foreground)]">
              <span className="font-mono tabular-nums">{base64State.textInput.length} 字符</span>
              {base64State.textInput && (
                <button
                  type="button"
                  onClick={() => setBase64State((prev) => ({ ...prev, textInput: "", error: "" }))}
                  className="cursor-pointer hover:text-[var(--foreground)]"
                >
                  清空输入
                </button>
              )}
            </div>
          </div>

          {base64State.error && (
            <div className="mt-3 break-words rounded-xl border border-[color-mix(in_srgb,var(--danger)_40%,var(--border))] bg-[color-mix(in_srgb,var(--danger)_7%,var(--surface))] px-3.5 py-2.5 text-[12.5px] text-[var(--danger)]">
              {base64State.error}
            </div>
          )}

          {/* 历史转换卡片 */}
          {base64State.history.length > 0 && (
            <div className="mt-5 space-y-2.5">
              <div className="flex items-center justify-between">
                <span className="text-[12.5px] font-medium text-[var(--muted-foreground)]">
                  转换记录（{base64State.history.length}）
                </span>
                <button
                  type="button"
                  onClick={() => setBase64State((prev) => ({ ...prev, history: [] }))}
                  className="inline-flex cursor-pointer items-center gap-1 text-[12px] text-[var(--muted-foreground)] hover:text-[var(--danger)]"
                >
                  <Trash2 className="h-3.5 w-3.5" />
                  清空记录
                </button>
              </div>

              {base64State.history.map((record) => (
                <div
                  key={record.id}
                  className="overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_1px_2px_rgba(15,23,42,0.03)]"
                >
                  <div className="flex items-center justify-between gap-2 border-b border-[var(--border)]/80 px-3 py-1.5">
                    <div className="flex items-center gap-2">
                      <span
                        className={cn(
                          "inline-flex items-center rounded-md px-2 py-0.5 font-mono text-[11px] font-medium",
                          record.encoded
                            ? "bg-[color-mix(in_srgb,var(--primary)_12%,transparent)] text-[var(--primary)]"
                            : "bg-[var(--surface-hover)] text-[var(--foreground)]/80",
                        )}
                      >
                        {record.encoded ? "Encode" : "Decode"}
                      </span>
                      {record.isBinary && (
                        <span className="rounded-md bg-[color-mix(in_srgb,var(--warning)_12%,transparent)] px-2 py-0.5 text-[11px] text-[var(--warning)]">
                          二进制内容（{humanSize(defaultTo(record.byteCount, 0))}）
                        </span>
                      )}
                    </div>

                    <div className="flex items-center gap-1">
                      {!record.isBinary && (
                        <button
                          type="button"
                          onClick={() =>
                            setBase64State((prev) => ({ ...prev, textInput: record.to, error: "" }))
                          }
                          title="将结果回填至输入框"
                          className="inline-flex h-6 cursor-pointer items-center gap-1 rounded-md px-2 text-[11.5px] text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]"
                        >
                          <ArrowDownUp className="h-3 w-3" />
                          回填
                        </button>
                      )}
                      <button
                        type="button"
                        onClick={() => void handleCopy(`${record.id}-to`, record.to, "结果")}
                        className="inline-flex h-6 cursor-pointer items-center gap-1 rounded-md px-2 text-[11.5px] text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)] hover:text-[var(--foreground)]"
                      >
                        {copiedId === `${record.id}-to` ? (
                          <Check className="h-3 w-3 text-[var(--success)]" />
                        ) : (
                          <Copy className="h-3 w-3" />
                        )}
                        复制结果
                      </button>
                      <button
                        type="button"
                        onClick={() =>
                          setBase64State((prev) => ({
                            ...prev,
                            history: prev.history.filter((item) => item.id !== record.id),
                          }))
                        }
                        aria-label="删除此条记录"
                        className="flex h-6 w-6 cursor-pointer items-center justify-center rounded-md text-[var(--muted-foreground)] hover:bg-[var(--surface-hover)] hover:text-[var(--danger)]"
                      >
                        <X className="h-3.5 w-3.5" />
                      </button>
                    </div>
                  </div>

                  {/* 原文行（点击复制） */}
                  <button
                    type="button"
                    onClick={() => void handleCopy(`${record.id}-from`, record.from, "原文")}
                    title="点击复制原文"
                    className="block w-full cursor-pointer border-b border-[var(--border)]/60 px-3 py-2 text-left transition-colors hover:bg-[var(--surface-hover)]/45"
                  >
                    <div className="line-clamp-2 break-all font-mono text-[11.5px] text-[var(--muted-foreground)]">
                      {record.from}
                    </div>
                  </button>

                  {/* 结果行（点击复制） */}
                  <button
                    type="button"
                    onClick={() => void handleCopy(`${record.id}-to`, record.to, "结果")}
                    title="点击复制结果"
                    className="block w-full cursor-pointer bg-[var(--bg)]/55 px-3 py-2.5 text-left transition-colors hover:bg-[var(--surface-hover)]/65"
                  >
                    <div className="line-clamp-4 break-all font-mono text-[12px] leading-relaxed text-[var(--foreground)]">
                      {record.to}
                    </div>
                  </button>
                </div>
              ))}
            </div>
          )}
        </div>
      ) : (
        <div className="space-y-4">
          {!base64State.filePath ? (
            <EmptyDropHero
              title="拖入文件进行 Base64 编码或解码"
              description="支持将任意文件编码为 .b64.txt，或将 Base64 文本文件解码还原为原始二进制文件"
              fileLabel="选择文件…"
              onPickFiles={handlePickFile}
              className="min-h-[calc(100vh-210px)]"
            />
          ) : (
            <>
              <div className="flex items-center justify-between">
                <span className="text-[13px] font-medium text-[var(--foreground)]">当前文件</span>
                <FilePickActions size="sm" fileLabel="更换文件…" onPickFiles={handlePickFile} />
              </div>

              <SingleFileCard
                path={base64State.filePath}
                sizeBytes={base64State.fileSize}
                onClear={() =>
                  setBase64State((prev) => ({
                    ...prev,
                    filePath: "",
                    fileSize: null,
                    fileResult: null,
                    error: "",
                  }))
                }
              />

              <OpenSettingRow label="输出位置" hint="默认源文件旁" alignTop>
                <OutputDirField
                  value={base64State.outDirOverride}
                  onChange={(outDirOverride) =>
                    setBase64State((prev) => ({ ...prev, outDirOverride }))
                  }
                  onPickDir={handlePickOutDir}
                  defaultDir={defaultOutDir}
                />
              </OpenSettingRow>

              {base64State.error && (
                <div className="rounded-xl border border-[color-mix(in_srgb,var(--danger)_40%,var(--border))] bg-[color-mix(in_srgb,var(--danger)_7%,var(--surface))] px-3.5 py-2.5 text-[12.5px] text-[var(--danger)]">
                  {base64State.error}
                </div>
              )}

              <div className="flex flex-wrap items-center gap-2.5">
                <Button
                  variant="primary"
                  size="lg"
                  disabled={!isNull(runningAction)}
                  onClick={() => void handleFileConvert("encode")}
                >
                  {runningAction === "encode" && <Loader2 className="h-4 w-4 animate-spin" />}
                  编码为 .b64.txt
                </Button>
                <Button
                  variant="outline"
                  size="lg"
                  disabled={!isNull(runningAction)}
                  onClick={() => void handleFileEncodeToClipboard()}
                >
                  {runningAction === "encode-copy" ? (
                    <Loader2 className="h-4 w-4 animate-spin" />
                  ) : copiedId === "b64-file-clip" ? (
                    <Check className="h-4 w-4 text-[var(--success)]" />
                  ) : (
                    <Copy className="h-4 w-4" />
                  )}
                  复制到剪贴板
                </Button>
                <Button
                  variant="outline"
                  size="lg"
                  disabled={!isNull(runningAction)}
                  onClick={() => void handleFileConvert("decode")}
                >
                  {runningAction === "decode" && <Loader2 className="h-4 w-4 animate-spin" />}
                  解码还原文件
                </Button>
              </div>

              {copiedFileBase64 && (
                <div className="overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_1px_2px_rgba(15,23,42,0.03)]">
                  <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border)] bg-[color-mix(in_srgb,var(--success)_7%,var(--surface))] px-3.5 py-2">
                    <span className="inline-flex items-center gap-1.5 text-[12.5px] font-medium text-[var(--success)]">
                      <ArtIcon kind="done" className="h-4 w-4" />
                      已编码并复制到剪贴板
                    </span>
                    <div className="flex items-center gap-2">
                      <span className="font-mono text-[11.5px] tabular-nums text-[var(--muted-foreground)]">
                        {copiedFileBase64.value.length.toLocaleString()} 字符
                      </span>
                      <Button
                        variant="ghost"
                        size="sm"
                        onClick={() =>
                          void handleCopy("b64-file-clip-again", copiedFileBase64.value, "Base64 内容")
                        }
                      >
                        {copiedId === "b64-file-clip-again" ? (
                          <Check className="h-3.5 w-3.5 text-[var(--success)]" />
                        ) : (
                          <Copy className="h-3.5 w-3.5" />
                        )}
                        再次复制
                      </Button>
                    </div>
                  </div>
                  <div className="bg-[var(--bg)]/55 px-3.5 py-2.5 font-mono text-[11.5px] leading-relaxed break-all text-[var(--muted-foreground)]">
                    {copiedFileBase64.value.length > 260
                      ? `${copiedFileBase64.value.slice(0, 260)}…`
                      : copiedFileBase64.value}
                  </div>
                </div>
              )}

              {base64State.fileResult && (
                <div className="overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_1px_2px_rgba(15,23,42,0.03)]">
                  <div className="flex items-center justify-between border-b border-[var(--border)] bg-[color-mix(in_srgb,var(--success)_7%,var(--surface))] px-3.5 py-2">
                    <span className="inline-flex items-center gap-1.5 text-[12.5px] font-medium text-[var(--success)]">
                      <ArtIcon kind="done" className="h-4 w-4" />
                      文件处理完成
                    </span>
                    <span className="font-mono text-[11.5px] tabular-nums text-[var(--muted-foreground)]">
                      {humanSize(base64State.fileResult.sizeBytes)}
                    </span>
                  </div>
                  <div className="flex flex-wrap items-center gap-2.5 px-3.5 py-2.5">
                    <ArtIcon kind="file" className="h-4.5 w-4.5" />
                    <div className="min-w-0 flex-1">
                      <div className="truncate font-mono text-[13px] font-medium text-[var(--foreground)]">
                        {displayLeafName(base64State.fileResult.output)}
                      </div>
                      <div className="mt-0.5 select-text break-all font-mono text-[11px] text-[var(--muted-foreground)]">
                        {base64State.fileResult.output}
                      </div>
                    </div>
                    <div className="flex shrink-0 items-center gap-1">
                      <Button
                        variant="ghost"
                        size="sm"
                        onClick={() =>
                          void handleCopy("b64-file-out", base64State.fileResult!.output, "路径")
                        }
                      >
                        <Copy className="h-3.5 w-3.5" />
                        复制路径
                      </Button>
                      <Button
                        variant="ghost"
                        size="sm"
                        onClick={() =>
                          void revealPathInExplorer(base64State.fileResult!.output).catch((error) =>
                            pushToast("error", String(error)),
                          )
                        }
                      >
                        <FolderOpen className="h-3.5 w-3.5" />
                        位置
                      </Button>
                    </div>
                  </div>
                </div>
              )}
            </>
          )}
        </div>
      )}
    </PageContainer>
  );
}

/**
 * 文件哈希计算与校验页（`zpack hash`）：
 * 支持批量计算（7 种算法）、单文件期望值比对（`--expect`）、导出 shasum 校验清单（`--output`）
 * 以及批量校验清单文件（`--check`）。
 */
export function HashPage() {
  const { hashState, setHashState, addHashPaths, selectHashManifest, pushToast } = useApp();
  const [expectError, setExpectError] = useState("");
  const [running, setRunning] = useState(false);
  const [exporting, setExporting] = useState(false);
  const [copiedHashPath, setCopiedHashPath] = useState("");

  const isSingleFile = hashState.entries.length === 1;
  const activeAlgoSpec =
    defaultTo(HASH_ALGORITHM_SPECS.find((item) => item.value === hashState.algorithm), HASH_ALGORITHM_SPECS[0]);

  useEffect(() => {
    if (!isSingleFile || !hashState.expect.trim()) {
      setExpectError("");
      return;
    }
    let cancelled = false;
    void validateMediaFieldRemote("hex-hash", hashState.expect, hashState.algorithm).then(
      (issue) => {
        if (!cancelled) {
          setExpectError(issue);
        }
      },
    );
    return () => {
      cancelled = true;
    };
  }, [isSingleFile, hashState.expect, hashState.algorithm]);

  const handlePickFiles = async () => {
    const picked = await pickFiles({ title: "选择要计算哈希的文件", multiple: true });
    if (picked.length > 0) {
      await addHashPaths(picked);
    }
  };

  const handlePickManifest = async () => {
    const picked = await pickFiles({
      title: "选择哈希校验清单（如 .sha256 / .md5）",
      multiple: false,
      filters: HASH_MANIFEST_DIALOG_FILTERS,
    });
    if (picked.length > 0) {
      await selectHashManifest(picked);
    }
  };

  const handleCompute = async () => {
    if (hashState.entries.length === 0 || running || expectError) {
      return;
    }
    setRunning(true);
    setHashState((prev) => ({ ...prev, error: "", manifestOutput: "" }));
    try {
      const args: string[] = [
        "hash",
        ...hashState.entries.map((entry) => entry.path),
        "--algorithm",
        hashState.algorithm,
      ];
      const expectedHex = isSingleFile ? hashState.expect.trim() : "";
      if (expectedHex) {
        args.push("--expect", expectedHex);
      }
      const reply = await runBriefCommand(args);
      const parsed = parseHashComputeResult(reply.data);
      if (parsed.length > 0) {
        setHashState((prev) => ({ ...prev, results: parsed, error: "" }));
        if (expectedHex && parsed[0].matched === true) {
          pushToast("success", "哈希校验通过，完全匹配");
        } else if (expectedHex && parsed[0].matched === false) {
          pushToast("error", "哈希不匹配，请核对文件完整性");
        }
        return;
      }
      setHashState((prev) => ({
        ...prev,
        results: [],
        error: reply.error_info || "计算哈希失败",
      }));
    } catch (err) {
      setHashState((prev) => ({ ...prev, error: String(err) }));
    } finally {
      setRunning(false);
    }
  };

  const handleExportManifest = async () => {
    if (hashState.entries.length === 0 || exporting) {
      return;
    }
    setExporting(true);
    setHashState((prev) => ({ ...prev, error: "" }));
    try {
      const anchor = hashState.entries[0].path;
      const manifestName =
        hashState.entries.length === 1
          ? `${displayLeafName(anchor)}.${hashState.algorithm}`
          : `checksums.${hashState.algorithm}`;
      const outputPath = await computeNamedOutput(anchor, manifestName, "");
      if (!outputPath) {
        setHashState((prev) => ({ ...prev, error: "无法推导校验清单保存路径" }));
        return;
      }
      const args: string[] = [
        "hash",
        ...hashState.entries.map((entry) => entry.path),
        "--algorithm",
        hashState.algorithm,
        "--output",
        outputPath,
      ];
      const reply = await runBriefCommand(args);
      if (reply.exit_code !== 0) {
        setHashState((prev) => ({ ...prev, error: reply.error_info || "导出校验清单失败" }));
        return;
      }
      setHashState((prev) => ({ ...prev, manifestOutput: outputPath, error: "" }));
      pushToast("success", `已导出清单：${displayLeafName(outputPath)}`);
    } catch (err) {
      setHashState((prev) => ({ ...prev, error: String(err) }));
    } finally {
      setExporting(false);
    }
  };

  const handleCheckManifest = async () => {
    if (!hashState.manifestPath || running) {
      return;
    }
    setRunning(true);
    setHashState((prev) => ({ ...prev, error: "" }));
    try {
      const reply = await runBriefCommand(["hash", "--check", hashState.manifestPath]);
      const report = parseHashManifestCheck(reply.data, hashState.manifestPath);
      if (report) {
        setHashState((prev) => ({ ...prev, manifestReport: report, error: "" }));
        if (report.mismatched.length === 0 && report.missing.length === 0) {
          pushToast("success", `清单校验全部通过（${report.matched}/${report.checked}）`);
        } else {
          pushToast(
            "error",
            `清单存在异常：不匹配 ${report.mismatched.length}，缺失 ${report.missing.length}`,
          );
        }
        return;
      }
      setHashState((prev) => ({
        ...prev,
        manifestReport: null,
        error: reply.error_info || "清单校验失败",
      }));
    } catch (err) {
      setHashState((prev) => ({ ...prev, error: String(err) }));
    } finally {
      setRunning(false);
    }
  };

  const handleCopyHash = async (key: string, value: string) => {
    const ok = await copyTextSafe(value);
    if (ok) {
      setCopiedHashPath(key);
      pushToast("success", "已复制哈希值");
      window.setTimeout(() => {
        setCopiedHashPath((current) => (current === key ? "" : current));
      }, 1400);
    }
  };

  const totalBytes = hashState.entries.reduce((acc, entry) => acc + (defaultTo(entry.size, 0)), 0);

  return (
    <PageContainer size="lg">
      <div className="flex flex-wrap items-center justify-between gap-2 pb-4">
        <SegmentedControl<HashWorkMode>
          ariaLabel="文件哈希模式"
          value={hashState.mode}
          options={[
            { value: "compute", label: "计算与单文件校验" },
            { value: "manifest", label: "校验清单 (.sha256)" },
          ]}
          onChange={(mode) => setHashState((prev) => ({ ...prev, mode, error: "" }))}
        />
        <span className="text-[12px] text-[var(--muted-foreground)]">
          流式分块计算 · 任意大文件恒定内存
        </span>
      </div>

      {hashState.mode === "compute" ? (
        hashState.entries.length === 0 ? (
          <EmptyDropHero
            title="拖入文件计算哈希或校验完整性"
            description="支持单文件或多文件批量计算 SHA-256 / MD5 / SHA-1 / SHA-512 / CRC32，支持期望值比对与导出校验清单"
            fileLabel="选择文件…"
            onPickFiles={handlePickFiles}
            className="min-h-[calc(100vh-210px)]"
          />
        ) : (
          <div>
            <div className="flex flex-wrap items-center justify-between gap-2 pb-2.5">
              <span className="text-[13px] text-[var(--muted-foreground)]">
                已选{" "}
                <span className="font-medium tabular-nums text-[var(--foreground)]">
                  {hashState.entries.length}
                </span>{" "}
                个文件 ·{" "}
                <span className="font-mono tabular-nums text-[var(--foreground)]">
                  {humanSize(totalBytes)}
                </span>
              </span>
              <FilePickActions size="sm" fileLabel="添加文件…" onPickFiles={handlePickFiles} />
            </div>

            <FileListCard
              entries={hashState.entries}
              onRemove={(path) =>
                setHashState((prev) => ({
                  ...prev,
                  entries: prev.entries.filter((item) => item.path !== path),
                  results: [],
                  manifestOutput: "",
                  error: "",
                }))
              }
            />

            <div className="mt-4 space-y-1">
              <OpenSettingRow label="哈希算法" hint={`${activeAlgoSpec.hexLength} 位十六进制`}>
                <Select<HashAlgorithmId>
                  value={hashState.algorithm}
                  options={HASH_ALGORITHM_SPECS.map((item) => ({
                    value: item.value,
                    label: item.label,
                    hint: item.hint,
                  }))}
                  ariaLabel="哈希算法"
                  minMenuWidth={204}
                  className="w-full max-w-[216px]"
                  onChange={(algorithm) =>
                    setHashState((prev) => ({ ...prev, algorithm, error: "" }))
                  }
                />
              </OpenSettingRow>

              {isSingleFile && (
                <OpenSettingRow label="期望校验值" hint="可选 · 粘贴官方哈希比对" alignTop>
                  <div>
                    <input
                      type="text"
                      value={hashState.expect}
                      onChange={(event) =>
                        setHashState((prev) => ({ ...prev, expect: event.target.value, error: "" }))
                      }
                      placeholder={`可选，粘贴 ${activeAlgoSpec.hexLength} 位 ${activeAlgoSpec.label} 哈希`}
                      aria-label="期望哈希值"
                      className="h-8.5 w-full rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 font-mono text-[12px] text-[var(--foreground)] placeholder:font-sans placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none"
                    />
                    {expectError && (
                      <p className="mt-1 text-[12px] text-[var(--danger)]">{expectError}</p>
                    )}
                  </div>
                </OpenSettingRow>
              )}
            </div>

            {hashState.error && (
              <div className="mt-3 rounded-xl border border-[color-mix(in_srgb,var(--danger)_40%,var(--border))] bg-[color-mix(in_srgb,var(--danger)_7%,var(--surface))] px-3.5 py-2.5 text-[12.5px] text-[var(--danger)]">
                {hashState.error}
              </div>
            )}

            <div className="mt-5 flex flex-wrap items-center gap-2.5">
              <Button
                variant="danger-outline"
                size="lg"
                onClick={() =>
                  setHashState((prev) => ({
                    ...prev,
                    entries: [],
                    expect: "",
                    results: [],
                    manifestOutput: "",
                    error: "",
                  }))
                }
              >
                清空
              </Button>
              <Button
                variant="primary"
                size="lg"
                disabled={running || Boolean(expectError)}
                onClick={() => void handleCompute()}
              >
                {running ? (
                  <>
                    <Loader2 className="h-4 w-4 animate-spin" />
                    正在计算…
                  </>
                ) : (
                  <>
                    <HashIcon className="h-4 w-4" />
                    {isSingleFile && hashState.expect.trim() ? "计算并校验" : "计算哈希"}
                  </>
                )}
              </Button>
              <Button
                variant="outline"
                size="lg"
                disabled={exporting || running}
                onClick={() => void handleExportManifest()}
              >
                {exporting ? (
                  <Loader2 className="h-4 w-4 animate-spin" />
                ) : (
                  <FileDown className="h-4 w-4" />
                )}
                导出校验清单
              </Button>
            </div>

            {hashState.manifestOutput && (
              <div className="mt-4 flex flex-wrap items-center justify-between gap-2 rounded-xl border border-[var(--border)] bg-[var(--surface)] px-3.5 py-2.5">
                <span className="truncate font-mono text-[12px] text-[var(--foreground)]">
                  已导出：{displayLeafName(hashState.manifestOutput)}
                </span>
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() =>
                    void revealPathInExplorer(hashState.manifestOutput).catch((error) =>
                      pushToast("error", String(error)),
                    )
                  }
                >
                  <FolderOpen className="h-3.5 w-3.5" />
                  在文件夹中显示
                </Button>
              </div>
            )}

            {hashState.results.length > 0 && (
              <div className="mt-5 space-y-2.5">
                {hashState.results.map((item) => (
                  <div
                    key={`${item.path}-${item.algorithm}`}
                    className="overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_1px_2px_rgba(15,23,42,0.03)]"
                  >
                    <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border)]/80 px-3.5 py-2">
                      <div className="flex min-w-0 items-center gap-2">
                        <ArtIcon kind="file" className="h-4 w-4" />
                        <span className="truncate text-[13px] font-medium text-[var(--foreground)]">
                          {displayLeafName(item.path)}
                        </span>
                        <span className="font-mono text-[11px] tabular-nums text-[var(--muted-foreground)]">
                          {humanSize(item.sizeBytes)}
                        </span>
                      </div>

                      <div className="flex shrink-0 items-center gap-1.5">
                        <span className="rounded-md bg-[var(--surface-hover)] px-2 py-0.5 font-mono text-[11px] font-medium text-[var(--foreground)]/80">
                          {item.algorithm}
                        </span>
                        {item.matched === true && (
                          <span className="inline-flex items-center gap-1 rounded-md bg-[color-mix(in_srgb,var(--success)_13%,transparent)] px-2 py-0.5 text-[11.5px] font-medium text-[var(--success)]">
                            <CheckCircle2 className="h-3.5 w-3.5" />
                            匹配
                          </span>
                        )}
                        {item.matched === false && (
                          <span className="inline-flex items-center gap-1 rounded-md bg-[color-mix(in_srgb,var(--danger)_13%,transparent)] px-2 py-0.5 text-[11.5px] font-medium text-[var(--danger)]">
                            <XCircle className="h-3.5 w-3.5" />
                            不匹配
                          </span>
                        )}
                        <Button
                          variant="ghost"
                          size="sm"
                          onClick={() => void handleCopyHash(item.path, item.hash)}
                        >
                          {copiedHashPath === item.path ? (
                            <Check className="h-3.5 w-3.5 text-[var(--success)]" />
                          ) : (
                            <Copy className="h-3.5 w-3.5" />
                          )}
                          复制
                        </Button>
                      </div>
                    </div>

                    <div className="space-y-1 bg-[var(--bg)]/55 px-3.5 py-2.5">
                      <div className="select-all break-all font-mono text-[12px] text-[var(--foreground)]">
                        {item.hash}
                      </div>
                      {item.matched === false && item.expected && (
                        <div className="break-all font-mono text-[11.5px] text-[var(--danger)]">
                          期望：{item.expected}
                        </div>
                      )}
                    </div>
                  </div>
                ))}
              </div>
            )}
          </div>
        )
      ) : (
        <div className="space-y-4">
          {!hashState.manifestPath ? (
            <EmptyDropHero
              title="拖入哈希校验清单进行批量核验"
              description="兼容 shasum / sha256sum / md5sum 标准清单格式，按哈希长度自动识别算法并逐项核验"
              fileLabel="选择校验清单…"
              onPickFiles={handlePickManifest}
              className="min-h-[calc(100vh-210px)]"
            />
          ) : (
            <>
              <div className="flex items-center justify-between">
                <span className="text-[13px] font-medium text-[var(--foreground)]">校验清单</span>
                <FilePickActions
                  size="sm"
                  fileLabel="更换清单…"
                  onPickFiles={handlePickManifest}
                />
              </div>

              <SingleFileCard
                path={hashState.manifestPath}
                sizeBytes={hashState.manifestSize}
                onClear={() =>
                  setHashState((prev) => ({
                    ...prev,
                    manifestPath: "",
                    manifestSize: null,
                    manifestReport: null,
                    error: "",
                  }))
                }
              />

              {hashState.error && (
                <div className="rounded-xl border border-[color-mix(in_srgb,var(--danger)_40%,var(--border))] bg-[color-mix(in_srgb,var(--danger)_7%,var(--surface))] px-3.5 py-2.5 text-[12.5px] text-[var(--danger)]">
                  {hashState.error}
                </div>
              )}

              <div>
                <Button
                  variant="primary"
                  size="lg"
                  disabled={running}
                  onClick={() => void handleCheckManifest()}
                >
                  {running ? (
                    <>
                      <Loader2 className="h-4 w-4 animate-spin" />
                      正在核验清单…
                    </>
                  ) : (
                    <>
                      <FileCheck2 className="h-4 w-4" />
                      开始核验清单
                    </>
                  )}
                </Button>
              </div>

              {hashState.manifestReport && (
                <div className="overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_1px_2px_rgba(15,23,42,0.03)]">
                  {(() => {
                    const report = hashState.manifestReport;
                    const allPassed =
                      report.mismatched.length === 0 && report.missing.length === 0;
                    return (
                      <>
                        <div
                          className={cn(
                            "flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border)] px-3.5 py-2.5",
                            allPassed
                              ? "bg-[color-mix(in_srgb,var(--success)_8%,var(--surface))]"
                              : "bg-[color-mix(in_srgb,var(--danger)_7%,var(--surface))]",
                          )}
                        >
                          <span
                            className={cn(
                              "inline-flex items-center gap-1.5 text-[13px] font-medium",
                              allPassed ? "text-[var(--success)]" : "text-[var(--danger)]",
                            )}
                          >
                            {allPassed ? (
                              <CheckCircle2 className="h-4 w-4" />
                            ) : (
                              <XCircle className="h-4 w-4" />
                            )}
                            {allPassed
                              ? `全部通过（${report.matched} / ${report.checked}）`
                              : `核验发现异常：通过 ${report.matched} · 不匹配 ${report.mismatched.length} · 缺失 ${report.missing.length}`}
                          </span>
                        </div>

                        {report.mismatched.length > 0 && (
                          <div className="divide-y divide-[var(--border)]/70">
                            {report.mismatched.map((entry) => (
                              <div key={entry.path} className="space-y-1 px-3.5 py-2.5">
                                <div className="flex items-center gap-2 text-[12.5px] font-medium text-[var(--danger)]">
                                  <span>不匹配：{displayLeafName(entry.path)}</span>
                                  {entry.algorithm && (
                                    <span className="rounded bg-[var(--surface-hover)] px-1.5 py-0.5 font-mono text-[10.5px] text-[var(--muted-foreground)]">
                                      {entry.algorithm}
                                    </span>
                                  )}
                                </div>
                                <div className="break-all font-mono text-[11px] text-[var(--muted-foreground)]">
                                  期望：{entry.expected}
                                </div>
                                <div className="break-all font-mono text-[11px] text-[var(--danger)]">
                                  实际：{entry.actual}
                                </div>
                              </div>
                            ))}
                          </div>
                        )}

                        {report.missing.length > 0 && (
                          <div className="border-t border-[var(--border)]/70 px-3.5 py-2.5">
                            <div className="mb-1 text-[12px] font-medium text-[var(--warning)]">
                              缺失文件（{report.missing.length}）
                            </div>
                            <ul className="space-y-0.5 font-mono text-[11.5px] text-[var(--muted-foreground)]">
                              {report.missing.map((missingPath) => (
                                <li key={missingPath} className="break-all">
                                  {missingPath}
                                </li>
                              ))}
                            </ul>
                          </div>
                        )}
                      </>
                    );
                  })()}
                </div>
              )}
            </>
          )}
        </div>
      )}
    </PageContainer>
  );
}

/**
 * 1. 随机密码生成页（`zpack crypto password`）：
 * 加密安全随机密码（长度滑杆 + 四类字符集 + 精细符号分组 Popover + 实时熵值评估）。
 */
export function RandomPasswordPage() {
  const { randomState, setRandomState, pushToast } = useApp();
  const [running, setRunning] = useState(false);
  const [copiedKey, setCopiedKey] = useState("");
  const initializedRef = useRef(false);

  const items = randomState.passwordItems;
  const error = randomState.passwordError;
  const count = randomState.passwordCount;

  const combinedCustomCharset = useMemo(() => {
    const groupChars = PASSWORD_SYMBOL_GROUPS.filter((group) =>
      randomState.symbolGroups.includes(group.id),
    )
      .map((group) => group.chars)
      .join("");
    return `${groupChars}${randomState.customCharset}`;
  }, [randomState.symbolGroups, randomState.customCharset]);

  const effectivePoolSize = useMemo(() => {
    const unique = new Set<string>();
    if (randomState.lower) {
      for (const ch of "abcdefghijklmnopqrstuvwxyz") unique.add(ch);
    }
    if (randomState.upper) {
      for (const ch of "ABCDEFGHIJKLMNOPQRSTUVWXYZ") unique.add(ch);
    }
    if (randomState.digit) {
      for (const ch of "0123456789") unique.add(ch);
    }
    if (randomState.symbol) {
      for (const ch of "!@#$%^&*()-_=+[]{}<>?,.") unique.add(ch);
    }
    for (const ch of combinedCustomCharset) {
      unique.add(ch);
    }
    return unique.size;
  }, [
    randomState.lower,
    randomState.upper,
    randomState.digit,
    randomState.symbol,
    combinedCustomCharset,
  ]);

  const strength = estimatePasswordStrength(randomState.length, effectivePoolSize);
  const hasAnyCharset = effectivePoolSize > 0;

  const generateNow = async (override?: Partial<typeof randomState>) => {
    const cfg = { ...randomState, ...override };
    const cfgGroupChars = PASSWORD_SYMBOL_GROUPS.filter((group) =>
      cfg.symbolGroups.includes(group.id),
    )
      .map((group) => group.chars)
      .join("");
    const cfgCharset = `${cfgGroupChars}${cfg.customCharset}`;

    if (!cfg.lower && !cfg.upper && !cfg.digit && !cfg.symbol && !cfgCharset) {
      setRandomState((prev) => ({ ...prev, passwordError: "请至少启用一个字符类或自定义字符" }));
      return;
    }

    setRunning(true);
    setRandomState((prev) => ({ ...prev, passwordError: "" }));
    try {
      const args: string[] = [
        "crypto",
        "password",
        "--length",
        String(cfg.length),
        "--count",
        cfg.passwordCount,
        "--lower",
        String(cfg.lower),
        "--upper",
        String(cfg.upper),
        "--digit",
        String(cfg.digit),
        "--symbol",
        String(cfg.symbol),
        ...(cfgCharset ? [`--charset=${cfgCharset}`] : []),
      ];

      const reply = await runBriefCommand(args);
      if (reply.exit_code !== 0) {
        setRandomState((prev) => ({ ...prev, passwordError: reply.error_info || "生成失败" }));
        return;
      }
      const lines = (defaultTo(reply.stdout, ""))
        .split(/\r?\n/)
        .map((line) => line.trim())
        .filter(Boolean);
      setRandomState((prev) => ({ ...prev, passwordItems: lines, passwordError: "" }));
    } catch (err) {
      setRandomState((prev) => ({ ...prev, passwordError: String(err) }));
    } finally {
      setRunning(false);
    }
  };

  useEffect(() => {
    if (initializedRef.current || items.length > 0) {
      return;
    }
    initializedRef.current = true;
    void generateNow();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const handleCopyItem = async (key: string, text: string, label = "内容") => {
    const ok = await copyTextSafe(text);
    if (ok) {
      setCopiedKey(key);
      pushToast("success", `已复制${label}`);
      window.setTimeout(() => {
        setCopiedKey((current) => (current === key ? "" : current));
      }, 1400);
    }
  };

  const toggleSymbolGroup = (groupId: string) => {
    setRandomState((prev) => ({
      ...prev,
      symbolGroups: prev.symbolGroups.includes(groupId)
        ? prev.symbolGroups.filter((id) => id !== groupId)
        : [...prev.symbolGroups, groupId],
      passwordError: "",
    }));
  };

  const customBadgeCount =
    randomState.symbolGroups.length + (randomState.customCharset.length > 0 ? 1 : 0);

  return (
    <PageContainer size="lg">
      <div className="pb-3 text-[12px] text-[var(--muted-foreground)]">
        引擎 CSPRNG 加密安全随机源 · 点击任意结果行即可复制
      </div>

      <div className="space-y-1">
        <OpenSettingRow label="密码长度" hint={`熵值约 ${strength.bits} bit · ${strength.label}`} alignTop>
          <div className="space-y-2">
            <div className="flex items-center gap-3">
              <Slider
                value={randomState.length}
                min={4}
                max={64}
                step={1}
                ariaLabel="密码长度"
                className="flex-1 max-w-[300px]"
                onChange={(length) => setRandomState((prev) => ({ ...prev, length }))}
              />
              <span className="inline-flex h-7 min-w-[46px] items-center justify-center rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2 font-mono text-[12.5px] font-semibold tabular-nums text-[var(--foreground)]">
                {randomState.length}
              </span>
              <span
                className={cn(
                  "rounded-md px-2 py-0.5 text-[11px] font-medium",
                  strength.tone === "success" &&
                    "bg-[color-mix(in_srgb,var(--success)_13%,transparent)] text-[var(--success)]",
                  strength.tone === "primary" &&
                    "bg-[color-mix(in_srgb,var(--primary)_12%,transparent)] text-[var(--primary)]",
                  strength.tone === "warning" &&
                    "bg-[color-mix(in_srgb,var(--warning)_13%,transparent)] text-[var(--warning)]",
                  strength.tone === "danger" &&
                    "bg-[color-mix(in_srgb,var(--danger)_13%,transparent)] text-[var(--danger)]",
                )}
              >
                {strength.label}
              </span>
            </div>

            <div className="flex flex-wrap items-center gap-1.5">
              {PASSWORD_LENGTH_CHIPS.map((len) => {
                const active = randomState.length === len;
                return (
                  <button
                    key={len}
                    type="button"
                    onClick={() => setRandomState((prev) => ({ ...prev, length: len }))}
                    className={cn(
                      "h-6 cursor-pointer rounded-md border px-2 font-mono text-[11.5px] tabular-nums transition-colors",
                      active
                        ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_11%,var(--surface))] font-medium text-[var(--primary)]"
                        : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:border-[var(--border-strong)] hover:text-[var(--foreground)]",
                    )}
                  >
                    {len} 位
                  </button>
                );
              })}
            </div>
          </div>
        </OpenSettingRow>

        <OpenSettingRow label="字符组成" hint="每类至少保底 1 个字符" alignTop>
          <div className="flex flex-wrap items-center gap-1.5">
            {PASSWORD_CHARSET_SPECS.map((spec) => {
              const enabled = randomState[spec.key];
              return (
                <button
                  key={spec.key}
                  type="button"
                  onClick={() =>
                    setRandomState((prev) => ({
                      ...prev,
                      [spec.key]: !prev[spec.key],
                      passwordError: "",
                    }))
                  }
                  className={cn(
                    "inline-flex h-8 cursor-pointer items-center gap-1.5 rounded-lg border px-2.5 text-[12px] transition-colors",
                    enabled
                      ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] font-medium text-[var(--primary)]"
                      : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:border-[var(--border-strong)] hover:text-[var(--foreground)]",
                  )}
                >
                  <span>{spec.label}</span>
                  <span className="font-mono text-[10.5px] opacity-75">{spec.sample}</span>
                </button>
              );
            })}

            <Popover>
              <PopoverTrigger asChild>
                <button
                  type="button"
                  className={cn(
                    "inline-flex h-8 cursor-pointer items-center gap-1.5 rounded-lg border px-2.5 text-[12px] transition-colors",
                    customBadgeCount > 0
                      ? "border-[var(--primary)] bg-[color-mix(in_srgb,var(--primary)_10%,var(--surface))] font-medium text-[var(--primary)]"
                      : "border-[var(--border)] bg-[var(--surface)] text-[var(--muted-foreground)] hover:border-[var(--border-strong)] hover:text-[var(--foreground)]",
                  )}
                >
                  <SlidersHorizontal className="h-3.5 w-3.5" />
                  <span>自定义字符</span>
                  {customBadgeCount > 0 && (
                    <span className="rounded bg-[var(--primary)]/15 px-1 font-mono text-[10.5px]">
                      {customBadgeCount}
                    </span>
                  )}
                </button>
              </PopoverTrigger>
              <PopoverContent className="w-[276px] space-y-3 p-3">
                <div className="text-[12px] font-medium text-[var(--foreground)]">
                  细分符号组（并入自定义字符集）
                </div>
                <div className="space-y-0.5">
                  {PASSWORD_SYMBOL_GROUPS.map((group) => {
                    const checked = randomState.symbolGroups.includes(group.id);
                    return (
                      <button
                        key={group.id}
                        type="button"
                        onClick={() => toggleSymbolGroup(group.id)}
                        className={cn(
                          "group/sym flex w-full cursor-pointer items-center justify-between gap-3 rounded-md px-2.5 py-1.5 text-left text-[12.5px] text-[var(--foreground)] transition-colors select-none hover:bg-[var(--primary)] hover:text-[var(--primary-foreground)]",
                          checked && "font-medium",
                        )}
                      >
                        <span className="min-w-0 flex-1 truncate">{group.label}</span>
                        <span className="flex shrink-0 items-center gap-1.5">
                          <span className="font-mono text-[11px] text-[var(--muted-foreground)] transition-colors group-hover/sym:text-[var(--primary-foreground)]/82">
                            {group.chars}
                          </span>
                          <span className="flex size-3.75 shrink-0 items-center justify-center">
                            {checked && (
                              <Check className="size-3.5 stroke-[2.4] text-[var(--primary)] transition-colors group-hover/sym:text-[var(--primary-foreground)]" />
                            )}
                          </span>
                        </span>
                      </button>
                    );
                  })}
                </div>

                <div className="border-t border-[var(--border)] pt-2.5">
                  <label className="block space-y-1">
                    <span className="text-[11.5px] text-[var(--muted-foreground)]">
                      追加任意自定义字符
                    </span>
                    <input
                      type="text"
                      value={randomState.customCharset}
                      onChange={(event) =>
                        setRandomState((prev) => ({
                          ...prev,
                          customCharset: event.target.value,
                          passwordError: "",
                        }))
                      }
                      placeholder="如 _-~"
                      className="h-8 w-full rounded-lg border border-[var(--border)] bg-[var(--bg)]/60 px-2.5 font-mono text-[12px] text-[var(--foreground)] focus:border-[var(--primary)] focus:bg-[var(--surface)] focus:outline-none"
                    />
                  </label>
                </div>
              </PopoverContent>
            </Popover>
          </div>
        </OpenSettingRow>

        <OpenSettingRow label="生成条数">
          <SegmentedControl<RandomCountPreset>
            ariaLabel="生成数量"
            value={count}
            options={RANDOM_COUNT_OPTIONS}
            onChange={(nextCount) => {
              setRandomState((prev) => ({ ...prev, passwordCount: nextCount }));
              void generateNow({ passwordCount: nextCount });
            }}
          />
        </OpenSettingRow>
      </div>

      {error && (
        <div className="mt-3 rounded-xl border border-[color-mix(in_srgb,var(--danger)_40%,var(--border))] bg-[color-mix(in_srgb,var(--danger)_7%,var(--surface))] px-3.5 py-2.5 text-[12.5px] text-[var(--danger)]">
          {error}
        </div>
      )}

      <div className="mt-5 flex flex-wrap items-center gap-2.5">
        <Button
          variant="primary"
          size="lg"
          disabled={running || !hasAnyCharset}
          onClick={() => void generateNow()}
        >
          {running ? (
            <Loader2 className="h-4 w-4 animate-spin" />
          ) : items.length > 0 ? (
            <RefreshCw className="h-4 w-4" />
          ) : (
            <Dices className="h-4 w-4" />
          )}
          生成密码
        </Button>

        {items.length > 1 && (
          <Button
            variant="outline"
            size="lg"
            onClick={() =>
              void handleCopyItem("all", items.join("\n"), `全部 ${items.length} 条`)
            }
          >
            {copiedKey === "all" ? (
              <Check className="h-4 w-4 text-[var(--success)]" />
            ) : (
              <Copy className="h-4 w-4" />
            )}
            全部复制
          </Button>
        )}
      </div>

      {items.length > 0 && (
        <div className="mt-5 overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_1px_2px_rgba(15,23,42,0.03)]">
          <div className="divide-y divide-[var(--border)]/75">
            {items.map((item, idx) => {
              const rowKey = `${idx}-${item}`;
              const copied = copiedKey === rowKey;
              return (
                <button
                  key={rowKey}
                  type="button"
                  onClick={() => void handleCopyItem(rowKey, item, "密码")}
                  className="group flex w-full cursor-pointer items-center justify-between gap-3 px-3.5 py-2.5 text-left transition-colors hover:bg-[var(--surface-hover)]/65"
                >
                  <span className="min-w-0 flex-1 select-all break-all font-mono text-[13px] tracking-wide text-[var(--foreground)]">
                    {item}
                  </span>
                  <span className="inline-flex shrink-0 items-center gap-1 rounded-md px-2 py-0.5 text-[11.5px] text-[var(--muted-foreground)] transition-colors group-hover:bg-[var(--surface)] group-hover:text-[var(--primary)]">
                    {copied ? (
                      <>
                        <Check className="h-3.5 w-3.5 text-[var(--success)]" />
                        已复制
                      </>
                    ) : (
                      <>
                        <Copy className="h-3.5 w-3.5" />
                        复制
                      </>
                    )}
                  </span>
                </button>
              );
            })}
          </div>
        </div>
      )}
    </PageContainer>
  );
}

function buildUuidVariant(isUpper: boolean, hasDash: boolean): UuidFormatVariant {
  if (isUpper && hasDash) return "upper";
  if (isUpper && !hasDash) return "upper-no-dash";
  if (!isUpper && !hasDash) return "no-dash";
  return "standard";
}

function formatUuidValue(raw: string, variant: UuidFormatVariant): string {
  const clean = raw.replace(/-/g, "").trim();
  const cased =
    variant === "upper" || variant === "upper-no-dash"
      ? clean.toUpperCase()
      : clean.toLowerCase();
  if (variant === "no-dash" || variant === "upper-no-dash" || cased.length !== 32) {
    return cased;
  }
  return `${cased.slice(0, 8)}-${cased.slice(8, 12)}-${cased.slice(12, 16)}-${cased.slice(16, 20)}-${cased.slice(20)}`;
}

/**
 * 2. UUID v4 生成页（`zpack crypto uuid`）：
 * 结果优先呈现（单条大号等宽直达复制，批量带序号逐行复制），格式开关就地无闪变换。
 */
export function RandomUuidPage() {
  const { randomState, setRandomState, pushToast } = useApp();
  const [running, setRunning] = useState(false);
  const [copiedKey, setCopiedKey] = useState("");
  const initializedRef = useRef(false);

  const items = randomState.uuidItems;
  const error = randomState.uuidError;
  const count = randomState.uuidCount;
  const isUpper =
    randomState.uuidFormat === "upper" || randomState.uuidFormat === "upper-no-dash";
  const hasDash =
    randomState.uuidFormat === "standard" || randomState.uuidFormat === "upper";

  const generateUuids = async (override?: {
    uuidCount?: RandomCountPreset;
    uuidFormat?: UuidFormatVariant;
  }) => {
    const nextCount = defaultTo(override?.uuidCount, randomState.uuidCount);
    const nextFormat = defaultTo(override?.uuidFormat, randomState.uuidFormat);
    const upper = nextFormat === "upper" || nextFormat === "upper-no-dash";
    const noDash = nextFormat === "no-dash" || nextFormat === "upper-no-dash";

    setRunning(true);
    setRandomState((prev) => ({ ...prev, uuidError: "" }));
    try {
      const reply = await runBriefCommand([
        "crypto",
        "uuid",
        "--count",
        nextCount,
        "--upper",
        String(upper),
        "--no-dash",
        String(noDash),
      ]);
      if (reply.exit_code !== 0) {
        setRandomState((prev) => ({ ...prev, uuidError: reply.error_info || "生成 UUID 失败" }));
        return;
      }
      const lines = (defaultTo(reply.stdout, ""))
        .split(/\r?\n/)
        .map((line) => line.trim())
        .filter(Boolean);
      setRandomState((prev) => ({ ...prev, uuidItems: lines, uuidError: "" }));
    } catch (err) {
      setRandomState((prev) => ({ ...prev, uuidError: String(err) }));
    } finally {
      setRunning(false);
    }
  };

  useEffect(() => {
    if (initializedRef.current || items.length > 0) {
      return;
    }
    initializedRef.current = true;
    void generateUuids();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const handleCopy = async (key: string, text: string, label: string) => {
    const ok = await copyTextSafe(text);
    if (ok) {
      setCopiedKey(key);
      pushToast("success", `已复制${label}`);
      window.setTimeout(() => {
        setCopiedKey((current) => (current === key ? "" : current));
      }, 1400);
    }
  };

  const applyFormatInPlace = (nextUpper: boolean, nextHasDash: boolean) => {
    const nextVariant = buildUuidVariant(nextUpper, nextHasDash);
    setRandomState((prev) => ({
      ...prev,
      uuidFormat: nextVariant,
      uuidItems: prev.uuidItems.map((item) => formatUuidValue(item, nextVariant)),
    }));
  };

  const singleUuid = items.length === 1 ? items[0] : null;

  return (
    <PageContainer size="lg" className="flex flex-col gap-4 pb-10">
      {/* 结果区置顶：打开即可复制或重新生成 */}
      <SurfaceCard className="overflow-hidden">
        <div className="flex items-center justify-between gap-2 border-b border-[var(--border)] px-4 py-2.5">
          <div className="flex items-center gap-2">
            <span className="text-[13px] font-medium text-[var(--foreground)]">UUID v4</span>
            {items.length > 1 && (
              <span className="text-[12px] tabular-nums text-[var(--muted-foreground)]">
                共 {items.length} 条
              </span>
            )}
          </div>
          <div className="flex items-center gap-2">
            {items.length > 0 && (
              <Button
                variant="outline"
                size="sm"
                onClick={() =>
                  void handleCopy(
                    "all",
                    items.join("\n"),
                    items.length > 1 ? `全部 ${items.length} 条 UUID` : "UUID",
                  )
                }
              >
                {copiedKey === "all" ? (
                  <Check className="h-3.5 w-3.5 text-[var(--success)]" />
                ) : (
                  <Copy className="h-3.5 w-3.5" />
                )}
                {items.length > 1 ? "全部复制" : "复制"}
              </Button>
            )}
            <Button
              variant="primary"
              size="sm"
              disabled={running}
              onClick={() => void generateUuids()}
            >
              {running ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin" />
              ) : (
                <RefreshCw className="h-3.5 w-3.5" />
              )}
              重新生成
            </Button>
          </div>
        </div>

        {singleUuid ? (
          <button
            type="button"
            onClick={() => void handleCopy("single", singleUuid, "UUID")}
            className="group flex w-full cursor-pointer items-center justify-between gap-3 px-4 py-4 text-left transition-colors hover:bg-[var(--surface-hover)]/55"
          >
            <span className="min-w-0 flex-1 select-all break-all font-mono text-[17px] font-medium tracking-[0.04em] text-[var(--foreground)]">
              {singleUuid}
            </span>
            <span className="inline-flex shrink-0 items-center gap-1 rounded-md px-2 py-1 text-[12px] text-[var(--muted-foreground)] transition-colors group-hover:text-[var(--primary)]">
              {copiedKey === "single" ? (
                <>
                  <Check className="h-3.5 w-3.5 text-[var(--success)]" />
                  已复制
                </>
              ) : (
                <>
                  <Copy className="h-3.5 w-3.5" />
                  点击复制
                </>
              )}
            </span>
          </button>
        ) : items.length > 1 ? (
          <div className="divide-y divide-[var(--border)]/70">
            {items.map((item, idx) => {
              const rowKey = `${idx}-${item}`;
              const copied = copiedKey === rowKey;
              return (
                <button
                  key={rowKey}
                  type="button"
                  onClick={() => void handleCopy(rowKey, item, "UUID")}
                  className="group flex w-full cursor-pointer items-center gap-3 px-4 py-2.5 text-left transition-colors hover:bg-[var(--surface-hover)]/55"
                >
                  <span className="w-5 shrink-0 font-mono text-[11.5px] tabular-nums text-[var(--muted-foreground)]/70">
                    {String(idx + 1).padStart(2, "0")}
                  </span>
                  <span className="min-w-0 flex-1 select-all break-all font-mono text-[13px] tracking-wide text-[var(--foreground)]">
                    {item}
                  </span>
                  <span className="inline-flex shrink-0 items-center gap-1 text-[11.5px] text-[var(--muted-foreground)] transition-colors group-hover:text-[var(--primary)]">
                    {copied ? (
                      <>
                        <Check className="h-3.5 w-3.5 text-[var(--success)]" />
                        已复制
                      </>
                    ) : (
                      <>
                        <Copy className="h-3.5 w-3.5" />
                        复制
                      </>
                    )}
                  </span>
                </button>
              );
            })}
          </div>
        ) : (
          <div className="flex items-center justify-center px-4 py-8 text-[12.5px] text-[var(--muted-foreground)]">
            {running ? "正在生成…" : "点击右上角「重新生成」获取 UUID"}
          </div>
        )}
      </SurfaceCard>

      {error && (
        <div className="rounded-xl border border-[color-mix(in_srgb,var(--danger)_40%,var(--border))] bg-[color-mix(in_srgb,var(--danger)_7%,var(--surface))] px-4 py-2.5 text-[12.5px] text-[var(--danger)]">
          {error}
        </div>
      )}

      {/* 紧凑格式与批量设置卡 */}
      <SurfaceCard className="divide-y divide-[var(--border)]">
        <div className="flex items-center justify-between gap-3 py-2.5 pl-4 pr-3.5">
          <div className="flex items-center gap-2">
            <span className="text-[13px] font-medium text-[var(--foreground)]">字母大写</span>
            <span className="font-mono text-[11.5px] text-[var(--muted-foreground)]">
              {isUpper ? "A–F" : "a–f"}
            </span>
          </div>
          <Switch
            checked={isUpper}
            onCheckedChange={(checked) => applyFormatInPlace(checked, hasDash)}
            ariaLabel="字母大写"
          />
        </div>

        <div className="flex items-center justify-between gap-3 py-2.5 pl-4 pr-3.5">
          <div className="flex items-center gap-2">
            <span className="text-[13px] font-medium text-[var(--foreground)]">保留连字符</span>
            <span className="font-mono text-[11.5px] text-[var(--muted-foreground)]">
              {hasDash ? "8-4-4-4-12" : "32 位连续"}
            </span>
          </div>
          <Switch
            checked={hasDash}
            onCheckedChange={(checked) => applyFormatInPlace(isUpper, checked)}
            ariaLabel="保留连字符"
          />
        </div>

        <div className="flex items-center justify-between gap-3 py-2.5 pl-4 pr-2.5">
          <span className="text-[13px] font-medium text-[var(--foreground)]">生成数量</span>
          <Select<RandomCountPreset>
            ariaLabel="UUID 生成数量"
            value={count}
            options={RANDOM_COUNT_OPTIONS}
            onChange={(nextCount) => {
              setRandomState((prev) => ({ ...prev, uuidCount: nextCount }));
              void generateUuids({ uuidCount: nextCount });
            }}
            align="end"
            minMenuWidth={152}
            className="w-[152px]"
          />
        </div>
      </SurfaceCard>
    </PageContainer>
  );
}
