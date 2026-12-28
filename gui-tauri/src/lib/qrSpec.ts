import { isNull, isPlainObject, isString } from "es-toolkit/predicate";
/**
 * 二维码工作台完整规格、内置色板/渐变/官方矢量 Logo 图库、8 套经典卡片模板、内容构造器与自定义样式持久化。
 */
export { BUILTIN_QR_LOGOS, type BuiltinQrLogo } from "@/lib/qrLogos";

export type QrEcLevel = "L" | "M" | "Q" | "H";

export type QrDotShape =
  | "square"
  | "liquid"
  | "round-liquid"
  | "h-bar"
  | "v-bar"
  | "stripe"
  | "tile"
  | "dot-lg"
  | "dot-sm"
  | "star-bold"
  | "star-thin"
  | "grid"
  | "diamond"
  | "square-sm";

export type QrEyeShape =
  | "square"
  | "rounded"
  | "rounded-bold"
  | "rounded-thin"
  | "circle-bold"
  | "circle-thin"
  | "diamond"
  | "star"
  | "bubble"
  | "leaf"
  | "dot-eye"
  | "square-eye";

export type QrColorMode = "solid" | "gradient" | "image";
export type QrGradientDirection = "vertical" | "horizontal" | "diagonal" | "radial";
export type QrBgMode = "solid" | "transparent" | "image";
export type QrLogoCrop = "original" | "rect" | "rounded" | "circle";

export type QrFramePresetId =
  | "none"
  | "soft-blue"
  | "wechat-border"
  | "dark-badge"
  | "horizontal-card"
  | "wechat-mp"
  | "vertical-poster"
  | "doc-top-bar";

export type QrContentMode = "text" | "wifi" | "vcard" | "email" | "phone";

export interface QrMatrixData {
  version: number;
  size: number;
  ecLevel: QrEcLevel;
  rows: string[];
}

export interface QrStyleConfig {
  dotShape: QrDotShape;
  eyeShape: QrEyeShape;
  colorMode: QrColorMode;
  fgColor: string;
  gradientStart: string;
  gradientEnd: string;
  gradientDirection: QrGradientDirection;
  fgImageDataUrl: string;
  customEyeColor: boolean;
  eyeOuterColor: string;
  eyeInnerColor: string;
  bgMode: QrBgMode;
  bgColor: string;
  bgImageDataUrl: string;
  bgImageOpacity: number;
  bgCornerRadius: number;
  logoId: string;
  logoDataUrl: string;
  logoCrop: QrLogoCrop;
  logoScale: number;
  logoKnockout: boolean;
  ecLevel: QrEcLevel;
  lockedVersion: number | null;
  margin: number;
  framePreset: QrFramePresetId;
  frameAccentColor: string;
  frameTitle: string;
  frameSubtitle: string;
  frameFooter: string;
}

export interface QrTemplatePreset {
  id: string;
  name: string;
  category: string;
  accent: string;
  patch: Partial<QrStyleConfig>;
}

export interface SavedQrStyle {
  id: string;
  name: string;
  createdAt: number;
  style: QrStyleConfig;
}

export interface QrContentDraft {
  mode: QrContentMode;
  text: string;
  wifiSsid: string;
  wifiPassword: string;
  wifiAuth: "WPA" | "WEP" | "nopass";
  wifiHidden: boolean;
  vcardName: string;
  vcardOrg: string;
  vcardTitle: string;
  vcardPhone: string;
  vcardEmail: string;
  vcardUrl: string;
  emailTo: string;
  emailSubject: string;
  emailBody: string;
  phoneNumber: string;
}

export const DEFAULT_QR_CONTENT_DRAFT: QrContentDraft = {
  mode: "text",
  text: "https://github.com/guohub8080/zpack",
  wifiSsid: "",
  wifiPassword: "",
  wifiAuth: "WPA",
  wifiHidden: false,
  vcardName: "",
  vcardOrg: "",
  vcardTitle: "",
  vcardPhone: "",
  vcardEmail: "",
  vcardUrl: "",
  emailTo: "",
  emailSubject: "",
  emailBody: "",
  phoneNumber: "",
};

