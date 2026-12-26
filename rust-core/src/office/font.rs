//! 字体转换、元信息探测、子集化（自动生成 `@font-face` CSS）与 Web 字体按需分包引擎（纯 Rust，零 C/C++ / 零外置依赖）。
//!
//! 引擎能力：
//! 1. **格式互转与合集解包（`convert_font`）**：
//!    - `.ttf / .otf ↔ .woff`（WOFF 1.0，zlib 表级无损压缩）
//!    - `.ttf / .otf / .woff ↔ .woff2`（WOFF 2.0，经 `woff2-rs` 完成完整 `glyf`/`loca`/`hmtx` 变换与 Brotli 压缩，支持 TrueType / CFF / CFF2 / 可变字体）
//!    - `.ttc / .otc → 目录`：按字重解包为多个独立 `.ttf / .otf` 文件
//! 2. **元信息探测（`inspect_font`）**：
//!    - 经 `read-fonts` + `skrifa` 读取家族名（优先 `name` ID 16 排版家族名、保留 ID 1 安装名供 CSS `local()` 使用）、
//!      子族、字重（可变字体自动读取 `fvar` `wght` 轴范围如 `100 900`）、斜体、轮廓类型、字形数与 Unicode 字符覆盖数
//! 3. **工业级字体子集化 + 自动 `@font-face` CSS（`subset_font`）**：
//!    - 经 Google Fontations 官方纯 Rust 子集化引擎 `skera`（HarfBuzz `hb-subset` 纯 Rust 移植版）执行，
//!      原生支持 **TrueType (`.ttf`)、OpenType CFF/CFF2 (`.otf`)、可变字体与彩色字体**，并保留 `GSUB`/`GPOS`/`GDEF` 排版特性
//!    - 支持 `--text`、`--text-file`、`--preset`（含真实词频排序常用汉字 `cjk-common`）、`--unicode` 组合
//!    - 自动压缩连续码点为标准 `unicode-range` 并生成生产级 `@font-face` CSS
//! 4. **Web 字体按需分包（`split_font_web`）**：
//!    - 算法深度借鉴开源标杆 `KonghaYao/cn-font-split`（Apache-2.0），纯 Rust 零 C++ 实现：
//!      - **多语言区域与中文字频分桶**（`LATIN` / `ZH_SYMBOL` / `ZH_SC` 频序 / `ZH_TC` 频序 / 日韩 / 其他区域）
//!      - **两点幂律压缩体积标定（`SizeModel`）**：默认目标单包 `70 KB`（HTTP/2 最佳甜点），实测采样拟合 `bytes ≈ c · n^exp` 外推最优每包字数
//!      - **立方根渐进分包曲线**：首屏高频包体更轻巧（约 15–25 KB），越往后越接近目标体积，繁体系数 `0.5×`、余数系数 `0.7×`
//!      - **碎片合并（`reduce_min`）**：自动合并 `≤20` 字符的零碎微包，避免产出大量 1 KB 小文件
//!      - **多线程并行构建 + SHA-256 内容哈希命名 + 倒序 `result.css`**：天然适配 CDN 长缓存与浏览器 `unicode-range` 级联优先级

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use read_fonts::collections::IntSet;
use read_fonts::tables::os2::SelectionFlags;
use read_fonts::types::{GlyphId, NameId, Tag};
use read_fonts::{FontRef, TableProvider};
use sha2::{Digest, Sha256};
use skera::{DEFAULT_DROP_TABLES, DEFAULT_LAYOUT_FEATURES, Plan, SubsetFlags};
use skrifa::MetadataProvider;

use super::font_areas::{ZH_SC_FREQ, ZH_TC_FREQ, default_language_areas};
use super::staged::StagedOutput;
use crate::contract::json::Json;

/// WOFF 1.0 魔数 `wOFF`
const WOFF_SIGNATURE: [u8; 4] = *b"wOFF";
/// WOFF 2.0 魔数 `wOF2`
const WOFF2_SIGNATURE: [u8; 4] = *b"wOF2";
/// TrueType / OpenType 字体合集魔数 `ttcf`
const TTC_SIGNATURE: [u8; 4] = *b"ttcf";
/// OpenType CFF 魔数 `OTTO`
const OTTO_SIGNATURE: [u8; 4] = *b"OTTO";
/// TrueType SFNT 魔数 `0x00010000`
const TRUETYPE_SIGNATURE: [u8; 4] = [0x00, 0x01, 0x00, 0x00];
/// Apple TrueType SFNT 魔数 `true`
const APPLE_TRUE_SIGNATURE: [u8; 4] = *b"true";

/// WOFF 1.0 固定头部字节数
const WOFF_HEADER_LEN: usize = 44;
/// WOFF 1.0 单条表目录字节数
const WOFF_ENTRY_LEN: usize = 20;
/// SFNT 固定偏移表字节数
const SFNT_HEADER_LEN: usize = 12;
/// SFNT 单条表目录字节数
const SFNT_RECORD_LEN: usize = 16;

/// 默认 WOFF2 Brotli 压缩质量（单文件转换/子集化用最高压缩率 11）
pub const DEFAULT_WOFF2_QUALITY: u32 = 11;
/// Web 分包默认 WOFF2 压缩质量（兼顾多包并行速度与高压缩率）
pub const DEFAULT_SPLIT_WOFF2_QUALITY: u32 = 9;
/// Web 字体分包默认目标压缩体积（70 KiB，与 cn-font-split HTTP/2 最佳实践对齐）
pub const DEFAULT_WEB_SPLIT_CHUNK_KB: usize = 70;
/// 两点体积标定的大采样字符上限（避免估算阶段全量压缩）
const CALIBRATION_MAX_SAMPLE_CHARS: usize = 1000;
/// 两点体积标定的小采样目标字符数
const CALIBRATION_MIN_SAMPLE_CHARS: usize = 100;
/// 碎片合并阈值：字符数不超过该值的小包归并重切
const REDUCE_MIN_THRESHOLD: usize = 20;
/// 碎片合并后单包上限字符数
const REDUCE_MIN_CHUNK_LIMIT: usize = 100;
/// 常用汉字预设字符数（国家通用规范一级字规模：频序前 3500 字）
const CJK_COMMON_CHAR_COUNT: usize = 3500;
/// 字体文件读取大小上限（256 MiB，避免恶意超大文件撑爆内存）
const MAX_FONT_BYTES: usize = 256 * 1024 * 1024;
/// 校验字体/文本文件大小上限（32 MiB）
const MAX_TEXT_FILE_BYTES: usize = 32 * 1024 * 1024;

/// 字体转换 / 合集解包报告
#[derive(Debug, Clone)]
pub struct FontConvertReport {
    pub input: String,
    pub output: String,
    pub source_format: String,
    pub target_format: String,
    pub output_files: Vec<String>,
    pub font_count: usize,
    pub source_size_bytes: u64,
    pub size_bytes: u64,
}

impl FontConvertReport {
    pub fn to_json(&self) -> Json {
        let mut fields = vec![
            ("input", Json::str(&self.input)),
            ("output", Json::str(&self.output)),
            ("source_format", Json::str(&self.source_format)),
            ("target_format", Json::str(&self.target_format)),
            ("font_count", Json::Int(self.font_count as i64)),
            ("source_size_bytes", Json::Int(self.source_size_bytes as i64)),
            ("size_bytes", Json::Int(self.size_bytes as i64)),
        ];
        if !self.output_files.is_empty() {
            fields.push((
                "output_files",
                Json::Array(self.output_files.iter().map(Json::str).collect()),
            ));
        }
        Json::object(fields)
    }
}

/// TTC/OTC 字体合集中单个子字体的摘要（`zpack font info`）
#[derive(Debug, Clone)]
pub struct FontFaceSummary {
    pub index: usize,
    pub family: String,
    pub subfamily: String,
    pub weight: String,
    pub style: String,
    pub outline_type: String,
    pub glyph_count: usize,
    pub char_count: usize,
}

impl FontFaceSummary {
    fn to_json(&self) -> Json {
        Json::object(vec![
            ("index", Json::Int(self.index as i64)),
            ("family", Json::str(&self.family)),
            ("subfamily", Json::str(&self.subfamily)),
            ("weight", Json::str(&self.weight)),
            ("style", Json::str(&self.style)),
            ("outline_type", Json::str(&self.outline_type)),
            ("glyph_count", Json::Int(self.glyph_count as i64)),
            ("char_count", Json::Int(self.char_count as i64)),
        ])
    }
}

/// 字体元信息探测报告（`zpack font info`）
#[derive(Debug, Clone)]
pub struct FontInfoReport {
    pub input: String,
    pub format: String,
    pub outline_type: String,
    pub family: String,
    pub local_family: String,
    pub subfamily: String,
    pub weight: String,
    pub style: String,
    pub variable_font: bool,
    pub glyph_count: usize,
    pub char_count: usize,
    pub font_count: usize,
    pub subsettable: bool,
    pub size_bytes: u64,
    /// 合集字体（`.ttc`/`.otc`）内部全部子字体明细；单字体为空
    pub faces: Vec<FontFaceSummary>,
}

impl FontInfoReport {
    pub fn to_json(&self) -> Json {
        let mut fields = vec![
            ("input", Json::str(&self.input)),
            ("format", Json::str(&self.format)),
            ("outline_type", Json::str(&self.outline_type)),
            ("family", Json::str(&self.family)),
            ("local_family", Json::str(&self.local_family)),
            ("subfamily", Json::str(&self.subfamily)),
            ("weight", Json::str(&self.weight)),
            ("style", Json::str(&self.style)),
            ("variable_font", Json::Bool(self.variable_font)),
            ("glyph_count", Json::Int(self.glyph_count as i64)),
            ("char_count", Json::Int(self.char_count as i64)),
            ("font_count", Json::Int(self.font_count as i64)),
            ("subsettable", Json::Bool(self.subsettable)),
            ("size_bytes", Json::Int(self.size_bytes as i64)),
        ];
        if !self.faces.is_empty() {
            fields.push((
                "faces",
                Json::Array(self.faces.iter().map(FontFaceSummary::to_json).collect()),
            ));
        }
        Json::object(fields)
    }
}

/// 字体子集化选项（`zpack font subset`）
#[derive(Debug, Clone)]
pub struct FontSubsetOptions {
    /// 直接保留的文本片段
    pub texts: Vec<String>,
    /// 从文本/网页/源码文件中提取所有出现字符的路径列表
    pub text_files: Vec<String>,
    /// 内置字符集预设名：`digits` / `ascii` / `latin` / `cjk-punct` / `cjk-common` / `cjk-basic` / `zh-sc` / `zh-tc`
    pub presets: Vec<String>,
    /// 自定义 Unicode 码点范围（如 `U+0020-007E,U+4E00-4E2F`）
    pub unicode_ranges: Vec<String>,
    /// 可选同时写出 `@font-face` CSS 的目标路径
    pub css_output: Option<String>,
    /// 覆盖 CSS `font-family`（留空则自动读取字体 `name` ID 16 → ID 1 → 文件名）
    pub family: Option<String>,
    /// CSS `font-display`（默认 `swap`）
    pub font_display: String,
    /// 是否在 CSS `src` 中附带 `local("...")`（默认 `true`）
    pub include_local: bool,
    /// 是否输出单行压缩 CSS（默认 `false`）
    pub minify_css: bool,
    /// 是否保留 OpenType 排版特性（`GSUB`/`GPOS`/`GDEF`，默认 `true`）
    pub keep_layout_features: bool,
    /// WOFF2 Brotli 压缩质量 `0..=11`
    pub woff2_quality: u32,
    /// `.ttc`/`.otc` 合集内选用的子字体序号（0 起，默认 0）
    pub face_index: usize,
}

