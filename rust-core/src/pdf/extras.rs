//! PDF 扩展工具：图片合成 PDF (`from-images`)、压缩 (`compress`)、AES-256 加密 (`encrypt`)、
//! 解除密码 (`decrypt`)、纯文本提取 (`to-text`)。
//!
//! 全部纯 Rust 实现（基于 `lopdf` 与 `crate::image`），零外部二进制或 Python 依赖，
//! 写出均走临时文件原子替换（[`super::write`]）。

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::Path;
use std::sync::Arc;

use lopdf::encryption::crypt_filters::{Aes256CryptFilter, CryptFilter};
use lopdf::encryption::{EncryptionState, EncryptionVersion, Permissions};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream};
use rand::RngExt as _;

use crate::archive::EngineError;
use crate::contract::gopath;
use crate::contract::json::Json;
use crate::image as img_engine;

use super::{Logf, file_size, load, load_to_rewrite, page_infos, resolve_pages, spec, write};

/// 毫米 → PDF 点（72 / 25.4）
const MM_TO_PT: f64 = 2.8346456692913384;

/// 图片转 PDF 自适应画布时的换算系数（96 DPI → 72 pt/in = 0.75 pt/px）
const AUTO_PIXEL_TO_PT: f64 = 0.75;

/// 图片转 PDF 的缺省 JPEG 质量
pub const DEFAULT_IMAGE_PDF_QUALITY: u8 = 90;

/// PDF 压缩时的缺省内嵌图重编 JPEG 质量
pub const DEFAULT_COMPRESS_IMAGE_QUALITY: u8 = 75;

/// PDF 压缩内嵌图重编的最小像素边长（过小的图标/蒙版不重编以免失真或变大）
const MIN_REENCODE_IMAGE_SIDE: u32 = 64;

/// 图片转 PDF 结果
#[derive(Debug, Clone, PartialEq)]
pub struct FromImagesReport {
    pub inputs: Vec<String>,
    pub output: String,
    pub page_count: usize,
    pub size_spec: String,
    pub size_bytes: i64,
}

impl FromImagesReport {
    pub fn to_json(&self) -> Json {
        Json::object(vec![
            (
                "inputs",
                Json::Array(self.inputs.iter().cloned().map(Json::str).collect()),
            ),
            ("output", Json::str(self.output.clone())),
            ("page_count", Json::Int(self.page_count as i64)),
            ("size_spec", Json::str(self.size_spec.clone())),
            ("size_bytes", Json::Int(self.size_bytes)),
        ])
    }
}

/// PDF 压缩结果
#[derive(Debug, Clone, PartialEq)]
pub struct CompressReport {
    pub input: String,
    pub output: String,
    pub page_count: usize,
    pub original_size_bytes: i64,
    pub size_bytes: i64,
    pub ratio: f64,
    pub pruned_objects: usize,
    pub reencoded_images: usize,
}

impl CompressReport {
    pub fn to_json(&self) -> Json {
        Json::object(vec![
            ("input", Json::str(self.input.clone())),
            ("output", Json::str(self.output.clone())),
            ("page_count", Json::Int(self.page_count as i64)),
            ("original_size_bytes", Json::Int(self.original_size_bytes)),
            ("size_bytes", Json::Int(self.size_bytes)),
            ("ratio", Json::Float(self.ratio)),
            ("pruned_objects", Json::Int(self.pruned_objects as i64)),
            ("reencoded_images", Json::Int(self.reencoded_images as i64)),
        ])
    }
}

/// PDF 加密 / 解密结果
#[derive(Debug, Clone, PartialEq)]
pub struct SecurityReport {
    pub input: String,
    pub output: String,
    pub page_count: usize,
    pub algorithm: &'static str,
    pub size_bytes: i64,
}

impl SecurityReport {
    pub fn to_json(&self) -> Json {
        let mut fields = vec![
            ("input", Json::str(self.input.clone())),
            ("output", Json::str(self.output.clone())),
            ("page_count", Json::Int(self.page_count as i64)),
        ];
        if !self.algorithm.is_empty() {
            fields.push(("algorithm", Json::str(self.algorithm)));
        }
        fields.push(("size_bytes", Json::Int(self.size_bytes)));
        Json::object(fields)
    }
}

/// PDF 提取文字结果
#[derive(Debug, Clone, PartialEq)]
pub struct ExtractTextReport {
    pub input: String,
    pub output: String,
    pub pages: Vec<i64>,
    pub page_count: usize,
    pub char_count: usize,
    pub size_bytes: i64,
    /// 通过离线 OCR 识别的扫描图像页数量
    pub ocr_pages: usize,
    /// 实际执行扫描页识别的离线 OCR 引擎名（如 `builtin-ppocrv5` / `windows-winrt` / `macos-vision`）
    pub ocr_engine: Option<String>,
    /// `--preview` 预览模式直接返回全文（不落盘）；常规落盘模式为 None
    pub text: Option<String>,
}

impl ExtractTextReport {
    pub fn to_json(&self) -> Json {
        let mut fields = vec![
            ("input", Json::str(self.input.clone())),
            ("output", Json::str(self.output.clone())),
            (
                "pages",
                Json::Array(self.pages.iter().copied().map(Json::Int).collect()),
            ),
            ("page_count", Json::Int(self.page_count as i64)),
            ("char_count", Json::Int(self.char_count as i64)),
            ("size_bytes", Json::Int(self.size_bytes)),
            ("ocr_pages", Json::Int(self.ocr_pages as i64)),
        ];
        if let Some(ref engine_name) = self.ocr_engine {
            fields.push(("ocr_engine", Json::str(engine_name.clone())));
        }
        if let Some(ref preview_text) = self.text {
            fields.push(("text", Json::str(preview_text.clone())));
        }
        Json::object(fields)
    }
}

