export type PageId =
  | "home"
  | "compress"
  | "extract"
  | "burn"
  | "archive"
  | "media"
  | "video-clip"
  | "video-split"
  | "video-speed"
  | "video-merge"
  | "video-mux"
  | "video-demux"
  | "video-rotate"
  | "video-crop"
  | "video-delogo"
  | "video-watermark"
  | "video-subtitle"
  | "subtitle-convert"
  | "video-filter"
  | "video-metadata"
  | "video-gif"
  | "video-screenshot"
  | "video-cover"
  | "video-insert-frame"
  | "audio"
  | "audio-merge"
  | "audio-mix"
  | "audio-clip"
  | "audio-split"
  | "audio-filter"
  | "audio-cover"
  | "audio-metadata"
  | "image"
  | "image-resize"
  | "image-rotate"
  | "image-crop"
  | "image-watermark"
  | "image-filter"
  | "image-merge"
  | "image-livephoto"
  | "image-ocr"
  | "image-redact"
  | "image-new"
  | "pdf-edit"
  | "pdf-merge"
  | "pdf-split"
  | "pdf-from-images"
  | "pdf-to-images"
  | "pdf-compress"
  | "pdf-encrypt"
  | "pdf-decrypt"
  | "pdf-to-text"
  | "office"
  | "office-upgrade"
  | "office-data"
  | "doc-images"
  | "ebook"
  | "rename"
  | "file-meta"
  | "font-tool"
  | "font-subset"
  | "font-split"
  | "qr-code"
  | "keys"
  | "encrypt"
  | "decrypt"
  | "base64"
  | "hash"
  | "random-password"
  | "random-uuid"
  | "tasks"
  | "settings";

export interface NavItemSpec {
  id: PageId;
  label: string;
  implemented: boolean;
  cliHint?: string;
  keywords?: string;
}

export interface NavGroupSpec {
  title: string;
  items: NavItemSpec[];
}

