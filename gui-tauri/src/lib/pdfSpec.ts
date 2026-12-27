import { runBriefCommand, type FileDialogFilter } from "@/lib/bridge";
import type { PdfInfoReport, PdfPageDetail } from "@/types/app";
import { isNull, isNumber, isPlainObject, isString } from "es-toolkit/predicate";
import { defaultTo } from "es-toolkit/compat";

export const PDF_DIALOG_FILTERS: FileDialogFilter[] = [
  { name: "PDF 文档", extensions: ["pdf"] },
];

export const OFFICE_DIALOG_FILTERS: FileDialogFilter[] = [
  {
    name: "旧版与带宏/模板 Office 文档",
    extensions: [
      "doc",
      "wps",
      "docm",
      "dotx",
      "dotm",
      "xls",
      "et",
      "xlsm",
      "xltx",
      "xltm",
      "ppt",
      "dps",
      "pptm",
      "ppsx",
      "potx",
      "potm",
      "ppsm",
    ],
  },
];

export const OFFICE_TO_PDF_DIALOG_FILTERS: FileDialogFilter[] = [
  {
    name: "Office / WPS / OpenDocument / OFD 文档",
    extensions: [
      "ofd",
      "doc",
      "docx",
      "wps",
      "rtf",
      "odt",
      "xls",
      "xlsx",
      "et",
      "ods",
      "ppt",
      "pptx",
      "dps",
      "odp",
    ],
  },
];

export const OFFICE_SHEET_DIALOG_FILTERS: FileDialogFilter[] = [
  {
    name: "表格与含表文档",
    extensions: [
      "xlsx",
      "xlsm",
      "xltx",
      "xls",
      "et",
      "ods",
      "csv",
      "tsv",
      "json",
      "md",
      "docx",
      "doc",
      "wps",
      "html",
      "htm",
    ],
  },
];

export const OFFICE_EXTRACT_DIALOG_FILTERS: FileDialogFilter[] = [
  {
    name: "Office / WPS / OpenDocument / OFD 文档",
    extensions: [
      "docx",
      "doc",
      "wps",
      "pptx",
      "ppt",
      "dps",
      "xlsx",
      "xls",
      "et",
      "odt",
      "odp",
      "ods",
      "ofd",
    ],
  },
];

export const OFFICE_CLEAN_DIALOG_FILTERS: FileDialogFilter[] = [
  {
    name: "OOXML 办公文档 (.docx/.docm/.xlsx/.xlsm/.pptx/.pptm)",
    extensions: [
      "docm",
      "docx",
      "dotm",
      "dotx",
      "xlsm",
      "xlsx",
      "xltm",
      "xltx",
      "pptm",
      "pptx",
      "ppsm",
      "ppsx",
      "potm",
      "potx",
    ],
  },
];

export const DOC_IMAGES_DIALOG_FILTERS: FileDialogFilter[] = [
  {
    name: "PDF 与 Office / WPS / ODF / OFD 文档",
    extensions: [
      "pdf",
      "docx",
      "docm",
      "dotx",
      "dotm",
      "doc",
      "wps",
      "pptx",
      "pptm",
      "ppsx",
      "ppsm",
      "potx",
      "potm",
      "ppt",
      "dps",
      "xlsx",
      "xlsm",
      "xltx",
      "xltm",
      "xls",
      "et",
      "odt",
      "ods",
      "odp",
      "ofd",
    ],
  },
];

export const FONT_DIALOG_FILTERS: FileDialogFilter[] = [
  {
    name: "字体与字体合集 (.ttf / .otf / .woff / .woff2 / .ttc / .otc)",
    extensions: ["ttf", "otf", "woff", "woff2", "ttc", "otc"],
  },
];

export const EBOOK_DIALOG_FILTERS: FileDialogFilter[] = [
  {
    name: "电子书、漫画与文本文档",
    extensions: [
      "epub",
      "mobi",
      "azw3",
      "azw",
      "fb2",
      "fbz",
      "cbz",
      "cbr",
      "cb7",
      "cbt",
      "txt",
      "md",
      "markdown",
      "html",
      "htm",
      "rtf",
    ],
  },
];

