//! 剪辑类子命令的引擎：screenshot / cover / insert-frame / clip / merge / speed。
//!
//! Go 版是几套手搓的 libav 管线，产物各有毛病——`cover` 的「缩放」其实只是裁切、`clip` 的产物只剩音轨、
//! `speed` 把音频整个丢了、`merge` 只取基准视频的音轨铺满整段（都记在 AGENTS.md「Rust 换栈」P4）。
//! 这里按命令的本意用 ffmpeg 命令行做对：画面按观看方向出（自动旋转生效），视频一律重编
//! （质量跟随源、源码率封顶，见 `ffmpeg`）。
//!
//! 结果结构的字段顺序即 JSON 键序（[`ToJson`]）。

use crate::archive::EngineError;
use crate::contract::gopath;
use crate::contract::json::Json;
use crate::image;

use super::decide::{audio_only_target_codec, container_compat, container_for_ext};
use super::directives::display_dims;
use super::ffmpeg::{
    LogFn, ScratchFile, SubtitleDisposition, audio_encoder_for, audio_encoder_for_container,
    audio_fits_container, plain_args, push_quality_args, push_tuning_args, run_to_output,
    subtitle_disposition, video_target_for,
};
use super::ffmpegcli::Tool;
use super::preset::container_ext_of;
use super::probe::{self, ProbeResult, StreamKind, StreamProbe};
use super::toolprocess::{ToolRunner, tool_error};

/// 截图的质量（与 image 家族 convert 的缺省同值）
const SCREENSHOT_QUALITY: i64 = 92;

/// 封面图的 JPEG 质量（ffmpeg 的 qscale 刻度：2 ≈ 92）
const COVER_JPEG_QSCALE: &str = "2";

/// 帧率未知时的兜底
const FALLBACK_FPS: f64 = 30.0;

/// 音频码率未知时的兜底
const FALLBACK_AUDIO_BITRATE: i64 = 128_000;

/// 采样率未知时的兜底
const FALLBACK_SAMPLE_RATE: i64 = 44_100;

/// 拼接时音频统一到的采样率
const MERGE_SAMPLE_RATE: i64 = 48_000;

/// `atempo` 单级认的速度下限：更慢的拆成两级
const ATEMPO_MINIMUM: f64 = 0.5;

/// 变速倍率的合法区间上限
const MAX_SPEED_FACTOR: f64 = 10.0;

/// 速度的合法区间下限（文案用）
const MIN_SPEED_FACTOR: f64 = 0.1;

/// 目录的权限位（受 umask 约束）
const DIR_MODE: u32 = 0o755;

/// 结果载荷（信封的 data）
pub trait ToJson {
    fn to_json(&self) -> Json;
}

/// 补到偶数：奇数加一
fn to_even(value: i64) -> i64 {
    value + value % 2
}

// ── screenshot ──

/// 单帧截图结果
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScreenshotResult {
    pub input: String,
    pub output: String,
    pub timestamp_seconds: f64,
    pub width: i64,
    pub height: i64,
    pub size_bytes: i64,
}

impl ToJson for ScreenshotResult {
    fn to_json(&self) -> Json {
        Json::object(vec![
            ("input", Json::str(self.input.clone())),
            ("output", Json::str(self.output.clone())),
            ("timestamp_seconds", Json::Float(self.timestamp_seconds)),
            ("width", Json::Int(self.width)),
            ("height", Json::Int(self.height)),
            ("size_bytes", Json::Int(self.size_bytes)),
        ])
    }
}

/// 多帧截图结果
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScreenshotBatchResult {
    pub input: String,
    pub frames: Vec<ScreenshotResult>,
    pub count: usize,
    pub output_dir: String,
}

impl ToJson for ScreenshotBatchResult {
    fn to_json(&self) -> Json {
        Json::object(vec![
            ("input", Json::str(self.input.clone())),
            (
                "frames",
                Json::Array(self.frames.iter().map(ToJson::to_json).collect()),
            ),
            ("count", Json::Int(self.count as i64)),
            ("output_dir", Json::str(self.output_dir.clone())),
        ])
    }
}

/// 生成截图时间点列表。mode = `interval`（等间隔：从 interval 起、到时长之前）| `evenly`（均匀分布；
/// 只要一帧取中间）。累加的浮点误差与 Go 同步——时间点会原样进 JSON
pub fn generate_timestamps(duration: f64, count: i64, interval: f64, mode: &str) -> Vec<f64> {
    let mut timestamps = Vec::new();
    match mode {
        "interval" => {
            let mut moment = interval;
            while moment < duration {
                timestamps.push(moment);
                moment += interval;
            }
        }
        "evenly" => {
            let count = count.max(1);
            if count == 1 {
                timestamps.push(duration / 2.0);
            } else {
                for idx in 0..count {
                    timestamps.push(duration * idx as f64 / count as f64);
                }
            }
        }
        _ => {}
    }
    timestamps
}

