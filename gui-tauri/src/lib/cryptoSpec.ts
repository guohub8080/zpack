import type { FileDialogFilter } from "@/lib/bridge";

/** RSA 密钥强度档位（与 `zpack crypto genkey --bits` 一致） */
export type RsaKeyBits = "1024" | "2048" | "4096";

/** RSA 密钥保存方式 */
export type KeySaveMode = "file" | "memory";

/** 加密 / 解密输入形态 */
export type CipherInputMode = "text" | "file";

/** 加密 / 解密密钥提供方式 */
export type CipherKeySource = "file" | "paste";

/** Base64 工作模式 */
export type Base64WorkMode = "text" | "file";

/** 文件哈希工作模式 */
export type HashWorkMode = "compute" | "manifest";

/** 支持的哈希算法名（与 `zpack hash --algorithm` 一致） */
export type HashAlgorithmId =
  | "sha256"
  | "md5"
  | "sha1"
  | "sha512"
  | "sha384"
  | "sha224"
  | "crc32";

/** 随机生成模式 */
export type RandomMode = "password" | "uuid";

/** UUID 格式变体 */
export type UuidFormatVariant = "standard" | "upper" | "no-dash" | "upper-no-dash";

/** 生成数量快捷选项 */
export type RandomCountPreset = "1" | "5" | "10" | "20";

/** RSA 强度选项表 */
export const RSA_BITS_OPTIONS: { value: RsaKeyBits; label: string; hint: string }[] = [
  { value: "1024", label: "1024 位", hint: "兼容旧系统，生成最快" },
  { value: "2048", label: "2048 位", hint: "默认推荐 · 安全与速度均衡" },
  { value: "4096", label: "4096 位", hint: "最高强度 · 生成约需数秒" },
];

/** 密钥文件选择过滤器 */
export const PEM_KEY_DIALOG_FILTERS: FileDialogFilter[] = [
  { name: "PEM 密钥文件", extensions: ["pem", "key", "pub", "crt"] },
];

/** 校验清单选择过滤器 */
export const HASH_MANIFEST_DIALOG_FILTERS: FileDialogFilter[] = [
  { name: "哈希校验清单", extensions: ["sha256", "sha512", "sha1", "md5", "txt", "sum", "checksums"] },
];

/** 哈希算法规格表（顺序按日常使用频率排布） */
export const HASH_ALGORITHM_SPECS: {
  value: HashAlgorithmId;
  label: string;
  hexLength: number;
  hint: string;
}[] = [
  { value: "sha256", label: "SHA-256", hexLength: 64, hint: "64 位 · 推荐" },
  { value: "md5", label: "MD5", hexLength: 32, hint: "32 位 · 通用" },
  { value: "sha1", label: "SHA-1", hexLength: 40, hint: "40 位" },
  { value: "sha512", label: "SHA-512", hexLength: 128, hint: "128 位" },
  { value: "sha384", label: "SHA-384", hexLength: 96, hint: "96 位" },
  { value: "sha224", label: "SHA-224", hexLength: 56, hint: "56 位" },
  { value: "crc32", label: "CRC32", hexLength: 8, hint: "8 位 · 极速" },
];

/** 随机密码内置字符类（与 `zpack crypto password` 四项开关对应） */
export const PASSWORD_CHARSET_SPECS: {
  key: "lower" | "upper" | "digit" | "symbol";
  label: string;
  sample: string;
  flag: string;
  size: number;
}[] = [
  { key: "lower", label: "小写字母", sample: "a–z", flag: "--lower", size: 26 },
  { key: "upper", label: "大写字母", sample: "A–Z", flag: "--upper", size: 26 },
  { key: "digit", label: "数字", sample: "0–9", flag: "--digit", size: 10 },
  { key: "symbol", label: "常用符号", sample: "!@#$…", flag: "--symbol", size: 24 },
];

/** 自定义符号精细分组（勾选后并入 `--charset`；与 `rust-gui` 五组铺满 32 个 ASCII 符号同源） */
export const PASSWORD_SYMBOL_GROUPS: {
  id: string;
  label: string;
  chars: string;
}[] = [
  { id: "punct", label: "标点", chars: ".,:;!?" },
  { id: "brackets", label: "括号", chars: "()[]{}<>" },
  { id: "math", label: "运算", chars: "+-=*/\\^_|~" },
  { id: "quotes", label: "引号", chars: "'\"`" },
  { id: "currency", label: "货币等", chars: "$#@%&" },
];