export const NAV_GROUPS: NavGroupSpec[] = [
  {
    title: "归档",
    items: [
      { id: "compress", label: "压缩台", implemented: true, keywords: "zip 7z tar zst yasuo 打包 归档" },
      { id: "extract", label: "解压台", implemented: true, keywords: "unzip rar 7z tar jieya 解压缩" },
      { id: "burn", label: "刻录光盘", implemented: true, keywords: "iso cd dvd blu-ray kelu 光盘" },
      { id: "archive", label: "归档浏览", implemented: true, cliHint: "zpack list / test / extract", keywords: "list test 预览 校验 压缩包" },
    ],
  },
  {
    title: "视频",
    items: [
      { id: "media", label: "视频转换压缩", implemented: true, cliHint: "zpack media info / preset / convert / compress / hls", keywords: "mp4 mkv mov webm m3u8 ts hls zhuanhuan yasuo 转码 合并" },
      { id: "video-clip", label: "视频剪辑", implemented: true, cliHint: "zpack media clip", keywords: "trim cut jianji 裁剪 区间" },
      { id: "video-split", label: "视频分割", implemented: true, cliHint: "zpack media split", keywords: "fenge 分段 切分" },
      { id: "video-speed", label: "视频变速", implemented: true, cliHint: "zpack media speed", keywords: "biansu 倍速 快进 慢放" },
      { id: "video-merge", label: "视频拼接", implemented: true, cliHint: "zpack media merge", keywords: "concat join pinjie 合并" },
      { id: "video-mux", label: "视频配乐消音", implemented: true, cliHint: "zpack media mux", keywords: "bgm mute peiyue xiaoyin 替换音轨 静音" },
      { id: "video-demux", label: "视频拆流", implemented: true, cliHint: "zpack media demux", keywords: "chailiu 分离 音视频轨 无损" },
      { id: "video-rotate", label: "视频旋转翻转", implemented: true, cliHint: "zpack media rotate / flip", keywords: "xuanzhuan fanzhuan 镜像 烘焙" },
      { id: "video-crop", label: "视频裁切", implemented: true, cliHint: "zpack media crop", keywords: "caiqie 画面裁剪 黑边" },
      { id: "video-delogo", label: "视频去水印", implemented: true, cliHint: "zpack media delogo / blur", keywords: "qushuiyin 马赛克 模糊 台标" },
      { id: "video-watermark", label: "视频加水印", implemented: true, cliHint: "zpack media watermark", keywords: "shuiyin 文字水印 图片水印" },
      { id: "video-subtitle", label: "视频字幕", implemented: true, cliHint: "zpack media subtitle", keywords: "srt ass vtt zimu 软封 硬烧 提取" },
      { id: "subtitle-convert", label: "字幕歌词互转", implemented: true, cliHint: "zpack subtitle", keywords: "srt ass ssa vtt lrc txt 字幕 歌词 时间轴 乱码" },
      { id: "video-filter", label: "视频滤镜调色", implemented: true, cliHint: "zpack media filter", keywords: "lvjing tiaose 防抖 降噪 亮度 对比度 饱和度 画幅" },
      { id: "video-metadata", label: "视频元数据", implemented: true, cliHint: "zpack media metadata", keywords: "yuanshuju tag 标签 标题 作者 清除" },
      { id: "video-gif", label: "视频转 GIF", implemented: true, cliHint: "zpack media gif", keywords: "dongtu 动图 表情包" },
      { id: "video-screenshot", label: "视频截图", implemented: true, cliHint: "zpack media screenshot", keywords: "jietu 静帧 导帧 抽帧" },
      { id: "video-cover", label: "视频封面", implemented: true, cliHint: "zpack media cover", keywords: "fengmian 缩略图 内嵌" },
      { id: "video-insert-frame", label: "视频插静帧", implemented: true, cliHint: "zpack media insert-frame", keywords: "jingzhen 片头 片尾 插入图片" },
    ],
  },
  {
    title: "音频",
    items: [
      { id: "audio", label: "音频转换压缩", implemented: true, cliHint: "zpack audio info / convert / compress", keywords: "mp3 flac wav aac m4a ogg opus 提取音频 转码" },
      { id: "audio-merge", label: "音频拼接", implemented: true, cliHint: "zpack audio merge", keywords: "pinjie 合并 首尾" },
      { id: "audio-mix", label: "音频混音", implemented: true, cliHint: "zpack audio mix", keywords: "hunyin 多轨 叠加" },
      { id: "audio-clip", label: "音频裁剪", implemented: true, cliHint: "zpack audio clip", keywords: "caijian 剪辑 区间 截取" },
      { id: "audio-split", label: "音频分段", implemented: true, cliHint: "zpack audio split", keywords: "fenduan 分割 切分" },
      { id: "audio-filter", label: "音频音效", implemented: true, cliHint: "zpack audio filter", keywords: "yinxiao 音量 增益 变速 淡入淡出 降噪" },
      { id: "audio-cover", label: "音频封面", implemented: true, cliHint: "zpack audio cover", keywords: "fengmian 专辑封面" },
      { id: "audio-metadata", label: "音频标签", implemented: true, cliHint: "zpack audio metadata", keywords: "id3 tag biaoqian 元数据 歌手 专辑" },
    ],
  },
  {
    title: "图片",
    items: [
      { id: "image", label: "图片转换压缩", implemented: true, cliHint: "zpack image convert / compress / info", keywords: "png jpg jpeg webp heic avif svg icns qoi psd exe apng bmp ico 转格式 压缩 图标" },
      { id: "image-resize", label: "图片缩放", implemented: true, cliHint: "zpack image resize", keywords: "suofang 尺寸 分辨率 ppi 印刷 毫米 厘米" },
      { id: "image-rotate", label: "图片旋转翻转", implemented: true, cliHint: "zpack image rotate / mirror / flip", keywords: "xuanzhuan jingxiang 镜像 翻转" },
      { id: "image-crop", label: "图片裁切", implemented: true, cliHint: "zpack image crop", keywords: "caiqie 裁剪" },
      { id: "image-watermark", label: "图片水印", implemented: true, cliHint: "zpack image watermark", keywords: "shuiyin 文字水印 平铺" },
      { id: "image-filter", label: "图片调色", implemented: true, cliHint: "zpack image filter", keywords: "tiaose lvjing 滤镜 灰度 怀旧 模糊 锐化 亮度 对比度" },
      { id: "image-merge", label: "长图拼接", implemented: true, cliHint: "zpack image merge", keywords: "changtu pinjie 纵向 横向 拼图" },
      { id: "image-livephoto", label: "实况照片", implemented: true, cliHint: "zpack image livephoto / livephoto-make", keywords: "heic mov jpg live photo motion photo shikuang 动态视频 实况合成 提取" },
      { id: "image-ocr", label: "图片识别", implemented: true, cliHint: "zpack image ocr / qr decode", keywords: "ocr qrcode qr erweima 二维码 扫码 解码 图片识别 文字识别 提取文字 粘贴截图" },
      { id: "image-redact", label: "图片打码", implemented: true, cliHint: "zpack image redact", keywords: "dama 隐私打码 马赛克 高斯模糊 手机号 邮箱 证件 遮盖" },
      { id: "image-new", label: "新建图片", implemented: true, cliHint: "zpack image new", keywords: "xinjian 空白图 纯色 A4 A3 画布" },
    ],
  },
  {
    title: "PDF",
    items: [
      { id: "pdf-edit", label: "PDF 编辑", implemented: true, cliHint: "zpack pdf reorder / rotate / mirror / extract / resize", keywords: "bianji 页面排序 旋转 镜像 删页 纸张" },
      { id: "pdf-merge", label: "PDF 合并", implemented: true, cliHint: "zpack pdf merge", keywords: "hebing 拼接" },
      { id: "pdf-split", label: "PDF 拆分", implemented: true, cliHint: "zpack pdf split", keywords: "chaifen 分割" },
      { id: "pdf-from-images", label: "图片转 PDF", implemented: true, cliHint: "zpack pdf from-images", keywords: "image pdf 合成" },
      { id: "pdf-to-images", label: "PDF 转图片", implemented: true, cliHint: "纯内存高清渲染导出 PNG / JPG / WebP", keywords: "pdf image 渲染 导出图片" },
      { id: "pdf-compress", label: "PDF 压缩", implemented: true, cliHint: "zpack pdf compress", keywords: "yasuo 瘦身" },
      { id: "pdf-encrypt", label: "PDF 加密", implemented: true, cliHint: "zpack pdf encrypt", keywords: "jiami 密码 保护" },
      { id: "pdf-decrypt", label: "PDF 解密", implemented: true, cliHint: "zpack pdf decrypt", keywords: "jiemi 移除密码" },
      { id: "pdf-to-text", label: "PDF 提文字", implemented: true, cliHint: "zpack pdf to-text [--ocr --ocr-engine builtin]", keywords: "wenzi txt ocr ppocr paddle 扫描件 纯文本 提取" },
    ],
  },
  {
    title: "文档",
    items: [
      { id: "office", label: "Office 转 PDF", implemented: true, cliHint: "zpack office to-pdf / ofd", keywords: "word excel ppt wps doc xls ofd 发票 pdf 导出" },
      { id: "office-upgrade", label: "旧文档转新版", implemented: true, cliHint: "zpack office convert", keywords: "doc docx docm dotx xls xlsx xlsm ppt pptx pptm wps et dps 旧版 新版 去宏" },
      { id: "office-data", label: "表格与文档提取", implemented: true, cliHint: "zpack office sheet / extract / clean", keywords: "xlsx xls csv tsv json markdown ods html 表格互转 提取文字 宏清理" },
      { id: "doc-images", label: "提取文档原图", implemented: true, cliHint: "zpack office extract-image / pdf extract-image", keywords: "pdf word docx doc wps ppt pptx excel xlsx xls ofd odt extract-image images tiqu tupian 提取图片 原图 插图" },
      { id: "ebook", label: "电子书与漫画", implemented: true, cliHint: "zpack ebook convert / detect", keywords: "epub mobi azw3 fb2 cbz cbr pdf txt md html dianzishu 漫画" },
    ],
  },
  {
    title: "字体",
    items: [
      { id: "font-tool", label: "字体转换解包", implemented: true, cliHint: "zpack font convert / unpack", keywords: "ttf otf woff woff2 ttc otc 字体 转换 解包 网页字体" },
      { id: "font-subset", label: "字体子集化", implemented: true, cliHint: "zpack font subset", keywords: "subset css font-face woff2 ttc 字体 子集化 精简 常用字 unicode" },
      { id: "font-split", label: "网页字体分包", implemented: true, cliHint: "zpack font split", keywords: "split chunk woff2 css ttc cn-font-split 网页字体 分包 切片 按需加载" },
    ],
  },
  {
    title: "效率工具",
    items: [
      { id: "qr-code", label: "二维码", implemented: true, cliHint: "zpack qr encode / sheet", keywords: "qrcode qr erweima 二维码 生码 美化 拼版 wifi 名片 草料" },
      { id: "rename", label: "批量重命名", implemented: true, cliHint: "zpack rename", keywords: "chongmingming 序号 前缀 后缀 替换 日期" },
      { id: "file-meta", label: "文件时间属性", implemented: true, keywords: "meta timestamp mtime ctime 创建时间 修改时间 访问时间 只读 隐藏 属性" },
    ],
  },
  {
    title: "加密与编码",
    items: [
      { id: "keys", label: "生成密钥", implemented: true, cliHint: "zpack crypto genkey", keywords: "rsa pem keypair 公钥 私钥 miyao" },
      { id: "encrypt", label: "加密", implemented: true, cliHint: "zpack crypto encrypt", keywords: "aes rsa jiami 文件加密" },
      { id: "decrypt", label: "解密", implemented: true, cliHint: "zpack crypto decrypt", keywords: "aes rsa jiemi 文件解密" },
      { id: "base64", label: "Base64", implemented: true, cliHint: "zpack base64", keywords: "encode decode 编码 解码" },
      { id: "hash", label: "文件哈希", implemented: true, cliHint: "zpack hash", keywords: "md5 sha1 sha256 sha512 blake3 校验 摘要" },
      { id: "random-password", label: "随机密码", implemented: true, cliHint: "zpack crypto password", keywords: "password mima 密码生成 随机" },
      { id: "random-uuid", label: "UUID 生成", implemented: true, cliHint: "zpack crypto uuid", keywords: "uuid guid v4 随机" },
    ],
  },
];

