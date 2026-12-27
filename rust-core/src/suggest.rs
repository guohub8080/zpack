//! 万能入口与系统右键菜单共享的文件识别与动作推荐引擎（单一数据源）。
//!
//! 同时服务三端：
//! 1. **Tauri 桌面壳万能入口**（`HomePage` 经 `zpack suggest` 取得推荐卡片并跳入对应 `page_id`）；
//! 2. **macOS FinderSync 右键菜单**（`ZpackSync` 调一次 `zpack suggest <选区>` 动态渲染上下文二级菜单）；
//! 3. **Windows 资源管理器右键扩展**（静态复用本模块函数或调 `zpack suggest`，零重复规则维护）。
//!
//! 分类策略：已知扩展名与特殊文件名（如 `SHA256SUMS`、`.tar.zst`）优先按语义精确识别（保证 `.docx`/`.epub`/`.ofd`
//! 等 ZIP 封装格式不被误判成普通归档）；当路径存在且扩展名为空或未登记时，补做 32 字节文件头魔数嗅探。

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

/// 魔数嗅探时读取的文件头字节上限（覆蓋 PDF / ZIP / 7z / RAR / PNG / JPEG / ISOBMFF / WOFF2 / PEM 等）
const MAGIC_SNIFF_BYTES: usize = 32;

/// 复合归档后缀（须按后缀优先匹配，避免 `.tar.gz` 只截取到 `.gz`）
const ARCHIVE_COMPOUND_SUFFIXES: &[&str] = &[
    ".tar.gz",
    ".tar.xz",
    ".tar.bz2",
    ".tar.zst",
    ".tar.lz4",
    ".tar.lz",
];

/// 常见归档单扩展名（不含点号、全小写）
const ARCHIVE_EXTS: &[&str] = &[
    "zip", "7z", "rar", "tar", "gz", "tgz", "xz", "txz", "bz2", "tbz2", "zst", "tzst", "cab",
    "cpio", "ar", "rpm", "deb", "apk", "jar", "xpi", "lzh", "lha", "lz4", "lz", "br", "wim", "esd",
    "asar",
];

/// 光盘镜像扩展名
const DISC_IMAGE_EXTS: &[&str] = &["iso", "img", "bin"];

/// 视频扩展名
const VIDEO_EXTS: &[&str] = &[
    "mp4", "m4v", "mov", "mkv", "webm", "avi", "flv", "wmv", "ts", "m2ts", "m3u8", "mpg", "mpeg",
    "3gp", "ogv", "vob", "rmvb",
];

/// 音频扩展名
const AUDIO_EXTS: &[&str] = &[
    "mp3", "wav", "flac", "aac", "m4a", "m4r", "ogg", "opus", "wma", "aiff", "aif", "caf", "ac3",
    "dts", "wv", "ape", "amr", "mka", "silk",
];

/// HEIC / HEIF 扩展名
const HEIC_EXTS: &[&str] = &["heic", "heif"];

/// 普通图片扩展名
const IMAGE_EXTS: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "bmp", "tif", "tiff", "gif", "apng", "ico", "icns", "qoi", "svg",
    "svgz", "psd", "psb", "tga", "pcx", "avif", "jxl",
];

/// 旧版或带宏 / 模板 Office 扩展名
const OFFICE_LEGACY_EXTS: &[&str] = &[
    "doc", "wps", "docm", "dotx", "dotm", "xls", "et", "xlsm", "xltx", "xltm", "ppt", "dps",
    "pptm", "ppsx", "potx", "potm", "ppsm",
];

/// 现代 Office / ODF / RTF 文档扩展名
const OFFICE_MODERN_EXTS: &[&str] = &["docx", "xlsx", "pptx", "rtf", "odt", "ods", "odp"];

/// 纯文本表格数据扩展名
const SPREADSHEET_DATA_EXTS: &[&str] = &["csv", "tsv"];

/// 电子书与漫画归档扩展名
const EBOOK_EXTS: &[&str] = &[
    "epub", "mobi", "azw3", "azw", "fb2", "fbz", "cbz", "cbr", "cb7", "cbt",
];

/// 纯文本 / 网页文档扩展名
const TEXT_DOC_EXTS: &[&str] = &["txt", "md", "markdown", "html", "htm"];

/// 字体文件扩展名
const FONT_EXTS: &[&str] = &["ttf", "otf", "woff", "woff2", "ttc", "otc"];

/// Windows PE 二进制扩展名
const PE_BINARY_EXTS: &[&str] = &["exe", "dll"];

/// 加密文件扩展名
const ENCRYPTED_EXTS: &[&str] = &["zpack", "enc", "age", "gpg"];

/// 密钥文件扩展名
const KEY_EXTS: &[&str] = &["pem", "pub", "key"];

/// 哈希校验清单扩展名
const HASH_MANIFEST_EXTS: &[&str] = &["sha256", "sha512", "sha1", "md5", "blake3", "checksums"];

/// 哈希校验清单特殊文件名（全小写）
const HASH_MANIFEST_FILENAMES: &[&str] = &[
    "sha256sums",
    "sha256sums.txt",
    "md5sums",
    "md5sums.txt",
    "checksums.txt",
];

/// 字幕与歌词扩展名
const SUBTITLE_EXTS: &[&str] = &["srt", "ass", "ssa", "vtt", "lrc"];

/// 无需先拖入文件的快捷起步工具（万能入口空态展示）
pub const QUICK_START_TOOLS: &[QuickStartTool] = &[
    QuickStartTool {
        page_id: "qr-code",
        title: "二维码",
        description: "美化生码、批量生成与 A4 拼版打印",
    },
    QuickStartTool {
        page_id: "image-new",
        title: "新建图片",
        description: "纯色或透明画布、标准纸型",
    },
    QuickStartTool {
        page_id: "random-password",
        title: "随机密码",
        description: "安全随机高强度密码",
    },
    QuickStartTool {
        page_id: "random-uuid",
        title: "UUID 生成",
        description: "批量 RFC 4122 UUID v4",
    },
    QuickStartTool {
        page_id: "keys",
        title: "生成密钥",
        description: "RSA 公私钥对",
    },
    QuickStartTool {
        page_id: "base64",
        title: "Base64",
        description: "文本 / 文件编解码",
    },
];

/// 无需文件即可启动的快捷工具项
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuickStartTool {
    pub page_id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
}

/// 识别出的文件语义类别（21 类，与 GUI 万能入口完全同源）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileKind {
    Folder,
    Archive,
    DiscImage,
    Video,
    Audio,
    Heic,
    Image,
    Pdf,
    OfficeLegacy,
    OfficeModern,
    Ofd,
    SpreadsheetData,
    Ebook,
    TextDoc,
    Font,
    Encrypted,
    Key,
    HashManifest,
    Subtitle,
    PeBinary,
    Other,
}

