//! 图片编辑扩展：像素裁切 (`crop`)、图片/文字水印 (`watermark`) 与调色滤镜 (`filter`)。
//!
//! 全部纯 Rust（基于 `image` crate），输出格式与质量语义复用 [`super::codec`]。

use image::{Rgba, RgbaImage, imageops};

use crate::archive::EngineError;
use crate::contract::gopath;

use super::codec::{self, is_supported_output, normalize_format};
use super::{CREATE_FILE_MODE, DEFAULT_QUALITY, ImageResult};

/// 水印九宫格锚点
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WatermarkPosition {
    TopLeft,
    TopCenter,
    TopRight,
    CenterLeft,
    Center,
    CenterRight,
    BottomLeft,
    BottomCenter,
    #[default]
    BottomRight,
    Tile,
}

impl WatermarkPosition {
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "top-left" | "tl" => Some(Self::TopLeft),
            "top-center" | "top" | "tc" => Some(Self::TopCenter),
            "top-right" | "tr" => Some(Self::TopRight),
            "center-left" | "left" | "cl" => Some(Self::CenterLeft),
            "center" | "c" => Some(Self::Center),
            "center-right" | "right" | "cr" => Some(Self::CenterRight),
            "bottom-left" | "bl" => Some(Self::BottomLeft),
            "bottom-center" | "bottom" | "bc" => Some(Self::BottomCenter),
            "bottom-right" | "br" => Some(Self::BottomRight),
            "tile" | "repeat" => Some(Self::Tile),
            _ => None,
        }
    }
}

/// 水印参数
#[derive(Debug, Clone)]
pub struct WatermarkOptions {
    /// 水印图片路径（与 `text` 二选一；图片支持任意 RGBA 透明 PNG）
    pub watermark_image: Option<String>,
    /// 纯 ASCII 内置点阵文字水印（复杂中文字体水印推荐由前端 Canvas 渲染 PNG 传 `watermark_image`）
    pub text: Option<String>,
    pub position: WatermarkPosition,
    /// 不透明度 1..=100
    pub opacity: u8,
    /// 图片水印宽度占底图宽度的百分比（5..=100，0 = 原尺寸）
    pub scale_percent: u8,
    /// 距边缘留白（像素）
    pub margin: u32,
    /// 输出质量（JPEG / WebP / AVIF 1..=100，0 = 缺省 92）
    pub quality: i64,
    /// 保留 JPEG EXIF 元数据（Orientation 自动复位为 1）
    pub keep_exif: bool,
}

impl Default for WatermarkOptions {
    fn default() -> Self {
        Self {
            watermark_image: None,
            text: None,
            position: WatermarkPosition::BottomRight,
            opacity: 70,
            scale_percent: 22,
            margin: 24,
            quality: 0,
            keep_exif: false,
        }
    }
}

/// 图片调色与滤镜参数
#[derive(Debug, Clone, Default)]
pub struct FilterOptions {
    pub grayscale: bool,
    pub invert: bool,
    pub sepia: bool,
    /// 亮度增量 (-100..=100)
    pub brightness: i32,
    /// 对比度 (-100..=100)
    pub contrast: f32,
    /// 饱和度 (-100..=100，0 = 不变，-100 = 全灰，+100 = 双倍鲜艳)
    pub saturation: f32,
    /// 色相旋转角度 (-180..=180)
    pub hue: i32,
    /// 高斯模糊半径 (0.0..=20.0)
    pub blur: f32,
    /// 锐化强度 (0.0..=10.0)
    pub sharpen: f32,
    /// 输出质量（JPEG / WebP / AVIF 1..=100，0 = 缺省 92）
    pub quality: i64,
    /// 保留 JPEG EXIF 元数据
    pub keep_exif: bool,
}

impl FilterOptions {
    pub fn is_noop(&self) -> bool {
        !self.grayscale
            && !self.invert
            && !self.sepia
            && self.brightness == 0
            && self.contrast.abs() < 1e-4
            && self.saturation.abs() < 1e-4
            && self.hue == 0
            && self.blur <= 0.0
            && self.sharpen <= 0.0
    }
}

/// 像素裁切：从观看态像素裁下 `(x, y, width, height)`
pub fn crop(
    input: &str,
    output: &str,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    quality: i64,
) -> Result<ImageResult, EngineError> {
    crop_with_exif(input, output, x, y, width, height, quality, false)
}