export const PAGE_LABELS: Record<PageId, string> = {
  home: "万能入口",
  compress: "压缩台",
  extract: "解压台",
  burn: "刻录光盘",
  archive: "归档浏览",
  media: "视频转换压缩",
  "video-clip": "视频剪辑",
  "video-split": "视频分割",
  "video-speed": "视频变速",
  "video-merge": "视频拼接",
  "video-mux": "视频配乐消音",
  "video-demux": "视频拆流",
  "video-rotate": "视频旋转翻转",
  "video-crop": "视频裁切",
  "video-delogo": "视频去水印",
  "video-watermark": "视频加水印",
  "video-subtitle": "视频字幕",
  "subtitle-convert": "字幕歌词互转",
  "video-filter": "视频滤镜调色",
  "video-metadata": "视频元数据",
  "video-gif": "视频转 GIF",
  "video-screenshot": "视频截图",
  "video-cover": "视频封面",
  "video-insert-frame": "视频插静帧",
  audio: "音频转换压缩",
  "audio-merge": "音频拼接",
  "audio-mix": "音频混音",
  "audio-clip": "音频裁剪",
  "audio-split": "音频分段",
  "audio-filter": "音频音效",
  "audio-cover": "音频封面",
  "audio-metadata": "音频标签",
  image: "图片转换压缩",
  "image-resize": "图片缩放",
  "image-rotate": "图片旋转翻转",
  "image-crop": "图片裁切",
  "image-watermark": "图片水印",
  "image-filter": "图片调色",
  "image-merge": "长图拼接",
  "image-livephoto": "实况照片",
  "image-ocr": "图片识别",
  "image-redact": "图片打码",
  "image-new": "新建图片",
  "pdf-edit": "PDF 编辑",
  "pdf-merge": "PDF 合并",
  "pdf-split": "PDF 拆分",
  "pdf-from-images": "图片转 PDF",
  "pdf-to-images": "PDF 转图片",
  "pdf-compress": "PDF 压缩",
  "pdf-encrypt": "PDF 加密",
  "pdf-decrypt": "PDF 解密",
  "pdf-to-text": "PDF 提文字",
  office: "Office 转 PDF",
  "office-upgrade": "旧文档转新版",
  "office-data": "表格与文档提取",
  "doc-images": "提取文档原图",
  ebook: "电子书与漫画",
  rename: "批量重命名",
  "file-meta": "文件时间属性",
  "font-tool": "字体转换解包",
  "font-subset": "字体子集化",
  "font-split": "网页字体分包",
  "qr-code": "二维码",
  keys: "生成密钥",
  encrypt: "加密",
  decrypt: "解密",
  base64: "Base64",
  hash: "文件哈希",
  "random-password": "随机密码",
  "random-uuid": "UUID 生成",
  tasks: "处理台",
  settings: "设置",
};

