//! 图片引擎：解码 / 编码 / EXIF 定向 / 缩放 / 几何变换 / 拼接 / 目标体积压缩 / 新建占位图。
//!
//! 对应 Go 侧的 `image/` 包。成功输出的 JSON 键序逐字段对齐（[`ImageResult::to_json`] 等）；
//! 行为上的有意差异记在 SPEC §3.5 与差分用例的 skip 理由里。
//!
//! 这里不碰 stdout、不退出进程：错误经 [`EngineError`] 返回，过程日志经回调注入。

mod codec;
pub(crate) mod design_formats;
pub mod edit;
mod exif;
mod extra_codecs;
mod geometry;
mod headers;
pub(crate) mod heic_write;
mod heifmeta;
mod libav;
mod livephoto;
mod newblank;
pub mod ocr;
mod ocr_builtin;
pub mod qr;
mod rawpixels;
pub mod svg;
mod target;
mod tiffgap;
mod tiffmeta;

pub use livephoto::{
    LivePhotoInfo, LivePhotoKind, LivePhotoMakeOptions, LivePhotoMakeReport, LivePhotoMakeTarget,
    create_live_photo, detect_live_photo, extract_live_photo_video,
};

pub use newblank::{DEFAULT_PPI, parse_color_spec, parse_size_spec};
pub use target::Priority;

use image::{RgbaImage, imageops};

use crate::archive::EngineError;
use crate::contract::gopath;
use crate::contract::json::Json;
use crate::media::toolprocess::ToolRunner;

use codec::{DecodedImage, is_supported_output, normalize_format};

/// convert 的缺省 JPEG 质量（保真优先——压缩另有缺省）
pub const DEFAULT_QUALITY: i64 = 92;

/// compress 的缺省质量（瘦身优先）
pub const COMPRESS_QUALITY: i64 = 80;

/// 输出格式白名单（报错引导的文案里用的顺序）
const SUPPORTED_OUTPUTS_TEXT: &str = "jpg/jpeg/png/gif/bmp/tiff/webp";

/// 新文件的权限位（Go `os.Create` 的 0666，受 umask 约束）
const CREATE_FILE_MODE: u32 = 0o666;

/// 1 英寸 = 2.54 厘米
const CM_PER_INCH: f64 = 2.54;

/// 物理尺寸模式缺省像素密度（300 = 印刷质量标准——人眼阅读距离的分辨极限）
const PHYSICAL_DEFAULT_PPI: i64 = 300;

/// 解 HEIC / HDR 要起的工具子进程（可执行文件 + 内部命令 `zpack __ffmpeg` / `__ffprobe`）。
/// 嵌在别的程序里跑引擎的宿主（GUI）用 [`set_tool_runner`] 指到 CLI；没设就用引擎所在进程的可执行文件
static TOOL_RUNNER: std::sync::OnceLock<ToolRunner> = std::sync::OnceLock::new();

/// HEIC 家族的扩展名（这一类的 `image info` 另报 Live Photo 配对视频的状态）
const HEIC_EXTENSIONS: [&str; 3] = [".avif", ".heic", ".heif"];

/// 这条路径的图片要内置 FFmpeg 才解得了（HEIC 家族与 HDR 家族）
pub fn needs_libav(path: &str) -> bool {
    libav::handles(path)
}

/// 指定解 HEIC / HDR 时拉起的 CLI 可执行文件（见 [`TOOL_RUNNER`]）；只认第一次
pub fn set_tool_runner(runner: ToolRunner) {
    let _ = TOOL_RUNNER.set(runner);
}

/// 改一次 HEIC / HDR / 长尾的解码（含探测）最多等多久；缺省两分钟，只认第一次设的。
/// 解码器碰到截断的输入可能一直转下去（截断的 JPEG XL 实测如此）
pub fn set_decode_time_limit(limit: std::time::Duration) {
    libav::set_decode_time_limit(limit);
}

/// 起工具子进程的运行器
pub(crate) fn tool_runner() -> Result<ToolRunner, EngineError> {
    match TOOL_RUNNER.get() {
        Some(runner) => Ok(runner.clone()),
        None => ToolRunner::current().map_err(EngineError::Message),
    }
}

/// 跨引擎复用：按 EXIF 定向解码为观看态 RGBA8（供 PDF 图片合成等模块使用）
pub(crate) fn decode_oriented_rgba(path: &str) -> Result<RgbaImage, EngineError> {
    codec::read_oriented(path).map(|decoded| decoded.pixels)
}

/// 跨引擎复用：将 RGBA8 像素平铺在纯白底色上编码为 JPEG 字节（PDF 不透明贴图与重压用）
pub(crate) fn encode_jpeg_over_white(
    pixels: &RgbaImage,
    quality: u8,
) -> Result<Vec<u8>, EngineError> {
    let (width, height) = pixels.dimensions();
    let mut rgb = Vec::with_capacity((width as usize).saturating_mul(height as usize) * 3);
    for pixel in pixels.pixels() {
        let [red, green, blue, alpha] = pixel.0;
        if alpha == u8::MAX {
            rgb.extend_from_slice(&[red, green, blue]);
        } else {
            let alpha_u16 = u16::from(alpha);
            let inv_alpha = 255u16 - alpha_u16;
            rgb.push(((u16::from(red) * alpha_u16 + 255 * inv_alpha + 127) / 255) as u8);
            rgb.push(((u16::from(green) * alpha_u16 + 255 * inv_alpha + 127) / 255) as u8);
            rgb.push(((u16::from(blue) * alpha_u16 + 255 * inv_alpha + 127) / 255) as u8);
        }
    }
    encode_rgb_jpeg(&rgb, width, height, quality)
}

/// 跨引擎复用：原始 RGB8 像素编码为 JPEG 字节
pub(crate) fn encode_rgb_jpeg(
    rgb: &[u8],
    width: u32,
    height: u32,
    quality: u8,
) -> Result<Vec<u8>, EngineError> {
    use image::ImageEncoder as _;
    let mut buffer = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buffer, quality)
        .write_image(rgb, width, height, image::ExtendedColorType::Rgb8)
        .map_err(|encode_err| EngineError::Message(format!("JPEG 编码失败: {encode_err}")))?;
    Ok(buffer)
}

/// 解 HEIC / HDR 的内置 ffmpeg / ffprobe 在不在（不在时开发期整条转给 Go，见 CLI 面）
pub fn libav_tools_available() -> bool {
    libav::tools_available()
}

/// HEIC 家族（.heic / .heif / .avif）
pub fn is_heic(path: &str) -> bool {
    HEIC_EXTENSIONS.contains(&gopath::ext(path).to_lowercase().as_str())
}

// ── 结果载荷 ──

/// 图片操作结果（信封 data 载荷；字段顺序即 JSON 键序）
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ImageResult {
    pub input: String,
    pub output: String,
    pub source_format: String,
    pub target_format: String,
    pub width: u32,
    pub height: u32,
    pub original_size: i64,
    pub output_size: i64,
    pub ratio: f64,
    /// compress：源格式 = 目标格式时才带
    pub original_format: Option<String>,
    /// 目标体积压缩命中的质量（0 = 直拷贝，不出现在 JSON 里）
    pub quality: i64,
    /// 目标体积（CLI 回填；0 不出现）
    pub target_bytes: i64,
    /// 源已达标直拷贝
    pub already_fit: bool,
    /// 目标体积压缩走的策略
    pub strategy: Option<String>,
    /// 目标体积压缩的最终缩放百分比（0 不出现）
    pub scale_percent: i64,
    /// 画质破了 50 的下限
    pub quality_degraded: bool,
}