impl Default for FontSubsetOptions {
    fn default() -> Self {
        Self {
            texts: Vec::new(),
            text_files: Vec::new(),
            presets: Vec::new(),
            unicode_ranges: Vec::new(),
            css_output: None,
            family: None,
            font_display: "swap".to_string(),
            include_local: true,
            minify_css: false,
            keep_layout_features: true,
            woff2_quality: DEFAULT_WOFF2_QUALITY,
            face_index: 0,
        }
    }
}

/// 字体子集化报告
#[derive(Debug, Clone)]
pub struct FontSubsetReport {
    pub input: String,
    pub output: String,
    pub css_path: Option<String>,
    pub css: String,
    pub source_format: String,
    pub target_format: String,
    pub family: String,
    pub weight: String,
    pub style: String,
    pub variable_font: bool,
    pub source_char_count: usize,
    pub requested_char_count: usize,
    pub kept_char_count: usize,
    pub missing_char_count: usize,
    pub source_size_bytes: u64,
    pub size_bytes: u64,
    pub ratio: f64,
    pub unicode_range: String,
}

impl FontSubsetReport {
    pub fn to_json(&self) -> Json {
        let mut fields = vec![
            ("input", Json::str(&self.input)),
            ("output", Json::str(&self.output)),
            ("source_format", Json::str(&self.source_format)),
            ("target_format", Json::str(&self.target_format)),
            ("family", Json::str(&self.family)),
            ("weight", Json::str(&self.weight)),
            ("style", Json::str(&self.style)),
            ("variable_font", Json::Bool(self.variable_font)),
            ("source_char_count", Json::Int(self.source_char_count as i64)),
            (
                "requested_char_count",
                Json::Int(self.requested_char_count as i64),
            ),
            ("kept_char_count", Json::Int(self.kept_char_count as i64)),
            (
                "missing_char_count",
                Json::Int(self.missing_char_count as i64),
            ),
            ("source_size_bytes", Json::Int(self.source_size_bytes as i64)),
            ("size_bytes", Json::Int(self.size_bytes as i64)),
            ("ratio", Json::Float(self.ratio)),
            ("unicode_range", Json::str(&self.unicode_range)),
        ];
        if let Some(ref css_path) = self.css_path {
            fields.push(("css_path", Json::str(css_path)));
        }
        fields.push(("css", Json::str(&self.css)));
        Json::object(fields)
    }
}

/// 分包命名策略
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitNaming {
    /// 内容哈希命名（`<sha256-12>.woff2`，CDN 永久缓存，对齐 `cn-font-split`）
    Hash,
    /// 递增序号命名（`chunk-001.woff2`）
    Index,
}

/// Web 字体按需分包选项（`zpack font split`）
#[derive(Debug, Clone)]
pub struct FontSplitOptions {
    /// 目标单包压缩体积（KiB，默认 70 KiB，与 `cn-font-split` 一致）；当 `fixed_chunk_chars` 为 `None` 时生效
    pub target_chunk_kb: usize,
    /// 可选：显式指定每片最大字符数（若指定则跳过体积采样标定，直接按该字数作为分包上限）
    pub fixed_chunk_chars: Option<usize>,
    /// 输出切片格式：`woff2`（默认）/ `woff` / `ttf` / `otf`
    pub format: String,
    /// 生成的样式表文件名（相对输出目录，默认 `result.css`）
    pub css_file_name: String,
    /// 覆盖 CSS `font-family`
    pub family: Option<String>,
    /// CSS `font-display`（默认 `swap`）
    pub font_display: String,
    /// 切片命名方式（默认 `Hash`）
    pub naming: SplitNaming,
    /// 是否按多语言区域 + 中文字频分桶（默认 `true`）
    pub language_areas: bool,
    /// 是否自动合并 `≤20` 字的碎片微包（默认 `true`）
    pub reduce_min: bool,
    /// 是否在 CSS `src` 中附带 `local("...")`（默认 `true`）
    pub include_local: bool,
    /// 是否压缩输出单行 CSS（默认 `false`）
    pub minify_css: bool,
    /// 是否保留 OpenType 排版特性（`GSUB`/`GPOS`/`GDEF`，默认 `true`）
    pub keep_layout_features: bool,
    /// WOFF2 Brotli 压缩质量 `0..=11`
    pub woff2_quality: u32,
    /// `.ttc`/`.otc` 合集内选用的子字体序号（0 起，默认 0）
    pub face_index: usize,
}

impl Default for FontSplitOptions {
    fn default() -> Self {
        Self {
            target_chunk_kb: DEFAULT_WEB_SPLIT_CHUNK_KB,
            fixed_chunk_chars: None,
            format: "woff2".to_string(),
            css_file_name: "result.css".to_string(),
            family: None,
            font_display: "swap".to_string(),
            naming: SplitNaming::Hash,
            language_areas: true,
            reduce_min: true,
            include_local: true,
            minify_css: false,
            keep_layout_features: true,
            woff2_quality: DEFAULT_SPLIT_WOFF2_QUALITY,
            face_index: 0,
        }
    }
}

/// 单个 Web 字体切片元数据
#[derive(Debug, Clone)]
pub struct FontSplitChunkReport {
    pub file: String,
    pub area: String,
    pub char_count: usize,
    pub size_bytes: u64,
    pub unicode_range: String,
}

/// Web 字体按需分包总报告
#[derive(Debug, Clone)]
pub struct FontSplitReport {
    pub input: String,
    pub output_dir: String,
    pub css_path: String,
    pub format: String,
    pub family: String,
    pub weight: String,
    pub style: String,
    pub variable_font: bool,
    pub target_chunk_kb: usize,
    pub estimated_chars_per_chunk: usize,
    pub chunk_count: usize,
    pub source_char_count: usize,
    pub total_chunk_bytes: u64,
    pub source_size_bytes: u64,
    pub chunks: Vec<FontSplitChunkReport>,
}

impl FontSplitReport {
    pub fn to_json(&self) -> Json {
        let chunk_items = self
            .chunks
            .iter()
            .map(|chunk| {
                Json::object(vec![
                    ("file", Json::str(&chunk.file)),
                    ("area", Json::str(&chunk.area)),
                    ("char_count", Json::Int(chunk.char_count as i64)),
                    ("size_bytes", Json::Int(chunk.size_bytes as i64)),
                    ("unicode_range", Json::str(&chunk.unicode_range)),
                ])
            })
            .collect();
        Json::object(vec![
            ("input", Json::str(&self.input)),
            ("output_dir", Json::str(&self.output_dir)),
            ("css_path", Json::str(&self.css_path)),
            ("format", Json::str(&self.format)),
            ("family", Json::str(&self.family)),
            ("weight", Json::str(&self.weight)),
            ("style", Json::str(&self.style)),
            ("variable_font", Json::Bool(self.variable_font)),
            ("target_chunk_kb", Json::Int(self.target_chunk_kb as i64)),
            (
                "estimated_chars_per_chunk",
                Json::Int(self.estimated_chars_per_chunk as i64),
            ),
            ("chunk_count", Json::Int(self.chunk_count as i64)),
            ("source_char_count", Json::Int(self.source_char_count as i64)),
            ("total_chunk_bytes", Json::Int(self.total_chunk_bytes as i64)),
            ("source_size_bytes", Json::Int(self.source_size_bytes as i64)),
            ("chunks", Json::Array(chunk_items)),
        ])
    }
}

/// 字体转换与合集解包主入口（默认 WOFF2 压缩质量 11）
pub fn convert_font(input: &str, output: &str) -> Result<FontConvertReport, String> {
    convert_font_with_quality(input, output, DEFAULT_WOFF2_QUALITY)
}

/// 字体转换与合集解包（可指定 WOFF2 Brotli 压缩质量 `0..=11`）
pub fn convert_font_with_quality(
    input: &str,
    output: &str,
    woff2_quality: u32,
) -> Result<FontConvertReport, String> {
    convert_font_with_options(input, output, woff2_quality, None)
}

/// 字体转换与合集解包（支持 `--face` 直接从 `.ttc`/`.otc` 转换单个子字体为 `.woff2/.woff/.ttf/.otf`）
pub fn convert_font_with_options(
    input: &str,
    output: &str,
    woff2_quality: u32,
    face_index: Option<usize>,
) -> Result<FontConvertReport, String> {
    let raw = read_font_bytes(input)?;
    let source_size_bytes = raw.len() as u64;
    if raw.len() < 12 {
        return Err(format!("字体文件过小或已损坏: {input}"));
    }

    let target_ext = Path::new(output)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .unwrap_or_default();

    let sig: [u8; 4] = [raw[0], raw[1], raw[2], raw[3]];
    if sig == TTC_SIGNATURE && !matches!(target_ext.as_str(), "woff2" | "woff" | "ttf" | "otf") {
        return unpack_ttc(&raw, input, output, source_size_bytes);
    }

    let (source_format, sfnt_bytes) = decode_to_sfnt_with_face(&raw, input, face_index.unwrap_or(0))?;
    let (target_format, encoded_bytes) = match target_ext.as_str() {
        "woff2" => {
            let woff2 = encode_woff2_bytes(&sfnt_bytes, woff2_quality)?;
            ("woff2".to_string(), woff2)
        }
        "woff" => ("woff".to_string(), encode_woff(&sfnt_bytes)?),
        "ttf" | "otf" => {
            let fmt = sfnt_format_name(&sfnt_bytes);
            (fmt.to_string(), sfnt_bytes)
        }
        other => {
            return Err(format!(
                "不支持的目标字体格式 '.{other}'（支持 .woff2 / .woff / .ttf / .otf；.ttc/.otc 请输入输出目录）"
            ));
        }
    };

    write_staged_atomic(output, &encoded_bytes)?;

    Ok(FontConvertReport {
        input: input.to_string(),
        output: output.to_string(),
        source_format: source_format.to_string(),
        target_format,
        output_files: vec![output.to_string()],
        font_count: 1,
        source_size_bytes,
        size_bytes: encoded_bytes.len() as u64,
    })
}