impl FileKind {
    /// 稳定协议串（供 JSON 契约、前端与右键扩展消费）
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Folder => "folder",
            Self::Archive => "archive",
            Self::DiscImage => "disc-image",
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Heic => "heic",
            Self::Image => "image",
            Self::Pdf => "pdf",
            Self::OfficeLegacy => "office-legacy",
            Self::OfficeModern => "office-modern",
            Self::Ofd => "ofd",
            Self::SpreadsheetData => "spreadsheet-data",
            Self::Ebook => "ebook",
            Self::TextDoc => "text-doc",
            Self::Font => "font",
            Self::Encrypted => "encrypted",
            Self::Key => "key",
            Self::HashManifest => "hash-manifest",
            Self::Subtitle => "subtitle",
            Self::PeBinary => "pe-binary",
            Self::Other => "other",
        }
    }

    /// 面向用户的中文展示名
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Folder => "文件夹",
            Self::Archive => "压缩归档",
            Self::DiscImage => "光盘镜像",
            Self::Video => "视频",
            Self::Audio => "音频",
            Self::Heic => "HEIC / 实况照片",
            Self::Image => "图片",
            Self::Pdf => "PDF 文档",
            Self::OfficeLegacy => "旧版或带宏 Office 文档",
            Self::OfficeModern => "Office 文档",
            Self::Ofd => "OFD 电子发票 / 版式文档",
            Self::SpreadsheetData => "表格数据文件",
            Self::Ebook => "电子书 / 漫画",
            Self::TextDoc => "文本 / 网页文档",
            Self::Font => "字体文件",
            Self::Encrypted => "加密文件",
            Self::Key => "密钥文件",
            Self::HashManifest => "哈希校验清单",
            Self::Subtitle => "字幕 / 歌词文件",
            Self::PeBinary => "Windows 程序 / 动态库",
            Self::Other => "常规文件",
        }
    }
}

/// 推荐动作在系统右键菜单中的推荐执行形态
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionMode {
    /// 可后台静默一键执行 `zpack <cli_args...>`（也可在 GUI 中打开 `page_id`）
    Direct,
    /// 需要用户交互调参：由右键菜单以 `--page <page_id> -- <paths...>` 唤起桌面端直达目标页
    Gui,
}

impl ActionMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::Gui => "gui",
        }
    }
}

/// 调用方传入的待识别条目
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuggestInput {
    pub path: String,
    pub is_dir: bool,
    pub exists: bool,
}

/// 单条输入经分类后的结构化结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassifiedItem {
    pub path: String,
    pub is_dir: bool,
    pub exists: bool,
    pub kind: FileKind,
    pub extension: String,
    pub detected_by_magic: bool,
}

/// 单条推荐动作（同时携带 GUI 路由与右键直跑命令模板）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuggestAction {
    pub page_id: &'static str,
    pub title: String,
    pub description: String,
    pub badge: Option<&'static str>,
    pub hash_mode: Option<&'static str>,
    pub mode: ActionMode,
    pub cli_args: Option<Vec<String>>,
}

/// 面向一组选中文件 / 文件夹的完整推荐计划
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuggestPlan {
    pub kind_label: String,
    pub headline: String,
    pub items: Vec<ClassifiedItem>,
    pub primary: Vec<SuggestAction>,
    pub more: Vec<SuggestAction>,
    pub universal: Vec<SuggestAction>,
}

/// 推荐引擎主入口：接收原始路径列表；`probe_fs = true` 时检测磁盘目录属性并对未知后缀做文件头魔数嗅探
pub fn suggest_paths(paths: &[String], probe_fs: bool) -> SuggestPlan {
    let inputs: Vec<SuggestInput> = paths
        .iter()
        .map(|raw_path| inspect_input_path(raw_path, probe_fs))
        .collect();
    suggest_inputs(&inputs, probe_fs)
}

/// 基于已知 `SuggestInput` 生成完整推荐计划（便于单元测试或已 `stat` 过的原生外壳直接调用）
pub fn suggest_inputs(inputs: &[SuggestInput], probe_magic: bool) -> SuggestPlan {
    let items: Vec<ClassifiedItem> = inputs
        .iter()
        .map(|input| classify_input(input, probe_magic))
        .collect();
    build_plan(items)
}

/// 探测单个路径是否存在以及是否为目录；不触碰磁盘时仅以末尾分隔符作轻量目录提示
fn inspect_input_path(raw_path: &str, probe_fs: bool) -> SuggestInput {
    let path_ref = Path::new(raw_path);
    if probe_fs && let Ok(metadata) = std::fs::metadata(path_ref) {
        return SuggestInput {
            path: raw_path.to_owned(),
            is_dir: metadata.is_dir(),
            exists: true,
        };
    }
    let looks_like_dir =
        raw_path.ends_with(std::path::MAIN_SEPARATOR) || raw_path.ends_with('/');
    SuggestInput {
        path: raw_path.to_owned(),
        is_dir: looks_like_dir,
        exists: false,
    }
}

/// 提取文件名（兼容跨平台 `/` 与 `\` 尾部分隔符）
fn leaf_name_lower(raw_path: &str) -> String {
    let trimmed = raw_path.trim_end_matches(['/', '\\']);
    let leaf = Path::new(trimmed)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(trimmed);
    leaf.to_ascii_lowercase()
}

/// 提取小写扩展名（优先识别 `.tar.gz` / `.tar.zst` 等复合归档后缀）
pub fn extract_lower_extension(raw_path: &str) -> String {
    let leaf = leaf_name_lower(raw_path);
    for compound in ARCHIVE_COMPOUND_SUFFIXES {
        if leaf.ends_with(compound) {
            return compound.trim_start_matches('.').to_owned();
        }
    }
    let Some(ext) = Path::new(&leaf).extension().and_then(|item| item.to_str()) else {
        return String::new();
    };
    if ext.is_empty() || ext == leaf {
        return String::new();
    }
    ext.to_ascii_lowercase()
}

/// 按文件名与扩展名分类单个条目；扩展名未知且文件存在于磁盘时，回退至 32 字节魔数嗅探
pub fn classify_input(input: &SuggestInput, probe_magic: bool) -> ClassifiedItem {
    if input.is_dir {
        return ClassifiedItem {
            path: input.path.clone(),
            is_dir: true,
            exists: input.exists,
            kind: FileKind::Folder,
            extension: String::new(),
            detected_by_magic: false,
        };
    }

    let leaf = leaf_name_lower(&input.path);
    let extension = extract_lower_extension(&input.path);
    let ext_kind = classify_by_name_and_ext(&leaf, &extension);

    if ext_kind != FileKind::Other {
        return ClassifiedItem {
            path: input.path.clone(),
            is_dir: false,
            exists: input.exists,
            kind: ext_kind,
            extension,
            detected_by_magic: false,
        };
    }

    if probe_magic
        && input.exists
        && let Some(magic_kind) = sniff_magic_kind(Path::new(&input.path))
    {
        return ClassifiedItem {
            path: input.path.clone(),
            is_dir: false,
            exists: true,
            kind: magic_kind,
            extension,
            detected_by_magic: true,
        };
    }

    ClassifiedItem {
        path: input.path.clone(),
        is_dir: false,
        exists: input.exists,
        kind: FileKind::Other,
        extension,
        detected_by_magic: false,
    }
}