export const DEFAULT_QR_STYLE: QrStyleConfig = {
  dotShape: "square",
  eyeShape: "square",
  colorMode: "solid",
  fgColor: "#111827",
  gradientStart: "#1D4ED8",
  gradientEnd: "#0EA5E9",
  gradientDirection: "diagonal",
  fgImageDataUrl: "",
  customEyeColor: false,
  eyeOuterColor: "#111827",
  eyeInnerColor: "#111827",
  bgMode: "solid",
  bgColor: "#FFFFFF",
  bgImageDataUrl: "",
  bgImageOpacity: 100,
  bgCornerRadius: 0,
  logoId: "",
  logoDataUrl: "",
  logoCrop: "rounded",
  logoScale: 20,
  logoKnockout: true,
  ecLevel: "M",
  lockedVersion: null,
  margin: 2,
  framePreset: "none",
  frameAccentColor: "#111827",
  frameTitle: "扫码查看详情",
  frameSubtitle: "离线高清矢量二维码",
  frameFooter: "微信 / 浏览器扫一扫",
};

export const QR_DOT_SHAPES: { id: QrDotShape; label: string }[] = [
  { id: "square", label: "普通" },
  { id: "liquid", label: "液化" },
  { id: "round-liquid", label: "圆液化" },
  { id: "h-bar", label: "横条纹" },
  { id: "v-bar", label: "竖条纹" },
  { id: "stripe", label: "斜条纹" },
  { id: "tile", label: "瓷砖" },
  { id: "dot-lg", label: "大圆点" },
  { id: "dot-sm", label: "小圆点" },
  { id: "star-bold", label: "粗星形" },
  { id: "star-thin", label: "细星形" },
  { id: "grid", label: "网格" },
  { id: "diamond", label: "菱形" },
  { id: "square-sm", label: "小方点" },
];

export const QR_EYE_SHAPES: { id: QrEyeShape; label: string }[] = [
  { id: "square", label: "方正" },
  { id: "rounded", label: "圆角" },
  { id: "rounded-bold", label: "粗圆角" },
  { id: "rounded-thin", label: "细圆角" },
  { id: "circle-bold", label: "粗圆形" },
  { id: "circle-thin", label: "细圆形" },
  { id: "diamond", label: "菱形" },
  { id: "star", label: "星形" },
  { id: "bubble", label: "气泡" },
  { id: "leaf", label: "单圆角" },
  { id: "dot-eye", label: "圆点阵" },
  { id: "square-eye", label: "方点阵" },
];

/** 17 个精选深色高对比度扫描友好色板 */
export const QR_SOLID_SWATCHES: { hex: string; label: string }[] = [
  { hex: "#000000", label: "纯黑" },
  { hex: "#111827", label: "墨黑" },
  { hex: "#1E293B", label: "深灰蓝" },
  { hex: "#374151", label: "石墨灰" },
  { hex: "#0F3D6E", label: "深海蓝" },
  { hex: "#1D4ED8", label: "经典蓝" },
  { hex: "#0369A1", label: "晴空蓝" },
  { hex: "#0F766E", label: "松石青" },
  { hex: "#047857", label: "翡翠绿" },
  { hex: "#07C160", label: "微信绿" },
  { hex: "#3F6212", label: "青苔绿" },
  { hex: "#B45309", label: "琥珀棕" },
  { hex: "#C2410C", label: "赤陶橙" },
  { hex: "#B91C1C", label: "中国红" },
  { hex: "#BE123C", label: "玫红" },
  { hex: "#7E22CE", label: "深紫" },
  { hex: "#4338CA", label: "靛蓝" },
];