#[allow(clippy::too_many_arguments)]
pub fn crop_with_exif(
    input: &str,
    output: &str,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    quality: i64,
    keep_exif: bool,
) -> Result<ImageResult, EngineError> {
    let target_format = resolve_output_format(output)?;
    let original_size = file_size(input);
    let decoded = codec::read_oriented(input)?;
    let (img_width, img_height) = decoded.pixels.dimensions();

    if width == 0 || height == 0 {
        return Err(EngineError::Message("裁切宽高必须大于 0".to_string()));
    }
    if x >= img_width || y >= img_height {
        return Err(EngineError::Message(format!(
            "裁切起点 ({x}, {y}) 超出原图尺寸 ({img_width}×{img_height})"
        )));
    }
    let clamped_w = width.min(img_width - x);
    let clamped_h = height.min(img_height - y);
    let cropped = imageops::crop_imm(&decoded.pixels, x, y, clamped_w, clamped_h).to_image();

    save_result(
        input,
        output,
        decoded.format,
        &target_format,
        &cropped,
        original_size,
        quality,
        keep_exif,
    )
}

/// 叠加图片或内置文字水印
pub fn watermark(
    input: &str,
    output: &str,
    options: &WatermarkOptions,
) -> Result<ImageResult, EngineError> {
    let target_format = resolve_output_format(output)?;
    let original_size = file_size(input);
    let decoded = codec::read_oriented(input)?;
    let mut base = decoded.pixels;
    let (base_w, base_h) = base.dimensions();

    let mut mark = if let Some(wm_path) = options.watermark_image.as_deref() {
        let loaded = codec::read_oriented(wm_path)?.pixels;
        if options.scale_percent > 0 {
            let target_w = ((u64::from(base_w) * u64::from(options.scale_percent)) / 100)
                .clamp(16, u64::from(base_w)) as u32;
            let ratio = f64::from(target_w) / f64::from(loaded.width().max(1));
            let target_h = ((f64::from(loaded.height()) * ratio).round() as u32).max(1);
            imageops::resize(&loaded, target_w, target_h, imageops::FilterType::Lanczos3)
        } else {
            loaded
        }
    } else if let Some(text) = options.text.as_deref().filter(|t| !t.trim().is_empty()) {
        render_ascii_banner(text.trim(), base_w)
    } else {
        return Err(EngineError::Message(
            "需要 --image <水印图片> 或 --text <水印文字>".to_string(),
        ));
    };

    apply_opacity(&mut mark, options.opacity);
    let (mark_w, mark_h) = mark.dimensions();

    if options.position == WatermarkPosition::Tile {
        let step_x = (mark_w + options.margin.max(32)).max(1);
        let step_y = (mark_h + options.margin.max(32)).max(1);
        let mut pos_y = options.margin;
        while pos_y < base_h {
            let mut pos_x = options.margin;
            while pos_x < base_w {
                imageops::overlay(&mut base, &mark, i64::from(pos_x), i64::from(pos_y));
                pos_x = pos_x.saturating_add(step_x);
            }
            pos_y = pos_y.saturating_add(step_y);
        }
    } else {
        let (pos_x, pos_y) = anchor_coords(base_w, base_h, mark_w, mark_h, options.margin, options.position);
        imageops::overlay(&mut base, &mark, pos_x, pos_y);
    }

    save_result(
        input,
        output,
        decoded.format,
        &target_format,
        &base,
        original_size,
        options.quality,
        options.keep_exif,
    )
}

/// 图片调色与滤镜
pub fn filter(
    input: &str,
    output: &str,
    options: &FilterOptions,
) -> Result<ImageResult, EngineError> {
    if options.is_noop() {
        return Err(EngineError::Message(
            "至少指定一项滤镜参数（--grayscale / --invert / --sepia / --brightness / --contrast / --saturation / --hue / --blur / --sharpen）"
                .to_string(),
        ));
    }
    let target_format = resolve_output_format(output)?;
    let original_size = file_size(input);
    let decoded = codec::read_oriented(input)?;
    let mut pixels = decoded.pixels;

    if options.brightness != 0 {
        // -100..=100 映射到 -128..=128 像素偏移
        let delta = ((f64::from(options.brightness.clamp(-100, 100))) * 1.28).round() as i32;
        pixels = imageops::brighten(&pixels, delta);
    }
    if options.contrast.abs() >= 1e-4 {
        pixels = imageops::contrast(&pixels, options.contrast.clamp(-100.0, 100.0));
    }
    if options.saturation.abs() >= 1e-4 {
        let factor = 1.0 + f64::from(options.saturation.clamp(-100.0, 100.0)) / 100.0;
        for pixel in pixels.pixels_mut() {
            let [r, g, b, a] = pixel.0;
            let luma = 0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b);
            let nr = (luma + (f64::from(r) - luma) * factor).round().clamp(0.0, 255.0) as u8;
            let ng = (luma + (f64::from(g) - luma) * factor).round().clamp(0.0, 255.0) as u8;
            let nb = (luma + (f64::from(b) - luma) * factor).round().clamp(0.0, 255.0) as u8;
            *pixel = Rgba([nr, ng, nb, a]);
        }
    }
    if options.hue != 0 {
        pixels = imageops::huerotate(&pixels, options.hue.clamp(-180, 180));
    }
    if options.grayscale {
        for pixel in pixels.pixels_mut() {
            let [r, g, b, a] = pixel.0;
            let luma = (0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b))
                .round()
                .clamp(0.0, 255.0) as u8;
            *pixel = Rgba([luma, luma, luma, a]);
        }
    }
    if options.sepia {
        for pixel in pixels.pixels_mut() {
            let [r, g, b, a] = pixel.0;
            let rf = f64::from(r);
            let gf = f64::from(g);
            let bf = f64::from(b);
            let out_r = (0.393 * rf + 0.769 * gf + 0.189 * bf).clamp(0.0, 255.0) as u8;
            let out_g = (0.349 * rf + 0.686 * gf + 0.168 * bf).clamp(0.0, 255.0) as u8;
            let out_b = (0.272 * rf + 0.534 * gf + 0.131 * bf).clamp(0.0, 255.0) as u8;
            *pixel = Rgba([out_r, out_g, out_b, a]);
        }
    }
    if options.invert {
        for pixel in pixels.pixels_mut() {
            let [r, g, b, a] = pixel.0;
            *pixel = Rgba([255 - r, 255 - g, 255 - b, a]);
        }
    }
    if options.blur > 0.0 {
        pixels = imageops::blur(&pixels, options.blur.clamp(0.1, 20.0));
    }
    if options.sharpen > 0.0 {
        let sigma = options.sharpen.clamp(0.2, 10.0);
        pixels = imageops::unsharpen(&pixels, sigma, 2);
    }

    save_result(
        input,
        output,
        decoded.format,
        &target_format,
        &pixels,
        original_size,
        options.quality,
        options.keep_exif,
    )
}

