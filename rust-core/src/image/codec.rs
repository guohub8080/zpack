//! 图片解码 / 编码。
//!
//! 解码走 `image` crate（jpeg / png / gif / bmp / tiff / webp）；TIFF 的调色板与 YCbCr 两类它解不了，
//! 退到自写的缺口读取器（[`super::tiffgap`]）。库与缺口读取器都读不了的长尾只认明确的几种，才交给内置的
//! FFmpeg（[`super::libav`]）：二维编码的 Group 3 传真、无损与 12 位的 JPEG。HEIC 家族与 HDR 家族整个归它。
//! 读取即定向：EXIF Orientation（JPEG / TIFF）在读取时物理化成观看态像素——zpack 的输出不携带 EXIF，
//! 不定向的话 orientation≠1 的照片产出会横倒。
//!
//! 编码按格式各有取舍（[`encode_image`]）；全不透明的像素在落盘前去掉 alpha 通道：JPEG 本来没有通道，
//! PNG / BMP / TIFF / WebP 写成不带 alpha 的变体更小也更通用（Go 侧的 PNG 编码器同样这样判）。

use std::fs::File;
use std::io::{BufRead, BufReader, Cursor, Read, Seek, SeekFrom};

use image::ImageEncoder as _;
use image::codecs::bmp::BmpEncoder;
use image::codecs::gif::GifEncoder;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::codecs::webp::WebPEncoder;
use image::{ExtendedColorType, ImageError, ImageFormat, ImageReader, Limits, RgbaImage};

use crate::archive::EngineError;
use crate::contract::gopath;
use tiff::encoder::{Compression, DeflateLevel, TiffEncoder, colortype};

use super::libav::PipeGuard;
use super::{exif, extra_codecs, geometry, headers, tiffgap};

/// JPEG 帧头的段标记：无损编码（SOF3）
const JPEG_MARKER_LOSSLESS: u8 = 0xC3;

/// JPEG 帧头的段标记：Huffman 编码的三种（基线 / 扩展 / 渐进）里最大的一种
const JPEG_MARKER_HUFFMAN_LAST: u8 = 0xC2;

/// JPEG 分量的采样因子：高 4 位横向、低 4 位纵向
const JPEG_SAMPLING_HORIZONTAL_SHIFT: u32 = 4;

/// 横向采样因子 3（个别相机的写法，库不认）
const JPEG_SAMPLING_FACTOR_THREE: u8 = 3;

/// JPEG 样本精度 12 位（库只解 8 位）
const JPEG_PRECISION_TWELVE: u8 = 12;

/// JPEG 样本精度 8 位（库认这一种）
const JPEG_PRECISION_EIGHT: u8 = 8;

/// JPEG 样本精度的上限（16 位；FFmpeg 的无损解码器也只到这儿）
const JPEG_PRECISION_WIDEST: u8 = 16;

/// JPEG 帧头的段标记：算术编码的几种（SOF9–SOF11、SOF13–SOF15）里最小的一种；再往上都是
const JPEG_MARKER_ARITHMETIC_FIRST: u8 = 0xC9;

/// 算术编码的 JPEG：`image` 库与内置 FFmpeg 都没编算术解码器
const ARITHMETIC_JPEG_TEXT: &str = "暂不支持算术编码的 JPEG";

/// JPEG 三个分量用 `R` `G` `B` 作标识：按 RGB 存的（无损编码都是这样）
const JPEG_RGB_COMPONENT_IDS: [u8; 3] = *b"RGB";

/// 解码器允许的最大像素数（按每像素 4 字节算共 512MB——防解压炸弹；5000×6000 的巨图远在其内）
pub(crate) const MAX_DECODE_PIXELS: usize = 512 * 1024 * 1024 / 4;

/// 读文件时的缓冲字节数
const READ_BUFFER_BYTES: usize = 1024 * 1024;

/// 嗅探格式要读的头部长度（WebP 的 `WEBP` 标记在第 8–12 字节）
const SNIFF_BYTES: usize = 12;

/// 能解码的六种格式的提示文案
const KNOWN_FORMATS_TEXT: &str = "jpg/png/gif/bmp/tiff/webp";

/// 一张解码好的图片：观看态像素与来源格式名
pub(crate) struct DecodedImage {
    pub pixels: RgbaImage,
    pub format: &'static str,
}