/// 探测字体元数据、轮廓类型、可变轴字重与字符覆盖范围
pub fn inspect_font(input: &str) -> Result<FontInfoReport, String> {
    let raw = read_font_bytes(input)?;
    let size_bytes = raw.len() as u64;
    if raw.len() < 12 {
        return Err(format!("字体文件过小或已损坏: {input}"));
    }

    let sig: [u8; 4] = [raw[0], raw[1], raw[2], raw[3]];
    if sig == TTC_SIGNATURE {
        let font_count = read_u32_be(&raw, 8) as usize;
        let mut faces: Vec<FontFaceSummary> = Vec::with_capacity(font_count);
        for face_idx in 0..font_count {
            if let Ok(font_ref) = FontRef::from_index(&raw, face_idx as u32) {
                let meta = extract_font_metadata(&font_ref, input, None);
                faces.push(FontFaceSummary {
                    index: face_idx,
                    family: meta.family,
                    subfamily: meta.subfamily,
                    weight: meta.weight,
                    style: meta.style,
                    outline_type: detect_outline_type(&font_ref).to_string(),
                    glyph_count: font_ref.maxp().map_or(0, |tbl| tbl.num_glyphs() as usize),
                    char_count: collect_font_unicodes(&font_ref).len(),
                });
            }
        }

        let first = faces.first();
        let family = first
            .map(|item| item.family.clone())
            .unwrap_or_else(|| fallback_family_from_path(input));
        let local_family = FontRef::from_index(&raw, 0)
            .ok()
            .map(|font_ref| extract_font_metadata(&font_ref, input, None).local_family)
            .unwrap_or_else(|| family.clone());
        let subfamily = first
            .map(|item| item.subfamily.clone())
            .unwrap_or_else(|| "Collection".to_string());
        let weight = first
            .map(|item| item.weight.clone())
            .unwrap_or_else(|| "400".to_string());
        let style = first
            .map(|item| item.style.clone())
            .unwrap_or_else(|| "normal".to_string());
        let variable_font = FontRef::from_index(&raw, 0)
            .ok()
            .is_some_and(|font_ref| font_ref.fvar().is_ok());
        let glyph_count = first.map_or(0, |item| item.glyph_count);
        let char_count = first.map_or(0, |item| item.char_count);

        return Ok(FontInfoReport {
            input: input.to_string(),
            format: if Path::new(input)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("otc"))
            {
                "otc".to_string()
            } else {
                "ttc".to_string()
            },
            outline_type: "collection".to_string(),
            family,
            local_family,
            subfamily,
            weight,
            style,
            variable_font,
            glyph_count,
            char_count,
            font_count,
            subsettable: !faces.is_empty(),
            size_bytes,
            faces,
        });
    }

    let (source_format, sfnt_bytes) = decode_to_sfnt_with_face(&raw, input, 0)?;
    let font_ref =
        FontRef::new(&sfnt_bytes).map_err(|err| format!("解析 OpenType 字体结构失败: {err}"))?;
    let meta = extract_font_metadata(&font_ref, input, None);
    let outline_type = detect_outline_type(&font_ref);
    let glyph_count = font_ref.maxp().map_or(0, |tbl| tbl.num_glyphs() as usize);
    let char_count = collect_font_unicodes(&font_ref).len();

    Ok(FontInfoReport {
        input: input.to_string(),
        format: source_format.to_string(),
        outline_type: outline_type.to_string(),
        family: meta.family,
        local_family: meta.local_family,
        subfamily: meta.subfamily,
        weight: meta.weight,
        style: meta.style,
        variable_font: meta.variable_font,
        glyph_count,
        char_count,
        font_count: 1,
        subsettable: true,
        size_bytes,
        faces: Vec::new(),
    })
}

/// 字体子集化 + 自动生成 `@font-face` CSS（支持 TTF / OTF(CFF/CFF2) / 可变字体 / WOFF / WOFF2 / TTC / OTC）
pub fn subset_font(
    input: &str,
    output: &str,
    options: &FontSubsetOptions,
) -> Result<FontSubsetReport, String> {
    let raw = read_font_bytes(input)?;
    let source_size_bytes = raw.len() as u64;
    if raw.len() < 12 {
        return Err(format!("字体文件过小或已损坏: {input}"));
    }

    let (source_format, sfnt_bytes) =
        decode_to_sfnt_with_face(&raw, input, options.face_index)?;
    let font_ref =
        FontRef::new(&sfnt_bytes).map_err(|err| format!("解析 OpenType 字体失败: {err}"))?;
    let source_unicodes = collect_font_unicodes(&font_ref);
    let requested_chars = collect_requested_codepoints(options)?;
    if requested_chars.is_empty() {
        return Err(
            "未指定需要保留的字符：请提供 --text、--text-file、--preset 或 --unicode 至少一项"
                .to_string(),
        );
    }

    let kept_codepoints: Vec<u32> = requested_chars
        .iter()
        .copied()
        .filter(|code| source_unicodes.contains(code))
        .collect();
    if kept_codepoints.is_empty() {
        return Err("源字体中不包含所选字符集里的任何字符（可能目标字体缺少中文/对应字形）".to_string());
    }
    let missing_char_count = requested_chars.len().saturating_sub(kept_codepoints.len());

    let subset_sfnt =
        run_skera_subset(&font_ref, &kept_codepoints, options.keep_layout_features)?;

    let target_ext = Path::new(output)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .unwrap_or_default();
    let (target_format, final_bytes) = encode_sfnt_to_target(
        &subset_sfnt,
        &target_ext,
        options.woff2_quality.min(11),
    )?;

    write_staged_atomic(output, &final_bytes)?;

    let meta = extract_font_metadata(&font_ref, input, options.family.as_deref());
    let unicode_range = format_unicode_range(&kept_codepoints);
    let font_display = sanitize_font_display(&options.font_display);
    let file_name = Path::new(output)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("subset.woff2");

    let css_text = render_font_face_stylesheet(
        &meta,
        &[CssFaceSpec {
            file_name: file_name.to_string(),
            format_ext: target_format.clone(),
            unicode_range: unicode_range.clone(),
        }],
        font_display,
        options.include_local,
        options.minify_css,
        "zpack font subset",
    );

    let css_path = if let Some(ref target_css) = options.css_output {
        let relative_font_url = compute_css_font_ref(target_css, output, file_name);
        let written_css = render_font_face_stylesheet(
            &meta,
            &[CssFaceSpec {
                file_name: relative_font_url,
                format_ext: target_format.clone(),
                unicode_range: unicode_range.clone(),
            }],
            font_display,
            options.include_local,
            options.minify_css,
            "zpack font subset",
        );
        write_staged_atomic(target_css, written_css.as_bytes())?;
        Some(target_css.clone())
    } else {
        None
    };

    let size_bytes = final_bytes.len() as u64;
    let ratio = if source_size_bytes > 0 {
        ((size_bytes as f64 / source_size_bytes as f64) * 10000.0).round() / 10000.0
    } else {
        1.0
    };

    Ok(FontSubsetReport {
        input: input.to_string(),
        output: output.to_string(),
        css_path,
        css: css_text,
        source_format: source_format.to_string(),
        target_format,
        family: meta.family,
        weight: meta.weight,
        style: meta.style,
        variable_font: meta.variable_font,
        source_char_count: source_unicodes.len(),
        requested_char_count: requested_chars.len(),
        kept_char_count: kept_codepoints.len(),
        missing_char_count,
        source_size_bytes,
        size_bytes,
        ratio,
        unicode_range,
    })
}

/// Web 字体按需分包：多语言+中文字频分桶 + 两点幂律压缩体积标定 + 立方根渐进分片 + 碎片合并 + 并行输出 + `result.css`
pub fn split_font_web(
    input: &str,
    output_dir: &str,
    options: &FontSplitOptions,
) -> Result<FontSplitReport, String> {
    let raw = read_font_bytes(input)?;
    let source_size_bytes = raw.len() as u64;
    if raw.len() < 12 {
        return Err(format!("字体文件过小或已损坏: {input}"));
    }

    let (_, sfnt_bytes) = decode_to_sfnt_with_face(&raw, input, options.face_index)?;
    let font_ref =
        FontRef::new(&sfnt_bytes).map_err(|err| format!("解析 OpenType 字体失败: {err}"))?;
    let all_unicodes = collect_font_unicodes(&font_ref);
    if all_unicodes.is_empty() {
        return Err("源字体未包含任何可映射的 Unicode 字符".to_string());
    }

    let fmt = normalize_split_format(&options.format, &font_ref)?;
    let quality = options.woff2_quality.min(11);
    let target_chunk_kb = options.target_chunk_kb.clamp(8, 2048);

    // 1. 多语言区域 + 中文字频预分桶（对齐 cn-font-split LanguageArea）
    let mut buckets = build_language_buckets(&all_unicodes, options.language_areas);

    // 2. 确定每包目标基准字符数：显式 --chunk-size 或两点幂律压缩体积标定（默认 70 KiB）
    let chars_per_chunk = if let Some(explicit) = options.fixed_chunk_chars {
        explicit.clamp(16, 100_000)
    } else {
        calibrate_chars_per_chunk(
            &font_ref,
            &all_unicodes,
            fmt,
            quality,
            options.keep_layout_features,
            target_chunk_kb * 1024,
        )?
    };

    // 3. 立方根渐进切分 + 语言复杂度系数（繁体 0.5×，余数 0.7×）
    let progressive = all_unicodes.len() >= 1000 && options.fixed_chunk_chars.is_none();
    let mut planned_chunks: Vec<PlannedBucket> = Vec::new();
    for bucket in buckets.drain(..) {
        planned_chunks.extend(split_bucket_progressive(
            bucket,
            chars_per_chunk,
            progressive,
        ));
    }

    // 4. 碎片合并（≤20 字微包归并重切，避免产出大量 1 KB 碎片文件）
    if options.reduce_min {
        reduce_tiny_buckets(&mut planned_chunks);
    }

    let out_dir_path = PathBuf::from(output_dir);
    fs::create_dir_all(&out_dir_path)
        .map_err(|err| format!("创建字体分包目录失败: {err}"))?;

    // 5. 多线程并行子集化与 WOFF2/WOFF 编码
    let worker_count = std::thread::available_parallelism()
        .map(|num| num.get().clamp(1, 8))
        .unwrap_or(2)
        .min(planned_chunks.len().max(1));

    let sfnt_slice = sfnt_bytes.as_slice();
    let keep_layout = options.keep_layout_features;
    let naming = options.naming;
    let total_chunk_count = planned_chunks.len();

    let built_chunks: Vec<(usize, String, String, Vec<u32>, Vec<u8>)> =
        std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(worker_count);
            for worker_idx in 0..worker_count {
                let chunks_ref = &planned_chunks;
                handles.push(scope.spawn(move || -> Result<Vec<(usize, String, String, Vec<u32>, Vec<u8>)>, String> {
                    let local_font = FontRef::new(sfnt_slice)
                        .map_err(|err| format!("线程内解析字体失败: {err}"))?;
                    let mut local_results = Vec::new();
                    for chunk_idx in (worker_idx..total_chunk_count).step_by(worker_count) {
                        let bucket = &chunks_ref[chunk_idx];
                        let subset_sfnt =
                            run_skera_subset(&local_font, &bucket.codepoints, keep_layout)?;
                        let (_, encoded) = encode_sfnt_to_target(&subset_sfnt, fmt, quality)?;
                        let file_name = match naming {
                            SplitNaming::Hash => {
                                let digest = Sha256::digest(&encoded);
                                let hex_prefix = format_hex_prefix(&digest, 6);
                                format!("{hex_prefix}.{fmt}")
                            }
                            SplitNaming::Index => format!("chunk-{:03}.{fmt}", chunk_idx + 1),
                        };
                        local_results.push((
                            chunk_idx,
                            file_name,
                            bucket.area.clone(),
                            bucket.codepoints.clone(),
                            encoded,
                        ));
                    }
                    Ok(local_results)
                }));
            }
            let mut combined = Vec::with_capacity(total_chunk_count);
            for handle in handles {
                let worker_items = handle
                    .join()
                    .map_err(|_| "字体分包后台线程异常中止".to_string())??;
                combined.extend(worker_items);
            }
            Ok::<_, String>(combined)
        })?;

    let mut ordered_chunks = built_chunks;
    ordered_chunks.sort_by_key(|item| item.0);

    // 防止极低概率的哈希文件名冲突
    let mut used_names: BTreeSet<String> = BTreeSet::new();
    let mut chunk_reports: Vec<FontSplitChunkReport> = Vec::with_capacity(ordered_chunks.len());
    let mut css_faces: Vec<CssFaceSpec> = Vec::with_capacity(ordered_chunks.len());
    let mut total_chunk_bytes = 0u64;

    for (chunk_idx, mut file_name, area, codepoints, encoded) in ordered_chunks {
        if !used_names.insert(file_name.clone()) {
            file_name = format!("chunk-{:03}-{file_name}", chunk_idx + 1);
            used_names.insert(file_name.clone());
        }
        let target_path = out_dir_path.join(&file_name);
        let target_str = target_path.to_string_lossy().into_owned();
        write_staged_atomic(&target_str, &encoded)?;

        let unicode_range = format_unicode_range(&codepoints);
        let chunk_size_bytes = encoded.len() as u64;
        total_chunk_bytes += chunk_size_bytes;

        css_faces.push(CssFaceSpec {
            file_name: format!("./{file_name}"),
            format_ext: fmt.to_string(),
            unicode_range: unicode_range.clone(),
        });
        chunk_reports.push(FontSplitChunkReport {
            file: file_name,
            area,
            char_count: codepoints.len(),
            size_bytes: chunk_size_bytes,
            unicode_range,
        });
    }

    let meta = extract_font_metadata(&font_ref, input, options.family.as_deref());
    let font_display = sanitize_font_display(&options.font_display);
    // 对齐 cn-font-split：CSS 倒序输出 `@font-face`，确保首屏高频分包在 unicode-range 重叠时优先命中
    css_faces.reverse();
    let css_content = render_font_face_stylesheet(
        &meta,
        &css_faces,
        font_display,
        options.include_local,
        options.minify_css,
        "zpack font split",
    );

    let css_file_name = if options.css_file_name.trim().is_empty() {
        "result.css"
    } else {
        options.css_file_name.trim()
    };
    let css_path_buf = out_dir_path.join(css_file_name);
    let css_path = css_path_buf.to_string_lossy().into_owned();
    write_staged_atomic(&css_path, css_content.as_bytes())?;

    Ok(FontSplitReport {
        input: input.to_string(),
        output_dir: output_dir.to_string(),
        css_path,
        format: fmt.to_string(),
        family: meta.family,
        weight: meta.weight,
        style: meta.style,
        variable_font: meta.variable_font,
        target_chunk_kb,
        estimated_chars_per_chunk: chars_per_chunk,
        chunk_count: chunk_reports.len(),
        source_char_count: all_unicodes.len(),
        total_chunk_bytes,
        source_size_bytes,
        chunks: chunk_reports,
    })
}

