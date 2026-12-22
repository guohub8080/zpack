//! 要 libav 才解得了的图片交给内置的 FFmpeg：HEIC 家族（heic / heif / avif）与 HDR 家族（exr / Radiance hdr / jxl），
//! 以及几个库都读不了的长尾（二维编码的 Group 3 传真、无损 / 12 位 / 特殊采样的 JPEG）。ffmpeg 子进程把像素
//! 写进管道，这里不碰 libav 的 FFI（子进程的来由见 `media::toolprocess`）。
//!
//! 三条路：
//! - 整数族（HEIC 家族）：`-pix_fmt rgba`，YUV → RGB 交给 swscale——与系统 ffmpeg 转出来的逐位相同。Go 绕了一道
//!   rgba64le 再取高字节，那条路没有加速实现，与标准转换差到 76 级。带透明通道的 AVIF / HEIC 另走
//!   `alphamerge`：透明通道是容器里另一张单通道的辅助图，ffmpeg 只把它列成第二条流、不会自己并上去
//! - 浮点族（HDR 家族）：不指定像素格式，解码器原样吐出，格式名从 `showinfo` 的日志里读，字节交给
//!   [`super::rawpixels`] 解释——swscale 在像素格式之间转换会把超过 1 的浮点值钳到 1
//! - PNG 管道：整数族的字节数与容器头里的尺寸对不上时、以及长尾——尺寸跟着像素走。宽样本的无损 JPEG
//!   另取 16 位的像素自己折（[`read_wide_lossless`]）
//!
//! ffmpeg 不能当万能兜底：它对解不好的输入会静默吐出一帧垃圾（整片绿或全黑），退出码 0、日志里也不吭声
//! （tiffcp 写的 JPEG + YCbCr 的 TIFF、分块存放的 TIFF 实测如此）。所以这里两条约束：
//! - HEIC / HDR 家族与 JPEG 长尾解码时带 `-err_detect explode`——解码器报了错就让整次调用失败
//! - 长尾只接明确认得出的那几种（调用方判断），不认得的一律照旧报库的原因；TIFF 不能带 explode
//!   （[`PipeGuard::LoggedWarnings`]），改看解码器在日志里有没有说话

use std::io::Read;
use std::time::Duration;

use image::RgbaImage;

use crate::archive::EngineError;
use crate::contract::gopath;
use crate::media::ffmpegcli::Tool;
use crate::media::toolprocess::{ToolRunner, tool_error};
use crate::tools::json::{JsonValue, parse_json};

use super::codec::{DecodedImage, MAX_DECODE_PIXELS};
use super::{geometry, heifmeta, rawpixels};

/// 库不在时的说明（没跑过静态产线的纯构建）
pub const NEEDS_FULL_BUILD_TEXT: &str =
    "zpack 解码 HEIC / HDR 图片需完整版（本平台的 ffmpeg 静态产线尚未接入）";

/// RGBA8 每个像素的字节数
const RGBA_PIXEL_BYTES: usize = 4;

/// 解码时遇到任何错误都让 ffmpeg 失败，不要「尽量修复」（HEIC / HDR 家族用）：缺省时它对解不好的输入会
/// 静默吐出一帧垃圾。TIFF 不能带它——ffmpeg 自己的 TIFF 解码器带上它连好文件都报错（实测）
const STRICT_DECODING: [&str; 2] = ["-err_detect", "explode"];

/// 一次解码（或探测）最多等多久：解码器碰到截断的输入可能一直转下去（截断的 JPEG XL 实测如此）。
/// 常规图片是秒级，两分钟留给超大图
const DECODE_TIME_LIMIT: Duration = Duration::from_secs(120);

/// 宿主（或测试）改过的上限；只认第一次设的
static TIME_LIMIT: std::sync::OnceLock<Duration> = std::sync::OnceLock::new();

/// 改一次解码最多等多久（[`DECODE_TIME_LIMIT`] 是缺省值）；只认第一次设的
pub fn set_decode_time_limit(limit: Duration) {
    let _ = TIME_LIMIT.set(limit);
}

/// 一次解码（或探测）最多等多久
fn decode_time_limit() -> Duration {
    TIME_LIMIT.get().copied().unwrap_or(DECODE_TIME_LIMIT)
}

/// 读容器头先读这么多字节：`meta` 盒子通常紧跟在 `ftyp` 后面、远小于它；不够再读整个文件
const HEADER_PREFIX_BYTES: usize = 1024 * 1024;