/// 按魔数认格式（Go 侧 `image.Decode` 注册的六种；TIFF 连 BigTIFF 的魔数一起认——Go 读不了 BigTIFF）
pub(crate) fn sniff_format(head: &[u8]) -> Option<ImageFormat> {
    if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some(ImageFormat::Jpeg);
    }
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some(ImageFormat::Png);
    }
    if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        return Some(ImageFormat::Gif);
    }
    if head.starts_with(b"BM") {
        return Some(ImageFormat::Bmp);
    }
    // `II*\0` / `MM\0*` 是经典 TIFF，`II+\0` / `MM\0+` 是 BigTIFF（64 位偏移）
    if head.starts_with(b"II*\0")
        || head.starts_with(b"MM\0*")
        || head.starts_with(b"II+\0")
        || head.starts_with(b"MM\0+")
    {
        return Some(ImageFormat::Tiff);
    }
    if head.len() >= SNIFF_BYTES && &head[..4] == b"RIFF" && &head[8..SNIFF_BYTES] == b"WEBP" {
        return Some(ImageFormat::WebP);
    }
    None
}

/// 格式名（与 Go 侧 `image.Decode` 给的名字一致：`jpeg` 而不是 `jpg`）
pub(crate) fn format_name(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Jpeg => "jpeg",
        ImageFormat::Png => "png",
        ImageFormat::Gif => "gif",
        ImageFormat::Bmp => "bmp",
        ImageFormat::Tiff => "tiff",
        ImageFormat::WebP => "webp",
        _ => "unknown",
    }
}

/// 输出格式的规范名：小写，`jpeg` 归成 `jpg`、`tif` 归成 `tiff`、`heif` 归成 `heic`
pub(crate) fn normalize_format(format: &str) -> String {
    match format.to_lowercase().as_str() {
        "jpeg" => "jpg".to_string(),
        "tif" => "tiff".to_string(),
        "heif" => "heic".to_string(),
        other => other.to_string(),
    }
}

/// 输出格式认不认（`tif` 是 `tiff` 的别名；含 `ico / icns / qoi / tga / pcx / avif / heic / apng`）
pub(crate) fn is_supported_output(format: &str) -> bool {
    matches!(
        normalize_format(format).as_str(),
        "jpg"
            | "png"
            | "gif"
            | "bmp"
            | "tiff"
            | "webp"
            | "ico"
            | "icns"
            | "qoi"
            | "tga"
            | "pcx"
            | "avif"
            | "heic"
            | "apng"
    )
}

/// 读图片并定向：返回观看态像素（RGBA8）与来源格式名
pub(crate) fn read_oriented(path: &str) -> Result<DecodedImage, EngineError> {
    if super::libav::handles(path) {
        return super::libav::read(path);
    }
    let mut reader = open_buffered(path)?;
    let head = read_sniff_head(&mut reader, path)?;
    if let Some(format) = sniff_format(&head) {
        let orientation = exif::read_orientation(&mut reader, format);
        rewind(&mut reader, path)?;
        let pixels = decode(&mut reader, format, path)?;
        return Ok(DecodedImage {
            pixels: geometry::apply_orientation(pixels, orientation),
            format: format_name(format),
        });
    }
    if let Some(extra_fmt) = extra_codecs::sniff_extra(&head, path) {
        let bytes = gopath::read_file(path).map_err(EngineError::Message)?;
        let pixels = extra_codecs::decode_extra(&bytes, extra_fmt)?;
        return Ok(DecodedImage {
            pixels,
            format: extra_fmt.format_name(),
        });
    }
    Err(EngineError::Message(format!(
        "无法识别的图片格式（支持 {KNOWN_FORMATS_TEXT}/ico/tga/pcx）"
    )))
}

/// 只读文件头（`image info` 用）：返回头信息与格式名
pub(crate) fn read_header(path: &str) -> Result<(headers::ImageHeader, &'static str), EngineError> {
    let mut reader = open_buffered(path)?;
    let head = read_sniff_head(&mut reader, path).map_err(|err| unreadable_info(path, err.to_string()))?;
    if let Some(format) = sniff_format(&head) {
        let header = headers::read_header(&mut reader, format)
            .map_err(|reason| unreadable_info(path, reason))?;
        return Ok((header, format_name(format)));
    }
    if let Some(extra_fmt) = extra_codecs::sniff_extra(&head, path) {
        let bytes = gopath::read_file(path).map_err(|reason| unreadable_info(path, reason))?;
        let header = extra_codecs::read_extra_header(&bytes, extra_fmt)
            .map_err(|reason| unreadable_info(path, reason))?;
        return Ok((header, extra_fmt.format_name()));
    }
    Err(unreadable_info(
        path,
        format!("无法识别的图片格式（支持 {KNOWN_FORMATS_TEXT}/ico/tga/pcx）"),
    ))
}