/// 单帧截图：定位到 `timestamp`，解出那一帧，按输出扩展名存图（画面按观看方向）。
/// 输出没有扩展名时补 `.jpg`
pub fn screenshot(
    runner: &ToolRunner,
    input: &str,
    timestamp: f64,
    output: &str,
) -> Result<ScreenshotResult, EngineError> {
    let output = if gopath::ext(output).is_empty() {
        format!("{output}.jpg")
    } else {
        output.to_string()
    };
    // 帧先落成无损的 PNG（内置 ffmpeg 没有 webp 编码器），再交给 image 家族的编码器写目标格式
    let scratch = ScratchFile::beside(&output, ".png");
    let args: Vec<String> = plain_args()
        .into_iter()
        .chain([
            "-ss".to_string(),
            timestamp.to_string(),
            "-i".to_string(),
            input.to_string(),
            "-frames:v".to_string(),
            "1".to_string(),
            "-an".to_string(),
            scratch.path().to_string(),
        ])
        .collect();
    let run = runner.run(Tool::Ffmpeg, &args).map_err(tool_error)?;
    let frame_bytes = std::fs::metadata(scratch.path()).map_or(0, |metadata| metadata.len());
    // 时间点到了时长之外：ffmpeg 一帧没出也按成功收场——看产物
    if run.exit_code != 0 || frame_bytes == 0 {
        return Err(EngineError::Message(format!(
            "读取帧失败（时间 {timestamp:.2}s 可能超出时长）"
        )));
    }
    let written = image::convert(scratch.path(), &output, SCREENSHOT_QUALITY)
        .map_err(|convert_err| EngineError::Message(format!("写入截图失败: {convert_err}")))?;
    Ok(ScreenshotResult {
        input: input.to_string(),
        output: gopath::abs(&output).unwrap_or(output),
        timestamp_seconds: timestamp,
        width: i64::from(written.width),
        height: i64::from(written.height),
        size_bytes: written.output_size,
    })
}

/// 多帧截图：文件名 `<基名>_<序号>.<格式>`，序号从 1 起、位数与总数对齐（排序天然正确）；
/// 单帧失败跳过（时间点到了末尾等场景）。输出目录缺省 = 输入所在目录
pub fn screenshot_batch(
    runner: &ToolRunner,
    input: &str,
    timestamps: &[f64],
    output_dir: &str,
    format: &str,
) -> Result<ScreenshotBatchResult, EngineError> {
    let format = if format.is_empty() { "jpg" } else { format };
    let output_dir = if output_dir.is_empty() {
        gopath::dir(input)
    } else {
        output_dir.to_string()
    };
    gopath::mkdir_all(&output_dir, DIR_MODE).map_err(EngineError::Message)?;
    // 结果里的目录是绝对路径（Go 原样回报用户给的相对路径）
    let output_dir = gopath::abs(&output_dir).unwrap_or(output_dir);
    let file_name = gopath::base(input);
    let extension = gopath::ext(&file_name);
    let base_name = &file_name[..file_name.len() - extension.len()];
    let digit_width = timestamps.len().to_string().len();
    let mut result = ScreenshotBatchResult {
        input: input.to_string(),
        output_dir,
        ..ScreenshotBatchResult::default()
    };
    for (frame_idx, timestamp) in timestamps.iter().enumerate() {
        let file_name = format!(
            "{base_name}_{:0width$}.{format}",
            frame_idx + 1,
            width = digit_width
        );
        let output = gopath::join(&[&result.output_dir, &file_name]);
        match screenshot(runner, input, *timestamp, &output) {
            Ok(frame) => result.frames.push(frame),
            // 单帧读不出来跳过；用户取消不吞（否则剩下的一串帧各失败一次，报出半截成功）
            Err(EngineError::Cancelled) => return Err(EngineError::Cancelled),
            Err(_) => {}
        }
    }
    result.count = result.frames.len();
    Ok(result)
}

// ── 共用：视频重编 / 音频 / 字幕 ──

/// 源视频重编的目标（编码名, 编码器）：编码家族容器放得下就沿用，否则容器的缺省（见 [`video_target_for`]）
fn video_target(probe: &ProbeResult, container: &str) -> (&'static str, &'static str) {
    video_target_for(
        probe
            .video
            .as_ref()
            .map_or("", |video| video.codec_name.as_str()),
        container,
    )
}

/// 剪辑类命令的视频重编：质量跟随源、源码率封顶，外加编码器的附加参数。返回输出编码名
fn push_video_encode(
    probe: &ProbeResult,
    container: &str,
    spec: &str,
    args: &mut Vec<String>,
) -> String {
    let (codec, encoder) = video_target(probe, container);
    args.push(format!("-c:{spec}"));
    args.push(encoder.to_string());
    let source_bitrate = probe.video.as_ref().map_or(0, |video| video.bitrate);
    push_quality_args(encoder, source_bitrate, spec, args);
    push_tuning_args(encoder, container, args);
    codec.to_string()
}

/// 像素格式归一段：10 位的 hevc 保位深（HDR 不掉成 8 位），其余 yuv420p
fn depth_format(video: &StreamProbe, encoder: &str) -> &'static str {
    if encoder == "libx265" && video.is_high_bit_depth() {
        "format=yuv420p10le"
    } else {
        "format=yuv420p"
    }
}