// ── skera 子集化核心 ──

fn run_skera_subset(
    font_ref: &FontRef<'_>,
    codepoints: &[u32],
    keep_layout_features: bool,
) -> Result<Vec<u8>, String> {
    let input_gids = IntSet::<GlyphId>::empty();
    let mut input_unicodes = IntSet::<u32>::empty();
    for &code in codepoints {
        input_unicodes.insert(code);
    }

    let drop_tables: IntSet<Tag> = DEFAULT_DROP_TABLES.iter().copied().collect();
    let mut layout_scripts = IntSet::<Tag>::empty();
    layout_scripts.invert();
    let layout_features: IntSet<Tag> = if keep_layout_features {
        DEFAULT_LAYOUT_FEATURES.iter().copied().collect()
    } else {
        IntSet::empty()
    };

    // 保留 0..=6 基础名称 + 16/17 排版家族与子族名
    let mut name_ids = IntSet::<NameId>::empty();
    name_ids.insert_range(NameId::from(0)..=NameId::from(6));
    name_ids.insert(NameId::from(16));
    name_ids.insert(NameId::from(17));

    // 保留英文 + 简繁中文名称语言
    let mut name_languages = IntSet::<u16>::empty();
    name_languages.insert(0x0409);
    name_languages.insert(0x0804);
    name_languages.insert(0x0404);

    let plan = Plan::new(
        &input_gids,
        &input_unicodes,
        font_ref,
        SubsetFlags::default(),
        &drop_tables,
        &layout_scripts,
        &layout_features,
        &name_ids,
        &name_languages,
    );

    skera::subset_font(font_ref, &plan).map_err(|err| format!("生成字体子集失败: {err}"))
}

// ── cn-font-split 同款智能分包算法 ──

#[derive(Debug, Clone)]
struct PlannedBucket {
    area: String,
    codepoints: Vec<u32>,
}

/// 两点幂律压缩体积标定模型（对齐 `cn-font-split/src/pre_subset/plugin_auto_subset.rs`）
#[derive(Debug, Clone, Copy)]
struct SizeModel {
    overhead: f64,
    per_char: f64,
    scale_exp: f64,
}

impl SizeModel {
    fn fit(
        small_chars: usize,
        small_bytes: usize,
        large_chars: usize,
        large_bytes: usize,
    ) -> Option<Self> {
        if small_chars == 0
            || large_chars <= small_chars
            || small_bytes == 0
            || large_bytes <= small_bytes
        {
            return None;
        }
        let per_char = (large_bytes - small_bytes) as f64 / (large_chars - small_chars) as f64;
        if !per_char.is_finite() || per_char <= 0.0 {
            return None;
        }
        let overhead = small_bytes as f64 - per_char * small_chars as f64;
        let exp = (large_bytes as f64 / small_bytes as f64).ln()
            / (large_chars as f64 / small_chars as f64).ln();
        if !exp.is_finite() {
            return None;
        }
        Some(Self {
            overhead,
            per_char,
            scale_exp: exp.clamp(0.5, 1.0),
        })
    }

    fn bytes_per_char_at(
        &self,
        large_chars: usize,
        large_bytes: usize,
        total_chars: usize,
    ) -> f64 {
        let total = total_chars.max(large_chars);
        let scale = (total as f64 / large_chars as f64).powf(self.scale_exp);
        large_bytes as f64 * scale / total as f64
    }
}

fn calibrate_chars_per_chunk(
    font_ref: &FontRef<'_>,
    all_unicodes: &BTreeSet<u32>,
    target_format: &str,
    quality: u32,
    keep_layout_features: bool,
    target_bytes: usize,
) -> Result<usize, String> {
    let total_chars = all_unicodes.len();
    let large_sample = sample_equidistant(all_unicodes, CALIBRATION_MAX_SAMPLE_CHARS);
    if large_sample.is_empty() {
        return Ok(250);
    }

    let large_sfnt = run_skera_subset(font_ref, &large_sample, keep_layout_features)?;
    let (_, large_encoded) = encode_sfnt_to_target(&large_sfnt, target_format, quality)?;
    let large_bytes = large_encoded.len();

    let model = if large_sample.len() < total_chars && large_sample.len() > CALIBRATION_MIN_SAMPLE_CHARS {
        let small_step = (large_sample.len() / CALIBRATION_MIN_SAMPLE_CHARS).max(1);
        let small_sample: Vec<u32> = large_sample
            .iter()
            .step_by(small_step)
            .copied()
            .collect();
        let small_sfnt = run_skera_subset(font_ref, &small_sample, keep_layout_features)?;
        let (_, small_encoded) = encode_sfnt_to_target(&small_sfnt, target_format, quality)?;
        SizeModel::fit(
            small_sample.len(),
            small_encoded.len(),
            large_sample.len(),
            large_bytes,
        )
    } else {
        None
    };

    let target = target_bytes as f64;
    if let Some(fitted) = model {
        if target <= fitted.overhead.max(0.0) {
            let chars = (target / fitted.per_char).floor();
            if chars.is_finite() && chars >= 1.0 {
                return Ok((chars as usize).clamp(16, 50_000));
            }
        } else {
            let bytes_per_char =
                fitted.bytes_per_char_at(large_sample.len(), large_bytes, total_chars);
            if bytes_per_char.is_finite() && bytes_per_char > 0.0 {
                return Ok(((target / bytes_per_char).floor() as usize).clamp(16, 50_000));
            }
        }
    }

    let avg_bytes = large_bytes as f64 / large_sample.len().max(1) as f64;
    if avg_bytes.is_finite() && avg_bytes > 0.0 {
        Ok(((target / avg_bytes).floor() as usize).clamp(16, 50_000))
    } else {
        Ok(250)
    }
}

fn sample_equidistant(set: &BTreeSet<u32>, max_count: usize) -> Vec<u32> {
    let step = set.len().div_ceil(max_count.max(1)).max(1);
    set.iter()
        .enumerate()
        .filter(|(idx, _)| idx % step == 0)
        .map(|(_, &code)| code)
        .collect()
}

fn build_language_buckets(
    all_unicodes: &BTreeSet<u32>,
    enable_language_areas: bool,
) -> Vec<PlannedBucket> {
    if !enable_language_areas {
        return vec![PlannedBucket {
            area: "ALL".to_string(),
            codepoints: all_unicodes.iter().copied().collect(),
        }];
    }

    let mut remaining = all_unicodes.clone();
    let mut buckets: Vec<PlannedBucket> = Vec::new();

    for area in default_language_areas() {
        let mut picked: Vec<u32> = Vec::new();
        for code in area.codepoints {
            if remaining.remove(&code) {
                picked.push(code);
            }
        }
        if !picked.is_empty() {
            buckets.push(PlannedBucket {
                area: area.tag.to_string(),
                codepoints: picked,
            });
        }
    }

    if !remaining.is_empty() {
        buckets.push(PlannedBucket {
            area: "REMAIN".to_string(),
            codepoints: remaining.into_iter().collect(),
        });
    }
    buckets
}