/// PDF 批量拆分结果（按每 N 页拆分为多个独立 PDF）
#[derive(Debug, Clone, PartialEq)]
pub struct SplitReport {
    pub input: String,
    pub output_dir: String,
    pub pages_per_file: usize,
    pub source_page_count: usize,
    pub part_count: usize,
    pub outputs: Vec<String>,
    pub total_size_bytes: i64,
}

impl SplitReport {
    pub fn to_json(&self) -> Json {
        Json::object(vec![
            ("input", Json::str(self.input.clone())),
            ("output_dir", Json::str(self.output_dir.clone())),
            ("pages_per_file", Json::Int(self.pages_per_file as i64)),
            ("source_page_count", Json::Int(self.source_page_count as i64)),
            ("part_count", Json::Int(self.part_count as i64)),
            (
                "outputs",
                Json::Array(self.outputs.iter().cloned().map(Json::str).collect()),
            ),
            ("total_size_bytes", Json::Int(self.total_size_bytes)),
        ])
    }
}

/// 图片批量合成 PDF：每张图占一页。
/// `size_spec` 为 `"auto"` 或空串时按每张图自身尺寸铺满页面；否则按纸型 / 自定义尺寸居中适配。
pub fn from_images(
    inputs: &[String],
    output: &str,
    size_spec: &str,
    margin_mm: f64,
    quality: u8,
    logf: Logf<'_>,
) -> Result<FromImagesReport, EngineError> {
    if inputs.is_empty() {
        return Err(EngineError::Message("至少需要一张图片才能合成 PDF".to_string()));
    }
    if !margin_mm.is_finite() || margin_mm < 0.0 {
        return Err(EngineError::Message("--margin 需为非负数（毫米）".to_string()));
    }
    let trimmed_size = size_spec.trim();
    let target_page = if trimmed_size.is_empty()
        || trimmed_size.eq_ignore_ascii_case("auto")
        || trimmed_size.eq_ignore_ascii_case("fit")
    {
        None
    } else {
        Some(spec::parse_page_size_spec(trimmed_size).map_err(EngineError::Message)?)
    };
    let margin_pt = margin_mm * MM_TO_PT;

    let mut document = Document::with_version("1.4");
    let pages_id = document.new_object_id();
    let mut page_ids: Vec<Object> = Vec::with_capacity(inputs.len());

    for (idx, image_path) in inputs.iter().enumerate() {
        let pixels = img_engine::decode_oriented_rgba(image_path)?;
        let (img_width, img_height) = pixels.dimensions();
        if img_width == 0 || img_height == 0 {
            return Err(EngineError::Message(format!(
                "图片尺寸为空: {}",
                gopath::base(image_path)
            )));
        }
        let jpeg_bytes = img_engine::encode_jpeg_over_white(&pixels, quality)?;

        let (page_width, page_height) = match target_page {
            Some(page_size) => {
                // 不强制方向时，横图自动匹配横页、竖图自动匹配竖页
                let image_landscape = img_width > img_height;
                let page_landscape = page_size.width_pt > page_size.height_pt;
                if !page_size.enforce_orientation && image_landscape != page_landscape {
                    (page_size.height_pt, page_size.width_pt)
                } else {
                    (page_size.width_pt, page_size.height_pt)
                }
            }
            None => (
                f64::from(img_width) * AUTO_PIXEL_TO_PT,
                f64::from(img_height) * AUTO_PIXEL_TO_PT,
            ),
        };

        let usable_width = (page_width - 2.0 * margin_pt).max(1.0);
        let usable_height = (page_height - 2.0 * margin_pt).max(1.0);
        let scale = (usable_width / f64::from(img_width))
            .min(usable_height / f64::from(img_height));
        let draw_width = f64::from(img_width) * scale;
        let draw_height = f64::from(img_height) * scale;
        let offset_x = (page_width - draw_width) * 0.5;
        let offset_y = (page_height - draw_height) * 0.5;

        let mut image_dict = Dictionary::new();
        image_dict.set("Type", Object::Name(b"XObject".to_vec()));
        image_dict.set("Subtype", Object::Name(b"Image".to_vec()));
        image_dict.set("Width", Object::Integer(i64::from(img_width)));
        image_dict.set("Height", Object::Integer(i64::from(img_height)));
        image_dict.set("ColorSpace", Object::Name(b"DeviceRGB".to_vec()));
        image_dict.set("BitsPerComponent", Object::Integer(8));
        image_dict.set("Filter", Object::Name(b"DCTDecode".to_vec()));
        image_dict.set("Length", Object::Integer(jpeg_bytes.len() as i64));
        let image_id = document.add_object(Stream::new(image_dict, jpeg_bytes));

        let content_bytes = format!(
            "q\n{draw_width:.4} 0 0 {draw_height:.4} {offset_x:.4} {offset_y:.4} cm\n/Im0 Do\nQ\n"
        )
        .into_bytes();
        let mut content_stream = Stream::new(Dictionary::new(), content_bytes);
        let _ = content_stream.compress();
        let content_id = document.add_object(content_stream);

        let mut xobjects = Dictionary::new();
        xobjects.set("Im0", Object::Reference(image_id));
        let mut resources = Dictionary::new();
        resources.set("XObject", Object::Dictionary(xobjects));

        let mut page_dict = Dictionary::new();
        page_dict.set("Type", Object::Name(b"Page".to_vec()));
        page_dict.set("Parent", Object::Reference(pages_id));
        page_dict.set(
            "MediaBox",
            Object::Array(vec![
                Object::Real(0.0),
                Object::Real(0.0),
                Object::Real(page_width),
                Object::Real(page_height),
            ]),
        );
        page_dict.set("Resources", Object::Dictionary(resources));
        page_dict.set("Contents", Object::Reference(content_id));
        let page_id = document.add_object(page_dict);
        page_ids.push(Object::Reference(page_id));

        if inputs.len() >= 5 {
            logf(format!(
                "已载入第 {}/{} 张图片: {}",
                idx + 1,
                inputs.len(),
                gopath::base(image_path)
            ));
        }
    }

    let mut pages_dict = Dictionary::new();
    pages_dict.set("Type", Object::Name(b"Pages".to_vec()));
    pages_dict.set("Count", Object::Integer(page_ids.len() as i64));
    pages_dict.set("Kids", Object::Array(page_ids));
    document.objects.insert(pages_id, Object::Dictionary(pages_dict));

    let mut catalog = Dictionary::new();
    catalog.set("Type", Object::Name(b"Catalog".to_vec()));
    catalog.set("Pages", Object::Reference(pages_id));
    let catalog_id = document.add_object(catalog);
    document.trailer.set("Root", Object::Reference(catalog_id));

    write::save_document(&mut document, output).map_err(EngineError::Message)?;
    let size_bytes = file_size(output);
    let effective_spec = if trimmed_size.is_empty() {
        "auto".to_string()
    } else {
        trimmed_size.to_string()
    };
    Ok(FromImagesReport {
        inputs: inputs.to_vec(),
        output: output.to_string(),
        page_count: inputs.len(),
        size_spec: effective_spec,
        size_bytes,
    })
}