/// 视频滤镜链：`extra`（命令专属的一步，如 setpts）→ 奇数边补到偶数 → 像素格式。
/// 尺寸按显示坐标系（自动旋转已生效）
fn video_filter(probe: &ProbeResult, encoder: &str, extra: &str) -> String {
    let (width, height) = display_dims(probe);
    let mut segments: Vec<&str> = Vec::new();
    if !extra.is_empty() {
        segments.push(extra);
    }
    if to_even(width) != width || to_even(height) != height {
        segments.push("pad=ceil(iw/2)*2:ceil(ih/2)*2");
    }
    segments.push(depth_format(
        probe.video.as_ref().expect("调用前已确认有视频流"),
        encoder,
    ));
    segments.join(",")
}

/// 帧率（未知按 30）
fn frame_rate(probe: &ProbeResult) -> f64 {
    let fps = probe.video.as_ref().map_or(0.0, |video| video.framerate);
    if fps > 0.0 { fps } else { FALLBACK_FPS }
}

/// 容器的缺省音频编码器
fn default_audio_encoder(container: &str) -> &'static str {
    if container == "webm" {
        "libopus"
    } else {
        "aac"
    }
}

/// 重编音频：源编码家族容器放得下就沿用，否则容器的缺省；码率跟随源，未知按 128k
fn push_audio_encode(probe: &ProbeResult, container: &str, spec: &str, args: &mut Vec<String>) {
    let source_codec = probe
        .audio
        .as_ref()
        .map_or("", |audio| audio.codec_name.as_str());
    let encoder = audio_encoder_for_container(source_codec, container);
    let bitrate = probe.audio.as_ref().map_or(0, |audio| audio.bitrate);
    push_audio_encoder_args(encoder, bitrate, spec, args);
}

/// 给一路音频指定编码器与码率（无损编码不喂码率）
fn push_audio_encoder_args(encoder: &str, bitrate: i64, spec: &str, args: &mut Vec<String>) {
    args.push(format!("-c:{spec}"));
    args.push(encoder.to_string());
    if encoder == "flac" || encoder == "pcm_s16le" {
        return;
    }
    args.push(format!("-b:{spec}"));
    args.push(
        if bitrate > 0 {
            bitrate
        } else {
            FALLBACK_AUDIO_BITRATE
        }
        .to_string(),
    );
}

/// 字幕轨：放得下就拷，文本字幕转成容器认的编码，其余丢弃（必告警）
fn push_subtitles(
    probe: &ProbeResult,
    target_ext: &str,
    input_index: usize,
    log: LogFn<'_>,
    args: &mut Vec<String>,
) {
    let container = container_for_ext(target_ext);
    let mut ordinal = 0;
    for stream in probe
        .streams
        .iter()
        .filter(|entry| entry.kind == StreamKind::Subtitle)
    {
        let disposition = subtitle_disposition(target_ext, container, &stream.codec_name);
        match disposition {
            SubtitleDisposition::Drop => log(format!(
                "跳过字幕流 #{}（{} 不兼容容器 {target_ext}）",
                stream.index, stream.codec_name
            )),
            SubtitleDisposition::Convert(target) => {
                args.push("-map".to_string());
                args.push(format!("{input_index}:{}", stream.index));
                args.push(format!("-c:s:{ordinal}"));
                args.push(target.to_string());
                log(format!(
                    "字幕流转码: #{} {} → {target}（容器 {target_ext} 不认原样）",
                    stream.index, stream.codec_name
                ));
                ordinal += 1;
            }
            SubtitleDisposition::Copy => {
                args.push("-map".to_string());
                args.push(format!("{input_index}:{}", stream.index));
                args.push(format!("-c:s:{ordinal}"));
                args.push("copy".to_string());
                ordinal += 1;
            }
        }
    }
}

/// 映射输入的一条流
fn push_stream_map(args: &mut Vec<String>, stream_index: i64) {
    args.push("-map".to_string());
    args.push(format!("0:{stream_index}"));
}

/// 主视频流 + 全部音频流的映射（音频可能没有：`a?` 不报错）
fn push_av_maps(probe: &ProbeResult, input_index: usize, args: &mut Vec<String>) {
    args.push("-map".to_string());
    args.push(format!(
        "{input_index}:{}",
        probe.video.as_ref().map_or(0, |video| video.index)
    ));
    args.push("-map".to_string());
    args.push(format!("{input_index}:a?"));
}

// ── cover ──

/// 添加封面结果
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CoverResult {
    pub input: String,
    pub output: String,
    pub cover_image: String,
    pub width: i64,
    pub height: i64,
    pub size_bytes: i64,
}

impl ToJson for CoverResult {
    fn to_json(&self) -> Json {
        Json::object(vec![
            ("input", Json::str(self.input.clone())),
            ("output", Json::str(self.output.clone())),
            ("cover_image", Json::str(self.cover_image.clone())),
            ("width", Json::Int(self.width)),
            ("height", Json::Int(self.height)),
            ("size_bytes", Json::Int(self.size_bytes)),
        ])
    }
}

