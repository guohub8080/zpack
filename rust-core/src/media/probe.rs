//! 探测：ffprobe 的 JSON 报告 → 决策矩阵要的事实。字段与取值口径对齐 Go 的 `media.ProbeResult`
//! （2026-12-10 用 34 个夹具逐字段对过：旋转、SAR、帧率、变帧率、色彩标记、音频参数、码率回退全部一致）。
//!
//! 角度的符号约定与 Go 相同：[`ProbeResult::rotation`] 是**顺时针为正**的度数，与 ffprobe 报的
//! `rotation` **符号相反**——ffprobe 原样打印 `av_display_rotation_get`（逆时针为正），
//! Go 的 go-astiav 对它取了负。实测：`ffmpeg -display_rotation 90` 造的文件 ffprobe 报 90、本值是 -90；
//! 手机竖拍是 -90。
//! 决策层的 transpose 约定建立在这个符号上，到 ffmpeg 命令行边界再换算回去（见 `ffmpeg`）。
//!
//! 两处有意不同：
//! - ffprobe 报的 SAR 是「容器的值，缺了就用解码器的缺省值」猜出来的，webm / mkv 这类不逐流记 SAR 的
//!   容器会得到 1:1；Go 读的是容器原始值（0:0）。两者语义等价（方像素），只有 `media info` 的
//!   `sar_num` / `sar_den` 两个数不同。
//! - 内嵌封面图（attached_pic）不当视频流：Go 把音乐文件里的封面报成一条 mjpeg 视频流、还建议「转 hevc」。
//!   它仍在 [`ProbeResult::streams`] 里（remux 时照拷保住封面），但不进 [`ProbeResult::video`]。

use crate::archive::EngineError;
use crate::contract::gopath;
use crate::tools::json::{JsonValue, parse_json};

use super::ffmpegcli::Tool;
use super::toolprocess::{ToolRunner, tool_error};

/// 流的种类（ffprobe 的 codec_type）。数据流、附件等其余种类不进探测结果——Go 同款
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StreamKind {
    #[default]
    Video,
    Audio,
    Subtitle,
}

impl StreamKind {
    fn parse(codec_type: &str) -> Option<Self> {
        match codec_type {
            "video" => Some(StreamKind::Video),
            "audio" => Some(StreamKind::Audio),
            "subtitle" => Some(StreamKind::Subtitle),
            _ => None,
        }
    }
}

/// 单条流探测结果
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StreamProbe {
    /// 输入流下标（`-map 0:<下标>` 用）
    pub index: i64,
    pub kind: StreamKind,
    /// 编解码名（h264 / hevc / aac / opus / subrip / mov_text / …）
    pub codec_name: String,
    /// 源码率 bps（0 = 未知；视频流没记时用整档的码率顶上）
    pub bitrate: i64,
    pub width: i64,
    pub height: i64,
    /// 视频帧率 fps（0 = 未知）
    pub framerate: f64,
    /// 音频采样率（0 = 未知）
    pub sample_rate: i64,
    /// 音频声道数（0 = 未知）
    pub channels: i64,
    /// 像素宽高比分子 / 分母（0 = 未知；1:1 = 方像素）——可烤元数据
    pub sar_num: i64,
    pub sar_den: i64,
    /// 色彩范围（limited / full；空 = 未知）
    pub color_range_name: String,
    /// 色彩空间（bt709 / bt2020nc / unknown / …）
    pub color_space_name: String,
    /// 传输特性（smpte2084 = PQ HDR / arib-std-b67 = HLG HDR / bt709 / 空 = 其余）
    pub transfer_name: String,
    /// 实际帧率（r_frame_rate；与平均帧率差过 1% = 变帧率）
    pub r_frame_rate: f64,
    /// 变帧率（可烤元数据——fps 滤镜转恒定帧率）
    pub is_vfr: bool,
    /// 像素格式（yuv420p / yuv420p10le / …；空 = 未知）——决定重编时保不保位深
    pub pix_fmt: String,
    /// 内嵌封面图：挂着 video 的类型，其实是一张静止的图片
    pub attached_pic: bool,
}