impl ImageResult {
    /// 常规结果：尺寸与两个体积（原始、输出）。路径取绝对
    pub(crate) fn new(
        input: &str,
        output: &str,
        source_format: &str,
        target_format: &str,
        dimensions: (u32, u32),
        sizes: (i64, i64),
    ) -> Self {
        let (original_size, output_size) = sizes;
        let ratio = if original_size > 0 {
            output_size as f64 / original_size as f64
        } else {
            0.0
        };
        ImageResult {
            input: absolute_or(input),
            output: absolute_or(output),
            source_format: source_format.to_string(),
            target_format: target_format.to_string(),
            width: dimensions.0,
            height: dimensions.1,
            original_size,
            output_size,
            ratio,
            ..ImageResult::default()
        }
    }

    /// 目标体积压缩的直拷路径：质量 0、已达标
    pub(crate) fn with_target_fields(mut self, quality: i64, already_fit: bool) -> Self {
        self.quality = quality;
        self.already_fit = already_fit;
        self
    }

    /// 信封 data 载荷（键序与 Go 结构体的声明序一致；零值字段省略）
    pub fn to_json(&self) -> Json {
        let mut fields = vec![
            ("input", Json::str(&self.input)),
            ("output", Json::str(&self.output)),
            ("source_format", Json::str(&self.source_format)),
            ("target_format", Json::str(&self.target_format)),
            ("width", Json::Int(i64::from(self.width))),
            ("height", Json::Int(i64::from(self.height))),
            ("original_size_bytes", Json::Int(self.original_size)),
            ("output_size_bytes", Json::Int(self.output_size)),
            ("ratio", Json::Float(self.ratio)),
        ];
        if let Some(original_format) = &self.original_format {
            fields.push(("original_format", Json::str(original_format)));
        }
        if self.quality != 0 {
            fields.push(("quality", Json::Int(self.quality)));
        }
        if self.target_bytes != 0 {
            fields.push(("target_bytes", Json::Int(self.target_bytes)));
        }
        if self.already_fit {
            fields.push(("already_fit", Json::Bool(true)));
        }
        if let Some(strategy) = &self.strategy {
            fields.push(("strategy", Json::str(strategy)));
        }
        if self.scale_percent != 0 {
            fields.push(("scale_percent", Json::Int(self.scale_percent)));
        }
        if self.quality_degraded {
            fields.push(("quality_degraded", Json::Bool(true)));
        }
        Json::object(fields)
    }
}

/// `image info` 的报告
#[derive(Debug)]
pub enum InfoReport {
    /// 常规格式：头部信息
    Image(ImageInfo),
    /// HEIC 家族：常规字段之外多报配对视频的状态（Live Photo）
    Heic {
        info: ImageInfo,
        video_path: Option<String>,
    },
}

/// 图片元数据（`image info` 的 data 载荷）
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImageInfo {
    pub input: String,
    pub format: String,
    pub width: u32,
    pub height: u32,
    pub size_bytes: i64,
    pub color_model: String,
    /// EXIF Orientation（0 = 无标签，不出现在 JSON 里）
    pub orientation: i64,
    /// 观看态尺寸（仅方向标签 5–8 对调存储宽高；没有标签时不出现）
    pub display_width: u32,
    pub display_height: u32,
}

impl ImageInfo {
    pub fn to_json(&self) -> Json {
        Json::object(self.fields())
    }