/// 仅根据小写文件名与扩展名判断语义类型
fn classify_by_name_and_ext(leaf_lower: &str, ext_lower: &str) -> FileKind {
    if HASH_MANIFEST_FILENAMES.contains(&leaf_lower) {
        return FileKind::HashManifest;
    }
    for compound in ARCHIVE_COMPOUND_SUFFIXES {
        if leaf_lower.ends_with(compound) {
            return FileKind::Archive;
        }
    }
    if DISC_IMAGE_EXTS.contains(&ext_lower) {
        return FileKind::DiscImage;
    }
    if ARCHIVE_EXTS.contains(&ext_lower) {
        return FileKind::Archive;
    }
    if VIDEO_EXTS.contains(&ext_lower) {
        return FileKind::Video;
    }
    if AUDIO_EXTS.contains(&ext_lower) {
        return FileKind::Audio;
    }
    if HEIC_EXTS.contains(&ext_lower) {
        return FileKind::Heic;
    }
    if IMAGE_EXTS.contains(&ext_lower) {
        return FileKind::Image;
    }
    if ext_lower == "pdf" {
        return FileKind::Pdf;
    }
    if ext_lower == "ofd" {
        return FileKind::Ofd;
    }
    if OFFICE_LEGACY_EXTS.contains(&ext_lower) {
        return FileKind::OfficeLegacy;
    }
    if OFFICE_MODERN_EXTS.contains(&ext_lower) {
        return FileKind::OfficeModern;
    }
    if SPREADSHEET_DATA_EXTS.contains(&ext_lower) {
        return FileKind::SpreadsheetData;
    }
    if EBOOK_EXTS.contains(&ext_lower) {
        return FileKind::Ebook;
    }
    if TEXT_DOC_EXTS.contains(&ext_lower) {
        return FileKind::TextDoc;
    }
    if FONT_EXTS.contains(&ext_lower) {
        return FileKind::Font;
    }
    if ENCRYPTED_EXTS.contains(&ext_lower) {
        return FileKind::Encrypted;
    }
    if KEY_EXTS.contains(&ext_lower) {
        return FileKind::Key;
    }
    if HASH_MANIFEST_EXTS.contains(&ext_lower) {
        return FileKind::HashManifest;
    }
    if SUBTITLE_EXTS.contains(&ext_lower) {
        return FileKind::Subtitle;
    }
    if PE_BINARY_EXTS.contains(&ext_lower) {
        return FileKind::PeBinary;
    }
    FileKind::Other
}

/// 读取文件前 32 字节做零依赖魔数嗅探（仅用于无扩展名或未登记扩展名的兜底识别）
pub fn sniff_magic_kind(path: &Path) -> Option<FileKind> {
    let mut file = File::open(path).ok()?;
    let mut header = [0u8; MAGIC_SNIFF_BYTES];
    let read_len = file.read(&mut header).ok()?;
    classify_magic_bytes(&header[..read_len])
}

/// 纯字节魔数判定（无磁盘 I/O，便于单测全覆盖）
pub fn classify_magic_bytes(bytes: &[u8]) -> Option<FileKind> {
    if bytes.len() < 4 {
        return None;
    }
    if bytes.starts_with(b"%PDF-") {
        return Some(FileKind::Pdf);
    }
    // 图片魔数（PNG / JPEG / GIF / WEBP / JXL / QOI）
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
        || bytes.starts_with(&[0xFF, 0xD8, 0xFF])
        || bytes.starts_with(b"GIF87a")
        || bytes.starts_with(b"GIF89a")
        || bytes.starts_with(b"qoif")
        || bytes.starts_with(&[0x00, 0x00, 0x00, 0x0C, b'J', b'X', b'L', b' ', 0x0D, 0x0A, 0x87, 0x0A])
    {
        return Some(FileKind::Image);
    }
    // RIFF 容器：WEBP / WAVE / AVI
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") {
        let form = &bytes[8..12];
        if form == b"WEBP" {
            return Some(FileKind::Image);
        }
        if form == b"WAVE" {
            return Some(FileKind::Audio);
        }
        if form == b"AVI " {
            return Some(FileKind::Video);
        }
    }
    // ISOBMFF (`ftyp` box)：HEIC / AVIF / M4A / MP4 / MOV
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        let brand = &bytes[8..12];
        if matches!(brand, b"heic" | b"heix" | b"hevc" | b"mif1" | b"msf1") {
            return Some(FileKind::Heic);
        }
        if matches!(brand, b"avif" | b"avis") {
            return Some(FileKind::Image);
        }
        if matches!(brand, b"M4A " | b"M4B ") {
            return Some(FileKind::Audio);
        }
        return Some(FileKind::Video);
    }
    // 视频魔数：Matroska / WebM / FLV
    if bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) || bytes.starts_with(b"FLV\x01") {
        return Some(FileKind::Video);
    }
    // 音频魔数：FLAC / OGG / ID3
    if bytes.starts_with(b"fLaC") || bytes.starts_with(b"OggS") || bytes.starts_with(b"ID3") {
        return Some(FileKind::Audio);
    }
    // 字体魔数：WOFF2 / WOFF / TTC / OpenType CFF
    if bytes.starts_with(b"wOF2")
        || bytes.starts_with(b"wOFF")
        || bytes.starts_with(b"ttcf")
        || bytes.starts_with(b"OTTO")
    {
        return Some(FileKind::Font);
    }
    // 归档魔数：ZIP / 7z / RAR / GZIP / XZ / BZIP2 / ZSTD / CAB / WIM
    if bytes.starts_with(&[b'P', b'K', 0x03, 0x04])
        || bytes.starts_with(&[b'P', b'K', 0x05, 0x06])
        || bytes.starts_with(&[b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C])
        || bytes.starts_with(b"Rar!\x1A\x07")
        || bytes.starts_with(&[0x1F, 0x8B])
        || bytes.starts_with(&[0xFD, b'7', b'z', b'X', b'Z', 0x00])
        || bytes.starts_with(b"BZh")
        || bytes.starts_with(&[0x28, 0xB5, 0x2F, 0xFD])
        || bytes.starts_with(b"MSCF")
        || bytes.starts_with(b"MSWIM\0\0\0")
    {
        return Some(FileKind::Archive);
    }
    // PEM 密钥
    if bytes.starts_with(b"-----BEGIN ") {
        return Some(FileKind::Key);
    }
    None
}

/// 构造一条交互式 GUI 推荐动作
fn gui_action(
    page_id: &'static str,
    title: impl Into<String>,
    description: impl Into<String>,
) -> SuggestAction {
    SuggestAction {
        page_id,
        title: title.into(),
        description: description.into(),
        badge: None,
        hash_mode: None,
        mode: ActionMode::Gui,
        cli_args: None,
    }
}

/// 构造一条既可在右键菜单后台直跑 `zpack <cli_args>`、也可在 GUI 中打开 `page_id` 的动作
fn direct_action(
    page_id: &'static str,
    title: impl Into<String>,
    description: impl Into<String>,
    cli_args: Vec<String>,
) -> SuggestAction {
    SuggestAction {
        page_id,
        title: title.into(),
        description: description.into(),
        badge: None,
        hash_mode: None,
        mode: ActionMode::Direct,
        cli_args: Some(cli_args),
    }
}

impl SuggestAction {
    fn with_badge(mut self, badge: &'static str) -> Self {
        self.badge = Some(badge);
        self
    }

    fn with_hash_mode(mut self, hash_mode: &'static str) -> Self {
        self.hash_mode = Some(hash_mode);
        self
    }
}

/// 在首个输入同级目录生成默认输出路径（完全使用 `Path` API，不手写路径分隔符）
fn sibling_output_path(first_input: &str, suffix: &str, extension: &str) -> String {
    let source = Path::new(first_input);
    let stem = source
        .file_stem()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .unwrap_or("output");
    let file_name = if extension.is_empty() {
        format!("{stem}{suffix}")
    } else {
        format!("{stem}{suffix}.{extension}")
    };
    let output_path: PathBuf = match source.parent().filter(|parent| !parent.as_os_str().is_empty())
    {
        Some(parent) => parent.join(file_name),
        None => PathBuf::from(file_name),
    };
    output_path.to_string_lossy().into_owned()
}

