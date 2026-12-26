//! 纯 Rust 离线二维码编解码与 A4 拼版打印 PDF 引擎（零外部依赖）：
//! - **编码**：基于 `qrcode`（支持 V1–V40 手动锁版本、L/M/Q/H 容错率），输出精确模块矩阵、矢量 SVG、无损矢量 PDF 或自定义像素位图；
//! - **解码**：基于 `rqrr`（多码定位 + 4 顶点像素坐标），自动支持透明底白混、深色反相码与低分辨率小图 2× 放大回退；
//! - **A4 拼版 PDF**：基于 `lopdf` 将多张成品码图排版至标准 A4 纸张（可配行列、间距与虚线裁切参考线）。

use std::io::Write as _;

use flate2::Compression;
use flate2::write::ZlibEncoder;
use image::{Rgba, RgbaImage, imageops};
use lopdf::{Dictionary, Document as PdfDocument, Object, Stream};
use qrcode::{Color as QrColor, EcLevel, QrCode, Version};

use crate::archive::EngineError;
use crate::contract::gopath;
use crate::contract::json::Json;

/// 标准 A4 纵向页面尺寸（PDF 点，210 × 297 mm）
const A4_WIDTH_PT: f64 = 595.28;
const A4_HEIGHT_PT: f64 = 841.89;

/// A4 拼版页边距与格子间距（PDF 点）
const SHEET_MARGIN_PT: f64 = 28.0;
const SHEET_GAP_PT: f64 = 14.0;

/// 容错等级
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum QrEcLevel {
    L,
    #[default]
    M,
    Q,
    H,
}

impl QrEcLevel {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_uppercase().as_str() {
            "L" | "7" | "7%" => Some(Self::L),
            "" | "M" | "15" | "15%" => Some(Self::M),
            "Q" | "25" | "25%" => Some(Self::Q),
            "H" | "30" | "30%" => Some(Self::H),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::L => "L",
            Self::M => "M",
            Self::Q => "Q",
            Self::H => "H",
        }
    }

    fn to_qrcode(self) -> EcLevel {
        match self {
            Self::L => EcLevel::L,
            Self::M => EcLevel::M,
            Self::Q => EcLevel::Q,
            Self::H => EcLevel::H,
        }
    }
}

/// 二维码模块矩阵数据（供 GUI 实时矢量美化与 CLI 共用）
#[derive(Debug, Clone)]
pub struct QrMatrixReport {
    pub version: i16,
    pub size: usize,
    pub ec_level: &'static str,
    /// 每行由 `'1'`（深色模块）与 `'0'`（浅色模块）组成，共 `size` 行
    pub rows: Vec<String>,
}

impl QrMatrixReport {
    pub fn to_json(&self) -> Json {
        Json::object(vec![
            ("version", Json::Int(i64::from(self.version))),
            ("size", Json::Int(self.size as i64)),
            ("ec_level", Json::str(self.ec_level)),
            (
                "rows",
                Json::Array(self.rows.iter().cloned().map(Json::str).collect()),
            ),
        ])
    }
}

/// CLI 直接生码落盘选项
#[derive(Debug, Clone)]
pub struct QrEncodeOptions {
    pub ec_level: QrEcLevel,
    pub min_version: Option<i16>,
    pub margin: u32,
    pub size_px: u32,
    pub fg_hex: String,
    pub bg_hex: Option<String>,
    pub dot_style: String,
    pub quality: u8,
}

impl Default for QrEncodeOptions {
    fn default() -> Self {
        Self {
            ec_level: QrEcLevel::M,
            min_version: None,
            margin: 2,
            size_px: 512,
            fg_hex: "#000000".to_string(),
            bg_hex: Some("#FFFFFF".to_string()),
            dot_style: "square".to_string(),
            quality: 92,
        }
    }
}

/// CLI 生码落盘报告
#[derive(Debug, Clone)]
pub struct QrEncodeReport {
    pub output: String,
    pub format: String,
    pub version: i16,
    pub module_count: usize,
    pub ec_level: &'static str,
    pub size_bytes: i64,
}

impl QrEncodeReport {
    pub fn to_json(&self) -> Json {
        Json::object(vec![
            ("output", Json::str(self.output.clone())),
            ("target_format", Json::str(self.format.clone())),
            ("version", Json::Int(i64::from(self.version))),
            ("module_count", Json::Int(self.module_count as i64)),
            ("ec_level", Json::str(self.ec_level)),
            ("output_size_bytes", Json::Int(self.size_bytes)),
        ])
    }
}

