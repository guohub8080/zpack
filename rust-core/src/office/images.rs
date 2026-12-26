//! 文档内嵌原图提取引擎（纯 Rust，零外置依赖、零重编码损耗）。
//!
//! 支持格式：
//! - **PDF（`.pdf`）**：支持 `--password` 加密文档，逐页递归扫描 `/Resources /XObject`（含多层 `/Subtype /Form` 嵌套），
//!   自动跳过 `/ImageMask` 蒙版并把 `/SMask` 透明通道合回主图；`/DCTDecode` 直接原字节导出 `.jpg`，
//!   `/JPXDecode` 原字节导出 `.jp2`，Flate/原始位图无损编码为 `.png`；
//! - **现代 Office OOXML（`.docx/.docm/.dotx/.xlsx/.xlsm/.pptx/.pptm/.ppsx/...`）**：直读 ZIP 内 `media/*` 原图字节；
//! - **OpenDocument（`.odt/.ods/.odp`）与 OFD（`.ofd`）**：直读 `Pictures/*` 或 `Res/*` 原图字节；
//! - **旧版二进制 Office（`.doc/.wps/.xls/.et/.ppt/.dps`）**：直接由内置纯 Rust `office_oxide` 引擎在内存中解析
//!   OfficeArt BLIP 图片流，无需落盘转成新版文档，自动为无头 `DIB` 补齐标准 14 字节 BMP 文件头；
//!   若 `.wps/.et/.dps` 实际是新版 ZIP 容器则自动走 ZIP 原图提取路径。
//!
//! 内置体积下限过滤（`--min-size` / `--min-kb`，过滤 1KB 装饰图标/噪声）与 SHA-256 原图去重（默认开启）。

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder as _};
use lopdf::{Dictionary, Document as PdfDocument, Object, ObjectId, Stream};
use office_oxide::cfb::blip::{BlipFormat, BlipImage};
use office_oxide::doc::DocDocument;
use office_oxide::ppt::PptDocument;
use office_oxide::xls::XlsDocument;
use sha2::{Digest, Sha256};
use zip::ZipArchive;

use super::Log;
use super::staged::StagedOutput;
use crate::contract::json::Json;

/// ZIP 容器魔数 `PK\x03\x04`
const ZIP_MAGIC: [u8; 4] = [0x50, 0x4B, 0x03, 0x04];
/// OLE2 复合文档魔数
const OLE2_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
/// 单张内嵌图读取上限（128 MiB，防御 ZIP 炸弹）
const MAX_SINGLE_IMAGE_BYTES: u64 = 128 * 1024 * 1024;
/// 已知允许从 ZIP 包媒体目录提取的图片扩展名（排除音频/视频/XML 附件）
const IMAGE_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "gif", "bmp", "tif", "tiff", "svg", "emf", "wmf", "ico",
    "avif", "heic", "heif", "jp2", "jpx", "jb2", "wdp", "jxr", "pict", "pct",
];

/// 文档原图提取选项
#[derive(Debug, Clone, Default)]
pub struct ExtractImagesOptions {
    /// 最小提取体积（字节），小于该值的图标/噪声直接跳过；`0` 表示不过滤
    pub min_size_bytes: u64,
    /// `true` 时保留完全相同字节的重复图片；默认 `false` 按 SHA-256 去重
    pub keep_duplicates: bool,
    /// 加密 PDF 的打开密码（非加密文档留空）
    pub password: String,
}

/// 单张提取结果明细
#[derive(Debug, Clone)]
pub struct ExtractedImageItem {
    pub path: String,
    pub file: String,
    pub format: String,
    pub size_bytes: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub page: Option<usize>,
}

impl ExtractedImageItem {
    fn to_json(&self) -> Json {
        let mut fields = vec![
            ("path", Json::str(&self.path)),
            ("file", Json::str(&self.file)),
            ("format", Json::str(&self.format)),
            ("size_bytes", Json::Int(self.size_bytes as i64)),
        ];
        if let Some(width) = self.width {
            fields.push(("width", Json::Int(i64::from(width))));
        }
        if let Some(height) = self.height {
            fields.push(("height", Json::Int(i64::from(height))));
        }
        if let Some(page) = self.page {
            fields.push(("page", Json::Int(page as i64)));
        }
        Json::object(fields)
    }
}

/// 文档原图提取总报告
#[derive(Debug, Clone)]
pub struct ExtractImagesReport {
    pub input: String,
    pub output_dir: String,
    pub source_format: String,
    pub min_size_bytes: u64,
    pub total_found: usize,
    pub extracted_count: usize,
    pub skipped_small_count: usize,
    pub skipped_duplicate_count: usize,
    pub total_size_bytes: u64,
    pub files: Vec<ExtractedImageItem>,
}

impl ExtractImagesReport {
    pub fn to_json(&self) -> Json {
        Json::object(vec![
            ("input", Json::str(&self.input)),
            ("output_dir", Json::str(&self.output_dir)),
            ("source_format", Json::str(&self.source_format)),
            ("min_size_bytes", Json::Int(self.min_size_bytes as i64)),
            ("total_found", Json::Int(self.total_found as i64)),
            ("extracted_count", Json::Int(self.extracted_count as i64)),
            (
                "skipped_small_count",
                Json::Int(self.skipped_small_count as i64),
            ),
            (
                "skipped_duplicate_count",
                Json::Int(self.skipped_duplicate_count as i64),
            ),
            ("total_size_bytes", Json::Int(self.total_size_bytes as i64)),
            (
                "files",
                Json::Array(self.files.iter().map(ExtractedImageItem::to_json).collect()),
            ),
        ])
    }
}