/// 把图片作为内嵌封面（attached_pic）写进容器：视频原样拷贝（remux 速度），封面转成 MJPEG；
/// 音频与字幕放得进目标容器就原样拷，容器不认的编码重编（Go 一律直拷：m4a 的 aac 进 mp3 直接失败）。
/// 视频文件的封面拉到画面的显示尺寸（封面与画面尺寸一致才不变形——不保比例）；
/// 纯音频文件用封面图的原始尺寸。已有的封面被替换
pub fn add_cover(
    runner: &ToolRunner,
    input: &str,
    cover_image: &str,
    output: &str,
    log: LogFn<'_>,
) -> Result<CoverResult, EngineError> {
    let probe = probe::probe(runner, input)?;
    // 封面图先认一遍：不是图片就直说，不等 ffmpeg 报一句英文
    let cover_info = match image::info(cover_image) {
        Ok(image::InfoReport::Image(info)) => info,
        _ => {
            return Err(EngineError::Message(format!(
                "封面图不是图片或已损坏：{cover_image}"
            )));
        }
    };
    // 视频文件的封面拉到画面的显示尺寸；纯音频文件用封面图自己的尺寸
    let (width, height) = match &probe.video {
        Some(_) => display_dims(&probe),
        None => (i64::from(cover_info.width), i64::from(cover_info.height)),
    };
    let target_ext = container_ext_of(output);
    let container = container_for_ext(target_ext);
    let mut args: Vec<String> = plain_args()
        .into_iter()
        .chain([
            "-i".to_string(),
            input.to_string(),
            "-i".to_string(),
            cover_image.to_string(),
            // 其余流直拷（逐流的编码器写在这之后才盖得住——后写的优先）
            "-c".to_string(),
            "copy".to_string(),
        ])
        .collect();
    // 画面流原样拷；原有的封面不映射 = 被新封面替换
    let mut video_count = 0;
    for stream in probe
        .streams
        .iter()
        .filter(|entry| entry.kind == StreamKind::Video)
    {
        if stream.attached_pic {
            continue;
        }
        video_count += 1;
        push_stream_map(&mut args, stream.index);
    }
    // 音频：放得进目标容器就原样拷；换容器时容器不认的编码要重编（m4a 的 aac 进不了 mp3）
    let container_codec = audio_only_target_codec(target_ext);
    for (audio_ordinal, stream) in probe
        .streams
        .iter()
        .filter(|entry| entry.kind == StreamKind::Audio)
        .enumerate()
    {
        push_stream_map(&mut args, stream.index);
        let fits = container_codec.map_or_else(
            || container_compat(container).accepts_audio(&stream.codec_name),
            |default_codec| default_codec == stream.codec_name,
        );
        if fits {
            continue;
        }
        let encoder = container_codec
            .and_then(audio_encoder_for)
            .unwrap_or_else(|| default_audio_encoder(container));
        log(format!(
            "音频重编: #{} {} → {encoder}（容器 {target_ext} 不认原样）",
            stream.index, stream.codec_name
        ));
        push_audio_encoder_args(
            encoder,
            stream.bitrate,
            &format!("a:{audio_ordinal}"),
            &mut args,
        );
    }
    push_subtitles(&probe, target_ext, 0, log, &mut args);
    args.push("-map".to_string());
    args.push("1:0".to_string());
    // 封面是输出里排在最后的那条视频流（流序号从 0 起，它前面有 video_count 条）
    let cover_pix_fmt = if width % 2 == 0 && height % 2 == 0 {
        "yuvj420p"
    } else {
        "yuvj444p"
    };
    let option_args = [
        // 封面这一路转 MJPEG
        format!("-c:v:{video_count}"),
        "mjpeg".to_string(),
        format!("-filter:v:{video_count}"),
        format!("scale={width}:{height},format={cover_pix_fmt}"),
        format!("-q:v:{video_count}"),
        COVER_JPEG_QSCALE.to_string(),
        format!("-disposition:v:{video_count}"),
        "attached_pic".to_string(),
    ];
    args.extend(option_args);
    if target_ext == "mp3" {
        // ID3v2.4 的封面很多播放器不认
        args.push("-id3v2_version".to_string());
        args.push("3".to_string());
    }
    let size_bytes = run_to_output(runner, &args, output, 0.0, log)?;
    Ok(CoverResult {
        input: input.to_string(),
        output: gopath::abs(output).unwrap_or_else(|_| output.to_string()),
        cover_image: gopath::abs(cover_image).unwrap_or_else(|_| cover_image.to_string()),
        width,
        height,
        size_bytes,
    })
}

// ── insert-frame ──

/// 帧插入结果
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InsertFrameResult {
    pub input: String,
    pub output: String,
    /// `front` | `back`
    pub position: String,
    pub width: i64,
    pub height: i64,
    pub codec: String,
    pub size_bytes: i64,
}

impl ToJson for InsertFrameResult {
    fn to_json(&self) -> Json {
        Json::object(vec![
            ("input", Json::str(self.input.clone())),
            ("output", Json::str(self.output.clone())),
            ("position", Json::str(self.position.clone())),
            ("width", Json::Int(self.width)),
            ("height", Json::Int(self.height)),
            ("codec", Json::str(self.codec.clone())),
            ("size_bytes", Json::Int(self.size_bytes)),
        ])
    }
}