/** 常用密码长度快捷档 */
export const PASSWORD_LENGTH_CHIPS: number[] = [8, 12, 16, 24, 32, 64];

/** UUID 形态选项 */
export const UUID_FORMAT_OPTIONS: { value: UuidFormatVariant; label: string }[] = [
  { value: "standard", label: "标准小写" },
  { value: "upper", label: "全大写" },
  { value: "no-dash", label: "无连字符" },
  { value: "upper-no-dash", label: "大写无连字符" },
];

/** 生成数量快捷档 */
export const RANDOM_COUNT_OPTIONS: { value: RandomCountPreset; label: string }[] = [
  { value: "1", label: "1 条" },
  { value: "5", label: "5 条" },
  { value: "10", label: "10 条" },
  { value: "20", label: "20 条" },
];

/** 生成密钥成功载荷 */
export interface GeneratedKeypairResult {
  mode: KeySaveMode;
  bits: RsaKeyBits;
  publicKey: string;
  privateKey: string;
  publicB64?: string;
  privateB64?: string;
}

/** 加密 / 解密文件模式产出 */
export interface CipherFileResult {
  output: string;
  sizeBytes: number;
}

/** Base64 历史记录条目 */
export interface Base64Record {
  id: string;
  from: string;
  to: string;
  encoded: boolean;
  isBinary?: boolean;
  byteCount?: number;
}

/** 单条文件哈希结果 */
export interface HashResultItem {
  path: string;
  sizeBytes: number;
  hash: string;
  algorithm: string;
  expected?: string;
  matched?: boolean;
}

/** 校验清单核验结果 */
export interface HashManifestCheckReport {
  manifestPath: string;
  checked: number;
  matched: number;
  mismatched: {
    path: string;
    algorithm: string;
    expected: string;
    actual: string;
  }[];
  missing: string[];
}

/** 解析 `zpack crypto genkey` 返回的 JSON */
export function parseGenkeyResult(
  rawJson: string | null,
  mode: KeySaveMode,
  fallbackBits: RsaKeyBits,
): GeneratedKeypairResult | null {
  if (!rawJson) {
    return null;
  }
  try {
    const parsed = JSON.parse(rawJson) as Record<string, unknown>;
    const publicKey = typeof parsed.public_key === "string" ? parsed.public_key : "";
    const privateKey = typeof parsed.private_key === "string" ? parsed.private_key : "";
    if (!publicKey || !privateKey) {
      return null;
    }
    const bitsNum = typeof parsed.bits === "number" ? String(parsed.bits) : fallbackBits;
    const bits: RsaKeyBits =
      bitsNum === "1024" || bitsNum === "2048" || bitsNum === "4096" ? bitsNum : fallbackBits;
    return {
      mode,
      bits,
      publicKey,
      privateKey,
      publicB64: typeof parsed.public_b64 === "string" ? parsed.public_b64 : undefined,
      privateB64: typeof parsed.private_b64 === "string" ? parsed.private_b64 : undefined,
    };
  } catch {
    return null;
  }
}

/** 解析 `file_output_json`（crypto encrypt/decrypt --output 与 base64 --output 共用） */
export function parseFileOutputResult(rawJson: string | null): CipherFileResult | null {
  if (!rawJson) {
    return null;
  }
  try {
    const parsed = JSON.parse(rawJson) as Record<string, unknown>;
    const output = typeof parsed.output === "string" ? parsed.output : "";
    const sizeBytes = typeof parsed.size_bytes === "number" ? parsed.size_bytes : 0;
    return output ? { output, sizeBytes } : null;
  } catch {
    return null;
  }
}

