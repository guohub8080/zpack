import { extname } from "pathe";
import type { HashWorkMode } from "@/lib/cryptoSpec";
import { displayLeafName } from "@/lib/format";
import type { PageId, TrackedEntry } from "@/types/app";
import { defaultTo } from "es-toolkit/compat";

export type DetectedFileKind =
  | "folder"
  | "archive"
  | "disc-image"
  | "video"
  | "audio"
  | "heic"
  | "image"
  | "pdf"
  | "office-legacy"
  | "office-modern"
  | "ofd"
  | "spreadsheet-data"
  | "ebook"
  | "text-doc"
  | "font"
  | "encrypted"
  | "key"
  | "hash-manifest"
  | "subtitle"
  | "pe-binary"
  | "other";

export type SuggestActionMode = "direct" | "gui";

export interface SmartSuggestionItem {
  pageId: PageId;
  title: string;
  description: string;
  badge?: string;
  hashMode?: HashWorkMode;
  mode?: SuggestActionMode;
  cliArgs?: string[];
}

export interface SmartSuggestionPlan {
  headline: string;
  kindLabel: string;
  primary: SmartSuggestionItem[];
  more: SmartSuggestionItem[];
  universal: SmartSuggestionItem[];
}

const ARCHIVE_COMPOUND_SUFFIXES = [".tar.gz", ".tar.xz", ".tar.bz2", ".tar.zst", ".tar.lz4", ".tar.lz"];

const ARCHIVE_EXTS = new Set([
  "zip",
  "7z",
  "rar",
  "tar",
  "gz",
  "tgz",
  "xz",
  "txz",
  "bz2",
  "tbz2",
  "zst",
  "tzst",
  "cab",
  "cpio",
  "ar",
  "rpm",
  "deb",
  "apk",
  "jar",
  "xpi",
  "lzh",
  "lha",
  "lz4",
  "lz",
  "br",
]);

const DISC_IMAGE_EXTS = new Set(["iso", "img", "bin"]);

const VIDEO_EXTS = new Set([
  "mp4",
  "m4v",
  "mov",
  "mkv",
  "webm",
  "avi",
  "flv",
  "wmv",
  "ts",
  "m2ts",
  "m3u8",
  "mpg",
  "mpeg",
  "3gp",
  "ogv",
  "vob",
  "rmvb",
]);

const AUDIO_EXTS = new Set([
  "mp3",
  "wav",
  "flac",
  "aac",
  "m4a",
  "m4r",
  "ogg",
  "opus",
  "wma",
  "aiff",
  "aif",
  "caf",
  "ac3",
  "dts",
  "wv",
  "ape",
  "amr",
  "mka",
  "silk",
]);

const HEIC_EXTS = new Set(["heic", "heif"]);

const IMAGE_EXTS = new Set([
  "png",
  "jpg",
  "jpeg",
  "webp",
  "bmp",
  "tif",
  "tiff",
  "gif",
  "apng",
  "ico",
  "icns",
  "qoi",
  "svg",
  "svgz",
  "psd",
  "psb",
  "tga",
  "pcx",
  "avif",
]);

const OFFICE_LEGACY_EXTS = new Set([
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
]);
const OFFICE_MODERN_EXTS = new Set(["docx", "xlsx", "pptx", "rtf", "odt", "ods", "odp"]);
const SPREADSHEET_DATA_EXTS = new Set(["csv", "tsv"]);
const EBOOK_EXTS = new Set(["epub", "mobi", "azw3", "azw", "fb2", "fbz", "cbz", "cbr", "cb7", "cbt"]);
const TEXT_DOC_EXTS = new Set(["txt", "md", "markdown", "html", "htm"]);
const FONT_EXTS = new Set(["ttf", "otf", "woff", "woff2", "ttc", "otc"]);
const PE_BINARY_EXTS = new Set(["exe", "dll"]);
const ENCRYPTED_EXTS = new Set(["zpack", "enc", "age", "gpg"]);
const KEY_EXTS = new Set(["pem", "pub", "key"]);
const HASH_MANIFEST_EXTS = new Set(["sha256", "sha512", "sha1", "md5", "blake3", "checksums"]);
const SUBTITLE_EXTS = new Set(["srt", "ass", "ssa", "vtt", "lrc"]);