fn split_bucket_progressive(
    bucket: PlannedBucket,
    base_chars_per_chunk: usize,
    progressive: bool,
) -> Vec<PlannedBucket> {
    let max_count = match bucket.area.as_str() {
        // 繁体汉字笔画复杂度更高，压缩后单字字节数偏大，目标字数按 0.5× 缩放
        "ZH_TC" => ((base_chars_per_chunk as f64) * 0.5).floor() as usize,
        // 生僻区与扩展区按 0.7× 缩放
        "REMAIN" => ((base_chars_per_chunk as f64) * 0.7).floor() as usize,
        _ => base_chars_per_chunk,
    }
    .max(1);

    let mut out = Vec::new();
    let total = bucket.codepoints.len();
    let mut start = 0usize;
    let mut piece_idx = 1usize;

    while start < total {
        let take_len = if progressive {
            let min_count = (max_count / 5).max(1) as f64;
            let curve = (min_count * (piece_idx as f64).cbrt()).ceil() as usize;
            curve.clamp(1, max_count)
        } else {
            max_count
        };
        let end = (start + take_len).min(total);
        out.push(PlannedBucket {
            area: bucket.area.clone(),
            codepoints: bucket.codepoints[start..end].to_vec(),
        });
        start = end;
        piece_idx += 1;
    }
    out
}

fn reduce_tiny_buckets(buckets: &mut Vec<PlannedBucket>) {
    let mut pooled: Vec<u32> = Vec::new();
    buckets.retain(|bucket| {
        if bucket.codepoints.len() <= REDUCE_MIN_THRESHOLD {
            pooled.extend_from_slice(&bucket.codepoints);
            false
        } else {
            true
        }
    });
    if pooled.is_empty() {
        return;
    }
    for slice in pooled.chunks(REDUCE_MIN_CHUNK_LIMIT) {
        buckets.push(PlannedBucket {
            area: "MERGED".to_string(),
            codepoints: slice.to_vec(),
        });
    }
}

// ── 元信息与 CSS 生成 ──

#[derive(Debug, Clone)]
struct FontMetadataSummary {
    family: String,
    local_family: String,
    subfamily: String,
    weight: String,
    style: String,
    variable_font: bool,
}

#[derive(Debug, Clone)]
struct CssFaceSpec {
    file_name: String,
    format_ext: String,
    unicode_range: String,
}

fn fallback_family_from_path(input: &str) -> String {
    Path::new(input)
        .file_stem()
        .and_then(|val| val.to_str())
        .filter(|val| !val.is_empty())
        .unwrap_or("CustomFont")
        .to_string()
}

fn read_name_string(font_ref: &FontRef<'_>, name_id: u16) -> Option<String> {
    font_ref
        .localized_strings(NameId::from(name_id))
        .english_or_first()
        .map(|entry| entry.to_string().trim().to_string())
        .filter(|val| !val.is_empty())
}

fn extract_font_metadata(
    font_ref: &FontRef<'_>,
    input: &str,
    family_override: Option<&str>,
) -> FontMetadataSummary {
    let fallback = fallback_family_from_path(input);
    let legacy_family = read_name_string(font_ref, 1);
    let typo_family = read_name_string(font_ref, 16);

    // 对齐 cn-font-split：CSS font-family 优先 ID 16（同家族多字重共享家族名），
    // 而 local() 使用 ID 1（系统实际注册安装名，避免命中错误字重）
    let explicit_family = family_override
        .map(str::trim)
        .filter(|val| !val.is_empty())
        .map(ToOwned::to_owned);
    let family = explicit_family
        .clone()
        .or_else(|| typo_family.clone())
        .or_else(|| legacy_family.clone())
        .unwrap_or_else(|| fallback.clone());
    let local_family = explicit_family
        .or(legacy_family)
        .or(typo_family)
        .unwrap_or(fallback);

    let subfamily = read_name_string(font_ref, 17)
        .or_else(|| read_name_string(font_ref, 2))
        .unwrap_or_else(|| "Regular".to_string());

    let variable_font = font_ref.fvar().is_ok();
    let weight = font_ref
        .axes()
        .iter()
        .find(|axis| axis.tag() == Tag::new(b"wght"))
        .map(|axis| {
            let min_w = axis.min_value().round().clamp(1.0, 1000.0) as u16;
            let max_w = axis.max_value().round().clamp(1.0, 1000.0) as u16;
            if min_w < max_w {
                format!("{min_w} {max_w}")
            } else {
                min_w.to_string()
            }
        })
        .unwrap_or_else(|| {
            let static_weight = font_ref
                .os2()
                .ok()
                .map(|tbl| tbl.us_weight_class())
                .filter(|&val| (100..=1000).contains(&val))
                .unwrap_or(400);
            static_weight.to_string()
        });

    let is_italic_os2 = font_ref
        .os2()
        .ok()
        .is_some_and(|tbl| tbl.fs_selection().contains(SelectionFlags::ITALIC));
    let style = if is_italic_os2 || subfamily.to_ascii_lowercase().contains("italic") {
        "italic".to_string()
    } else {
        "normal".to_string()
    };

    FontMetadataSummary {
        family,
        local_family,
        subfamily,
        weight,
        style,
        variable_font,
    }
}

fn detect_outline_type(font_ref: &FontRef<'_>) -> &'static str {
    if font_ref.cff2().is_ok() {
        "cff2"
    } else if font_ref.cff().is_ok() {
        "cff"
    } else {
        "truetype"
    }
}

fn collect_font_unicodes(font_ref: &FontRef<'_>) -> BTreeSet<u32> {
    let mut set = BTreeSet::new();
    for (codepoint, glyph_id) in font_ref.charmap().mappings() {
        if codepoint > 0 && glyph_id != GlyphId::NOTDEF {
            set.insert(codepoint);
        }
    }
    set
}

fn normalize_split_format(raw: &str, font_ref: &FontRef<'_>) -> Result<&'static str, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "woff2" => Ok("woff2"),
        "woff" => Ok("woff"),
        "ttf" => {
            if detect_outline_type(font_ref) == "truetype" {
                Ok("ttf")
            } else {
                Ok("otf")
            }
        }
        "otf" => Ok("otf"),
        other => Err(format!(
            "不支持的分包格式 '{other}'（可选: woff2 / woff / ttf / otf）"
        )),
    }
}

fn encode_sfnt_to_target(
    sfnt_bytes: &[u8],
    target_ext: &str,
    woff2_quality: u32,
) -> Result<(String, Vec<u8>), String> {
    match target_ext {
        "woff2" => {
            let encoded = encode_woff2_bytes(sfnt_bytes, woff2_quality)?;
            Ok(("woff2".to_string(), encoded))
        }
        "woff" => Ok(("woff".to_string(), encode_woff(sfnt_bytes)?)),
        "ttf" | "otf" => Ok((sfnt_format_name(sfnt_bytes).to_string(), sfnt_bytes.to_vec())),
        other => Err(format!(
            "不支持的输出格式 '.{other}'（支持 .woff2 / .woff / .ttf / .otf）"
        )),
    }
}

fn render_font_face_stylesheet(
    meta: &FontMetadataSummary,
    faces: &[CssFaceSpec],
    font_display: &str,
    include_local: bool,
    minify: bool,
    generator_label: &str,
) -> String {
    let family_escaped = escape_css_string(&meta.family);
    let local_escaped = escape_css_string(&meta.local_family);
    let mut output = String::new();
    if !minify {
        output.push_str(&format!(
            "/* Generated by {generator_label} · family: {} ({}) · chunks: {} */\n",
            meta.family,
            meta.subfamily,
            faces.len()
        ));
    }

    for (idx, face) in faces.iter().enumerate() {
        let src_url = if face.file_name.starts_with("./")
            || face.file_name.starts_with("../")
            || face.file_name.starts_with('/')
        {
            face.file_name.clone()
        } else {
            format!("./{}", face.file_name)
        };
        let fmt_hint = css_format_hint(&face.format_ext);
        let src_value = if include_local {
            format!("local(\"{local_escaped}\"), url(\"{src_url}\") format(\"{fmt_hint}\")")
        } else {
            format!("url(\"{src_url}\") format(\"{fmt_hint}\")")
        };

        if minify {
            let compact_src = if include_local {
                format!("local(\"{local_escaped}\"),url(\"{src_url}\") format(\"{fmt_hint}\")")
            } else {
                format!("url(\"{src_url}\") format(\"{fmt_hint}\")")
            };
            output.push_str(&format!(
                "@font-face{{font-family:\"{family_escaped}\";src:{compact_src};font-style:{};font-display:{font_display};font-weight:{};unicode-range:{};}}",
                meta.style, meta.weight, face.unicode_range
            ));
        } else {
            if idx > 0 {
                output.push('\n');
            }
            output.push_str(&format!(
                "@font-face {{\n    font-family: \"{family_escaped}\";\n    src: {src_value};\n    font-style: {};\n    font-display: {font_display};\n    font-weight: {};\n    unicode-range: {};\n}}\n",
                meta.style, meta.weight, face.unicode_range
            ));
        }
    }
    output
}

fn compute_css_font_ref(css_path: &str, font_path: &str, fallback_file_name: &str) -> String {
    let css_dir = Path::new(css_path).parent();
    let font_dir = Path::new(font_path).parent();
    if css_dir == font_dir {
        return format!("./{fallback_file_name}");
    }
    if let (Some(base), Ok(rel)) = (css_dir, Path::new(font_path).strip_prefix(css_dir.unwrap_or_else(|| Path::new("")))) {
        let _ = base;
        let parts: Vec<String> = rel
            .components()
            .map(|comp| comp.as_os_str().to_string_lossy().into_owned())
            .collect();
        if !parts.is_empty() {
            return format!("./{}", parts.join("/"));
        }
    }
    format!("./{fallback_file_name}")
}

fn sanitize_font_display(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "auto" => "auto",
        "block" => "block",
        "fallback" => "fallback",
        "optional" => "optional",
        _ => "swap",
    }
}

fn css_format_hint(ext: &str) -> &'static str {
    match ext {
        "woff2" => "woff2",
        "woff" => "woff",
        "otf" => "opentype",
        _ => "truetype",
    }
}

fn escape_css_string(raw: &str) -> String {
    raw.replace('\\', "\\\\").replace('"', "\\\"")
}