/// 这条路径归这里管：HEIC 家族或 HDR 家族（看扩展名——这两类没有可靠的魔数嗅探点：HEIC 与 MP4 共用一个 ftyp）
pub(crate) fn handles(path: &str) -> bool {
    format_name(path).is_some()
}

/// 扩展名 → 来源格式名（结果 JSON 的 `source_format`）；不是这两类返回 None
pub(crate) fn format_name(path: &str) -> Option<&'static str> {
    match gopath::ext(path)
        .trim_start_matches('.')
        .to_lowercase()
        .as_str()
    {
        "avif" => Some("avif"),
        "exr" => Some("exr"),
        "hdr" | "rgbe" => Some("hdr"),
        "heic" => Some("heic"),
        "heif" => Some("heif"),
        "jxl" => Some("jxl"),
        _ => None,
    }
}

/// 内置/外置 ffmpeg 在不在（仅编码器用，不要求 ffprobe）
pub(crate) fn ffmpeg_available() -> bool {
    Tool::Ffmpeg.available()
}

/// 用 FFmpeg `libwebp` 通过零落盘内存管道编码有损 WebP（对应格式工厂 Optimize WebP）
pub(crate) fn encode_webp_lossy(pixels: &RgbaImage, quality: u8) -> Result<Vec<u8>, EngineError> {
    let runner = ffmpeg_only_runner()?;
    let (width, height) = pixels.dimensions();
    let args: Vec<String> = [
        "-v",
        "error",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgba",
        "-s:v",
        &format!("{width}x{height}"),
        "-i",
        "pipe:0",
        "-frames:v",
        "1",
        "-c:v",
        "libwebp",
        "-quality",
        &quality.clamp(1, 100).to_string(),
        "-compression_level",
        "4",
        "-f",
        "webp",
        "pipe:1",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    let run = runner
        .run_with_stdin(Tool::Ffmpeg, &args, pixels.as_raw(), Some(decode_time_limit()))
        .map_err(tool_error)?;
    if run.exit_code != 0 || run.stdout.is_empty() {
        return Err(EngineError::Message(format!(
            "编码有损 WebP 失败: {}",
            run.stderr_text()
                .lines()
                .map(str::trim)
                .rfind(|l| !l.is_empty())
                .unwrap_or("libwebp 不可用")
        )));
    }
    Ok(run.stdout)
}

/// 用 FFmpeg `libaom-av1` 编码 AVIF（使用同目录临时文件落盘后读回，析构自动清理）
pub(crate) fn encode_avif_beside(
    pixels: &RgbaImage,
    output_hint: &str,
    quality: u8,
) -> Result<Vec<u8>, EngineError> {
    let runner = ffmpeg_only_runner()?;
    let (width, height) = pixels.dimensions();
    let scratch = crate::media::ffmpeg::ScratchFile::beside(output_hint, "avif");
    // quality 1..100 线性映射到 AV1 CRF 62..8（越大画质越高）
    let crf = (63 - ((u16::from(quality.clamp(1, 100)) * 55) / 100)).clamp(8, 62);
    let args: Vec<String> = [
        "-v",
        "error",
        "-y",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgba",
        "-s:v",
        &format!("{width}x{height}"),
        "-i",
        "pipe:0",
        "-frames:v",
        "1",
        "-c:v",
        "libaom-av1",
        "-still-picture",
        "1",
        "-cpu-used",
        "6",
        "-crf",
        &crf.to_string(),
        "-pix_fmt",
        "yuv420p",
        "-f",
        "avif",
        scratch.path(),
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    let run = runner
        .run_with_stdin(Tool::Ffmpeg, &args, pixels.as_raw(), Some(decode_time_limit()))
        .map_err(tool_error)?;
    if run.exit_code != 0 {
        return Err(EngineError::Message(format!(
            "编码 AVIF 失败: {}",
            run.stderr_text()
                .lines()
                .map(str::trim)
                .rfind(|l| !l.is_empty())
                .unwrap_or("libaom-av1 不可用")
        )));
    }
    gopath::read_file(scratch.path()).map_err(EngineError::Message)
}

/// 内置的 ffmpeg / ffprobe 在不在
pub(crate) fn tools_available() -> bool {
    Tool::Ffmpeg.available() && Tool::Ffprobe.available()
}

/// 只看容器头的探测结果（不解码像素）
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProbedImage {
    /// 存储尺寸（没折算方向）
    pub width: u32,
    pub height: u32,
    /// 编码名（hevc / av1 / exr / jpegxl…）
    pub codec_name: String,
    /// EXIF Orientation（HEIC 的 `irot` 折算过来；其余恒为 1）
    pub orientation: u8,
    /// alpha 辅助图在第几条视频流上（ffprobe 的流序号；不透明的图是 None）
    pub alpha_stream: Option<usize>,
}

impl ProbedImage {
    /// 观看态尺寸
    pub(crate) fn display_dimensions(&self) -> (u32, u32) {
        if (5..=8).contains(&self.orientation) {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        }
    }
}

/// 只读容器头：宽、高、编码名、方向，以及透明通道在哪条流上（`image info` 与缩放前的尺寸估算用）
pub(crate) fn probe(path: &str) -> Result<ProbedImage, EngineError> {
    let format = format_name(path).unwrap_or("heic");
    let runner = runner()?;
    // 透明通道只有 HEIF 容器有（HDR 家族不是）：先看容器头，再拿它去 ffprobe 的清单里对那一条流
    let primary = if is_float_family(format) {
        None
    } else {
        container_properties(path)
    };
    // `-i` 把输入与选项分开：文件名以 `-` 开头也不会被当成选项
    let args = tool_args(
        path,
        &["-v", "error"],
        &[
            "-show_entries",
            "stream=codec_type,index,width,height,codec_name,pix_fmt",
            "-of",
            "json",
        ],
    );
    let run = run_tool(&runner, Tool::Ffprobe, &args)?;
    if run.exit_code != 0 {
        return Err(unreadable(format));
    }
    let alpha_extent = primary.and_then(|primary| primary.alpha_extent);
    let Some(mut probed) = parse_probe_report(&run.stdout_text(), alpha_extent) else {
        return Err(unreadable(format));
    };
    if let Some(primary) = primary {
        apply_container_properties(&mut probed, primary);
    }
    Ok(probed)
}

/// ffprobe 的 JSON 报告 → 探测结果（没有视频流、尺寸为 0 的返回 None）。`alpha_extent` 是容器头里
/// alpha 辅助图的尺寸：清单里另有一条同尺寸的单通道（gray）视频流，就是它
fn parse_probe_report(report_text: &str, alpha_extent: Option<(u32, u32)>) -> Option<ProbedImage> {
    let report = parse_json(report_text.as_bytes()).ok()?;
    let JsonValue::Array(streams) = report.get("streams")? else {
        return None;
    };
    let stream = streams.iter().find(|stream| is_video(stream))?;
    let width = integer_field(stream, "width");
    let height = integer_field(stream, "height");
    let to_u32 = |value: i64| u32::try_from(value).ok().filter(|value| *value > 0);
    let alpha_stream = alpha_extent.and_then(|(alpha_width, alpha_height)| {
        streams
            .iter()
            .filter(|stream| is_video(stream))
            .filter(|stream| text_field(stream, "pix_fmt") == "gray")
            .find(|stream| {
                integer_field(stream, "width") == i64::from(alpha_width)
                    && integer_field(stream, "height") == i64::from(alpha_height)
            })
            .and_then(|stream| usize::try_from(integer_field(stream, "index")).ok())
    });
    Some(ProbedImage {
        width: to_u32(width)?,
        height: to_u32(height)?,
        codec_name: text_field(stream, "codec_name").to_string(),
        orientation: 1,
        alpha_stream,
    })
}

/// 清单里的这一条是视频流（没写 `codec_type` 的老报告也当是——这里的清单只列视频）
fn is_video(stream: &JsonValue) -> bool {
    stream
        .get("codec_type")
        .is_none_or(|value| matches!(value, JsonValue::Str(kind) if kind == "video"))
}

/// 取整数字段（ffprobe 偶尔把数字写成字符串）
fn integer_field(value: &JsonValue, key: &str) -> i64 {
    match value.get(key) {
        Some(JsonValue::Number(number)) => *number as i64,
        Some(JsonValue::Str(text)) => text.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

/// 取字符串字段
fn text_field<'a>(value: &'a JsonValue, key: &str) -> &'a str {
    match value.get(key) {
        Some(JsonValue::Str(text)) => text.as_str(),
        _ => "",
    }
}

/// 用主条目的属性修正 ffprobe 的报告：`ispe` 给的是整张图的尺寸（ffprobe 对多块拼的大图报的是瓦片尺寸），
/// `irot` 给的是方向；容器头里没有的那一样保留 ffprobe 的
fn apply_container_properties(probed: &mut ProbedImage, primary: heifmeta::PrimaryItem) {
    if let Some((width, height)) = primary.extent {
        probed.width = width;
        probed.height = height;
    }
    probed.orientation = primary.orientation();
}

/// 主条目的属性：先读文件头，里面没有完整的 `meta`（它排在数据之后，或文件头里根本认不出）再读整个文件
fn container_properties(path: &str) -> Option<heifmeta::PrimaryItem> {
    heifmeta::primary_item(&read_prefix(path, HEADER_PREFIX_BYTES)?).or_else(|| {
        let whole = gopath::read_file(path).ok()?;
        heifmeta::primary_item(&whole)
    })
}

/// 文件开头的至多 `limit` 字节（文件更短就是整个文件）
fn read_prefix(path: &str, limit: usize) -> Option<Vec<u8>> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut buffer = vec![0; limit];
    let mut filled = 0;
    while filled < limit {
        let read = file.read(&mut buffer[filled..]).ok()?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    buffer.truncate(filled);
    Some(buffer)
}

/// 解出观看态像素
pub(crate) fn read(path: &str) -> Result<DecodedImage, EngineError> {
    let format = format_name(path).unwrap_or("heic");
    let probed = probe(path)?;
    ensure_decodable(&probed)?;
    let runner = runner()?;
    let (width, height) = (probed.width, probed.height);
    let pixels = if is_float_family(format) {
        let (bytes, pixel_format) = native_pixels(&runner, path, format)?;
        rawpixels::decode(&bytes, &pixel_format, width, height).map_err(|reason| match reason {
            rawpixels::NativeError::UnknownFormat => EngineError::Message(format!(
                "暂不支持 {format} 图片：解码出来的像素格式 {pixel_format} 还没有接线"
            )),
            rawpixels::NativeError::SizeMismatch => unreadable(format),
        })?
    } else {
        let alpha_stream = probed.alpha_stream;
        let stored = match rgba_pixels(&runner, path, width, height, format, alpha_stream)? {
            Some(bytes) => {
                RgbaImage::from_raw(width, height, bytes).ok_or_else(|| unreadable(format))?
            }
            // 容器头里的尺寸与实际解出来的对不上（读不到 ispe 时只能信 ffprobe，而它报的可能是瓦片）：
            // 改经 PNG 管道，尺寸跟着像素走
            None => png_pipe(&runner, path, format, PipeGuard::Explode, alpha_stream)?,
        };
        geometry::apply_orientation(stored, i32::from(probed.orientation))
    };
    Ok(DecodedImage { pixels, format })
}

/// HDR 家族按浮点读
fn is_float_family(format: &str) -> bool {
    matches!(format, "exr" | "hdr" | "jxl")
}

/// 像素数在解码上限之内
fn ensure_decodable(probed: &ProbedImage) -> Result<(), EngineError> {
    let pixels = probed.width as usize * probed.height as usize;
    if pixels > MAX_DECODE_PIXELS {
        return Err(EngineError::Message(format!(
            "图片过大，超出解码内存上限（{}×{}）",
            probed.width, probed.height
        )));
    }
    Ok(())
}

/// HDR 家族：解码器原样吐出的一帧（不指定像素格式——转换会把超过 1 的值钳到 1），格式名取自 `showinfo` 的日志
fn native_pixels(
    runner: &ToolRunner,
    path: &str,
    format: &str,
) -> Result<(Vec<u8>, String), EngineError> {
    // 日志保持 info 级：`showinfo` 把这一帧的像素格式记在 info 级的日志行里
    let args = tool_args(
        path,
        &[
            "-nostdin",
            "-noautorotate",
            STRICT_DECODING[0],
            STRICT_DECODING[1],
        ],
        &[
            "-an",
            "-sn",
            "-dn",
            "-frames:v",
            "1",
            "-vf",
            "showinfo",
            "-f",
            "rawvideo",
            "-",
        ],
    );
    let run = run_tool(runner, Tool::Ffmpeg, &args)?;
    if run.exit_code != 0 {
        return Err(unreadable(format));
    }
    let stderr_text = run.stderr_text();
    let Some(pixel_format) = showinfo_format(&stderr_text) else {
        return Err(unreadable(format));
    };
    Ok((run.stdout, pixel_format.to_string()))
}

/// `showinfo` 的日志行里这一帧的像素格式：`... duration_time:0.04    fmt:rgb24 cl:unspecified ...`；没有返回 None
fn showinfo_format(stderr_text: &str) -> Option<&str> {
    stderr_text.split(" fmt:").nth(1)?.split_whitespace().next()
}

/// 整数族：`-pix_fmt rgba` 的原始像素；字节数与「宽 × 高 × 4」对不上是 `Ok(None)`（容器头记的尺寸不对）。
/// `alpha_stream`：透明通道在第几条流上（见 [`pixel_sink_options`]）
fn rgba_pixels(
    runner: &ToolRunner,
    path: &str,
    width: u32,
    height: u32,
    format: &str,
    alpha_stream: Option<usize>,
) -> Result<Option<Vec<u8>>, EngineError> {
    let mut args = tool_args(
        path,
        &[
            "-v",
            "error",
            "-nostdin",
            "-noautorotate",
            STRICT_DECODING[0],
            STRICT_DECODING[1],
        ],
        &["-an", "-sn", "-dn"],
    );
    args.extend(pixel_sink_options(PixelSink::RawRgba, alpha_stream));
    let run = run_tool(runner, Tool::Ffmpeg, &args)?;
    if run.exit_code != 0 {
        return Err(unreadable(format));
    }
    let expected = width as usize * height as usize * RGBA_PIXEL_BYTES;
    Ok((run.stdout.len() == expected).then_some(run.stdout))
}

/// 起一次工具调用，最多等 [`decode_time_limit`]；超时与取消都如实报出来
fn run_tool(
    runner: &ToolRunner,
    tool: Tool,
    args: &[String],
) -> Result<crate::media::toolprocess::ToolRun, EngineError> {
    runner
        .run_with_timeout(tool, args, decode_time_limit())
        .map_err(tool_error)
}

/// 工具的参数：输入选项在前，`-i` 把输入路径与其后的输出选项分开
fn tool_args(path: &str, input_options: &[&str], output_options: &[&str]) -> Vec<String> {
    input_options
        .iter()
        .copied()
        .chain(["-i", path])
        .chain(output_options.iter().copied())
        .map(str::to_string)
        .collect()
}

/// PNG 管道怎么对待「数据坏了」
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PipeGuard {
    /// [`STRICT_DECODING`]：解码器一报错整次调用就失败。JPEG 用这个——对好文件无害，
    /// 截断的、翻坏字节的文件过不来（实测）
    Explode,
    /// 不带 explode，看日志：TIFF 不能带它（ffmpeg 自己的 TIFF 解码器带上它连好文件都报错），
    /// 所以把日志提到警告级——坏数据会让解码器说话（传真实测有「Incorrect code」
    /// 「Run went out of bounds」），说了话就当损坏。静默吐垃圾的那几种（JPEG 压缩的、分块存放的）
    /// 日志里也没有话，只能靠调用方不把它们送进来
    LoggedWarnings,
}

/// 长尾：`image` / `tiff` / jpeg 这几个库（连同 TIFF 的缺口读取器）都读不了、而调用方明确认得出的变体——
/// TIFF 的二维 Group 3 传真、JPEG 的无损 / 12 位 / 横向采样因子 3——交给 ffmpeg（谁来认见
/// [`super::codec`] 的 `decode`）。经 PNG 管道走：尺寸跟着像素，不用另外探测；关着自动旋转，
/// 方向仍由调用方按 EXIF 折算
pub(crate) fn read_long_tail(
    path: &str,
    format: &str,
    guard: PipeGuard,
) -> Result<RgbaImage, EngineError> {
    png_pipe(&runner()?, path, format, guard, None)
}

/// 8 位以上精度的无损 JPEG：FFmpeg 把样本原样放进 16 位的字里（RGB 的无损编码不按满量程左移），
/// 交给 swscale 折成 8 位会暗掉十几倍。这里经 PNG 管道取 16 位的像素，按精度折回 8 位。
/// `unscaled` 为假时样本已经是 16 位满量程，直接折
pub(crate) fn read_wide_lossless(
    path: &str,
    precision: u8,
    unscaled: bool,
) -> Result<RgbaImage, EngineError> {
    let format = "jpeg";
    let runner = runner()?;
    let mut args = tool_args(
        path,
        &[
            "-v",
            "error",
            "-nostdin",
            "-noautorotate",
            STRICT_DECODING[0],
            STRICT_DECODING[1],
        ],
        &["-an", "-sn", "-dn"],
    );
    args.extend(
        [
            "-frames:v",
            "1",
            "-f",
            "image2pipe",
            "-c:v",
            "png",
            "-pix_fmt",
            "rgba64",
            "-",
        ]
        .map(str::to_string),
    );
    let run = run_tool(&runner, Tool::Ffmpeg, &args)?;
    if run.exit_code != 0 || run.stdout.is_empty() {
        return Err(unreadable(format));
    }
    let decoded = image::load_from_memory_with_format(&run.stdout, image::ImageFormat::Png)
        .map_err(|_| unreadable(format))?;
    let wide = decoded.into_rgba16();
    let ceiling = if unscaled {
        // 样本是原样的：满量程是精度自己的上限
        u32::from(1_u16 << precision) - 1
    } else {
        u32::from(u16::MAX)
    };
    let narrowed: Vec<u8> = wide
        .pixels()
        .flat_map(|pixel| {
            pixel
                .0
                .map(|sample| sample_to_byte(u32::from(sample), ceiling))
        })
        .collect();
    let (width, height) = (wide.width(), wide.height());
    RgbaImage::from_raw(width, height, narrowed).ok_or_else(|| unreadable(format))
}

/// 16 位的样本折成 8 位（四舍五入）
fn sample_to_byte(sample: u32, ceiling: u32) -> u8 {
    u8::try_from((sample * u32::from(u8::MAX) + ceiling / 2) / ceiling).unwrap_or(u8::MAX)
}

/// 整数族的像素往哪儿写：原始 RGBA 字节，或编码成 PNG
#[derive(Clone, Copy)]
enum PixelSink {
    RawRgba,
    Png,
}

/// 整数族的输出选项。透明通道在另一条流上时用 `alphamerge` 把它并成第 4 个通道——ffmpeg 自己不会并，
/// 不并的话透明静默丢失（libavif 写的 AVIF 实测）
fn pixel_sink_options(sink: PixelSink, alpha_stream: Option<usize>) -> Vec<String> {
    let mut options = Vec::new();
    if let Some(alpha_stream) = alpha_stream {
        options.extend([
            "-filter_complex".to_string(),
            format!("[0:v:0][0:v:{alpha_stream}]alphamerge,format=rgba[out]"),
            "-map".to_string(),
            "[out]".to_string(),
        ]);
    }
    options.extend(["-frames:v", "1", "-f"].map(str::to_string));
    match sink {
        PixelSink::RawRgba => options.extend(["rawvideo", "-pix_fmt", "rgba"].map(str::to_string)),
        PixelSink::Png => options.extend(["image2pipe", "-c:v", "png"].map(str::to_string)),
    }
    options.push("-".to_string());
    options
}

/// 起 ffmpeg 把解码结果编码成 PNG 写进管道，再用 `image` 解开：多一道无损往返，换来尺寸跟着像素走
fn png_pipe(
    runner: &ToolRunner,
    path: &str,
    format: &str,
    guard: PipeGuard,
    alpha_stream: Option<usize>,
) -> Result<RgbaImage, EngineError> {
    // 警告级的日志是 [`PipeGuard::LoggedWarnings`] 的判据；explode 那一路出错时退出码就不是 0 了
    let log_level = match guard {
        PipeGuard::Explode => "error",
        PipeGuard::LoggedWarnings => "warning",
    };
    let mut input_options = vec!["-v", log_level, "-nostdin", "-noautorotate"];
    if guard == PipeGuard::Explode {
        input_options.extend_from_slice(&STRICT_DECODING);
    }
    let mut args = tool_args(path, &input_options, &["-an", "-sn", "-dn"]);
    args.extend(pixel_sink_options(PixelSink::Png, alpha_stream));
    let run = run_tool(runner, Tool::Ffmpeg, &args)?;
    if run.exit_code != 0 || run.stdout.is_empty() {
        return Err(unreadable(format));
    }
    let stderr_text = run.stderr_text();
    if guard == PipeGuard::LoggedWarnings && !stderr_text.trim().is_empty() {
        return Err(unreadable(format));
    }
    image::load_from_memory_with_format(&run.stdout, image::ImageFormat::Png)
        .map(|decoded| decoded.into_rgba8())
        .map_err(|_| unreadable(format))
}

/// 起子进程的运行器（库不在时如实说明）
fn runner() -> Result<ToolRunner, EngineError> {
    if !tools_available() {
        return Err(EngineError::Message(NEEDS_FULL_BUILD_TEXT.to_string()));
    }
    super::tool_runner()
}

/// 仅需 FFmpeg（不要求 ffprobe）的编码运行器，供有损 WebP / AVIF 写出使用
fn ffmpeg_only_runner() -> Result<ToolRunner, EngineError> {
    if !ffmpeg_available() {
        return Err(EngineError::Message(
            "编码有损 WebP / AVIF 需可用 FFmpeg（完整版内置静态库，或配置 PATH / ZPACK_FFMPEG_DIR）"
                .to_string(),
        ));
    }
    super::tool_runner()
}

fn unreadable(format: &str) -> EngineError {
    EngineError::Message(format!(
        "无法读取 {format} 图片：不是有效的 {format} 文件，或文件已损坏"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probed_hevc() -> ProbedImage {
        parse_probe_report(
            r#"{"streams":[{"codec_name":"hevc","width":512,"height":512}]}"#,
            None,
        )
        .expect("有视频流")
    }

    /// 多块拼成的大图：ffprobe 报的是瓦片尺寸，以主条目的 ispe 为准
    #[test]
    fn container_extent_replaces_the_probe_report() {
        let mut probed = probed_hevc();
        apply_container_properties(
            &mut probed,
            heifmeta::PrimaryItem {
                extent: Some((1300, 1700)),
                rotation_angle: None,
                alpha_extent: None,
            },
        );
        assert_eq!((probed.width, probed.height), (1300, 1700));
        assert_eq!(probed.display_dimensions(), (1300, 1700));
    }

    #[test]
    fn container_rotation_gives_display_dimensions() {
        let mut probed = probed_hevc();
        apply_container_properties(
            &mut probed,
            heifmeta::PrimaryItem {
                extent: None,
                rotation_angle: Some(1),
                alpha_extent: None,
            },
        );
        // 容器头没记尺寸：保留 ffprobe 的
        assert_eq!((probed.width, probed.height), (512, 512));
        assert_eq!(probed.orientation, 8);
        assert_eq!(probed.display_dimensions(), (512, 512));
    }

    #[test]
    fn rotated_probe_reports_display_dimensions() {
        let mut probed = parse_probe_report(
            r#"{"streams":[{"codec_name":"hevc","width":320,"height":240}]}"#,
            None,
        )
        .expect("有视频流");
        probed.orientation = heifmeta::exif_orientation(1);
        assert_eq!(probed.display_dimensions(), (240, 320));
    }

    /// 容器头读不到属性时 ffprobe 的报告原样保留
    #[test]
    fn nothing_in_the_header_keeps_the_probe_report() {
        let before = probed_hevc();
        let mut probed = before.clone();
        apply_container_properties(
            &mut probed,
            heifmeta::PrimaryItem {
                extent: None,
                rotation_angle: None,
                alpha_extent: None,
            },
        );
        assert_eq!(probed, before);
    }

    #[test]
    fn probe_report_needs_a_video_stream_with_dimensions() {
        let probed = parse_probe_report(
            r#"{"streams":[{"codec_name":"hevc","width":320,"height":240}]}"#,
            None,
        )
        .expect("有视频流");
        assert_eq!(probed.codec_name, "hevc");
        assert_eq!(probed.display_dimensions(), (320, 240));
        assert!(parse_probe_report(r#"{"streams":[]}"#, None).is_none());
        assert!(
            parse_probe_report(
                r#"{"streams":[{"codec_name":"jpegxl","width":"0","height":0}]}"#,
                None
            )
            .is_none()
        );
        assert!(parse_probe_report("not json", None).is_none());
    }

    /// 容器头说有一张同尺寸的单通道辅助图：清单里对得上尺寸的那条 gray 流就是透明通道。
    /// 对不上尺寸的、不是 gray 的、清单里没有的，都不认
    #[test]
    fn alpha_stream_is_matched_by_size_and_pixel_format() {
        let report = concat!(
            r#"{"streams":["#,
            r#"{"codec_type":"video","codec_name":"av1","pix_fmt":"gbrp","width":128,"height":96,"index":0},"#,
            r#"{"codec_type":"video","codec_name":"av1","pix_fmt":"gray","width":128,"height":96,"index":1}]} "#,
        );
        let probed = parse_probe_report(report, Some((128, 96))).expect("有视频流");
        assert_eq!(probed.alpha_stream, Some(1));
        assert_eq!(probed.codec_name, "av1", "主图还是第一条");
        assert_eq!(
            parse_probe_report(report, Some((64, 96)))
                .unwrap()
                .alpha_stream,
            None
        );
        assert_eq!(parse_probe_report(report, None).unwrap().alpha_stream, None);
        let color_only = r#"{"streams":[{"codec_type":"video","codec_name":"hevc","pix_fmt":"yuvj420p","width":128,"height":96,"index":1}],"stream_groups":[]}"#;
        assert_eq!(
            parse_probe_report(color_only, Some((128, 96)))
                .unwrap()
                .alpha_stream,
            None
        );
        // 流序号不一定等于它在清单里的位置
        let reordered = concat!(
            r#"{"streams":["#,
            r#"{"codec_type":"video","codec_name":"av1","pix_fmt":"gray","width":128,"height":96,"index":5},"#,
            r#"{"codec_type":"audio","codec_name":"opus"},"#,
            r#"{"codec_type":"video","codec_name":"av1","pix_fmt":"gbrp","width":128,"height":96,"index":0}]} "#,
        );
        assert_eq!(
            parse_probe_report(reordered, Some((128, 96)))
                .unwrap()
                .alpha_stream,
            Some(5)
        );
    }

    /// 透明通道在另一条流上时输出选项换成 `alphamerge`；没有的话照旧
    #[test]
    fn alpha_streams_are_merged_into_the_fourth_channel() {
        assert_eq!(
            pixel_sink_options(PixelSink::RawRgba, None),
            ["-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgba", "-"]
        );
        assert_eq!(
            pixel_sink_options(PixelSink::Png, Some(1)),
            [
                "-filter_complex",
                "[0:v:0][0:v:1]alphamerge,format=rgba[out]",
                "-map",
                "[out]",
                "-frames:v",
                "1",
                "-f",
                "image2pipe",
                "-c:v",
                "png",
                "-",
            ]
        );
    }

    /// 16 位样本折 8 位：原样的 12 位样本（满量程 4095）257 → 16；满量程的 16 位样本 32896 → 128
    #[test]
    fn wide_samples_narrow_by_their_own_ceiling() {
        assert_eq!(sample_to_byte(257, 4095), 16);
        assert_eq!(sample_to_byte(4095, 4095), 255);
        assert_eq!(sample_to_byte(0, 4095), 0);
        assert_eq!(
            sample_to_byte(u32::from(u16::MAX), u32::from(u16::MAX)),
            255
        );
        assert_eq!(sample_to_byte(32896, u32::from(u16::MAX)), 128);
        assert_eq!(sample_to_byte(65535, 65535), 255);
    }

    #[test]
    fn showinfo_line_carries_the_pixel_format() {
        let stderr = concat!(
            "[Parsed_showinfo_0 @ 0x7abb07c600] config in time_base: 1/25, frame_rate: 25/1\n",
            "[Parsed_showinfo_0 @ 0x7abb07c600] n:   0 pts:      0 pts_time:0       duration:      1",
            " duration_time:0.04    fmt:rgb24 cl:unspecified sar:0/1 s:160x120 i:P iskey:1 type:I checksum:B3EF5DB0\n",
            "[Parsed_showinfo_0 @ 0x7abb07c600] color_range:pc color_space:gbr\n",
        );
        assert_eq!(showinfo_format(stderr), Some("rgb24"));
        // 别的日志行里的 pix_fmt 不算（前面不是空格）
        assert_eq!(showinfo_format("Stream #0:0: pix_fmt:gbrpf32le"), None);
        assert_eq!(showinfo_format(""), None);
        // 行尾就是格式名
        assert_eq!(
            showinfo_format("duration: 1\n fmt:gbrapf32le\n"),
            Some("gbrapf32le")
        );
    }

    #[test]
    fn format_names_follow_the_extension() {
        assert_eq!(format_name("/a/b/photo.HEIC"), Some("heic"));
        assert_eq!(format_name("x.rgbe"), Some("hdr"));
        assert_eq!(format_name("x.png"), None);
        assert!(handles("a.avif") && !handles("a.jpg"));
        assert!(is_float_family("jxl") && !is_float_family("avif"));
    }

    #[test]
    fn tool_arguments_keep_input_options_apart_from_output_options() {
        let args = tool_args(
            "/tmp/-weird name.heic",
            &["-noautorotate"],
            &["-f", "rawvideo", "-"],
        );
        assert_eq!(
            args,
            vec![
                "-noautorotate",
                "-i",
                "/tmp/-weird name.heic",
                "-f",
                "rawvideo",
                "-"
            ]
        );
    }
}