/// 单张图片中检出的单个二维码
#[derive(Debug, Clone)]
pub struct QrDecodedItem {
    pub text: String,
    pub version: usize,
    pub ec_level: u16,
    pub corners: [(i32, i32); 4],
}

impl QrDecodedItem {
    pub fn to_json(&self) -> Json {
        let corners_json = Json::Array(
            self.corners
                .iter()
                .map(|&(pos_x, pos_y)| {
                    Json::object(vec![
                        ("x", Json::Int(i64::from(pos_x))),
                        ("y", Json::Int(i64::from(pos_y))),
                    ])
                })
                .collect(),
        );
        Json::object(vec![
            ("text", Json::str(self.text.clone())),
            ("version", Json::Int(self.version as i64)),
            ("ec_level", Json::Int(i64::from(self.ec_level))),
            ("corners", corners_json),
        ])
    }
}

/// 单张图片的解码汇总
#[derive(Debug, Clone)]
pub struct QrDecodedFileReport {
    pub input: String,
    pub width: u32,
    pub height: u32,
    pub codes: Vec<QrDecodedItem>,
    pub error: Option<String>,
}

impl QrDecodedFileReport {
    pub fn to_json(&self) -> Json {
        let mut fields = vec![
            ("input", Json::str(self.input.clone())),
            ("width", Json::Int(i64::from(self.width))),
            ("height", Json::Int(i64::from(self.height))),
            ("count", Json::Int(self.codes.len() as i64)),
            (
                "codes",
                Json::Array(self.codes.iter().map(QrDecodedItem::to_json).collect()),
            ),
        ];
        if let Some(ref err) = self.error {
            fields.push(("error", Json::str(err.clone())));
        }
        Json::object(fields)
    }
}

/// A4 拼版 PDF 报告
#[derive(Debug, Clone)]
pub struct QrSheetReport {
    pub output: String,
    pub item_count: usize,
    pub page_count: usize,
    pub cols: u32,
    pub rows: u32,
    pub size_bytes: i64,
}

impl QrSheetReport {
    pub fn to_json(&self) -> Json {
        Json::object(vec![
            ("output", Json::str(self.output.clone())),
            ("item_count", Json::Int(self.item_count as i64)),
            ("page_count", Json::Int(self.page_count as i64)),
            ("cols", Json::Int(i64::from(self.cols))),
            ("rows", Json::Int(i64::from(self.rows))),
            ("output_size_bytes", Json::Int(self.size_bytes)),
        ])
    }
}

/// 将任意 UTF-8 文本编码为精确的二维码 0/1 模块矩阵（可选锁定版本号 1..=40）
pub fn encode_qr_matrix(
    content: &str,
    ec_level: QrEcLevel,
    locked_version: Option<i16>,
) -> Result<QrMatrixReport, EngineError> {
    if content.is_empty() {
        return Err(EngineError::Message("二维码内容不能为空".to_string()));
    }
    let code = match locked_version {
        Some(ver) => {
            if !(1..=40).contains(&ver) {
                return Err(EngineError::Message(format!(
                    "二维码版本号需在 1-40 之间，收到: {ver}"
                )));
            }
            QrCode::with_version(content.as_bytes(), Version::Normal(ver), ec_level.to_qrcode())
                .map_err(|_| {
                    EngineError::Message(format!(
                        "内容长度超出版本 V{ver}（{} 容错）上限，请调高版本号或改回自动",
                        ec_level.as_str()
                    ))
                })?
        }
        None => QrCode::with_error_correction_level(content.as_bytes(), ec_level.to_qrcode())
            .map_err(|err| EngineError::Message(format!("二维码内容超出容量上限: {err}")))?,
    };

    let size = code.width();
    let version = match code.version() {
        Version::Normal(ver) => ver,
        Version::Micro(ver) => ver,
    };
    let mut rows = Vec::with_capacity(size);
    for row in 0..size {
        let mut line = String::with_capacity(size);
        for col in 0..size {
            line.push(if code[(col, row)] == QrColor::Dark {
                '1'
            } else {
                '0'
            });
        }
        rows.push(line);
    }
    Ok(QrMatrixReport {
        version,
        size,
        ec_level: ec_level.as_str(),
        rows,
    })
}