/// 在视频开头 / 末尾插入一帧封面画面（播放可见，时长 +1 帧）。封面拉到画面的显示尺寸；
/// 插在开头时音频相应延后，音画不错位
pub fn insert_frame(
    runner: &ToolRunner,
    input: &str,
    cover_image: &str,
    output: &str,
    position: &str,
    log: LogFn<'_>,
) -> Result<InsertFrameResult, EngineError> {
    if position != "front" && position != "back" {
        return Err(EngineError::Message(format!(
            "position 需为 front 或 back，收到: {position}"
        )));
    }
    let probe = probe::probe(runner, input)?;
    if probe.video.is_none() {
        return Err(EngineError::Message("输入无视频流".to_string()));
    }
    let target_ext = container_ext_of(output);
    let container = container_for_ext(target_ext);
    let (width, height) = display_dims(&probe);
    let fps = frame_rate(&probe);
    let (_, encoder) = video_target(&probe, container);
    let depth = depth_format(probe.video.as_ref().expect("上面已确认"), encoder);
    let (target_width, target_height) = (to_even(width), to_even(height));
    // 封面：拉到画面尺寸（奇数边同样补到偶数），按视频帧率给一帧的时长
    let cover_chain =
        format!("scale={width}:{height},pad=ceil(iw/2)*2:ceil(ih/2)*2,setsar=1,fps={fps},{depth}");
    let main_chain = video_filter(&probe, encoder, "setpts=PTS-STARTPTS");
    let (first, second) = if position == "front" {
        ("cover", "main")
    } else {
        ("main", "cover")
    };
    let graph = format!(
        "[1:v]{cover_chain}[cover];[0:v]{main_chain}[main];[{first}][{second}]concat=n=2:v=1:a=0[v]"
    );
    let mut args: Vec<String> = plain_args()
        .into_iter()
        .chain([
            "-i".to_string(),
            input.to_string(),
            "-i".to_string(),
            cover_image.to_string(),
            "-filter_complex".to_string(),
            graph,
            "-map".to_string(),
            "[v]".to_string(),
        ])
        .collect();
    let has_audio = probe.audio.is_some();
    if has_audio {
        args.push("-map".to_string());
        args.push("0:a".to_string());
    }
    push_subtitles(&probe, target_ext, 0, log, &mut args);
    let codec = push_video_encode(&probe, container, "v:0", &mut args);
    if has_audio {
        if position == "front" {
            // 插进来的那一帧占 1/fps 秒：音频整体后移同样的时长
            args.push("-af".to_string());
            args.push(format!("adelay={}S:all=1", 1.0 / fps));
            push_audio_encode(&probe, container, "a:0", &mut args);
        } else {
            args.push("-c:a".to_string());
            args.push("copy".to_string());
        }
    }
    let size_bytes = run_to_output(runner, &args, output, probe.duration_seconds, log)?;
    Ok(InsertFrameResult {
        input: input.to_string(),
        output: gopath::abs(output).unwrap_or_else(|_| output.to_string()),
        position: position.to_string(),
        width: target_width,
        height: target_height,
        codec,
        size_bytes,
    })
}

// ── clip ──

/// 截取结果
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClipResult {
    pub input: String,
    pub output: String,
    pub start_time_seconds: f64,
    pub end_time_seconds: f64,
    pub duration_seconds: f64,
    /// 恒 `exact`
    pub mode: &'static str,
    pub size_bytes: i64,
}

impl ToJson for ClipResult {
    fn to_json(&self) -> Json {
        Json::object(vec![
            ("input", Json::str(self.input.clone())),
            ("output", Json::str(self.output.clone())),
            ("start_time_seconds", Json::Float(self.start_time_seconds)),
            ("end_time_seconds", Json::Float(self.end_time_seconds)),
            ("duration_seconds", Json::Float(self.duration_seconds)),
            ("mode", Json::str(self.mode)),
            ("size_bytes", Json::Int(self.size_bytes)),
        ])
    }
}

/// 帧号区间 [`from`, `to`) 换算成秒：`to` 没给 = `from` 的下一帧；帧率未知（≤ 0）按 30
pub fn frame_window(from: i64, to: Option<i64>, fps: f64) -> (f64, f64) {
    let to = to.unwrap_or(from + 1);
    let fps = if fps > 0.0 { fps } else { FALLBACK_FPS };
    (from as f64 / fps, to as f64 / fps)
}