    /// 常规字段之后再加几个（HEIC 的配对视频状态）
    pub(crate) fn to_json_with(&self, extra: Vec<(&'static str, Json)>) -> Json {
        let mut fields = self.fields();
        fields.extend(extra);
        Json::object(fields)
    }

    fn fields(&self) -> Vec<(&'static str, Json)> {
        let mut fields = vec![
            ("input", Json::str(&self.input)),
            ("format", Json::str(&self.format)),
            ("width", Json::Int(i64::from(self.width))),
            ("height", Json::Int(i64::from(self.height))),
            ("size_bytes", Json::Int(self.size_bytes)),
            ("color_model", Json::str(&self.color_model)),
        ];
        if self.orientation > 1 {
            fields.push(("orientation", Json::Int(self.orientation)));
            fields.push(("display_width", Json::Int(i64::from(self.display_width))));
            fields.push(("display_height", Json::Int(i64::from(self.display_height))));
        }
        fields
    }
}

/// 拼接结果（`image merge` 的 data 载荷）
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MergeResult {
    pub reference: String,
    pub inputs: Vec<String>,
    pub output: String,
    pub direction: String,
    pub width: u32,
    pub height: u32,
    pub format: String,
    pub image_count: usize,
    pub size_bytes: i64,
}

impl MergeResult {
    pub fn to_json(&self) -> Json {
        Json::object(vec![
            ("reference", Json::str(&self.reference)),
            (
                "inputs",
                Json::Array(self.inputs.iter().map(Json::str).collect()),
            ),
            ("output", Json::str(&self.output)),
            ("direction", Json::str(&self.direction)),
            ("width", Json::Int(i64::from(self.width))),
            ("height", Json::Int(i64::from(self.height))),
            ("format", Json::str(&self.format)),
            (
                "image_count",
                Json::Int(i64::try_from(self.image_count).unwrap_or(i64::MAX)),
            ),
            ("size_bytes", Json::Int(self.size_bytes)),
        ])
    }
}

// ── 命令实现 ──

/// 格式转换：读源图 → 按输出扩展名编码
pub fn convert(input: &str, output: &str, quality: i64) -> Result<ImageResult, EngineError> {
    convert_with_exif(input, output, quality, false)
}

/// 格式转换（可选保留 JPEG EXIF 元数据；动图 GIF → GIF 自动保留全部动画帧）
pub fn convert_with_exif(
    input: &str,
    output: &str,
    quality: i64,
    keep_exif: bool,
) -> Result<ImageResult, EngineError> {
    let out_ext = normalize_format(gopath::ext(output).trim_start_matches('.'));
    let in_ext = gopath::ext(input).to_ascii_lowercase();

    // SVG / SVGZ → PDF：直接走纯 Rust 矢量路径转换，保留无损矢量曲线
    if matches!(in_ext.as_str(), ".svg" | ".svgz") && out_ext == "pdf" {
        let original_size = file_size(input)?;
        let (width, height, out_size) = svg::convert_svg_to_pdf(input, output)?;
        return Ok(ImageResult::new(
            input,
            output,
            "svg",
            "pdf",
            (width, height),
            (original_size, i64::try_from(out_size).unwrap_or(i64::MAX)),
        ));
    }

    let decoded = codec::read_oriented(input)?;
    if decoded.format == "gif" && extra_codecs::is_animated_gif(input) {
        if out_ext == "gif" {
            let original_size = file_size(input)?;
            let raw_bytes = gopath::read_file(input).map_err(EngineError::Message)?;
            codec::write_file(output, &raw_bytes, CREATE_FILE_MODE)?;
            let (width, height) = decoded.pixels.dimensions();
            return Ok(ImageResult::new(
                input,
                output,
                decoded.format,
                "gif",
                (width, height),
                (original_size, byte_count(&raw_bytes)),
            ));
        }
        if out_ext == "apng" {
            let original_size = file_size(input)?;
            let apng_bytes = design_formats::convert_gif_to_apng(input)?;
            codec::write_file(output, &apng_bytes, CREATE_FILE_MODE)?;
            let (width, height) = decoded.pixels.dimensions();
            return Ok(ImageResult::new(
                input,
                output,
                decoded.format,
                "apng",
                (width, height),
                (original_size, byte_count(&apng_bytes)),
            ));
        }
        if out_ext == "webp" {
            let original_size = file_size(input)?;
            let webp_bytes = design_formats::convert_gif_to_animated_webp(input)?;
            codec::write_file(output, &webp_bytes, CREATE_FILE_MODE)?;
            let (width, height) = decoded.pixels.dimensions();
            return Ok(ImageResult::new(
                input,
                output,
                decoded.format,
                "webp",
                (width, height),
                (original_size, byte_count(&webp_bytes)),
            ));
        }
    }
    write_output_with_exif(
        input,
        output,
        &decoded,
        valid_quality(quality, DEFAULT_QUALITY),
        None,
        keep_exif,
    )
}

/// 图片压缩：同格式重编码（JPEG / 有损 WebP 降质量；其余格式只重写容器）。
/// 质量缺省 80；输出缺省由 CLI 定（同目录同名 = 就地覆盖）
pub fn compress(input: &str, output: &str, quality: i64) -> Result<ImageResult, EngineError> {
    compress_with_exif(input, output, quality, false)
}

pub fn compress_with_exif(
    input: &str,
    output: &str,
    quality: i64,
    keep_exif: bool,
) -> Result<ImageResult, EngineError> {
    let quality = valid_quality(quality, COMPRESS_QUALITY);
    // 源文件的大小要在落盘之前量：就地压缩时输出就是输入自己
    let original_size = file_size(input)?;
    let decoded = codec::read_oriented(input)?;
    let output_format = normalize_format(decoded.format);
    if !is_supported_output(&output_format) {
        return Err(EngineError::Message(format!(
            "源格式 {} 无法重编码压缩",
            decoded.format
        )));
    }
    let exif_payload = (keep_exif && output_format == "jpg")
        .then(|| exif::extract_normalized_jpeg_exif(input))
        .flatten();
    let encoded = codec::encode_image_for_output(
        &decoded.pixels,
        &output_format,
        quality_byte(quality),
        Some(output),
        exif_payload.as_deref(),
    )?;
    codec::write_file(output, &encoded, CREATE_FILE_MODE)?;
    let (width, height) = decoded.pixels.dimensions();
    let mut result = ImageResult::new(
        input,
        output,
        decoded.format,
        &output_format,
        (width, height),
        (original_size, byte_count(&encoded)),
    );
    result.original_format = Some(decoded.format.to_string());
    Ok(result)
}

/// 读取图片信息（不解码像素——只读头部；HEIC / HDR 家族问内置 ffprobe 要容器头）
pub fn info(input: &str) -> Result<InfoReport, EngineError> {
    if libav::handles(input) {
        let size_bytes = file_size(input)?;
        let probed = libav::probe(input)?;
        let (display_width, display_height) = probed.display_dimensions();
        let info = ImageInfo {
            input: absolute_or(input),
            format: libav::format_name(input).unwrap_or("heic").to_string(),
            width: probed.width,
            height: probed.height,
            size_bytes,
            color_model: probed.codec_name,
            orientation: i64::from(probed.orientation),
            display_width,
            display_height,
        };
        if is_heic(input) {
            let live = detect_live_photo(input);
            return Ok(InfoReport::Heic {
                info,
                video_path: live.video_path,
            });
        }
        return Ok(InfoReport::Image(info));
    }
    let (header, format) = codec::read_header(input)?;
    let swapped = (5..=8).contains(&header.orientation);
    Ok(InfoReport::Image(ImageInfo {
        input: absolute_or(input),
        format: format.to_string(),
        width: header.width,
        height: header.height,
        size_bytes: file_size(input)?,
        color_model: header.color_model.to_string(),
        orientation: i64::from(header.orientation),
        display_width: if swapped { header.height } else { header.width },
        display_height: if swapped { header.width } else { header.height },
    }))
}

/// 缩放参数：宽高 / 百分比 / 适配框（同时给几个时谁先算，见 [`resize_dimensions`]）
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ResizeOptions {
    /// 目标宽（高按比例）
    pub width: i64,
    /// 目标高（宽按比例）
    pub height: i64,
    /// 缩放百分比（50 = 一半；只缩不放）
    pub percent: i64,
    /// 适配框宽
    pub max_width: i64,
    /// 适配框高
    pub max_height: i64,
    /// 输出编码质量（≤ 0 用缺省）
    pub quality: i64,
    /// 保留 JPEG EXIF 元数据（Orientation 自动复位为 1）
    pub keep_exif: bool,
}

/// 图片缩放：降像素保观感（CatmullRom 插值；动图 GIF 自动逐帧保动画缩放）。
/// 取值优先级：宽高都给 → 精确尺寸；只给一侧 → 另一侧按比例；百分比；适配框（只降不升）。
pub fn resize(
    input: &str,
    output: &str,
    options: &ResizeOptions,
) -> Result<ImageResult, EngineError> {
    let decoded = codec::read_oriented(input)?;
    let (source_width, source_height) = dimensions_i64(&decoded.pixels);
    let (target_width, target_height) = resize_dimensions(source_width, source_height, options);
    let quality = valid_quality(options.quality, DEFAULT_QUALITY);

    // 动图 GIF → GIF：保动画多帧缩放（对标格式工厂 CGIFConverter）
    let out_ext = gopath::ext(output).trim_start_matches('.');
    let resolved_out_fmt = if out_ext.is_empty() {
        normalize_format(decoded.format)
    } else {
        normalize_format(out_ext)
    };
    if decoded.format == "gif"
        && resolved_out_fmt == "gif"
        && extra_codecs::is_animated_gif(input)
    {
        let original_size = file_size(input)?;
        let encoded = extra_codecs::resize_animated_gif(input, target_width, target_height)?;
        codec::write_file(output, &encoded, CREATE_FILE_MODE)?;
        return Ok(ImageResult::new(
            input,
            output,
            decoded.format,
            "gif",
            (target_width as u32, target_height as u32),
            (original_size, byte_count(&encoded)),
        ));
    }

    if (target_width, target_height) == (source_width, source_height) {
        return write_output_with_exif(
            input,
            output,
            &decoded,
            quality,
            Some(decoded.format),
            options.keep_exif,
        );
    }
    let scaled = geometry::resize(&decoded.pixels, target_width, target_height)?;
    let resized = DecodedImage {
        pixels: scaled,
        format: decoded.format,
    };
    write_output_with_exif(
        input,
        output,
        &resized,
        quality,
        Some(decoded.format),
        options.keep_exif,
    )
}

/// resize 最终会缩到多少像素：只读文件头（方向标签折算进观看态尺寸）。
/// 给 CLI 的过程日志用——只定一侧时另一侧按比例，算式在这里
pub fn resize_target(input: &str, options: &ResizeOptions) -> Result<(i64, i64), EngineError> {
    let (width, height) = if libav::handles(input) {
        libav::probe(input)?.display_dimensions()
    } else {
        let (header, _) = codec::read_header(input)?;
        if header.orientation >= 5 {
            (header.height, header.width)
        } else {
            (header.width, header.height)
        }
    };
    Ok(resize_dimensions(
        i64::from(width),
        i64::from(height),
        options,
    ))
}

/// 按比例换算另一条边（`side × known ÷ base`）。乘法溢出时饱和到 i64::MAX——交给尺寸上限去拒；
/// release 构建里整数溢出是回绕的，不拦会悄悄算出一个错的小尺寸
fn proportionate(side: i64, known: i64, base: i64) -> i64 {
    side.checked_mul(known)
        .map_or(i64::MAX, |product| product / base)
}

/// 目标尺寸的算式（整数运算，与 Go 侧逐位一致）
fn resize_dimensions(source_width: i64, source_height: i64, options: &ResizeOptions) -> (i64, i64) {
    if options.width > 0 && options.height > 0 {
        (options.width, options.height)
    } else if options.width > 0 {
        (
            options.width,
            proportionate(source_height, options.width, source_width),
        )
    } else if options.height > 0 {
        (
            proportionate(source_width, options.height, source_height),
            options.height,
        )
    } else if options.percent > 0 && options.percent < 100 {
        (
            proportionate(source_width, options.percent, 100),
            proportionate(source_height, options.percent, 100),
        )
    } else if options.max_width > 0 && options.max_height > 0 {
        // 适配框（只降不升保比例）
        let mut scale = options.max_width as f64 / source_width as f64;
        let height_scale = options.max_height as f64 / source_height as f64;
        if height_scale < scale {
            scale = height_scale;
        }
        if scale < 1.0 {
            return (
                (source_width as f64 * scale) as i64,
                (source_height as f64 * scale) as i64,
            );
        }
        (source_width, source_height)
    } else {
        (source_width, source_height)
    }
}

/// 几何变换（`kind` 是命令名：rotate-left / rotate-right / rotate-180 / mirror / flip）。
/// 输出格式随扩展名，没有扩展名 = 源格式
pub fn transform(
    input: &str,
    output: &str,
    kind: &str,
    quality: i64,
) -> Result<ImageResult, EngineError> {
    transform_with_exif(input, output, kind, quality, false)
}

pub fn transform_with_exif(
    input: &str,
    output: &str,
    kind: &str,
    quality: i64,
    keep_exif: bool,
) -> Result<ImageResult, EngineError> {
    let Some(kind) = geometry::Transform::from_name(kind) else {
        return Err(EngineError::Message(format!(
            "未知变换: {kind}（支持 rotate-left/rotate-right/rotate-180/mirror/flip）"
        )));
    };
    let decoded = codec::read_oriented(input)?;
    let moved = DecodedImage {
        pixels: geometry::transform(decoded.pixels, kind),
        format: decoded.format,
    };
    write_output_with_exif(
        input,
        output,
        &moved,
        valid_quality(quality, DEFAULT_QUALITY),
        Some(decoded.format),
        keep_exif,
    )
}

/// 长图拼接参数（支持基准图、方向、间距、可选导出目标宽/高与质量）
#[derive(Debug, Clone, Default)]
pub struct MergeOptions {
    /// 对齐基准图路径（空 = 输入首图）
    pub reference: String,
    /// 拼接方向：vertical（默认）或 horizontal
    pub direction: String,
    /// 相邻图片像素间距
    pub gap_px: u32,
    /// 导出目标宽度（px，与 target_height 二选一）
    pub target_width: Option<u32>,
    /// 导出目标高度（px，与 target_width 二选一）
    pub target_height: Option<u32>,
    /// 导出质量（1-100，0 = 缺省）
    pub quality: i64,
}

/// 拼接多图：vertical = 上下堆叠（宽 = 基准宽，其余等比缩放）/ horizontal = 左右排开（高 = 基准高）。
/// `reference` 空 = 首图为基准；基准必须在输入列表里
pub fn merge(
    inputs: &[String],
    output: &str,
    reference: &str,
    direction: &str,
    quality: i64,
) -> Result<MergeResult, EngineError> {
    merge_with_gap(inputs, output, reference, direction, 0, quality)
}

/// 拼接多图（支持图片间距 `--gap` 像素）
pub fn merge_with_gap(
    inputs: &[String],
    output: &str,
    reference: &str,
    direction: &str,
    gap_px: u32,
    quality: i64,
) -> Result<MergeResult, EngineError> {
    let options = MergeOptions {
        reference: reference.to_string(),
        direction: direction.to_string(),
        gap_px,
        target_width: None,
        target_height: None,
        quality,
    };
    merge_with_options(inputs, output, &options)
}

/// 拼接多图（支持基准图、间距与导出目标宽/高）
pub fn merge_with_options(
    inputs: &[String],
    output: &str,
    options: &MergeOptions,
) -> Result<MergeResult, EngineError> {
    const VERTICAL: &str = "vertical";
    const HORIZONTAL: &str = "horizontal";

    if inputs.len() < 2 {
        return Err(EngineError::Message("至少需要 2 张图片".to_string()));
    }
    if options.target_width.is_some() && options.target_height.is_some() {
        return Err(EngineError::Message(
            "--width 与 --height 只需指定一项，另一边自动按比例计算".to_string(),
        ));
    }
    if options.target_width == Some(0) {
        return Err(EngineError::Message("导出目标宽度需大于 0".to_string()));
    }
    if options.target_height == Some(0) {
        return Err(EngineError::Message("导出目标高度需大于 0".to_string()));
    }
    let direction = if options.direction.is_empty() {
        VERTICAL
    } else {
        options.direction.as_str()
    };
    if direction != VERTICAL && direction != HORIZONTAL {
        return Err(EngineError::Message(format!(
            "拼接方向需 vertical 或 horizontal，收到: {direction}"
        )));
    }
    let reference_path = if options.reference.is_empty() {
        &inputs[0]
    } else {
        options.reference.as_str()
    };
    let Some(reference_idx) = inputs
        .iter()
        .position(|input_path| input_path == reference_path)
    else {
        return Err(EngineError::Message(format!(
            "--reference {} 不在输入列表中",
            options.reference
        )));
    };

    // 全量解码（拼接要按基准图的尺寸给每张图定位）
    let mut decoded = Vec::with_capacity(inputs.len());
    for (input_idx, input_path) in inputs.iter().enumerate() {
        match codec::read_oriented(input_path) {
            Ok(image) => decoded.push(image),
            Err(read_err) => {
                return Err(EngineError::Message(format!(
                    "读取图片 {} 失败: {read_err}",
                    input_idx + 1
                )));
            }
        }
    }
    let reference_dimensions = dimensions_i64(&decoded[reference_idx].pixels);
    let horizontal = direction == HORIZONTAL;
    let reference_align = if horizontal {
        reference_dimensions.1
    } else {
        reference_dimensions.0
    };
    let gap = i64::from(options.gap_px);
    let total_gap = gap.saturating_mul((decoded.len() as i64).saturating_sub(1));

    // 判断是否指定了对齐轴或拼接长轴的目标导出尺寸
    let cross_target = if horizontal {
        options.target_height
    } else {
        options.target_width
    };
    let long_target = if horizontal {
        options.target_width
    } else {
        options.target_height
    };

    let (align_axis, active_gap, post_long_target) = if let Some(target_cross_u32) = cross_target {
        // 对齐轴直接按目标宽/高单次缩放，零二次重采样
        (i64::from(target_cross_u32), gap, None)
    } else if let Some(target_long_u32) = long_target {
        let target_long = i64::from(target_long_u32);
        let aspect_sum: f64 = decoded
            .iter()
            .map(|image| {
                let (image_width, image_height) = dimensions_i64(&image.pixels);
                let (align_side, long_side) = if horizontal {
                    (image_height, image_width)
                } else {
                    (image_width, image_height)
                };
                (long_side as f64) / (align_side.max(1) as f64)
            })
            .sum();
        if total_gap < target_long && aspect_sum > 0.0 {
            let available_long = (target_long - total_gap) as f64;
            let solved_align = (available_long / aspect_sum).round().max(1.0) as i64;
            (solved_align, gap, Some(target_long))
        } else {
            // 间距已占满或超过目标总长时按整体等比缩放
            let natural_long: i64 = decoded
                .iter()
                .map(|image| {
                    let (image_width, image_height) = dimensions_i64(&image.pixels);
                    if horizontal {
                        scale_on_axis(image_height, image_width, reference_align)
                    } else {
                        scale_on_axis(image_width, image_height, reference_align)
                    }
                })
                .sum::<i64>()
                .saturating_add(total_gap);
            let scale_ratio = if natural_long > 0 {
                (target_long as f64) / (natural_long as f64)
            } else {
                1.0
            };
            let scaled_align = ((reference_align as f64) * scale_ratio).round().max(1.0) as i64;
            let scaled_gap = ((gap as f64) * scale_ratio).round().max(0.0) as i64;
            (scaled_align, scaled_gap, Some(target_long))
        }
    } else {
        (reference_align, gap, None)
    };

    // 每张图的落位：对齐轴取 align_axis，另一轴累加
    let mut cursor = 0i64;
    let mut placements = Vec::with_capacity(decoded.len());
    for (idx, image) in decoded.iter().enumerate() {
        let (image_width, image_height) = dimensions_i64(&image.pixels);
        let (rect_width, rect_height) = if horizontal {
            (scale_on_axis(image_height, image_width, align_axis), align_axis)
        } else {
            (align_axis, scale_on_axis(image_width, image_height, align_axis))
        };
        if idx > 0 && active_gap > 0 {
            cursor = cursor.saturating_add(active_gap);
        }
        let origin = cursor;
        cursor += if horizontal { rect_width } else { rect_height };
        placements.push((origin, rect_width, rect_height));
    }
    let canvas_width = if horizontal { cursor } else { align_axis };
    let canvas_height = if horizontal { align_axis } else { cursor };
    if canvas_width <= 0 || canvas_height <= 0 {
        return Err(EngineError::Message(
            "拼接后的尺寸无效：基准图的宽高与输入图的比例差得太远".to_string(),
        ));
    }
    // 拼得再长也在一张图的上限之内（分配失败的进程是直接中止的）
    if let Some(reason) = geometry::dimension_issue(canvas_width, canvas_height) {
        return Err(EngineError::Message(reason));
    }
    let mut canvas = RgbaImage::new(canvas_width as u32, canvas_height as u32);
    for ((origin, rect_width, rect_height), image) in placements.iter().copied().zip(&decoded) {
        let (image_width, image_height) = dimensions_i64(&image.pixels);
        if rect_width == 0 || rect_height == 0 {
            continue;
        }
        let (rect_x, rect_y) = if horizontal { (origin, 0) } else { (0, origin) };
        // 1:1 直拷（bit-exact）；否则 CatmullRom 缩放进这一格
        if (rect_width, rect_height) == (image_width, image_height) {
            imageops::replace(&mut canvas, &image.pixels, rect_x, rect_y);
        } else {
            let scaled = geometry::resize(&image.pixels, rect_width, rect_height)?;
            imageops::replace(&mut canvas, &scaled, rect_x, rect_y);
        }
    }

    // 若指定拼接长轴且四舍五入后与目标差 1~数像素，执行一次精确定长校准
    if let Some(target_long) = post_long_target {
        let current_long = if horizontal {
            i64::from(canvas.width())
        } else {
            i64::from(canvas.height())
        };
        if current_long != target_long && current_long > 0 {
            let current_cross = if horizontal {
                i64::from(canvas.height())
            } else {
                i64::from(canvas.width())
            };
            let adjusted_cross = (((current_cross as f64) * (target_long as f64))
                / (current_long as f64))
                .round()
                .max(1.0) as i64;
            let (final_width, final_height) = if horizontal {
                (target_long, adjusted_cross)
            } else {
                (adjusted_cross, target_long)
            };
            if let Some(reason) = geometry::dimension_issue(final_width, final_height) {
                return Err(EngineError::Message(reason));
            }
            canvas = geometry::resize(&canvas, final_width, final_height)?;
        }
    }

    // 长图缺省 PNG——无损且支持透明
    let extension = gopath::ext(output);
    let output_format = if extension.is_empty() {
        "png".to_string()
    } else {
        normalize_format(extension.trim_start_matches('.'))
    };
    if !is_supported_output(&output_format) {
        return Err(EngineError::Message(format!(
            "写入拼接图失败: 不支持的输出格式: {output_format}"
        )));
    }
    let encoded = codec::encode_image(
        &canvas,
        &output_format,
        quality_byte(valid_quality(options.quality, DEFAULT_QUALITY)),
    )?;
    codec::write_file(output, &encoded, CREATE_FILE_MODE)
        .map_err(|write_err| EngineError::Message(format!("写入拼接图失败: {write_err}")))?;
    Ok(MergeResult {
        reference: absolute_or(reference_path),
        inputs: inputs
            .iter()
            .map(|input_path| absolute_or(input_path))
            .collect(),
        output: absolute_or(output),
        direction: direction.to_string(),
        width: canvas.width(),
        height: canvas.height(),
        format: output_format,
        image_count: inputs.len(),
        size_bytes: byte_count(&encoded),
    })
}

/// 等比缩放后的目标轴尺寸：`source_cross` / `source_main` 的比例对齐到 `target_main`（四舍五入）
fn scale_on_axis(source_main: i64, source_cross: i64, target_main: i64) -> i64 {
    if source_main <= 0 {
        return 0;
    }
    (source_cross as f64 * target_main as f64 / source_main as f64 + 0.5) as i64
}

/// 目标体积压缩（见 [`target`] 的四档策略）
pub fn compress_target_size(
    input: &str,
    output: &str,
    target_bytes: i64,
    priority: Priority,
    logf: &dyn Fn(String),
) -> Result<ImageResult, EngineError> {
    target::compress_target_size(input, output, target_bytes, priority, logf)
}

/// 目标体积压缩（可选保留 JPEG EXIF）
pub fn compress_target_size_with_exif(
    input: &str,
    output: &str,
    target_bytes: i64,
    priority: Priority,
    keep_exif: bool,
    logf: &dyn Fn(String),
) -> Result<ImageResult, EngineError> {
    target::compress_target_size_with_exif(input, output, target_bytes, priority, keep_exif, logf)
}

/// 单步格式转换并压至目标体积（无中间文件、保留真实源图体积与可选 EXIF）
pub fn convert_target_size_with_exif(
    input: &str,
    output: &str,
    target_bytes: i64,
    priority: Priority,
    keep_exif: bool,
    logf: &dyn Fn(String),
) -> Result<ImageResult, EngineError> {
    target::convert_target_size_with_exif(input, output, target_bytes, priority, keep_exif, logf)
}

/// 新建空白占位图（纯色或透明；像素 / 物理 + ppi / 纸型）
pub fn new_blank(
    output: &str,
    size_spec: &str,
    color_spec: &str,
    ppi: i64,
    quality: i64,
) -> Result<ImageResult, EngineError> {
    newblank::new_blank(output, size_spec, color_spec, ppi, quality)
}

/// 厘米 → 像素（cm ÷ 2.54 × ppi；ppi ≤ 0 用缺省 300）
pub fn cm_to_pixels(cm: f64, ppi: i64) -> i64 {
    (cm / CM_PER_INCH * physical_ppi(ppi) as f64 + 0.5) as i64
}

/// 英寸 → 像素
pub fn inch_to_pixels(inch: f64, ppi: i64) -> i64 {
    (inch * physical_ppi(ppi) as f64 + 0.5) as i64
}

/// 有效像素密度（≤ 0 → 缺省 300）
pub fn physical_ppi(ppi: i64) -> i64 {
    if ppi <= 0 { PHYSICAL_DEFAULT_PPI } else { ppi }
}

// ── 小件 ──

/// 解码结果的落盘：按输出扩展名定格式；没有扩展名时用 `fallback_format`（None = 报错）
fn write_output_with_exif(
    input: &str,
    output: &str,
    image: &DecodedImage,
    quality: i64,
    fallback_format: Option<&str>,
    keep_exif: bool,
) -> Result<ImageResult, EngineError> {
    let extension = gopath::ext(output).trim_start_matches('.');
    let output_format = match (fallback_format, extension.is_empty()) {
        (None, true) => {
            return Err(EngineError::Message(
                "输出路径缺扩展名（如 .jpg/.png/.webp）".to_string(),
            ));
        }
        (Some(fallback), true) => fallback.to_string(),
        _ => extension.to_string(),
    };
    if !is_supported_output(&output_format) {
        return Err(EngineError::Message(format!(
            "不支持的输出格式 .{output_format}（支持 {SUPPORTED_OUTPUTS_TEXT}）"
        )));
    }
    let output_format = normalize_format(&output_format);
    // 源文件的大小要在落盘之前量：输出可能就是输入自己
    let original_size = file_size(input)?;
    let exif_payload = (keep_exif && output_format == "jpg")
        .then(|| exif::extract_normalized_jpeg_exif(input))
        .flatten();
    let encoded = codec::encode_image_for_output(
        &image.pixels,
        &output_format,
        quality_byte(quality),
        Some(output),
        exif_payload.as_deref(),
    )?;
    codec::write_file(output, &encoded, CREATE_FILE_MODE)?;
    let (width, height) = image.pixels.dimensions();
    Ok(ImageResult::new(
        input,
        output,
        image.format,
        &output_format,
        (width, height),
        (original_size, byte_count(&encoded)),
    ))
}

fn valid_quality(quality: i64, default_quality: i64) -> i64 {
    if quality <= 0 || quality > 100 {
        default_quality
    } else {
        quality
    }
}

fn quality_byte(quality: i64) -> u8 {
    u8::try_from(quality).unwrap_or(u8::MAX)
}

fn dimensions_i64(pixels: &RgbaImage) -> (i64, i64) {
    (i64::from(pixels.width()), i64::from(pixels.height()))
}

fn byte_count(bytes: &[u8]) -> i64 {
    i64::try_from(bytes.len()).unwrap_or(i64::MAX)
}

fn file_size(path: &str) -> Result<i64, EngineError> {
    let metadata = std::fs::metadata(path)
        .map_err(|stat_err| EngineError::Message(gopath::go_path_error("stat", path, &stat_err)))?;
    i64::try_from(metadata.len()).map_err(|_| EngineError::Message("文件过大".to_string()))
}

fn absolute_or(path: &str) -> String {
    gopath::abs(path).unwrap_or_else(|_| path.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgba};

    /// 测试文件的落点（系统临时目录）
    fn scratch_path(name: &str) -> String {
        std::env::temp_dir()
            .join(format!("zpack-image-{}-{name}", std::process::id()))
            .to_string_lossy()
            .into_owned()
    }

    /// 一张 32×24 的小图：红通道随 x 变、绿通道随 y 变、不透明
    fn sample() -> RgbaImage {
        ImageBuffer::from_fn(32, 24, |x, y| Rgba([(x * 8) as u8, (y * 10) as u8, 7, 255]))
    }

    fn write_sample(path: &str, format: &str) {
        let encoded = codec::encode_image(&sample(), format, 90).unwrap();
        std::fs::write(path, encoded).unwrap();
    }

    /// 六种格式各转一遍，读回来像素不变（无损格式）或基本不变（JPEG）
    #[test]
    fn convert_round_trips_every_format() {
        let source = scratch_path("convert-source.png");
        write_sample(&source, "png");
        for (extension, expected_format) in [
            ("jpg", "jpg"),
            ("jpeg", "jpg"),
            ("png", "png"),
            ("gif", "gif"),
            ("bmp", "bmp"),
            ("tiff", "tiff"),
            ("tif", "tiff"),
            ("webp", "webp"),
        ] {
            let output = scratch_path(&format!("convert-out.{extension}"));
            let result = convert(&source, &output, 0).unwrap();
            assert_eq!(result.target_format, expected_format);
            assert_eq!((result.width, result.height), (32, 24));
            assert_eq!(result.source_format, "png");
            assert!(result.output_size > 0);
            assert_eq!(result.original_format, None);
            let decoded = codec::read_oriented(&output).unwrap();
            // 格式名按解码器的叫法：jpg 的别名都叫 jpeg，tiff 的别名都叫 tiff
            let decoded_name = match expected_format {
                "jpg" => "jpeg",
                other => other,
            };
            assert_eq!(decoded.format, decoded_name, ".{extension}");
            assert_eq!(decoded.pixels.dimensions(), (32, 24));
            let _ = std::fs::remove_file(&output);
        }
        let _ = std::fs::remove_file(&source);
    }

    /// 不支持的扩展名、缺扩展名、不存在的路径：各报各的
    #[test]
    fn convert_refuses_bad_targets() {
        let source = scratch_path("convert-refuse-source.png");
        write_sample(&source, "png");
        let refused = convert(&source, &scratch_path("out.xyz"), 0).unwrap_err();
        assert_eq!(
            refused.to_string(),
            "不支持的输出格式 .xyz（支持 jpg/jpeg/png/gif/bmp/tiff/webp）"
        );
        let refused = convert(&source, &scratch_path("no-extension"), 0).unwrap_err();
        assert_eq!(
            refused.to_string(),
            "输出路径缺扩展名（如 .jpg/.png/.webp）"
        );
        let missing_png = scratch_path("convert-refuse-missing.png");
        let refused = convert(&missing_png, &scratch_path("x.png"), 0).unwrap_err();
        assert!(
            refused
                .to_string()
                .starts_with(&format!("open {missing_png}: ")),
            "{refused}"
        );
        let _ = std::fs::remove_file(&source);
    }

    /// compress 跟随源格式并带 original_format；读不出来的源不产半成品
    #[test]
    fn compress_keeps_the_source_format() {
        let source = scratch_path("compress-source.png");
        write_sample(&source, "png");
        let output = scratch_path("compressed.png");
        let result = compress(&source, &output, 0).unwrap();
        assert_eq!(result.target_format, "png");
        assert_eq!(result.original_format.as_deref(), Some("png"));
        let _ = std::fs::remove_file(&output);
        let _ = std::fs::remove_file(&source);

        // 就地压缩：原始大小是覆盖之前的尺寸，不是覆盖之后的
        let in_place = scratch_path("compress-in-place.jpg");
        write_sample(&in_place, "jpg");
        let size_before = i64::try_from(std::fs::metadata(&in_place).unwrap().len()).unwrap();
        let result = compress(&in_place, &in_place, 30).unwrap();
        let size_after = i64::try_from(std::fs::metadata(&in_place).unwrap().len()).unwrap();
        assert_ne!(size_before, size_after);
        assert_eq!(result.original_size, size_before);
        assert_eq!(result.output_size, size_after);
        assert_eq!(result.input, result.output);
        let _ = std::fs::remove_file(&in_place);

        let broken = scratch_path("compress-broken.jpg");
        std::fs::write(
            &broken,
            [
                0xFFu8, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0,
            ],
        )
        .unwrap();
        let refused = compress(&broken, &scratch_path("x.jpg"), 0).unwrap_err();
        assert!(
            refused.to_string().starts_with("无法解码图片 ")
                && refused.to_string().contains("compress-broken.jpg: "),
            "{refused}"
        );
        let _ = std::fs::remove_file(&broken);
    }

    /// info 的字段：格式、尺寸、色彩模型、文件大小
    #[test]
    fn info_reports_header_fields() {
        let source = scratch_path("info-source.png");
        write_sample(&source, "png");
        let InfoReport::Image(report) = info(&source).unwrap() else {
            panic!("PNG 应报常规头部信息");
        };
        assert_eq!(report.format, "png");
        assert_eq!((report.width, report.height), (32, 24));
        assert_eq!(report.color_model, "rgba");
        assert_eq!(
            report.size_bytes,
            std::fs::metadata(&source).unwrap().len() as i64
        );
        assert_eq!(report.orientation, 0);
        let json = report.to_json().encode();
        assert!(json.starts_with("{\"input\":"));
        assert!(json.contains("\"color_model\":\"rgba\"}"));
        assert!(!json.contains("orientation"));
        let _ = std::fs::remove_file(&source);

        // HEIC / HDR 家族：容器头由内置的 ffprobe 读——文件不在时先是路径错误（真文件的报告在
        // rust-cli/tests/image_libav.rs，这里没有工具）
        let missing_heic = scratch_path("photo.HEIC");
        assert!(
            info(&missing_heic)
                .unwrap_err()
                .to_string()
                .contains(&missing_heic)
        );
        let missing_exr = scratch_path("photo.exr");
        assert!(
            info(&missing_exr)
                .unwrap_err()
                .to_string()
                .contains(&missing_exr)
        );
        assert!(needs_libav("/tmp/a.JXL"));
        assert!(!needs_libav("/tmp/a.jpg"));
        assert!(is_heic("/tmp/a.avif"));
        assert!(!is_heic("/tmp/a.png"));
    }

    /// 目标尺寸的算式：逐位对齐 Go 侧（门禁里的那几个数）
    #[test]
    fn resize_dimension_math() {
        let with_width = ResizeOptions {
            width: 640,
            ..ResizeOptions::default()
        };
        assert_eq!(resize_dimensions(1920, 1080, &with_width), (640, 360));
        let with_height = ResizeOptions {
            height: 177,
            ..ResizeOptions::default()
        };
        assert_eq!(resize_dimensions(1920, 1080, &with_height), (314, 177));
        let half = ResizeOptions {
            percent: 50,
            ..ResizeOptions::default()
        };
        assert_eq!(resize_dimensions(1920, 1080, &half), (960, 540));
        let box_fit = ResizeOptions {
            max_width: 800,
            max_height: 600,
            ..ResizeOptions::default()
        };
        assert_eq!(resize_dimensions(1920, 1080, &box_fit), (800, 450));
        let no_upscale = ResizeOptions {
            max_width: 1920,
            max_height: 1080,
            ..ResizeOptions::default()
        };
        assert_eq!(resize_dimensions(640, 480, &no_upscale), (640, 480));
        let both = ResizeOptions {
            width: 413,
            height: 531,
            ..ResizeOptions::default()
        };
        assert_eq!(resize_dimensions(1920, 1080, &both), (413, 531));
        assert_eq!(
            resize_dimensions(10, 10, &ResizeOptions::default()),
            (10, 10)
        );
        assert_eq!(resize_dimensions(10, 10, &half), (5, 5));
        assert_eq!(
            resize_dimensions(19, 10, &ResizeOptions { percent: 1, ..half }),
            (0, 0),
            "极小的目标算出 0——由缩放器报错"
        );
    }

    /// 目标大得离谱：换算不回绕（饱和后交给上限检查），resize 报一句人话、不留产物——
    /// 此前是直接申请几十 GB 的缓冲，分配失败进程就中止了（exit 134、stdout 零字节）
    #[test]
    fn absurd_targets_are_refused_before_allocating() {
        let huge = ResizeOptions {
            width: 99_999_999,
            ..ResizeOptions::default()
        };
        assert_eq!(resize_dimensions(400, 300, &huge).0, 99_999_999);
        let silly = ResizeOptions {
            height: i64::MAX,
            ..ResizeOptions::default()
        };
        assert_eq!(
            resize_dimensions(400, 300, &silly),
            (i64::MAX, i64::MAX),
            "乘法溢出不绕回一个小数"
        );

        let source = scratch_path("resize-source.png");
        write_sample(&source, "png");
        let output = scratch_path("resized-huge.png");
        let reason = resize(&source, &output, &huge).unwrap_err();
        assert!(
            reason
                .to_string()
                .starts_with("尺寸超出上限（99999999×74999999）"),
            "{reason}"
        );
        assert!(!std::path::Path::new(&output).exists(), "不留产物");
        let _ = std::fs::remove_file(&output);
    }

    /// resize 落盘：尺寸对、输出格式随扩展名；没有扩展名用源格式
    #[test]
    fn resize_writes_scaled_output() {
        let source = scratch_path("resize-source.png");
        write_sample(&source, "png");
        let output = scratch_path("resized.gif");
        let result = resize(
            &source,
            &output,
            &ResizeOptions {
                width: 16,
                ..ResizeOptions::default()
            },
        )
        .unwrap();
        assert_eq!((result.width, result.height), (16, 12));
        assert_eq!(result.target_format, "gif");
        assert_eq!(
            codec::read_oriented(&output).unwrap().pixels.dimensions(),
            (16, 12)
        );
        let _ = std::fs::remove_file(&output);

        let output = scratch_path("resized-no-ext");
        let result = resize(
            &source,
            &output,
            &ResizeOptions {
                percent: 50,
                ..ResizeOptions::default()
            },
        )
        .unwrap();
        assert_eq!(result.target_format, "png");
        let _ = std::fs::remove_file(&output);

        // 目标算出 0 像素：报错不留半成品
        let output = scratch_path("zero.png");
        let tiny = scratch_path("resize-tiny.png");
        std::fs::write(
            &tiny,
            codec::encode_image(
                &ImageBuffer::from_pixel(19, 10, Rgba([1, 2, 3, 255])),
                "png",
                90,
            )
            .unwrap(),
        )
        .unwrap();
        let refused = resize(
            &tiny,
            &output,
            &ResizeOptions {
                percent: 1,
                ..ResizeOptions::default()
            },
        )
        .unwrap_err();
        assert!(refused.to_string().contains("缩放后的尺寸无效"));
        assert!(!std::path::Path::new(&output).exists());
        let _ = std::fs::remove_file(&tiny);
        let _ = std::fs::remove_file(&source);
    }

    /// 变换：宽高对调、输出格式随扩展名、未知的变换名报错
    #[test]
    fn transform_writes_rearranged_pixels() {
        let source = scratch_path("transform-source.png");
        write_sample(&source, "png");
        let output = scratch_path("turned.bmp");
        let result = transform(&source, &output, "rotate-left", 0).unwrap();
        assert_eq!((result.width, result.height), (24, 32));
        assert_eq!(result.target_format, "bmp");
        let turned = codec::read_oriented(&output).unwrap().pixels;
        assert_eq!(turned.get_pixel(0, 0).0[..2], [248, 0]);
        let _ = std::fs::remove_file(&output);
        let _ = std::fs::remove_file(&source);
        let refused = transform("/nonexistent", "/tmp/x.png", "rotate-90", 0).unwrap_err();
        assert!(refused.to_string().starts_with("未知变换: rotate-90"));
    }

    /// 拼接：纵向宽 = 基准宽、另一轴累加；换基准、横向各算各的
    #[test]
    fn merge_lays_images_on_the_alignment_axis() {
        let big = scratch_path("big.png");
        let small = scratch_path("small.png");
        std::fs::write(
            &big,
            codec::encode_image(
                &ImageBuffer::from_pixel(96, 54, Rgba([200, 10, 10, 255])),
                "png",
                90,
            )
            .unwrap(),
        )
        .unwrap();
        write_sample(&small, "png");
        let inputs = vec![big.clone(), small.clone()];

        let output = scratch_path("vertical.png");
        let merged = merge(&inputs, &output, "", "", 0).unwrap();
        assert_eq!(
            (merged.width, merged.height, merged.direction.as_str()),
            (96, 126, "vertical")
        );
        assert_eq!(merged.reference, big);
        assert_eq!(merged.image_count, 2);
        let canvas = codec::read_oriented(&output).unwrap().pixels;
        assert_eq!(canvas.get_pixel(5, 5).0, [200, 10, 10, 255]);
        let _ = std::fs::remove_file(&output);

        let output = scratch_path("reference.png");
        let merged = merge(&inputs, &output, &small, "", 0).unwrap();
        assert_eq!((merged.width, merged.height), (32, 42));
        assert_eq!(merged.reference, small);
        let _ = std::fs::remove_file(&output);

        let output = scratch_path("horizontal.jpg");
        let merged = merge(&inputs, &output, "", "horizontal", 0).unwrap();
        assert_eq!((merged.width, merged.height), (168, 54));
        assert_eq!(merged.format, "jpg");
        let _ = std::fs::remove_file(&output);

        assert!(
            merge(&inputs[..1], &output, "", "", 0)
                .unwrap_err()
                .to_string()
                .contains("至少需要 2 张")
        );
        assert!(
            merge(&inputs, &output, "", "diagonal", 0)
                .unwrap_err()
                .to_string()
                .contains("vertical 或 horizontal")
        );
        assert!(
            merge(&inputs, &output, "/nonexistent.png", "", 0)
                .unwrap_err()
                .to_string()
                .contains("不在输入列表中")
        );

        // 指定导出宽度（纵向直接按目标宽单次缩放）与指定导出高度（纵向精准定高）
        let target_w_out = scratch_path("vertical_w64.png");
        let merged_w = merge_with_options(
            &inputs,
            &target_w_out,
            &MergeOptions {
                direction: "vertical".to_string(),
                gap_px: 6,
                target_width: Some(64),
                ..MergeOptions::default()
            },
        )
        .unwrap();
        assert_eq!((merged_w.width, merged_w.height), (64, 90));
        let _ = std::fs::remove_file(&target_w_out);

        let target_h_out = scratch_path("vertical_h100.png");
        let merged_h = merge_with_options(
            &inputs,
            &target_h_out,
            &MergeOptions {
                direction: "vertical".to_string(),
                gap_px: 10,
                target_height: Some(100),
                ..MergeOptions::default()
            },
        )
        .unwrap();
        assert_eq!(merged_h.height, 100);
        assert!(merged_h.width > 0);
        let _ = std::fs::remove_file(&target_h_out);

        let horiz_w_out = scratch_path("horizontal_w200.png");
        let merged_hw = merge_with_options(
            &inputs,
            &horiz_w_out,
            &MergeOptions {
                direction: "horizontal".to_string(),
                gap_px: 8,
                target_width: Some(200),
                ..MergeOptions::default()
            },
        )
        .unwrap();
        assert_eq!(merged_hw.width, 200);
        assert!(merged_hw.height > 0);
        let _ = std::fs::remove_file(&horiz_w_out);

        assert!(
            merge_with_options(
                &inputs,
                &output,
                &MergeOptions {
                    target_width: Some(100),
                    target_height: Some(200),
                    ..MergeOptions::default()
                },
            )
            .unwrap_err()
            .to_string()
            .contains("只需指定一项")
        );

        let _ = std::fs::remove_file(&big);
        let _ = std::fs::remove_file(&small);
    }

    /// JSON 键序：与 Go 结构体的声明序一致，零值字段省略
    #[test]
    fn result_json_key_order() {
        let plain = ImageResult {
            input: "/in.png".to_string(),
            output: "/out.jpg".to_string(),
            source_format: "png".to_string(),
            target_format: "jpg".to_string(),
            width: 10,
            height: 20,
            original_size: 100,
            output_size: 50,
            ratio: 0.5,
            ..ImageResult::default()
        };
        assert_eq!(
            plain.to_json().encode(),
            "{\"input\":\"/in.png\",\"output\":\"/out.jpg\",\"source_format\":\"png\",\"target_format\":\"jpg\",\"width\":10,\"height\":20,\"original_size_bytes\":100,\"output_size_bytes\":50,\"ratio\":0.5}"
        );
        let compressed = ImageResult {
            original_format: Some("jpeg".to_string()),
            ..plain.clone()
        };
        assert!(
            compressed
                .to_json()
                .encode()
                .ends_with("\"ratio\":0.5,\"original_format\":\"jpeg\"}")
        );
        let targeted = ImageResult {
            target_bytes: 5000,
            quality: 90,
            strategy: Some("size-first".to_string()),
            scale_percent: 68,
            ..plain
        };
        assert_eq!(
            targeted.to_json().encode(),
            "{\"input\":\"/in.png\",\"output\":\"/out.jpg\",\"source_format\":\"png\",\"target_format\":\"jpg\",\"width\":10,\"height\":20,\"original_size_bytes\":100,\"output_size_bytes\":50,\"ratio\":0.5,\"quality\":90,\"target_bytes\":5000,\"strategy\":\"size-first\",\"scale_percent\":68}"
        );
    }

    /// 物理尺寸换算：门禁里的几个数
    #[test]
    fn physical_conversions() {
        assert_eq!(cm_to_pixels(5.5, 300), 650);
        assert_eq!(cm_to_pixels(3.5, 300), 413);
        assert_eq!(cm_to_pixels(4.5, 300), 531);
        assert_eq!(cm_to_pixels(3.5, 600), 827);
        assert_eq!(inch_to_pixels(2.0, 72), 144);
        assert_eq!(cm_to_pixels(4.5, 100), 177);
        assert_eq!(cm_to_pixels(1.0, 0), cm_to_pixels(1.0, 300));
        assert_eq!(physical_ppi(0), 300);
    }
}