/// 直接编码并写出 PNG / JPG / WebP / SVG / 无损矢量 PDF
pub fn encode_qr_file(
    content: &str,
    output: &str,
    options: &QrEncodeOptions,
) -> Result<QrEncodeReport, EngineError> {
    let matrix = encode_qr_matrix(content, options.ec_level, options.min_version)?;
    let ext = gopath::ext(output)
        .trim_start_matches('.')
        .to_ascii_lowercase();
    let target_format = if ext.is_empty() {
        "png".to_string()
    } else {
        ext
    };
    let svg_text = render_matrix_svg(&matrix, options);

    let output_bytes: Vec<u8> = if target_format == "svg" {
        svg_text.into_bytes()
    } else if target_format == "pdf" {
        let pdf_temp = crate::office::staged::StagedOutput::new(output);
        let svg_dir = crate::tools::make_temp_dir("", "zpack-qr-svg-")
            .map_err(EngineError::Message)?;
        let _cleanup = crate::office::staged::RemoveTreeOnDrop::new(svg_dir.clone());
        let svg_tmp_path = svg_dir.join("qr.svg");
        std::fs::write(&svg_tmp_path, svg_text.as_bytes())
            .map_err(|err| EngineError::Message(format!("写入临时二维码 SVG 失败: {err}")))?;
        let svg_tmp_str = svg_tmp_path.to_string_lossy().into_owned();
        super::svg::convert_svg_to_pdf(&svg_tmp_str, pdf_temp.temp_path())?;
        pdf_temp.commit().map_err(EngineError::Message)?;
        let size_bytes = std::fs::metadata(output)
            .map(|meta| i64::try_from(meta.len()).unwrap_or(i64::MAX))
            .unwrap_or(0);
        return Ok(QrEncodeReport {
            output: output.to_string(),
            format: target_format,
            version: matrix.version,
            module_count: matrix.size,
            ec_level: matrix.ec_level,
            size_bytes,
        });
    } else {
        let target_px = options.size_px.clamp(64, 4096);
        let raster = rasterize_qr_matrix(&matrix, options, target_px)?;
        let norm_fmt = super::codec::normalize_format(&target_format);
        super::codec::encode_image_for_output(&raster, &norm_fmt, options.quality, Some(output), None)?
    };

    let staged = crate::office::staged::StagedOutput::new(output);
    std::fs::write(staged.temp_path(), &output_bytes)
        .map_err(|err| EngineError::Message(format!("写入二维码文件失败: {err}")))?;
    staged.commit().map_err(EngineError::Message)?;

    Ok(QrEncodeReport {
        output: output.to_string(),
        format: target_format,
        version: matrix.version,
        module_count: matrix.size,
        ec_level: matrix.ec_level,
        size_bytes: i64::try_from(output_bytes.len()).unwrap_or(i64::MAX),
    })
}

fn render_matrix_svg(matrix: &QrMatrixReport, options: &QrEncodeOptions) -> String {
    let margin = options.margin.min(12) as usize;
    let total = matrix.size + margin * 2;
    let size_px = options.size_px.clamp(64, 4096);
    let fg = sanitize_hex_or_default(&options.fg_hex, "#000000");
    let dot_style = options.dot_style.trim().to_ascii_lowercase();

    let mut out = String::with_capacity(matrix.size * matrix.size * 24 + 256);
    out.push_str(&format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {total} {total}" width="{size_px}" height="{size_px}" shape-rendering="geometricPrecision">"#
    ));
    if let Some(ref bg_raw) = options.bg_hex {
        let trimmed = bg_raw.trim();
        if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("transparent") {
            let bg = sanitize_hex_or_default(trimmed, "#FFFFFF");
            out.push_str(&format!(
                r#"<rect x="0" y="0" width="{total}" height="{total}" fill="{bg}"/>"#
            ));
        }
    }

    for (row_idx, row_str) in matrix.rows.iter().enumerate() {
        for (col_idx, ch) in row_str.bytes().enumerate() {
            if ch != b'1' {
                continue;
            }
            let cell_x = col_idx + margin;
            let cell_y = row_idx + margin;
            match dot_style.as_str() {
                "dots" | "dot-lg" | "circle" => {
                    let center_x = cell_x as f64 + 0.5;
                    let center_y = cell_y as f64 + 0.5;
                    out.push_str(&format!(
                        r#"<circle cx="{center_x:.2}" cy="{center_y:.2}" r="0.46" fill="{fg}"/>"#
                    ));
                }
                "rounded" => {
                    out.push_str(&format!(
                        r#"<rect x="{cell_x}" y="{cell_y}" width="1" height="1" rx="0.28" ry="0.28" fill="{fg}"/>"#
                    ));
                }
                "diamond" => {
                    let center_x = cell_x as f64 + 0.5;
                    let center_y = cell_y as f64 + 0.5;
                    let right_x = cell_x as f64 + 1.0;
                    let bottom_y = cell_y as f64 + 1.0;
                    out.push_str(&format!(
                        r#"<polygon points="{center_x:.2},{cell_y} {right_x:.2},{center_y:.2} {center_x:.2},{bottom_y:.2} {cell_x},{center_y:.2}" fill="{fg}"/>"#
                    ));
                }
                _ => {
                    out.push_str(&format!(
                        r#"<rect x="{cell_x}" y="{cell_y}" width="1" height="1" fill="{fg}"/>"#
                    ));
                }
            }
        }
    }
    out.push_str("</svg>");
    out
}

