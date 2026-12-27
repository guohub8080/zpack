import { humanSize } from "@/lib/format";
import type { EngineReply } from "@/types/app";
import { isNumber, isPlainObject, isString } from "es-toolkit/predicate";

/** 内容清单每页固定展示条数 */
export const ARCHIVE_PAGE_SIZE = 100;

/** 校验未通过时最多展示的失败明细条数 */
export const ARCHIVE_FAILURES_SHOWN = 3;

/** 超过该条目数时在内容清单头行展示筛选输入框 */
export const ARCHIVE_FILTER_THRESHOLD = 10;

/** 归档预览不可用兜底文案 */
const UNAVAILABLE_MESSAGE = "预览不可用";

/** 引擎成功但未返回格式字段时的兜底文案 */
const UNREADABLE_MESSAGE = "无法读取归档";

/** 单文件压缩流无内容清单时的判定关键字 */
const NO_LISTING_KEYWORD = "没有内容清单";

/** 加密头归档未提供密码时的判定关键字 */
const LOCKED_KEYWORD = "归档已加密";

/** 归档密码错误时的判定关键字 */
const WRONG_PASSWORD_KEYWORD = "密码错误";

export interface ArchiveEntry {
  /** 归档内部逻辑路径（协议分隔符恒为 `/`） */
  name: string;
  size: number;
  isDir: boolean;
  encrypted: boolean;
}

export interface ArchiveListing {
  format: string;
  fileCount: number;
  dirCount: number;
  totalBytes: number;
  archiveSize: number;
  encrypted: boolean;
  entries: ArchiveEntry[];
  /** 空串表示列出成功 */
  error: string;
}

export type ArchiveCheckState =
  | { status: "idle" }
  | { status: "running" }
  | { status: "passed"; testedEntries: number }
  | { status: "failed"; message: string; failures: string[] };

export interface PaginatedArchiveEntries {
  rows: ArchiveEntry[];
  matching: number;
  page: number;
  pageSize: number;
  totalPages: number;
  startIndex: number;
  endIndex: number;
}

export type PaginationToken = number | "ellipsis-left" | "ellipsis-right";

function failedListing(error: string): ArchiveListing {
  return {
    format: "",
    fileCount: 0,
    dirCount: 0,
    totalBytes: 0,
    archiveSize: 0,
    encrypted: false,
    entries: [],
    error,
  };
}

function readCountField(record: Record<string, unknown>, fieldName: string): number {
  const value = record[fieldName];
  return isNumber(value) && Number.isFinite(value) && value >= 0 ? value : 0;
}

function parseEntryRecord(rawItem: unknown): ArchiveEntry | null {
  if (!isPlainObject(rawItem)) {
    return null;
  }
  const record = rawItem as Record<string, unknown>;
  if (!isString(record.name)) {
    return null;
  }
  return {
    name: record.name,
    size: readCountField(record, "size"),
    isDir: record.is_dir === true,
    encrypted: record.encrypted === true,
  };
}

/** 按归档逻辑路径逐段不分大小写排序（文件夹排在同名文件前，与文件管理器一致） */
function compareEntryPath(left: ArchiveEntry, right: ArchiveEntry): number {
  const leftParts = left.name.toLowerCase().split("/");
  const rightParts = right.name.toLowerCase().split("/");
  const sharedLen = Math.min(leftParts.length, rightParts.length);
  for (let idx = 0; idx < sharedLen; idx += 1) {
    if (leftParts[idx] !== rightParts[idx]) {
      return leftParts[idx] < rightParts[idx] ? -1 : 1;
    }
  }
  if (leftParts.length !== rightParts.length) {
    return leftParts.length - rightParts.length;
  }
  if (left.isDir !== right.isDir) {
    return left.isDir ? -1 : 1;
  }
  return left.name < right.name ? -1 : left.name > right.name ? 1 : 0;
}

/** 将 `zpack list` 的引擎回执解析为已排序的归档清单 */
export function parseArchiveListing(reply: EngineReply): ArchiveListing {
  if (reply.exit_code !== 0) {
    return failedListing(reply.error_info?.trim() || UNAVAILABLE_MESSAGE);
  }
  if (!reply.data) {
    return failedListing(UNREADABLE_MESSAGE);
  }
  try {
    const parsed = JSON.parse(reply.data) as Record<string, unknown>;
    if (!parsed || !isString(parsed.format) || parsed.format.length === 0) {
      return failedListing(UNREADABLE_MESSAGE);
    }
    const rawEntries = Array.isArray(parsed.entries) ? parsed.entries : [];
    const entries: ArchiveEntry[] = [];
    for (const rawItem of rawEntries) {
      const entry = parseEntryRecord(rawItem);
      if (entry) {
        entries.push(entry);
      }
    }
    entries.sort(compareEntryPath);
    return {
      format: parsed.format,
      fileCount: readCountField(parsed, "file_count"),
      dirCount: readCountField(parsed, "dir_count"),
      totalBytes: readCountField(parsed, "total_uncompressed"),
      archiveSize: readCountField(parsed, "archive_size"),
      encrypted: parsed.encrypted === true,
      entries,
      error: "",
    };
  } catch {
    return failedListing(UNREADABLE_MESSAGE);
  }
}

