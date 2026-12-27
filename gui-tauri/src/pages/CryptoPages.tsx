import {
  ArrowRight,
  Check,
  Copy,
  Eye,
  EyeOff,
  FolderOpen,
  KeyRound,
  Loader2,
  Lock,
  ShieldAlert,
  Unlock,
  Upload,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { ArtIcon } from "@/components/ui/ArtIcon";
import { Button } from "@/components/ui/Button";
import { FilePickActions } from "@/components/ui/FilePickActions";
import { PageContainer } from "@/components/ui/PageContainer";
import { SegmentedControl } from "@/components/ui/SegmentedControl";
import { OpenSettingRow, OutputDirField } from "@/components/ui/SettingRow";
import { useApp, type CipherPageState } from "@/context/AppContext";
import {
  computeCipherOutput,
  computeKeypairPlan,
  measurePaths,
  pickFiles,
  resolveDesktopDir,
  resolveParentDir,
  revealPathInExplorer,
  runBriefCommand,
  type KeypairPlan,
} from "@/lib/bridge";
import { cn } from "@/lib/cn";
import {
  PEM_KEY_DIALOG_FILTERS,
  RSA_BITS_OPTIONS,
  base64DecodedByteLength,
  parseFileOutputResult,
  parseGenkeyResult,
  type CipherInputMode,
  type CipherKeySource,
  type KeySaveMode,
  type RsaKeyBits,
} from "@/lib/cryptoSpec";
import { displayLeafName, humanSize } from "@/lib/format";
import { isNull } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

/** 复制文本到剪贴板并给出轻提示 */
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
 * RSA 密钥对生成页（`zpack crypto genkey`）：
 * 支持保存为 PEM 文件（自动预检防覆盖旧密钥）或仅内存生成，
 * 生成后支持一键复制、打开文件位置及直接带入「加密 / 解密」。
 */
export function KeysPage() {
  const { keysState, setKeysState, handoffKeyToCipher, pushToast } = useApp();
  const [desktopDir, setDesktopDir] = useState("");
  const [plan, setPlan] = useState<KeypairPlan | null>(null);
  const [running, setRunning] = useState(false);
  const [showPrivatePem, setShowPrivatePem] = useState(false);
  const [copiedSlot, setCopiedSlot] = useState<string>("");

  useEffect(() => {
    let cancelled = false;
    void resolveDesktopDir().then((dir) => {
      if (!cancelled) {
        setDesktopDir(dir);
      }
    });
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    if (keysState.saveMode !== "file") {
      setPlan(null);
      return;
    }
    let cancelled = false;
    void computeKeypairPlan(keysState.prefixName, keysState.outDirOverride).then((nextPlan) => {
      if (!cancelled) {
        setPlan(nextPlan);
      }
    });
    return () => {
      cancelled = true;
    };
  }, [keysState.saveMode, keysState.prefixName, keysState.outDirOverride, keysState.result]);

  const handlePickOutDir = async () => {
    const picked = await pickFiles({ title: "选择密钥保存位置", multiple: false, directory: true });
    if (picked.length > 0) {
      setKeysState((prev) => ({ ...prev, outDirOverride: picked[0], error: "" }));
    }
  };

  const handleCopy = async (slot: string, text: string, label: string) => {
    const ok = await copyTextSafe(text);
    if (ok) {
      setCopiedSlot(slot);
      pushToast("success", `已复制${label}`);
      window.setTimeout(() => {
        setCopiedSlot((current) => (current === slot ? "" : current));
      }, 1500);
    }
  };

  const bitsSpec =
    defaultTo(RSA_BITS_OPTIONS.find((item) => item.value === keysState.bits), RSA_BITS_OPTIONS[1]);
  const hasConflict = keysState.saveMode === "file" && Boolean(plan?.conflict_path);

  const handleGenerate = async () => {
    if (running) {
      return;
    }
    setRunning(true);
    setShowPrivatePem(false);
    setKeysState((prev) => ({ ...prev, error: "" }));
    try {
      const args: string[] = ["crypto", "genkey", "--bits", keysState.bits];
      if (keysState.saveMode === "file") {
        const freshPlan = await computeKeypairPlan(keysState.prefixName, keysState.outDirOverride);
        setPlan(freshPlan);
        if (!freshPlan) {
          setKeysState((prev) => ({ ...prev, error: "无法推导密钥保存路径" }));
          return;
        }
        if (freshPlan.conflict_path) {
          setKeysState((prev) => ({
            ...prev,
            error: `密钥文件已存在：${freshPlan.conflict_path}（请更换名称或目录，防止覆盖旧密钥）`,
          }));
          return;
        }
        args.push("--output", freshPlan.prefix);
      }
      const reply = await runBriefCommand(args);
      if (reply.exit_code !== 0) {
        setKeysState((prev) => ({
          ...prev,
          error: reply.error_info || "密钥生成失败",
        }));
        return;
      }
      const parsed = parseGenkeyResult(reply.data, keysState.saveMode, keysState.bits);
      if (!parsed) {
        setKeysState((prev) => ({ ...prev, error: "引擎未返回有效的密钥对数据" }));
        return;
      }
      setKeysState((prev) => ({ ...prev, result: parsed, error: "" }));
      pushToast("success", `已生成 ${parsed.bits} 位 RSA 密钥对`);
    } catch (err) {
      setKeysState((prev) => ({ ...prev, error: String(err) }));
    } finally {
      setRunning(false);
    }
  };

  const prefixLabel = keysState.prefixName.trim() || "keypair";
  const result = keysState.result;

  return (
    <PageContainer size="sm">
      <div className="space-y-1">
        <OpenSettingRow label="密钥强度" hint={bitsSpec.hint}>
          <SegmentedControl<RsaKeyBits>
            ariaLabel="RSA 密钥强度"
            value={keysState.bits}
            options={RSA_BITS_OPTIONS.map((item) => ({ value: item.value, label: item.label }))}
            onChange={(bits) => setKeysState((prev) => ({ ...prev, bits }))}
          />
        </OpenSettingRow>

        <OpenSettingRow label="生成方式" hint="落盘 PEM 或仅内存预览">
          <SegmentedControl<KeySaveMode>
            ariaLabel="生成方式"
            value={keysState.saveMode}
            options={[
              { value: "file", label: "保存为 PEM 文件" },
              { value: "memory", label: "仅内存生成" },
            ]}
            onChange={(saveMode) => setKeysState((prev) => ({ ...prev, saveMode, error: "" }))}
          />
        </OpenSettingRow>

        {keysState.saveMode === "file" && (
          <>
            <OpenSettingRow label="文件名前缀" hint="留空默认 keypair" alignTop>
              <div>
                <input
                  type="text"
                  value={keysState.prefixName}
                  onChange={(event) =>
                    setKeysState((prev) => ({
                      ...prev,
                      prefixName: event.target.value.replace(/[\r\n]/g, ""),
                      error: "",
                    }))
                  }
                  placeholder="keypair"
                  aria-label="密钥文件名前缀"
                  className="h-8.5 w-full max-w-[260px] rounded-lg border border-[var(--border)] bg-[var(--surface)] px-3 font-mono text-[12.5px] text-[var(--foreground)] placeholder:text-[var(--muted-foreground)] focus:border-[var(--primary)] focus:outline-none"
                />
                <div className="mt-1.5 flex flex-wrap items-center gap-1.5 font-mono text-[11px] text-[var(--muted-foreground)]">
                  <span className="rounded-md bg-[var(--surface-hover)] px-2 py-0.5">
                    {prefixLabel}_public.pem
                  </span>
                  <span className="rounded-md bg-[var(--surface-hover)] px-2 py-0.5">
                    {prefixLabel}_private.pem
                  </span>
                </div>
              </div>
            </OpenSettingRow>

            <OpenSettingRow label="保存位置" hint="默认桌面" alignTop>
              <OutputDirField
                value={keysState.outDirOverride}
                onChange={(outDirOverride) =>
                  setKeysState((prev) => ({ ...prev, outDirOverride, error: "" }))
                }
                onPickDir={handlePickOutDir}
                defaultDir={desktopDir}
                placeholder="保存到桌面"
              />
            </OpenSettingRow>
          </>
        )}
      </div>

      {hasConflict && plan?.conflict_path && (
        <div className="mt-3 flex items-start gap-2 rounded-xl border border-[color-mix(in_srgb,var(--warning)_40%,var(--border))] bg-[color-mix(in_srgb,var(--warning)_8%,var(--surface))] px-3.5 py-2.5 text-[12px] leading-relaxed text-[var(--warning)]">
          <ShieldAlert className="mt-0.5 h-4 w-4 shrink-0" />
          <span className="break-all">
            目标位置已存在同名密钥（<span className="font-mono">{displayLeafName(plan.conflict_path)}</span>），为避免覆盖旧密钥导致历史密文无法解开，请更换名称或目录。
          </span>
        </div>
      )}

      {keysState.error && (
        <div className="mt-3 rounded-xl border border-[color-mix(in_srgb,var(--danger)_40%,var(--border))] bg-[color-mix(in_srgb,var(--danger)_7%,var(--surface))] px-3.5 py-2.5 text-[12.5px] text-[var(--danger)]">
          {keysState.error}
        </div>
      )}

      <div className="mt-5 flex items-center gap-2.5">
        <Button
          variant="primary"
          size="lg"
          disabled={running || hasConflict}
          onClick={() => void handleGenerate()}
        >
          {running ? (
            <>
              <Loader2 className="h-4 w-4 animate-spin" />
              正在生成 {keysState.bits} 位密钥…
            </>
          ) : (
            <>
              <KeyRound className="h-4 w-4" />
              生成密钥对
            </>
          )}
        </Button>
      </div>

      {/* 生成结果卡片 */}
      {result && result.mode === "file" && (
        <div className="mt-5 overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_1px_2px_rgba(15,23,42,0.03)]">
          <div className="flex items-center justify-between border-b border-[var(--border)] bg-[color-mix(in_srgb,var(--success)_7%,var(--surface))] px-3.5 py-2">
            <span className="inline-flex items-center gap-1.5 text-[12.5px] font-medium text-[var(--success)]">
              <ArtIcon kind="done" className="h-4 w-4" />
              已生成 {result.bits} 位 RSA 密钥对
            </span>
            <span className="font-mono text-[11px] text-[var(--muted-foreground)]">
              私钥权限已保护，请妥善保管
            </span>
          </div>

          <div className="divide-y divide-[var(--border)]/80">
            {[
              {
                slot: "pub",
                kind: "key-public" as const,
                badge: "公钥",
                path: result.publicKey,
                handoffDir: "encrypt" as const,
                handoffLabel: "去加密",
              },
              {
                slot: "priv",
                kind: "key-private" as const,
                badge: "私钥",
                path: result.privateKey,
                handoffDir: "decrypt" as const,
                handoffLabel: "去解密",
              },
            ].map((item) => (
              <div key={item.slot} className="space-y-1 px-3.5 py-2.5">
                <div className="flex items-center justify-between gap-2">
                  <div className="flex min-w-0 items-center gap-2">
                    <ArtIcon kind={item.kind} className="h-4 w-4" />
                    <span className="truncate font-mono text-[13px] font-medium text-[var(--foreground)]">
                      {displayLeafName(item.path)}
                    </span>
                    <span className="shrink-0 rounded bg-[var(--surface-hover)] px-1.5 py-0.5 text-[10.5px] text-[var(--muted-foreground)]">
                      {item.badge}
                    </span>
                  </div>
                  <div className="flex shrink-0 items-center gap-1">
                    <Button
                      variant="ghost"
                      size="sm"
                      title="复制完整路径"
                      aria-label={`复制${item.badge}路径`}
                      onClick={() => void handleCopy(item.slot, item.path, `${item.badge}路径`)}
                    >
                      {copiedSlot === item.slot ? (
                        <Check className="h-3.5 w-3.5 text-[var(--success)]" />
                      ) : (
                        <Copy className="h-3.5 w-3.5" />
                      )}
                    </Button>
                    <Button
                      variant="ghost"
                      size="sm"
                      title="在文件夹中显示"
                      aria-label={`显示${item.badge}位置`}
                      onClick={() =>
                        void revealPathInExplorer(item.path).catch((error) =>
                          pushToast("error", String(error)),
                        )
                      }
                    >
                      <FolderOpen className="h-3.5 w-3.5" />
                    </Button>
                    <Button
                      variant="outline"
                      size="sm"
                      onClick={() => handoffKeyToCipher(item.handoffDir, "file", item.path)}
                    >
                      {item.handoffLabel}
                      <ArrowRight className="h-3 w-3" />
                    </Button>
                  </div>
                </div>
                <div className="pl-6 select-text break-all font-mono text-[11px] text-[var(--muted-foreground)]">
                  {item.path}
                </div>
              </div>
            ))}
          </div>
        </div>
      )}

      {result && result.mode === "memory" && (
        <div className="mt-5 space-y-3">
          {/* 内存公钥卡 */}
          <div className="overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_1px_2px_rgba(15,23,42,0.03)]">
            <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border)] px-3.5 py-2">
              <span className="inline-flex items-center gap-1.5 text-[12.5px] font-medium text-[var(--foreground)]">
                <ArtIcon kind="key-public" className="h-4 w-4" />
                公钥 PEM（{result.bits} 位）
              </span>
              <div className="flex items-center gap-1">
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => void handleCopy("mem-pub", result.publicKey, "公钥 PEM")}
                >
                  {copiedSlot === "mem-pub" ? (
                    <Check className="h-3.5 w-3.5 text-[var(--success)]" />
                  ) : (
                    <Copy className="h-3.5 w-3.5" />
                  )}
                  复制 PEM
                </Button>
                {result.publicB64 && (
                  <Button
                    variant="ghost"
                    size="sm"
                    onClick={() =>
                      void handleCopy("mem-pub-b64", defaultTo(result.publicB64, ""), "公钥 Base64")
                    }
                  >
                    {copiedSlot === "mem-pub-b64" ? (
                      <Check className="h-3.5 w-3.5 text-[var(--success)]" />
                    ) : (
                      <Copy className="h-3.5 w-3.5" />
                    )}
                    Base64
                  </Button>
                )}
                <Button
                  variant="outline"
                  size="sm"
                  onClick={() => handoffKeyToCipher("encrypt", "paste", result.publicKey)}
                >
                  用于加密
                  <ArrowRight className="h-3 w-3" />
                </Button>
              </div>
            </div>
            <pre className="max-h-[140px] select-text overflow-auto bg-[var(--bg)]/55 px-3.5 py-2.5 font-mono text-[11px] leading-relaxed text-[var(--foreground)]/85">
              {result.publicKey}
            </pre>
          </div>

          {/* 内存私钥卡 */}
          <div className="overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_1px_2px_rgba(15,23,42,0.03)]">
            <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border)] px-3.5 py-2">
              <span className="inline-flex items-center gap-1.5 text-[12.5px] font-medium text-[var(--foreground)]">
                <ArtIcon kind="key-private" className="h-4 w-4" />
                私钥 PEM（仅内存，请妥善保管）
              </span>
              <div className="flex items-center gap-1">
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => setShowPrivatePem((prev) => !prev)}
                >
                  {showPrivatePem ? (
                    <EyeOff className="h-3.5 w-3.5" />
                  ) : (
                    <Eye className="h-3.5 w-3.5" />
                  )}
                  {showPrivatePem ? "隐藏" : "展开查看"}
                </Button>
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => void handleCopy("mem-priv", result.privateKey, "私钥 PEM")}
                >
                  {copiedSlot === "mem-priv" ? (
                    <Check className="h-3.5 w-3.5 text-[var(--success)]" />
                  ) : (
                    <Copy className="h-3.5 w-3.5" />
                  )}
                  复制 PEM
                </Button>
                <Button
                  variant="outline"
                  size="sm"
                  onClick={() => handoffKeyToCipher("decrypt", "paste", result.privateKey)}
                >
                  用于解密
                  <ArrowRight className="h-3 w-3" />
                </Button>
              </div>
            </div>
            {showPrivatePem ? (
              <pre className="max-h-[160px] select-text overflow-auto bg-[var(--bg)]/55 px-3.5 py-2.5 font-mono text-[11px] leading-relaxed text-[var(--foreground)]/85">
                {result.privateKey}
              </pre>
            ) : (
              <div className="px-3.5 py-2.5 text-[12px] text-[var(--muted-foreground)]">
                私钥内容已折叠隐藏，可直接点击「复制 PEM」或「用于解密」。
              </div>
            )}
          </div>
        </div>
      )}
    </PageContainer>
  );
}