fn rasterize_qr_matrix(
    matrix: &QrMatrixReport,
    options: &QrEncodeOptions,
    target_px: u32,
) -> Result<RgbaImage, EngineError> {
    let svg_text = render_matrix_svg(matrix, options);
    // 非纯方块形状直接走内置纯 Rust 抗锯齿 SVG 光栅化，保证圆点/圆角/菱形无锯齿
    if !matches!(options.dot_style.trim().to_ascii_lowercase().as_str(), "" | "square") {
        return super::svg::decode_svg(svg_text.as_bytes());
    }

    let margin = options.margin.min(12) as usize;
    let total = matrix.size + margin * 2;
    let fg_rgba = parse_hex_rgba(&options.fg_hex).unwrap_or(Rgba([0, 0, 0, 255]));
    let bg_rgba = match options.bg_hex.as_deref().map(str::trim) {
        None | Some("") => Rgba([0, 0, 0, 0]),
        Some(raw) if raw.eq_ignore_ascii_case("transparent") => Rgba([0, 0, 0, 0]),
        Some(raw) => parse_hex_rgba(raw).unwrap_or(Rgba([255, 255, 255, 255])),
    };

    let mut img = RgbaImage::from_pixel(target_px, target_px, bg_rgba);
    for py in 0..target_px {
        let mod_y = ((py as usize) * total) / (target_px as usize);
        if mod_y < margin || mod_y >= margin + matrix.size {
            continue;
        }
        let row_bytes = matrix.rows[mod_y - margin].as_bytes();
        for px in 0..target_px {
            let mod_x = ((px as usize) * total) / (target_px as usize);
            if mod_x < margin || mod_x >= margin + matrix.size {
                continue;
            }
            if row_bytes[mod_x - margin] == b'1' {
                img.put_pixel(px, py, fg_rgba);
            }
        }
    }
    Ok(img)
}

fn sanitize_hex_or_default(raw: &str, fallback: &str) -> String {
    let trimmed = raw.trim();
    let digits = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if digits.len() == 6 && digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return format!("#{}", digits.to_ascii_uppercase());
    }
    fallback.to_string()
}

fn parse_hex_rgba(raw: &str) -> Option<Rgba<u8>> {
    let trimmed = raw.trim();
    let digits = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if digits.len() == 6 {
        let red = u8::from_str_radix(&digits[0..2], 16).ok()?;
        let green = u8::from_str_radix(&digits[2..4], 16).ok()?;
        let blue = u8::from_str_radix(&digits[4..6], 16).ok()?;
        return Some(Rgba([red, green, blue, 255]));
    }
    if digits.len() == 8 {
        let red = u8::from_str_radix(&digits[0..2], 16).ok()?;
        let green = u8::from_str_radix(&digits[2..4], 16).ok()?;
        let blue = u8::from_str_radix(&digits[4..6], 16).ok()?;
        let alpha = u8::from_str_radix(&digits[6..8], 16).ok()?;
        return Some(Rgba([red, green, blue, alpha]));
    }
    None
}

/// 离线批量解码多张图片中的全部二维码（单图支持多码定位，自动兼容白底透明图、深色反相码与低清小图）
pub fn decode_qr_images(paths: &[String]) -> Vec<QrDecodedFileReport> {
    paths.iter().map(|path| decode_single_qr_image(path)).collect()
}