/// 解析体积字符串（如 `5KB`、`10K`、`1.5MB`、`2048B`、`4096`），返回字节数
pub fn parse_size_bytes(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(0);
    }
    let upper = trimmed.to_ascii_uppercase();
    let (num_part, multiplier): (&str, f64) = if let Some(prefix) = upper.strip_suffix("MIB") {
        (prefix, 1024.0 * 1024.0)
    } else if let Some(prefix) = upper.strip_suffix("MB") {
        (prefix, 1024.0 * 1024.0)
    } else if let Some(prefix) = upper.strip_suffix('M') {
        (prefix, 1024.0 * 1024.0)
    } else if let Some(prefix) = upper.strip_suffix("KIB") {
        (prefix, 1024.0)
    } else if let Some(prefix) = upper.strip_suffix("KB") {
        (prefix, 1024.0)
    } else if let Some(prefix) = upper.strip_suffix('K') {
        (prefix, 1024.0)
    } else if let Some(prefix) = upper.strip_suffix('B') {
        (prefix, 1.0)
    } else {
        (upper.as_str(), 1.0)
    };

    let value: f64 = num_part
        .trim()
        .parse()
        .map_err(|_| format!("无效的体积阈值 '{raw}'（示例: 5KB / 10K / 1MB / 4096）"))?;
    if !value.is_finite() || value < 0.0 {
        return Err(format!("体积阈值不能为负数: {raw}"));
    }
    Ok((value * multiplier).round() as u64)
}

/// 待过滤落盘的原始图片条目
struct RawImageCandidate {
    suggested_stem: String,
    ext: String,
    bytes: Vec<u8>,
    width: Option<u32>,
    height: Option<u32>,
    page: Option<usize>,
}

/// 从 PDF 或 Office（含新版 OOXML、ODF、OFD、旧版 DOC/WPS/XLS/ET/PPT/DPS）提取内嵌原图到目录
pub fn extract_document_images(
    input: &str,
    output_dir: &str,
    options: &ExtractImagesOptions,
    log: Log<'_>,
) -> Result<ExtractImagesReport, String> {
    let meta = fs::metadata(input).map_err(|err| format!("读取文档失败 '{input}': {err}"))?;
    if !meta.is_file() {
        return Err(format!("输入路径不是有效文件: {input}"));
    }

    let ext_lower = Path::new(input)
        .extension()
        .and_then(|val| val.to_str())
        .map(|val| val.to_ascii_lowercase())
        .unwrap_or_default();

    let header = read_file_header(input)?;
    let (source_format, candidates) = if ext_lower == "pdf" || header.starts_with(b"%PDF-") {
        log("正在扫描 PDF 页面内嵌图像对象…".to_string());
        let list = extract_from_pdf(input, &options.password, log)?;
        ("pdf".to_string(), list)
    } else if is_zip_document_ext(&ext_lower) {
        log(format!("正在从 .{} 压缩包读取内嵌原图…", ext_lower));
        let list = extract_from_zip_package(input, &ext_lower)?;
        (ext_lower, list)
    } else if is_legacy_office_ext(&ext_lower) {
        if header.starts_with(&ZIP_MAGIC) {
            log(format!("检测到新版 ZIP 容器 (.{})，直接提取媒体原图…", ext_lower));
            let list = extract_from_zip_package(input, &ext_lower)?;
            (ext_lower, list)
        } else if header.starts_with(&OLE2_MAGIC) {
            log(format!(
                "正在用内置 office_oxide 引擎直读旧版 .{} 图片流…",
                ext_lower
            ));
            let list = extract_from_legacy_office(input, &ext_lower)?;
            (ext_lower, list)
        } else {
            return Err(format!(
                "无法识别的旧版 Office 文档头（非 OLE2/ZIP 容器）: {input}"
            ));
        }
    } else {
        return Err(format!(
            "暂不支持从 '.{ext_lower}' 提取内嵌图片（支持 PDF / DOCX / XLSX / PPTX / ODT / ODS / ODP / OFD 及旧版 DOC / WPS / XLS / ET / PPT / DPS）"
        ));
    };

    let total_found = candidates.len();
    let mut seen_hashes: BTreeSet<[u8; 32]> = BTreeSet::new();
    let mut skipped_small_count = 0usize;
    let mut skipped_duplicate_count = 0usize;
    let mut accepted: Vec<RawImageCandidate> = Vec::new();

    for candidate in candidates {
        let size = candidate.bytes.len() as u64;
        if size < options.min_size_bytes {
            skipped_small_count += 1;
            continue;
        }
        if !options.keep_duplicates {
            let hash: [u8; 32] = Sha256::digest(&candidate.bytes).into();
            if !seen_hashes.insert(hash) {
                skipped_duplicate_count += 1;
                continue;
            }
        }
        accepted.push(candidate);
    }

    let mut files: Vec<ExtractedImageItem> = Vec::with_capacity(accepted.len());
    let mut total_size_bytes = 0u64;

    if !accepted.is_empty() {
        let out_dir_path = PathBuf::from(output_dir);
        fs::create_dir_all(&out_dir_path)
            .map_err(|err| format!("创建图片输出目录失败: {err}"))?;

        let mut used_names: BTreeMap<String, usize> = BTreeMap::new();
        for (idx, item) in accepted.into_iter().enumerate() {
            let clean_stem = sanitize_stem(&item.suggested_stem)
                .unwrap_or_else(|| format!("image_{:03}", idx + 1));
            let clean_ext = if item.ext.is_empty() {
                detect_image_ext_from_bytes(&item.bytes)
                    .unwrap_or("bin")
                    .to_string()
            } else {
                item.ext.to_ascii_lowercase()
            };
            let base_key = format!("{clean_stem}.{clean_ext}").to_ascii_lowercase();
            let count = used_names.entry(base_key).or_insert(0);
            *count += 1;
            let file_name = if *count == 1 {
                format!("{clean_stem}.{clean_ext}")
            } else {
                format!("{clean_stem}-{}.{clean_ext}", *count)
            };

            let target_path = out_dir_path.join(&file_name);
            let target_str = target_path.to_string_lossy().into_owned();
            let staged = StagedOutput::new(&target_str);
            fs::write(staged.temp_path(), &item.bytes)
                .map_err(|err| format!("写入图片文件失败 '{file_name}': {err}"))?;
            staged.commit()?;

            let (width, height) = match (item.width, item.height) {
                (Some(w), Some(h)) => (Some(w), Some(h)),
                _ => probe_image_dimensions(&item.bytes),
            };
            let size_bytes = item.bytes.len() as u64;
            total_size_bytes += size_bytes;

            files.push(ExtractedImageItem {
                path: target_str,
                file: file_name,
                format: clean_ext,
                size_bytes,
                width,
                height,
                page: item.page,
            });
        }
    }

    log(format!(
        "提取完成：共发现 {} 张，导出 {} 张（过滤过小 {} 张，去重 {} 张）",
        total_found,
        files.len(),
        skipped_small_count,
        skipped_duplicate_count
    ));

    Ok(ExtractImagesReport {
        input: input.to_string(),
        output_dir: output_dir.to_string(),
        source_format,
        min_size_bytes: options.min_size_bytes,
        total_found,
        extracted_count: files.len(),
        skipped_small_count,
        skipped_duplicate_count,
        total_size_bytes,
        files,
    })
}