/** 16 组精选双色渐变组合 */
export const QR_GRADIENT_PRESETS: {
  id: string;
  label: string;
  start: string;
  end: string;
  direction: QrGradientDirection;
}[] = [
  { id: "sky-blue", label: "晴空蓝", start: "#1D4ED8", end: "#0EA5E9", direction: "diagonal" },
  { id: "aurora-teal", label: "极光青", start: "#0F766E", end: "#0284C7", direction: "diagonal" },
  { id: "wechat-emerald", label: "青翠绿", start: "#047857", end: "#10B981", direction: "vertical" },
  { id: "deep-indigo", label: "深海靛", start: "#1E1B4B", end: "#2563EB", direction: "diagonal" },
  { id: "crimson-coral", label: "赤霞红", start: "#991B1B", end: "#EA580C", direction: "diagonal" },
  { id: "plum-rose", label: "紫霞玫", start: "#6B21A8", end: "#DB2777", direction: "diagonal" },
  { id: "sunset-amber", label: "落日琥珀", start: "#B45309", end: "#DC2626", direction: "horizontal" },
  { id: "midnight-slate", label: "极夜墨蓝", start: "#0F172A", end: "#334155", direction: "vertical" },
  { id: "ocean-radial", label: "中心海蓝", start: "#0284C7", end: "#1E3A8A", direction: "radial" },
  { id: "forest-pine", label: "松林苍翠", start: "#14532D", end: "#0D9488", direction: "diagonal" },
  { id: "royal-violet", label: "宝石紫靛", start: "#312E81", end: "#7C3AED", direction: "diagonal" },
  { id: "cherry-wine", label: "酒红樱桃", start: "#881337", end: "#E11D48", direction: "vertical" },
  { id: "bronze-gold", label: "古铜黑金", start: "#451A03", end: "#B45309", direction: "diagonal" },
  { id: "cobalt-cyan", label: "钴蓝青岚", start: "#1E40AF", end: "#0891B2", direction: "horizontal" },
  { id: "berry-radial", label: "中心浆果", start: "#BE185D", end: "#4C1D95", direction: "radial" },
  { id: "ink-teal", label: "墨韵青黛", start: "#111827", end: "#0F766E", direction: "diagonal" },
];

export const QR_EC_OPTIONS: { value: QrEcLevel; label: string }[] = [
  { value: "L", label: "L · 低（7% 容错）" },
  { value: "M", label: "M · 标准（15% 容错）" },
  { value: "Q", label: "Q · 较高（25% 容错）" },
  { value: "H", label: "H · 最高（30% 容错，适合带 Logo）" },
];

export const QR_VERSION_OPTIONS: { value: string; label: string }[] = [
  { value: "auto", label: "自动（按内容最短编码）" },
  ...Array.from({ length: 20 }, (_, idx) => {
    const ver = idx + 1;
    const modules = 17 + ver * 4;
    return {
      value: String(ver),
      label: `版本 V${ver}（${modules} × ${modules}）`,
    };
  }),
];

export const QR_GRADIENT_DIRECTION_OPTIONS: { value: QrGradientDirection; label: string }[] = [
  { value: "vertical", label: "垂直渐变" },
  { value: "horizontal", label: "水平渐变" },
  { value: "diagonal", label: "对角渐变" },
  { value: "radial", label: "中心径向" },
];

export const QR_FRAME_OPTIONS: { value: QrFramePresetId; label: string }[] = [
  { value: "none", label: "纯码无框" },
  { value: "soft-blue", label: "柔和卡片" },
  { value: "wechat-border", label: "微信扫一扫黑线框" },
  { value: "dark-badge", label: "底部深色引导标" },
  { value: "horizontal-card", label: "横版左文右码信息卡" },
  { value: "wechat-mp", label: "公众号绿底横卡" },
  { value: "vertical-poster", label: "竖版海报引导卡" },
  { value: "doc-top-bar", label: "文件顶部信息条" },
];