/// PDF 压缩：清理未引用对象与零长度流、可选按指定质量重编内嵌 RGB/JPEG 位图（只保留确实变小的结果），
/// 最后对全部可压缩流启用 Flate 压缩。
pub fn compress(
    input: &str,
    output: &str,
    image_quality: Option<u8>,
    password: &str,
    logf: Logf<'_>,
) -> Result<CompressReport, EngineError> {
    let original_size_bytes = file_size(input);
    let mut document = load_to_rewrite(input, password, logf)?;
    let page_count = page_infos(&document)?.len();

    let pruned_objects = document.prune_objects().len();
    let _ = document.delete_zero_length_streams();

    let mut reencoded_images = 0usize;
    if let Some(quality) = image_quality {
        let image_ids: Vec<ObjectId> = document
            .objects
            .iter()
            .filter_map(|(obj_id, object)| {
                let Object::Stream(stream) = object else {
                    return None;
                };
                let is_image = stream
                    .dict
                    .get(b"Subtype")
                    .and_then(Object::as_name)
                    .is_ok_and(|name| name == b"Image");
                is_image.then_some(*obj_id)
            })
            .collect();

        for obj_id in image_ids {
            if try_reencode_image_xobject(&mut document, obj_id, quality) {
                reencoded_images += 1;
            }
        }
    }

    document.renumber_objects();
    document.compress();
    write::save_document(&mut document, output).map_err(EngineError::Message)?;

    let size_bytes = file_size(output);
    let ratio = if original_size_bytes > 0 {
        size_bytes as f64 / original_size_bytes as f64
    } else {
        1.0
    };
    logf(format!(
        "PDF 压缩完成：清理 {pruned_objects} 个冗余对象，重编 {reencoded_images} 张内嵌图"
    ));
    Ok(CompressReport {
        input: input.to_string(),
        output: output.to_string(),
        page_count,
        original_size_bytes,
        size_bytes,
        ratio,
        pruned_objects,
        reencoded_images,
    })
}