fn format_hex_prefix(bytes: &[u8], byte_count: usize) -> String {
    let mut out = String::with_capacity(byte_count * 2);
    for &byte in bytes.iter().take(byte_count) {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// 将 Unicode 码点集合压缩为标准 CSS `unicode-range`（自动去重、排序、合并连续区间）
pub(crate) fn format_unicode_range(codepoints: &[u32]) -> String {
    if codepoints.is_empty() {
        return String::new();
    }
    let sorted: BTreeSet<u32> = codepoints.iter().copied().collect();
    let mut parts: Vec<String> = Vec::new();
    let mut range_start: Option<u32> = None;
    let mut range_end = 0u32;

    let flush_range = |start: u32, end: u32, acc: &mut Vec<String>| {
        if start == end {
            acc.push(format!("U+{start:04X}"));
        } else {
            acc.push(format!("U+{start:04X}-{end:04X}"));
        }
    };

    for code in sorted {
        match range_start {
            None => {
                range_start = Some(code);
                range_end = code;
            }
            Some(_) if code == range_end + 1 => {
                range_end = code;
            }
            Some(start) => {
                flush_range(start, range_end, &mut parts);
                range_start = Some(code);
                range_end = code;
            }
        }
    }
    if let Some(start) = range_start {
        flush_range(start, range_end, &mut parts);
    }
    parts.join(", ")
}

// ── 字符集解析（text / text-file / preset / unicode-range）──

fn collect_requested_codepoints(options: &FontSubsetOptions) -> Result<BTreeSet<u32>, String> {
    let mut codepoints = BTreeSet::new();

    for text in &options.texts {
        collect_chars_from_text(text, &mut codepoints);
    }

    for path_str in &options.text_files {
        let meta = fs::metadata(path_str)
            .map_err(|err| format!("读取字符文本文件失败 '{path_str}': {err}"))?;
        if meta.len() as usize > MAX_TEXT_FILE_BYTES {
            return Err(format!("字符文本文件过大（上限 32 MiB）: {path_str}"));
        }
        let content = fs::read_to_string(path_str)
            .map_err(|err| format!("以 UTF-8 读取文本文件失败 '{path_str}': {err}"))?;
        collect_chars_from_text(&content, &mut codepoints);
    }

    for preset_group in &options.presets {
        for token in preset_group.split(',') {
            let trimmed = token.trim();
            if trimmed.is_empty() {
                continue;
            }
            expand_preset(trimmed, &mut codepoints)?;
        }
    }

    for range_spec in &options.unicode_ranges {
        parse_unicode_range_spec(range_spec, &mut codepoints)?;
    }

    Ok(codepoints)
}

fn collect_chars_from_text(text: &str, out: &mut BTreeSet<u32>) {
    for ch in text.chars() {
        if !ch.is_control() || ch == ' ' {
            out.insert(ch as u32);
        }
    }
}

fn expand_preset(name: &str, out: &mut BTreeSet<u32>) -> Result<(), String> {
    match name.to_ascii_lowercase().as_str() {
        "digits" | "num" | "number" => {
            for ch in "0123456789+-.,:%$¥€£/() ".chars() {
                out.insert(ch as u32);
            }
        }
        "ascii" => {
            for code in 0x0020u32..=0x007E {
                out.insert(code);
            }
        }
        "latin" | "latin1" => {
            for code in 0x0020u32..=0x007E {
                out.insert(code);
            }
            for code in 0x00A0u32..=0x00FF {
                out.insert(code);
            }
        }
        "cjk-punct" | "zh-punct" => {
            for code in 0x3000u32..=0x303F {
                out.insert(code);
            }
            for code in 0xFF01u32..=0xFF5E {
                out.insert(code);
            }
            for ch in "—…·“”‘’《》【】「」『』、。，；：？！（）".chars() {
                out.insert(ch as u32);
            }
        }
        // 按真实现代中文语料频序取前 3,500 常用简体汉字（国家通用规范一级字规模）
        "cjk-common" | "cjk-basic" | "zh-common" => {
            for ch in ZH_SC_FREQ.chars().take(CJK_COMMON_CHAR_COUNT) {
                out.insert(ch as u32);
            }
        }
        // 完整 6,767 简体常用字表
        "zh-sc" | "cjk-sc" => {
            for ch in ZH_SC_FREQ.chars() {
                out.insert(ch as u32);
            }
        }
        // 2,306 繁体扩展常用字表
        "zh-tc" | "cjk-tc" => {
            for ch in ZH_TC_FREQ.chars() {
                out.insert(ch as u32);
            }
        }
        other => {
            return Err(format!(
                "不认识的字符集预设 '{other}'（可选: digits / ascii / latin / cjk-punct / cjk-common / zh-sc / zh-tc）"
            ));
        }
    }
    Ok(())
}

fn parse_unicode_range_spec(spec: &str, out: &mut BTreeSet<u32>) -> Result<(), String> {
    for raw_part in spec.split(',') {
        let part = raw_part.trim();
        if part.is_empty() {
            continue;
        }
        let cleaned = part
            .strip_prefix("U+")
            .or_else(|| part.strip_prefix("u+"))
            .or_else(|| part.strip_prefix("0x"))
            .or_else(|| part.strip_prefix("0X"))
            .unwrap_or(part);

        if let Some((start_raw, end_raw)) = cleaned.split_once('-') {
            let start = parse_hex_codepoint(start_raw.trim(), part)?;
            let end_clean = end_raw
                .trim()
                .strip_prefix("U+")
                .or_else(|| end_raw.trim().strip_prefix("u+"))
                .unwrap_or(end_raw.trim());
            let end = parse_hex_codepoint(end_clean, part)?;
            if start > end {
                return Err(format!("无效的 Unicode 区间（起始大于结束）: {part}"));
            }
            if end - start > 0x20000 {
                return Err(format!("Unicode 区间过大: {part}"));
            }
            for code in start..=end {
                if char::from_u32(code).is_some() {
                    out.insert(code);
                }
            }
        } else {
            let code = parse_hex_codepoint(cleaned, part)?;
            if char::from_u32(code).is_some() {
                out.insert(code);
            }
        }
    }
    Ok(())
}

fn parse_hex_codepoint(hex: &str, full_token: &str) -> Result<u32, String> {
    let value = u32::from_str_radix(hex, 16)
        .map_err(|_| format!("无效的 Unicode 码点: {full_token}（示例: U+0020-007E,U+4E00）"))?;
    if value > 0x10FFFF {
        return Err(format!("Unicode 码点超出范围: {full_token}"));
    }
    Ok(value)
}

// ── WOFF 1.0 / WOFF 2.0 / SFNT / TTC 底层编解码 ──

fn read_font_bytes(input: &str) -> Result<Vec<u8>, String> {
    let meta = fs::metadata(input).map_err(|err| format!("读取字体文件失败: {err}"))?;
    if meta.len() as usize > MAX_FONT_BYTES {
        return Err(format!("字体文件超过 256 MiB 上限: {input}"));
    }
    fs::read(input).map_err(|err| format!("读取字体文件失败: {err}"))
}

fn write_staged_atomic(output: &str, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = Path::new(output).parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| format!("创建输出目录失败: {err}"))?;
    }
    let staged = StagedOutput::new(output);
    fs::write(staged.temp_path(), bytes).map_err(|err| format!("写入临时输出文件失败: {err}"))?;
    staged.commit()
}

fn encode_woff2_bytes(sfnt_bytes: &[u8], woff2_quality: u32) -> Result<Vec<u8>, String> {
    let options = woff2_rs::EncodeOptions {
        quality: woff2_quality.min(11) as u8,
        ..woff2_rs::EncodeOptions::default()
    };
    woff2_rs::encode_with_options(sfnt_bytes, &options)
        .map_err(|err| format!("编码 WOFF2 失败: {err}"))
}

fn decode_to_sfnt_with_face(
    raw: &[u8],
    input: &str,
    face_index: usize,
) -> Result<(&'static str, Vec<u8>), String> {
    let sig: [u8; 4] = [raw[0], raw[1], raw[2], raw[3]];
    if sig == TTC_SIGNATURE {
        let sfnt = extract_ttc_face_sfnt(raw, face_index)?;
        let src_fmt = if Path::new(input)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("otc"))
        {
            "otc"
        } else {
            "ttc"
        };
        Ok((src_fmt, sfnt))
    } else if sig == WOFF2_SIGNATURE {
        let sfnt =
            woff2_rs::decode(raw).map_err(|err| format!("解码 WOFF2 字体失败: {err}"))?;
        Ok(("woff2", sfnt))
    } else if sig == WOFF_SIGNATURE {
        let sfnt = decode_woff(raw)?;
        Ok(("woff", sfnt))
    } else if sig == TRUETYPE_SIGNATURE || sig == APPLE_TRUE_SIGNATURE || sig == OTTO_SIGNATURE {
        Ok((sfnt_format_name(raw), raw.to_vec()))
    } else {
        Err(format!(
            "不支持或已损坏的字体文件格式（仅支持 TTF / OTF / WOFF / WOFF2 / TTC / OTC）: {input}"
        ))
    }
}

/// 从 TTC/OTC 合集中独立拆出指定下标（0 起）的单个子字体 SFNT 字节（用于直接转换/子集化/分包）
fn extract_ttc_face_sfnt(raw: &[u8], face_index: usize) -> Result<Vec<u8>, String> {
    if raw.len() < 12 {
        return Err("TTC 字体合集头损坏".to_string());
    }
    let num_fonts = read_u32_be(raw, 8) as usize;
    if num_fonts == 0 || 12 + num_fonts * 4 > raw.len() {
        return Err("TTC 字体合集偏移表越界".to_string());
    }
    if face_index >= num_fonts {
        return Err(format!(
            "--face 序号越界：合集共有 {num_fonts} 个子字体（可选 0..{}），收到 {face_index}",
            num_fonts - 1
        ));
    }
    let font_offset = read_u32_be(raw, 12 + face_index * 4) as usize;
    if font_offset + SFNT_HEADER_LEN > raw.len() {
        return Err(format!("TTC 第 {} 个字体偏移越界", face_index + 1));
    }
    let flavor = [
        raw[font_offset],
        raw[font_offset + 1],
        raw[font_offset + 2],
        raw[font_offset + 3],
    ];
    let num_tables = read_u16_be(raw, font_offset + 4) as usize;
    let dir_end = font_offset + SFNT_HEADER_LEN + num_tables * SFNT_RECORD_LEN;
    if num_tables == 0 || dir_end > raw.len() {
        return Err(format!("TTC 第 {} 个字体表目录损坏", face_index + 1));
    }

    let mut tables = Vec::with_capacity(num_tables);
    for tbl_idx in 0..num_tables {
        let rec_off = font_offset + SFNT_HEADER_LEN + tbl_idx * SFNT_RECORD_LEN;
        let tag = [
            raw[rec_off],
            raw[rec_off + 1],
            raw[rec_off + 2],
            raw[rec_off + 3],
        ];
        let checksum = read_u32_be(raw, rec_off + 4);
        let offset = read_u32_be(raw, rec_off + 8) as usize;
        let length = read_u32_be(raw, rec_off + 12) as usize;
        let end = offset
            .checked_add(length)
            .ok_or_else(|| "TTC 子字体表偏移溢出".to_string())?;
        if end > raw.len() {
            return Err(format!("TTC 第 {} 个子字体表越界", face_index + 1));
        }
        tables.push(SfntTable {
            tag,
            checksum,
            data: raw[offset..end].to_vec(),
        });
    }
    Ok(assemble_sfnt(flavor, &mut tables))
}

fn sfnt_format_name(sfnt: &[u8]) -> &'static str {
    if sfnt.len() >= 4 && sfnt[0..4] == OTTO_SIGNATURE {
        "otf"
    } else {
        "ttf"
    }
}

struct SfntTable {
    tag: [u8; 4],
    checksum: u32,
    data: Vec<u8>,
}