export type ThemeMode = "system" | "light" | "dark";
export type UiScaleKey = "100" | "115" | "125" | "140";
export type DonePolicy = "nothing" | "open-folder";
export type ContentAlign = "left" | "center";
export type MaxConcurrentTasks = 1 | 2 | 4;

export const UI_SCALES: { key: UiScaleKey; label: string; factor: number }[] = [
  { key: "100", label: "100%", factor: 1.0 },
  { key: "115", label: "115%", factor: 1.15 },
  { key: "125", label: "125%", factor: 1.25 },
  { key: "140", label: "140%", factor: 1.4 },
];

export interface AppSettings {
  theme: ThemeMode;
  scale: UiScaleKey | null;
  donePolicy: DonePolicy;
  contentAlign: ContentAlign;
  maxConcurrentTasks: MaxConcurrentTasks;
}

export interface EngineInfo {
  path: string | null;
  version: string | null;
  error: string | null;
  os: string;
  arch: string;
}

export interface PathInfo {
  path: string;
  exists: boolean;
  is_dir: boolean;
  size: number | null;
  error: string | null;
}

export interface EngineReply {
  exit_code: number;
  data: string | null;
  error_info: string | null;
  stdout: string | null;
  stdout_base64: string | null;
  cancelled: boolean;
}