/// 尝试将单张内嵌位图 XObject 重编为更小的 JPEG（跳过带 SMask/Mask/CMYK/过小图标的位图，只保留变小的结果）
fn try_reencode_image_xobject(document: &mut Document, obj_id: ObjectId, quality: u8) -> bool {
    let Some(Object::Stream(stream)) = document.objects.get(&obj_id) else {
        return false;
    };
    // 跳过带遮罩、软蒙版、索引调色板或非 8-bit 的位图，避免破坏透明/蒙版视觉
    if stream.dict.has(b"SMask") || stream.dict.has(b"Mask") || stream.dict.has(b"ImageMask") {
        return false;
    }
    let width = stream
        .dict
        .get(b"Width")
        .and_then(Object::as_i64)
        .unwrap_or(0);
    let height = stream
        .dict
        .get(b"Height")
        .and_then(Object::as_i64)
        .unwrap_or(0);
    if width < i64::from(MIN_REENCODE_IMAGE_SIDE) || height < i64::from(MIN_REENCODE_IMAGE_SIDE) {
        return false;
    }
    let bits_per_component = stream
        .dict
        .get(b"BitsPerComponent")
        .and_then(Object::as_i64)
        .unwrap_or(8);
    if bits_per_component != 8 {
        return false;
    }
    let is_device_rgb = stream
        .dict
        .get(b"ColorSpace")
        .and_then(Object::as_name)
        .is_ok_and(|name| name == b"DeviceRGB");
    if !is_device_rgb {
        return false;
    }

    let original_len = stream.content.len();
    let filter_name = stream
        .dict
        .get(b"Filter")
        .and_then(Object::as_name)
        .ok()
        .map(|name| name.to_vec());

    let new_jpeg = match filter_name.as_deref() {
        Some(b"DCTDecode") => {
            let Ok(decoded) = image::load_from_memory_with_format(
                &stream.content,
                image::ImageFormat::Jpeg,
            ) else {
                return false;
            };
            let rgba = decoded.into_rgba8();
            match img_engine::encode_jpeg_over_white(&rgba, quality) {
                Ok(bytes) => bytes,
                Err(_) => return false,
            }
        }
        None | Some(b"FlateDecode") => {
            let raw_bytes = if filter_name.is_none() {
                stream.content.clone()
            } else {
                match stream.decompressed_content() {
                    Ok(bytes) => bytes,
                    Err(_) => return false,
                }
            };
            let expected_len = (width as usize)
                .saturating_mul(height as usize)
                .saturating_mul(3);
            if raw_bytes.len() != expected_len {
                return false;
            }
            match img_engine::encode_rgb_jpeg(&raw_bytes, width as u32, height as u32, quality) {
                Ok(bytes) => bytes,
                Err(_) => return false,
            }
        }
        _ => return false,
    };

    // 只有真正变小时才替换
    if new_jpeg.len() >= original_len {
        return false;
    }
    if let Some(Object::Stream(stream_mut)) = document.objects.get_mut(&obj_id) {
        stream_mut.dict.set("Filter", Object::Name(b"DCTDecode".to_vec()));
        stream_mut.dict.remove(b"DecodeParms");
        stream_mut.dict.set("Length", Object::Integer(new_jpeg.len() as i64));
        stream_mut.content = new_jpeg;
        stream_mut.allows_compression = false;
        return true;
    }
    false
}

/// PDF 加密（PDF 2.0 AES-256 标准安全处理器）：设置打开密码与可选属主密码
pub fn encrypt(
    input: &str,
    output: &str,
    user_password: &str,
    owner_password: &str,
    read_password: &str,
    logf: Logf<'_>,
) -> Result<SecurityReport, EngineError> {
    if user_password.is_empty() && owner_password.is_empty() {
        return Err(EngineError::Message(
            "至少需要提供打开密码（--user-password）或属主密码（--owner-password）".to_string(),
        ));
    }
    let mut document = load(input, read_password)?;
    let page_count = page_infos(&document)?.len();

    // 规范要求加密文档必须带稳定 /ID，且版本升级为 2.0 以匹配 AES-256 V5/R6
    document.version = "2.0".to_string();
    write::ensure_document_id(&mut document);

    let mut file_encryption_key = [0u8; 32];
    rand::rng().fill(&mut file_encryption_key);

    let mut crypt_filters: BTreeMap<Vec<u8>, Arc<dyn CryptFilter>> = BTreeMap::new();
    crypt_filters.insert(b"StdCF".to_vec(), Arc::new(Aes256CryptFilter));

    let effective_owner = if owner_password.is_empty() {
        user_password
    } else {
        owner_password
    };
    let version = EncryptionVersion::V5 {
        encrypt_metadata: true,
        crypt_filters,
        file_encryption_key: &file_encryption_key,
        stream_filter: b"StdCF".to_vec(),
        string_filter: b"StdCF".to_vec(),
        owner_password: effective_owner,
        user_password,
        permissions: Permissions::all(),
    };
    let state = EncryptionState::try_from(version)
        .map_err(|enc_err| EngineError::Message(format!("PDF 加密初始化失败: {enc_err}")))?;
    document
        .encrypt(&state)
        .map_err(|enc_err| EngineError::Message(format!("PDF 加密失败: {enc_err}")))?;

    write::save_document_preserving_id(&mut document, output).map_err(EngineError::Message)?;
    let size_bytes = file_size(output);
    logf("已使用 AES-256（PDF 2.0）写入加密文档".to_string());
    Ok(SecurityReport {
        input: input.to_string(),
        output: output.to_string(),
        page_count,
        algorithm: "aes-256",
        size_bytes,
    })
}

/// PDF 解密：使用密码解开加密文档并另存为无密码 PDF
pub fn decrypt(
    input: &str,
    output: &str,
    password: &str,
    logf: Logf<'_>,
) -> Result<SecurityReport, EngineError> {
    let mut document = load(input, password)?;
    let page_count = page_infos(&document)?.len();
    if !document.was_encrypted() {
        logf("源文件本身未加密，已原样导出无密码副本".to_string());
    }
    write::save_document(&mut document, output).map_err(EngineError::Message)?;
    let size_bytes = file_size(output);
    Ok(SecurityReport {
        input: input.to_string(),
        output: output.to_string(),
        page_count,
        algorithm: "",
        size_bytes,
    })
}

/// PDF 提取文字：按页码规格提取纯文本并原子写入 UTF-8 `.txt` 文件
pub fn to_text(
    input: &str,
    pages_spec: &str,
    output: &str,
    password: &str,
    logf: Logf<'_>,
) -> Result<ExtractTextReport, EngineError> {
    to_text_with_ocr(input, pages_spec, output, password, false, logf)
}