// ── PDF 内嵌原图提取 ──

fn extract_from_pdf(
    input: &str,
    password: &str,
    log: Log<'_>,
) -> Result<Vec<RawImageCandidate>, String> {
    let document = crate::pdf::load(input, password).map_err(|err| err.to_string())?;
    let pages = document.get_pages();
    if pages.is_empty() {
        return Ok(Vec::new());
    }

    let mut visited_ids: BTreeSet<ObjectId> = BTreeSet::new();
    let mut smask_ids: BTreeSet<ObjectId> = BTreeSet::new();
    let mut collected_refs: Vec<(usize, ObjectId)> = Vec::new();

    // 第一遍按页序收集全部内嵌 Image XObject 及它们引用的 SMask 对象 ID
    for (&page_num, &page_id) in &pages {
        let Ok(page_dict) = document.get_object(page_id).and_then(Object::as_dict) else {
            continue;
        };
        collect_pdf_images_in_dict(
            &document,
            page_dict,
            page_num as usize,
            0,
            &mut visited_ids,
            &mut smask_ids,
            &mut collected_refs,
        );
    }

    let mut page_counters: BTreeMap<usize, usize> = BTreeMap::new();
    let mut results = Vec::new();

    for (page_num, stream_id) in collected_refs {
        // 单独作为其他图片 Alpha 遮罩的 SMask 流不再单独导出为黑白图
        if smask_ids.contains(&stream_id) {
            continue;
        }
        let Ok(Object::Stream(stream)) = document.get_object(stream_id) else {
            continue;
        };
        if is_pdf_image_mask(stream) {
            continue;
        }
        let Some((ext, bytes, width, height)) = extract_pdf_stream_original(&document, stream) else {
            continue;
        };
        let seq = page_counters.entry(page_num).or_insert(0);
        *seq += 1;
        results.push(RawImageCandidate {
            suggested_stem: format!("p{:03}_img{:02}", page_num, *seq),
            ext: ext.to_string(),
            bytes,
            width: Some(width),
            height: Some(height),
            page: Some(page_num),
        });
    }

    log(format!(
        "PDF 共 {} 页，扫描到 {} 张内嵌图像",
        pages.len(),
        results.len()
    ));
    Ok(results)
}