const POINTS_TO_MM = 0.3527777777777778;
const POINTS_PER_INCH = 72;

export function pointsToMm(points: number): number {
  return points * POINTS_TO_MM;
}

const KNOWN_PAPERS: { name: string; widthMm: number; heightMm: number }[] = [
  { name: "A3", widthMm: 297, heightMm: 420 },
  { name: "A4", widthMm: 210, heightMm: 297 },
  { name: "A5", widthMm: 148, heightMm: 210 },
  { name: "B5", widthMm: 176, heightMm: 250 },
  { name: "Letter", widthMm: 215.9, heightMm: 279.4 },
  { name: "Legal", widthMm: 215.9, heightMm: 355.6 },
];

/** 匹配已知标准纸型名（±4mm 容差）；非标准尺寸返回 `null`，避免与具体毫米数重复拼接 */
export function matchKnownPaperName(widthMm: number, heightMm: number): string | null {
  for (const paper of KNOWN_PAPERS) {
    if (
      Math.abs(widthMm - paper.widthMm) <= 4 &&
      Math.abs(heightMm - paper.heightMm) <= 4
    ) {
      return paper.name;
    }
    if (
      Math.abs(widthMm - paper.heightMm) <= 4 &&
      Math.abs(heightMm - paper.widthMm) <= 4
    ) {
      return `${paper.name} 横`;
    }
  }
  return null;
}

function formatSingleMm(mm: number, compact: boolean): string {
  if (compact || Math.abs(mm - Math.round(mm)) <= 0.25) {
    return String(Math.round(mm));
  }
  return mm.toFixed(1);
}

/** 格式化物理毫米宽高（如 `210×297 mm` 或 `215.9×279.4 mm`） */
export function formatMmDimensions(
  widthMm: number,
  heightMm: number,
  compact = false,
): string {
  return `${formatSingleMm(widthMm, compact)}×${formatSingleMm(heightMm, compact)} mm`;
}

/** 按毫米宽高识别常见纸型名（±4mm 容差）；识别不到则回落为 `WxH mm` */
export function identifyPaperLabel(widthMm: number, heightMm: number): string {
  return defaultTo(matchKnownPaperName(widthMm, heightMm), formatMmDimensions(widthMm, heightMm, true));
}

export function identifyPagePaperLabel(page: PdfPageDetail): string {
  return identifyPaperLabel(pointsToMm(page.widthPt), pointsToMm(page.heightPt));
}

export interface PageViewingMetrics {
  widthMm: number;
  heightMm: number;
  paperName: string | null;
  /** 紧凑物理尺寸（如 `210×297 mm`） */
  compactMmText: string;
  /** 精确物理尺寸（如 `210×297 mm` / `215.9×279.4 mm`） */
  exactMmText: string;
  /** 带标准纸型名的物理尺寸（如 `A4 · 210×297 mm`，非标纸型则仅 `185×260 mm`） */
  titledMmText: string;
  /** 仅当非文字页（`!page.text`）且检出光栅图像素时有值；文字页恒为 `null` */
  widthPx: number | null;
  heightPx: number | null;
  /** 折算等效平均分辨率（DPI）；文字页或无像素信息时为 `null` */
  dpi: number | null;
}

/**
 * 计算单页在当前相对旋转角（0 / -90 / 90 / 180）下的观看态物理尺寸与（仅限图片页的）像素分辨率。
 * 严格遵守规则：文字页（`page.text === true`）只展示实际物理毫米尺寸，绝不展示像素值。
 */