/** 8 套草料风格高颜值预设模板（一键切换整体码点/码眼/配色/外框） */
export const QR_TEMPLATE_PRESETS: QrTemplatePreset[] = [
  {
    id: "classic-black",
    name: "纯黑无框",
    category: "通用",
    accent: "#111827",
    patch: {
      dotShape: "square",
      eyeShape: "square",
      colorMode: "solid",
      fgColor: "#111827",
      customEyeColor: false,
      bgMode: "solid",
      bgColor: "#FFFFFF",
      bgCornerRadius: 0,
      framePreset: "none",
      margin: 2,
    },
  },
  {
    id: "soft-blue-liquid",
    name: "柔和蓝液态",
    category: "通用",
    accent: "#1D4ED8",
    patch: {
      dotShape: "round-liquid",
      eyeShape: "rounded-bold",
      colorMode: "gradient",
      gradientStart: "#1D4ED8",
      gradientEnd: "#0EA5E9",
      gradientDirection: "diagonal",
      customEyeColor: true,
      eyeOuterColor: "#1E3A8A",
      eyeInnerColor: "#0EA5E9",
      bgMode: "solid",
      bgColor: "#FFFFFF",
      framePreset: "soft-blue",
      frameAccentColor: "#1D4ED8",
      frameTitle: "扫码查看详情",
      frameSubtitle: "",
      margin: 2,
    },
  },
  {
    id: "wechat-scan-border",
    name: "微信扫一扫黑框",
    category: "社交",
    accent: "#111827",
    patch: {
      dotShape: "liquid",
      eyeShape: "rounded",
      colorMode: "solid",
      fgColor: "#111827",
      customEyeColor: false,
      bgMode: "solid",
      bgColor: "#FFFFFF",
      framePreset: "wechat-border",
      frameAccentColor: "#111827",
      frameTitle: "微信扫一扫",
      frameFooter: "长按或扫描二维码",
      margin: 2,
    },
  },
  {
    id: "dark-bottom-badge",
    name: "底部深色引导标",
    category: "通用",
    accent: "#0F172A",
    patch: {
      dotShape: "tile",
      eyeShape: "rounded-bold",
      colorMode: "solid",
      fgColor: "#0F172A",
      customEyeColor: false,
      bgMode: "solid",
      bgColor: "#FFFFFF",
      framePreset: "dark-badge",
      frameAccentColor: "#0F172A",
      frameTitle: "扫码了解详情",
      margin: 2,
    },
  },
  {
    id: "horizontal-info-card",
    name: "横版左文右码卡",
    category: "标牌",
    accent: "#1D4ED8",
    patch: {
      dotShape: "liquid",
      eyeShape: "rounded",
      colorMode: "solid",
      fgColor: "#111827",
      customEyeColor: true,
      eyeOuterColor: "#1D4ED8",
      eyeInnerColor: "#111827",
      bgMode: "solid",
      bgColor: "#FFFFFF",
      framePreset: "horizontal-card",
      frameAccentColor: "#1D4ED8",
      frameTitle: "设备 / 资料信息卡",
      frameSubtitle: "扫码查看使用说明、台账或联系负责人",
      frameFooter: "离线矢量打印标牌",
      margin: 2,
    },
  },
  {
    id: "wechat-mp-green",
    name: "公众号绿底横卡",
    category: "社交",
    accent: "#07C160",
    patch: {
      dotShape: "dot-lg",
      eyeShape: "bubble",
      colorMode: "solid",
      fgColor: "#065F46",
      customEyeColor: true,
      eyeOuterColor: "#07C160",
      eyeInnerColor: "#065F46",
      bgMode: "solid",
      bgColor: "#FFFFFF",
      framePreset: "wechat-mp",
      frameAccentColor: "#07C160",
      frameTitle: "关注官方公众号",
      frameSubtitle: "微信扫一扫 · 获取最新资讯与服务",
      frameFooter: "长按识别或微信扫码",
      margin: 2,
    },
  },
  {
    id: "vertical-poster-card",
    name: "竖版海报引导卡",
    category: "宣传",
    accent: "#0F766E",
    patch: {
      dotShape: "h-bar",
      eyeShape: "leaf",
      colorMode: "gradient",
      gradientStart: "#0F766E",
      gradientEnd: "#0284C7",
      gradientDirection: "diagonal",
      customEyeColor: false,
      bgMode: "solid",
      bgColor: "#FFFFFF",
      framePreset: "vertical-poster",
      frameAccentColor: "#0F766E",
      frameTitle: "扫码立即访问",
      frameSubtitle: "支持微信、支付宝及系统相机直接扫描",
      frameFooter: "扫描上方二维码打开内容",
      margin: 2,
    },
  },
  {
    id: "doc-header-strip",
    name: "文件顶部信息条",
    category: "文档",
    accent: "#334155",
    patch: {
      dotShape: "square",
      eyeShape: "square",
      colorMode: "solid",
      fgColor: "#0F172A",
      customEyeColor: false,
      bgMode: "solid",
      bgColor: "#FFFFFF",
      framePreset: "doc-top-bar",
      frameAccentColor: "#1E293B",
      frameTitle: "归档文件索引码",
      frameSubtitle: "适用于合同首页、说明书、资产清册页眉贴码",
      frameFooter: "编号 · 扫码核验原件",
      margin: 1,
    },
  },
];