/// PDF 提取文字（支持 `--ocr`：对无内嵌字流的扫描图片页自动调用内置 PP-OCRv5 / 系统离线 OCR）
pub fn to_text_with_ocr(
    input: &str,
    pages_spec: &str,
    output: &str,
    password: &str,
    enable_ocr: bool,
    logf: Logf<'_>,
) -> Result<ExtractTextReport, EngineError> {
    to_text_with_ocr_engine(
        input,
        pages_spec,
        output,
        password,
        enable_ocr,
        img_engine::ocr::OcrEnginePreference::Auto,
        logf,
    )
}

/// PDF 提取文字（支持显式指定扫描页离线 OCR 引擎：`auto` / `builtin` [PP-OCRv5] / `system`）
pub fn to_text_with_ocr_engine(
    input: &str,
    pages_spec: &str,
    output: &str,
    password: &str,
    enable_ocr: bool,
    ocr_pref: img_engine::ocr::OcrEnginePreference,
    logf: Logf<'_>,
) -> Result<ExtractTextReport, EngineError> {
    let collected =
        collect_pdf_text_pages(input, pages_spec, password, enable_ocr, ocr_pref, logf)?;
    let char_count = collected.full_text.chars().count();
    if char_count == 0 {
        if enable_ocr {
            logf("未提取到文本（离线 OCR 亦未识别出可辨认字迹）".to_string());
        } else {
            logf("未提取到文本文字（文档可能是纯扫描图片型 PDF，可开启离线 OCR 识别）".to_string());
        }
    }

    write_text_atomic(output, &collected.full_text)?;
    let size_bytes = file_size(output);
    Ok(ExtractTextReport {
        input: input.to_string(),
        output: output.to_string(),
        pages: collected.selected,
        page_count: collected.total_pages,
        char_count,
        size_bytes,
        ocr_pages: collected.ocr_pages,
        ocr_engine: collected.ocr_engine,
        text: None,
    })
}

/// PDF 提取文字（仅内存预览，不落盘，结果带 `text` 字段）
pub fn to_text_preview(
    input: &str,
    pages_spec: &str,
    password: &str,
    logf: Logf<'_>,
) -> Result<ExtractTextReport, EngineError> {
    to_text_preview_with_ocr(input, pages_spec, password, false, logf)
}

/// PDF 提取文字内存预览（可选开启扫描页离线 OCR，默认优先内置 PP-OCRv5）
pub fn to_text_preview_with_ocr(
    input: &str,
    pages_spec: &str,
    password: &str,
    enable_ocr: bool,
    logf: Logf<'_>,
) -> Result<ExtractTextReport, EngineError> {
    to_text_preview_with_ocr_engine(
        input,
        pages_spec,
        password,
        enable_ocr,
        img_engine::ocr::OcrEnginePreference::Auto,
        logf,
    )
}

/// PDF 提取文字内存预览（支持显式指定扫描页离线 OCR 引擎：`auto` / `builtin` [PP-OCRv5] / `system`）
pub fn to_text_preview_with_ocr_engine(
    input: &str,
    pages_spec: &str,
    password: &str,
    enable_ocr: bool,
    ocr_pref: img_engine::ocr::OcrEnginePreference,
    logf: Logf<'_>,
) -> Result<ExtractTextReport, EngineError> {
    let collected =
        collect_pdf_text_pages(input, pages_spec, password, enable_ocr, ocr_pref, logf)?;
    let char_count = collected.full_text.chars().count();
    let size_bytes = collected.full_text.len() as i64;
    Ok(ExtractTextReport {
        input: input.to_string(),
        output: String::new(),
        pages: collected.selected,
        page_count: collected.total_pages,
        char_count,
        size_bytes,
        ocr_pages: collected.ocr_pages,
        ocr_engine: collected.ocr_engine,
        text: Some(collected.full_text),
    })
}

struct CollectedPdfText {
    selected: Vec<i64>,
    total_pages: usize,
    full_text: String,
    ocr_pages: usize,
    ocr_engine: Option<String>,
}

fn ocr_pref_log_label(pref: img_engine::ocr::OcrEnginePreference) -> &'static str {
    match pref {
        img_engine::ocr::OcrEnginePreference::Builtin => "内置 PaddleOCR v5",
        img_engine::ocr::OcrEnginePreference::System => "系统原生离线 OCR",
        img_engine::ocr::OcrEnginePreference::Auto => "离线 OCR（优先内置 PaddleOCR v5）",
    }
}

fn collect_pdf_text_pages(
    input: &str,
    pages_spec: &str,
    password: &str,
    enable_ocr: bool,
    ocr_pref: img_engine::ocr::OcrEnginePreference,
    logf: Logf<'_>,
) -> Result<CollectedPdfText, EngineError> {
    let document = load(input, password)?;
    let infos = page_infos(&document)?;
    let selected = resolve_pages(pages_spec, infos.len(), logf)?;
    let page_map = document.get_pages();

    let mut page_texts: Vec<String> = Vec::with_capacity(selected.len());
    let mut ocr_pages = 0usize;
    let mut used_ocr_engine: Option<String> = None;

    for page_num in &selected {
        let extracted = document
            .extract_text(&[*page_num as u32])
            .unwrap_or_default();
        let trimmed = extracted.trim();
        if !trimmed.is_empty() {
            page_texts.push(trimmed.to_string());
            continue;
        }
        if enable_ocr
            && let Some(&page_obj_id) = page_map.get(&(*page_num as u32))
            && let Some(page_rgba) = extract_largest_page_image_rgba(&document, page_obj_id)
        {
            logf(format!(
                "第 {page_num} 页为扫描图像页，正在调用{}…",
                ocr_pref_log_label(ocr_pref)
            ));
            match img_engine::ocr::recognize_rgba_with_engine(&page_rgba, ocr_pref) {
                Ok((engine_name, lines, _)) => {
                    ocr_pages += 1;
                    if used_ocr_engine.is_none() {
                        used_ocr_engine = Some(engine_name.to_string());
                    }
                    page_texts.push(lines.join("\n"));
                    continue;
                }
                Err(ocr_err) => {
                    if matches!(
                        ocr_pref,
                        img_engine::ocr::OcrEnginePreference::Builtin
                            | img_engine::ocr::OcrEnginePreference::System
                    ) {
                        return Err(ocr_err);
                    }
                    logf(format!("第 {page_num} 页离线 OCR 失败（已跳过）：{ocr_err}"));
                }
            }
        }
        page_texts.push(String::new());
    }
    Ok(CollectedPdfText {
        selected,
        total_pages: infos.len(),
        full_text: page_texts.join("\n\n"),
        ocr_pages,
        ocr_engine: used_ocr_engine,
    })
}