/** 解析 `zpack hash` 计算或单文件校验 JSON */
export function parseHashComputeResult(rawJson: string | null): HashResultItem[] {
  if (!rawJson) {
    return [];
  }
  try {
    const parsed = JSON.parse(rawJson) as Record<string, unknown>;
    const algorithm = typeof parsed.algorithm === "string" ? parsed.algorithm.toUpperCase() : "SHA256";
    // 单文件校验模式（`--expect`）返回顶层对象
    if (typeof parsed.is_match === "boolean" && typeof parsed.hash === "string") {
      return [
        {
          path: typeof parsed.path === "string" ? parsed.path : "",
          sizeBytes: typeof parsed.size_bytes === "number" ? parsed.size_bytes : 0,
          hash: parsed.hash,
          algorithm,
          expected: typeof parsed.expected === "string" ? parsed.expected : undefined,
          matched: parsed.is_match,
        },
      ];
    }
    // 批量计算模式返回 `{ algorithm, files: [...] }`
    const rawFiles = Array.isArray(parsed.files) ? parsed.files : [];
    const results: HashResultItem[] = [];
    for (const item of rawFiles) {
      if (!item || typeof item !== "object") {
        continue;
      }
      const record = item as Record<string, unknown>;
      if (typeof record.hash !== "string") {
        continue;
      }
      results.push({
        path: typeof record.path === "string" ? record.path : "",
        sizeBytes: typeof record.size_bytes === "number" ? record.size_bytes : 0,
        hash: record.hash,
        algorithm,
      });
    }
    return results;
  } catch {
    return [];
  }
}

/** 解析 `zpack hash --check <清单>` 返回的批量校验报告 */
export function parseHashManifestCheck(
  rawJson: string | null,
  manifestPath: string,
): HashManifestCheckReport | null {
  if (!rawJson) {
    return null;
  }
  try {
    const parsed = JSON.parse(rawJson) as Record<string, unknown>;
    if (typeof parsed.checked !== "number") {
      return null;
    }
    const rawMismatched = Array.isArray(parsed.mismatched) ? parsed.mismatched : [];
    const mismatched = rawMismatched
      .filter((item): item is Record<string, unknown> => Boolean(item && typeof item === "object"))
      .map((item) => ({
        path: typeof item.path === "string" ? item.path : "",
        algorithm: typeof item.algorithm === "string" ? item.algorithm.toUpperCase() : "",
        expected: typeof item.expected === "string" ? item.expected : "",
        actual: typeof item.actual === "string" ? item.actual : "",
      }));
    const rawMissing = Array.isArray(parsed.missing) ? parsed.missing : [];
    const missing = rawMissing.filter((item): item is string => typeof item === "string");
    return {
      manifestPath,
      checked: parsed.checked,
      matched: typeof parsed.matched === "number" ? parsed.matched : 0,
      mismatched,
      missing,
    };
  } catch {
    return null;
  }
}

/** 估算密码熵值与强度等级（仅作前端直觉反馈） */
export function estimatePasswordStrength(
  length: number,
  poolSize: number,
): { bits: number; label: string; tone: "danger" | "warning" | "primary" | "success" } {
  if (length <= 0 || poolSize <= 1) {
    return { bits: 0, label: "不可用", tone: "danger" };
  }
  const bits = Math.round(length * Math.log2(poolSize));
  if (bits < 45) {
    return { bits, label: "偏弱", tone: "danger" };
  }
  if (bits < 70) {
    return { bits, label: "中等", tone: "warning" };
  }
  if (bits < 100) {
    return { bits, label: "强", tone: "primary" };
  }
  return { bits, label: "极强", tone: "success" };
}

/** 计算 Base64 字符串解码后的原始字节长度（用于二进制结果提示） */
export function base64DecodedByteLength(b64: string): number {
  const cleaned = b64.replace(/\s+/g, "");
  if (!cleaned) {
    return 0;
  }
  const padding = cleaned.endsWith("==") ? 2 : cleaned.endsWith("=") ? 1 : 0;
  return Math.max(0, Math.floor((cleaned.length * 3) / 4) - padding);
}

/** 判断文件路径是否为常见 PEM 密钥文件（用于智能拖拽分流） */
export function isLikelyPemFile(filePath: string): boolean {
  const lower = filePath.trim().toLowerCase();
  return (
    lower.endsWith(".pem") ||
    lower.endsWith(".key") ||
    lower.endsWith(".pub") ||
    lower.endsWith(".crt")
  );
}