const SAVED_STYLES_STORAGE_KEY = "zpack.qr.saved_styles.v1";

export function loadSavedQrStyles(): SavedQrStyle[] {
  try {
    const raw = window.localStorage.getItem(SAVED_STYLES_STORAGE_KEY);
    if (!raw) {
      return [];
    }
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) {
      return [];
    }
    return parsed.filter(
      (item): item is SavedQrStyle =>
        Boolean(item) &&
        isString(item.id) &&
        isString(item.name) &&
        isPlainObject(item.style) &&
        !isNull(item.style),
    );
  } catch {
    return [];
  }
}

export function persistSavedQrStyles(styles: SavedQrStyle[]): void {
  try {
    window.localStorage.setItem(SAVED_STYLES_STORAGE_KEY, JSON.stringify(styles.slice(0, 24)));
  } catch {
    // 忽略本地存储空间受限
  }
}

function escapeWifiField(value: string): string {
  return value.replace(/([\\;,:"])/g, "\\$1");
}

/** 将结构化输入草稿组装为标准二维码载荷字符串 */
export function buildQrPayload(draft: QrContentDraft): string {
  switch (draft.mode) {
    case "text":
      return draft.text;
    case "wifi": {
      const ssid = draft.wifiSsid.trim();
      if (!ssid) return "";
      const auth = draft.wifiAuth;
      const passwordPart = auth === "nopass" ? "" : `P:${escapeWifiField(draft.wifiPassword)};`;
      const hiddenPart = draft.wifiHidden ? "H:true;" : "";
      return `WIFI:T:${auth};S:${escapeWifiField(ssid)};${passwordPart}${hiddenPart};`;
    }
    case "vcard": {
      const name = draft.vcardName.trim();
      if (!name && !draft.vcardPhone.trim() && !draft.vcardEmail.trim()) {
        return "";
      }
      const lines = ["BEGIN:VCARD", "VERSION:3.0"];
      if (name) {
        lines.push(`FN:${name}`, `N:${name};;;;`);
      }
      if (draft.vcardOrg.trim()) lines.push(`ORG:${draft.vcardOrg.trim()}`);
      if (draft.vcardTitle.trim()) lines.push(`TITLE:${draft.vcardTitle.trim()}`);
      if (draft.vcardPhone.trim()) lines.push(`TEL;TYPE=CELL:${draft.vcardPhone.trim()}`);
      if (draft.vcardEmail.trim()) lines.push(`EMAIL:${draft.vcardEmail.trim()}`);
      if (draft.vcardUrl.trim()) lines.push(`URL:${draft.vcardUrl.trim()}`);
      lines.push("END:VCARD");
      return lines.join("\n");
    }
    case "email": {
      const to = draft.emailTo.trim();
      if (!to) return "";
      const params = new URLSearchParams();
      if (draft.emailSubject.trim()) params.set("subject", draft.emailSubject.trim());
      if (draft.emailBody.trim()) params.set("body", draft.emailBody.trim());
      const query = params.toString();
      return query ? `mailto:${to}?${query}` : `mailto:${to}`;
    }
    case "phone": {
      const phone = draft.phoneNumber.trim();
      return phone ? `tel:${phone}` : "";
    }
  }
}

export interface ParsedQrPayload {
  kind: "url" | "wifi" | "vcard" | "email" | "phone" | "text";
  kindLabel: string;
  openableUrl?: string;
  fields?: { label: string; value: string }[];
}

/** 识别解码后的二维码语义（网址 / Wi-Fi / 电子名片 / 邮箱 / 电话 / 纯文本） */
export function parseDecodedQrPayload(rawText: string): ParsedQrPayload {
  const trimmed = rawText.trim();
  const lower = trimmed.toLowerCase();

  if (lower.startsWith("https://") || lower.startsWith("http://")) {
    return {
      kind: "url",
      kindLabel: "网址",
      openableUrl: trimmed,
    };
  }

  if (trimmed.toUpperCase().startsWith("WIFI:")) {
    const body = trimmed.slice(5);
    const extract = (tag: string): string => {
      const match = body.match(new RegExp(`(?:^|;)${tag}:((?:\\\\.|[^;])*)`, "i"));
      return match ? match[1].replace(/\\([\\;,:"])/g, "$1") : "";
    };
    const ssid = extract("S");
    const password = extract("P");
    const auth = extract("T") || "WPA";
    const hidden = extract("H").toLowerCase() === "true";
    const fields: { label: string; value: string }[] = [];
    if (ssid) fields.push({ label: "网络名称 (SSID)", value: ssid });
    if (password) fields.push({ label: "Wi-Fi 密码", value: password });
    fields.push({ label: "加密方式", value: auth === "nopass" ? "无密码" : auth });
    if (hidden) fields.push({ label: "隐藏网络", value: "是" });
    return { kind: "wifi", kindLabel: "Wi-Fi 配网", fields };
  }

  if (trimmed.toUpperCase().startsWith("BEGIN:VCARD")) {
    const fields: { label: string; value: string }[] = [];
    for (const line of trimmed.split(/\r?\n/)) {
      const idx = line.indexOf(":");
      if (idx <= 0) continue;
      const key = line.slice(0, idx).toUpperCase().split(";")[0];
      const val = line.slice(idx + 1).trim();
      if (!val) continue;
      if (key === "FN") fields.push({ label: "姓名", value: val });
      else if (key === "ORG") fields.push({ label: "单位", value: val });
      else if (key === "TITLE") fields.push({ label: "职位", value: val });
      else if (key === "TEL") fields.push({ label: "电话", value: val });
      else if (key === "EMAIL") fields.push({ label: "邮箱", value: val });
      else if (key === "URL") fields.push({ label: "主页", value: val });
    }
    return { kind: "vcard", kindLabel: "电子名片", fields };
  }

  if (lower.startsWith("mailto:")) {
    return {
      kind: "email",
      kindLabel: "电子邮件",
      openableUrl: trimmed,
    };
  }

  if (lower.startsWith("tel:")) {
    return {
      kind: "phone",
      kindLabel: "电话号码",
      openableUrl: trimmed,
    };
  }

  return { kind: "text", kindLabel: "文本" };
}