fn decode_single_qr_image(path: &str) -> QrDecodedFileReport {
    let pixels = match super::decode_oriented_rgba(path) {
        Ok(img) => img,
        Err(err) => {
            return QrDecodedFileReport {
                input: path.to_string(),
                width: 0,
                height: 0,
                codes: Vec::new(),
                error: Some(err.to_string()),
            };
        }
    };
    let (width, height) = pixels.dimensions();
    if width == 0 || height == 0 {
        return QrDecodedFileReport {
            input: path.to_string(),
            width,
            height,
            codes: Vec::new(),
            error: Some("图片尺寸为空".to_string()),
        };
    }

    let luma = rgba_to_white_composited_luma(&pixels);
    let mut codes = scan_luma_for_qr(&luma, width, height, 1);

    // 尝试反相亮度以识别暗黑模式白底码（白点黑底）
    if codes.is_empty() {
        let inverted: Vec<u8> = luma.iter().map(|&val| 255u8.saturating_sub(val)).collect();
        codes = scan_luma_for_qr(&inverted, width, height, 1);
    }

    // 低分辨率小图 2× 双线性放大重扫，显著提高小截图扫码成功率
    if codes.is_empty() && width.max(height) < 720 {
        let scaled = imageops::resize(
            &pixels,
            width * 2,
            height * 2,
            imageops::FilterType::Triangle,
        );
        let scaled_luma = rgba_to_white_composited_luma(&scaled);
        codes = scan_luma_for_qr(&scaled_luma, width * 2, height * 2, 2);
        if codes.is_empty() {
            let scaled_inv: Vec<u8> = scaled_luma
                .iter()
                .map(|&val| 255u8.saturating_sub(val))
                .collect();
            codes = scan_luma_for_qr(&scaled_inv, width * 2, height * 2, 2);
        }
    }

    QrDecodedFileReport {
        input: path.to_string(),
        width,
        height,
        codes,
        error: None,
    }
}

fn rgba_to_white_composited_luma(pixels: &RgbaImage) -> Vec<u8> {
    let (width, height) = pixels.dimensions();
    let mut out = Vec::with_capacity((width as usize) * (height as usize));
    for px in pixels.pixels() {
        let alpha = u16::from(px.0[3]);
        let (red, green, blue) = if alpha == 255 {
            (u16::from(px.0[0]), u16::from(px.0[1]), u16::from(px.0[2]))
        } else if alpha == 0 {
            (255u16, 255u16, 255u16)
        } else {
            let inv = 255 - alpha;
            (
                (u16::from(px.0[0]) * alpha + 255 * inv) / 255,
                (u16::from(px.0[1]) * alpha + 255 * inv) / 255,
                (u16::from(px.0[2]) * alpha + 255 * inv) / 255,
            )
        };
        out.push(((77 * red + 150 * green + 29 * blue) >> 8) as u8);
    }
    out
}

fn scan_luma_for_qr(luma: &[u8], width: u32, height: u32, scale_divisor: i32) -> Vec<QrDecodedItem> {
    let width_usize = width as usize;
    let height_usize = height as usize;
    let mut prepared =
        rqrr::PreparedImage::prepare_from_greyscale(width_usize, height_usize, |pos_x, pos_y| {
            luma[pos_y * width_usize + pos_x]
        });
    let grids = prepared.detect_grids();
    let mut results = Vec::new();
    for grid in grids {
        if let Ok((meta, content)) = grid.decode() {
            let corners = [
                (grid.bounds[0].x / scale_divisor, grid.bounds[0].y / scale_divisor),
                (grid.bounds[1].x / scale_divisor, grid.bounds[1].y / scale_divisor),
                (grid.bounds[2].x / scale_divisor, grid.bounds[2].y / scale_divisor),
                (grid.bounds[3].x / scale_divisor, grid.bounds[3].y / scale_divisor),
            ];
            results.push(QrDecodedItem {
                text: content,
                version: meta.version.0,
                ec_level: meta.ecc_level,
                corners,
            });
        }
    }
    results
}