/// 构造 `zpack compress <paths...> --output <同级.zip>` 参数
fn compress_cli_args(paths: &[String]) -> Vec<String> {
    let mut argv = Vec::with_capacity(paths.len() + 3);
    argv.push("compress".to_owned());
    argv.extend(paths.iter().cloned());
    if let Some(first) = paths.first() {
        argv.push("--output".to_owned());
        argv.push(sibling_output_path(first, "", "zip"));
    }
    argv
}

/// 构造 `zpack hash <paths...>` 参数
fn hash_compute_cli_args(paths: &[String]) -> Vec<String> {
    let mut argv = Vec::with_capacity(paths.len() + 1);
    argv.push("hash".to_owned());
    argv.extend(paths.iter().cloned());
    argv
}

/// 构造旧版/带宏 Office 转标准新版的 `zpack office convert|clean` 参数
fn office_upgrade_cli_args(path: &str, ext_lower: &str) -> Vec<String> {
    match ext_lower {
        "doc" | "wps" => vec![
            "office".to_owned(),
            "convert".to_owned(),
            path.to_owned(),
            sibling_output_path(path, "", "docx"),
        ],
        "xls" | "et" => vec![
            "office".to_owned(),
            "convert".to_owned(),
            path.to_owned(),
            sibling_output_path(path, "", "xlsx"),
        ],
        "ppt" | "dps" => vec![
            "office".to_owned(),
            "convert".to_owned(),
            path.to_owned(),
            sibling_output_path(path, "", "pptx"),
        ],
        "docm" | "dotx" | "dotm" => vec![
            "office".to_owned(),
            "clean".to_owned(),
            path.to_owned(),
            sibling_output_path(path, "", "docx"),
        ],
        "xlsm" | "xltx" | "xltm" => vec![
            "office".to_owned(),
            "clean".to_owned(),
            path.to_owned(),
            sibling_output_path(path, "", "xlsx"),
        ],
        _ => vec![
            "office".to_owned(),
            "clean".to_owned(),
            path.to_owned(),
            sibling_output_path(path, "", "pptx"),
        ],
    }
}

/// 去重推荐项（按 `page_id:hash_mode` 唯一键，保留先出现者）
fn dedupe_actions(actions: Vec<SuggestAction>, seen: &mut HashSet<String>) -> Vec<SuggestAction> {
    let mut deduped = Vec::with_capacity(actions.len());
    for action in actions {
        let key = format!("{}:{}", action.page_id, action.hash_mode.unwrap_or(""));
        if seen.insert(key) {
            deduped.push(action);
        }
    }
    deduped
}