/// 截取视频段 `[start, end)`——帧精确（用户指明时间就是要精确的）：视频按容器重编，音频与字幕放得下就照拷。
/// `end` 超过时长截到末尾
pub fn clip(
    runner: &ToolRunner,
    input: &str,
    output: &str,
    start_time: f64,
    mut end_time: f64,
    log: LogFn<'_>,
) -> Result<ClipResult, EngineError> {
    if start_time < 0.0 || end_time <= start_time {
        return Err(EngineError::Message(format!(
            "时间需 0 ≤ start < end，收到 start={start_time:.2} end={end_time:.2}"
        )));
    }
    let probe = probe::probe(runner, input)?;
    if end_time > probe.duration_seconds {
        end_time = probe.duration_seconds;
    }
    let target_ext = container_ext_of(output);
    if target_ext.is_empty() || audio_only_target_codec(target_ext).is_some() {
        return Err(EngineError::Message(
            "截取需要视频容器输出（mp4/mkv/webm）".to_string(),
        ));
    }
    if probe.video.is_none() {
        return Err(EngineError::Message("无视频流".to_string()));
    }
    let container = container_for_ext(target_ext);
    let (_, encoder) = video_target(&probe, container);
    let mut args: Vec<String> = plain_args()
        .into_iter()
        .chain([
            // 定位放在输入侧：从关键帧解过来、丢掉起点之前的帧——帧精确
            "-ss".to_string(),
            start_time.to_string(),
            "-i".to_string(),
            input.to_string(),
            "-t".to_string(),
            (end_time - start_time).to_string(),
        ])
        .collect();
    push_av_maps(&probe, 0, &mut args);
    push_subtitles(&probe, target_ext, 0, log, &mut args);
    args.push("-vf".to_string());
    args.push(video_filter(&probe, encoder, ""));
    push_video_encode(&probe, container, "v:0", &mut args);
    // 音频原样拷；容器放不下源编码（aac 进 webm）才重编
    if let Some(audio) = &probe.audio {
        if audio_fits_container(&audio.codec_name, container) {
            args.push("-c:a".to_string());
            args.push("copy".to_string());
        } else {
            log(format!(
                "音频重编: #{} {} → 容器 {target_ext} 认的编码（原样放不下）",
                audio.index, audio.codec_name
            ));
            push_audio_encode(&probe, container, "a:0", &mut args);
        }
    }
    let size_bytes = run_to_output(runner, &args, output, end_time - start_time, log)?;
    Ok(ClipResult {
        input: input.to_string(),
        output: gopath::abs(output).unwrap_or_else(|_| output.to_string()),
        start_time_seconds: start_time,
        end_time_seconds: end_time,
        duration_seconds: end_time - start_time,
        mode: "exact",
        size_bytes,
    })
}

// ── speed ──

/// 变速结果
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpeedResult {
    pub input: String,
    pub output: String,
    pub factor: f64,
    pub original_duration_seconds: f64,
    pub output_duration_seconds: f64,
    pub width: i64,
    pub height: i64,
    pub codec: String,
    pub size_bytes: i64,
}

impl ToJson for SpeedResult {
    fn to_json(&self) -> Json {
        Json::object(vec![
            ("input", Json::str(self.input.clone())),
            ("output", Json::str(self.output.clone())),
            ("factor", Json::Float(self.factor)),
            (
                "original_duration_seconds",
                Json::Float(self.original_duration_seconds),
            ),
            (
                "output_duration_seconds",
                Json::Float(self.output_duration_seconds),
            ),
            ("width", Json::Int(self.width)),
            ("height", Json::Int(self.height)),
            ("codec", Json::str(self.codec.clone())),
            ("size_bytes", Json::Int(self.size_bytes)),
        ])
    }
}

/// 调整播放速度：`factor` > 1 加速、< 1 减速。音频缺省保音调（atempo）；`shift` 模式音调跟随速度
/// （重采样——快放变尖、慢放变低沉）。字幕丢弃（变速后时间轴对不上）
pub fn change_speed(
    runner: &ToolRunner,
    input: &str,
    output: &str,
    factor: f64,
    pitch_mode: &str,
    log: LogFn<'_>,
) -> Result<SpeedResult, EngineError> {
    if factor <= 0.0 || factor > MAX_SPEED_FACTOR {
        return Err(EngineError::Message(format!(
            "--factor 需 {MIN_SPEED_FACTOR}-{MAX_SPEED_FACTOR}，收到 {factor:.6}"
        )));
    }
    let probe = probe::probe(runner, input)?;
    if probe.video.is_none() {
        return Err(EngineError::Message("无视频流".to_string()));
    }
    let target_ext = container_ext_of(output);
    let container = container_for_ext(target_ext);
    let (_, encoder) = video_target(&probe, container);
    let mut args: Vec<String> = plain_args()
        .into_iter()
        .chain(["-i".to_string(), input.to_string()])
        .collect();
    push_av_maps(&probe, 0, &mut args);
    for stream in probe
        .streams
        .iter()
        .filter(|entry| entry.kind == StreamKind::Subtitle)
    {
        log(format!(
            "跳过字幕流 #{}（变速后时间轴对不上）",
            stream.index
        ));
    }
    // 帧间距 ÷ factor：快放更密，慢放更疏
    args.push("-vf".to_string());
    args.push(video_filter(
        &probe,
        encoder,
        &format!("setpts=PTS/{factor}"),
    ));
    let codec = push_video_encode(&probe, container, "v:0", &mut args);
    if let Some(audio) = &probe.audio {
        let sample_rate = if audio.sample_rate > 0 {
            audio.sample_rate
        } else {
            FALLBACK_SAMPLE_RATE
        };
        args.push("-af".to_string());
        args.push(if pitch_mode == "shift" {
            format!(
                "asetrate={},aresample={sample_rate}",
                (sample_rate as f64 * factor).round() as i64
            )
        } else if factor < ATEMPO_MINIMUM {
            format!("atempo={ATEMPO_MINIMUM},atempo={}", factor / ATEMPO_MINIMUM)
        } else {
            format!("atempo={factor}")
        });
        push_audio_encode(&probe, container, "a:0", &mut args);
    }
    let size_bytes = run_to_output(runner, &args, output, probe.duration_seconds / factor, log)?;
    let (width, height) = display_dims(&probe);
    Ok(SpeedResult {
        input: input.to_string(),
        output: gopath::abs(output).unwrap_or_else(|_| output.to_string()),
        factor,
        original_duration_seconds: probe.duration_seconds,
        output_duration_seconds: probe.duration_seconds / factor,
        width,
        height,
        codec,
        size_bytes,
    })
}