/// 高位深像素格式的位深后缀（`yuv420p10le` / `gray16be` / `gbrpf32le` …）
const HIGH_BIT_DEPTH_SUFFIXES: &[&str] = &[
    "10le", "10be", "12le", "12be", "14le", "14be", "16le", "16be", "32le", "32be",
];

impl StreamProbe {
    /// 10 位及以上的像素格式（`p010le` 这类打包写法看前缀）
    pub fn is_high_bit_depth(&self) -> bool {
        self.pix_fmt.starts_with("p0")
            || HIGH_BIT_DEPTH_SUFFIXES
                .iter()
                .any(|suffix| self.pix_fmt.ends_with(suffix))
    }
}

/// 输入探测结果
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProbeResult {
    /// 容器名（逗号分隔的名字表里取第一个：mov / matroska / webm / …）
    pub format_name: String,
    pub duration_seconds: f64,
    /// 视频旋转角（顺时针度数；重编时烤入——remux 照拷矩阵，旋转不否决直拷）
    pub rotation: i32,
    /// 全部流（视频 / 音频 / 字幕，含内嵌封面图），按输入顺序
    pub streams: Vec<StreamProbe>,
    /// 首视频流（不算内嵌封面图；无则 None）
    pub video: Option<StreamProbe>,
    /// 首音频流（无则 None）
    pub audio: Option<StreamProbe>,
    pub size_bytes: i64,
}

/// 探测一个文件：ffprobe 出 JSON 报告 → [`ProbeResult`]
pub fn probe(runner: &ToolRunner, input: &str) -> Result<ProbeResult, EngineError> {
    let metadata = std::fs::metadata(input)
        .map_err(|stat_err| gopath::go_path_error("stat", input, &stat_err))?;
    // `-i` 把输入与选项分开：文件名以 `-` 开头也不会被当成选项
    let args: Vec<String> = [
        "-v",
        "error",
        "-print_format",
        "json",
        "-show_format",
        "-show_streams",
        "-i",
        input,
    ]
    .iter()
    .map(|item| item.to_string())
    .collect();
    let run = runner.run(Tool::Ffprobe, &args).map_err(tool_error)?;
    if run.exit_code != 0 {
        return Err(EngineError::Message(format!(
            "无法读取输入: 打不开 {input}（不是可识别的媒体文件，或文件已损坏）"
        )));
    }
    parse_probe_report(&run.stdout_text(), metadata.len() as i64).map_err(EngineError::Message)
}