/// 将多张二维码成品图按 `cols × rows` 拼版排版到标准 A4 多页打印 PDF（支持裁切虚线参考线）；
/// 当 `fit_page = true` 且仅单张图时，页面按卡片自身长宽比贴合尺寸输出（适合单码高清 PDF 卡片）
pub fn build_a4_qr_sheet_pdf(
    image_paths: &[String],
    output_pdf: &str,
    cols: u32,
    rows: u32,
    cut_lines: bool,
    fit_page: bool,
) -> Result<QrSheetReport, EngineError> {
    if image_paths.is_empty() {
        return Err(EngineError::Message("至少需要一张二维码图片才能生成 A4 拼版 PDF".to_string()));
    }
    let cols = if fit_page { 1 } else { cols.clamp(1, 8) };
    let rows = if fit_page { 1 } else { rows.clamp(1, 12) };
    let per_page = (cols as usize) * (rows as usize);

    // 预解码并白底平铺为 FlateDecode RGB XObject 载荷
    let mut decoded_items: Vec<(u32, u32, Vec<u8>)> = Vec::with_capacity(image_paths.len());
    for img_path in image_paths {
        let rgba = super::decode_oriented_rgba(img_path)?;
        let (img_width, img_height) = rgba.dimensions();
        if img_width == 0 || img_height == 0 {
            continue;
        }
        let mut rgb = Vec::with_capacity((img_width as usize) * (img_height as usize) * 3);
        for px in rgba.pixels() {
            let alpha = u16::from(px.0[3]);
            if alpha == 255 {
                rgb.push(px.0[0]);
                rgb.push(px.0[1]);
                rgb.push(px.0[2]);
            } else if alpha == 0 {
                rgb.extend_from_slice(&[255, 255, 255]);
            } else {
                let inv = 255 - alpha;
                rgb.push(((u16::from(px.0[0]) * alpha + 255 * inv) / 255) as u8);
                rgb.push(((u16::from(px.0[1]) * alpha + 255 * inv) / 255) as u8);
                rgb.push(((u16::from(px.0[2]) * alpha + 255 * inv) / 255) as u8);
            }
        }
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
        encoder
            .write_all(&rgb)
            .map_err(|err| EngineError::Message(format!("压缩 PDF 图片流失败: {err}")))?;
        let compressed = encoder
            .finish()
            .map_err(|err| EngineError::Message(format!("收尾 PDF 图片流失败: {err}")))?;
        decoded_items.push((img_width, img_height, compressed));
    }
    if decoded_items.is_empty() {
        return Err(EngineError::Message("未读到任何有效二维码图片".to_string()));
    }

    let mut doc = PdfDocument::with_version("1.5");
    let pages_id = doc.new_object_id();
    let mut page_ids = Vec::new();

    for page_slice in decoded_items.chunks(per_page) {
        let (page_w, page_h) = if fit_page {
            let (img_w, img_h, _) = page_slice[0];
            let target_w = A4_WIDTH_PT;
            let target_h = (target_w * f64::from(img_h) / f64::from(img_w)).clamp(120.0, 2400.0);
            (target_w, target_h)
        } else {
            (A4_WIDTH_PT, A4_HEIGHT_PT)
        };
        let margin_pt = if fit_page { 0.0 } else { SHEET_MARGIN_PT };
        let gap_pt = if fit_page { 0.0 } else { SHEET_GAP_PT };
        let usable_w = page_w - margin_pt * 2.0 - gap_pt * f64::from(cols - 1);
        let usable_h = page_h - margin_pt * 2.0 - gap_pt * f64::from(rows - 1);
        let cell_w = usable_w / f64::from(cols);
        let cell_h = usable_h / f64::from(rows);

        let mut xobjects = Dictionary::new();
        let mut content = String::new();

        for (slot_idx, (img_w, img_h, compressed)) in page_slice.iter().enumerate() {
            let col = (slot_idx % (cols as usize)) as f64;
            let row = (slot_idx / (cols as usize)) as f64;
            let cell_x = margin_pt + col * (cell_w + gap_pt);
            let cell_top = page_h - margin_pt - row * (cell_h + gap_pt);
            let cell_y = cell_top - cell_h;

            let img_dict = Dictionary::from_iter(vec![
                ("Type", Object::Name(b"XObject".to_vec())),
                ("Subtype", Object::Name(b"Image".to_vec())),
                ("Width", Object::Integer(i64::from(*img_w))),
                ("Height", Object::Integer(i64::from(*img_h))),
                ("ColorSpace", Object::Name(b"DeviceRGB".to_vec())),
                ("BitsPerComponent", Object::Integer(8)),
                ("Filter", Object::Name(b"FlateDecode".to_vec())),
            ]);
            let img_id = doc.add_object(Stream::new(img_dict, compressed.clone()));
            let res_name = format!("Im{slot_idx}");
            xobjects.set(res_name.as_bytes().to_vec(), Object::Reference(img_id));

            let scale = (cell_w / f64::from(*img_w)).min(cell_h / f64::from(*img_h));
            let draw_w = f64::from(*img_w) * scale;
            let draw_h = f64::from(*img_h) * scale;
            let draw_x = cell_x + (cell_w - draw_w) / 2.0;
            let draw_y = cell_y + (cell_h - draw_h) / 2.0;
            content.push_str(&format!(
                "q {draw_w:.2} 0 0 {draw_h:.2} {draw_x:.2} {draw_y:.2} cm /{res_name} Do Q\n"
            ));
        }

        if cut_lines && !fit_page {
            content.push_str("q 0.78 0.80 0.84 RG 0.5 w [3 3] 0 d\n");
            for col_idx in 1..cols {
                let guide_x =
                    margin_pt + f64::from(col_idx) * cell_w + (f64::from(col_idx) - 0.5) * gap_pt;
                content.push_str(&format!(
                    "{guide_x:.2} {y_start:.2} m {guide_x:.2} {y_end:.2} l S\n",
                    y_start = margin_pt / 2.0,
                    y_end = page_h - margin_pt / 2.0
                ));
            }
            for row_idx in 1..rows {
                let guide_y = page_h
                    - margin_pt
                    - f64::from(row_idx) * cell_h
                    - (f64::from(row_idx) - 0.5) * gap_pt;
                content.push_str(&format!(
                    "{x_start:.2} {guide_y:.2} m {x_end:.2} {guide_y:.2} l S\n",
                    x_start = margin_pt / 2.0,
                    x_end = page_w - margin_pt / 2.0
                ));
            }
            content.push_str("Q\n");
        }

        let content_id = doc.add_object(Stream::new(Dictionary::new(), content.into_bytes()));
        let resources = Dictionary::from_iter(vec![("XObject", Object::Dictionary(xobjects))]);
        let page_id = doc.add_object(Dictionary::from_iter(vec![
            ("Type", Object::Name(b"Page".to_vec())),
            ("Parent", Object::Reference(pages_id)),
            (
                "MediaBox",
                Object::Array(vec![
                    Object::Real(0.0),
                    Object::Real(0.0),
                    Object::Real(page_w),
                    Object::Real(page_h),
                ]),
            ),
            ("Resources", Object::Dictionary(resources)),
            ("Contents", Object::Reference(content_id)),
        ]));
        page_ids.push(Object::Reference(page_id));
    }

    let page_count = page_ids.len();
    doc.objects.insert(
        pages_id,
        Object::Dictionary(Dictionary::from_iter(vec![
            ("Type", Object::Name(b"Pages".to_vec())),
            ("Kids", Object::Array(page_ids)),
            ("Count", Object::Integer(page_count as i64)),
        ])),
    );
    let catalog_id = doc.add_object(Dictionary::from_iter(vec![
        ("Type", Object::Name(b"Catalog".to_vec())),
        ("Pages", Object::Reference(pages_id)),
    ]));
    doc.trailer.set("Root", Object::Reference(catalog_id));

    let staged = crate::office::staged::StagedOutput::new(output_pdf);
    let mut pdf_bytes = Vec::new();
    doc.save_to(&mut pdf_bytes)
        .map_err(|err| EngineError::Message(format!("序列化 A4 拼版 PDF 失败: {err}")))?;
    std::fs::write(staged.temp_path(), &pdf_bytes)
        .map_err(|err| EngineError::Message(format!("写入 A4 拼版 PDF 失败: {err}")))?;
    staged.commit().map_err(EngineError::Message)?;

    Ok(QrSheetReport {
        output: output_pdf.to_string(),
        item_count: decoded_items.len(),
        page_count,
        cols,
        rows,
        size_bytes: i64::try_from(pdf_bytes.len()).unwrap_or(i64::MAX),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_encode_decode_version_lock_multi_and_a4_sheet() {
        // 1. 矩阵编码与版本锁定
        let auto_mat = encode_qr_matrix("https://zpack.example/测试", QrEcLevel::M, None).unwrap();
        assert!(auto_mat.size >= 21);
        let locked = encode_qr_matrix("hello", QrEcLevel::H, Some(4)).unwrap();
        assert_eq!(locked.version, 4);
        assert_eq!(locked.size, 33);
        assert!(encode_qr_matrix(&"x".repeat(200), QrEcLevel::H, Some(1)).is_err());

        // 2. 写出 PNG 与矢量 SVG/PDF 并离线回解
        let temp_dir = crate::tools::make_temp_dir("", "zpack-qr-test-").unwrap();
        let _cleanup = crate::office::staged::RemoveTreeOnDrop::new(temp_dir.clone());
        let png1 = temp_dir.join("qr1.png").to_string_lossy().into_owned();
        let png2 = temp_dir.join("qr2.png").to_string_lossy().into_owned();
        let svg1 = temp_dir.join("qr1.svg").to_string_lossy().into_owned();
        let pdf1 = temp_dir.join("qr1.pdf").to_string_lossy().into_owned();

        let opts = QrEncodeOptions {
            size_px: 320,
            ..QrEncodeOptions::default()
        };
        let rep_png = encode_qr_file("WIFI:T:WPA;S:ZpackNet;P:12345678;;", &png1, &opts).unwrap();
        assert_eq!(rep_png.format, "png");
        let rep_svg = encode_qr_file("zpack-svg", &svg1, &opts).unwrap();
        assert_eq!(rep_svg.format, "svg");
        let rep_pdf = encode_qr_file("zpack-pdf", &pdf1, &opts).unwrap();
        assert_eq!(rep_pdf.format, "pdf");
        assert!(PdfDocument::load(&pdf1).is_ok());

        // 反相暗黑二维码也能自动回解
        let dark_opts = QrEncodeOptions {
            size_px: 320,
            fg_hex: "#FFFFFF".to_string(),
            bg_hex: Some("#0F172A".to_string()),
            ..QrEncodeOptions::default()
        };
        encode_qr_file("dark-mode-qr", &png2, &dark_opts).unwrap();

        let decoded = decode_qr_images(&[png1.clone(), png2.clone()]);
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded[0].codes.len(), 1);
        assert_eq!(decoded[0].codes[0].text, "WIFI:T:WPA;S:ZpackNet;P:12345678;;");
        assert_eq!(decoded[1].codes.len(), 1);
        assert_eq!(decoded[1].codes[0].text, "dark-mode-qr");

        // 3. 单图双码并发识别
        let img1 = image::open(&png1).unwrap().to_rgba8();
        let img2 = image::open(&png2).unwrap().to_rgba8();
        let mut combined = RgbaImage::from_pixel(700, 360, Rgba([255, 255, 255, 255]));
        imageops::overlay(&mut combined, &img1, 10, 20);
        // 用白底版 img1 再放一个不同内容在右侧
        let png3 = temp_dir.join("qr3.png").to_string_lossy().into_owned();
        encode_qr_file("second-code-右", &png3, &opts).unwrap();
        let img3 = image::open(&png3).unwrap().to_rgba8();
        imageops::overlay(&mut combined, &img3, 360, 20);
        let multi_path = temp_dir.join("multi.png").to_string_lossy().into_owned();
        combined.save(&multi_path).unwrap();
        let _ = img2;
        let multi_dec = decode_qr_images(&[multi_path]);
        assert_eq!(multi_dec[0].codes.len(), 2);

        // 4. A4 多码拼版打印 PDF + 单卡贴合 PDF
        let sheet_pdf = temp_dir.join("sheet.pdf").to_string_lossy().into_owned();
        let sheet_rep =
            build_a4_qr_sheet_pdf(&[png1.clone(), png2, png3], &sheet_pdf, 2, 2, true, false)
                .unwrap();
        assert_eq!(sheet_rep.page_count, 1);
        assert_eq!(sheet_rep.item_count, 3);
        let loaded_pdf = PdfDocument::load(&sheet_pdf).unwrap();
        assert_eq!(loaded_pdf.get_pages().len(), 1);

        let fit_pdf = temp_dir.join("fit.pdf").to_string_lossy().into_owned();
        let fit_rep = build_a4_qr_sheet_pdf(&[png1], &fit_pdf, 1, 1, false, true).unwrap();
        assert_eq!(fit_rep.page_count, 1);
        assert!(PdfDocument::load(&fit_pdf).is_ok());
    }
}