export type TaskStatus = "queued" | "running" | "done" | "failed" | "cancelled";

export type TaskSummarizeKind =
  | "compress"
  | "extract"
  | "burn"
  | "archive-convert"
  | "video-convert"
  | "video-compress"
  | "audio-convert"
  | "audio-compress"
  | "media-studio"
  | "image-convert"
  | "image-compress"
  | "image-new"
  | "image-studio"
  | "pdf-merge"
  | "pdf-edit"
  | "pdf-tools"
  | "office"
  | "ebook"
  | "rename"
  | "generic";

export interface TaskLogEntry {
  time: string | null;
  message: string;
  tone?: "default" | "success" | "error";
}

export interface TaskItem {
  id: string;
  title: string;
  verb: string;
  summarizeKind: TaskSummarizeKind;
  summaryHint?: string;
  status: TaskStatus;
  percent: number | null;
  detail: string;
  result: string | null;
  folder: string | null;
  product: string | null;
  startedAt: number;
  elapsedSeconds: number | null;
  openAfter: DonePolicy;
  logs: TaskLogEntry[];
  /** 原始单步 CLI 参数，用于失败/取消后的一键重试 */
  retryArgs?: string[];
  retryWorkingDir?: string | null;
}

export interface ToastMessage {
  id: string;
  kind: "info" | "success" | "warning" | "error";
  text: string;
}

export type CompressFormat = ".zip" | ".7z" | ".tar.zst" | ".tar.gz" | ".tar";

export interface CompressFormatSpec {
  suffix: CompressFormat;
  label: string;
  encryptable: boolean;
  hint: string;
}

export const COMPRESS_FORMATS: CompressFormatSpec[] = [
  { suffix: ".zip", label: "ZIP", encryptable: true, hint: "通用兼容 · 支持 AES-256 加密" },
  { suffix: ".7z", label: "7Z", encryptable: true, hint: "官方 7-Zip 高压缩 · 支持文件名加密" },
  {
    suffix: ".tar.zst",
    label: "TAR.ZST",
    encryptable: false,
    hint: "Meta Zstandard 多线程 · 高压缩率与极速解压兼得",
  },
  { suffix: ".tar.gz", label: "TAR.GZ", encryptable: false, hint: "保留 Unix 权限 · 并行 gzip 压缩" },
  { suffix: ".tar", label: "TAR", encryptable: false, hint: "仅打包不压缩 · 速度最快" },
];