/// ffprobe 的 JSON 报告 → 探测结果
pub fn parse_probe_report(report_text: &str, size_bytes: i64) -> Result<ProbeResult, String> {
    let report = parse_json(report_text.as_bytes())
        .map_err(|report_err| format!("ffprobe 的报告不是合法 JSON: {report_err}"))?;
    let format = child(&report, "format");
    let format_bitrate = int_field(format, "bit_rate");
    let mut result = ProbeResult {
        format_name: string_field(format, "format_name").to_string(),
        duration_seconds: number_field(format, "duration"),
        size_bytes,
        ..ProbeResult::default()
    };
    let JsonValue::Array(streams) = child(&report, "streams") else {
        return Ok(result);
    };
    for stream in streams {
        let Some(kind) = StreamKind::parse(string_field(stream, "codec_type")) else {
            continue;
        };
        let mut entry = StreamProbe {
            index: int_field(stream, "index"),
            kind,
            codec_name: string_field(stream, "codec_name").to_string(),
            bitrate: int_field(stream, "bit_rate"),
            ..StreamProbe::default()
        };
        match kind {
            StreamKind::Video => {
                entry.pix_fmt = string_field(stream, "pix_fmt").to_string();
                entry.width = int_field(stream, "width");
                entry.height = int_field(stream, "height");
                entry.attached_pic = int_field(child(stream, "disposition"), "attached_pic") == 1;
                if entry.attached_pic {
                    // 封面图没有码率可言——不拿整档的码率顶
                    entry.bitrate = 0;
                    result.streams.push(entry);
                    continue;
                }
                if entry.bitrate <= 0 {
                    // 部分容器不逐流记码率 → 用整档的码率顶上
                    entry.bitrate = format_bitrate;
                }
                entry.framerate = rational_field(stream, "avg_frame_rate");
                let (sar_num, sar_den) = colon_pair_field(stream, "sample_aspect_ratio");
                entry.sar_num = sar_num;
                entry.sar_den = sar_den;
                entry.color_range_name = match string_field(stream, "color_range") {
                    "tv" => "limited".to_string(),
                    "pc" => "full".to_string(),
                    _ => String::new(),
                };
                // ffprobe 不打印未指定的颜色空间：libav 对「未指定」给的名字就是 unknown
                entry.color_space_name = match child(stream, "color_space") {
                    JsonValue::Str(name) if !name.is_empty() => name.clone(),
                    _ => "unknown".to_string(),
                };
                entry.transfer_name = match string_field(stream, "color_transfer") {
                    known @ ("smpte2084" | "arib-std-b67" | "bt709") => known.to_string(),
                    _ => String::new(),
                };
                entry.r_frame_rate = rational_field(stream, "r_frame_rate");
                entry.is_vfr = entry.framerate > 0.0
                    && entry.r_frame_rate > 0.0
                    && (entry.r_frame_rate > entry.framerate * 1.01
                        || entry.r_frame_rate < entry.framerate * 0.99);
                match display_matrix_rotation(stream) {
                    Some(degrees) => {
                        // ffprobe 是逆时针为正，本结构是顺时针为正（见头注）
                        if degrees != 0 {
                            result.rotation = degrees;
                        }
                    }
                    None => {
                        // 旧式 metadata rotate 标签：原值
                        if let JsonValue::Str(tag) = child(child(stream, "tags"), "rotate")
                            && let Ok(degrees) = tag.trim().parse::<i32>()
                        {
                            result.rotation = degrees;
                        }
                    }
                }
                if result.video.is_none() {
                    result.video = Some(entry.clone());
                }
            }
            StreamKind::Audio => {
                entry.sample_rate = int_field(stream, "sample_rate");
                entry.channels = int_field(stream, "channels");
                if result.audio.is_none() {
                    result.audio = Some(entry.clone());
                }
            }
            StreamKind::Subtitle => {}
        }
        result.streams.push(entry);
    }
    Ok(result)
}

/// 显示矩阵里的旋转角，已换成顺时针度数（没有矩阵返回 None）
fn display_matrix_rotation(stream: &JsonValue) -> Option<i32> {
    let JsonValue::Array(side_data_list) = child(stream, "side_data_list") else {
        return None;
    };
    side_data_list
        .iter()
        .find(|side_data| string_field(side_data, "side_data_type") == "Display Matrix")
        .map(|matrix| (-number_field(matrix, "rotation")).round() as i32)
}

/// 取字段；不存在时给空值
fn child<'a>(value: &'a JsonValue, key: &str) -> &'a JsonValue {
    const MISSING: JsonValue = JsonValue::Null;
    value.get(key).unwrap_or(&MISSING)
}

fn string_field<'a>(value: &'a JsonValue, key: &str) -> &'a str {
    match child(value, key) {
        JsonValue::Str(text) => text.as_str(),
        _ => "",
    }
}