fn collect_pdf_images_in_dict(
    document: &PdfDocument,
    owner_dict: &Dictionary,
    page_num: usize,
    depth: usize,
    visited_ids: &mut BTreeSet<ObjectId>,
    smask_ids: &mut BTreeSet<ObjectId>,
    out: &mut Vec<(usize, ObjectId)>,
) {
    if depth > 6 {
        return;
    }
    let Ok(res_obj) = owner_dict.get(b"Resources") else {
        return;
    };
    let Ok(res_dict) = (match res_obj {
        Object::Reference(id) => document.get_object(*id).and_then(Object::as_dict),
        Object::Dictionary(dict) => Ok(dict),
        _ => return,
    }) else {
        return;
    };
    let Ok(xobj_entry) = res_dict.get(b"XObject") else {
        return;
    };
    let Ok(xobj_dict) = (match xobj_entry {
        Object::Reference(id) => document.get_object(*id).and_then(Object::as_dict),
        Object::Dictionary(dict) => Ok(dict),
        _ => return,
    }) else {
        return;
    };

    for (_, obj) in xobj_dict.iter() {
        let Object::Reference(stream_id) = obj else {
            continue;
        };
        let Ok(Object::Stream(stream)) = document.get_object(*stream_id) else {
            continue;
        };
        let subtype = stream
            .dict
            .get(b"Subtype")
            .and_then(Object::as_name)
            .ok();
        if subtype == Some(b"Form".as_slice()) {
            collect_pdf_images_in_dict(
                document,
                &stream.dict,
                page_num,
                depth + 1,
                visited_ids,
                smask_ids,
                out,
            );
            continue;
        }
        if subtype != Some(b"Image".as_slice()) {
            continue;
        }
        if let Ok(Object::Reference(smask_ref)) = stream.dict.get(b"SMask") {
            smask_ids.insert(*smask_ref);
        }
        if visited_ids.insert(*stream_id) {
            out.push((page_num, *stream_id));
        }
    }
}

fn is_pdf_image_mask(stream: &Stream) -> bool {
    stream
        .dict
        .get(b"ImageMask")
        .and_then(Object::as_bool)
        .unwrap_or(false)
}

fn collect_pdf_filters(stream: &Stream) -> Vec<Vec<u8>> {
    match stream.dict.get(b"Filter") {
        Ok(Object::Name(name)) => vec![name.clone()],
        Ok(Object::Array(items)) => items
            .iter()
            .filter_map(|item| item.as_name().ok().map(|name| name.to_vec()))
            .collect(),
        _ => Vec::new(),
    }
}

/// 将单条 PDF Image XObject 还原为原图字节：JPEG/JP2 原字节直出，无损像素流带 SMask 编码为 PNG
fn extract_pdf_stream_original(
    document: &PdfDocument,
    stream: &Stream,
) -> Option<(&'static str, Vec<u8>, u32, u32)> {
    let width = u32::try_from(stream.dict.get(b"Width").and_then(Object::as_i64).ok()?).ok()?;
    let height = u32::try_from(stream.dict.get(b"Height").and_then(Object::as_i64).ok()?).ok()?;
    if width == 0 || height == 0 {
        return None;
    }

    let filters = collect_pdf_filters(stream);
    let smask_alpha = extract_pdf_smask_alpha(document, stream, width, height);

    // 1. 纯 JPEG 原字节直出（若无 SMask，零重编零损耗；若有 SMask，合成带透明通道 PNG）
    if filters.len() == 1 && filters[0].as_slice() == b"DCTDecode" {
        if let Some(alpha) = smask_alpha {
            if let Ok(decoded) =
                image::load_from_memory_with_format(&stream.content, image::ImageFormat::Jpeg)
            {
                let mut rgba = decoded.into_rgba8();
                apply_alpha_plane(&mut rgba, &alpha);
                if let Some(png) = encode_rgba_png(&rgba) {
                    return Some(("png", png, width, height));
                }
            }
        }
        return Some(("jpg", stream.content.clone(), width, height));
    }

    // 2. 组合滤镜 [/FlateDecode /DCTDecode]：剥去外层 Flate 后直接保留原始 JPEG 字节
    if filters.len() >= 2 && filters.last().map(|name| name.as_slice()) == Some(b"DCTDecode") {
        let mut cloned = stream.clone();
        cloned.dict.set(
            b"Filter",
            Object::Array(
                filters[..filters.len() - 1]
                    .iter()
                    .map(|name| Object::Name(name.clone()))
                    .collect(),
            ),
        );
        if let Ok(inner_jpeg) = cloned.decompressed_content() {
            if let Some(alpha) = smask_alpha {
                if let Ok(decoded) =
                    image::load_from_memory_with_format(&inner_jpeg, image::ImageFormat::Jpeg)
                {
                    let mut rgba = decoded.into_rgba8();
                    apply_alpha_plane(&mut rgba, &alpha);
                    if let Some(png) = encode_rgba_png(&rgba) {
                        return Some(("png", png, width, height));
                    }
                }
            }
            return Some(("jpg", inner_jpeg, width, height));
        }
    }

    // 3. JPEG 2000 原字节直出
    if filters.len() == 1 && filters[0].as_slice() == b"JPXDecode" {
        return Some(("jp2", stream.content.clone(), width, height));
    }

    // 4. Flate / 未压缩原始像素流：解码为 RGB/RGBA/Gray 并无损编码为 PNG
    let raw = if filters.is_empty() {
        stream.content.clone()
    } else {
        stream.decompressed_content().ok()?
    };

    let pixels = (width as usize).checked_mul(height as usize)?;
    let bpc = stream
        .dict
        .get(b"BitsPerComponent")
        .and_then(Object::as_i64)
        .unwrap_or(8);

    // 调色板索引图（/ColorSpace [/Indexed /DeviceRGB N <palette>]）
    if let Some(mut rgba) = decode_pdf_indexed_rgba(document, stream, &raw, width, height, bpc) {
        if let Some(alpha) = smask_alpha {
            apply_alpha_plane(&mut rgba, &alpha);
        }
        return encode_rgba_png(&rgba).map(|png| ("png", png, width, height));
    }

    let mut rgba_opt: Option<image::RgbaImage> = None;
    if raw.len() == pixels * 3 {
        let mut buf = Vec::with_capacity(pixels * 4);
        for chunk in raw.as_chunks::<3>().0 {
            buf.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
        }
        rgba_opt = image::RgbaImage::from_raw(width, height, buf);
    } else if raw.len() == pixels * 4 {
        let mut buf = Vec::with_capacity(pixels * 4);
        for chunk in raw.as_chunks::<4>().0 {
            let cyan = f32::from(chunk[0]) / 255.0;
            let magenta = f32::from(chunk[1]) / 255.0;
            let yellow = f32::from(chunk[2]) / 255.0;
            let black = f32::from(chunk[3]) / 255.0;
            let red = (255.0 * (1.0 - cyan) * (1.0 - black)).round().clamp(0.0, 255.0) as u8;
            let green = (255.0 * (1.0 - magenta) * (1.0 - black))
                .round()
                .clamp(0.0, 255.0) as u8;
            let blue = (255.0 * (1.0 - yellow) * (1.0 - black))
                .round()
                .clamp(0.0, 255.0) as u8;
            buf.extend_from_slice(&[red, green, blue, 255]);
        }
        rgba_opt = image::RgbaImage::from_raw(width, height, buf);
    } else if raw.len() == pixels {
        let mut buf = Vec::with_capacity(pixels * 4);
        for &gray in &raw {
            buf.extend_from_slice(&[gray, gray, gray, 255]);
        }
        rgba_opt = image::RgbaImage::from_raw(width, height, buf);
    } else if bpc == 1 {
        let row_bytes = (width as usize).div_ceil(8);
        if raw.len() == row_bytes.saturating_mul(height as usize) {
            let mut buf = Vec::with_capacity(pixels * 4);
            for row_idx in 0..(height as usize) {
                let row_slice = &raw[row_idx * row_bytes..(row_idx + 1) * row_bytes];
                for col_idx in 0..(width as usize) {
                    let bit = (row_slice[col_idx / 8] >> (7 - (col_idx % 8))) & 1;
                    let lum = if bit == 1 { 255u8 } else { 0u8 };
                    buf.extend_from_slice(&[lum, lum, lum, 255]);
                }
            }
            rgba_opt = image::RgbaImage::from_raw(width, height, buf);
        }
    }

    if let Some(mut rgba) = rgba_opt {
        if let Some(alpha) = smask_alpha {
            apply_alpha_plane(&mut rgba, &alpha);
            return encode_rgba_png(&rgba).map(|png| ("png", png, width, height));
        }
        // 若无透明通道且原为纯 RGB，编码紧凑 RGB8 PNG 避免额外 A 通道膨胀
        if raw.len() == pixels * 3 {
            return encode_rgb_png(&raw, width, height).map(|png| ("png", png, width, height));
        }
        return encode_rgba_png(&rgba).map(|png| ("png", png, width, height));
    }

    None
}