fn resolve_output_format(output: &str) -> Result<String, EngineError> {
    let ext = gopath::ext(output).trim_start_matches('.').to_lowercase();
    if ext.is_empty() || !is_supported_output(&ext) {
        return Err(EngineError::Message(format!(
            "不支持的输出格式: .{ext}（支持 jpg/png/webp/bmp/tiff/gif/ico/tga/pcx/avif）"
        )));
    }
    Ok(normalize_format(&ext))
}

#[allow(clippy::too_many_arguments)]
fn save_result(
    input: &str,
    output: &str,
    source_format: &str,
    target_format: &str,
    pixels: &RgbaImage,
    original_size: i64,
    quality: i64,
    keep_exif: bool,
) -> Result<ImageResult, EngineError> {
    let quality_byte = if (1..=100).contains(&quality) {
        quality as u8
    } else {
        DEFAULT_QUALITY as u8
    };
    let exif_payload = (keep_exif && target_format == "jpg")
        .then(|| super::exif::extract_normalized_jpeg_exif(input))
        .flatten();
    let encoded = codec::encode_image_for_output(
        pixels,
        target_format,
        quality_byte,
        Some(output),
        exif_payload.as_deref(),
    )?;
    codec::write_file(output, &encoded, CREATE_FILE_MODE)?;
    let (width, height) = pixels.dimensions();
    Ok(ImageResult::new(
        input,
        output,
        source_format,
        target_format,
        (width, height),
        (
            original_size,
            i64::try_from(encoded.len()).unwrap_or(i64::MAX),
        ),
    ))
}

fn file_size(path: &str) -> i64 {
    std::fs::metadata(path)
        .ok()
        .and_then(|meta| i64::try_from(meta.len()).ok())
        .unwrap_or(0)
}

fn apply_opacity(image: &mut RgbaImage, opacity: u8) {
    let factor = u16::from(opacity.clamp(1, 100));
    if factor == 100 {
        return;
    }
    for pixel in image.pixels_mut() {
        pixel.0[3] = ((u16::from(pixel.0[3]) * factor + 50) / 100) as u8;
    }
}

fn anchor_coords(
    base_w: u32,
    base_h: u32,
    mark_w: u32,
    mark_h: u32,
    margin: u32,
    position: WatermarkPosition,
) -> (i64, i64) {
    let left = i64::from(margin);
    let center_x = (i64::from(base_w) - i64::from(mark_w)) / 2;
    let right = (i64::from(base_w) - i64::from(mark_w) - i64::from(margin)).max(0);
    let top = i64::from(margin);
    let center_y = (i64::from(base_h) - i64::from(mark_h)) / 2;
    let bottom = (i64::from(base_h) - i64::from(mark_h) - i64::from(margin)).max(0);
    match position {
        WatermarkPosition::TopLeft => (left, top),
        WatermarkPosition::TopCenter => (center_x, top),
        WatermarkPosition::TopRight => (right, top),
        WatermarkPosition::CenterLeft => (left, center_y),
        WatermarkPosition::Center => (center_x, center_y),
        WatermarkPosition::CenterRight => (right, center_y),
        WatermarkPosition::BottomLeft => (left, bottom),
        WatermarkPosition::BottomCenter => (center_x, bottom),
        WatermarkPosition::BottomRight | WatermarkPosition::Tile => (right, bottom),
    }
}

