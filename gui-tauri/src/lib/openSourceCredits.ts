export type CreditStackKey = "rust" | "typescript" | "native";

export interface OpenSourceCredit {
  name: string;
  packages?: string;
  stack: CreditStackKey;
  license: string;
  role: string;
  url: string;
}

/** zpack 桌面应用对外版本号（与 tauri.conf.json / package.json 保持一致） */
export const APP_RELEASE_VERSION = "0.1.0";

/** zpack 项目开源仓库地址 */
export const APP_REPOSITORY_URL = "https://github.com/guohub8080/zpack";

/** 按技术栈归类的开源致谢清单（覆盖 Rust 引擎与壳、TypeScript 前端及静态内置原生引擎/模型） */
export const OPEN_SOURCE_CREDITS: readonly OpenSourceCredit[] = [
  // ── Rust 端（核心引擎与 Tauri 桌面壳） ──
  {
    name: "Tauri 2",
    packages: "tauri · tauri-build · tauri-plugin-dialog · tauri-plugin-opener",
    stack: "rust",
    license: "Apache-2.0 / MIT",
    role: "跨平台原生桌面应用壳、窗口沉浸式控制与系统文件框桥接",
    url: "https://tauri.app",
  },
  {
    name: "zip (zip2)",
    packages: "zip",
    stack: "rust",
    license: "MIT",
    role: "ZIP 容器读写、WinZip AES / ZipCrypto 解密与多算法支持",
    url: "https://github.com/zip-rs/zip2",
  },
  {
    name: "flate2 (zlib-rs) & libdeflater",
    packages: "flate2 · libdeflater · crc32fast",
    stack: "rust",
    license: "MIT / Apache-2.0",
    role: "纯 Rust 流式分块并行 Deflate/Gzip、高压档位编码与硬件加速 CRC32",
    url: "https://github.com/rust-lang/flate2-rs",
  },
  {
    name: "tar-rs / zstd-rs / bzip2-rs / lzma-rust2",
    packages: "tar · zstd · bzip2 · lzma-rust2 · brotli · lz4_flex",
    stack: "rust",
    license: "MIT / Apache-2.0 / BSD-3-Clause",
    role: "TAR 家族、多线程 Zstd、Bzip2、XZ/LZMA/Lzip、Brotli 与 LZ4 编解码",
    url: "https://github.com/gyscos/zstd-rs",
  },
  {
    name: "sevenz-rust2 & rars",
    packages: "sevenz-rust2 · rars",
    stack: "rust",
    license: "Apache-2.0",
    role: "7z 归档（含加密头）与 RAR 1.3–7 只读解压与分卷解析",
    url: "https://github.com/hasenbanck/sevenz-rust",
  },
  {
    name: "wim-format & ms-compress",
    packages: "wim-format · ms-compress",
    stack: "rust",
    license: "LGPL-2.1+",
    role: "WIM / ESD / CAB 容器解析与 LZX / XPRESS / LZMS / Quantum 解码",
    url: "https://github.com/CaddyGlow/wim-rs",
  },
  {
    name: "hadris & atlas-iso9660",
    packages: "hadris-iso · hadris-udf · hadris-fs · atlas-iso9660",
    stack: "rust",
    license: "MIT / Apache-2.0",
    role: "ISO9660 / Joliet / Rock Ridge 读取与 ISO + UDF 1.50 桥接镜像写入",
    url: "https://github.com/hxyulin/hadris",
  },
  {
    name: "image-rs & fast_image_resize",
    packages: "image · tiff · weezl · fax · fast_image_resize",
    stack: "rust",
    license: "MIT / Apache-2.0",
    role: "纯 Rust 图片编解码、SIMD 高质量缩放、TIFF LZW 与传真编码解码",
    url: "https://github.com/image-rs/image",
  },
  {
    name: "rusto-rs",
    packages: "rusto-core · rusto-nn",
    stack: "rust",
    license: "MIT / Apache-2.0",
    role: "纯 Rust SIMD 神经网络推理引擎，纯内存驱动离线 OCR 文字识别",
    url: "https://github.com/byrizki/rusto-rs",
  },
  {
    name: "qrcode-rust & rqrr",
    packages: "qrcode · rqrr",
    stack: "rust",
    license: "MIT / Apache-2.0 / ISC",
    role: "离线二维码矩阵生成（V1–V40）与单图多码四顶点定位识别",
    url: "https://github.com/kennytm/qrcode-rust",
  },
  {
    name: "Google Fontations & woff2-rs",
    packages: "skera · read-fonts · skrifa · woff2-rs",
    stack: "rust",
    license: "MIT / Apache-2.0",
    role: "纯 Rust OpenType / TrueType 字体子集化、网页分包与 WOFF2 无损互转",
    url: "https://github.com/googlefonts/fontations",
  },
  {
    name: "lopdf & office_oxide",
    packages: "lopdf · office_oxide",
    stack: "rust",
    license: "MIT / Apache-2.0",
    role: "PDF 对象模型编辑 / 加密 / 合并，以及纯 Rust 旧版 DOC/XLS/PPT 转换",
    url: "https://github.com/J-F-Liu/lopdf",
  },
  {
    name: "RustCrypto & rand",
    packages: "aes · aes-gcm · rsa · sha1 · sha2 · md-5 · hmac · pbkdf2 · rand",
    stack: "rust",
    license: "MIT / Apache-2.0",
    role: "AES-256-GCM 文件加密、RSA 非对称加解密、密钥派生与哈希摘要校验",
    url: "https://github.com/RustCrypto",
  },
  {
    name: "Serde / Chrono / Unicode",
    packages: "serde · serde_json · chrono · unicode-normalization · unicode-general-category",
    stack: "rust",
    license: "MIT / Apache-2.0",
    role: "CLI JSON 信封契约序列化、时间元数据与跨平台 Unicode NFC 规范化",
    url: "https://serde.rs",
  },
  {
    name: "windows-rs & libc",
    packages: "windows · windows-core · libc",
    stack: "rust",
    license: "MIT / Apache-2.0",
    role: "Windows IMAPI2 光盘刻录 / COM 原生接口与 Unix POSIX 系统调用",
    url: "https://github.com/microsoft/windows-rs",
  },

  // ── TypeScript / 前端界面端 ──
  {
    name: "React & React DOM",
    packages: "react · react-dom",
    stack: "typescript",
    license: "MIT",
    role: "桌面端声明式交互界面与组件渲染核心",
    url: "https://react.dev",
  },
  {
    name: "TypeScript & Vite",
    packages: "typescript · vite · @vitejs/plugin-react",
    stack: "typescript",
    license: "Apache-2.0 / MIT",
    role: "全链路静态类型约束、开发热更新与前端静态包构建",
    url: "https://vite.dev",
  },
  {
    name: "Tailwind CSS v4",
    packages: "tailwindcss · @tailwindcss/vite · tailwind-merge · clsx",
    stack: "typescript",
    license: "MIT",
    role: "原子化视觉令牌体系、明暗主题适配与样式合并工具",
    url: "https://tailwindcss.com",
  },
  {
    name: "Base UI",
    packages: "@base-ui/react",
    stack: "typescript",
    license: "MIT",
    role: "无障碍标签页、分段控件、弹窗与气泡提示等底层交互原语",
    url: "https://base-ui.com",
  },
  {
    name: "Jotai",
    packages: "jotai",
    stack: "typescript",
    license: "MIT",
    role: "细粒度原子化界面偏好与跨页面状态管理",
    url: "https://jotai.org",
  },
  {
    name: "PDF.js",
    packages: "pdfjs-dist",
    stack: "typescript",
    license: "Apache-2.0",
    role: "纯内存高清渲染 PDF 页面缩略图、可视化审阅与转图导出",
    url: "https://mozilla.github.io/pdf.js/",
  },
  {
    name: "dnd-kit",
    packages: "@dnd-kit/core · @dnd-kit/sortable · @dnd-kit/modifiers · @dnd-kit/utilities",
    stack: "typescript",
    license: "MIT",
    role: "PDF 页面可视化拖拽排序、多文件顺序编排与无障碍交互",
    url: "https://dndkit.com",
  },
  {
    name: "Lucide",
    packages: "lucide-react",
    stack: "typescript",
    license: "ISC",
    role: "全局一致的线性矢量工具图标与状态符号体系",
    url: "https://lucide.dev",
  },
  {
    name: "Tauri JS API & Plugins",
    packages: "@tauri-apps/api · @tauri-apps/cli · @tauri-apps/plugin-dialog · @tauri-apps/plugin-opener",
    stack: "typescript",
    license: "Apache-2.0 / MIT",
    role: "前端 IPC 命令调用、任务事件流监听与原生对话框集成",
    url: "https://tauri.app",
  },
  {
    name: "pathe",
    packages: "pathe",
    stack: "typescript",
    license: "MIT",
    role: "跨 macOS / Windows / Linux 统一规范的文件路径解析工具",
    url: "https://github.com/unjs/pathe",
  },

  // ── 静态内置底层引擎、编解码器与模型 ──
  {
    name: "FFmpeg",
    packages: "libavcodec · libavformat · libavfilter · libswscale · ffmpeg / ffprobe",
    stack: "native",
    license: "GPL-2.0+ / LGPL-2.1+",
    role: "静态内嵌音视频转码、剪辑、滤镜、硬件加速与流探测引擎",
    url: "https://ffmpeg.org",
  },
  {
    name: "7-Zip",
    packages: "ip7z/7zip Alone2 (已剥离 RAR 模块)",
    stack: "native",
    license: "LGPL-2.1+",
    role: "官方 C++ 静态直调 .7z 高压缩率与加密头归档写入引擎",
    url: "https://www.7-zip.org",
  },
  {
    name: "PaddleOCR (PP-OCRv5-mobile)",
    packages: "det.mnn · rec.mnn · dict.txt",
    stack: "native",
    license: "Apache-2.0",
    role: "静态内嵌的轻量离线中英文多语种 OCR 检测与识别模型权重",
    url: "https://github.com/PaddlePaddle/PaddleOCR",
  },
  {
    name: "x264 & x265",
    packages: "libx264 · libx265",
    stack: "native",
    license: "GPL-2.0+",
    role: "静态内嵌 H.264 (AVC) 与 H.265 (HEVC) 高品质软件视频编码器",
    url: "https://www.videolan.org/developers/x264.html",
  },
  {
    name: "libaom / libvpx / libopus / LAME / libjxl",
    packages: "AV1 · VP8/VP9 · Opus · MP3 · JPEG XL",
    stack: "native",
    license: "BSD / LGPL",
    role: "静态内嵌现代音视频与下一代静态图像编解码器家族",
    url: "https://aomedia.org",
  },
];