fn extract_pdf_smask_alpha(
    document: &PdfDocument,
    stream: &Stream,
    expected_w: u32,
    expected_h: u32,
) -> Option<Vec<u8>> {
    let Object::Reference(smask_id) = stream.dict.get(b"SMask").ok()? else {
        return None;
    };
    let Object::Stream(smask_stream) = document.get_object(*smask_id).ok()? else {
        return None;
    };
    let sw = u32::try_from(smask_stream.dict.get(b"Width").and_then(Object::as_i64).ok()?).ok()?;
    let sh = u32::try_from(smask_stream.dict.get(b"Height").and_then(Object::as_i64).ok()?).ok()?;
    if sw != expected_w || sh != expected_h {
        return None;
    }
    let filters = collect_pdf_filters(smask_stream);
    let data = if filters.is_empty() {
        smask_stream.content.clone()
    } else {
        smask_stream.decompressed_content().ok()?
    };
    let pixels = (expected_w as usize).checked_mul(expected_h as usize)?;
    if data.len() == pixels {
        Some(data)
    } else {
        None
    }
}

fn decode_pdf_indexed_rgba(
    document: &PdfDocument,
    stream: &Stream,
    raw: &[u8],
    width: u32,
    height: u32,
    bpc: i64,
) -> Option<image::RgbaImage> {
    if bpc != 8 {
        return None;
    }
    let cs_obj = stream.dict.get(b"ColorSpace").ok()?;
    let cs_arr = match cs_obj {
        Object::Array(arr) => arr,
        Object::Reference(id) => document.get_object(*id).and_then(Object::as_array).ok()?,
        _ => return None,
    };
    if cs_arr.len() < 4 || cs_arr[0].as_name().ok() != Some(b"Indexed".as_slice()) {
        return None;
    }
    let palette_bytes: Vec<u8> = match &cs_arr[3] {
        Object::String(bytes, _) => bytes.clone(),
        Object::Reference(id) => match document.get_object(*id).ok()? {
            Object::Stream(pal_stream) => pal_stream
                .decompressed_content()
                .unwrap_or_else(|_| pal_stream.content.clone()),
            Object::String(bytes, _) => bytes.clone(),
            _ => return None,
        },
        _ => return None,
    };
    let pixels = (width as usize).checked_mul(height as usize)?;
    if raw.len() != pixels || palette_bytes.len() < 3 {
        return None;
    }
    let mut buf = Vec::with_capacity(pixels * 4);
    for &idx in raw {
        let base = (idx as usize) * 3;
        if base + 2 < palette_bytes.len() {
            buf.extend_from_slice(&[
                palette_bytes[base],
                palette_bytes[base + 1],
                palette_bytes[base + 2],
                255,
            ]);
        } else {
            buf.extend_from_slice(&[0, 0, 0, 255]);
        }
    }
    image::RgbaImage::from_raw(width, height, buf)
}

