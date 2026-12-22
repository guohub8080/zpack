import { basename, extname } from "pathe";

const SIZE_UNITS = ["B", "KB", "MB", "GB", "TB"] as const;
const SIZE_STEP = 1024;
const SECONDS_PER_MINUTE = 60;
const SECONDS_PER_HOUR = 3600;
const VOLUME_ID_MAX_CHARS = 30;
const FALLBACK_VOLUME_ID = "ZPACK";

/** 人读体积：整数位不带小数（3GB / 5MB），否则一位小数（2.3MB） */
export function humanSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) {
    return "0B";
  }
  let value = bytes;
  let unitIndex = 0;
  while (value >= SIZE_STEP && unitIndex < SIZE_UNITS.length - 1) {
    value /= SIZE_STEP;
    unitIndex += 1;
  }
  if (unitIndex === 0) {
    return `${Math.round(bytes)}B`;
  }
  let rounded = Math.round(value * 10) / 10;
  while (rounded >= SIZE_STEP && unitIndex < SIZE_UNITS.length - 1) {
    rounded /= SIZE_STEP;
    unitIndex += 1;
  }
  const text = Number.isInteger(rounded) ? rounded.toFixed(0) : rounded.toFixed(1);
  return `${text}${SIZE_UNITS[unitIndex]}`;
}

/** 人读用时：6秒、1分20秒、2小时5分 */
export function humanDuration(seconds: number): string {
  const total = Math.max(1, Math.ceil(seconds));
  if (total < SECONDS_PER_MINUTE) {
    return `${total}秒`;
  }
  if (total < SECONDS_PER_HOUR) {
    const minutes = Math.floor(total / SECONDS_PER_MINUTE);
    const remainSeconds = total % SECONDS_PER_MINUTE;
    return `${minutes}分${remainSeconds}秒`;
  }
  const hours = Math.floor(total / SECONDS_PER_HOUR);
  const minutes = Math.floor((total % SECONDS_PER_HOUR) / SECONDS_PER_MINUTE);
  return `${hours}小时${minutes}分`;
}

/** 从跨平台路径提取末尾展示名称（全程委托 `pathe` 跨平台路径库与标准 `URL`，零手写斜杠正则） */
export function displayLeafName(rawPath: string): string {
  try {
    const parsedUrl = new URL(rawPath);
    if (parsedUrl.protocol === "smb:" || parsedUrl.protocol === "cifs:") {
      const rawLeaf = basename(parsedUrl.pathname) || parsedUrl.hostname;
      try {
        return decodeURIComponent(rawLeaf);
      } catch {
        return rawLeaf;
      }
    }
  } catch {
    // 非 URL 协议的常规本地或 UNC 路径，交给 pathe.basename 处理
  }
  return basename(rawPath) || rawPath;
}

/** 提取默认包名（经 `pathe` 剥离末段最后一个扩展名，保留 `.bashrc` 等纯点文件名） */
export function displayStem(rawPath: string): string {
  const leaf = displayLeafName(rawPath);
  const ext = extname(leaf);
  if (!ext || ext === leaf) {
    return leaf;
  }
  return basename(leaf, ext);
}

/** 预览引擎清洗后的 ISO9660 / UDF 光盘卷标 */
export function sanitizeVolumeId(raw: string): string {
  let cleaned = raw
    .trim()
    .toUpperCase()
    .replace(/[^A-Z0-9_]/g, "");
  cleaned = cleaned.replace(/^_+/, "").replace(/_+$/, "");
  if (cleaned.length === 0) {
    return FALLBACK_VOLUME_ID;
  }
  return cleaned.slice(0, VOLUME_ID_MAX_CHARS);
}

/** 判断用户输入的卷标是否包含会被清洗或截断的字符 */
export function volumeIdIsMangled(raw: string): boolean {
  const typed = raw.trim();
  return typed.length > 0 && sanitizeVolumeId(typed) !== typed.toUpperCase();
}