/// 按已分类条目集合生成三层推荐计划（规则与前端 `smartSuggest.ts` 100% 同步）
fn build_plan(items: Vec<ClassifiedItem>) -> SuggestPlan {
    let total = items.len();
    let paths: Vec<String> = items.iter().map(|item| item.path.clone()).collect();

    let mut kind_counts: HashMap<FileKind, usize> = HashMap::new();
    for item in &items {
        *kind_counts.entry(item.kind).or_insert(0) += 1;
    }

    let count_of = |kind: FileKind| kind_counts.get(&kind).copied().unwrap_or(0);
    let dir_count = count_of(FileKind::Folder);
    let has_dir = dir_count > 0;
    let heic_count = count_of(FileKind::Heic);
    let image_count = count_of(FileKind::Image) + heic_count;
    let video_count = count_of(FileKind::Video);
    let audio_count = count_of(FileKind::Audio);
    let pdf_count = count_of(FileKind::Pdf);
    let archive_count = count_of(FileKind::Archive);
    let disc_count = count_of(FileKind::DiscImage);
    let office_legacy_count = count_of(FileKind::OfficeLegacy);
    let office_modern_count = count_of(FileKind::OfficeModern);
    let ofd_count = count_of(FileKind::Ofd);
    let spreadsheet_data_count = count_of(FileKind::SpreadsheetData);
    let ebook_count = count_of(FileKind::Ebook);
    let text_doc_count = count_of(FileKind::TextDoc);
    let font_count = count_of(FileKind::Font);
    let subtitle_count = count_of(FileKind::Subtitle);
    let pe_binary_count = count_of(FileKind::PeBinary);
    let encrypted_count = count_of(FileKind::Encrypted);
    let key_count = count_of(FileKind::Key);
    let manifest_count = count_of(FileKind::HashManifest);

    let all_same_image_family = total > 0 && image_count == total;
    let single_kind = if kind_counts.len() == 1 {
        items.first().map(|item| item.kind)
    } else {
        None
    };
    let single_ext_lower = if total == 1 && !items[0].is_dir {
        items[0].extension.as_str()
    } else {
        ""
    };
    let single_ext_upper = single_ext_lower.to_ascii_uppercase();
    let first_path = paths.first().map(String::as_str).unwrap_or("");

    let mut primary: Vec<SuggestAction> = Vec::new();
    let mut more: Vec<SuggestAction> = Vec::new();
    let kind_label: String;
    let headline: String;

    if total == 0 {
        kind_label = "空选区".to_owned();
        headline = "请先选择至少一个文件或文件夹".to_owned();
    } else if has_dir {
        kind_label = if dir_count == total {
            format!("{dir_count} 个文件夹")
        } else {
            format!("混合内容（含 {dir_count} 个文件夹）")
        };
        headline = "打包归档、刻录光盘或批量重命名".to_owned();
        primary = vec![
            direct_action(
                "compress",
                "压缩打包",
                "打包为 ZIP / 7Z / TAR.ZST 等归档",
                compress_cli_args(&paths),
            )
            .with_badge("推荐"),
            gui_action("burn", "刻录光盘", "写入光盘或生成 ISO 镜像"),
            gui_action("rename", "批量重命名", "统一改名、加前后缀与序号"),
        ];
    } else if total == 1 && disc_count == 1 {
        kind_label = format!(
            "{} 光盘镜像",
            if single_ext_upper.is_empty() {
                "ISO"
            } else {
                &single_ext_upper
            }
        );
        headline = "刻录光盘、浏览镜像内容或直接解压".to_owned();
        primary = vec![
            gui_action("burn", "刻录光盘", "将镜像直接刻录到实体光盘").with_badge("推荐"),
            direct_action(
                "extract",
                "解压镜像",
                "提取镜像内的全部文件到目录",
                vec!["extract".to_owned(), first_path.to_owned()],
            ),
            gui_action("archive", "浏览镜像内容", "预览目录树与文件大小"),
            direct_action(
                "hash",
                "校验哈希",
                "计算 SHA-256 / MD5 核对官方校验值",
                hash_compute_cli_args(&paths),
            ),
        ];
    } else if total == 1 && archive_count == 1 {
        kind_label = if single_ext_upper.is_empty() {
            "压缩归档".to_owned()
        } else {
            format!("{single_ext_upper} 压缩归档")
        };
        headline = "直接解压或先浏览内部文件".to_owned();
        primary = vec![
            direct_action(
                "extract",
                "解压归档",
                "自动识别编码、防路径穿越，一键解出",
                vec!["extract".to_owned(), first_path.to_owned()],
            )
            .with_badge("推荐"),
            gui_action("archive", "归档浏览", "查看内部文件树、完整性校验与按需单选解压"),
            direct_action(
                "hash",
                "文件哈希",
                "计算 SHA-256 / BLAKE3 / MD5 校验值",
                hash_compute_cli_args(&paths),
            ),
            gui_action("encrypt", "加密归档", "用密码或公钥二次加密保护"),
        ];
    } else if video_count == total {
        kind_label = if total == 1 {
            format!(
                "{} 视频",
                if single_ext_upper.is_empty() {
                    "视频"
                } else {
                    &single_ext_upper
                }
            )
        } else {
            format!("{total} 个视频")
        };
        headline = if total > 1 {
            "多段视频拼接，或对主视频进行剪辑转码".to_owned()
        } else {
            "转换压缩、提取音轨、剪辑或画面处理".to_owned()
        };
        if total > 1 {
            primary = vec![
                gui_action(
                    "video-merge",
                    "视频拼接",
                    format!("按顺序首尾合并全部 {total} 段视频"),
                )
                .with_badge("推荐"),
                gui_action("rename", "批量重命名", "按序号、日期或替换规则统一改名"),
                direct_action(
                    "compress",
                    "打包归档",
                    "压缩为一个归档文件便于传输",
                    compress_cli_args(&paths),
                ),
                direct_action(
                    "hash",
                    "批量算哈希",
                    "生成全部视频的校验摘要",
                    hash_compute_cli_args(&paths),
                ),
            ];
        } else {
            primary = vec![
                gui_action("media", "视频转换压缩", "转 MP4/MKV/WebM、压体积与设备预设")
                    .with_badge("推荐"),
                gui_action("video-clip", "视频剪辑", "按时间码无损快剪或逐帧精准裁剪"),
                gui_action("audio", "提取音轨", "无损直拷或转码导出视频中的音频")
                    .with_badge("秒出"),
                gui_action("video-gif", "视频转 GIF", "双遍调色板高清动图"),
                gui_action("video-delogo", "视频去水印", "多区域定时模糊或马赛克遮挡"),
                gui_action("video-mux", "视频配乐消音", "静音、替换音轨或混入背景音乐"),
                gui_action("video-rotate", "视频旋转翻转", "旋转、镜像或烘焙手机方向标记"),
                gui_action("video-subtitle", "视频字幕", "软封、硬烧或提取内嵌字幕"),
                gui_action(
                    "image-livephoto",
                    "转为实况照片",
                    "合成为安卓动态照片或苹果 Live Photo",
                ),
            ];
            more = vec![
                gui_action("video-split", "视频分割", "按段数/时长/体积切片"),
                gui_action("video-speed", "视频变速", "0.25×–4× 保音调倍速"),
                gui_action("video-crop", "视频裁切", "裁剪画面与黑边"),
                gui_action("video-watermark", "视频加水印", "文字/图片定时水印"),
                gui_action("video-filter", "视频滤镜调色", "防抖、降噪、调色与画幅补边"),
                gui_action("video-screenshot", "视频截图", "抽取指定时刻静帧"),
                gui_action("video-cover", "视频封面", "嵌入视频缩略图封面"),
                gui_action("video-insert-frame", "视频插静帧", "插入片头/片尾静态画面"),
                gui_action("video-demux", "视频拆流", "无损分离画面与音轨"),
                gui_action("video-merge", "视频拼接", "追加更多视频首尾合并"),
                gui_action("video-metadata", "视频元数据", "编辑或清除容器标签"),
            ];
        }
    } else if audio_count == total {
        kind_label = if total == 1 {
            format!(
                "{} 音频",
                if single_ext_upper.is_empty() {
                    "音频"
                } else {
                    &single_ext_upper
                }
            )
        } else {
            format!("{total} 条音频")
        };
        headline = if total > 1 {
            "首尾拼接或同时多轨混音".to_owned()
        } else {
            "格式转换压缩、裁剪分段、音效与标签".to_owned()
        };
        if total > 1 {
            primary = vec![
                gui_action(
                    "audio-merge",
                    "音频拼接",
                    format!("按顺序首尾合并全部 {total} 条音频"),
                )
                .with_badge("推荐"),
                gui_action(
                    "audio-mix",
                    "音频混音",
                    format!("将 {total} 条音轨同时叠加混合"),
                )
                .with_badge("推荐"),
                gui_action("rename", "批量重命名", "按序号、曲名规则统一改名"),
                direct_action(
                    "compress",
                    "打包归档",
                    "打包成一个压缩文件",
                    compress_cli_args(&paths),
                ),
            ];
        } else {
            primary = vec![
                gui_action(
                    "audio",
                    "音频转换压缩",
                    "MP3/FLAC/WAV/M4A/OPUS 互转与码率压缩",
                )
                .with_badge("推荐"),
                gui_action("audio-clip", "音频裁剪", "按时间码精确截取片段"),
                gui_action("audio-split", "音频分段", "按段数或每段时长均匀切分"),
                gui_action(
                    "audio-filter",
                    "音频音效",
                    "响度归一化、降噪、增益、淡入淡出与变速",
                ),
                gui_action("audio-cover", "音频封面", "嵌入高清专辑封面图片"),
                gui_action("audio-metadata", "音频标签", "无损编辑或清除 ID3 歌曲信息"),
            ];
            more = vec![
                gui_action("audio-merge", "音频拼接", "追加音轨首尾合并"),
                gui_action("audio-mix", "音频混音", "多轨叠加混音"),
            ];
        }
    } else if all_same_image_family {
        kind_label = if total == 1 {
            if heic_count == 1 {
                "HEIC / 实况照片".to_owned()
            } else {
                format!(
                    "{} 图片",
                    if single_ext_upper.is_empty() {
                        "图片"
                    } else {
                        &single_ext_upper
                    }
                )
            }
        } else if heic_count == total {
            format!("{total} 张 HEIC / 实况照片")
        } else {
            format!("{total} 张图片")
        };
        headline = if total > 1 {
            "批量转换压缩、拼成长图或合成 PDF".to_owned()
        } else if heic_count == 1 {
            "转为通用 JPG/PNG，或提取实况动态视频".to_owned()
        } else {
            "格式转换压缩、缩放、裁切、水印与调色".to_owned()
        };

        if total > 1 {
            primary.push(
                gui_action(
                    "image",
                    "图片转换压缩",
                    format!("批量转格式或按目标体积压缩 {total} 张图片"),
                )
                .with_badge("推荐"),
            );
            primary.push(
                gui_action(
                    "image-merge",
                    "长图拼接",
                    format!("将 {total} 张图片纵向或横向拼成长图"),
                )
                .with_badge("推荐"),
            );
            primary.push(gui_action(
                "pdf-from-images",
                "图片转 PDF",
                format!("将 {total} 张图片一键排版合成 PDF"),
            ));
            if heic_count > 0 {
                primary.push(
                    gui_action("image-livephoto", "实况照片", "批量提取 HEIC 配对的动态视频")
                        .with_badge("HEIC"),
                );
            }
            primary.extend([
                gui_action("image-resize", "图片缩放", "批量调整像素或印刷物理尺寸"),
                gui_action("image-watermark", "图片水印", "批量加中文文字或 Logo 水印"),
                gui_action("image-filter", "图片调色", "批量应用滤镜、亮度对比度与模糊锐化"),
                gui_action("image-rotate", "图片旋转翻转", "批量旋转或镜像翻转"),
            ]);
            more = vec![
                gui_action(
                    "image-ocr",
                    "批量识别二维码",
                    format!("离线批量解码 {total} 张图片中的全部二维码"),
                ),
                gui_action("image-crop", "图片裁切", "批量像素裁切"),
                gui_action("rename", "批量重命名", "统一编号与改名"),
            ];
        } else {
            primary.push(
                gui_action(
                    "image",
                    "图片转换压缩",
                    "JPG/PNG/WebP/AVIF/HEIC/ICNS/QOI 互转与智能压缩",
                )
                .with_badge("推荐"),
            );
            primary.push(gui_action(
                "image-ocr",
                "图片识别",
                "离线 OCR 识字 + 自动扫码识别二维码，支持粘贴截图",
            ));
            primary.push(gui_action(
                "image-redact",
                "图片打码",
                "手动画框马赛克/模糊，或自动识别隐私信息打码",
            ));
            if heic_count == 1 || matches!(single_ext_lower, "jpg" | "jpeg") {
                primary.push(
                    gui_action(
                        "image-livephoto",
                        "实况照片",
                        "检测提取苹果 Live Photo 或安卓动态照片视频",
                    )
                    .with_badge("实况"),
                );
            }
            primary.extend([
                gui_action("image-resize", "图片缩放", "像素或印刷毫米/厘米/英寸精确缩放"),
                gui_action("image-crop", "图片裁切", "按像素区域精确裁剪画面"),
                gui_action("image-watermark", "图片水印", "文字 / Logo 水印与全图斜铺"),
                gui_action("image-filter", "图片调色", "灰度怀旧、色彩调节、模糊与锐化"),
                gui_action("image-rotate", "图片旋转翻转", "左转、右转、倒置与镜像翻转"),
                gui_action("pdf-from-images", "图片转 PDF", "封装为单页或多页 PDF 文档"),
            ]);
            more = vec![gui_action("image-merge", "长图拼接", "继续添加图片拼成长图")];
        }
    } else if pdf_count == total {
        kind_label = if total == 1 {
            "PDF 文档".to_owned()
        } else {
            format!("{total} 份 PDF 文档")
        };
        headline = if total > 1 {
            "合并为一份 PDF，或打包重命名".to_owned()
        } else {
            "可视化编辑页面、压缩、拆分、转图或加解密".to_owned()
        };
        if total > 1 {
            let mut merge_args = Vec::with_capacity(paths.len() + 3);
            merge_args.push("pdf".to_owned());
            merge_args.push("merge".to_owned());
            merge_args.extend(paths.iter().cloned());
            merge_args.push(sibling_output_path(first_path, "-merged", "pdf"));
            primary = vec![
                direct_action(
                    "pdf-merge",
                    "PDF 合并",
                    format!("将全部 {total} 份 PDF 自由排序合并为一份"),
                    merge_args,
                )
                .with_badge("推荐"),
                gui_action(
                    "doc-images",
                    "提取文档原图",
                    format!("批量提取 {total} 份 PDF 内嵌原图（支持体积过滤）"),
                ),
                gui_action("rename", "批量重命名", "统一编号、加前缀或替换文件名"),
                direct_action(
                    "compress",
                    "打包归档",
                    "压缩为一个 ZIP / 7Z 文件",
                    compress_cli_args(&paths),
                ),
                direct_action(
                    "hash",
                    "计算哈希",
                    "批量生成校验摘要",
                    hash_compute_cli_args(&paths),
                ),
            ];
        } else {
            primary = vec![
                gui_action("pdf-edit", "PDF 编辑", "可视化拖拽排序、旋转、镜像、删页与改纸张")
                    .with_badge("推荐"),
                direct_action(
                    "pdf-compress",
                    "PDF 压缩",
                    "智能瘦身减小文件体积",
                    vec!["pdf".to_owned(), "compress".to_owned(), first_path.to_owned()],
                ),
                gui_action("pdf-to-images", "PDF 转图片", "纯内存高清渲染导出 PNG / JPG / WebP"),
                direct_action(
                    "doc-images",
                    "提取文档原图",
                    "无损抽出 PDF 内嵌的原始图片，可按体积滤噪",
                    vec![
                        "pdf".to_owned(),
                        "extract-image".to_owned(),
                        first_path.to_owned(),
                    ],
                ),
                direct_action(
                    "pdf-split",
                    "PDF 拆分",
                    "按页码区间或每页批量拆分",
                    vec!["pdf".to_owned(), "split".to_owned(), first_path.to_owned()],
                ),
                direct_action(
                    "pdf-to-text",
                    "PDF 提文字",
                    "提取纯文本内容（扫描件支持内置 PP-OCRv5）",
                    vec!["pdf".to_owned(), "to-text".to_owned(), first_path.to_owned()],
                ),
                gui_action("pdf-encrypt", "PDF 加密", "设置 AES-256 打开密码"),
                gui_action("pdf-decrypt", "PDF 解密", "输入密码移除保护限制"),
            ];
            more = vec![gui_action("pdf-merge", "PDF 合并", "继续添加更多 PDF 合并")];
        }
    } else if total == 1 && ofd_count == 1 {
        kind_label = "OFD 电子发票 / 版式文档".to_owned();
        headline = "纯本地零套件导出矢量 PDF（含印章与可选中文本）或提取文本与原图".to_owned();
        primary = vec![
            direct_action(
                "office",
                "OFD 转矢量 PDF",
                "内置纯 Rust 引擎还原版式、印章与可复制文本",
                vec![
                    "office".to_owned(),
                    "ofd".to_owned(),
                    first_path.to_owned(),
                    sibling_output_path(first_path, "", "pdf"),
                ],
            )
            .with_badge("推荐"),
            direct_action(
                "doc-images",
                "提取文档原图",
                "无损抽出 OFD 内嵌印章与资源原图",
                vec![
                    "office".to_owned(),
                    "extract-image".to_owned(),
                    first_path.to_owned(),
                ],
            ),
            direct_action(
                "office-data",
                "提取发票文本",
                "离线提取 OFD 页面内的全部文本内容",
                vec![
                    "office".to_owned(),
                    "ofd".to_owned(),
                    first_path.to_owned(),
                    sibling_output_path(first_path, "", "txt"),
                ],
            ),
        ];
    } else if total == 1 && office_legacy_count == 1 {
        kind_label = format!("{single_ext_upper} 文档");
        headline = "转为现代标准格式、导出 PDF 或提取内嵌原图与文本".to_owned();
        primary = vec![
            direct_action(
                "office-upgrade",
                "旧文档转新版",
                "转为标准 DOCX / XLSX / PPTX（自动剥离宏脚本）",
                office_upgrade_cli_args(first_path, single_ext_lower),
            )
            .with_badge("推荐"),
            direct_action(
                "doc-images",
                "提取文档原图",
                "内置引擎直提旧版文档内嵌原图，无需转换文件",
                vec![
                    "office".to_owned(),
                    "extract-image".to_owned(),
                    first_path.to_owned(),
                ],
            ),
            direct_action(
                "office",
                "Office 转 PDF",
                "调用本机 Office / WPS / LibreOffice 导出 PDF",
                vec![
                    "office".to_owned(),
                    "to-pdf".to_owned(),
                    first_path.to_owned(),
                    sibling_output_path(first_path, "", "pdf"),
                ],
            ),
            gui_action(
                "office-data",
                "表格与文档提取",
                "零套件纯本地抽取表格或结构化 Markdown / TXT",
            ),
        ];
    } else if total == 1 && office_modern_count == 1 {
        kind_label = format!("{single_ext_upper} Office 文档");
        headline = "导出 PDF、提取内嵌原图、表格互转或提取结构化内容".to_owned();
        primary = vec![
            direct_action(
                "office",
                "Office 转 PDF",
                "调用本机 Office / WPS / LibreOffice 导出高清 PDF",
                vec![
                    "office".to_owned(),
                    "to-pdf".to_owned(),
                    first_path.to_owned(),
                    sibling_output_path(first_path, "", "pdf"),
                ],
            )
            .with_badge("推荐"),
            direct_action(
                "doc-images",
                "提取文档原图",
                "原字节无损提取文档内全部图片，可按体积滤噪",
                vec![
                    "office".to_owned(),
                    "extract-image".to_owned(),
                    first_path.to_owned(),
                ],
            )
            .with_badge("免套件"),
            gui_action(
                "office-data",
                "表格与文档提取",
                "纯本地转 CSV/JSON/Markdown、提取文本或剥离宏",
            )
            .with_badge("免套件"),
        ];
    } else if total == 1 && spreadsheet_data_count == 1 {
        kind_label = format!("{single_ext_upper} 表格数据");
        headline = "与 Excel / ODS / JSON / Markdown / HTML 表格无损互转".to_owned();
        primary = vec![gui_action(
            "office-data",
            "表格互转与提取",
            "转为 XLSX / ODS / CSV / TSV / JSON / Markdown（保留前导零）",
        )
        .with_badge("推荐")];
    } else if total == 1 && ebook_count == 1 {
        kind_label = format!("{single_ext_upper} 电子书 / 漫画");
        headline = "零依赖内置电子书与漫画格式互转".to_owned();
        primary = vec![gui_action(
            "ebook",
            "电子书与漫画转换",
            "内置支持 EPUB / MOBI / AZW3 / FB2 / CBZ / CBR / PDF / TXT / MD",
        )
        .with_badge("推荐")];
    } else if font_count == total {
        kind_label = if total == 1 {
            if single_ext_upper.is_empty() {
                "字体文件".to_owned()
            } else {
                format!("{single_ext_upper} 字体文件")
            }
        } else {
            format!("{total} 个字体文件")
        };
        headline = "WOFF2 互转、按字符精简子集、70KB 网页分包或解包 TTC".to_owned();
        if total == 1 {
            primary = vec![
                gui_action(
                    "font-tool",
                    "字体转换解包",
                    "TTF / OTF ↔ WOFF2 / WOFF 无损互转或拆包 TTC/OTC",
                )
                .with_badge("推荐"),
                gui_action(
                    "font-subset",
                    "字体子集化",
                    "按文字、常用汉字或源码裁切极小字体并生成 @font-face CSS",
                ),
                gui_action(
                    "font-split",
                    "网页字体分包",
                    "按中文字频分桶 + 70KB 体积切分 WOFF2 切片与 result.css",
                ),
            ];
        } else {
            primary = vec![gui_action(
                "font-tool",
                "字体转换解包",
                format!("批量互转或拆包这 {total} 个字体文件"),
            )
            .with_badge("推荐")];
            more = vec![
                gui_action("font-subset", "字体子集化", "对单个字体按需裁切子集并生成 CSS"),
                gui_action(
                    "font-split",
                    "网页字体分包",
                    "对单个中文字体按 70KB 切分为网页按需分包",
                ),
            ];
        }
    } else if subtitle_count == total {
        kind_label = if total == 1 {
            format!("{single_ext_upper} 字幕 / 歌词")
        } else {
            format!("{total} 个字幕 / 歌词文件")
        };
        headline = "字幕与歌词格式互转、修复中文乱码与平移时间轴".to_owned();
        primary = vec![gui_action(
            "subtitle-convert",
            "字幕歌词互转",
            "SRT / ASS / VTT / LRC / TXT 互转，自动修复 GBK 乱码",
        )
        .with_badge("推荐")];
    } else if total == 1 && pe_binary_count == 1 {
        kind_label = format!("{single_ext_upper} Windows 程序文件");
        headline = "计算哈希校验或提取程序内嵌最高清应用图标".to_owned();
        primary = vec![
            direct_action(
                "hash",
                "文件哈希",
                "计算 SHA-256 / MD5 核对官方校验摘要",
                hash_compute_cli_args(&paths),
            )
            .with_badge("推荐"),
            gui_action(
                "image",
                "提取高清应用图标",
                "从 PE 资源段无损提取 PNG / ICO / ICNS 图标",
            )
            .with_badge("提取图标"),
        ];
    } else if total == 1 && text_doc_count == 1 {
        kind_label = format!("{single_ext_upper} 文本文档");
        headline = "转为电子书格式、编码或加密校验".to_owned();
        primary = vec![
            gui_action("ebook", "电子书转换", "转为 EPUB / HTML / TXT / Markdown")
                .with_badge("推荐"),
            gui_action("base64", "Base64 编解码", "将文件内容编码为 Base64 或解码还原"),
            direct_action(
                "hash",
                "文件哈希",
                "计算 SHA-256 / MD5 等摘要",
                hash_compute_cli_args(&paths),
            ),
            gui_action("encrypt", "加密文件", "用密码或 RSA 公钥加密保护"),
        ];
    } else if total == 1 && encrypted_count == 1 {
        kind_label = format!("{single_ext_upper} 加密文件");
        headline = "使用密码或私钥解密还原".to_owned();
        primary = vec![
            gui_action(
                "decrypt",
                "解密文件",
                "输入口令或选择 .pem 私钥解密还原原文件",
            )
            .with_badge("推荐"),
            direct_action(
                "hash",
                "文件哈希",
                "核对密文完整性校验值",
                hash_compute_cli_args(&paths),
            ),
        ];
    } else if total == 1 && key_count == 1 {
        kind_label = if single_ext_upper.is_empty() {
            "密钥文件".to_owned()
        } else {
            format!("{single_ext_upper} 密钥文件")
        };
        headline = "用于公钥加密或私钥解密".to_owned();
        primary = vec![
            gui_action(
                "encrypt",
                "使用公钥加密",
                "自动填入公钥，拖入待加密文件即可加密",
            )
            .with_badge("公钥"),
            gui_action("decrypt", "使用私钥解密", "自动填入私钥，拖入密文即可解密")
                .with_badge("私钥"),
        ];
    } else if total == 1 && manifest_count == 1 {
        kind_label = "哈希校验清单".to_owned();
        headline = "一键核对清单中全部文件的完整性".to_owned();
        primary = vec![
            direct_action(
                "hash",
                "核对校验清单",
                "逐项比对 SHA-256 / MD5 清单并标记篡改或缺失文件",
                vec!["hash".to_owned(), "--check".to_owned(), first_path.to_owned()],
            )
            .with_badge("推荐")
            .with_hash_mode("manifest"),
            direct_action(
                "hash",
                "计算自身哈希",
                "计算此清单文件本身的哈希值",
                hash_compute_cli_args(&paths),
            )
            .with_hash_mode("compute"),
        ];
    } else {
        kind_label = if total == 1 {
            if !single_ext_upper.is_empty() {
                format!("{single_ext_upper} 文件")
            } else {
                single_kind
                    .unwrap_or(FileKind::Other)
                    .display_name()
                    .to_owned()
            }
        } else {
            format!("混合文件（{total} 项）")
        };
        headline = if total > 1 {
            "打包归档、批量重命名或批量校验".to_owned()
        } else {
            "打包压缩、加密保护、哈希校验或编码".to_owned()
        };
        primary.push(
            direct_action(
                "compress",
                "压缩打包",
                "打包为 ZIP / 7Z / TAR.ZST 等归档",
                compress_cli_args(&paths),
            )
            .with_badge("推荐"),
        );
        if total > 1 {
            primary.push(
                gui_action(
                    "rename",
                    "批量重命名",
                    format!("统一改名全部 {total} 个文件"),
                )
                .with_badge("推荐"),
            );
        }
        primary.push(direct_action(
            "hash",
            "文件哈希",
            "计算 SHA-256 / BLAKE3 / MD5 校验值",
            hash_compute_cli_args(&paths),
        ));
        if total == 1 {
            primary.push(gui_action("encrypt", "加密文件", "密码或公钥加密保护"));
            primary.push(gui_action("base64", "Base64 编解码", "文件转 Base64 或解码还原"));
        } else {
            primary.push(gui_action("burn", "刻录光盘", "写入光盘或生成 ISO"));
        }
    }

    let mut seen: HashSet<String> = HashSet::new();
    let deduped_primary = dedupe_actions(primary, &mut seen);
    let deduped_more = dedupe_actions(more, &mut seen);

    let mut universal_candidates: Vec<SuggestAction> = Vec::new();
    if total > 0 {
        universal_candidates.push(direct_action(
            "compress",
            "压缩打包",
            "打成 ZIP / 7Z / TAR.ZST",
            compress_cli_args(&paths),
        ));
        universal_candidates.push(gui_action(
            "file-meta",
            "文件时间属性",
            "修改创建时间、修改时间或只读属性",
        ));
        if total > 1 {
            universal_candidates.push(gui_action("rename", "批量重命名", "统一改名与编号"));
        }
        if !has_dir {
            universal_candidates.push(direct_action(
                "hash",
                "文件哈希",
                "计算校验摘要",
                hash_compute_cli_args(&paths),
            ));
        }
        if total == 1 && !has_dir {
            universal_candidates.push(gui_action("encrypt", "加密", "密码 / 公钥加密"));
            universal_candidates.push(gui_action("base64", "Base64", "文件编解码"));
        }
        universal_candidates.push(gui_action("burn", "刻录光盘", "刻录到光盘 / ISO"));
    }
    let deduped_universal = dedupe_actions(universal_candidates, &mut seen);

    SuggestPlan {
        kind_label,
        headline,
        items,
        primary: deduped_primary,
        more: deduped_more,
        universal: deduped_universal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file_input(path: &str) -> SuggestInput {
        SuggestInput {
            path: path.to_owned(),
            is_dir: false,
            exists: false,
        }
    }

    fn dir_input(path: &str) -> SuggestInput {
        SuggestInput {
            path: path.to_owned(),
            is_dir: true,
            exists: false,
        }
    }

    #[test]
    fn compound_archive_and_manifest_classification() {
        let tar_zst = classify_input(&file_input("/data/backup.tar.zst"), false);
        assert_eq!(tar_zst.kind, FileKind::Archive);
        assert_eq!(tar_zst.extension, "tar.zst");

        let manifest = classify_input(&file_input("/release/SHA256SUMS"), false);
        assert_eq!(manifest.kind, FileKind::HashManifest);

        let ofd = classify_input(&file_input("/invoices/fp.OFD"), false);
        assert_eq!(ofd.kind, FileKind::Ofd);
        assert_eq!(ofd.extension, "ofd");
    }

    #[test]
    fn magic_bytes_identify_extensionless_files() {
        assert_eq!(classify_magic_bytes(b"%PDF-1.7\n"), Some(FileKind::Pdf));
        assert_eq!(
            classify_magic_bytes(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]),
            Some(FileKind::Image)
        );
        assert_eq!(
            classify_magic_bytes(b"\x00\x00\x00\x18ftypheic\x00\x00\x00\x00"),
            Some(FileKind::Heic)
        );
        assert_eq!(
            classify_magic_bytes(&[b'P', b'K', 0x03, 0x04, 0x14, 0x00]),
            Some(FileKind::Archive)
        );
        assert_eq!(
            classify_magic_bytes(b"-----BEGIN PUBLIC KEY-----\n"),
            Some(FileKind::Key)
        );
        assert_eq!(classify_magic_bytes(b"hello world"), None);
    }

    #[test]
    fn extensionless_file_on_disk_falls_back_to_magic_sniff() {
        let scratch = std::env::temp_dir().join(format!("zpack-suggest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(&scratch).expect("创建临时测试目录");
        let pdf_no_ext = scratch.join("document_without_suffix");
        std::fs::write(&pdf_no_ext, b"%PDF-1.7\n%binary").expect("写模拟 PDF");

        let plan = suggest_paths(&[pdf_no_ext.to_string_lossy().into_owned()], true);
        assert_eq!(plan.items.len(), 1);
        assert_eq!(plan.items[0].kind, FileKind::Pdf);
        assert!(plan.items[0].detected_by_magic);
        assert_eq!(plan.primary[0].page_id, "pdf-edit");
        assert_eq!(plan.primary[1].page_id, "pdf-compress");
        assert_eq!(plan.primary[1].mode, ActionMode::Direct);

        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn archive_and_folder_recommendations_include_direct_cli_args() {
        let zip_plan = suggest_inputs(&[file_input("/work/demo.zip")], false);
        assert_eq!(zip_plan.kind_label, "ZIP 压缩归档");
        assert_eq!(zip_plan.primary[0].page_id, "extract");
        assert_eq!(zip_plan.primary[0].mode, ActionMode::Direct);
        assert_eq!(
            zip_plan.primary[0].cli_args.as_deref(),
            Some(&["extract".to_owned(), "/work/demo.zip".to_owned()][..])
        );
        assert_eq!(zip_plan.primary[1].page_id, "archive");
        assert_eq!(zip_plan.primary[1].mode, ActionMode::Gui);

        let dir_plan = suggest_inputs(&[dir_input("/work/photos")], false);
        assert_eq!(dir_plan.kind_label, "1 个文件夹");
        assert_eq!(dir_plan.primary[0].page_id, "compress");
        assert_eq!(dir_plan.primary[0].mode, ActionMode::Direct);
        let expected_out = Path::new("/work").join("photos.zip");
        assert_eq!(
            dir_plan.primary[0].cli_args.as_deref(),
            Some(
                &[
                    "compress".to_owned(),
                    "/work/photos".to_owned(),
                    "--output".to_owned(),
                    expected_out.to_string_lossy().into_owned()
                ][..]
            )
        );
    }

    #[test]
    fn multi_video_and_multi_image_plans_dedupe_across_sections() {
        let videos = suggest_inputs(
            &[file_input("/clips/a.mp4"), file_input("/clips/b.mov")],
            false,
        );
        assert_eq!(videos.primary[0].page_id, "video-merge");
        // compress / rename / hash 已在 primary，universal 中不得重复出现
        for action in &videos.universal {
            assert_ne!(action.page_id, "compress");
            assert_ne!(action.page_id, "rename");
            assert_ne!(action.page_id, "hash");
        }

        let images = suggest_inputs(
            &[file_input("/pics/1.heic"), file_input("/pics/2.png")],
            false,
        );
        assert_eq!(images.kind_label, "2 张图片");
        assert!(images
            .primary
            .iter()
            .any(|action| action.page_id == "image-livephoto"));
        assert!(images
            .primary
            .iter()
            .any(|action| action.page_id == "image-merge"));
    }

    #[test]
    fn manifest_plan_sets_hash_modes() {
        let plan = suggest_inputs(&[file_input("/dl/SHA256SUMS.txt")], false);
        assert_eq!(plan.primary.len(), 2);
        assert_eq!(plan.primary[0].hash_mode, Some("manifest"));
        assert_eq!(plan.primary[0].mode, ActionMode::Direct);
        assert_eq!(plan.primary[1].hash_mode, Some("compute"));
    }
}