fn apply_alpha_plane(rgba: &mut image::RgbaImage, alpha: &[u8]) {
    for (pixel, &alpha_val) in rgba.pixels_mut().zip(alpha.iter()) {
        pixel[3] = alpha_val;
    }
}

fn encode_rgba_png(rgba: &image::RgbaImage) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    let encoder = PngEncoder::new_with_quality(&mut buf, CompressionType::Default, FilterType::Adaptive);
    encoder
        .write_image(rgba.as_raw(), rgba.width(), rgba.height(), ExtendedColorType::Rgba8)
        .ok()?;
    Some(buf)
}

fn encode_rgb_png(rgb: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    let encoder = PngEncoder::new_with_quality(&mut buf, CompressionType::Default, FilterType::Adaptive);
    encoder
        .write_image(rgb, width, height, ExtendedColorType::Rgb8)
        .ok()?;
    Some(buf)
}

// ── OOXML / ODF / OFD（ZIP 容器原图直提）──

fn extract_from_zip_package(
    input: &str,
    ext_lower: &str,
) -> Result<Vec<RawImageCandidate>, String> {
    let file = File::open(input).map_err(|err| format!("打开文档压缩包失败: {err}"))?;
    let mut archive =
        ZipArchive::new(file).map_err(|err| format!("文档不是合法的 ZIP/OOXML 容器: {err}"))?;

    let mut entry_names: Vec<String> = (0..archive.len())
        .filter_map(|idx| {
            archive
                .by_index(idx)
                .ok()
                .and_then(|entry| entry.name().ok().map(|name| name.into_owned()))
        })
        .collect();
    entry_names.sort();

    let mut results = Vec::new();
    for name in entry_names {
        let lower = name.replace('\\', "/").to_ascii_lowercase();
        if lower.ends_with('/') {
            continue;
        }
        let in_media_zone = match ext_lower {
            "odt" | "ods" | "odp" => lower.starts_with("pictures/"),
            "ofd" => lower.contains("/res/") || lower.starts_with("res/"),
            _ => {
                lower.starts_with("word/media/")
                    || lower.starts_with("xl/media/")
                    || lower.starts_with("ppt/media/")
                    || lower.starts_with("media/")
                    || lower.starts_with("pictures/")
            }
        };
        if !in_media_zone {
            continue;
        }

        let leaf_name = name.rsplit(['/', '\\']).next().unwrap_or(&name);
        let entry_ext = Path::new(leaf_name)
            .extension()
            .and_then(|val| val.to_str())
            .map(|val| val.to_ascii_lowercase())
            .unwrap_or_default();

        let Ok(mut entry) = archive.by_name(&name) else {
            continue;
        };
        if entry.size() > MAX_SINGLE_IMAGE_BYTES {
            continue;
        }
        let mut bytes = Vec::with_capacity(entry.size() as usize);
        if entry.read_to_end(&mut bytes).is_err() || bytes.is_empty() {
            continue;
        }

        let resolved_ext = if IMAGE_EXTENSIONS.contains(&entry_ext.as_str()) {
            entry_ext
        } else if let Some(sniffed) = detect_image_ext_from_bytes(&bytes) {
            sniffed.to_string()
        } else {
            // 非图片媒体（例如 PPTX 内嵌的 mp3/mp4/xml/bin）跳过
            continue;
        };

        let stem = Path::new(leaf_name)
            .file_stem()
            .and_then(|val| val.to_str())
            .unwrap_or("image")
            .to_string();

        results.push(RawImageCandidate {
            suggested_stem: stem,
            ext: resolved_ext,
            bytes,
            width: None,
            height: None,
            page: None,
        });
    }

    Ok(results)
}

// ── 旧版二进制 Office（.doc / .wps / .xls / .et / .ppt / .dps，直调内置 office_oxide 内存提图）──

fn extract_from_legacy_office(
    input: &str,
    ext_lower: &str,
) -> Result<Vec<RawImageCandidate>, String> {
    let blips: Vec<BlipImage> = match ext_lower {
        "doc" | "wps" => extract_blips_doc(input)
            .or_else(|_| extract_blips_ppt(input))
            .or_else(|_| extract_blips_xls(input))?,
        "ppt" | "dps" => extract_blips_ppt(input)
            .or_else(|_| extract_blips_doc(input))
            .or_else(|_| extract_blips_xls(input))?,
        "xls" | "et" => extract_blips_xls(input)
            .or_else(|_| extract_blips_doc(input))
            .or_else(|_| extract_blips_ppt(input))?,
        _ => return Err(format!("不支持的旧版 Office 扩展名: .{ext_lower}")),
    };

    let mut results = Vec::with_capacity(blips.len());
    for (idx, blip) in blips.into_iter().enumerate() {
        if !blip.format.is_image() || blip.data.is_empty() {
            continue;
        }
        let (ext, bytes) = normalize_blip_bytes(blip.format, blip.data);
        results.push(RawImageCandidate {
            suggested_stem: format!("img{:03}", idx + 1),
            ext,
            bytes,
            width: None,
            height: None,
            page: None,
        });
    }
    Ok(results)
}