/// 读开头至多 32 字节用于格式嗅探（覆盖 WebP 12B 与 TGA 18B）
fn read_sniff_head<R: Read>(reader: &mut R, path: &str) -> Result<Vec<u8>, EngineError> {
    let mut head = [0u8; 32];
    let mut filled = 0;
    while filled < head.len() {
        match reader.read(&mut head[filled..]) {
            Ok(0) => break,
            Ok(count) => filled += count,
            Err(read_err) => {
                return Err(EngineError::Message(gopath::go_path_error(
                    "read", path, &read_err,
                )));
            }
        }
    }
    Ok(head[..filled].to_vec())
}

fn open_buffered(path: &str) -> Result<BufReader<File>, EngineError> {
    let file =
        File::open(path).map_err(|open_err| gopath::go_path_error("open", path, &open_err))?;
    Ok(BufReader::with_capacity(READ_BUFFER_BYTES, file))
}

fn rewind<R: Seek>(reader: &mut R, path: &str) -> Result<(), EngineError> {
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|seek_err| EngineError::Message(gopath::go_path_error("seek", path, &seek_err)))?;
    Ok(())
}

fn unreadable_info(path: &str, reason: String) -> EngineError {
    EngineError::Message(format!("无法读取图片信息 {}: {reason}", gopath::base(path)))
}

fn decode<R: BufRead + Seek>(
    reader: &mut R,
    format: ImageFormat,
    path: &str,
) -> Result<RgbaImage, EngineError> {
    // 「低位在前」的 TIFF（FillOrder=2）两个库都不认：先在内存里翻成常规位序再解
    let lsb_first = format == ImageFormat::Tiff && tiffgap::bits_are_lsb_first(reader);
    rewind(reader, path)?;
    let first_try = if lsb_first {
        let bytes = tiffgap::normalize_bit_order(read_tiff(path)?);
        decode_with_libraries(&mut Cursor::new(bytes), format)
    } else {
        decode_with_libraries(reader, format)
    };
    first_try
        .or_else(|image_err| decode_beyond_libraries(reader, format, path, lsb_first, image_err))
}

/// 让 `image` 库解一次（带内存上限）
fn decode_with_libraries<R: BufRead + Seek>(
    reader: &mut R,
    format: ImageFormat,
) -> Result<RgbaImage, ImageError> {
    let mut limits = Limits::default();
    limits.max_alloc = Some(u64::try_from(MAX_DECODE_PIXELS * 4).unwrap_or(u64::MAX));
    let mut image_reader = ImageReader::with_format(reader, format);
    image_reader.limits(limits);
    image_reader.decode().map(|decoded| decoded.into_rgba8())
}