// ── merge ──

/// 拼接结果
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MergeResult {
    pub reference: String,
    pub inputs: Vec<String>,
    pub output: String,
    pub width: i64,
    pub height: i64,
    pub codec: String,
    pub video_count: i64,
    pub size_bytes: i64,
}

impl ToJson for MergeResult {
    fn to_json(&self) -> Json {
        Json::object(vec![
            ("reference", Json::str(self.reference.clone())),
            (
                "inputs",
                Json::Array(self.inputs.iter().map(Json::str).collect()),
            ),
            ("output", Json::str(self.output.clone())),
            ("width", Json::Int(self.width)),
            ("height", Json::Int(self.height)),
            ("codec", Json::str(self.codec.clone())),
            ("video_count", Json::Int(self.video_count)),
            ("size_bytes", Json::Int(self.size_bytes)),
        ])
    }
}

/// 拼接多个视频：以基准视频（缺省第一个）定分辨率、帧率与编码，其余按比例缩入基准画幅并补边
/// （不拉伸变形）。各段的音频依次接起来，没有音轨的段补静音；一段音轨都没有就不出音频。
/// 字幕丢弃（拼接后时间轴要重排）
pub fn merge(
    runner: &ToolRunner,
    inputs: &[String],
    output: &str,
    reference_path: &str,
    log: LogFn<'_>,
) -> Result<MergeResult, EngineError> {
    let reference_idx = if reference_path.is_empty() {
        0
    } else {
        let Some(idx) = inputs
            .iter()
            .position(|input_path| *input_path == reference_path)
        else {
            return Err(EngineError::Message(format!(
                "--reference {reference_path} 不在输入列表中"
            )));
        };
        idx
    };
    let mut probes = Vec::with_capacity(inputs.len());
    for input_path in inputs {
        probes.push(probe::probe(runner, input_path)?);
    }
    let reference = &probes[reference_idx];
    if reference.video.is_none() {
        return Err(EngineError::Message("基准视频无视频流".to_string()));
    }
    for (segment_idx, segment) in probes.iter().enumerate() {
        if segment.video.is_none() {
            return Err(EngineError::Message(format!(
                "第 {} 个输入无视频流",
                segment_idx + 1
            )));
        }
    }
    let (width, height) = display_dims(reference);
    // 奇数边补到偶数：concat 要求各段尺寸一致
    let (target_width, target_height) = (to_even(width), to_even(height));
    let fps = frame_rate(reference);
    let has_audio = probes.iter().any(|probe| probe.audio.is_some());
    let target_ext = container_ext_of(output);
    let container = container_for_ext(target_ext);
    let (_, encoder) = video_target(reference, container);
    let depth = depth_format(reference.video.as_ref().expect("上面已确认"), encoder);

    let mut args: Vec<String> = plain_args();
    for input_path in inputs {
        args.push("-i".to_string());
        args.push(input_path.clone());
    }
    let mut graph = String::new();
    let mut pairs = String::new();
    for (segment_idx, segment) in probes.iter().enumerate() {
        // 视频段：统一帧率，按比例缩入基准画幅、补黑边
        graph.push_str(&format!(
            "[{segment_idx}:v]fps={fps},scale={target_width}:{target_height}:force_original_aspect_ratio=decrease,pad={target_width}:{target_height}:(ow-iw)/2:(oh-ih)/2:black,setsar=1,{depth},setpts=PTS-STARTPTS[v{segment_idx}];"
        ));
        pairs.push_str(&format!("[v{segment_idx}]"));
        if has_audio {
            // 音频段：统一采样率与声道；没有音轨的段补一段等长静音
            let audio_chain = match &segment.audio {
                Some(_) => format!(
                    "[{segment_idx}:a]aresample={MERGE_SAMPLE_RATE},aformat=sample_fmts=fltp:channel_layouts=stereo,asetpts=PTS-STARTPTS[a{segment_idx}];"
                ),
                None => format!(
                    "anullsrc=channel_layout=stereo:sample_rate={MERGE_SAMPLE_RATE},aformat=sample_fmts=fltp,atrim=duration={},asetpts=PTS-STARTPTS[a{segment_idx}];",
                    segment.duration_seconds
                ),
            };
            graph.push_str(&audio_chain);
            pairs.push_str(&format!("[a{segment_idx}]"));
        }
        for stream in segment
            .streams
            .iter()
            .filter(|entry| entry.kind == StreamKind::Subtitle)
        {
            log(format!(
                "跳过字幕流（拼接后时间轴要重排）: 第 {} 个输入的 #{}",
                segment_idx + 1,
                stream.index
            ));
        }
    }
    // concat 的每一段 = 一条视频 + （有的话）一条音频，按输入顺序首尾相接
    let audio_tracks = i32::from(has_audio);
    let labels = if has_audio { "[v][a]" } else { "[v]" };
    graph.push_str(&format!(
        "{pairs}concat=n={}:v=1:a={audio_tracks}{labels}",
        probes.len()
    ));
    args.push("-filter_complex".to_string());
    args.push(graph);
    args.push("-map".to_string());
    args.push("[v]".to_string());
    if has_audio {
        args.push("-map".to_string());
        args.push("[a]".to_string());
        args.push("-c:a".to_string());
        args.push(
            if container == "webm" {
                "libopus"
            } else {
                "aac"
            }
            .to_string(),
        );
        // 码率跟随基准视频的音轨（未知按 128k）
        let audio_bitrate = reference
            .audio
            .as_ref()
            .map_or(FALLBACK_AUDIO_BITRATE, |audio| audio.bitrate);
        args.push("-b:a".to_string());
        args.push(
            if audio_bitrate > 0 {
                audio_bitrate
            } else {
                FALLBACK_AUDIO_BITRATE
            }
            .to_string(),
        );
    }
    let codec = push_video_encode(reference, container, "v:0", &mut args);
    let total_duration: f64 = probes.iter().map(|probe| probe.duration_seconds).sum();
    let size_bytes = run_to_output(runner, &args, output, total_duration, log)?;
    let absolute = |path: &str| gopath::abs(path).unwrap_or_else(|_| path.to_string());
    Ok(MergeResult {
        reference: absolute(&inputs[reference_idx]),
        inputs: inputs.iter().map(|path| absolute(path)).collect(),
        output: absolute(output),
        width: target_width,
        height: target_height,
        codec,
        video_count: inputs.len() as i64,
        size_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 时间点：等间隔（累加的浮点误差照留）与均匀分布（Go `GenerateTimestamps`）
    #[test]
    fn timestamp_generation() {
        assert_eq!(
            generate_timestamps(10.0, 0, 3.0, "interval"),
            vec![3.0, 6.0, 9.0]
        );
        // 0.1 累加十次不等于 1.0：最后一个点仍在时长之内
        let dense = generate_timestamps(1.0, 0, 0.1, "interval");
        assert_eq!(dense.len(), 10);
        assert!(dense.iter().all(|moment| *moment < 1.0));
        // 间隔不小于时长：一个点都没有
        assert!(generate_timestamps(2.0, 0, 5.0, "interval").is_empty());
        assert_eq!(generate_timestamps(10.0, 1, 0.0, "evenly"), vec![5.0]);
        assert_eq!(
            generate_timestamps(10.0, 4, 0.0, "evenly"),
            vec![0.0, 2.5, 5.0, 7.5]
        );
        // 非法份数按 1 算
        assert_eq!(generate_timestamps(10.0, 0, 0.0, "evenly"), vec![5.0]);
    }

    /// 补偶
    #[test]
    fn even_adjustment() {
        assert_eq!(to_even(1920), 1920);
        assert_eq!(to_even(191), 192);
        assert_eq!(to_even(107), 108);
    }

    /// 帧号区间换算秒：左闭右开；to 缺省 = 下一帧；帧率未知按 30
    #[test]
    fn frame_window_seconds() {
        assert_eq!(frame_window(50, Some(100), 25.0), (2.0, 4.0));
        assert_eq!(frame_window(5, None, 25.0), (0.2, 0.24));
        assert_eq!(frame_window(0, None, 0.0), (0.0, 1.0 / 30.0));
    }

    /// 截图结果的 JSON 键序
    #[test]
    fn screenshot_json() {
        let frame = ScreenshotResult {
            input: "/in/a.mp4".to_string(),
            output: "/in/a_1.jpg".to_string(),
            timestamp_seconds: 2.5,
            width: 320,
            height: 240,
            size_bytes: 12_345,
        };
        assert_eq!(
            frame.to_json().encode(),
            r#"{"input":"/in/a.mp4","output":"/in/a_1.jpg","timestamp_seconds":2.5,"width":320,"height":240,"size_bytes":12345}"#
        );
        let batch = ScreenshotBatchResult {
            input: "/in/a.mp4".to_string(),
            frames: vec![frame],
            count: 1,
            output_dir: "/in".to_string(),
        };
        assert_eq!(
            batch.to_json().encode(),
            r#"{"input":"/in/a.mp4","frames":[{"input":"/in/a.mp4","output":"/in/a_1.jpg","timestamp_seconds":2.5,"width":320,"height":240,"size_bytes":12345}],"count":1,"output_dir":"/in"}"#
        );
    }
}