/** 加密与解密共用工作室组件（分别挂接各自的持久化页面状态） */
function CipherStudioPage({ direction }: { direction: "encrypt" | "decrypt" }) {
  const {
    encryptState,
    setEncryptState,
    decryptState,
    setDecryptState,
    handoffCipherText,
    handoffCipherFile,
    pushToast,
  } = useApp();

  const isEncrypt = direction === "encrypt";
  const state: CipherPageState = isEncrypt ? encryptState : decryptState;
  const setState = isEncrypt ? setEncryptState : setDecryptState;

  const [defaultOutDir, setDefaultOutDir] = useState("");
  const [plannedOutput, setPlannedOutput] = useState<string | null>(null);
  const [running, setRunning] = useState(false);
  const [copiedResult, setCopiedResult] = useState(false);
  const runSeqRef = useRef(0);

  useEffect(() => {
    if (!state.filePath) {
      setDefaultOutDir("");
      setPlannedOutput(null);
      return;
    }
    let cancelled = false;
    void Promise.all([
      resolveParentDir(state.filePath),
      computeCipherOutput(state.filePath, direction, state.outDirOverride),
    ]).then(([parentDir, nextOutput]) => {
      if (!cancelled) {
        setDefaultOutDir(defaultTo(parentDir, ""));
        setPlannedOutput(nextOutput);
      }
    });
    return () => {
      cancelled = true;
    };
  }, [state.filePath, state.outDirOverride, direction, state.fileResult]);

  const handlePickKeyFile = async () => {
    const picked = await pickFiles({
      title: isEncrypt ? "选择公钥文件 (.pem)" : "选择私钥文件 (.pem)",
      multiple: false,
      directory: false,
      filters: PEM_KEY_DIALOG_FILTERS,
    });
    if (picked.length === 0) {
      return;
    }
    const keyPath = picked[0];
    setState((prev) => ({
      ...prev,
      keySource: "file",
      keyPath,
      keySize: null,
      error: "",
    }));
    const infos = await measurePaths([keyPath], false);
    const info = infos[0];
    if (info && !info.is_dir && !isNull(info.size)) {
      setState((prev) => (prev.keyPath === keyPath ? { ...prev, keySize: info.size } : prev));
    }
  };

  const handlePickDataFile = async () => {
    const picked = await pickFiles({
      title: isEncrypt ? "选择要加密的文件" : "选择要解密的文件",
      multiple: false,
      directory: false,
    });
    if (picked.length === 0) {
      return;
    }
    const filePath = picked[0];
    setState((prev) => ({
      ...prev,
      inputMode: "file",
      filePath,
      fileSize: null,
      fileResult: null,
      error: "",
    }));
    const infos = await measurePaths([filePath], false);
    const info = infos[0];
    if (info && !info.is_dir && !isNull(info.size)) {
      setState((prev) => (prev.filePath === filePath ? { ...prev, fileSize: info.size } : prev));
    }
  };

  const handlePickOutDir = async () => {
    const picked = await pickFiles({ title: "选择输出目录", multiple: false, directory: true });
    if (picked.length > 0) {
      setState((prev) => ({ ...prev, outDirOverride: picked[0] }));
    }
  };

  const keyReady =
    state.keySource === "file" ? Boolean(state.keyPath.trim()) : Boolean(state.keyPem.trim());
  const dataReady =
    state.inputMode === "text" ? Boolean(state.textInput.trim()) : Boolean(state.filePath.trim());
  const canRun = keyReady && dataReady && !running;

  const handleRun = async () => {
    if (!canRun) {
      return;
    }
    const seq = runSeqRef.current + 1;
    runSeqRef.current = seq;
    setRunning(true);
    setState((prev) => ({ ...prev, error: "" }));
    try {
      const args: string[] = ["crypto", direction];
      if (state.keySource === "file") {
        args.push("--key-file", state.keyPath);
      } else {
        args.push("--key", state.keyPem.trim());
      }

      if (state.inputMode === "text") {
        const reply = await runBriefCommand(args, { stdinText: state.textInput });
        if (runSeqRef.current !== seq) {
          return;
        }
        if (reply.exit_code !== 0) {
          setState((prev) => ({
            ...prev,
            textResult: "",
            textResultBinaryBytes: null,
            error: reply.error_info || (isEncrypt ? "加密失败" : "解密失败"),
          }));
          return;
        }
        if (!isNull(reply.stdout)) {
          setState((prev) => ({
            ...prev,
            textResult: defaultTo(reply.stdout, ""),
            textResultBinaryBytes: null,
            error: "",
          }));
        } else if (reply.stdout_base64) {
          setState((prev) => ({
            ...prev,
            textResult: defaultTo(reply.stdout_base64, ""),
            textResultBinaryBytes: base64DecodedByteLength(defaultTo(reply.stdout_base64, "")),
            error: "",
          }));
        } else {
          setState((prev) => ({
            ...prev,
            textResult: "",
            textResultBinaryBytes: null,
            error: "",
          }));
        }
        pushToast("success", isEncrypt ? "文本加密完成" : "文本解密完成");
      } else {
        const outputPath = await computeCipherOutput(
          state.filePath,
          direction,
          state.outDirOverride,
        );
        if (!outputPath) {
          setState((prev) => ({ ...prev, error: "无法推导输出文件路径" }));
          return;
        }
        args.push("--file", state.filePath, "--output", outputPath);
        const reply = await runBriefCommand(args);
        if (runSeqRef.current !== seq) {
          return;
        }
        if (reply.exit_code !== 0) {
          setState((prev) => ({
            ...prev,
            fileResult: null,
            error: reply.error_info || (isEncrypt ? "文件加密失败" : "文件解密失败"),
          }));
          return;
        }
        const parsed = parseFileOutputResult(reply.data);
        setState((prev) => ({
          ...prev,
          fileResult: defaultTo(parsed, { output: outputPath, sizeBytes: 0 }),
          error: "",
        }));
        pushToast("success", isEncrypt ? "文件加密完成" : "文件解密完成");
      }
    } catch (err) {
      if (runSeqRef.current === seq) {
        setState((prev) => ({ ...prev, error: String(err) }));
      }
    } finally {
      if (runSeqRef.current === seq) {
        setRunning(false);
      }
    }
  };

  const handleCopyResult = async (text: string, label: string) => {
    const ok = await copyTextSafe(text);
    if (ok) {
      setCopiedResult(true);
      pushToast("success", `已复制${label}`);
      window.setTimeout(() => setCopiedResult(false), 1500);
    }
  };

  const keyLabel = isEncrypt ? "公钥" : "私钥";
  const keyIconKind = isEncrypt ? "key-public" : "key-private";
  const pemHasHeader = state.keyPem.includes("-----BEGIN");

  return (
    <PageContainer size="md" className="space-y-4">
      {/* 卡片 1：密钥配置（单卡收敛，文件/粘贴轻量切换，无嵌套双重控件） */}
      <section className="overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_1px_2px_rgba(15,23,42,0.03)]">
        <div className="flex items-center justify-between gap-2 border-b border-[var(--border)]/80 bg-[var(--bg)]/50 px-3.5 py-2">
          <div className="flex items-center gap-2">
            <ArtIcon kind={keyIconKind} className="h-4 w-4" />
            <span className="text-[13px] font-medium text-[var(--foreground)]">{keyLabel}</span>
            {keyReady && (
              <span className="inline-flex items-center gap-1 rounded-full bg-[color-mix(in_srgb,var(--success)_12%,transparent)] px-2 py-0.5 text-[10.5px] font-medium text-[var(--success)]">
                <span className="h-1.5 w-1.5 rounded-full bg-[var(--success)]" />
                已就绪
              </span>
            )}
          </div>

          <div className="inline-flex items-center gap-0.5 rounded-md bg-[var(--surface-hover)]/85 p-0.5">
            {(
              [
                { value: "file" as const, label: "密钥文件" },
                { value: "paste" as const, label: "粘贴 PEM" },
              ] satisfies { value: CipherKeySource; label: string }[]
            ).map((tab) => {
              const active = state.keySource === tab.value;
              return (
                <button
                  key={tab.value}
                  type="button"
                  onClick={() => setState((prev) => ({ ...prev, keySource: tab.value, error: "" }))}
                  className={cn(
                    "h-6 cursor-pointer rounded-[5px] px-2.5 text-[11.5px] transition-colors",
                    active
                      ? "bg-[var(--surface)] font-medium text-[var(--foreground)] shadow-2xs"
                      : "text-[var(--muted-foreground)] hover:text-[var(--foreground)]",
                  )}
                >
                  {tab.label}
                </button>
              );
            })}
          </div>
        </div>

        {state.keySource === "file" ? (
          state.keyPath ? (
            <div className="group flex items-center gap-2.5 px-3.5 py-2.5 transition-colors hover:bg-[var(--surface-hover)]/45">
              <div className="min-w-0 flex-1">
                <div className="truncate font-mono text-[13px] font-medium text-[var(--foreground)]">
                  {displayLeafName(state.keyPath)}
                </div>
                <div className="mt-0.5 truncate font-mono text-[11px] text-[var(--muted-foreground)]">
                  {state.keyPath}
                </div>
              </div>
              <div className="flex shrink-0 items-center gap-1.5">
                <div className="relative flex h-6 min-w-[46px] items-center justify-end">
                  <span className="font-mono text-[11.5px] tabular-nums text-[var(--muted-foreground)] transition-opacity duration-120 group-hover:opacity-0">
                    {!isNull(state.keySize) ? humanSize(state.keySize) : ""}
                  </span>
                  <button
                    type="button"
                    onClick={() => setState((prev) => ({ ...prev, keyPath: "", keySize: null }))}
                    aria-label={`清除${keyLabel}`}
                    title="清除"
                    className="absolute right-0 flex h-6 w-6 translate-x-1 cursor-pointer items-center justify-center rounded-md opacity-0 transition-all duration-120 group-hover:translate-x-0 group-hover:opacity-100 hover:scale-125"
                  >
                    <ArtIcon kind="remove-badge" className="h-[15px] w-[15px]" />
                  </button>
                </div>
                <Button variant="ghost" size="sm" onClick={() => void handlePickKeyFile()}>
                  更换
                </Button>
              </div>
            </div>
          ) : (
            <div className="flex flex-wrap items-center justify-between gap-3 px-3.5 py-3">
              <span className="text-[12.5px] text-[var(--muted-foreground)]">
                {isEncrypt
                  ? "选择或拖入接收方的 .pem 公钥文件"
                  : "选择或拖入你自己的 .pem 私钥文件"}
              </span>
              <FilePickActions
                size="sm"
                fileLabel={`选择${keyLabel}…`}
                onPickFiles={handlePickKeyFile}
              />
            </div>
          )
        ) : (
          <div>
            <textarea
              rows={3}
              value={state.keyPem}
              onChange={(event) =>
                setState((prev) => ({ ...prev, keyPem: event.target.value, error: "" }))
              }
              placeholder={
                isEncrypt
                  ? "粘贴 -----BEGIN PUBLIC KEY----- …"
                  : "粘贴 -----BEGIN PRIVATE KEY----- …"
              }
              aria-label={`${keyLabel} PEM 文本`}
              className="block w-full resize-y bg-transparent px-3.5 py-2.5 font-mono text-[11.5px] leading-relaxed text-[var(--foreground)] placeholder:text-[var(--muted-foreground)]/70 focus:outline-none"
            />
            {state.keyPem.trim() && (
              <div className="flex items-center justify-between border-t border-[var(--border)]/70 bg-[var(--bg)]/40 px-3.5 py-1.5 text-[11px] text-[var(--muted-foreground)]">
                <span>{pemHasHeader ? "已识别 PEM 格式头" : "请确保包含完整的 BEGIN/END 头部"}</span>
                <button
                  type="button"
                  onClick={() => setState((prev) => ({ ...prev, keyPem: "", error: "" }))}
                  className="cursor-pointer hover:text-[var(--foreground)]"
                >
                  清空
                </button>
              </div>
            )}
          </div>
        )}
      </section>

      {/* 区块 2：待处理内容（分段开关独立顶置齐左，不与卡片内边距叠加） */}
      <div className="space-y-2.5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <SegmentedControl<CipherInputMode>
            ariaLabel="输入方式"
            value={state.inputMode}
            options={[
              { value: "text", label: isEncrypt ? "加密文本" : "解密文本" },
              { value: "file", label: isEncrypt ? "加密文件" : "解密文件" },
            ]}
            onChange={(inputMode) => setState((prev) => ({ ...prev, inputMode, error: "" }))}
          />

          {state.inputMode === "text" ? (
            <div className="flex items-center gap-2.5 text-[11.5px] text-[var(--muted-foreground)]">
              <span className="font-mono tabular-nums">{state.textInput.length} 字符</span>
              {state.textInput && (
                <button
                  type="button"
                  onClick={() =>
                    setState((prev) => ({
                      ...prev,
                      textInput: "",
                      textResult: "",
                      textResultBinaryBytes: null,
                      error: "",
                    }))
                  }
                  className="cursor-pointer hover:text-[var(--foreground)]"
                >
                  清空
                </button>
              )}
            </div>
          ) : state.filePath ? (
            <FilePickActions size="sm" fileLabel="更换文件…" onPickFiles={handlePickDataFile} />
          ) : (
            <span className="text-[11.5px] text-[var(--muted-foreground)]">
              RSA + AES 混合加密，支持任意大小
            </span>
          )}
        </div>

        <section className="overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_1px_2px_rgba(15,23,42,0.03)]">
          {state.inputMode === "text" ? (
            <textarea
              rows={5}
              value={state.textInput}
              onChange={(event) =>
                setState((prev) => ({ ...prev, textInput: event.target.value, error: "" }))
              }
              placeholder={isEncrypt ? "输入要加密的明文内容…" : "粘贴 Base64 密文…"}
              aria-label={isEncrypt ? "待加密明文" : "待解密密文"}
              className={cn(
                "block w-full resize-y bg-transparent px-3.5 py-3 text-[13px] leading-relaxed text-[var(--foreground)] placeholder:text-[var(--muted-foreground)] focus:outline-none",
                !isEncrypt && "font-mono text-[12px]",
              )}
            />
          ) : state.filePath ? (
            <div>
              <div className="group flex items-center gap-2.5 px-3.5 py-3 transition-colors hover:bg-[var(--surface-hover)]/45">
                <ArtIcon kind="file" className="h-[18px] w-[18px]" />
                <div className="min-w-0 flex-1">
                  <div className="truncate text-[13.5px] font-medium text-[var(--foreground)]">
                    {displayLeafName(state.filePath)}
                  </div>
                  <div className="mt-0.5 select-text break-all font-mono text-[11px] text-[var(--muted-foreground)]">
                    {state.filePath}
                  </div>
                </div>
                <div className="relative flex h-6 min-w-[60px] shrink-0 items-center justify-end">
                  <span className="font-mono text-[11.5px] tabular-nums text-[var(--muted-foreground)] transition-opacity duration-120 group-hover:opacity-0">
                    {!isNull(state.fileSize) ? humanSize(state.fileSize) : "—"}
                  </span>
                  <button
                    type="button"
                    onClick={() =>
                      setState((prev) => ({
                        ...prev,
                        filePath: "",
                        fileSize: null,
                        fileResult: null,
                        error: "",
                      }))
                    }
                    aria-label="移除文件"
                    title="清除"
                    className="absolute right-0 flex h-6 w-6 translate-x-1 cursor-pointer items-center justify-center rounded-md opacity-0 transition-all duration-120 group-hover:translate-x-0 group-hover:opacity-100 hover:scale-125"
                  >
                    <ArtIcon kind="remove-badge" className="h-[15px] w-[15px]" />
                  </button>
                </div>
              </div>

              <div className="space-y-2 border-t border-[var(--border)]/80 bg-[var(--bg)]/45 px-3.5 py-2.5">
                {plannedOutput && (
                  <div className="flex items-center gap-2 text-[11.5px] text-[var(--muted-foreground)]">
                    <span className="shrink-0">输出产物</span>
                    <span className="truncate rounded-md bg-[var(--surface)] px-2 py-0.5 font-mono text-[11.5px] text-[var(--foreground)]">
                      {displayLeafName(plannedOutput)}
                    </span>
                  </div>
                )}
                <OutputDirField
                  value={state.outDirOverride}
                  onChange={(outDirOverride) => setState((prev) => ({ ...prev, outDirOverride }))}
                  onPickDir={handlePickOutDir}
                  defaultDir={defaultOutDir}
                />
              </div>
            </div>
          ) : (
            <div className="flex flex-col items-center justify-center gap-2.5 px-6 py-9 text-center">
              <div className="flex h-10 w-10 items-center justify-center rounded-xl bg-[color-mix(in_srgb,var(--primary)_10%,transparent)] text-[var(--primary)]">
                <Upload className="h-5 w-5" />
              </div>
              <div className="space-y-0.5">
                <div className="text-[13.5px] font-medium text-[var(--foreground)]">
                  {isEncrypt ? "拖入待加密文件" : "拖入 .enc 密文文件"}
                </div>
                <p className="text-[12px] text-[var(--muted-foreground)]">
                  {isEncrypt ? "也可直接把 .pem 公钥一同拖入窗口" : "还原后的文件自动防覆盖编号"}
                </p>
              </div>
              <div className="pt-1">
                <FilePickActions
                  size="md"
                  fileLabel={isEncrypt ? "选择文件…" : "选择密文文件…"}
                  onPickFiles={handlePickDataFile}
                />
              </div>
            </div>
          )}
        </section>
      </div>

      {state.error && (
        <div className="rounded-xl border border-[color-mix(in_srgb,var(--danger)_40%,var(--border))] bg-[color-mix(in_srgb,var(--danger)_7%,var(--surface))] px-3.5 py-2.5 text-[12.5px] text-[var(--danger)]">
          {state.error}
        </div>
      )}

      {/* 主操作行 */}
      <div className="flex flex-wrap items-center gap-3 pt-0.5">
        <Button variant="primary" size="lg" disabled={!canRun} onClick={() => void handleRun()}>
          {running ? (
            <>
              <Loader2 className="h-4 w-4 animate-spin" />
              {isEncrypt ? "正在加密…" : "正在解密…"}
            </>
          ) : isEncrypt ? (
            <>
              <Lock className="h-4 w-4" />
              {state.inputMode === "text" ? "开始加密" : "加密文件"}
            </>
          ) : (
            <>
              <Unlock className="h-4 w-4" />
              {state.inputMode === "text" ? "开始解密" : "解密文件"}
            </>
          )}
        </Button>
        {!keyReady && (
          <span className="text-[12px] text-[var(--muted-foreground)]">
            请先在上方配置{keyLabel}
          </span>
        )}
      </div>

      {/* 文本模式结果卡 */}
      {state.inputMode === "text" && state.textResult && (
        <section className="overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_1px_2px_rgba(15,23,42,0.03)]">
          <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border)]/80 bg-[color-mix(in_srgb,var(--success)_6%,var(--surface))] px-3.5 py-2">
            <span className="inline-flex items-center gap-1.5 text-[12.5px] font-medium text-[var(--foreground)]">
              <ArtIcon kind="done" className="h-4 w-4" />
              {isEncrypt
                ? "密文结果（Base64）"
                : !isNull(state.textResultBinaryBytes)
                  ? `二进制结果（${humanSize(state.textResultBinaryBytes)}，Base64 展示）`
                  : "明文结果"}
            </span>
            <div className="flex items-center gap-1">
              <Button
                variant="ghost"
                size="sm"
                onClick={() =>
                  void handleCopyResult(state.textResult, isEncrypt ? "密文" : "明文")
                }
              >
                {copiedResult ? (
                  <Check className="h-3.5 w-3.5 text-[var(--success)]" />
                ) : (
                  <Copy className="h-3.5 w-3.5" />
                )}
                复制
              </Button>
              {isEncrypt && (
                <Button
                  variant="outline"
                  size="sm"
                  onClick={() => handoffCipherText("decrypt", state.textResult)}
                >
                  送去解密
                  <ArrowRight className="h-3 w-3" />
                </Button>
              )}
            </div>
          </div>
          {!isNull(state.textResultBinaryBytes) && (
            <div className="border-b border-[var(--border)]/70 bg-[color-mix(in_srgb,var(--warning)_7%,var(--surface))] px-3.5 py-2 text-[12px] text-[var(--warning)]">
              该密文还原为非 UTF-8 二进制内容，若需落盘还原原文件请切至「解密文件」。
            </div>
          )}
          <pre className="max-h-[200px] select-text overflow-auto whitespace-pre-wrap break-all bg-[var(--bg)]/50 px-3.5 py-3 font-mono text-[12px] leading-relaxed text-[var(--foreground)]">
            {state.textResult}
          </pre>
        </section>
      )}

      {/* 文件模式结果卡 */}
      {state.inputMode === "file" && state.fileResult && (
        <section className="overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)] shadow-[0_1px_2px_rgba(15,23,42,0.03)]">
          <div className="flex items-center justify-between border-b border-[var(--border)]/80 bg-[color-mix(in_srgb,var(--success)_7%,var(--surface))] px-3.5 py-2">
            <span className="inline-flex items-center gap-1.5 text-[12.5px] font-medium text-[var(--success)]">
              <ArtIcon kind="done" className="h-4 w-4" />
              {isEncrypt ? "文件加密完成" : "文件解密完成"}
            </span>
            {state.fileResult.sizeBytes > 0 && (
              <span className="font-mono text-[11.5px] tabular-nums text-[var(--muted-foreground)]">
                {humanSize(state.fileResult.sizeBytes)}
              </span>
            )}
          </div>
          <div className="space-y-1 px-3.5 py-2.5">
            <div className="flex items-center justify-between gap-2">
              <div className="flex min-w-0 items-center gap-2">
                <ArtIcon kind="file" className="h-4 w-4" />
                <span className="truncate font-mono text-[13px] font-medium text-[var(--foreground)]">
                  {displayLeafName(state.fileResult.output)}
                </span>
              </div>
              <div className="flex shrink-0 items-center gap-1">
                <Button
                  variant="ghost"
                  size="sm"
                  title="复制产物路径"
                  aria-label="复制产物路径"
                  onClick={() => void handleCopyResult(state.fileResult!.output, "产物路径")}
                >
                  {copiedResult ? (
                    <Check className="h-3.5 w-3.5 text-[var(--success)]" />
                  ) : (
                    <Copy className="h-3.5 w-3.5" />
                  )}
                </Button>
                <Button
                  variant="ghost"
                  size="sm"
                  title="在文件夹中显示"
                  aria-label="在文件夹中显示"
                  onClick={() =>
                    void revealPathInExplorer(state.fileResult!.output).catch((error) =>
                      pushToast("error", String(error)),
                    )
                  }
                >
                  <FolderOpen className="h-3.5 w-3.5" />
                </Button>
                {isEncrypt && (
                  <Button
                    variant="outline"
                    size="sm"
                    onClick={() => void handoffCipherFile("decrypt", state.fileResult!.output)}
                  >
                    去解密
                    <ArrowRight className="h-3 w-3" />
                  </Button>
                )}
              </div>
            </div>
            <div className="pl-6 select-text break-all font-mono text-[11px] text-[var(--muted-foreground)]">
              {state.fileResult.output}
            </div>
          </div>
        </section>
      )}
    </PageContainer>
  );
}

/** 公钥加密页 */
export function EncryptPage() {
  return <CipherStudioPage direction="encrypt" />;
}

/** 私钥解密页 */
export function DecryptPage() {
  return <CipherStudioPage direction="decrypt" />;
}