const KIND_DISPLAY_NAMES: Record<DetectedFileKind, string> = {
  folder: "文件夹",
  archive: "压缩归档",
  "disc-image": "光盘镜像",
  video: "视频",
  audio: "音频",
  heic: "HEIC / 实况照片",
  image: "图片",
  pdf: "PDF 文档",
  "office-legacy": "旧版或带宏 Office 文档",
  "office-modern": "Office 文档",
  ofd: "OFD 电子发票 / 版式文档",
  "spreadsheet-data": "表格数据文件",
  ebook: "电子书 / 漫画",
  "text-doc": "文本 / 网页文档",
  font: "字体文件",
  encrypted: "加密文件",
  key: "密钥文件",
  "hash-manifest": "哈希校验清单",
  subtitle: "字幕 / 歌词文件",
  "pe-binary": "Windows 程序 / 动态库",
  other: "常规文件",
};

/** 无需先拖入文件的快捷起步工具（展示在万能入口空态下方） */
export const QUICK_START_NO_FILE_TOOLS: SmartSuggestionItem[] = [
  { pageId: "qr-code", title: "二维码", description: "美化生码、批量生成与 A4 拼版打印" },
  { pageId: "image-new", title: "新建图片", description: "纯色或透明画布、标准纸型" },
  { pageId: "random-password", title: "随机密码", description: "安全随机高强度密码" },
  { pageId: "random-uuid", title: "UUID 生成", description: "批量 RFC 4122 UUID v4" },
  { pageId: "keys", title: "生成密钥", description: "RSA 公私钥对" },
  { pageId: "base64", title: "Base64", description: "文本 / 文件编解码" },
];

export function extractLowerExtension(path: string): string {
  const leaf = displayLeafName(path).toLowerCase();
  for (const compound of ARCHIVE_COMPOUND_SUFFIXES) {
    if (leaf.endsWith(compound)) {
      return compound.slice(1);
    }
  }
  const ext = extname(leaf);
  if (!ext || ext === leaf || ext === ".") {
    return "";
  }
  return ext.slice(1);
}

export function classifyEntry(entry: TrackedEntry): DetectedFileKind {
  if (entry.isDir) {
    return "folder";
  }
  const leaf = displayLeafName(entry.path).toLowerCase();
  if (
    leaf === "sha256sums" ||
    leaf === "sha256sums.txt" ||
    leaf === "md5sums" ||
    leaf === "md5sums.txt" ||
    leaf === "checksums.txt"
  ) {
    return "hash-manifest";
  }
  for (const compound of ARCHIVE_COMPOUND_SUFFIXES) {
    if (leaf.endsWith(compound)) {
      return "archive";
    }
  }
  const ext = extractLowerExtension(entry.path);
  if (DISC_IMAGE_EXTS.has(ext)) return "disc-image";
  if (ARCHIVE_EXTS.has(ext)) return "archive";
  if (VIDEO_EXTS.has(ext)) return "video";
  if (AUDIO_EXTS.has(ext)) return "audio";
  if (HEIC_EXTS.has(ext)) return "heic";
  if (IMAGE_EXTS.has(ext)) return "image";
  if (ext === "pdf") return "pdf";
  if (ext === "ofd") return "ofd";
  if (OFFICE_LEGACY_EXTS.has(ext)) return "office-legacy";
  if (OFFICE_MODERN_EXTS.has(ext)) return "office-modern";
  if (SPREADSHEET_DATA_EXTS.has(ext)) return "spreadsheet-data";
  if (EBOOK_EXTS.has(ext)) return "ebook";
  if (TEXT_DOC_EXTS.has(ext)) return "text-doc";
  if (FONT_EXTS.has(ext)) return "font";
  if (ENCRYPTED_EXTS.has(ext)) return "encrypted";
  if (KEY_EXTS.has(ext)) return "key";
  if (HASH_MANIFEST_EXTS.has(ext)) return "hash-manifest";
  if (SUBTITLE_EXTS.has(ext)) return "subtitle";
  if (PE_BINARY_EXTS.has(ext)) return "pe-binary";
  return "other";
}