/// `image` 库读不了：TIFF 先问自写的缺口读取器，再是明确认得出的长尾（交给内置的 FFmpeg）。
/// 都读不了时报缺口读取器的原因（更具体），没有的话报库的原因
fn decode_beyond_libraries<R: BufRead + Seek>(
    reader: &mut R,
    format: ImageFormat,
    path: &str,
    lsb_first: bool,
    image_err: ImageError,
) -> Result<RgbaImage, EngineError> {
    let library_failure = || {
        Err::<RgbaImage, _>(EngineError::Message(format!(
            "无法解码图片 {}: {}",
            gopath::base(path),
            decode_failure_reason(&image_err)
        )))
    };
    match format {
        // 调色板 / YCbCr / 传真的 TIFF 是 image 库的盲区：先问自写的缺口读取器
        ImageFormat::Tiff => {
            let mut bytes = read_tiff(path)?;
            if lsb_first {
                bytes = tiffgap::normalize_bit_order(bytes);
            }
            let gap_failure = match tiffgap::decode(&bytes) {
                Some(Ok(pixels)) => return Ok(pixels),
                Some(Err(reason)) => Some(reason),
                None => None,
            };
            let gap_failure = gap_failure.unwrap_or_else(|| library_failure().unwrap_err());
            // 缺口读取器读不了：明确认得出、FFmpeg 读得了的那一种（二维 Group 3 传真）才交给它，
            // 解出来的尺寸要与文件头核对
            let Some(extent) = tiffgap::ffmpeg_tail(&bytes)? else {
                return Err(gap_failure);
            };
            // 库不在时照旧报缺口读取器的原因
            if !super::libav::tools_available() {
                return Err(gap_failure);
            }
            match super::libav::read_long_tail(path, "tiff", PipeGuard::LoggedWarnings) {
                Ok(pixels) if pixels.dimensions() == extent => Ok(pixels),
                // 解码器在日志里报了错（翻坏的字节），或解出来的尺寸对不上：数据损坏
                _ => Err(EngineError::Message(format!(
                    "无法解码图片 {}: 二维编码的传真数据损坏，或文件不完整",
                    gopath::base(path)
                ))),
            }
        }
        // 库不认的长尾，从帧头认出来交给 FFmpeg；被截断的照旧报库的原因
        ImageFormat::Jpeg => match jpeg_tail(reader) {
            Some(JpegTail::EightBit) => {
                super::libav::read_long_tail(path, "jpeg", PipeGuard::Explode)
                    .or_else(|_| library_failure())
            }
            Some(JpegTail::Wide {
                precision,
                unscaled,
            }) => super::libav::read_wide_lossless(path, precision, unscaled)
                .or_else(|_| library_failure()),
            // 算术编码的 JPEG 库与 FFmpeg 都没有解码器：如实说不支持，别报成文件损坏
            Some(JpegTail::Arithmetic) => {
                Err(EngineError::Message(ARITHMETIC_JPEG_TEXT.to_string()))
            }
            None => library_failure(),
        },
        _ => library_failure(),
    }
}

/// 把 TIFF 整个读进来（缺口读取器与位序归一都要完整的字节）
fn read_tiff(path: &str) -> Result<Vec<u8>, EngineError> {
    gopath::read_file(path).map_err(EngineError::Message)
}

/// JPEG 的长尾怎么解（都从帧头认出来）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JpegTail {
    /// 8 位的像素、库不认而 FFmpeg 认：无损编码、12 位的 Huffman 编码、横向采样因子 3
    EightBit,
    /// 8 位以上的无损编码：FFmpeg 把样本原样放进 16 位的字里，得按精度折回 8 位。
    /// `unscaled`：样本确实是原样的（按 RGB 存的实测如此；按 YCbCr 存的 FFmpeg 会左移到满量程）
    Wide { precision: u8, unscaled: bool },
    /// 算术编码：哪边都没有解码器
    Arithmetic,
}

/// JPEG 的库读不了之后走哪条路。从头扫段找帧头
fn jpeg_tail<R: BufRead + Seek>(reader: &mut R) -> Option<JpegTail> {
    if reader.rewind().is_err() {
        return None;
    }
    let frame = exif::scan_jpeg(reader).frame?;
    if frame.marker == JPEG_MARKER_LOSSLESS && frame.precision > JPEG_PRECISION_EIGHT {
        return (frame.precision <= JPEG_PRECISION_WIDEST).then_some(JpegTail::Wide {
            precision: frame.precision,
            unscaled: frame.component_ids[..3] == JPEG_RGB_COMPONENT_IDS,
        });
    }
    if frame.marker >= JPEG_MARKER_ARITHMETIC_FIRST {
        return Some(JpegTail::Arithmetic);
    }
    let huffman_tail = frame.marker <= JPEG_MARKER_HUFFMAN_LAST
        && (frame.precision == JPEG_PRECISION_TWELVE || sampling_factor_is_three(&frame));
    (frame.marker == JPEG_MARKER_LOSSLESS || huffman_tail).then_some(JpegTail::EightBit)
}

/// 帧头里有分量的横向采样因子是 3
fn sampling_factor_is_three(frame: &exif::JpegFrame) -> bool {
    frame.sampling[..usize::from(frame.components)]
        .iter()
        .any(|sampling| sampling >> JPEG_SAMPLING_HORIZONTAL_SHIFT == JPEG_SAMPLING_FACTOR_THREE)
}

/// 解码失败的原因：中文要点（不照搬库的英文原话）
fn decode_failure_reason(image_err: &ImageError) -> String {
    use image::error::UnsupportedErrorKind;
    match image_err {
        ImageError::IoError(io_err) => gopath::go_io_error_text(io_err),
        ImageError::Decoding(_) | ImageError::Encoding(_) => "图片数据损坏或无法识别".to_string(),
        ImageError::Unsupported(unsupported) => match unsupported.kind() {
            UnsupportedErrorKind::Format(_) => "不是该格式的图片".to_string(),
            UnsupportedErrorKind::Color(_) => "色彩类型不支持".to_string(),
            UnsupportedErrorKind::GenericFeature(feature) => {
                format!("不支持的变体（{feature}）")
            }
            _ => "格式不支持".to_string(),
        },
        ImageError::Limits(_) => "图片过大，超出解码内存上限".to_string(),
        ImageError::Parameter(_) => "图片参数非法".to_string(),
    }
}