fn extract_blips_doc(input: &str) -> Result<Vec<BlipImage>, String> {
    let doc = DocDocument::open(input)
        .map_err(|err| format!("内置引擎解析旧版 Word 文档失败（文档可能带密码或损坏）: {err}"))?;
    Ok(doc.images().to_vec())
}

fn extract_blips_ppt(input: &str) -> Result<Vec<BlipImage>, String> {
    let ppt = PptDocument::open(input)
        .map_err(|err| format!("内置引擎解析旧版 PPT 文档失败（文档可能带密码或损坏）: {err}"))?;
    Ok(ppt.images().to_vec())
}

fn extract_blips_xls(input: &str) -> Result<Vec<BlipImage>, String> {
    let xls = XlsDocument::open(input)
        .map_err(|err| format!("内置引擎解析旧版 Excel 文档失败（文档可能带密码或损坏）: {err}"))?;
    Ok(xls.images().to_vec())
}

/// 将旧版 Office BLIP 数据规整为可直接打开的标准图片文件（为无文件头的 DIB 补齐 14 字节 BMP 头）
fn normalize_blip_bytes(format: BlipFormat, data: Vec<u8>) -> (String, Vec<u8>) {
    if format == BlipFormat::Dib && !data.starts_with(b"BM") && data.len() >= 40 {
        let dib_header_size = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
        let bit_count = u16::from_le_bytes([data[14], data[15]]);
        let compression = u32::from_le_bytes([data[16], data[17], data[18], data[19]]);
        let clr_used = u32::from_le_bytes([data[32], data[33], data[34], data[35]]) as usize;
        let palette_entries = if clr_used > 0 {
            clr_used
        } else if bit_count <= 8 {
            1usize << bit_count
        } else {
            0
        };
        let mask_bytes = if dib_header_size == 40 && compression == 3 {
            12
        } else {
            0
        };
        let pixel_offset = 14 + dib_header_size + palette_entries * 4 + mask_bytes;
        let total_size = 14 + data.len();

        let mut bmp = Vec::with_capacity(total_size);
        bmp.extend_from_slice(b"BM");
        bmp.extend_from_slice(&(total_size as u32).to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&(pixel_offset.min(total_size) as u32).to_le_bytes());
        bmp.extend_from_slice(&data);
        return ("bmp".to_string(), bmp);
    }

    let ext = match format {
        BlipFormat::Jpeg => "jpg",
        BlipFormat::Png => "png",
        BlipFormat::Dib => "bmp",
        BlipFormat::Tiff => "tif",
        BlipFormat::Emf => "emf",
        BlipFormat::Wmf => "wmf",
        BlipFormat::Pict => "pict",
        BlipFormat::Unknown(_) => detect_image_ext_from_bytes(&data).unwrap_or("bin"),
    };
    (ext.to_string(), data)
}

// ── 通用辅助 ──

fn is_zip_document_ext(ext: &str) -> bool {
    matches!(
        ext,
        "docx"
            | "docm"
            | "dotx"
            | "dotm"
            | "xlsx"
            | "xlsm"
            | "xltx"
            | "xltm"
            | "pptx"
            | "pptm"
            | "ppsx"
            | "ppsm"
            | "potx"
            | "potm"
            | "odt"
            | "ods"
            | "odp"
            | "ofd"
    )
}

fn is_legacy_office_ext(ext: &str) -> bool {
    matches!(ext, "doc" | "wps" | "xls" | "et" | "ppt" | "dps")
}

fn read_file_header(input: &str) -> Result<Vec<u8>, String> {
    let mut file = File::open(input).map_err(|err| format!("打开文档失败: {err}"))?;
    let mut header = vec![0u8; 16];
    let count = file
        .read(&mut header)
        .map_err(|err| format!("读取文档头失败: {err}"))?;
    header.truncate(count);
    Ok(header)
}

fn detect_image_ext_from_bytes(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("jpg");
    }
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some("png");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("gif");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("webp");
    }
    if bytes.starts_with(b"BM") {
        return Some("bmp");
    }
    if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        return Some("tif");
    }
    if bytes.starts_with(&[0x00, 0x00, 0x00, 0x0C, 0x6A, 0x50, 0x20, 0x20]) {
        return Some("jp2");
    }
    let head = std::str::from_utf8(&bytes[..bytes.len().min(256)]).unwrap_or("");
    if head.contains("<svg") {
        return Some("svg");
    }
    None
}

fn probe_image_dimensions(bytes: &[u8]) -> (Option<u32>, Option<u32>) {
    image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()
        .and_then(|reader| reader.into_dimensions().ok())
        .map_or((None, None), |(w, h)| (Some(w), Some(h)))
}