/// 轻量内置 5×7 像素点阵横幅（纯 Rust 零字体依赖，CLI `--text` 快捷水印用；深色半透明底+白字）
fn render_ascii_banner(text: &str, base_width: u32) -> RgbaImage {
    let scale = (base_width / 260).clamp(2, 6);
    let chars: Vec<char> = text.chars().collect();
    let char_w = 6 * scale;
    let char_h = 7 * scale;
    let pad_x = 4 * scale;
    let pad_y = 3 * scale;
    let width = (chars.len() as u32).saturating_mul(char_w).saturating_add(pad_x * 2).max(16);
    let height = char_h + pad_y * 2;
    let mut canvas = RgbaImage::from_pixel(width, height, Rgba([0, 0, 0, 110]));
    for (idx, ch) in chars.iter().enumerate() {
        let glyph = ascii_glyph_5x7(*ch);
        let origin_x = pad_x + (idx as u32) * char_w;
        for (row_idx, bits) in glyph.iter().enumerate() {
            for col_idx in 0..5u32 {
                if (bits >> (4 - col_idx)) & 1 == 1 {
                    for dy in 0..scale {
                        for dx in 0..scale {
                            let px = origin_x + col_idx * scale + dx;
                            let py = pad_y + (row_idx as u32) * scale + dy;
                            if px < width && py < height {
                                canvas.put_pixel(px, py, Rgba([255, 255, 255, 255]));
                            }
                        }
                    }
                }
            }
        }
    }
    canvas
}

/// 精简 5×7 ASCII 点阵字形（覆盖大写字母、数字与常见标点）
fn ascii_glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1C, 0x12, 0x11, 0x11, 0x11, 0x12, 0x1C],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x12, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x1B, 0x11],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        '@' => [0x0E, 0x11, 0x17, 0x15, 0x17, 0x10, 0x0E],
        ' ' => [0x00; 7],
        _ => [0x0E, 0x11, 0x02, 0x04, 0x04, 0x00, 0x04],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ico_tga_crop_watermark_and_filter_work_end_to_end() {
        let dir = std::env::temp_dir().join(format!("zpack-img-edit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建目录");

        let src = dir.join("base.png");
        let base = RgbaImage::from_pixel(128, 96, Rgba([200, 100, 50, 255]));
        base.save(&src).expect("写底图");

        // ICO 多尺寸写出
        let ico_path = dir.join("app.ico");
        let ico_res = crate::image::convert(
            &src.to_string_lossy(),
            &ico_path.to_string_lossy(),
            0,
        )
        .expect("转 ICO");
        assert_eq!(ico_res.target_format, "ico");
        let ico_bytes = std::fs::read(&ico_path).expect("读 ICO");
        assert_eq!(&ico_bytes[0..4], &[0, 0, 1, 0]);

        // TGA 写出
        let tga_path = dir.join("out.tga");
        let tga_res = crate::image::convert(
            &src.to_string_lossy(),
            &tga_path.to_string_lossy(),
            0,
        )
        .expect("转 TGA");
        assert_eq!(tga_res.target_format, "tga");
        let tga_bytes = std::fs::read(&tga_path).expect("读 TGA");
        assert_eq!(tga_bytes[2], 2);

        // 裁切
        let crop_path = dir.join("cropped.png");
        let crop_res = crop(
            &src.to_string_lossy(),
            &crop_path.to_string_lossy(),
            10,
            20,
            50,
            40,
            92,
        )
        .expect("裁切");
        assert_eq!((crop_res.width, crop_res.height), (50, 40));

        // 水印
        let wm_path = dir.join("watermarked.png");
        let wm_res = watermark(
            &src.to_string_lossy(),
            &wm_path.to_string_lossy(),
            &WatermarkOptions {
                text: Some("ZPACK".to_string()),
                ..WatermarkOptions::default()
            },
        )
        .expect("文字水印");
        assert_eq!((wm_res.width, wm_res.height), (128, 96));

        // 滤镜（灰度）
        let gray_path = dir.join("gray.png");
        let gray_res = filter(
            &src.to_string_lossy(),
            &gray_path.to_string_lossy(),
            &FilterOptions {
                grayscale: true,
                ..FilterOptions::default()
            },
        )
        .expect("灰度滤镜");
        assert_eq!((gray_res.width, gray_res.height), (128, 96));
        let gray_img = codec::read_oriented(&gray_path.to_string_lossy()).expect("读灰度图");
        let px = gray_img.pixels.get_pixel(0, 0).0;
        assert_eq!(px[0], px[1]);
        assert_eq!(px[1], px[2]);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