fn parse_sfnt_tables(data: &[u8]) -> Result<([u8; 4], Vec<SfntTable>), String> {
    if data.len() < SFNT_HEADER_LEN {
        return Err("SFNT 字体头不完整".to_string());
    }
    let flavor = [data[0], data[1], data[2], data[3]];
    let num_tables = read_u16_be(data, 4) as usize;
    let dir_end = SFNT_HEADER_LEN + num_tables * SFNT_RECORD_LEN;
    if num_tables == 0 || dir_end > data.len() {
        return Err("SFNT 字体表目录越界或为空".to_string());
    }

    let mut tables = Vec::with_capacity(num_tables);
    for idx in 0..num_tables {
        let off = SFNT_HEADER_LEN + idx * SFNT_RECORD_LEN;
        let tag = [data[off], data[off + 1], data[off + 2], data[off + 3]];
        let checksum = read_u32_be(data, off + 4);
        let offset = read_u32_be(data, off + 8) as usize;
        let length = read_u32_be(data, off + 12) as usize;
        let end = offset
            .checked_add(length)
            .ok_or_else(|| "SFNT 表偏移溢出".to_string())?;
        if end > data.len() {
            return Err("SFNT 字体表数据越界".to_string());
        }
        tables.push(SfntTable {
            tag,
            checksum,
            data: data[offset..end].to_vec(),
        });
    }
    Ok((flavor, tables))
}

fn encode_woff(sfnt: &[u8]) -> Result<Vec<u8>, String> {
    let (flavor, mut tables) = parse_sfnt_tables(sfnt)?;
    tables.sort_by_key(|tbl| tbl.tag);

    let num_tables = tables.len();
    let mut total_sfnt_size = SFNT_HEADER_LEN + num_tables * SFNT_RECORD_LEN;
    for tbl in &tables {
        total_sfnt_size += align4(tbl.data.len());
    }

    let mut compressed_blobs: Vec<(Vec<u8>, usize)> = Vec::with_capacity(num_tables);
    for tbl in &tables {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
        encoder
            .write_all(&tbl.data)
            .map_err(|err| format!("WOFF zlib 压缩失败: {err}"))?;
        let zipped = encoder
            .finish()
            .map_err(|err| format!("WOFF zlib 收尾失败: {err}"))?;
        if zipped.len() < tbl.data.len() {
            compressed_blobs.push((zipped, tbl.data.len()));
        } else {
            compressed_blobs.push((tbl.data.clone(), tbl.data.len()));
        }
    }

    let mut data_offset = WOFF_HEADER_LEN + num_tables * WOFF_ENTRY_LEN;
    let mut offsets: Vec<usize> = Vec::with_capacity(num_tables);
    for (blob, _) in &compressed_blobs {
        offsets.push(data_offset);
        data_offset += align4(blob.len());
    }
    let total_woff_len = data_offset;

    let mut out = Vec::with_capacity(total_woff_len);
    out.extend_from_slice(&WOFF_SIGNATURE);
    out.extend_from_slice(&flavor);
    out.extend_from_slice(&(total_woff_len as u32).to_be_bytes());
    out.extend_from_slice(&(num_tables as u16).to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&(total_sfnt_size as u32).to_be_bytes());
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    debug_assert_eq!(out.len(), WOFF_HEADER_LEN);

    for (idx, tbl) in tables.iter().enumerate() {
        let (blob, orig_len) = &compressed_blobs[idx];
        out.extend_from_slice(&tbl.tag);
        out.extend_from_slice(&(offsets[idx] as u32).to_be_bytes());
        out.extend_from_slice(&(blob.len() as u32).to_be_bytes());
        out.extend_from_slice(&(*orig_len as u32).to_be_bytes());
        out.extend_from_slice(&tbl.checksum.to_be_bytes());
    }

    for (blob, _) in &compressed_blobs {
        out.extend_from_slice(blob);
        let pad = align4(blob.len()) - blob.len();
        out.extend(std::iter::repeat_n(0u8, pad));
    }

    Ok(out)
}

fn decode_woff(woff: &[u8]) -> Result<Vec<u8>, String> {
    if woff.len() < WOFF_HEADER_LEN || woff[0..4] != WOFF_SIGNATURE {
        return Err("不是合法的 WOFF 1.0 字体文件".to_string());
    }
    let flavor = [woff[4], woff[5], woff[6], woff[7]];
    let num_tables = read_u16_be(woff, 12) as usize;
    let dir_end = WOFF_HEADER_LEN + num_tables * WOFF_ENTRY_LEN;
    if num_tables == 0 || dir_end > woff.len() {
        return Err("WOFF 字体表目录损坏".to_string());
    }

    let mut tables = Vec::with_capacity(num_tables);
    for idx in 0..num_tables {
        let off = WOFF_HEADER_LEN + idx * WOFF_ENTRY_LEN;
        let tag = [woff[off], woff[off + 1], woff[off + 2], woff[off + 3]];
        let offset = read_u32_be(woff, off + 4) as usize;
        let comp_len = read_u32_be(woff, off + 8) as usize;
        let orig_len = read_u32_be(woff, off + 12) as usize;
        let checksum = read_u32_be(woff, off + 16);
        let end = offset
            .checked_add(comp_len)
            .ok_or_else(|| "WOFF 表偏移溢出".to_string())?;
        if end > woff.len() || orig_len > MAX_FONT_BYTES {
            return Err("WOFF 字体表数据越界".to_string());
        }
        let slice = &woff[offset..end];
        let data = if comp_len < orig_len {
            let mut decoder = ZlibDecoder::new(slice);
            let mut inflated = Vec::with_capacity(orig_len);
            decoder
                .read_to_end(&mut inflated)
                .map_err(|err| format!("解压 WOFF 字体表失败: {err}"))?;
            inflated
        } else {
            slice.to_vec()
        };
        tables.push(SfntTable {
            tag,
            checksum,
            data,
        });
    }

    Ok(assemble_sfnt(flavor, &mut tables))
}

fn assemble_sfnt(flavor: [u8; 4], tables: &mut [SfntTable]) -> Vec<u8> {
    tables.sort_by_key(|tbl| tbl.tag);
    let num_tables = tables.len() as u16;
    let max_pow2 = highest_power_of_two(num_tables);
    let search_range = max_pow2 * 16;
    let entry_selector = max_pow2.trailing_zeros() as u16;
    let range_shift = num_tables * 16 - search_range;

    let mut data_offset = SFNT_HEADER_LEN + (num_tables as usize) * SFNT_RECORD_LEN;
    let mut offsets: Vec<usize> = Vec::with_capacity(tables.len());
    for tbl in tables.iter() {
        offsets.push(data_offset);
        data_offset += align4(tbl.data.len());
    }

    let mut out = Vec::with_capacity(data_offset);
    out.extend_from_slice(&flavor);
    out.extend_from_slice(&num_tables.to_be_bytes());
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&entry_selector.to_be_bytes());
    out.extend_from_slice(&range_shift.to_be_bytes());

    let mut head_offset_in_out: Option<usize> = None;
    for (idx, tbl) in tables.iter().enumerate() {
        if &tbl.tag == b"head" {
            head_offset_in_out = Some(offsets[idx]);
        }
        let checksum = if &tbl.tag == b"head" && tbl.data.len() >= 12 {
            let mut head_copy = tbl.data.clone();
            head_copy[8..12].copy_from_slice(&0u32.to_be_bytes());
            calc_sfnt_checksum(&head_copy)
        } else if tbl.checksum != 0 {
            tbl.checksum
        } else {
            calc_sfnt_checksum(&tbl.data)
        };
        out.extend_from_slice(&tbl.tag);
        out.extend_from_slice(&checksum.to_be_bytes());
        out.extend_from_slice(&(offsets[idx] as u32).to_be_bytes());
        out.extend_from_slice(&(tbl.data.len() as u32).to_be_bytes());
    }

    for tbl in tables.iter() {
        if &tbl.tag == b"head" && tbl.data.len() >= 12 {
            let mut head_copy = tbl.data.clone();
            head_copy[8..12].copy_from_slice(&0u32.to_be_bytes());
            out.extend_from_slice(&head_copy);
        } else {
            out.extend_from_slice(&tbl.data);
        }
        let pad = align4(tbl.data.len()) - tbl.data.len();
        out.extend(std::iter::repeat_n(0u8, pad));
    }

    if let Some(head_pos) = head_offset_in_out
        && head_pos + 12 <= out.len()
    {
        let whole_checksum = calc_sfnt_checksum(&out);
        let adjustment = 0xB1B0_AFBAu32.wrapping_sub(whole_checksum);
        out[head_pos + 8..head_pos + 12].copy_from_slice(&adjustment.to_be_bytes());
    }

    out
}

fn unpack_ttc(
    raw: &[u8],
    input: &str,
    output_dir: &str,
    source_size_bytes: u64,
) -> Result<FontConvertReport, String> {
    if raw.len() < 12 {
        return Err("TTC 字体合集头损坏".to_string());
    }
    let num_fonts = read_u32_be(raw, 8) as usize;
    if num_fonts == 0 || 12 + num_fonts * 4 > raw.len() {
        return Err("TTC 字体合集偏移表越界".to_string());
    }

    let out_dir = PathBuf::from(output_dir);
    fs::create_dir_all(&out_dir).map_err(|err| format!("创建字体解包目录失败: {err}"))?;

    let stem = fallback_family_from_path(input);
    let mut output_files = Vec::with_capacity(num_fonts);
    let mut used_names: BTreeMap<String, usize> = BTreeMap::new();
    let mut total_written = 0u64;

    for font_idx in 0..num_fonts {
        let font_offset = read_u32_be(raw, 12 + font_idx * 4) as usize;
        if font_offset + SFNT_HEADER_LEN > raw.len() {
            return Err(format!("TTC 第 {} 个字体偏移越界", font_idx + 1));
        }
        let flavor = [
            raw[font_offset],
            raw[font_offset + 1],
            raw[font_offset + 2],
            raw[font_offset + 3],
        ];
        let num_tables = read_u16_be(raw, font_offset + 4) as usize;
        let dir_end = font_offset + SFNT_HEADER_LEN + num_tables * SFNT_RECORD_LEN;
        if num_tables == 0 || dir_end > raw.len() {
            return Err(format!("TTC 第 {} 个字体表目录损坏", font_idx + 1));
        }

        let mut tables = Vec::with_capacity(num_tables);
        for tbl_idx in 0..num_tables {
            let rec_off = font_offset + SFNT_HEADER_LEN + tbl_idx * SFNT_RECORD_LEN;
            let tag = [
                raw[rec_off],
                raw[rec_off + 1],
                raw[rec_off + 2],
                raw[rec_off + 3],
            ];
            let checksum = read_u32_be(raw, rec_off + 4);
            let offset = read_u32_be(raw, rec_off + 8) as usize;
            let length = read_u32_be(raw, rec_off + 12) as usize;
            let end = offset
                .checked_add(length)
                .ok_or_else(|| "TTC 子字体表偏移溢出".to_string())?;
            if end > raw.len() {
                return Err(format!("TTC 第 {} 个子字体表越界", font_idx + 1));
            }
            tables.push(SfntTable {
                tag,
                checksum,
                data: raw[offset..end].to_vec(),
            });
        }

        let ext = if flavor == OTTO_SIGNATURE {
            "otf"
        } else {
            "ttf"
        };
        let sfnt_bytes = assemble_sfnt(flavor, &mut tables);
        let parsed_name = FontRef::new(&sfnt_bytes)
            .ok()
            .and_then(|font_ref| read_name_string(&font_ref, 6).or_else(|| read_name_string(&font_ref, 4)));
        let base_name = parsed_name
            .map(|name| sanitize_filename(&name))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| format!("{stem}-{:02}", font_idx + 1));

        let dup_count = used_names.entry(base_name.clone()).or_insert(0);
        *dup_count += 1;
        let final_stem = if *dup_count == 1 {
            base_name
        } else {
            format!("{base_name}-{}", *dup_count)
        };
        let target_path = out_dir.join(format!("{final_stem}.{ext}"));
        let target_str = target_path.to_string_lossy().into_owned();
        write_staged_atomic(&target_str, &sfnt_bytes)?;
        total_written += sfnt_bytes.len() as u64;
        output_files.push(target_str);
    }

    Ok(FontConvertReport {
        input: input.to_string(),
        output: output_dir.to_string(),
        source_format: if Path::new(input)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("otc"))
        {
            "otc".to_string()
        } else {
            "ttc".to_string()
        },
        target_format: "unpacked-fonts".to_string(),
        output_files,
        font_count: num_fonts,
        source_size_bytes,
        size_bytes: total_written,
    })
}