/// 从单页 PDF 的 `/Resources /XObject`（含一层或多层 `/Subtype /Form` 包装）中提取像素面积最大的内嵌位图并解码为 `RgbaImage`
fn extract_largest_page_image_rgba(
    document: &Document,
    page_id: ObjectId,
) -> Option<image::RgbaImage> {
    let page_dict = document.get_object(page_id).and_then(Object::as_dict).ok()?;
    let mut best_area = 0u64;
    let mut best_stream_id: Option<ObjectId> = None;
    find_largest_image_in_dict(document, page_dict, 0, &mut best_area, &mut best_stream_id);

    let target_id = best_stream_id?;
    let Object::Stream(stream) = document.get_object(target_id).ok()? else {
        return None;
    };
    decode_pdf_xobject_stream(stream)
}

fn find_largest_image_in_dict(
    document: &Document,
    owner_dict: &Dictionary,
    depth: usize,
    best_area: &mut u64,
    best_stream_id: &mut Option<ObjectId>,
) {
    if depth > 4 {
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
            find_largest_image_in_dict(document, &stream.dict, depth + 1, best_area, best_stream_id);
            continue;
        }
        if subtype != Some(b"Image".as_slice()) {
            continue;
        }
        let width = stream
            .dict
            .get(b"Width")
            .and_then(Object::as_i64)
            .unwrap_or(0);
        let height = stream
            .dict
            .get(b"Height")
            .and_then(Object::as_i64)
            .unwrap_or(0);
        if width > 0 && height > 0 {
            let area = (width as u64) * (height as u64);
            if area > *best_area {
                *best_area = area;
                *best_stream_id = Some(*stream_id);
            }
        }
    }
}

fn collect_stream_filter_names(stream: &Stream) -> Vec<Vec<u8>> {
    match stream.dict.get(b"Filter") {
        Ok(Object::Name(name)) => vec![name.clone()],
        Ok(Object::Array(items)) => items
            .iter()
            .filter_map(|item| item.as_name().ok().map(|name| name.to_vec()))
            .collect(),
        _ => Vec::new(),
    }
}

fn decode_pdf_xobject_stream(stream: &Stream) -> Option<image::RgbaImage> {
    let width = u32::try_from(stream.dict.get(b"Width").and_then(Object::as_i64).ok()?).ok()?;
    let height = u32::try_from(stream.dict.get(b"Height").and_then(Object::as_i64).ok()?).ok()?;
    let filters = collect_stream_filter_names(stream);

    if filters.len() == 1 && filters[0].as_slice() == b"DCTDecode" {
        return image::load_from_memory_with_format(&stream.content, image::ImageFormat::Jpeg)
            .ok()
            .map(|img| img.into_rgba8());
    }
    if filters.iter().any(|name| name.as_slice() == b"JPXDecode") {
        return None;
    }

    // 处理 [/FlateDecode /DCTDecode] 这类先压缩再 JPEG 的扫描件流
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
        if let Ok(inner_jpeg) = cloned.decompressed_content()
            && let Ok(img) =
                image::load_from_memory_with_format(&inner_jpeg, image::ImageFormat::Jpeg)
        {
            return Some(img.into_rgba8());
        }
    }

    let raw = if filters.is_empty() {
        stream.content.clone()
    } else {
        stream.decompressed_content().ok()?
    };

    // 兜底：若解压后的流本身是 JPEG/PNG 字节，直接交给 image 解码
    if let Ok(img) = image::load_from_memory(&raw) {
        return Some(img.into_rgba8());
    }

    let pixels = (width as usize).checked_mul(height as usize)?;
    if raw.len() == pixels * 3 {
        let mut rgba = Vec::with_capacity(pixels * 4);
        for chunk in raw.as_chunks::<3>().0 {
            rgba.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
        }
        return image::RgbaImage::from_raw(width, height, rgba);
    }
    if raw.len() == pixels * 4 {
        // CMYK 4 通道扫描图像转换为 RGB
        let mut rgba = Vec::with_capacity(pixels * 4);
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
            rgba.extend_from_slice(&[red, green, blue, 255]);
        }
        return image::RgbaImage::from_raw(width, height, rgba);
    }
    if raw.len() == pixels {
        let mut rgba = Vec::with_capacity(pixels * 4);
        for &gray in &raw {
            rgba.extend_from_slice(&[gray, gray, gray, 255]);
        }
        return image::RgbaImage::from_raw(width, height, rgba);
    }
    // 1-bit 黑白二值扫描件（每行按字节对齐）
    let bpc = stream
        .dict
        .get(b"BitsPerComponent")
        .and_then(Object::as_i64)
        .unwrap_or(8);
    let row_bytes = (width as usize).div_ceil(8);
    if bpc == 1 && raw.len() == row_bytes.saturating_mul(height as usize) {
        let mut rgba = Vec::with_capacity(pixels * 4);
        for row_idx in 0..(height as usize) {
            let row_slice = &raw[row_idx * row_bytes..(row_idx + 1) * row_bytes];
            for col_idx in 0..(width as usize) {
                let bit = (row_slice[col_idx / 8] >> (7 - (col_idx % 8))) & 1;
                let lum = if bit == 1 { 255u8 } else { 0u8 };
                rgba.extend_from_slice(&[lum, lum, lum, 255]);
            }
        }
        return image::RgbaImage::from_raw(width, height, rgba);
    }
    None
}