/// 编码失败的原因
fn encode_failure_reason(image_err: &ImageError) -> String {
    match image_err {
        ImageError::Parameter(_) => "尺寸超出该格式的上限，或参数非法".to_string(),
        _ => decode_failure_reason(image_err),
    }
}

/// 全不透明：写盘前去掉 alpha 通道（PNG / BMP / TIFF / WebP 写成三通道变体）
pub(crate) fn is_opaque(pixels: &RgbaImage) -> bool {
    pixels.pixels().all(|pixel| pixel.0[3] == u8::MAX)
}

/// 去掉 alpha 通道的像素字节（每像素 3 字节）
fn rgb_bytes(pixels: &RgbaImage) -> Vec<u8> {
    pixels
        .pixels()
        .flat_map(|pixel| [pixel.0[0], pixel.0[1], pixel.0[2]])
        .collect()
}

/// 按格式编码成字节。`format` 是输出扩展名或格式名（不分大小写）；
/// `quality` 对 JPEG / 有损 WebP / AVIF 生效（WebP `quality == 100` 或无 FFmpeg 时自动走纯 Rust 无损）
pub(crate) fn encode_image(
    pixels: &RgbaImage,
    format: &str,
    quality: u8,
) -> Result<Vec<u8>, EngineError> {
    encode_image_for_output(pixels, format, quality, None, None)
}

/// 扩展编码入口：支持可选 `output_hint`（AVIF 同目录临时容器）与 `exif_payload`（JPEG 保留 EXIF）
pub(crate) fn encode_image_for_output(
    pixels: &RgbaImage,
    format: &str,
    quality: u8,
    output_hint: Option<&str>,
    exif_payload: Option<&[u8]>,
) -> Result<Vec<u8>, EngineError> {
    let label = normalize_format(format);
    if label == "tiff" {
        return encode_tiff(pixels);
    }
    if label == "ico" {
        return encode_ico(pixels);
    }
    if label == "tga" {
        return encode_tga(pixels);
    }
    if label == "pcx" {
        return extra_codecs::encode_pcx(pixels);
    }
    if label == "icns" {
        return super::design_formats::encode_icns(pixels);
    }
    if label == "qoi" {
        return super::design_formats::encode_qoi(pixels);
    }
    if label == "apng" {
        return super::design_formats::encode_apng_single(pixels);
    }
    if label == "heic" {
        return super::heic_write::encode_heic(pixels, quality);
    }
    if label == "avif" {
        if !super::libav::ffmpeg_available() {
            return Err(EngineError::Message(
                "编码 AVIF 需要内置或外置 FFmpeg（libaom-av1）".to_string(),
            ));
        }
        let hint = output_hint.unwrap_or("out.avif");
        return super::libav::encode_avif_beside(pixels, hint, quality);
    }
    if label == "webp" && quality < 100 && super::libav::ffmpeg_available()
        && let Ok(lossy_webp) = super::libav::encode_webp_lossy(pixels, quality)
    {
        return Ok(lossy_webp);
    }
    let (width, height) = pixels.dimensions();
    let mut buffer = Vec::new();
    let encode_result = match label.as_str() {
        // JPEG 没有通道：丢掉 alpha（透明处露出存着的颜色）
        "jpg" => JpegEncoder::new_with_quality(&mut buffer, quality).write_image(
            &rgb_bytes(pixels),
            width,
            height,
            ExtendedColorType::Rgb8,
        ),
        "png" | "gif" | "bmp" | "webp" => {
            let opaque_rgb = is_opaque(pixels).then(|| rgb_bytes(pixels));
            let (data, color_type): (&[u8], ExtendedColorType) = match &opaque_rgb {
                Some(rgb) => (rgb.as_slice(), ExtendedColorType::Rgb8),
                None => (pixels.as_raw(), ExtendedColorType::Rgba8),
            };
            match label.as_str() {
                "png" => PngEncoder::new_with_quality(
                    &mut buffer,
                    CompressionType::Best,
                    FilterType::Adaptive,
                )
                .write_image(data, width, height, color_type),
                "gif" => GifEncoder::new(&mut buffer).write_image(data, width, height, color_type),
                "bmp" => BmpEncoder::new(&mut buffer).write_image(data, width, height, color_type),
                _ => WebPEncoder::new_lossless(&mut buffer)
                    .write_image(data, width, height, color_type),
            }
        }
        _ => return Err(EngineError::Message(format!("不支持的输出格式: {format}"))),
    };
    encode_result.map_err(|encode_err| {
        EngineError::Message(format!(
            "编码 {label} 失败: {}",
            encode_failure_reason(&encode_err)
        ))
    })?;
    if label == "jpg"
        && let Some(payload) = exif_payload
    {
        return Ok(exif::inject_jpeg_exif(&buffer, payload));
    }
    Ok(buffer)
}