export function resolvePageViewingMetrics(
  page: PdfPageDetail,
  extraOrientation: PdfOrientation = 0,
): PageViewingMetrics {
  const isQuarterTurn = extraOrientation === 90 || extraOrientation === -90;
  const widthPt = isQuarterTurn ? page.heightPt : page.widthPt;
  const heightPt = isQuarterTurn ? page.widthPt : page.heightPt;
  const widthMm = pointsToMm(widthPt);
  const heightMm = pointsToMm(heightPt);
  const paperName = matchKnownPaperName(widthMm, heightMm);
  const compactMmText = formatMmDimensions(widthMm, heightMm, true);
  const exactMmText = formatMmDimensions(widthMm, heightMm, false);
  const titledMmText = paperName ? `${paperName} · ${exactMmText}` : exactMmText;

  let widthPx: number | null = null;
  let heightPx: number | null = null;
  let dpi: number | null = null;

  if (!page.text && !isNull(page.widthPx) && !isNull(page.heightPx) && page.widthPx > 0 && page.heightPx > 0) {
    widthPx = isQuarterTurn ? page.heightPx : page.widthPx;
    heightPx = isQuarterTurn ? page.widthPx : page.heightPx;
    if (widthPt > 0 && heightPt > 0) {
      const dpiX = widthPx / (widthPt / POINTS_PER_INCH);
      const dpiY = heightPx / (heightPt / POINTS_PER_INCH);
      const avgDpi = Math.round((dpiX + dpiY) * 0.5);
      if (Number.isFinite(avgDpi) && avgDpi > 0) {
        dpi = avgDpi;
      }
    }
  }

  return {
    widthMm,
    heightMm,
    paperName,
    compactMmText,
    exactMmText,
    titledMmText,
    widthPx,
    heightPx,
    dpi,
  };
}

export interface PdfInspectResult {
  ok: boolean;
  report: PdfInfoReport | null;
  error: string;
  needsPassword: boolean;
}

function readNum(obj: Record<string, unknown>, key: string): number {
  const val = obj[key];
  return isNumber(val) && Number.isFinite(val) ? val : 0;
}

function readStr(obj: Record<string, unknown>, key: string): string {
  const val = obj[key];
  return isString(val) ? val : "";
}

/** 经 `zpack pdf info <路径> --all-pages --quiet` 体检 PDF 元信息与逐页几何属性 */
export async function inspectPdfDocument(
  path: string,
  password = "",
): Promise<PdfInspectResult> {
  const args = ["pdf", "info", path, "--all-pages", "--quiet"];
  if (password) {
    args.push("--password", password);
  }
  try {
    const reply = await runBriefCommand(args);
    if (reply.exit_code !== 0) {
      const reason = reply.error_info?.trim() || `体检失败（退出码 ${reply.exit_code}）`;
      const needsPassword = reason.includes("密码") || reason.includes("加密");
      return { ok: false, report: null, error: reason, needsPassword };
    }
    if (!reply.data) {
      return { ok: false, report: null, error: "引擎未返回 PDF 元信息", needsPassword: false };
    }
    const parsed = JSON.parse(reply.data) as Record<string, unknown>;
    const rawPages = Array.isArray(parsed.pages) ? parsed.pages : [];
    const pages: PdfPageDetail[] = rawPages
      .filter((item): item is Record<string, unknown> => Boolean(isPlainObject(item)))
      .map((item) => {
        const isText = item.text === true;
        const rawWidthPx = readNum(item, "width_px");
        const rawHeightPx = readNum(item, "height_px");
        const hasImagePx = !isText && rawWidthPx > 0 && rawHeightPx > 0;
        return {
          page: readNum(item, "page"),
          widthPt: readNum(item, "width_pt"),
          heightPt: readNum(item, "height_pt"),
          rotation: readNum(item, "rotation"),
          text: isText,
          widthPx: hasImagePx ? Math.round(rawWidthPx) : null,
          heightPx: hasImagePx ? Math.round(rawHeightPx) : null,
        };
      })
      .filter((item) => item.page > 0);

    const report: PdfInfoReport = {
      input: readStr(parsed, "input") || path,
      pageCount: readNum(parsed, "page_count") || pages.length,
      widthPt: readNum(parsed, "width_pt"),
      heightPt: readNum(parsed, "height_pt"),
      widthMm: readNum(parsed, "width_mm"),
      heightMm: readNum(parsed, "height_mm"),
      sizeBytes: readNum(parsed, "size_bytes"),
      rotation: readNum(parsed, "rotation"),
      textBased: parsed.text_based === true || pages.some((page) => page.text),
      pages,
    };
    return { ok: true, report, error: "", needsPassword: false };
  } catch (error) {
    return { ok: false, report: null, error: String(error), needsPassword: false };
  }
}