/// PDF 批量拆分：按每 `pages_per_file` 页拆出独立 PDF 文件到 `output_dir`
pub fn split(
    input: &str,
    output_dir: &str,
    pages_per_file: usize,
    password: &str,
    logf: Logf<'_>,
) -> Result<SplitReport, EngineError> {
    if pages_per_file == 0 {
        return Err(EngineError::Message("每份页数 --every 须为 ≥ 1 的整数".to_string()));
    }
    let document = load(input, password)?;
    let infos = page_infos(&document)?;
    let total_pages = infos.len();
    if total_pages == 0 {
        return Err(EngineError::Message("PDF 没有任何页面".to_string()));
    }
    let out_dir_path = Path::new(output_dir);
    std::fs::create_dir_all(out_dir_path)
        .map_err(|io_err| EngineError::Message(format!("创建输出目录失败: {io_err}")))?;

    let stem = Path::new(input)
        .file_stem()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("pdf");
    let part_count = total_pages.div_ceil(pages_per_file);
    let pad_width = part_count.to_string().len().max(2);
    let mut outputs: Vec<String> = Vec::with_capacity(part_count);
    let mut total_size_bytes: i64 = 0;

    logf(format!(
        "按每 {pages_per_file} 页拆分（共 {total_pages} 页 → {part_count} 份）"
    ));

    for chunk_idx in 0..part_count {
        let start_page = chunk_idx * pages_per_file + 1;
        let end_page = (start_page + pages_per_file - 1).min(total_pages);
        let range_spec = if start_page == end_page {
            start_page.to_string()
        } else {
            format!("{start_page}-{end_page}")
        };
        let file_name = if pages_per_file == 1 {
            format!("{stem}_p{:0pad_width$}.pdf", start_page)
        } else {
            format!(
                "{stem}_part{:0pad_width$}_p{start_page}-{end_page}.pdf",
                chunk_idx + 1
            )
        };
        let part_path = out_dir_path.join(file_name);
        let part_str = part_path.to_string_lossy().into_owned();
        let outcome = super::extract(input, &range_spec, &part_str, password, &|_| {})?;
        total_size_bytes += outcome.report.size_bytes;
        outputs.push(part_str);
    }

    Ok(SplitReport {
        input: input.to_string(),
        output_dir: output_dir.to_string(),
        pages_per_file,
        source_page_count: total_pages,
        part_count,
        outputs,
        total_size_bytes,
    })
}