/// TIFF 写 Deflate 压缩（image 的封装只写不压缩；Go 侧同样不压缩）
fn encode_tiff(pixels: &RgbaImage) -> Result<Vec<u8>, EngineError> {
    let (width, height) = pixels.dimensions();
    // tiff 的编码器要能回写偏移，得给它能 seek 的游标
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut encoder = TiffEncoder::new(&mut cursor)
            .map_err(tiff_encode_error)?
            .with_compression(Compression::Deflate(DeflateLevel::Balanced));
        let write_result = if is_opaque(pixels) {
            encoder.write_image::<colortype::RGB8>(width, height, &rgb_bytes(pixels))
        } else {
            encoder.write_image::<colortype::RGBA8>(width, height, pixels.as_raw())
        };
        write_result.map_err(tiff_encode_error)?;
    }
    Ok(cursor.into_inner())
}

fn tiff_encode_error(tiff_err: tiff::TiffError) -> EngineError {
    EngineError::Message(format!("编码 tiff 失败: {tiff_err}"))
}

/// 标准 Windows / Favicon 多尺寸 ICO 边长阶梯
const ICO_STANDARD_SIZES: [u32; 6] = [16, 32, 48, 64, 128, 256];

/// ICO 单帧最大边长（Windows PNG-in-ICO 规范上限 256，字节编码中 0 代表 256）
const ICO_MAX_SIDE: u32 = 256;

/// 多尺寸 PNG-in-ICO 编码（纯 Rust 零新依赖）：按原图最大边挑选合适的标准图标阶梯，
/// 每帧居中适配透明正方形后以 PNG 嵌入 ICONDIR / ICONDIRENTRY，Windows / macOS / 浏览器通吃
fn encode_ico(pixels: &RgbaImage) -> Result<Vec<u8>, EngineError> {
    let (src_width, src_height) = pixels.dimensions();
    if src_width == 0 || src_height == 0 {
        return Err(EngineError::Message("编码 ico 失败: 图片尺寸为空".to_string()));
    }
    let max_src = src_width.max(src_height);
    let mut target_sizes: Vec<u32> = ICO_STANDARD_SIZES
        .iter()
        .copied()
        .filter(|size| *size <= max_src)
        .collect();
    if target_sizes.is_empty() {
        target_sizes.push(max_src.clamp(16, ICO_MAX_SIDE));
    }

    let mut frames: Vec<(u32, Vec<u8>)> = Vec::with_capacity(target_sizes.len());
    for side in target_sizes {
        let canvas = fit_square_rgba(pixels, side);
        let mut png_bytes = Vec::new();
        PngEncoder::new_with_quality(&mut png_bytes, CompressionType::Best, FilterType::Adaptive)
            .write_image(canvas.as_raw(), side, side, ExtendedColorType::Rgba8)
            .map_err(|enc_err| {
                EngineError::Message(format!(
                    "编码 ico 失败: {}",
                    encode_failure_reason(&enc_err)
                ))
            })?;
        frames.push((side, png_bytes));
    }

    let count = u16::try_from(frames.len()).unwrap_or(u16::MAX);
    let header_size = 6usize + usize::from(count) * 16;
    let total_payload: usize = frames.iter().map(|(_, data)| data.len()).sum();
    let mut output = Vec::with_capacity(header_size + total_payload);

    // ICONDIR: Reserved(2)=0, Type(2)=1 (ICO), Count(2)
    output.extend_from_slice(&0u16.to_le_bytes());
    output.extend_from_slice(&1u16.to_le_bytes());
    output.extend_from_slice(&count.to_le_bytes());

    let mut offset = header_size as u32;
    for (side, png_bytes) in &frames {
        let dim_byte = if *side >= ICO_MAX_SIDE { 0u8 } else { *side as u8 };
        output.push(dim_byte); // Width
        output.push(dim_byte); // Height
        output.push(0); // ColorCount
        output.push(0); // Reserved
        output.extend_from_slice(&1u16.to_le_bytes()); // Planes
        output.extend_from_slice(&32u16.to_le_bytes()); // BitCount
        let byte_len = u32::try_from(png_bytes.len()).unwrap_or(u32::MAX);
        output.extend_from_slice(&byte_len.to_le_bytes()); // BytesInRes
        output.extend_from_slice(&offset.to_le_bytes()); // ImageOffset
        offset = offset.saturating_add(byte_len);
    }
    for (_, png_bytes) in frames {
        output.extend_from_slice(&png_bytes);
    }
    Ok(output)
}