/// 整数字段：ffprobe 把码率、尺寸写成数字，偶尔写成字符串；`N/A` 当 0
fn int_field(value: &JsonValue, key: &str) -> i64 {
    match child(value, key) {
        JsonValue::Number(number) => *number as i64,
        JsonValue::Str(text) => text.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

/// 数值字段（`N/A` 当 0）
fn number_field(value: &JsonValue, key: &str) -> f64 {
    match child(value, key) {
        JsonValue::Number(number) => *number,
        JsonValue::Str(text) => text.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    }
}

/// 分数（`30/1`、`30000/1001`）→ 小数；分母为 0 或缺失当 0
fn rational_field(value: &JsonValue, key: &str) -> f64 {
    let (numerator, denominator) = parse_pair(string_field(value, key), '/');
    if denominator > 0.0 {
        numerator / denominator
    } else {
        0.0
    }
}

/// 冒号对（`16:15`）→ 两个整数；`N/A` 或缺失当 (0, 0)
fn colon_pair_field(value: &JsonValue, key: &str) -> (i64, i64) {
    let (numerator, denominator) = parse_pair(string_field(value, key), ':');
    (numerator as i64, denominator as i64)
}

fn parse_pair(text: &str, separator: char) -> (f64, f64) {
    let Some((left, right)) = text.split_once(separator) else {
        return (0.0, 0.0);
    };
    (
        left.trim().parse::<f64>().unwrap_or(0.0),
        right.trim().parse::<f64>().unwrap_or(0.0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIDEO_MATRIX: &str =
        r#""side_data_list": [{"side_data_type": "Display Matrix", "rotation": 90}]"#;
    const VIDEO_FRAME_RATES: &str =
        r#""avg_frame_rate": "30000/1001", "r_frame_rate": "30000/1001""#;

    /// 一份最小的 ffprobe 报告：视频（带旋转矩阵与 SAR）+ 音频 + 一条字幕 + 数据流
    fn sample_report() -> String {
        format!(
            r#"{{
  "format": {{"filename": "a.mp4", "format_name": "mov,mp4,m4a,3gp,3g2,mj2", "duration": "6.000000", "size": "1979905", "bit_rate": "2639876"}},
  "streams": [
    {{"index": 0, "codec_name": "h264", "codec_type": "video", "width": 1280, "height": 720, "pix_fmt": "yuv420p", {VIDEO_FRAME_RATES}, "sample_aspect_ratio": "16:15", "color_range": "tv", "color_space": "bt709", "color_transfer": "bt709", {VIDEO_MATRIX}}},
    {{"index": 1, "codec_name": "aac", "codec_type": "audio", "sample_rate": "44100", "channels": 2, "bit_rate": "128000"}},
    {{"index": 2, "codec_name": "subrip", "codec_type": "subtitle"}},
    {{"index": 3, "codec_type": "data"}}
  ]
}}"#
        )
    }

    fn stream(probe: &ProbeResult, kind: StreamKind) -> &StreamProbe {
        probe
            .streams
            .iter()
            .find(|entry| entry.kind == kind)
            .unwrap_or_else(|| panic!("缺 {kind:?} 流"))
    }

    /// 字段逐个取对；旋转矩阵换成顺时针度数（ffprobe 的 90 → -90）；数据流不进结果
    #[test]
    fn report_fields_are_read_like_go() {
        let probe = parse_probe_report(&sample_report(), 123).expect("报告合法");
        assert_eq!(probe.format_name, "mov,mp4,m4a,3gp,3g2,mj2");
        assert_eq!(probe.duration_seconds, 6.0);
        assert_eq!(probe.size_bytes, 123);
        assert_eq!(probe.rotation, -90);
        assert_eq!(probe.streams.len(), 3);

        let video = stream(&probe, StreamKind::Video);
        assert_eq!(video.index, 0);
        assert_eq!(video.codec_name, "h264");
        assert!(!video.attached_pic);
        assert_eq!(video.pix_fmt, "yuv420p");
        assert!(!video.is_high_bit_depth());
        // 视频流没记码率：用整档的码率顶上
        assert_eq!(video.bitrate, 2_639_876);
        assert_eq!((video.width, video.height), (1280, 720));
        assert!((video.framerate - 29.97002997).abs() < 1e-6);
        assert!(!video.is_vfr);
        assert_eq!((video.sar_num, video.sar_den), (16, 15));
        assert_eq!(video.color_range_name, "limited");
        assert_eq!(video.color_space_name, "bt709");
        assert_eq!(video.transfer_name, "bt709");
        assert_eq!(probe.video.as_ref(), Some(video));

        let audio = stream(&probe, StreamKind::Audio);
        assert_eq!(audio.codec_name, "aac");
        assert_eq!(audio.bitrate, 128_000);
        assert_eq!((audio.sample_rate, audio.channels), (44100, 2));
        assert_eq!(probe.audio.as_ref(), Some(audio));
        assert_eq!(stream(&probe, StreamKind::Subtitle).codec_name, "subrip");
    }

    /// 内嵌封面图：留在流表里（remux 时照拷），但不当作视频流——没有视频、没有旋转、没有码率
    #[test]
    fn attached_cover_art_is_not_a_video_stream() {
        let report = r#"{"format": {"format_name": "mov,mp4,m4a,3gp,3g2,mj2", "bit_rate": "224198"},
  "streams": [
    {"index": 0, "codec_name": "mjpeg", "codec_type": "video", "width": 64, "height": 64, "pix_fmt": "yuvj420p", "avg_frame_rate": "0/0", "disposition": {"attached_pic": 1}},
    {"index": 1, "codec_name": "aac", "codec_type": "audio", "sample_rate": "44100", "channels": 2}
  ]}"#;
        let probe = parse_probe_report(report, 336_297).expect("报告合法");
        assert!(probe.video.is_none());
        assert!(probe.audio.is_some());
        let cover = stream(&probe, StreamKind::Video);
        assert!(cover.attached_pic);
        assert_eq!((cover.width, cover.height), (64, 64));
        assert_eq!(cover.bitrate, 0);
    }

    /// 旧式 rotate 标签：原值（不取负）；没有矩阵也没有标签就是 0
    #[test]
    fn legacy_rotate_tag_keeps_its_sign() {
        let with_tag = sample_report().replace(VIDEO_MATRIX, r#""tags": {"rotate": " 90 "}"#);
        assert_eq!(
            parse_probe_report(&with_tag, 0).expect("报告合法").rotation,
            90
        );
        let neither = sample_report().replace(&format!(", {VIDEO_MATRIX}"), "");
        assert_eq!(
            parse_probe_report(&neither, 0).expect("报告合法").rotation,
            0
        );
    }

    /// 变帧率：实际帧率与平均帧率差过 1%
    #[test]
    fn variable_frame_rate_is_detected() {
        let steady = sample_report().replace(
            r#""r_frame_rate": "30000/1001""#,
            r#""r_frame_rate": "30/1""#,
        );
        let video = parse_probe_report(&steady, 0)
            .expect("报告合法")
            .video
            .expect("有视频流");
        // 29.97 与 30 只差 0.1%：不算
        assert!(!video.is_vfr);

        let vfr = sample_report().replace(
            r#""r_frame_rate": "30000/1001""#,
            r#""r_frame_rate": "60/1""#,
        );
        let video = parse_probe_report(&vfr, 0)
            .expect("报告合法")
            .video
            .expect("有视频流");
        assert!(video.is_vfr);

        // 帧率未知（0/0）时不算
        let unknown = sample_report().replace(
            r#""avg_frame_rate": "30000/1001""#,
            r#""avg_frame_rate": "0/0""#,
        );
        let video = parse_probe_report(&unknown, 0)
            .expect("报告合法")
            .video
            .expect("有视频流");
        assert_eq!(video.framerate, 0.0);
        assert!(!video.is_vfr);
    }

    /// 没写的字段各归其位：色彩空间是 unknown、传输特性空、SAR (0,0)
    #[test]
    fn missing_fields_take_their_defaults() {
        let bare = r#"{"format": {"format_name": "webm", "duration": "N/A"}, "streams": [{"index": 0, "codec_name": "vp9", "codec_type": "video", "width": 640, "height": 360, "avg_frame_rate": "25/1", "sample_aspect_ratio": "N/A", "color_range": "unknown"}]}"#;
        let probe = parse_probe_report(bare, 7).expect("报告合法");
        assert_eq!(probe.duration_seconds, 0.0);
        let video = probe.video.expect("有视频流");
        assert_eq!(video.bitrate, 0);
        assert_eq!((video.sar_num, video.sar_den), (0, 0));
        assert_eq!(video.color_range_name, "");
        assert_eq!(video.color_space_name, "unknown");
        assert_eq!(video.transfer_name, "");
        assert_eq!(video.pix_fmt, "");
        assert!(probe.audio.is_none());
    }

    #[test]
    fn empty_report_is_not_an_error() {
        let probe = parse_probe_report(r#"{"streams": []}"#, 0).expect("报告合法");
        assert!(probe.streams.is_empty());
        assert_eq!(probe.format_name, "");
    }

    #[test]
    fn bit_depth_from_pixel_format() {
        let depth_of = |pix_fmt: &str| {
            StreamProbe {
                pix_fmt: pix_fmt.to_string(),
                ..StreamProbe::default()
            }
            .is_high_bit_depth()
        };
        assert!(depth_of("yuv420p10le"));
        assert!(depth_of("p010le"));
        assert!(depth_of("yuv444p12le"));
        assert!(!depth_of("yuv420p"));
        assert!(!depth_of(""));
    }
}