/** 将页码规格（如 `1-3,5,8-` / `-5`）解析为 1 起的页码集合，供可视化网格高亮 */
export function parsePagesSpecToSet(spec: string, totalPages: number): Set<number> {
  const result = new Set<number>();
  const trimmed = spec.trim();
  if (!trimmed || totalPages <= 0) {
    return result;
  }
  for (const rawToken of trimmed.split(",")) {
    const token = rawToken.trim();
    if (!token) {
      continue;
    }
    if (token.includes("-")) {
      const parts = token.split("-");
      if (parts.length !== 2) {
        continue;
      }
      const startText = parts[0].trim();
      const endText = parts[1].trim();
      if (!startText && !endText) {
        continue;
      }
      const start = startText ? Number.parseInt(startText, 10) : 1;
      const end = endText ? Number.parseInt(endText, 10) : totalPages;
      if (!Number.isInteger(start) || !Number.isInteger(end) || start < 1 || end < start) {
        continue;
      }
      const clampedEnd = Math.min(end, totalPages);
      for (let page = start; page <= clampedEnd; page += 1) {
        result.add(page);
      }
    } else {
      const page = Number.parseInt(token, 10);
      if (Number.isInteger(page) && page >= 1 && page <= totalPages) {
        result.add(page);
      }
    }
  }
  return result;
}

/** 将页码集合压缩为规范的 `--pages` 规格串（如 `[1,2,3,5,8,9] → "1-3,5,8-9"`） */
export function formatPageSetToSpec(pages: Iterable<number>): string {
  const sorted = Array.from(new Set(pages))
    .filter((page) => Number.isInteger(page) && page >= 1)
    .sort((left, right) => left - right);
  if (sorted.length === 0) {
    return "";
  }
  const ranges: string[] = [];
  let rangeStart = sorted[0];
  let rangeEnd = sorted[0];
  for (let idx = 1; idx < sorted.length; idx += 1) {
    const current = sorted[idx];
    if (current === rangeEnd + 1) {
      rangeEnd = current;
    } else {
      ranges.push(rangeStart === rangeEnd ? `${rangeStart}` : `${rangeStart}-${rangeEnd}`);
      rangeStart = current;
      rangeEnd = current;
    }
  }
  ranges.push(rangeStart === rangeEnd ? `${rangeStart}` : `${rangeStart}-${rangeEnd}`);
  return ranges.join(",");
}

/** 页面相对方向：正向 / 左转 / 右转 / 倒立（绝不出现 270） */
export type PdfOrientation = 0 | -90 | 90 | 180;

/** 规范化任意角度到四向集合：0 / -90（左）/ 90（右）/ 180（倒立） */
export function normalizeOrientation(degrees: number): PdfOrientation {
  const mod = ((Math.round(degrees) % 360) + 360) % 360;
  if (mod === 90) {
    return 90;
  }
  if (mod === 180) {
    return 180;
  }
  if (mod === 270) {
    return -90;
  }
  return 0;
}

/** 方向对应的简洁语义提示文案（不带 90 / 270 数字） */
export function orientationTooltip(orientation: PdfOrientation): string {
  switch (orientation) {
    case -90:
      return "向左旋转";
    case 90:
      return "向右旋转";
    case 180:
      return "上下倒立";
    default:
      return "正向";
  }
}