/// 等比居中适配到 `side × side` 透明正方形画布（ICO / ICNS 帧用）
pub(crate) fn fit_square_rgba(pixels: &RgbaImage, side: u32) -> RgbaImage {
    let (src_width, src_height) = pixels.dimensions();
    if src_width == side && src_height == side {
        return pixels.clone();
    }
    let scale = (f64::from(side) / f64::from(src_width)).min(f64::from(side) / f64::from(src_height));
    let target_w = ((f64::from(src_width) * scale).round() as u32).clamp(1, side);
    let target_h = ((f64::from(src_height) * scale).round() as u32).clamp(1, side);
    let resized = image::imageops::resize(
        pixels,
        target_w,
        target_h,
        image::imageops::FilterType::Lanczos3,
    );
    let mut square = RgbaImage::from_pixel(side, side, image::Rgba([0, 0, 0, 0]));
    let offset_x = (side - target_w) / 2;
    let offset_y = (side - target_h) / 2;
    image::imageops::overlay(&mut square, &resized, i64::from(offset_x), i64::from(offset_y));
    square
}

/// 无压缩 TrueColor TGA（纯 Rust 零新依赖）：不透明写 24-bit BGR，含透明写 32-bit BGRA，原点左上
fn encode_tga(pixels: &RgbaImage) -> Result<Vec<u8>, EngineError> {
    let (width, height) = pixels.dimensions();
    let (Ok(w16), Ok(h16)) = (u16::try_from(width), u16::try_from(height)) else {
        return Err(EngineError::Message(
            "编码 tga 失败: TGA 单边尺寸上限为 65535 像素".to_string(),
        ));
    };
    let opaque = is_opaque(pixels);
    let bpp: u8 = if opaque { 24 } else { 32 };
    let descriptor: u8 = if opaque { 0x20 } else { 0x28 }; // bit 5 = top-left origin, low 4 bits = alpha bits
    let bytes_per_pixel = usize::from(bpp / 8);
    let mut output = Vec::with_capacity(
        18 + (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(bytes_per_pixel),
    );
    // 18-byte TGA header
    output.push(0); // ID length
    output.push(0); // Color map type
    output.push(2); // Uncompressed TrueColor
    output.extend_from_slice(&[0u8; 5]); // Color map spec
    output.extend_from_slice(&0u16.to_le_bytes()); // X-origin
    output.extend_from_slice(&0u16.to_le_bytes()); // Y-origin
    output.extend_from_slice(&w16.to_le_bytes()); // Width
    output.extend_from_slice(&h16.to_le_bytes()); // Height
    output.push(bpp); // Pixel depth
    output.push(descriptor); // Image descriptor

    for pixel in pixels.pixels() {
        let [red, green, blue, alpha] = pixel.0;
        output.push(blue);
        output.push(green);
        output.push(red);
        if !opaque {
            output.push(alpha);
        }
    }
    Ok(output)
}

/// 把编码好的字节落到文件（Go `os.Create` 的权限位，受 umask 约束）
pub(crate) fn write_file(path: &str, bytes: &[u8], mode: u32) -> Result<(), EngineError> {
    gopath::write_file(path, bytes, mode).map_err(EngineError::Message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_the_six_formats() {
        assert_eq!(
            sniff_format(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Some(ImageFormat::Jpeg)
        );
        assert_eq!(sniff_format(b"\x89PNG\r\n\x1a\n"), Some(ImageFormat::Png));
        assert_eq!(sniff_format(b"GIF89a"), Some(ImageFormat::Gif));
        assert_eq!(sniff_format(b"BM\x00\x00"), Some(ImageFormat::Bmp));
        assert_eq!(sniff_format(b"II*\0"), Some(ImageFormat::Tiff));
        assert_eq!(sniff_format(b"MM\0*"), Some(ImageFormat::Tiff));
        assert_eq!(sniff_format(b"II+\0"), Some(ImageFormat::Tiff));
        assert_eq!(sniff_format(b"MM\0+"), Some(ImageFormat::Tiff));
        assert_eq!(
            sniff_format(b"RIFF\x00\x00\x00\x00WEBPVP8 "),
            Some(ImageFormat::WebP)
        );
        assert_eq!(sniff_format(b"RIFF\x00\x00\x00\x00WAVE"), None);
        assert_eq!(sniff_format(b""), None);
        assert_eq!(sniff_format(b"RIFF\x00\x00\x00\x00WEB"), None);
    }

    /// 嗅完魔数再读方向：游标不在开头也得读到紧挨 SOI 的 APP1
    /// （门禁的四象限夹具同款造法——曾经从第 16 字节读起，方向 6 的图原样落盘）
    #[test]
    fn orientation_is_read_from_the_start_of_the_file() {
        let dir = std::env::temp_dir().join(format!("zpack-image-codec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");

        // 7×5 的不透明图 → JPEG → SOI 之后插一段 orientation = 6 的 EXIF（大端 TIFF）
        let pixels = RgbaImage::from_pixel(7, 5, image::Rgba([200, 100, 50, 255]));
        let encoded = encode_image(&pixels, "jpg", 90).expect("编码 JPEG");
        // 目录条目 12 字节：标签(2) 类型(2) 个数(4) 值(4)——SHORT 的值靠左放
        let mut tiff = b"MM\0*".to_vec();
        tiff.extend([0, 0, 0, 8]);
        tiff.extend([0, 1]);
        tiff.extend([0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0]);
        tiff.extend([0, 0, 0, 0]);
        let mut payload = b"Exif\0\0".to_vec();
        payload.extend(tiff);
        let mut oriented = encoded[..2].to_vec();
        oriented.extend([0xFF, 0xE1]);
        oriented.extend(u16::try_from(payload.len() + 2).unwrap().to_be_bytes());
        oriented.extend(payload);
        oriented.extend_from_slice(&encoded[2..]);
        let path = dir.join("oriented.jpg");
        std::fs::write(&path, &oriented).expect("写夹具");

        let decoded = read_oriented(path.to_str().expect("路径是 UTF-8")).expect("定向解码");
        assert_eq!(decoded.pixels.dimensions(), (5, 7));
        assert_eq!(decoded.format, "jpeg");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn format_names_are_normalized() {
        assert_eq!(format_name(ImageFormat::Jpeg), "jpeg");
        assert_eq!(format_name(ImageFormat::WebP), "webp");
        assert_eq!(normalize_format("JPEG"), "jpg");
        assert_eq!(normalize_format("Tif"), "tiff");
        assert_eq!(normalize_format(".PNG"), ".png");
        assert!(is_supported_output("jpeg"));
        assert!(is_supported_output("TIF"));
        assert!(!is_supported_output("xyz"));
    }

    /// 解码失败的原因是中文要点
    #[test]
    fn failure_reasons_are_key_points() {
        let corrupt = ImageError::Decoding(image::error::DecodingError::new(
            ImageFormat::Jpeg.into(),
            std::io::Error::other("bad huffman code"),
        ));
        assert_eq!(decode_failure_reason(&corrupt), "图片数据损坏或无法识别");
        let unsupported =
            ImageError::Unsupported(image::error::UnsupportedError::from_format_and_kind(
                ImageFormat::Tiff.into(),
                image::error::UnsupportedErrorKind::GenericFeature("JPEG compression".to_string()),
            ));
        assert_eq!(
            decode_failure_reason(&unsupported),
            "不支持的变体（JPEG compression）"
        );
        let limits = ImageError::Limits(image::error::LimitError::from_kind(
            image::error::LimitErrorKind::DimensionError,
        ));
        assert_eq!(decode_failure_reason(&limits), "图片过大，超出解码内存上限");
        assert_eq!(
            decode_failure_reason(&ImageError::Parameter(
                image::error::ParameterError::from_kind(
                    image::error::ParameterErrorKind::DimensionMismatch,
                ),
            )),
            "图片参数非法"
        );
    }
}