fn sanitize_filename(name: &str) -> String {
    let mut clean = String::with_capacity(name.len());
    for ch in name.chars() {
        if matches!(
            ch,
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0'
        ) {
            clean.push('-');
        } else if !ch.is_control() {
            clean.push(ch);
        }
    }
    clean.trim().trim_matches('.').to_string()
}

fn align4(len: usize) -> usize {
    (len + 3) & !3
}

fn highest_power_of_two(val: u16) -> u16 {
    if val == 0 {
        return 1;
    }
    1u16 << (15 - val.leading_zeros())
}

fn calc_sfnt_checksum(data: &[u8]) -> u32 {
    let mut sum = 0u32;
    let mut chunks = data.chunks_exact(4);
    for chunk in &mut chunks {
        sum = sum.wrapping_add(u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    let rem = chunks.remainder();
    if !rem.is_empty() {
        let mut tail = [0u8; 4];
        tail[..rem.len()].copy_from_slice(rem);
        sum = sum.wrapping_add(u32::from_be_bytes(tail));
    }
    sum
}

fn read_u16_be(buf: &[u8], off: usize) -> u16 {
    u16::from_be_bytes([buf[off], buf[off + 1]])
}

fn read_u32_be(buf: &[u8], off: usize) -> u32 {
    u32::from_be_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_minimal_sfnt(flavor: [u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut head = vec![0u8; 54];
        head[0..4].copy_from_slice(&[0x00, 0x01, 0x00, 0x00]);
        let mut tables = vec![
            SfntTable {
                tag: *b"head",
                checksum: 0,
                data: head,
            },
            SfntTable {
                tag: *b"TEST",
                checksum: calc_sfnt_checksum(payload),
                data: payload.to_vec(),
            },
        ];
        assemble_sfnt(flavor, &mut tables)
    }

    #[test]
    fn roundtrips_ttf_to_woff_and_unpacks_ttc() {
        let temp_dir = std::env::temp_dir().join(format!("zpack-font-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();

        let sfnt = make_minimal_sfnt(TRUETYPE_SIGNATURE, &[0x42u8; 256]);
        let ttf_path = temp_dir.join("sample.ttf");
        let woff_path = temp_dir.join("sample.woff");
        let back_ttf = temp_dir.join("restored.ttf");
        fs::write(&ttf_path, &sfnt).unwrap();

        let to_woff =
            convert_font(&ttf_path.to_string_lossy(), &woff_path.to_string_lossy()).unwrap();
        assert_eq!(to_woff.source_format, "ttf");
        assert_eq!(to_woff.target_format, "woff");
        assert!(to_woff.size_bytes < to_woff.source_size_bytes);

        let back =
            convert_font(&woff_path.to_string_lossy(), &back_ttf.to_string_lossy()).unwrap();
        assert_eq!(back.source_format, "woff");
        assert_eq!(back.target_format, "ttf");
        let restored = fs::read(&back_ttf).unwrap();
        assert_eq!(&restored[0..4], &TRUETYPE_SIGNATURE);

        // 构造 2 字体 TTC 合集验证解包
        let mut ttc = Vec::new();
        ttc.extend_from_slice(&TTC_SIGNATURE);
        ttc.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        ttc.extend_from_slice(&2u32.to_be_bytes());
        let header_size = 12 + 8;
        let f1_off = header_size;
        let f2_off = header_size + sfnt.len();
        ttc.extend_from_slice(&(f1_off as u32).to_be_bytes());
        ttc.extend_from_slice(&(f2_off as u32).to_be_bytes());
        let mut sfnt1 = sfnt.clone();
        let mut sfnt2 = sfnt.clone();
        for idx in 0..2 {
            let rec = SFNT_HEADER_LEN + idx * SFNT_RECORD_LEN + 8;
            let orig1 = read_u32_be(&sfnt1, rec) as usize;
            sfnt1[rec..rec + 4].copy_from_slice(&((f1_off + orig1) as u32).to_be_bytes());
            let orig2 = read_u32_be(&sfnt2, rec) as usize;
            sfnt2[rec..rec + 4].copy_from_slice(&((f2_off + orig2) as u32).to_be_bytes());
        }
        ttc.extend_from_slice(&sfnt1);
        ttc.extend_from_slice(&sfnt2);

        let ttc_path = temp_dir.join("family.ttc");
        let unpack_dir = temp_dir.join("unpacked");
        fs::write(&ttc_path, &ttc).unwrap();
        let rep =
            convert_font(&ttc_path.to_string_lossy(), &unpack_dir.to_string_lossy()).unwrap();
        assert_eq!(rep.font_count, 2);
        assert_eq!(rep.output_files.len(), 2);

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn real_font_skera_woff2_subset_and_cn_style_split() {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root");
        let real_woff2 = repo_root
            .join("rust-gui")
            .join("assets")
            .join("fonts")
            .join("MiSansZ-Regular.woff2");
        if !real_woff2.exists() {
            return;
        }

        let temp_dir =
            std::env::temp_dir().join(format!("zpack-font-skera-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();

        let src_str = real_woff2.to_string_lossy().into_owned();

        // 1. inspect_font
        let info = inspect_font(&src_str).expect("inspect MiSansZ-Regular.woff2");
        assert_eq!(info.format, "woff2");
        assert!(info.subsettable);
        assert!(info.char_count > 100);
        eprintln!(
            "inspect: family={} local={} weight={} style={} outline={} glyphs={} chars={}",
            info.family,
            info.local_family,
            info.weight,
            info.style,
            info.outline_type,
            info.glyph_count,
            info.char_count
        );

        // 2. WOFF2 -> TTF -> WOFF2 无损往返
        let ttf_path = temp_dir.join("misans.ttf");
        let re_woff2 = temp_dir.join("misans-re.woff2");
        let to_ttf = convert_font(&src_str, &ttf_path.to_string_lossy()).expect("woff2 -> ttf");
        assert_eq!(to_ttf.source_format, "woff2");
        let back_woff2 = convert_font_with_quality(
            &ttf_path.to_string_lossy(),
            &re_woff2.to_string_lossy(),
            9,
        )
        .expect("ttf -> woff2");
        assert_eq!(back_woff2.target_format, "woff2");
        assert!(back_woff2.size_bytes < to_ttf.size_bytes);

        // 3. skera 子集化 + 自动 @font-face CSS
        let subset_woff2 = temp_dir.join("hello-subset.woff2");
        let subset_css = temp_dir.join("hello-subset.css");
        let sub_rep = subset_font(
            &src_str,
            &subset_woff2.to_string_lossy(),
            &FontSubsetOptions {
                texts: vec!["压缩归档导出工具箱0123456789".to_string()],
                presets: vec!["ascii".to_string()],
                css_output: Some(subset_css.to_string_lossy().into_owned()),
                family: Some("MiSansSubset".to_string()),
                font_display: "swap".to_string(),
                woff2_quality: 9,
                ..FontSubsetOptions::default()
            },
        )
        .expect("skera subset woff2 + css");
        assert!(sub_rep.kept_char_count >= 10);
        assert!(sub_rep.size_bytes < sub_rep.source_size_bytes);
        let css_written = fs::read_to_string(&subset_css).expect("read subset css");
        assert!(css_written.contains("@font-face"));
        assert!(css_written.contains("MiSansSubset"));
        assert!(css_written.contains("unicode-range:"));
        assert!(css_written.contains("format(\"woff2\")"));
        // 验证子集产物能被 skrifa 重新无损解析
        let sub_info = inspect_font(&subset_woff2.to_string_lossy()).expect("re-inspect subset");
        assert_eq!(sub_info.format, "woff2");
        assert_eq!(sub_info.char_count, sub_rep.kept_char_count);

        // 4. cn-font-split 同款智能分包（按 70KB 目标体积标定 + 多语言频序分桶 + 哈希命名 + 倒序 result.css）
        let split_dir = temp_dir.join("webfonts");
        let split_rep = split_font_web(
            &src_str,
            &split_dir.to_string_lossy(),
            &FontSplitOptions {
                target_chunk_kb: 30,
                format: "woff2".to_string(),
                family: Some("MiSansWeb".to_string()),
                woff2_quality: 6,
                ..FontSplitOptions::default()
            },
        )
        .expect("cn-style web font split");
        assert!(split_rep.chunk_count >= 2);
        assert!(Path::new(&split_rep.css_path).exists());
        let split_css = fs::read_to_string(&split_rep.css_path).expect("read result.css");
        assert!(split_css.contains("MiSansWeb"));
        assert_eq!(split_css.matches("@font-face").count(), split_rep.chunk_count);
        eprintln!(
            "split: {} chars -> {} chunks (est {} chars/chunk), total {} bytes (src {} bytes)",
            split_rep.source_char_count,
            split_rep.chunk_count,
            split_rep.estimated_chars_per_chunk,
            split_rep.total_chunk_bytes,
            split_rep.source_size_bytes
        );

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn size_model_and_unicode_range_behave_as_expected() {
        let model = SizeModel::fit(100, 32_000, 1_000, 285_000).expect("fit power-law");
        let bpc = model.bytes_per_char_at(1_000, 285_000, 30_000);
        assert!(bpc < 285.0 && bpc > 100.0);
        assert_eq!(
            format_unicode_range(&[0x4E00, 0x4E01, 0x4E02, 0x0041, 0x0043]),
            "U+0041, U+0043, U+4E00-4E02"
        );
    }
}