function dedupeSuggestions(
  items: SmartSuggestionItem[],
  exclude: Set<string>,
): SmartSuggestionItem[] {
  const result: SmartSuggestionItem[] = [];
  for (const item of items) {
    const key = `${item.pageId}:${defaultTo(item.hashMode, "")}`;
    if (exclude.has(key)) {
      continue;
    }
    exclude.add(key);
    result.push(item);
  }
  return result;
}

/** 根据已拖入的文件 / 文件夹集合，实时生成主推荐、扩展工具与通用操作建议 */
export function buildSmartSuggestionPlan(entries: TrackedEntry[]): SmartSuggestionPlan {
  const total = entries.length;
  const kinds = entries.map(classifyEntry);
  const kindCounts = new Map<DetectedFileKind, number>();
  for (const kind of kinds) {
    kindCounts.set(kind, (defaultTo(kindCounts.get(kind), 0)) + 1);
  }

  const hasDir = (defaultTo(kindCounts.get("folder"), 0)) > 0;
  const imageCount = (defaultTo(kindCounts.get("image"), 0)) + (defaultTo(kindCounts.get("heic"), 0));
  const heicCount = defaultTo(kindCounts.get("heic"), 0);
  const videoCount = defaultTo(kindCounts.get("video"), 0);
  const audioCount = defaultTo(kindCounts.get("audio"), 0);
  const pdfCount = defaultTo(kindCounts.get("pdf"), 0);
  const archiveCount = defaultTo(kindCounts.get("archive"), 0);
  const discCount = defaultTo(kindCounts.get("disc-image"), 0);
  const officeLegacyCount = defaultTo(kindCounts.get("office-legacy"), 0);
  const officeModernCount = defaultTo(kindCounts.get("office-modern"), 0);
  const ofdCount = defaultTo(kindCounts.get("ofd"), 0);
  const spreadsheetDataCount = defaultTo(kindCounts.get("spreadsheet-data"), 0);
  const ebookCount = defaultTo(kindCounts.get("ebook"), 0);
  const textDocCount = defaultTo(kindCounts.get("text-doc"), 0);
  const fontCount = defaultTo(kindCounts.get("font"), 0);
  const subtitleCount = defaultTo(kindCounts.get("subtitle"), 0);
  const peBinaryCount = defaultTo(kindCounts.get("pe-binary"), 0);
  const encryptedCount = defaultTo(kindCounts.get("encrypted"), 0);
  const keyCount = defaultTo(kindCounts.get("key"), 0);
  const manifestCount = defaultTo(kindCounts.get("hash-manifest"), 0);

  const allSameImageFamily = imageCount === total;
  const singleKind: DetectedFileKind | null = kindCounts.size === 1 ? kinds[0] : null;
  const singleExt = total === 1 && !entries[0].isDir ? extractLowerExtension(entries[0].path).toUpperCase() : "";

  let primary: SmartSuggestionItem[] = [];
  let more: SmartSuggestionItem[] = [];
  let kindLabel = "";
  let headline = "";

  if (hasDir) {
    const dirCount = defaultTo(kindCounts.get("folder"), 0);
    kindLabel = dirCount === total ? `${dirCount} 个文件夹` : `混合内容（含 ${dirCount} 个文件夹）`;
    headline = "打包归档、刻录光盘或批量重命名";
    primary = [
      { pageId: "compress", title: "压缩打包", description: "打包为 ZIP / 7Z / TAR.ZST 等归档", badge: "推荐" },
      { pageId: "burn", title: "刻录光盘", description: "写入光盘或生成 ISO 镜像" },
      { pageId: "rename", title: "批量重命名", description: "统一改名、加前后缀与序号" },
    ];
  } else if (total === 1 && discCount === 1) {
    kindLabel = `${singleExt || "ISO"} 光盘镜像`;
    headline = "刻录光盘、浏览镜像内容或直接解压";
    primary = [
      { pageId: "burn", title: "刻录光盘", description: "将镜像直接刻录到实体光盘", badge: "推荐" },
      { pageId: "extract", title: "解压镜像", description: "提取镜像内的全部文件到目录" },
      { pageId: "archive", title: "浏览镜像内容", description: "预览目录树与文件大小" },
      { pageId: "hash", title: "校验哈希", description: "计算 SHA-256 / MD5 核对官方校验值" },
    ];
  } else if (total === 1 && archiveCount === 1) {
    kindLabel = singleExt ? `${singleExt} 压缩归档` : "压缩归档";
    headline = "直接解压或先浏览内部文件";
    primary = [
      { pageId: "extract", title: "解压归档", description: "自动识别编码、防路径穿越，一键解出", badge: "推荐" },
      { pageId: "archive", title: "归档浏览", description: "查看内部文件树、完整性校验与按需单选解压" },
      { pageId: "hash", title: "文件哈希", description: "计算 SHA-256 / BLAKE3 / MD5 校验值" },
      { pageId: "encrypt", title: "加密归档", description: "用密码或公钥二次加密保护" },
    ];
  } else if (videoCount === total) {
    kindLabel = total === 1 ? `${singleExt || "视频"} 视频` : `${total} 个视频`;
    headline = total > 1 ? "多段视频拼接，或对主视频进行剪辑转码" : "转换压缩、提取音轨、剪辑或画面处理";
    if (total > 1) {
      primary = [
        { pageId: "video-merge", title: "视频拼接", description: `按顺序首尾合并全部 ${total} 段视频`, badge: "推荐" },
        { pageId: "rename", title: "批量重命名", description: "按序号、日期或替换规则统一改名" },
        { pageId: "compress", title: "打包归档", description: "压缩为一个归档文件便于传输" },
        { pageId: "hash", title: "批量算哈希", description: "生成全部视频的校验摘要" },
      ];
    } else {
      primary = [
        { pageId: "media", title: "视频转换压缩", description: "转 MP4/MKV/WebM、压体积与设备预设", badge: "推荐" },
        { pageId: "video-clip", title: "视频剪辑", description: "按时间码无损快剪或逐帧精准裁剪" },
        { pageId: "audio", title: "提取音轨", description: "无损直拷或转码导出视频中的音频", badge: "秒出" },
        { pageId: "video-gif", title: "视频转 GIF", description: "双遍调色板高清动图" },
        { pageId: "video-delogo", title: "视频去水印", description: "多区域定时模糊或马赛克遮挡" },
        { pageId: "video-mux", title: "视频配乐消音", description: "静音、替换音轨或混入背景音乐" },
        { pageId: "video-rotate", title: "视频旋转翻转", description: "旋转、镜像或烘焙手机方向标记" },
        { pageId: "video-subtitle", title: "视频字幕", description: "软封、硬烧或提取内嵌字幕" },
        { pageId: "image-livephoto", title: "转为实况照片", description: "合成为安卓动态照片或苹果 Live Photo" },
      ];
      more = [
        { pageId: "video-split", title: "视频分割", description: "按段数/时长/体积切片" },
        { pageId: "video-speed", title: "视频变速", description: "0.25×–4× 保音调倍速" },
        { pageId: "video-crop", title: "视频裁切", description: "裁剪画面与黑边" },
        { pageId: "video-watermark", title: "视频加水印", description: "文字/图片定时水印" },
        { pageId: "video-filter", title: "视频滤镜调色", description: "防抖、降噪、调色与画幅补边" },
        { pageId: "video-screenshot", title: "视频截图", description: "抽取指定时刻静帧" },
        { pageId: "video-cover", title: "视频封面", description: "嵌入视频缩略图封面" },
        { pageId: "video-insert-frame", title: "视频插静帧", description: "插入片头/片尾静态画面" },
        { pageId: "video-demux", title: "视频拆流", description: "无损分离画面与音轨" },
        { pageId: "video-merge", title: "视频拼接", description: "追加更多视频首尾合并" },
        { pageId: "video-metadata", title: "视频元数据", description: "编辑或清除容器标签" },
      ];
    }
  } else if (audioCount === total) {
    kindLabel = total === 1 ? `${singleExt || "音频"} 音频` : `${total} 条音频`;
    headline = total > 1 ? "首尾拼接或同时多轨混音" : "格式转换压缩、裁剪分段、音效与标签";
    if (total > 1) {
      primary = [
        { pageId: "audio-merge", title: "音频拼接", description: `按顺序首尾合并全部 ${total} 条音频`, badge: "推荐" },
        { pageId: "audio-mix", title: "音频混音", description: `将 ${total} 条音轨同时叠加混合`, badge: "推荐" },
        { pageId: "rename", title: "批量重命名", description: "按序号、曲名规则统一改名" },
        { pageId: "compress", title: "打包归档", description: "打包成一个压缩文件" },
      ];
    } else {
      primary = [
        { pageId: "audio", title: "音频转换压缩", description: "MP3/FLAC/WAV/M4A/OPUS 互转与码率压缩", badge: "推荐" },
        { pageId: "audio-clip", title: "音频裁剪", description: "按时间码精确截取片段" },
        { pageId: "audio-split", title: "音频分段", description: "按段数或每段时长均匀切分" },
        { pageId: "audio-filter", title: "音频音效", description: "响度归一化、降噪、增益、淡入淡出与变速" },
        { pageId: "audio-cover", title: "音频封面", description: "嵌入高清专辑封面图片" },
        { pageId: "audio-metadata", title: "音频标签", description: "无损编辑或清除 ID3 歌曲信息" },
      ];
      more = [
        { pageId: "audio-merge", title: "音频拼接", description: "追加音轨首尾合并" },
        { pageId: "audio-mix", title: "音频混音", description: "多轨叠加混音" },
      ];
    }
  } else if (allSameImageFamily) {
    kindLabel =
      total === 1
        ? heicCount === 1
          ? "HEIC / 实况照片"
          : `${singleExt || "图片"} 图片`
        : heicCount === total
          ? `${total} 张 HEIC / 实况照片`
          : `${total} 张图片`;
    headline =
      total > 1
        ? "批量转换压缩、拼成长图或合成 PDF"
        : heicCount === 1
          ? "转为通用 JPG/PNG，或提取实况动态视频"
          : "格式转换压缩、缩放、裁切、水印与调色";

    if (total > 1) {
      primary = [
        { pageId: "image", title: "图片转换压缩", description: `批量转格式或按目标体积压缩 ${total} 张图片`, badge: "推荐" },
        { pageId: "image-merge", title: "长图拼接", description: `将 ${total} 张图片纵向或横向拼成长图`, badge: "推荐" },
        { pageId: "pdf-from-images", title: "图片转 PDF", description: `将 ${total} 张图片一键排版合成 PDF` },
        ...(heicCount > 0
          ? [{ pageId: "image-livephoto" as PageId, title: "实况照片", description: "批量提取 HEIC 配对的动态视频", badge: "HEIC" }]
          : []),
        { pageId: "image-resize", title: "图片缩放", description: "批量调整像素或印刷物理尺寸" },
        { pageId: "image-watermark", title: "图片水印", description: "批量加中文文字或 Logo 水印" },
        { pageId: "image-filter", title: "图片调色", description: "批量应用滤镜、亮度对比度与模糊锐化" },
        { pageId: "image-rotate", title: "图片旋转翻转", description: "批量旋转或镜像翻转" },
      ];
      more = [
        { pageId: "image-ocr", title: "批量识别二维码", description: `离线批量解码 ${total} 张图片中的全部二维码` },
        { pageId: "image-crop", title: "图片裁切", description: "批量像素裁切" },
        { pageId: "rename", title: "批量重命名", description: "统一编号与改名" },
      ];
    } else {
      primary = [
        { pageId: "image", title: "图片转换压缩", description: "JPG/PNG/WebP/AVIF/HEIC/ICNS/QOI 互转与智能压缩", badge: "推荐" },
        { pageId: "image-ocr", title: "图片识别", description: "离线 OCR 识字 + 自动扫码识别二维码，支持粘贴截图" },
        { pageId: "image-redact", title: "图片打码", description: "手动画框马赛克/模糊，或自动识别隐私信息打码" },
        ...(heicCount === 1 || singleExt === "JPG" || singleExt === "JPEG"
          ? [{ pageId: "image-livephoto" as PageId, title: "实况照片", description: "检测提取苹果 Live Photo 或安卓动态照片视频", badge: "实况" }]
          : []),
        { pageId: "image-resize", title: "图片缩放", description: "像素或印刷毫米/厘米/英寸精确缩放" },
        { pageId: "image-crop", title: "图片裁切", description: "按像素区域精确裁剪画面" },
        { pageId: "image-watermark", title: "图片水印", description: "文字 / Logo 水印与全图斜铺" },
        { pageId: "image-filter", title: "图片调色", description: "灰度怀旧、色彩调节、模糊与锐化" },
        { pageId: "image-rotate", title: "图片旋转翻转", description: "左转、右转、倒置与镜像翻转" },
        { pageId: "pdf-from-images", title: "图片转 PDF", description: "封装为单页或多页 PDF 文档" },
      ];
      more = [{ pageId: "image-merge", title: "长图拼接", description: "继续添加图片拼成长图" }];
    }
  } else if (pdfCount === total) {
    kindLabel = total === 1 ? "PDF 文档" : `${total} 份 PDF 文档`;
    headline = total > 1 ? "合并为一份 PDF，或打包重命名" : "可视化编辑页面、压缩、拆分、转图或加解密";
    if (total > 1) {
      primary = [
        { pageId: "pdf-merge", title: "PDF 合并", description: `将全部 ${total} 份 PDF 自由排序合并为一份`, badge: "推荐" },
        { pageId: "doc-images", title: "提取文档原图", description: `批量提取 ${total} 份 PDF 内嵌原图（支持体积过滤）` },
        { pageId: "rename", title: "批量重命名", description: "统一编号、加前缀或替换文件名" },
        { pageId: "compress", title: "打包归档", description: "压缩为一个 ZIP / 7Z 文件" },
        { pageId: "hash", title: "计算哈希", description: "批量生成校验摘要" },
      ];
    } else {
      primary = [
        { pageId: "pdf-edit", title: "PDF 编辑", description: "可视化拖拽排序、旋转、镜像、删页与改纸张", badge: "推荐" },
        { pageId: "pdf-compress", title: "PDF 压缩", description: "智能瘦身减小文件体积" },
        { pageId: "pdf-to-images", title: "PDF 转图片", description: "纯内存高清渲染导出 PNG / JPG / WebP" },
        { pageId: "doc-images", title: "提取文档原图", description: "无损抽出 PDF 内嵌的原始图片，可按体积滤噪" },
        { pageId: "pdf-split", title: "PDF 拆分", description: "按页码区间或每页批量拆分" },
        { pageId: "pdf-to-text", title: "PDF 提文字", description: "提取纯文本内容（扫描件支持内置 PP-OCRv5）" },
        { pageId: "pdf-encrypt", title: "PDF 加密", description: "设置 AES-256 打开密码" },
        { pageId: "pdf-decrypt", title: "PDF 解密", description: "输入密码移除保护限制" },
      ];
      more = [{ pageId: "pdf-merge", title: "PDF 合并", description: "继续添加更多 PDF 合并" }];
    }
  } else if (total === 1 && ofdCount === 1) {
    kindLabel = "OFD 电子发票 / 版式文档";
    headline = "纯本地零套件导出矢量 PDF（含印章与可选中文本）或提取文本与原图";
    primary = [
      { pageId: "office", title: "OFD 转矢量 PDF", description: "内置纯 Rust 引擎还原版式、印章与可复制文本", badge: "推荐" },
      { pageId: "doc-images", title: "提取文档原图", description: "无损抽出 OFD 内嵌印章与资源原图" },
      { pageId: "office-data", title: "提取发票文本", description: "离线提取 OFD 页面内的全部文本内容" },
    ];
  } else if (total === 1 && officeLegacyCount === 1) {
    kindLabel = `${singleExt} 文档`;
    headline = "转为现代标准格式、导出 PDF 或提取内嵌原图与文本";
    primary = [
      { pageId: "office-upgrade", title: "旧文档转新版", description: "转为标准 DOCX / XLSX / PPTX（自动剥离宏脚本）", badge: "推荐" },
      { pageId: "doc-images", title: "提取文档原图", description: "内置引擎直提旧版文档内嵌原图，无需转换文件" },
      { pageId: "office", title: "Office 转 PDF", description: "调用本机 Office / WPS / LibreOffice 导出 PDF" },
      { pageId: "office-data", title: "表格与文档提取", description: "零套件纯本地抽取表格或结构化 Markdown / TXT" },
    ];
  } else if (total === 1 && officeModernCount === 1) {
    kindLabel = `${singleExt} Office 文档`;
    headline = "导出 PDF、提取内嵌原图、表格互转或提取结构化内容";
    primary = [
      { pageId: "office", title: "Office 转 PDF", description: "调用本机 Office / WPS / LibreOffice 导出高清 PDF", badge: "推荐" },
      { pageId: "doc-images", title: "提取文档原图", description: "原字节无损提取文档内全部图片，可按体积滤噪", badge: "免套件" },
      { pageId: "office-data", title: "表格与文档提取", description: "纯本地转 CSV/JSON/Markdown、提取文本或剥离宏", badge: "免套件" },
    ];
  } else if (total === 1 && spreadsheetDataCount === 1) {
    kindLabel = `${singleExt} 表格数据`;
    headline = "与 Excel / ODS / JSON / Markdown / HTML 表格无损互转";
    primary = [
      { pageId: "office-data", title: "表格互转与提取", description: "转为 XLSX / ODS / CSV / TSV / JSON / Markdown（保留前导零）", badge: "推荐" },
    ];
  } else if (total === 1 && ebookCount === 1) {
    kindLabel = `${singleExt} 电子书 / 漫画`;
    headline = "零依赖内置电子书与漫画格式互转";
    primary = [
      { pageId: "ebook", title: "电子书与漫画转换", description: "内置支持 EPUB / MOBI / AZW3 / FB2 / CBZ / CBR / PDF / TXT / MD", badge: "推荐" },
    ];
  } else if (fontCount === total) {
    kindLabel = total === 1 ? `${singleExt} 字体文件` : `${total} 个字体文件`;
    headline = "WOFF2 互转、按字符精简子集、70KB 网页分包或解包 TTC";
    if (total === 1) {
      primary = [
        { pageId: "font-tool", title: "字体转换解包", description: "TTF / OTF ↔ WOFF2 / WOFF 无损互转或拆包 TTC/OTC", badge: "推荐" },
        { pageId: "font-subset", title: "字体子集化", description: "按文字、常用汉字或源码裁切极小字体并生成 @font-face CSS" },
        { pageId: "font-split", title: "网页字体分包", description: "按中文字频分桶 + 70KB 体积切分 WOFF2 切片与 result.css" },
      ];
    } else {
      primary = [
        { pageId: "font-tool", title: "字体转换解包", description: `批量互转或拆包这 ${total} 个字体文件`, badge: "推荐" },
      ];
      more = [
        { pageId: "font-subset", title: "字体子集化", description: "对单个字体按需裁切子集并生成 CSS" },
        { pageId: "font-split", title: "网页字体分包", description: "对单个中文字体按 70KB 切分为网页按需分包" },
      ];
    }
  } else if (subtitleCount === total) {
    kindLabel = total === 1 ? `${singleExt} 字幕 / 歌词` : `${total} 个字幕 / 歌词文件`;
    headline = "字幕与歌词格式互转、修复中文乱码与平移时间轴";
    primary = [
      { pageId: "subtitle-convert", title: "字幕歌词互转", description: "SRT / ASS / VTT / LRC / TXT 互转，自动修复 GBK 乱码", badge: "推荐" },
    ];
  } else if (total === 1 && peBinaryCount === 1) {
    kindLabel = `${singleExt} Windows 程序文件`;
    headline = "计算哈希校验或提取程序内嵌最高清应用图标";
    primary = [
      { pageId: "hash", title: "文件哈希", description: "计算 SHA-256 / MD5 核对官方校验摘要", badge: "推荐" },
      { pageId: "image", title: "提取高清应用图标", description: "从 PE 资源段无损提取 PNG / ICO / ICNS 图标", badge: "提取图标" },
    ];
  } else if (total === 1 && textDocCount === 1) {
    kindLabel = `${singleExt} 文本文档`;
    headline = "转为电子书格式、编码或加密校验";
    primary = [
      { pageId: "ebook", title: "电子书转换", description: "转为 EPUB / HTML / TXT / Markdown", badge: "推荐" },
      { pageId: "base64", title: "Base64 编解码", description: "将文件内容编码为 Base64 或解码还原" },
      { pageId: "hash", title: "文件哈希", description: "计算 SHA-256 / MD5 等摘要" },
      { pageId: "encrypt", title: "加密文件", description: "用密码或 RSA 公钥加密保护" },
    ];
  } else if (total === 1 && encryptedCount === 1) {
    kindLabel = `${singleExt} 加密文件`;
    headline = "使用密码或私钥解密还原";
    primary = [
      { pageId: "decrypt", title: "解密文件", description: "输入口令或选择 .pem 私钥解密还原原文件", badge: "推荐" },
      { pageId: "hash", title: "文件哈希", description: "核对密文完整性校验值" },
    ];
  } else if (total === 1 && keyCount === 1) {
    kindLabel = `${singleExt} 密钥文件`;
    headline = "用于公钥加密或私钥解密";
    primary = [
      { pageId: "encrypt", title: "使用公钥加密", description: "自动填入公钥，拖入待加密文件即可加密", badge: "公钥" },
      { pageId: "decrypt", title: "使用私钥解密", description: "自动填入私钥，拖入密文即可解密", badge: "私钥" },
    ];
  } else if (total === 1 && manifestCount === 1) {
    kindLabel = "哈希校验清单";
    headline = "一键核对清单中全部文件的完整性";
    primary = [
      {
        pageId: "hash",
        title: "核对校验清单",
        description: "逐项比对 SHA-256 / MD5 清单并标记篡改或缺失文件",
        badge: "推荐",
        hashMode: "manifest",
      },
      { pageId: "hash", title: "计算自身哈希", description: "计算此清单文件本身的哈希值", hashMode: "compute" },
    ];
  } else {
    kindLabel =
      total === 1
        ? singleExt
          ? `${singleExt} 文件`
          : KIND_DISPLAY_NAMES[defaultTo(singleKind, "other")]
        : `混合文件（${total} 项）`;
    headline = total > 1 ? "打包归档、批量重命名或批量校验" : "打包压缩、加密保护、哈希校验或编码";
    primary = [
      { pageId: "compress", title: "压缩打包", description: "打包为 ZIP / 7Z / TAR.ZST 等归档", badge: "推荐" },
      ...(total > 1
        ? [{ pageId: "rename" as PageId, title: "批量重命名", description: `统一改名全部 ${total} 个文件`, badge: "推荐" }]
        : []),
      { pageId: "hash", title: "文件哈希", description: "计算 SHA-256 / BLAKE3 / MD5 校验值" },
      ...(total === 1
        ? [
            { pageId: "encrypt" as PageId, title: "加密文件", description: "密码或公钥加密保护" },
            { pageId: "base64" as PageId, title: "Base64 编解码", description: "文件转 Base64 或解码还原" },
          ]
        : [{ pageId: "burn" as PageId, title: "刻录光盘", description: "写入光盘或生成 ISO" }]),
    ];
  }

  const seen = new Set<string>();
  const dedupedPrimary = dedupeSuggestions(primary, seen);
  const dedupedMore = dedupeSuggestions(more, seen);

  const universalCandidates: SmartSuggestionItem[] = [
    { pageId: "compress", title: "压缩打包", description: "打成 ZIP / 7Z / TAR.ZST" },
    { pageId: "file-meta", title: "文件时间属性", description: "修改创建时间、修改时间或只读属性" },
    ...(total > 1 ? [{ pageId: "rename" as PageId, title: "批量重命名", description: "统一改名与编号" }] : []),
    ...(!hasDir ? [{ pageId: "hash" as PageId, title: "文件哈希", description: "计算校验摘要" }] : []),
    ...(total === 1 && !hasDir
      ? [
          { pageId: "encrypt" as PageId, title: "加密", description: "密码 / 公钥加密" },
          { pageId: "base64" as PageId, title: "Base64", description: "文件编解码" },
        ]
      : []),
    { pageId: "burn", title: "刻录光盘", description: "刻录到光盘 / ISO" },
  ];
  const dedupedUniversal = dedupeSuggestions(universalCandidates, seen);

  return {
    headline,
    kindLabel,
    primary: dedupedPrimary,
    more: dedupedMore,
    universal: dedupedUniversal,
  };
}