fn sanitize_stem(raw: &str) -> Option<String> {
    let mut clean = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if matches!(
            ch,
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0'
        ) {
            clean.push('_');
        } else if !ch.is_control() {
            clean.push(ch);
        }
    }
    let trimmed = clean.trim().trim_matches('.');
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    #[test]
    fn parses_human_size_thresholds() {
        assert_eq!(parse_size_bytes("0").unwrap(), 0);
        assert_eq!(parse_size_bytes("512").unwrap(), 512);
        assert_eq!(parse_size_bytes("5KB").unwrap(), 5 * 1024);
        assert_eq!(parse_size_bytes("10k").unwrap(), 10 * 1024);
        assert_eq!(parse_size_bytes("1.5MB").unwrap(), 1_572_864);
        assert!(parse_size_bytes("-5KB").is_err());
        assert!(parse_size_bytes("abc").is_err());
    }

    #[test]
    fn extracts_ooxml_images_with_min_size_and_dedup() {
        let temp_dir =
            std::env::temp_dir().join(format!("zpack-office-images-docx-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();

        let docx_path = temp_dir.join("sample.docx");
        let out_dir = temp_dir.join("imgs");

        // 造一个最小有效 PNG（< 200 字节噪声）与一张 > 4KB 的真实 JPEG（重复放两份检验去重）
        let tiny_img = image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 0, 0, 255]));
        let tiny_png = encode_rgba_png(&tiny_img).unwrap();
        assert!(tiny_png.len() < 1024);

        let large_img = image::RgbImage::from_fn(240, 180, |x, y| {
            image::Rgb([(x % 255) as u8, (y % 255) as u8, ((x + y) % 255) as u8])
        });
        let mut large_jpg = Vec::new();
        image::DynamicImage::ImageRgb8(large_img)
            .write_to(&mut Cursor::new(&mut large_jpg), image::ImageFormat::Jpeg)
            .unwrap();
        assert!(large_jpg.len() > 2048);

        {
            let file = File::create(&docx_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("word/document.xml", opts).unwrap();
            zip.write_all(b"<w:document/>").unwrap();
            zip.start_file("word/media/tiny_icon.png", opts).unwrap();
            zip.write_all(&tiny_png).unwrap();
            zip.start_file("word/media/photo1.jpg", opts).unwrap();
            zip.write_all(&large_jpg).unwrap();
            zip.start_file("word/media/photo1_dup.jpg", opts).unwrap();
            zip.write_all(&large_jpg).unwrap();
            zip.start_file("word/media/audio.mp3", opts).unwrap();
            zip.write_all(b"ID3notanimage").unwrap();
            zip.finish().unwrap();
        }

        let report = extract_document_images(
            &docx_path.to_string_lossy(),
            &out_dir.to_string_lossy(),
            &ExtractImagesOptions {
                min_size_bytes: 2048,
                keep_duplicates: false,
                password: String::new(),
            },
            &|_| {},
        )
        .expect("extract docx images");

        assert_eq!(report.total_found, 3);
        assert_eq!(report.extracted_count, 1);
        assert_eq!(report.skipped_small_count, 1);
        assert_eq!(report.skipped_duplicate_count, 1);
        assert_eq!(report.files[0].file, "photo1.jpg");
        assert_eq!(report.files[0].width, Some(240));
        assert_eq!(report.files[0].height, Some(180));
        let extracted_bytes = fs::read(&report.files[0].path).unwrap();
        assert_eq!(extracted_bytes, large_jpg, "OOXML 原图必须逐字节无损");

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn extracts_pdf_embedded_jpeg_verbatim_and_filters_small() {
        let temp_dir =
            std::env::temp_dir().join(format!("zpack-office-images-pdf-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();

        let src_jpg = temp_dir.join("photo.jpg");
        let pdf_path = temp_dir.join("album.pdf");
        let out_dir = temp_dir.join("pdf_imgs");

        let img = image::RgbImage::from_fn(320, 200, |x, y| {
            image::Rgb([((x * 3) % 255) as u8, ((y * 5) % 255) as u8, 128])
        });
        img.save_with_format(&src_jpg, image::ImageFormat::Jpeg)
            .unwrap();

        crate::pdf::extras::from_images(
            &[src_jpg.to_string_lossy().into_owned()],
            &pdf_path.to_string_lossy(),
            "auto",
            0.0,
            90,
            &|_| {},
        )
        .expect("build image pdf");

        let report = extract_document_images(
            &pdf_path.to_string_lossy(),
            &out_dir.to_string_lossy(),
            &ExtractImagesOptions {
                min_size_bytes: 1024,
                keep_duplicates: false,
                password: String::new(),
            },
            &|_| {},
        )
        .expect("extract pdf images");

        assert_eq!(report.source_format, "pdf");
        assert_eq!(report.extracted_count, 1);
        assert_eq!(report.files[0].format, "jpg");
        assert_eq!(report.files[0].page, Some(1));
        assert_eq!(report.files[0].width, Some(320));
        assert_eq!(report.files[0].height, Some(200));

        // 提高体积门槛应能跳过该图
        let filtered_dir = temp_dir.join("pdf_imgs_filtered");
        let filtered = extract_document_images(
            &pdf_path.to_string_lossy(),
            &filtered_dir.to_string_lossy(),
            &ExtractImagesOptions {
                min_size_bytes: 10 * 1024 * 1024,
                keep_duplicates: false,
                password: String::new(),
            },
            &|_| {},
        )
        .expect("extract pdf images filtered");
        assert_eq!(filtered.extracted_count, 0);
        assert_eq!(filtered.skipped_small_count, 1);
        assert!(!filtered_dir.exists(), "全部过滤时不建空目录");

        let _ = fs::remove_dir_all(&temp_dir);
    }
}