export interface VolumePreset {
  value: string;
  label: string;
  sizeText: string;
}

export const VOLUME_PRESETS: VolumePreset[] = [
  { value: "gmail", label: "Gmail · 25MB", sizeText: "25MB" },
  { value: "50MB", label: "邮箱 · 50MB", sizeText: "50MB" },
  { value: "1GB", label: "微信 · 1GB", sizeText: "1GB" },
  { value: "cd", label: "VCD 刻录 · 700MB", sizeText: "700MB" },
  { value: "dvd", label: "DVD 刻录 · 4.7GB", sizeText: "4.7GB" },
];

export interface ExtractInspect {
  format: string;
  fileCount: number;
  totalBytes: number;
  encrypted: boolean;
  volumes: number;
  error: string;
}

export interface BurnDevice {
  index: number;
  path: string;
  vendor: string;
  product: string;
  media: string;
  status: string;
  totalBytes: number | null;
  usedBytes: number | null;
  freeBytes: number | null;
}

export interface DiscExistingEntry {
  name: string;
  isDir: boolean;
  size: number | null;
  children?: DiscExistingEntry[];
}

export interface DiscExistingSummary {
  hasContent: boolean;
  volumeLabel: string;
  filesystem: string;
  entries: DiscExistingEntry[];
  totalCount: number;
  sessionCount?: number | null;
  visibleFilesBytes?: number | null;
}

export type BurnWriteMode = "multi" | "mastered";

export type BurnConflictPolicy = "rename" | "skip" | "overwrite" | "fail";

export const BURN_SPEEDS: { label: string; value: number }[] = [
  { label: "自动", value: 0 },
  { label: "4x", value: 4 },
  { label: "8x", value: 8 },
  { label: "16x", value: 16 },
  { label: "24x", value: 24 },
  { label: "32x", value: 32 },
  { label: "48x", value: 48 },
];

export interface TrackedEntry {
  path: string;
  isDir: boolean;
  size: number | null;
  sizing: boolean;
}

export interface PdfPageDetail {
  page: number;
  widthPt: number;
  heightPt: number;
  rotation: number;
  text: boolean;
  /** 非文字页检出的主光栅图观看态像素宽；文字页或无光栅图时为 null */
  widthPx: number | null;
  /** 非文字页检出的主光栅图观看态像素高；文字页或无光栅图时为 null */
  heightPx: number | null;
}

export interface PdfInfoReport {
  input: string;
  pageCount: number;
  widthPt: number;
  heightPt: number;
  widthMm: number;
  heightMm: number;
  sizeBytes: number;
  rotation: number;
  textBased: boolean;
  pages: PdfPageDetail[];
}

export interface PdfPaperPreset {
  value: string;
  label: string;
  sublabel: string;
  widthMm: number;
  heightMm: number;
}

export const PDF_PAPER_PRESETS: PdfPaperPreset[] = [
  { value: "a4", label: "A4 竖向", sublabel: "210 × 297 mm", widthMm: 210, heightMm: 297 },
  { value: "a4l", label: "A4 横向", sublabel: "297 × 210 mm", widthMm: 297, heightMm: 210 },
  { value: "a3", label: "A3 竖向", sublabel: "297 × 420 mm", widthMm: 297, heightMm: 420 },
  { value: "a3l", label: "A3 横向", sublabel: "420 × 297 mm", widthMm: 420, heightMm: 297 },
  { value: "a5", label: "A5 竖向", sublabel: "148 × 210 mm", widthMm: 148, heightMm: 210 },
  { value: "letter", label: "Letter", sublabel: "216 × 279 mm", widthMm: 216, heightMm: 279 },
  { value: "letterl", label: "Letter 横向", sublabel: "279 × 216 mm", widthMm: 279, heightMm: 216 },
  { value: "legal", label: "Legal", sublabel: "216 × 356 mm", widthMm: 216, heightMm: 356 },
];

export interface OfficeInstall {
  label: string;
  version: string;
  path: string;
  family: string | null;
  usable: boolean;
  note: string;
}

export interface OfficeEngine {
  engine: string;
  label: string;
  installs: OfficeInstall[];
  note: string;
}