/** 将 `zpack test` 的引擎回执解析为完整性校验结论 */
export function parseArchiveCheck(reply: EngineReply): ArchiveCheckState {
  let failures: string[] = [];
  let testedEntries = 0;
  if (reply.data) {
    try {
      const parsed = JSON.parse(reply.data) as Record<string, unknown>;
      testedEntries = readCountField(parsed, "tested_entries");
      if (Array.isArray(parsed.failures)) {
        failures = parsed.failures.filter(
          (item): item is string => isString(item) && item.length > 0,
        );
      }
    } catch {
      // 保留空明细，走下方 error_info 兜底
    }
  }
  if (reply.exit_code === 0 && failures.length === 0) {
    return { status: "passed", testedEntries };
  }
  const message =
    failures.length > 0
      ? `${failures.length} 处没通过`
      : reply.error_info?.trim() || UNAVAILABLE_MESSAGE;
  return { status: "failed", message, failures };
}

/** 归档清单是否属于单文件压缩流（无目录清单但不算归档损坏） */
export function listingHasNoEntries(listing: ArchiveListing): boolean {
  return listing.error.includes(NO_LISTING_KEYWORD);
}

/** 归档是否已加密或引擎提示需要/错误密码 */
export function listingNeedsPassword(listing: ArchiveListing | null): boolean {
  if (!listing) {
    return false;
  }
  return (
    listing.encrypted ||
    listing.error.includes(LOCKED_KEYWORD) ||
    listing.error.includes(WRONG_PASSWORD_KEYWORD) ||
    listing.error.includes("加密") ||
    listing.error.includes("密码")
  );
}

/** 组装归档体检摘要文案 */
export function formatListingSummary(listing: ArchiveListing): string {
  if (listing.error) {
    return listing.error;
  }
  const segments: string[] = [`${listing.format.toUpperCase()}`, `${listing.fileCount} 个文件`];
  if (listing.dirCount > 0) {
    segments.push(`${listing.dirCount} 个文件夹`);
  }
  segments.push(`解压后 ${humanSize(listing.totalBytes)}`);
  segments.push(`归档 ${humanSize(listing.archiveSize)}`);
  if (listing.encrypted) {
    segments.push("已加密");
  }
  return segments.join(" · ");
}

/** 清单里展示的条目名称：文件夹补齐尾斜杠以统一 zip / tar 观感 */
export function formatArchiveEntryLabel(entry: ArchiveEntry): string {
  if (entry.isDir && !entry.name.endsWith("/")) {
    return `${entry.name}/`;
  }
  return entry.name;
}

/** 清单里展示的条目体积：文件夹留空，文件展示人读大小 */
export function formatArchiveEntrySize(entry: ArchiveEntry): string {
  return entry.isDir ? "" : humanSize(entry.size);
}

/** 按关键词过滤匹配条目（不截断，供分页切片复用） */
export function filterArchiveEntries(
  entries: ArchiveEntry[],
  query: string,
): ArchiveEntry[] {
  const normalized = query.trim().toLowerCase();
  if (normalized.length === 0) {
    return entries;
  }
  return entries.filter((entry) => entry.name.toLowerCase().includes(normalized));
}

/** 对已过滤条目做分页切片（每页固定 100 条，自动将越界页码钳制到合法区间 `[1, totalPages]`） */
export function paginateArchiveEntries(
  matched: ArchiveEntry[],
  requestedPage: number,
  pageSize: number = ARCHIVE_PAGE_SIZE,
): PaginatedArchiveEntries {
  const safePageSize = Math.max(1, Math.trunc(pageSize));
  const matching = matched.length;
  if (matching === 0) {
    return {
      rows: [],
      matching: 0,
      page: 1,
      pageSize: safePageSize,
      totalPages: 1,
      startIndex: 0,
      endIndex: 0,
    };
  }
  const totalPages = Math.max(1, Math.ceil(matching / safePageSize));
  const page = Math.min(totalPages, Math.max(1, Math.trunc(requestedPage) || 1));
  const sliceStart = (page - 1) * safePageSize;
  const sliceEnd = Math.min(matching, sliceStart + safePageSize);
  return {
    rows: matched.slice(sliceStart, sliceEnd),
    matching,
    page,
    pageSize: safePageSize,
    totalPages,
    startIndex: sliceStart + 1,
    endIndex: sliceEnd,
  };
}

/** 生成紧凑页码序列（例如 `1 … 14 15 16 … 29`） */
export function buildPaginationTokens(
  currentPage: number,
  totalPages: number,
): PaginationToken[] {
  if (totalPages <= 7) {
    return Array.from({ length: totalPages }, (_, idx) => idx + 1);
  }
  const tokens: PaginationToken[] = [1];
  const windowStart = Math.max(2, Math.min(currentPage - 1, totalPages - 4));
  const windowEnd = Math.min(totalPages - 1, Math.max(currentPage + 1, 5));

  if (windowStart > 2) {
    tokens.push("ellipsis-left");
  }
  for (let pageNum = windowStart; pageNum <= windowEnd; pageNum += 1) {
    tokens.push(pageNum);
  }
  if (windowEnd < totalPages - 1) {
    tokens.push("ellipsis-right");
  }
  tokens.push(totalPages);
  return tokens;
}

/** 超过展示上限的校验失败明细提示 */
export function formatUnshownFailures(failures: string[]): string | null {
  const remaining = failures.length - ARCHIVE_FAILURES_SHOWN;
  return remaining > 0 ? `…另有 ${remaining} 条没通过的明细` : null;
}

/** 组装传给 `zpack list` / `zpack test` 的参数列表 */
export function buildArchiveArgs(
  command: "list" | "test",
  archivePath: string,
  password: string,
): string[] {
  const args = [command, archivePath];
  if (password.length > 0) {
    args.push("--password", password);
  }
  return args;
}