/// 原子写文本文件（先落同目录临时文件，成功再改名）
fn write_text_atomic(output_path: &str, content: &str) -> Result<(), EngineError> {
    let path = Path::new(output_path);
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let suffix: u32 = rand::rng().random();
    let temp_path = parent.join(format!(".zpack-txt-{suffix}.tmp"));
    let write_result = std::fs::File::create(&temp_path)
        .and_then(|mut file| {
            file.write_all(content.as_bytes())?;
            file.flush()
        });
    if let Err(io_err) = write_result {
        let _ = std::fs::remove_file(&temp_path);
        return Err(EngineError::Message(format!(
            "写入文本失败: {}",
            gopath::go_path_error("write", output_path, &io_err)
        )));
    }
    #[cfg(windows)]
    if Path::new(output_path).exists() {
        let _ = std::fs::remove_file(output_path);
    }
    if let Err(rename_err) = std::fs::rename(&temp_path, output_path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(EngineError::Message(format!(
            "写入文本失败: {}",
            gopath::go_path_error("rename", output_path, &rename_err)
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::testutil::{scratch_dir, serialize, temp_path, write_fixture};

    /// 图片转 PDF：两张 PNG 合成 2 页 A4 PDF，可重新被 lopdf 读取且尺寸正确
    #[test]
    fn from_images_builds_valid_multipage_pdf() {
        let dir = scratch_dir("from-images");
        let img1 = temp_path(&dir, "a.png");
        let img2 = temp_path(&dir, "b.png");
        let out_pdf = temp_path(&dir, "album.pdf");

        let pic1 = image::RgbaImage::from_pixel(120, 80, image::Rgba([220, 60, 40, 255]));
        let pic2 = image::RgbaImage::from_pixel(80, 140, image::Rgba([40, 120, 220, 128]));
        pic1.save(&img1).expect("写图1");
        pic2.save(&img2).expect("写图2");

        let report = from_images(&[img1, img2], &out_pdf, "a4", 10.0, 85, &|_| {}).expect("合成");
        assert_eq!(report.page_count, 2);
        assert!(report.size_bytes > 0);

        let loaded = load(&out_pdf, "").expect("读回 PDF");
        let infos = page_infos(&loaded).expect("页信息");
        assert_eq!(infos.len(), 2);
        // 第一张横图自适应 A4 横向 (842×595)，第二张竖图保持 A4 纵向 (595×842)
        assert_eq!(infos[0].viewing_size(), (842.0, 595.0));
        assert_eq!(infos[1].viewing_size(), (595.0, 842.0));
        std::fs::remove_dir_all(dir).ok();
    }

    /// AES-256 加密 + 解密往返：无密码被拒、错密码被拒、对密码可读、解密后无密码可读
    #[test]
    fn encrypt_and_decrypt_roundtrip_aes256() {
        let dir = scratch_dir("encrypt-decrypt");
        let bodies = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] >>",
        ];
        let plain = write_fixture(&dir, "plain.pdf", &serialize(&bodies));
        let locked = temp_path(&dir, "locked.pdf");
        let unlocked = temp_path(&dir, "unlocked.pdf");

        let enc_report = encrypt(&plain, &locked, "secret123", "owner456", "", &|_| {})
            .expect("加密应成功");
        assert_eq!(enc_report.algorithm, "aes-256");
        assert_eq!(enc_report.page_count, 1);

        assert!(load(&locked, "").is_err(), "无密码必须拒绝");
        assert!(load(&locked, "wrong").is_err(), "错密码必须拒绝");
        let opened = load(&locked, "secret123").expect("正确密码应可打开");
        assert_eq!(page_infos(&opened).expect("页信息").len(), 1);

        let dec_report = decrypt(&locked, &unlocked, "secret123", &|_| {}).expect("解密应成功");
        assert_eq!(dec_report.page_count, 1);
        let plain_again = load(&unlocked, "").expect("解密后应无需密码");
        assert_eq!(page_infos(&plain_again).expect("页信息").len(), 1);
        std::fs::remove_dir_all(dir).ok();
    }

    /// 压缩：清理孤儿对象并重编高质大图，确保产物有效且体积下降
    #[test]
    fn compress_prunes_orphans_and_shrinks_image_pdf() {
        let dir = scratch_dir("compress");
        let img = temp_path(&dir, "photo.png");
        let raw_pdf = temp_path(&dir, "raw.pdf");
        let shrunk_pdf = temp_path(&dir, "shrunk.pdf");

        let mut pic = image::RgbaImage::new(256, 256);
        for (x, y, pixel) in pic.enumerate_pixels_mut() {
            *pixel = image::Rgba([(x % 256) as u8, (y % 256) as u8, ((x ^ y) % 256) as u8, 255]);
        }
        pic.save(&img).expect("写测试图");
        from_images(&[img], &raw_pdf, "auto", 0.0, 98, &|_| {}).expect("建高质 PDF");

        let report = compress(&raw_pdf, &shrunk_pdf, Some(50), "", &|_| {}).expect("压缩");
        assert_eq!(report.page_count, 1);
        assert_eq!(report.reencoded_images, 1);
        assert!(report.size_bytes < report.original_size_bytes);
        assert!(load(&shrunk_pdf, "").is_ok());
        std::fs::remove_dir_all(dir).ok();
    }

    /// 提取文字：从带标准字体的 PDF 内容流准确提取 ASCII 文本
    #[test]
    fn to_text_extracts_page_text() {
        let dir = scratch_dir("to-text");
        let bodies = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 400] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>",
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
            "<< /Length 44 >>\nstream\nBT /F1 12 Tf 10 100 Td (Hello ZPack PDF) Tj ET\nendstream",
        ];
        let source = write_fixture(&dir, "text.pdf", &serialize(&bodies));
        let out_txt = temp_path(&dir, "text.txt");

        let report = to_text(&source, "", &out_txt, "", &|_| {}).expect("提取文字");
        assert_eq!(report.pages, vec![1]);
        assert!(report.char_count > 0);
        let content = std::fs::read_to_string(&out_txt).expect("读输出文本");
        assert!(content.contains("Hello ZPack PDF"), "实际文本: {content}");

        // 预览模式不落盘且返回 text 字段
        let preview = to_text_preview(&source, "", "", &|_| {}).expect("预览提取");
        assert!(preview.output.is_empty());
        assert!(
            preview
                .text
                .as_deref()
                .unwrap_or_default()
                .contains("Hello ZPack PDF")
        );
        std::fs::remove_dir_all(dir).ok();
    }

    /// 批量拆分：5 页 PDF 按每 2 页拆为 3 份（2+2+1）
    #[test]
    fn split_divides_multipage_pdf_into_chunks() {
        let dir = scratch_dir("split");
        let bodies = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R 4 0 R 5 0 R 6 0 R 7 0 R] /Count 5 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] >>",
        ];
        let source = write_fixture(&dir, "five.pdf", &serialize(&bodies));
        let out_dir = temp_path(&dir, "parts");

        let report = split(&source, &out_dir, 2, "", &|_| {}).expect("拆页");
        assert_eq!(report.source_page_count, 5);
        assert_eq!(report.part_count, 3);
        assert_eq!(report.outputs.len(), 3);
        assert!(report.total_size_bytes > 0);

        let expected_counts = [2usize, 2, 1];
        for (idx, part_path) in report.outputs.iter().enumerate() {
            let loaded = load(part_path, "").expect("读回拆页产物");
            assert_eq!(page_infos(&loaded).expect("页信息").len(), expected_counts[idx]);
        }
        std::fs::remove_dir_all(dir).ok();
    }
}
