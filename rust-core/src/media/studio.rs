//! 媒体全能扩展引擎（视频与音频）：
//! - 视频：`hwaccel` 硬编探测、`gif` 双遍调色板动图、`clip --copy` 无损快剪、`crop` 画面裁切、
//!   `delogo` 去水印/区域马赛克、`watermark` 叠加图片水印、`subtitle` 硬烧/软封字幕、
//!   `demux` 无损流分离、`split` 按段数/时长/体积分割、`mux` 换音轨/消音/BGM 混音、
//!   `filter` 倒放/淡入淡出/去隔行/降噪/调色；
//! - 音频：`merge` 多轨合并（含段间静音）、`clip` 剪辑、`split` 分割、`mix` 多轨混音、
//!   `filter` 音量/响度归一化/淡入淡出/人声降噪/变速/倒放/回声、`cover` 专辑封面；
//! - 微信/QQ `SILK v3` 语音魔数识别与外置解码器透明桥接。
//!
//! 全部直接复用内置官方 FFmpeg（[`ToolRunner`]）+ 原子临时文件写出（[`ScratchFile`]）。

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::archive::EngineError;
use crate::contract::gopath;
use crate::contract::json::Json;

use super::extras::ToJson;
use super::ffmpeg::{LogFn, ScratchFile, plain_args, run_to_output};
use super::ffmpegcli::Tool;
use super::preset::container_ext_of;
use super::probe::{self, StreamKind};
use super::toolprocess::ToolRunner;

/// 可选微信 SILK v3 外部解码器路径环境变量
pub const SILK_DECODER_ENV: &str = "ZPACK_SILK_DECODER";

/// 硬件编码族对照表：(家族名, 通用编码名, ffmpeg 编码器名)
const HW_ENCODER_TABLE: &[(&str, &str, &str)] = &[
    ("nvenc", "h264", "h264_nvenc"),
    ("nvenc", "hevc", "hevc_nvenc"),
    ("nvenc", "av1", "av1_nvenc"),
    ("qsv", "h264", "h264_qsv"),
    ("qsv", "hevc", "hevc_qsv"),
    ("qsv", "vp9", "vp9_qsv"),
    ("qsv", "av1", "av1_qsv"),
    ("amf", "h264", "h264_amf"),
    ("amf", "hevc", "hevc_amf"),
    ("amf", "av1", "av1_amf"),
    ("videotoolbox", "h264", "h264_videotoolbox"),
    ("videotoolbox", "hevc", "hevc_videotoolbox"),
    ("mf", "h264", "h264_mf"),
    ("mf", "hevc", "hevc_mf"),
];

/// 单条通用产物报告（用于 crop / delogo / watermark / subtitle / mux / filter / audio merge / mix 等）
#[derive(Debug, Clone, PartialEq)]
pub struct MediaActionReport {
    pub action: String,
    pub input: String,
    pub output: String,
    pub detail: String,
    pub size_bytes: i64,
}

impl ToJson for MediaActionReport {
    fn to_json(&self) -> Json {
        let mut fields = vec![
            ("action", Json::str(self.action.clone())),
            ("input", Json::str(self.input.clone())),
            ("output", Json::str(self.output.clone())),
        ];
        if !self.detail.is_empty() {
            fields.push(("detail", Json::str(self.detail.clone())));
        }
        fields.push(("size_bytes", Json::Int(self.size_bytes)));
        Json::object(fields)
    }
}

/// 多文件输出报告（用于 `demux` 流分离、`split` 分段切片）
#[derive(Debug, Clone, PartialEq)]
pub struct MultiOutputReport {
    pub action: String,
    pub input: String,
    pub output_dir: String,
    pub outputs: Vec<String>,
    pub count: usize,
}

impl ToJson for MultiOutputReport {
    fn to_json(&self) -> Json {
        Json::object(vec![
            ("action", Json::str(self.action.clone())),
            ("input", Json::str(self.input.clone())),
            ("output_dir", Json::str(self.output_dir.clone())),
            (
                "outputs",
                Json::Array(self.outputs.iter().cloned().map(Json::str).collect()),
            ),
            ("count", Json::Int(self.count as i64)),
        ])
    }
}

/// 硬件加速编码探测报告
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HwAccelReport {
    pub ffmpeg_available: bool,
    pub ffprobe_available: bool,
    /// `builtin` / `external` / `none`
    pub source: &'static str,
    pub ffmpeg_path: Option<String>,
    pub encoders: Vec<(&'static str, &'static str, &'static str)>,
}

impl ToJson for HwAccelReport {
    fn to_json(&self) -> Json {
        let items: Vec<Json> = self
            .encoders
            .iter()
            .map(|(family, codec, encoder)| {
                Json::object(vec![
                    ("family", Json::str(*family)),
                    ("codec", Json::str(*codec)),
                    ("encoder", Json::str(*encoder)),
                ])
            })
            .collect();
        let mut fields = vec![
            ("ffmpeg_available", Json::Bool(self.ffmpeg_available)),
            ("ffprobe_available", Json::Bool(self.ffprobe_available)),
            ("source", Json::str(self.source)),
        ];
        if let Some(path) = &self.ffmpeg_path {
            fields.push(("ffmpeg_path", Json::str(path.clone())));
        }
        fields.push(("available_count", Json::Int(items.len() as i64)));
        fields.push(("encoders", Json::Array(items)));
        Json::object(fields)
    }
}

/// 探测当前 FFmpeg 可用的 GPU 硬件编码器（对应格式工厂 `HATest`）与来源（静态内嵌 / 外置回退）
pub fn probe_hwaccel(runner: &ToolRunner) -> HwAccelReport {
    let ffprobe_available = Tool::Ffprobe.available();
    let (source, ffmpeg_path) = if Tool::Ffmpeg.builtin_available() {
        ("builtin", None)
    } else if let Some(ext_path) = Tool::Ffmpeg.resolve_external() {
        ("external", Some(ext_path.to_string_lossy().into_owned()))
    } else {
        ("none", None)
    };
    let args = vec!["-hide_banner".to_string(), "-encoders".to_string()];
    let Ok(run) = runner.run(Tool::Ffmpeg, &args) else {
        return HwAccelReport {
            ffmpeg_available: false,
            ffprobe_available,
            source,
            ffmpeg_path,
            encoders: Vec::new(),
        };
    };
    if run.exit_code != 0 {
        return HwAccelReport {
            ffmpeg_available: false,
            ffprobe_available,
            source,
            ffmpeg_path,
            encoders: Vec::new(),
        };
    }
    let text = run.stdout_text();
    let encoders = HW_ENCODER_TABLE
        .iter()
        .copied()
        .filter(|(_, _, enc)| text.contains(enc))
        .collect();
    HwAccelReport {
        ffmpeg_available: true,
        ffprobe_available,
        source,
        ffmpeg_path,
        encoders,
    }
}

/// 按用户指定的 `--hwaccel` 策略解析硬件编码器名（找不到或 `off` 返回 None，自动回退软编）
pub fn resolve_hw_encoder(
    runner: &ToolRunner,
    hwaccel: &str,
    logical_codec: &str,
) -> Option<&'static str> {
    let policy = hwaccel.trim().to_ascii_lowercase();
    if policy.is_empty() || policy == "off" || policy == "none" {
        return None;
    }
    let report = probe_hwaccel(runner);
    if !report.ffmpeg_available {
        return None;
    }
    if policy == "auto" {
        let order: &[&str] = if cfg!(target_os = "macos") {
            &["videotoolbox"]
        } else if cfg!(windows) {
            &["nvenc", "qsv", "amf", "mf"]
        } else {
            &["nvenc", "qsv", "amf"]
        };
        for family in order {
            if let Some((_, _, enc)) = report
                .encoders
                .iter()
                .find(|(fam, codec, _)| fam == family && *codec == logical_codec)
            {
                return Some(*enc);
            }
        }
        return None;
    }
    report
        .encoders
        .iter()
        .find(|(fam, codec, _)| *fam == policy && *codec == logical_codec)
        .map(|(_, _, enc)| *enc)
}

/// 检测文件是否为微信 / QQ 语音 SILK v3（魔数 `#!SILK_V3` 或 `\x02#!SILK_V3`）
pub fn is_silk_v3_file(path: &str) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut head = [0u8; 16];
    let Ok(read_len) = file.read(&mut head) else {
        return false;
    };
    if read_len < 9 {
        return false;
    }
    head[..read_len].starts_with(b"#!SILK_V3")
        || head[..read_len].starts_with(b"\x02#!SILK_V3")
}

/// 如果输入是微信/QQ SILK v3，使用本机可选 `silk_v3_decoder` 转成同目录临时 24kHz PCM 供后续 FFmpeg 处理（析构即删）
pub(crate) fn decode_silk_if_needed(
    input: &str,
    log: LogFn<'_>,
) -> Result<Option<ScratchFile>, EngineError> {
    if !is_silk_v3_file(input) {
        return Ok(None);
    }
    let Some(decoder_bin) = find_silk_decoder() else {
        return Err(EngineError::Message(
            "检测到微信/QQ SILK v3 语音文件，但当前未配置 silk_v3_decoder（可设置环境变量 ZPACK_SILK_DECODER 或将其放入 PATH）"
                .to_string(),
        ));
    };
    let pcm_scratch = ScratchFile::beside(input, "pcm");
    log(format!("检测到 SILK v3 语音，调用解码器: {decoder_bin}"));
    let mut cmd = Command::new(&decoder_bin);
    cmd.arg(input).arg(pcm_scratch.path());
    let run = crate::process::run(&mut cmd, "silk_v3_decoder", Some(Duration::from_secs(60)))
        .map_err(EngineError::Message)?;
    if run.exit_code != 0 || std::fs::metadata(pcm_scratch.path()).is_err() {
        return Err(EngineError::Message(format!(
            "SILK v3 解码失败: {}",
            run.last_line()
        )));
    }
    Ok(Some(pcm_scratch))
}

fn find_silk_decoder() -> Option<String> {
    if let Ok(env_path) = std::env::var(SILK_DECODER_ENV)
        && !env_path.trim().is_empty()
        && std::fs::metadata(env_path.trim()).is_ok_and(|meta| meta.is_file())
    {
        return Some(env_path.trim().to_string());
    }
    let names: &[&str] = if cfg!(windows) {
        &["silk_v3_decoder.exe", "silk_v3_decoder"]
    } else {
        &["silk_v3_decoder"]
    };
    if let Ok(exe_path) = std::env::current_exe()
        && let Some(exe_dir) = exe_path.parent()
    {
        for name in names {
            let candidate = exe_dir.join(name);
            if candidate.is_file() {
                return Some(candidate.to_string_lossy().into_owned());
            }
        }
    }
    crate::office::process::find_on_path(names)
}

// ── 1. 视频转 GIF（双遍调色板高质量动图） ──

/// 视频转动图 GIF：`palettegen=stats_mode=diff` + `paletteuse` 单次滤镜图两阶段合成
#[expect(
    clippy::too_many_arguments,
    reason = "公开媒体转换签名保持稳定，参数含 runner/input/output/log"
)]
pub fn video_to_gif(
    runner: &ToolRunner,
    input: &str,
    output: &str,
    fps: f64,
    width: i64,
    start_sec: Option<f64>,
    end_sec: Option<f64>,
    log: LogFn<'_>,
) -> Result<MediaActionReport, EngineError> {
    let info = probe::probe(runner, input)?;
    if info.video.is_none() {
        return Err(EngineError::Message("输入文件没有视频流，无法生成 GIF".to_string()));
    }
    let fps = fps.clamp(1.0, 50.0);
    let scale_part = if width > 0 {
        format!(",scale={width}:-1:flags=lanczos")
    } else {
        String::new()
    };
    let filter_complex = format!(
        "[0:v]fps={fps:.2}{scale_part},split[s0][s1];[s0]palettegen=stats_mode=diff[p];[s1][p]paletteuse=dither=bayer:bayer_scale=3"
    );
    let mut args = plain_args();
    if let Some(start) = start_sec.filter(|val| *val > 0.0) {
        args.extend(["-ss".to_string(), format!("{start:.3}")]);
    }
    if let Some(end) = end_sec.filter(|val| *val > 0.0) {
        args.extend(["-to".to_string(), format!("{end:.3}")]);
    }
    args.extend([
        "-i".to_string(),
        input.to_string(),
        "-filter_complex".to_string(),
        filter_complex,
        "-loop".to_string(),
        "0".to_string(),
    ]);
    log(format!("双遍调色板生成动图 GIF（{fps:.1} fps）"));
    let size_bytes = run_to_output(runner, &args, output, info.duration_seconds, log)?;
    Ok(MediaActionReport {
        action: "gif".to_string(),
        input: input.to_string(),
        output: output.to_string(),
        detail: format!("{fps:.1}fps"),
        size_bytes,
    })
}

// ── 2. 无损快剪（Fast Clip） ──

/// 视频/音频无损关键帧快剪（`-c copy`，秒级完成不重编）
pub fn clip_copy(
    runner: &ToolRunner,
    input: &str,
    output: &str,
    start_sec: f64,
    end_sec: f64,
    log: LogFn<'_>,
) -> Result<MediaActionReport, EngineError> {
    if start_sec < 0.0 || end_sec <= start_sec {
        return Err(EngineError::Message(
            "裁剪时间范围非法（需满足 0 <= 起始秒 < 结束秒）".to_string(),
        ));
    }
    let info = probe::probe(runner, input)?;
    let clamped_end = if info.duration_seconds > 0.0 {
        end_sec.min(info.duration_seconds)
    } else {
        end_sec
    };
    let mut args = plain_args();
    args.extend([
        "-ss".to_string(),
        format!("{start_sec:.3}"),
        "-to".to_string(),
        format!("{clamped_end:.3}"),
        "-i".to_string(),
        input.to_string(),
        "-map".to_string(),
        "0".to_string(),
        "-c".to_string(),
        "copy".to_string(),
        "-avoid_negative_ts".to_string(),
        "make_zero".to_string(),
    ]);
    log(format!("无损快剪 [{start_sec:.2}s, {clamped_end:.2}s)"));
    let size_bytes = run_to_output(
        runner,
        &args,
        output,
        (clamped_end - start_sec).max(0.1),
        log,
    )?;
    Ok(MediaActionReport {
        action: "clip-copy".to_string(),
        input: input.to_string(),
        output: output.to_string(),
        detail: format!("{start_sec:.2}s-{clamped_end:.2}s"),
        size_bytes,
    })
}

// ── 3. 视频画面裁切（Crop） ──

#[expect(
    clippy::too_many_arguments,
    reason = "公开视频裁切签名保持稳定，参数含 runner/input/output/坐标尺寸/log"
)]
pub fn crop_video(
    runner: &ToolRunner,
    input: &str,
    output: &str,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    log: LogFn<'_>,
) -> Result<MediaActionReport, EngineError> {
    if width == 0 || height == 0 {
        return Err(EngineError::Message("裁切宽高必须大于 0".to_string()));
    }
    let info = probe::probe(runner, input)?;
    if info.video.is_none() {
        return Err(EngineError::Message("输入文件没有视频流".to_string()));
    }
    let even_w = width - (width % 2);
    let even_h = height - (height % 2);
    let vf = format!("crop={}:{}:{x}:{y}", even_w.max(2), even_h.max(2));
    let mut args = plain_args();
    args.extend([
        "-i".to_string(),
        input.to_string(),
        "-vf".to_string(),
        vf.clone(),
        "-c:v".to_string(),
        "libx264".to_string(),
        "-crf".to_string(),
        "22".to_string(),
        "-c:a".to_string(),
        "copy".to_string(),
    ]);
    log(format!("视频裁切 {vf}"));
    let size_bytes = run_to_output(runner, &args, output, info.duration_seconds, log)?;
    Ok(MediaActionReport {
        action: "crop".to_string(),
        input: input.to_string(),
        output: output.to_string(),
        detail: vf,
        size_bytes,
    })
}

// ── 4. 去水印 / 区域马赛克（Delogo / Boxblur，支持多区域与时间段） ──

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DelogoMode {
    Delogo,
    Blur,
}

/// 单个去水印/马赛克矩形区域（可附带生效时间区间）
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DelogoRegion {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub from_sec: Option<f64>,
    pub to_sec: Option<f64>,
}

fn time_enable_clause(from_sec: Option<f64>, to_sec: Option<f64>) -> String {
    match (from_sec, to_sec) {
        (Some(start), Some(end)) if end > start => format!(":enable='between(t,{start:.3},{end:.3})'"),
        (Some(start), None) => format!(":enable='gte(t,{start:.3})'"),
        (None, Some(end)) => format!(":enable='lte(t,{end:.3})'"),
        _ => String::new(),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn delogo_video(
    runner: &ToolRunner,
    input: &str,
    output: &str,
    mode: DelogoMode,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    from_sec: Option<f64>,
    to_sec: Option<f64>,
    log: LogFn<'_>,
) -> Result<MediaActionReport, EngineError> {
    delogo_video_regions(
        runner,
        input,
        output,
        mode,
        &[DelogoRegion {
            x,
            y,
            width,
            height,
            from_sec,
            to_sec,
        }],
        None,
        log,
    )
}

/// 单遍支持多区域去水印或区域马赛克（对标格式工厂多框去台标，`blur_radius` 为可选自定义模糊像素半径）
pub fn delogo_video_regions(
    runner: &ToolRunner,
    input: &str,
    output: &str,
    mode: DelogoMode,
    regions: &[DelogoRegion],
    blur_radius: Option<u32>,
    log: LogFn<'_>,
) -> Result<MediaActionReport, EngineError> {
    if regions.is_empty() {
        return Err(EngineError::Message("至少需要指定 1 个去水印/马赛克区域".to_string()));
    }
    for region in regions {
        if region.width < 4 || region.height < 4 {
            return Err(EngineError::Message("去水印/马赛克区域宽高至少为 4 像素".to_string()));
        }
    }
    let info = probe::probe(runner, input)?;
    let Some(video_stream) = &info.video else {
        return Err(EngineError::Message("输入文件没有视频流".to_string()));
    };
    let (frame_w, frame_h) = if info.rotation.abs() % 180 == 90 {
        (
            video_stream.height.max(1) as u32,
            video_stream.width.max(1) as u32,
        )
    } else {
        (
            video_stream.width.max(1) as u32,
            video_stream.height.max(1) as u32,
        )
    };
    let mut args = plain_args();
    args.extend(["-i".to_string(), input.to_string()]);
    match mode {
        DelogoMode::Delogo => {
            let filters: Vec<String> = regions
                .iter()
                .map(|region| {
                    let max_w = frame_w.saturating_sub(2).max(4);
                    let max_h = frame_h.saturating_sub(2).max(4);
                    let safe_w = region.width.min(max_w);
                    let safe_h = region.height.min(max_h);
                    let safe_x = region.x.clamp(1, frame_w.saturating_sub(1 + safe_w).max(1));
                    let safe_y = region.y.clamp(1, frame_h.saturating_sub(1 + safe_h).max(1));
                    let enable_expr = time_enable_clause(region.from_sec, region.to_sec);
                    format!(
                        "delogo=x={safe_x}:y={safe_y}:w={safe_w}:h={safe_h}{enable_expr}",
                    )
                })
                .collect();
            args.extend(["-vf".to_string(), filters.join(",")]);
        }
        DelogoMode::Blur => {
            let mut chains: Vec<String> = Vec::with_capacity(regions.len());
            for (idx, region) in regions.iter().enumerate() {
                let in_label = if idx == 0 {
                    "[0:v]".to_string()
                } else {
                    format!("[stage{idx}]")
                };
                let out_label = if idx + 1 == regions.len() {
                    "[vout]".to_string()
                } else {
                    format!("[stage{}]", idx + 1)
                };
                let safe_x = region.x.min(frame_w.saturating_sub(4));
                let safe_y = region.y.min(frame_h.saturating_sub(4));
                let safe_w = region.width.min(frame_w.saturating_sub(safe_x)).max(4);
                let safe_h = region.height.min(frame_h.saturating_sub(safe_y)).max(4);
                let desired_radius = blur_radius
                    .unwrap_or_else(|| (safe_w.min(safe_h) / 6).clamp(2, 20))
                    .clamp(1, 120);
                // yuv420p 色度平面宽高减半，boxblur 要求 luma_r <= min(w,h)/2 且 chroma_r <= min(w,h)/4
                let max_luma = (safe_w.min(safe_h) / 2).saturating_sub(1).max(1);
                let max_chroma = (safe_w.min(safe_h) / 4).saturating_sub(1).max(1);
                let luma_radius = desired_radius.min(max_luma);
                let chroma_radius = desired_radius.min(max_chroma);
                let enable_expr = time_enable_clause(region.from_sec, region.to_sec);
                chains.push(format!(
                    "{in_label}split[base{idx}][roi{idx}];[roi{idx}]crop={safe_w}:{safe_h}:{safe_x}:{safe_y},boxblur={luma_radius}:1:{chroma_radius}:1[blur{idx}];[base{idx}][blur{idx}]overlay={safe_x}:{safe_y}{enable_expr}{out_label}",
                ));
            }
            args.extend([
                "-filter_complex".to_string(),
                chains.join(";"),
                "-map".to_string(),
                "[vout]".to_string(),
                "-map".to_string(),
                "0:a?".to_string(),
            ]);
        }
    }
    args.extend([
        "-c:v".to_string(),
        "libx264".to_string(),
        "-crf".to_string(),
        "22".to_string(),
        "-c:a".to_string(),
        "copy".to_string(),
    ]);
    let label = if mode == DelogoMode::Delogo { "delogo" } else { "blur" };
    log(format!("应用 {label} 遮盖（共 {} 处区域）", regions.len()));
    let size_bytes = run_to_output(runner, &args, output, info.duration_seconds, log)?;
    Ok(MediaActionReport {
        action: "delogo".to_string(),
        input: input.to_string(),
        output: output.to_string(),
        detail: format!("{label} regions={}", regions.len()),
        size_bytes,
    })
}

// ── 5. 视频图片水印（Overlay，支持生效时间区间） ──

#[allow(clippy::too_many_arguments)]
pub fn watermark_video(
    runner: &ToolRunner,
    input: &str,
    watermark_image: &str,
    output: &str,
    position: &str,
    opacity: u8,
    scale_percent: u8,
    margin: u32,
    from_sec: Option<f64>,
    to_sec: Option<f64>,
    log: LogFn<'_>,
) -> Result<MediaActionReport, EngineError> {
    let info = probe::probe(runner, input)?;
    let Some(video) = &info.video else {
        return Err(EngineError::Message("输入文件没有视频流".to_string()));
    };
    let alpha = f64::from(opacity.clamp(1, 100)) / 100.0;
    let disp_w = if info.rotation.abs() % 180 == 90 {
        video.height.max(1)
    } else {
        video.width.max(1)
    };
    let wm_scale = if scale_percent > 0 {
        let target_w = ((disp_w as f64) * f64::from(scale_percent.min(100)) / 100.0)
            .round()
            .max(16.0) as i64;
        format!("scale={target_w}:-1,")
    } else {
        String::new()
    };
    let custom_xy: Option<(i64, i64)> = position
        .split_once(',')
        .and_then(|(lx, ly)| Some((lx.trim().parse().ok()?, ly.trim().parse().ok()?)));
    let overlay_pos = if let Some((cx, cy)) = custom_xy {
        format!("{cx}:{cy}")
    } else {
        match position.trim().to_ascii_lowercase().as_str() {
            "top-left" | "tl" => format!("{margin}:{margin}"),
            "top-center" | "tc" => format!("(W-w)/2:{margin}"),
            "top-right" | "tr" => format!("W-w-{margin}:{margin}"),
            "center-left" | "cl" => format!("{margin}:(H-h)/2"),
            "center" | "c" => "(W-w)/2:(H-h)/2".to_string(),
            "center-right" | "cr" => format!("W-w-{margin}:(H-h)/2"),
            "bottom-left" | "bl" => format!("{margin}:H-h-{margin}"),
            "bottom-center" | "bc" => format!("(W-w)/2:H-h-{margin}"),
            _ => format!("W-w-{margin}:H-h-{margin}"),
        }
    };
    let enable_expr = time_enable_clause(from_sec, to_sec);
    let fc = format!(
        "[1:v]{wm_scale}format=rgba,colorchannelmixer=aa={alpha:.2}[wm];[0:v][wm]overlay={overlay_pos}{enable_expr}[vout]"
    );
    let mut args = plain_args();
    args.extend([
        "-i".to_string(),
        input.to_string(),
        "-i".to_string(),
        watermark_image.to_string(),
        "-filter_complex".to_string(),
        fc,
        "-map".to_string(),
        "[vout]".to_string(),
        "-map".to_string(),
        "0:a?".to_string(),
        "-c:v".to_string(),
        "libx264".to_string(),
        "-crf".to_string(),
        "22".to_string(),
        "-c:a".to_string(),
        "copy".to_string(),
    ]);
    log(format!("叠加视频水印（位置 {position}，透明度 {opacity}%）"));
    let size_bytes = run_to_output(runner, &args, output, info.duration_seconds, log)?;
    Ok(MediaActionReport {
        action: "watermark".to_string(),
        input: input.to_string(),
        output: output.to_string(),
        detail: format!("{position} opacity={opacity}%"),
        size_bytes,
    })
}

// ── 6. 字幕封装、烧录（含 GBK/UTF-16 自动防乱码 & 内嵌轨烧录）与提取/互转 ──

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubtitleMode {
    Soft,
    Burn,
}

/// 智能解码中文字幕/文本文档字节：支持 UTF-8（含 BOM）、UTF-16 LE/BE、GBK/CP936
pub fn decode_text_smart(bytes: &[u8]) -> (String, &'static str) {
    if let Some(stripped) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF])
        && let Ok(text) = std::str::from_utf8(stripped)
    {
        return (text.to_string(), "utf-8-bom");
    }
    if let Some(stripped) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = stripped
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        return (String::from_utf16_lossy(&units), "utf-16le");
    }
    if let Some(stripped) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = stripped
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_be_bytes(*pair))
            .collect();
        return (String::from_utf16_lossy(&units), "utf-16be");
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return (text.to_string(), "utf-8");
    }
    (crate::archive::gbk::decode_gbk(bytes), "gbk")
}

/// 确保字幕文件为 UTF-8（GBK / UTF-16 自动落同目录临时 UTF-8 文件，析构即删）
fn ensure_utf8_subtitle(
    subtitle_path: &str,
    log: LogFn<'_>,
) -> Result<(String, Option<ScratchFile>), EngineError> {
    let raw = std::fs::read(subtitle_path)
        .map_err(|io_err| EngineError::Message(format!("读取字幕文件失败: {io_err}")))?;
    let (decoded, encoding) = decode_text_smart(&raw);
    if encoding == "utf-8" {
        return Ok((subtitle_path.to_string(), None));
    }
    let ext = gopath::ext(subtitle_path).trim_start_matches('.');
    let safe_ext = if ext.is_empty() { "srt" } else { ext };
    let scratch = ScratchFile::beside(subtitle_path, safe_ext);
    std::fs::write(scratch.path(), decoded.as_bytes())
        .map_err(|io_err| EngineError::Message(format!("写入 UTF-8 临时字幕失败: {io_err}")))?;
    log(format!("检测到 {encoding} 编码字幕，已自动转为 UTF-8 防乱码"));
    let path = scratch.path().to_string();
    Ok((path, Some(scratch)))
}

/// 尝试自动匹配同目录同名外挂字幕（`.srt` / `.ass` / `.vtt`）
pub fn find_companion_subtitle(video_path: &str) -> Option<String> {
    let path = Path::new(video_path);
    let stem = path.file_stem()?;
    let parent = path.parent()?;
    for ext in ["srt", "ass", "vtt", "ssa"] {
        let mut name = stem.to_os_string();
        name.push(".");
        name.push(ext);
        let candidate = parent.join(name);
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

pub fn subtitle_video(
    runner: &ToolRunner,
    input: &str,
    subtitle_path: Option<&str>,
    internal_track: Option<usize>,
    output: &str,
    mode: SubtitleMode,
    log: LogFn<'_>,
) -> Result<MediaActionReport, EngineError> {
    let info = probe::probe(runner, input)?;
    if info.video.is_none() {
        return Err(EngineError::Message("输入文件没有视频流".to_string()));
    }
    let mut args = plain_args();
    // 保持临时 UTF-8 字幕文件存活至转码完成
    let mut _utf8_guard: Option<ScratchFile> = None;
    match mode {
        SubtitleMode::Soft => {
            let Some(raw_sub) = subtitle_path else {
                return Err(EngineError::Message("软封装模式需要提供外挂字幕文件".to_string()));
            };
            let (utf8_sub, guard) = ensure_utf8_subtitle(raw_sub, log)?;
            _utf8_guard = guard;
            let ext = container_ext_of(output);
            let sub_codec = match ext {
                "mp4" | "mov" | "m4v" => "mov_text",
                "webm" => "webvtt",
                _ => "copy",
            };
            args.extend([
                "-i".to_string(),
                input.to_string(),
                "-i".to_string(),
                utf8_sub,
                "-map".to_string(),
                "0".to_string(),
                "-map".to_string(),
                "1:0".to_string(),
                "-c:v".to_string(),
                "copy".to_string(),
                "-c:a".to_string(),
                "copy".to_string(),
                "-c:s".to_string(),
                sub_codec.to_string(),
            ]);
            log(format!("软封装字幕轨（编码 {sub_codec}，音视频零重编）"));
        }
        SubtitleMode::Burn => {
            let vf = if let Some(raw_sub) = subtitle_path {
                let (utf8_sub, guard) = ensure_utf8_subtitle(raw_sub, log)?;
                _utf8_guard = guard;
                let escaped = escape_ffmpeg_filter_path(&utf8_sub);
                log("硬烧录外挂字幕到画面".to_string());
                format!("subtitles='{escaped}'")
            } else if let Some(track_idx) = internal_track {
                let escaped = escape_ffmpeg_filter_path(input);
                log(format!("硬烧录视频内嵌字幕轨 #{track_idx} 到画面"));
                format!("subtitles='{escaped}':si={track_idx}")
            } else {
                return Err(EngineError::Message(
                    "烧录字幕需要 --subtitle <文件> 或 --track <内嵌字幕轨序号>".to_string(),
                ));
            };
            args.extend([
                "-i".to_string(),
                input.to_string(),
                "-vf".to_string(),
                vf,
                "-c:v".to_string(),
                "libx264".to_string(),
                "-crf".to_string(),
                "22".to_string(),
                "-c:a".to_string(),
                "copy".to_string(),
            ]);
        }
    }
    let size_bytes = run_to_output(runner, &args, output, info.duration_seconds, log)?;
    Ok(MediaActionReport {
        action: "subtitle".to_string(),
        input: input.to_string(),
        output: output.to_string(),
        detail: if mode == SubtitleMode::Soft { "soft" } else { "burn" }.to_string(),
        size_bytes,
    })
}

/// 从视频抽取内嵌字幕轨，或将 `.srt / .ass / .ssa / .vtt` 字幕互相转换格式（自动修复 GBK）
pub fn extract_or_convert_subtitle(
    runner: &ToolRunner,
    input: &str,
    output: &str,
    track_index: usize,
    log: LogFn<'_>,
) -> Result<MediaActionReport, EngineError> {
    let input_ext = container_ext_of(input);
    let is_sub_file = matches!(input_ext, "srt" | "ass" | "ssa" | "vtt");
    let mut args = plain_args();
    let mut _utf8_guard: Option<ScratchFile> = None;

    if is_sub_file {
        let (utf8_sub, guard) = ensure_utf8_subtitle(input, log)?;
        _utf8_guard = guard;
        args.extend(["-i".to_string(), utf8_sub]);
        log(format!("字幕格式互转: .{input_ext} → {}", gopath::ext(output)));
    } else {
        args.extend([
            "-i".to_string(),
            input.to_string(),
            "-map".to_string(),
            format!("0:s:{track_index}"),
        ]);
        log(format!("提取内嵌字幕轨 #{track_index}"));
    }
    match container_ext_of(output) {
        "srt" => args.extend(["-c:s".to_string(), "srt".to_string()]),
        "ass" | "ssa" => args.extend(["-c:s".to_string(), "ass".to_string()]),
        "vtt" => args.extend(["-c:s".to_string(), "webvtt".to_string()]),
        _ => {}
    }
    let size_bytes = run_to_output(runner, &args, output, 0.0, log)?;
    Ok(MediaActionReport {
        action: if is_sub_file {
            "subtitle-convert"
        } else {
            "subtitle-extract"
        }
        .to_string(),
        input: input.to_string(),
        output: output.to_string(),
        detail: format!("track={track_index}"),
        size_bytes,
    })
}

fn escape_ffmpeg_filter_path(path: &str) -> String {
    path.replace('\\', "/")
        .replace(':', "\\:")
        .replace('\'', "\\'")
}

// ── 7. 无损流分离（Demux / Stream Splitter） ──

pub fn demux_streams(
    runner: &ToolRunner,
    input: &str,
    output_dir: &str,
    log: LogFn<'_>,
) -> Result<MultiOutputReport, EngineError> {
    let info = probe::probe(runner, input)?;
    if info.streams.is_empty() {
        return Err(EngineError::Message("输入文件不包含任何媒体流".to_string()));
    }
    let dir_path = if output_dir.trim().is_empty() {
        PathBuf::from(gopath::dir(input))
    } else {
        PathBuf::from(output_dir)
    };
    std::fs::create_dir_all(&dir_path)
        .map_err(|io_err| EngineError::Message(format!("创建输出目录失败: {io_err}")))?;

    let stem = Path::new(input)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("stream");

    let mut outputs = Vec::new();
    let mut video_idx = 0usize;
    let mut audio_idx = 0usize;
    let mut sub_idx = 0usize;

    for stream in &info.streams {
        if stream.attached_pic {
            continue;
        }
        let (kind_tag, ordinal, ext, map_spec, codec_flag) = match stream.kind {
            StreamKind::Video => {
                let idx = video_idx;
                video_idx += 1;
                let ext = match stream.codec_name.as_str() {
                    "vp8" | "vp9" | "av1" => "webm",
                    _ => "mp4",
                };
                ("video", idx, ext, format!("0:v:{idx}"), "-c:v")
            }
            StreamKind::Audio => {
                let idx = audio_idx;
                audio_idx += 1;
                let ext = match stream.codec_name.as_str() {
                    "mp3" => "mp3",
                    "flac" => "flac",
                    "opus" | "vorbis" => "ogg",
                    "ac3" | "eac3" => "ac3",
                    "pcm_s16le" | "pcm_s24le" | "pcm_f32le" => "wav",
                    _ => "m4a",
                };
                ("audio", idx, ext, format!("0:a:{idx}"), "-c:a")
            }
            StreamKind::Subtitle => {
                let idx = sub_idx;
                sub_idx += 1;
                let ext = match stream.codec_name.as_str() {
                    "ass" | "ssa" => "ass",
                    "webvtt" => "vtt",
                    _ => "srt",
                };
                ("subtitle", idx, ext, format!("0:s:{idx}"), "-c:s")
            }
        };
        let target = dir_path.join(format!("{stem}_{kind_tag}_{ordinal}.{ext}"));
        let target_str = target.to_string_lossy().into_owned();
        let mut args = plain_args();
        args.extend([
            "-i".to_string(),
            input.to_string(),
            "-map".to_string(),
            map_spec,
            codec_flag.to_string(),
            "copy".to_string(),
        ]);
        log(format!("无损分离流: {kind_tag} #{ordinal} ({}) → {}", stream.codec_name, target_str));
        run_to_output(runner, &args, &target_str, info.duration_seconds, log)?;
        outputs.push(target_str);
    }

    let count = outputs.len();
    Ok(MultiOutputReport {
        action: "demux".to_string(),
        input: input.to_string(),
        output_dir: dir_path.to_string_lossy().into_owned(),
        outputs,
        count,
    })
}

// ── 8. 视频/音频分割（Split / Divide：按段数 / 时长 / 目标大小） ──

#[derive(Debug, Clone, Copy)]
pub enum SplitSpec {
    ByCount(usize),
    ByDurationSeconds(f64),
    BySizeBytes(i64),
}

pub fn split_media(
    runner: &ToolRunner,
    input: &str,
    output_dir: &str,
    spec: SplitSpec,
    copy_mode: bool,
    log: LogFn<'_>,
) -> Result<MultiOutputReport, EngineError> {
    let info = probe::probe(runner, input)?;
    let duration = info.duration_seconds;
    if duration <= 0.0 {
        return Err(EngineError::Message("无法获取媒体时长，不能分割".to_string()));
    }
    let chunk_duration = match spec {
        SplitSpec::ByCount(count) => {
            if count < 2 {
                return Err(EngineError::Message("--count 至少为 2 段".to_string()));
            }
            duration / (count as f64)
        }
        SplitSpec::ByDurationSeconds(sec) => {
            if sec <= 0.0 {
                return Err(EngineError::Message("--duration 必须大于 0 秒".to_string()));
            }
            sec
        }
        SplitSpec::BySizeBytes(bytes) => {
            if bytes <= 0 {
                return Err(EngineError::Message("--size 必须大于 0".to_string()));
            }
            if info.size_bytes <= bytes {
                return Err(EngineError::Message(
                    "源文件体积已不超过目标分片大小，无需分割".to_string(),
                ));
            }
            let parts = ((info.size_bytes as f64) / (bytes as f64)).ceil().max(2.0);
            duration / parts
        }
    };

    let dir_path = if output_dir.trim().is_empty() {
        PathBuf::from(gopath::dir(input))
    } else {
        PathBuf::from(output_dir)
    };
    std::fs::create_dir_all(&dir_path)
        .map_err(|io_err| EngineError::Message(format!("创建输出目录失败: {io_err}")))?;

    let stem = Path::new(input)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("part");
    let ext = gopath::ext(input);
    let ext_dot = if ext.is_empty() { ".mp4" } else { ext };

    let mut outputs = Vec::new();
    let mut start = 0.0_f64;
    let mut part_index = 1usize;
    while start + 0.05 < duration {
        let end = (start + chunk_duration).min(duration);
        let out_path = dir_path.join(format!("{stem}_part{part_index:03}{ext_dot}"));
        let out_str = out_path.to_string_lossy().into_owned();
        let mut args = plain_args();
        args.extend([
            "-ss".to_string(),
            format!("{start:.3}"),
            "-to".to_string(),
            format!("{end:.3}"),
            "-i".to_string(),
            input.to_string(),
        ]);
        if copy_mode {
            args.extend([
                "-c".to_string(),
                "copy".to_string(),
                "-avoid_negative_ts".to_string(),
                "make_zero".to_string(),
            ]);
        }
        log(format!("分割第 {part_index} 段 [{start:.1}s - {end:.1}s]"));
        run_to_output(runner, &args, &out_str, (end - start).max(0.1), log)?;
        outputs.push(out_str);
        start = end;
        part_index += 1;
    }

    let count = outputs.len();
    Ok(MultiOutputReport {
        action: "split".to_string(),
        input: input.to_string(),
        output_dir: dir_path.to_string_lossy().into_owned(),
        outputs,
        count,
    })
}

// ── 9. 视频混流 / 消音 / 配乐（Mux / BGM） ──

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MuxMode {
    Mute,
    Replace,
    MixBgm,
}

#[allow(clippy::too_many_arguments)]
pub fn mux_video(
    runner: &ToolRunner,
    input: &str,
    audio_path: Option<&str>,
    output: &str,
    mode: MuxMode,
    original_volume: f64,
    bgm_volume: f64,
    log: LogFn<'_>,
) -> Result<MediaActionReport, EngineError> {
    let info = probe::probe(runner, input)?;
    if info.video.is_none() {
        return Err(EngineError::Message("输入文件没有视频流".to_string()));
    }
    let mut args = plain_args();
    match mode {
        MuxMode::Mute => {
            args.extend([
                "-i".to_string(),
                input.to_string(),
                "-map".to_string(),
                "0:v:0".to_string(),
                "-an".to_string(),
                "-c:v".to_string(),
                "copy".to_string(),
            ]);
            log("无损移除视频音轨（静音）".to_string());
        }
        MuxMode::Replace => {
            let Some(audio) = audio_path else {
                return Err(EngineError::Message("替换音轨需要 --audio <音频路径>".to_string()));
            };
            args.extend([
                "-i".to_string(),
                input.to_string(),
                "-i".to_string(),
                audio.to_string(),
                "-map".to_string(),
                "0:v:0".to_string(),
                "-map".to_string(),
                "1:a:0".to_string(),
                "-c:v".to_string(),
                "copy".to_string(),
                "-c:a".to_string(),
                "aac".to_string(),
                "-shortest".to_string(),
            ]);
            log("无损替换视频音轨".to_string());
        }
        MuxMode::MixBgm => {
            let Some(audio) = audio_path else {
                return Err(EngineError::Message("叠加配乐需要 --audio <背景音乐路径>".to_string()));
            };
            let v0 = original_volume.clamp(0.0, 3.0);
            let v1 = bgm_volume.clamp(0.0, 3.0);
            let fc = format!(
                "[0:a]volume={v0:.2}[a0];[1:a]volume={v1:.2}[a1];[a0][a1]amix=inputs=2:duration=first:dropout_transition=2[aout]"
            );
            args.extend([
                "-i".to_string(),
                input.to_string(),
                "-stream_loop".to_string(),
                "-1".to_string(),
                "-i".to_string(),
                audio.to_string(),
                "-filter_complex".to_string(),
                fc,
                "-map".to_string(),
                "0:v:0".to_string(),
                "-map".to_string(),
                "[aout]".to_string(),
                "-c:v".to_string(),
                "copy".to_string(),
                "-c:a".to_string(),
                "aac".to_string(),
                "-shortest".to_string(),
            ]);
            log(format!("混入背景音乐（原声 {v0:.0}% / BGM {v1:.0}%）", v0 = v0 * 100.0, v1 = v1 * 100.0));
        }
    }
    let size_bytes = run_to_output(runner, &args, output, info.duration_seconds, log)?;
    let mode_str = match mode {
        MuxMode::Mute => "mute",
        MuxMode::Replace => "replace",
        MuxMode::MixBgm => "bgm",
    };
    Ok(MediaActionReport {
        action: "mux".to_string(),
        input: input.to_string(),
        output: output.to_string(),
        detail: mode_str.to_string(),
        size_bytes,
    })
}

// ── 10. 视频特效滤镜（倒放 / 防抖 / 画幅黑边填充 / 淡入淡出 / 去隔行 / 降噪 / 调色） ──

#[derive(Debug, Clone, Default)]
pub struct VideoFilterOptions {
    pub reverse: bool,
    pub deinterlace: bool,
    pub denoise: bool,
    pub grayscale: bool,
    /// 视频防抖（优先 vidstab 双遍，不可用时自动回退 deshake）
    pub stabilize: bool,
    /// 画幅填充规格（如 `16:9` / `9:16` / `4:3` / `1:1` / `1920x1080` / `9:16:white`）
    pub pad_spec: Option<String>,
    pub fade_in: f64,
    pub fade_out: f64,
    /// -1.0..=1.0
    pub brightness: f64,
    /// 0.0..=2.0 (默认 1.0)
    pub contrast: Option<f64>,
    /// 0.0..=3.0 (默认 1.0)
    pub saturation: Option<f64>,
}

impl VideoFilterOptions {
    pub fn is_noop(&self) -> bool {
        !self.reverse
            && !self.deinterlace
            && !self.denoise
            && !self.grayscale
            && !self.stabilize
            && self.pad_spec.as_deref().is_none_or(|s| s.trim().is_empty())
            && self.fade_in <= 0.0
            && self.fade_out <= 0.0
            && self.brightness.abs() < 1e-4
            && self.contrast.is_none()
            && self.saturation.is_none()
    }
}

/// 探测 FFmpeg 是否编入了指定滤镜（例如 `vidstabdetect`）
fn ffmpeg_has_filter(runner: &ToolRunner, filter_name: &str) -> bool {
    let args = vec!["-hide_banner".to_string(), "-filters".to_string()];
    let Ok(run) = runner.run(Tool::Ffmpeg, &args) else {
        return false;
    };
    run.exit_code == 0 && run.stdout_text().contains(filter_name)
}

/// 解析 `--pad` 画幅填充规格：`16:9` / `9:16` / `4:3` / `1:1` / `21:9` 或 `WxH`，末尾可选 `:color`
pub fn parse_pad_spec(spec: &str, src_w: i64, src_h: i64) -> Result<(i64, i64, String), EngineError> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err(EngineError::Message("--pad 不能为空".to_string()));
    }
    let parts: Vec<&str> = trimmed.split(':').collect();
    let (base_w, base_h) = (src_w.max(2), src_h.max(2));
    // WxH[:color]
    if let Some((w_txt, h_txt)) = parts[0].split_once('x').or_else(|| parts[0].split_once('X')) {
        let w = w_txt
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|val| *val >= 16)
            .ok_or_else(|| EngineError::Message(format!("--pad 宽度非法: {trimmed}")))?;
        let h = h_txt
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|val| *val >= 16)
            .ok_or_else(|| EngineError::Message(format!("--pad 高度非法: {trimmed}")))?;
        let color = parts
            .get(1)
            .copied()
            .filter(|c| !c.trim().is_empty())
            .unwrap_or("black")
            .trim()
            .to_string();
        return Ok((w + (w % 2), h + (h % 2), color));
    }
    // A:B[:color]
    if parts.len() >= 2
        && let (Ok(num), Ok(den)) = (parts[0].trim().parse::<f64>(), parts[1].trim().parse::<f64>())
        && num > 0.0
        && den > 0.0
    {
        let target_ratio = num / den;
        let current_ratio = (base_w as f64) / (base_h as f64);
        let (out_w, out_h) = if current_ratio < target_ratio {
            let w = ((base_h as f64) * target_ratio).ceil() as i64;
            (w + (w % 2), base_h + (base_h % 2))
        } else {
            let h = ((base_w as f64) / target_ratio).ceil() as i64;
            (base_w + (base_w % 2), h + (h % 2))
        };
        let color = parts
            .get(2)
            .copied()
            .filter(|c| !c.trim().is_empty())
            .unwrap_or("black")
            .trim()
            .to_string();
        return Ok((out_w.max(2), out_h.max(2), color));
    }
    Err(EngineError::Message(format!(
        "--pad 需 16:9 / 9:16 / 4:3 / 1:1 或 WxH（可加 :颜色），收到: {trimmed}"
    )))
}

pub fn filter_video(
    runner: &ToolRunner,
    input: &str,
    output: &str,
    opts: &VideoFilterOptions,
    log: LogFn<'_>,
) -> Result<MediaActionReport, EngineError> {
    if opts.is_noop() {
        return Err(EngineError::Message(
            "至少指定一项视频滤镜（--reverse / --deinterlace / --denoise / --grayscale / --stabilize / --pad / --fade-in / --fade-out / --brightness / --contrast / --saturation）"
                .to_string(),
        ));
    }
    let info = probe::probe(runner, input)?;
    let Some(video) = &info.video else {
        return Err(EngineError::Message("输入文件没有视频流".to_string()));
    };
    let mut v_filters: Vec<String> = Vec::new();
    let mut a_filters: Vec<String> = Vec::new();
    let mut _trf_guard: Option<ScratchFile> = None;

    if opts.deinterlace {
        v_filters.push("yadif".to_string());
    }
    if opts.stabilize {
        if ffmpeg_has_filter(runner, "vidstabdetect") && ffmpeg_has_filter(runner, "vidstabtransform") {
            let trf = ScratchFile::beside(output, "trf");
            let escaped_trf = escape_ffmpeg_filter_path(trf.path());
            log("防抖第 1 遍：分析画面抖动轨迹（vidstabdetect）".to_string());
            let mut detect_args = plain_args();
            detect_args.extend([
                "-i".to_string(),
                input.to_string(),
                "-vf".to_string(),
                format!("vidstabdetect=shakiness=5:accuracy=15:result='{escaped_trf}'"),
                "-f".to_string(),
                "null".to_string(),
                "-".to_string(),
            ]);
            let run = runner
                .run(Tool::Ffmpeg, &detect_args)
                .map_err(super::toolprocess::tool_error)?;
            if run.exit_code == 0 {
                v_filters.push(format!(
                    "vidstabtransform=input='{escaped_trf}':smoothing=10:zoom=0:optzoom=1"
                ));
                _trf_guard = Some(trf);
            } else {
                log("vidstabdetect 执行失败，自动回退单遍 deshake 防抖".to_string());
                v_filters.push("deshake".to_string());
            }
        } else {
            log("使用单遍 deshake 视频防抖滤镜".to_string());
            v_filters.push("deshake".to_string());
        }
    }
    if opts.denoise {
        v_filters.push("hqdn3d=4:3:6:4.5".to_string());
    }
    if let Some(pad_raw) = opts.pad_spec.as_deref().filter(|s| !s.trim().is_empty()) {
        let (pad_w, pad_h, pad_color) = parse_pad_spec(pad_raw, video.width, video.height)?;
        v_filters.push(format!(
            "scale={pad_w}:{pad_h}:force_original_aspect_ratio=decrease,pad={pad_w}:{pad_h}:(ow-iw)/2:(oh-ih)/2:color={pad_color},setsar=1"
        ));
    }
    if opts.brightness.abs() >= 1e-4 || opts.contrast.is_some() || opts.saturation.is_some() {
        let mut eq_parts = Vec::new();
        if opts.brightness.abs() >= 1e-4 {
            eq_parts.push(format!("brightness={:.2}", opts.brightness.clamp(-1.0, 1.0)));
        }
        if let Some(c) = opts.contrast {
            eq_parts.push(format!("contrast={:.2}", c.clamp(0.0, 2.0)));
        }
        if let Some(s) = opts.saturation {
            eq_parts.push(format!("saturation={:.2}", s.clamp(0.0, 3.0)));
        }
        v_filters.push(format!("eq={}", eq_parts.join(":")));
    }
    if opts.grayscale {
        v_filters.push("hue=s=0".to_string());
    }
    if opts.fade_in > 0.0 {
        v_filters.push(format!("fade=t=in:st=0:d={:.2}", opts.fade_in));
        a_filters.push(format!("afade=t=in:st=0:d={:.2}", opts.fade_in));
    }
    if opts.fade_out > 0.0 && info.duration_seconds > opts.fade_out {
        let start = (info.duration_seconds - opts.fade_out).max(0.0);
        v_filters.push(format!("fade=t=out:st={start:.2}:d={:.2}", opts.fade_out));
        a_filters.push(format!("afade=t=out:st={start:.2}:d={:.2}", opts.fade_out));
    }
    if opts.reverse {
        v_filters.push("reverse".to_string());
        a_filters.push("areverse".to_string());
    }

    let vf = v_filters.join(",");
    let mut args = plain_args();
    args.extend(["-i".to_string(), input.to_string()]);
    if !vf.is_empty() {
        args.extend(["-vf".to_string(), vf.clone()]);
    }
    args.extend([
        "-c:v".to_string(),
        "libx264".to_string(),
        "-crf".to_string(),
        "22".to_string(),
    ]);
    if info.audio.is_some() && !a_filters.is_empty() {
        args.extend([
            "-af".to_string(),
            a_filters.join(","),
            "-c:a".to_string(),
            "aac".to_string(),
        ]);
    } else if info.audio.is_some() {
        args.extend(["-c:a".to_string(), "copy".to_string()]);
    }
    log(format!("应用视频滤镜: {vf}"));
    let size_bytes = run_to_output(runner, &args, output, info.duration_seconds, log)?;
    Ok(MediaActionReport {
        action: "filter".to_string(),
        input: input.to_string(),
        output: output.to_string(),
        detail: vf,
        size_bytes,
    })
}

// ── 10b. 在任意时间点插入静态图片画面卡（支持自定义停留秒数） ──

pub fn insert_image_at(
    runner: &ToolRunner,
    input: &str,
    image_path: &str,
    output: &str,
    at_sec: f64,
    duration_sec: f64,
    log: LogFn<'_>,
) -> Result<MediaActionReport, EngineError> {
    let info = probe::probe(runner, input)?;
    let Some(video) = &info.video else {
        return Err(EngineError::Message("输入文件没有视频流".to_string()));
    };
    let card_dur = duration_sec.clamp(0.05, 600.0);
    let fps = if video.framerate > 0.0 {
        video.framerate
    } else {
        30.0
    };
    let even_w = (video.width + (video.width % 2)).max(2);
    let even_h = (video.height + (video.height % 2)).max(2);
    let total_dur = info.duration_seconds.max(0.0);
    let has_audio = info.audio.is_some();

    let mut args = plain_args();
    args.extend([
        "-i".to_string(),
        input.to_string(),
        "-loop".to_string(),
        "1".to_string(),
        "-t".to_string(),
        format!("{card_dur:.3}"),
        "-i".to_string(),
        image_path.to_string(),
    ]);

    let card_v = format!(
        "[1:v]scale={even_w}:{even_h}:force_original_aspect_ratio=decrease,pad={even_w}:{even_h}:(ow-iw)/2:(oh-ih)/2:color=black,setsar=1,fps={fps:.3},format=yuv420p[cardv]"
    );
    let norm_main = format!(
        "scale={even_w}:{even_h},setsar=1,fps={fps:.3},format=yuv420p,setpts=PTS-STARTPTS"
    );

    let filter_complex = if at_sec <= 0.01 {
        if has_audio {
            format!(
                "{card_v};[0:v]{norm_main}[v0];anullsrc=r=44100:cl=stereo,atrim=duration={card_dur:.3},asetpts=PTS-STARTPTS[carda];[0:a]aformat=sample_fmts=fltp:sample_rates=44100:channel_layouts=stereo,asetpts=PTS-STARTPTS[a0];[cardv][carda][v0][a0]concat=n=2:v=1:a=1[vout][aout]"
            )
        } else {
            format!("{card_v};[0:v]{norm_main}[v0];[cardv][v0]concat=n=2:v=1:a=0[vout]")
        }
    } else if total_dur > 0.0 && at_sec >= total_dur - 0.05 {
        if has_audio {
            format!(
                "{card_v};[0:v]{norm_main}[v0];anullsrc=r=44100:cl=stereo,atrim=duration={card_dur:.3},asetpts=PTS-STARTPTS[carda];[0:a]aformat=sample_fmts=fltp:sample_rates=44100:channel_layouts=stereo,asetpts=PTS-STARTPTS[a0];[v0][a0][cardv][carda]concat=n=2:v=1:a=1[vout][aout]"
            )
        } else {
            format!("{card_v};[0:v]{norm_main}[v0];[v0][cardv]concat=n=2:v=1:a=0[vout]")
        }
    } else if has_audio {
        format!(
            "{card_v};[0:v]trim=0:{at_sec:.3},{norm_main}[vpre];[0:v]trim=start={at_sec:.3},{norm_main}[vpost];[0:a]atrim=0:{at_sec:.3},aformat=sample_fmts=fltp:sample_rates=44100:channel_layouts=stereo,asetpts=PTS-STARTPTS[apre];anullsrc=r=44100:cl=stereo,atrim=duration={card_dur:.3},asetpts=PTS-STARTPTS[carda];[0:a]atrim=start={at_sec:.3},aformat=sample_fmts=fltp:sample_rates=44100:channel_layouts=stereo,asetpts=PTS-STARTPTS[apost];[vpre][apre][cardv][carda][vpost][apost]concat=n=3:v=1:a=1[vout][aout]"
        )
    } else {
        format!(
            "{card_v};[0:v]trim=0:{at_sec:.3},{norm_main}[vpre];[0:v]trim=start={at_sec:.3},{norm_main}[vpost];[vpre][cardv][vpost]concat=n=3:v=1:a=0[vout]"
        )
    };

    args.extend([
        "-filter_complex".to_string(),
        filter_complex,
        "-map".to_string(),
        "[vout]".to_string(),
    ]);
    if has_audio {
        args.extend(["-map".to_string(), "[aout]".to_string()]);
    }
    args.extend([
        "-c:v".to_string(),
        "libx264".to_string(),
        "-crf".to_string(),
        "22".to_string(),
    ]);
    if has_audio {
        args.extend(["-c:a".to_string(), "aac".to_string(), "-b:a".to_string(), "192k".to_string()]);
    }
    log(format!("在 {at_sec:.2}s 处插入静态画面（持续 {card_dur:.2}s）"));
    let size_bytes = run_to_output(runner, &args, output, total_dur + card_dur, log)?;
    Ok(MediaActionReport {
        action: "insert-frame".to_string(),
        input: input.to_string(),
        output: output.to_string(),
        detail: format!("at={at_sec:.2}s duration={card_dur:.2}s"),
        size_bytes,
    })
}

// ── 10c. 视频/音频元数据标签编辑与清除（无损直拷 -c copy） ──

#[derive(Debug, Clone, Default)]
pub struct MetadataOptions {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub year: Option<String>,
    pub genre: Option<String>,
    pub comment: Option<String>,
    pub track: Option<String>,
    pub encoder: Option<String>,
    pub strip_all: bool,
}

impl MetadataOptions {
    pub fn is_noop(&self) -> bool {
        !self.strip_all
            && self.title.is_none()
            && self.artist.is_none()
            && self.album.is_none()
            && self.year.is_none()
            && self.genre.is_none()
            && self.comment.is_none()
            && self.track.is_none()
            && self.encoder.is_none()
    }
}

/// 写入或清除容器的「编码工具」标签。
///
/// FFmpeg `avformat_write_header` 在未加 `-fflags +bitexact` 时会无条件把 `encoder` 覆写成
/// `LavfXX.X.XXX`，加了 `+bitexact` 又会删掉通用 `encoder` 键；因此必须配 `-fflags +bitexact`
/// 并写入目标容器的原生软件标签键（MP3=`TSSE`、MP4/M4A=`encoding_tool`、WAV/AVI=`ISFT`、
/// FLAC/OGG/MKV 等=`encoded_by`），清空时则同时抹除所有别名键。
fn push_encoder_metadata_args(container_ext: &str, encoder: &str, args: &mut Vec<String>) {
    let trimmed = encoder.trim();
    if trimmed.is_empty() {
        for key in ["encoder", "encoded_by", "encoding_tool", "TSSE", "ISFT"] {
            args.extend(["-metadata".to_string(), format!("{key}=")]);
        }
        if matches!(container_ext, "ogg" | "opus") {
            args.extend(["-metadata:s:a:0".to_string(), "encoded_by=".to_string()]);
        }
        return;
    }
    match container_ext {
        "mp3" => {
            args.extend(["-metadata".to_string(), format!("TSSE={trimmed}")]);
        }
        "mp4" | "m4a" | "m4v" | "m4r" | "3gp" | "3g2" => {
            args.extend(["-metadata".to_string(), format!("encoding_tool={trimmed}")]);
        }
        "wav" | "avi" => {
            args.extend(["-metadata".to_string(), format!("ISFT={trimmed}")]);
        }
        "ogg" | "opus" => {
            args.extend([
                "-metadata".to_string(),
                format!("encoded_by={trimmed}"),
                "-metadata:s:a:0".to_string(),
                format!("encoded_by={trimmed}"),
            ]);
        }
        _ => {
            args.extend(["-metadata".to_string(), format!("encoded_by={trimmed}")]);
        }
    }
}

pub fn edit_metadata(
    runner: &ToolRunner,
    input: &str,
    output: &str,
    opts: &MetadataOptions,
    log: LogFn<'_>,
) -> Result<MediaActionReport, EngineError> {
    if opts.is_noop() {
        return Err(EngineError::Message(
            "至少指定一项元数据操作（--title / --artist / --album / --year / --genre / --comment / --track / --encoder / --strip-all）"
                .to_string(),
        ));
    }
    let output_ext = container_ext_of(output);
    let mut args = plain_args();
    args.extend([
        "-i".to_string(),
        input.to_string(),
        "-map".to_string(),
        "0".to_string(),
        "-c".to_string(),
        "copy".to_string(),
    ]);
    if opts.strip_all {
        args.extend(["-map_metadata".to_string(), "-1".to_string()]);
    }
    if opts.strip_all || opts.encoder.is_some() {
        args.extend(["-fflags".to_string(), "+bitexact".to_string()]);
    }
    let pairs: [(&str, Option<&String>); 7] = [
        ("title", opts.title.as_ref()),
        ("artist", opts.artist.as_ref()),
        ("album", opts.album.as_ref()),
        ("date", opts.year.as_ref()),
        ("genre", opts.genre.as_ref()),
        ("comment", opts.comment.as_ref()),
        ("track", opts.track.as_ref()),
    ];
    let mut written = Vec::new();
    for (key, value) in pairs {
        if let Some(val) = value {
            args.extend(["-metadata".to_string(), format!("{key}={val}")]);
            written.push(key);
        }
    }
    if let Some(encoder) = opts.encoder.as_ref() {
        push_encoder_metadata_args(output_ext, encoder, &mut args);
        written.push("encoder");
    }
    if output_ext == "mp3" {
        args.extend(["-id3v2_version".to_string(), "3".to_string()]);
    }
    let detail = if opts.strip_all && written.is_empty() {
        "strip-all".to_string()
    } else if opts.strip_all {
        format!("strip+set({})", written.join(","))
    } else {
        format!("set({})", written.join(","))
    };
    log(format!("无损更新媒体元数据（{detail}）"));
    let size_bytes = run_to_output(runner, &args, output, 0.0, log)?;
    Ok(MediaActionReport {
        action: "metadata".to_string(),
        input: input.to_string(),
        output: output.to_string(),
        detail,
        size_bytes,
    })
}

// ── 11. 音频合并（支持段间静音）、混音、特效滤镜 ──

/// 多音频首尾合并，可选每段之间插入 `gap_sec` 秒静音（对标格式工厂 `CAudioJoinerConverter`）
pub fn merge_audio(
    runner: &ToolRunner,
    inputs: &[String],
    output: &str,
    gap_sec: f64,
    log: LogFn<'_>,
) -> Result<MediaActionReport, EngineError> {
    if inputs.len() < 2 {
        return Err(EngineError::Message("音频合并至少需要 2 个输入文件".to_string()));
    }
    let mut total_duration = 0.0_f64;
    for path in inputs {
        if let Ok(info) = probe::probe(runner, path) {
            total_duration += info.duration_seconds;
        }
    }
    let has_gap = gap_sec > 0.0;
    if has_gap && inputs.len() > 1 {
        total_duration += gap_sec * ((inputs.len() - 1) as f64);
    }
    let mut args = plain_args();
    for path in inputs {
        args.extend(["-i".to_string(), path.clone()]);
    }

    let mut fc_parts: Vec<String> = Vec::new();
    let mut concat_refs: Vec<String> = Vec::new();
    for idx in 0..inputs.len() {
        fc_parts.push(format!(
            "[{idx}:a]aformat=sample_fmts=fltp:sample_rates=44100:channel_layouts=stereo[a{idx}]"
        ));
        concat_refs.push(format!("[a{idx}]"));
        if has_gap && idx + 1 < inputs.len() {
            fc_parts.push(format!(
                "anullsrc=r=44100:cl=stereo,atrim=duration={gap_sec:.3}[gap{idx}]"
            ));
            concat_refs.push(format!("[gap{idx}]"));
        }
    }
    let segment_count = concat_refs.len();
    fc_parts.push(format!(
        "{}concat=n={segment_count}:v=0:a=1[aout]",
        concat_refs.concat()
    ));
    let fc = fc_parts.join(";");

    args.extend([
        "-filter_complex".to_string(),
        fc,
        "-map".to_string(),
        "[aout]".to_string(),
    ]);
    push_audio_container_args(output, &mut args);
    log(format!(
        "合并 {} 个音频文件{}",
        inputs.len(),
        if has_gap { format!("（段间静音 {gap_sec:.1}s）") } else { String::new() }
    ));
    let size_bytes = run_to_output(runner, &args, output, total_duration.max(1.0), log)?;
    Ok(MediaActionReport {
        action: "audio-merge".to_string(),
        input: inputs[0].clone(),
        output: output.to_string(),
        detail: format!("count={} gap={gap_sec:.1}s", inputs.len()),
        size_bytes,
    })
}

/// 多轨音频混音（`amix`）
pub fn mix_audio(
    runner: &ToolRunner,
    inputs: &[String],
    output: &str,
    duration_mode: &str,
    log: LogFn<'_>,
) -> Result<MediaActionReport, EngineError> {
    if inputs.len() < 2 {
        return Err(EngineError::Message("多轨混音至少需要 2 个音频文件".to_string()));
    }
    let mode = match duration_mode.trim().to_ascii_lowercase().as_str() {
        "shortest" => "shortest",
        "first" => "first",
        _ => "longest",
    };
    let mut probed_durations: Vec<f64> = Vec::with_capacity(inputs.len());
    for path in inputs {
        if let Ok(info) = probe::probe(runner, path)
            && info.duration_seconds.is_finite()
            && info.duration_seconds > 0.0
        {
            probed_durations.push(info.duration_seconds);
        }
    }
    let expected_duration = match mode {
        "first" => probed_durations.first().copied().unwrap_or(0.0),
        "shortest" => probed_durations
            .iter()
            .copied()
            .fold(f64::INFINITY, f64::min),
        _ => probed_durations.iter().copied().fold(0.0_f64, f64::max),
    };
    let expected_duration = if expected_duration.is_finite() && expected_duration > 0.0 {
        expected_duration
    } else {
        1.0
    };
    let mut args = plain_args();
    let mut refs = String::new();
    for (idx, path) in inputs.iter().enumerate() {
        args.extend(["-i".to_string(), path.clone()]);
        refs.push_str(&format!("[{idx}:a]"));
    }
    let fc = format!("{refs}amix=inputs={}:duration={mode}:dropout_transition=2[aout]", inputs.len());
    args.extend([
        "-filter_complex".to_string(),
        fc,
        "-map".to_string(),
        "[aout]".to_string(),
    ]);
    push_audio_container_args(output, &mut args);
    log(format!("混音 {} 条音轨（时长模式 {mode}）", inputs.len()));
    let size_bytes = run_to_output(runner, &args, output, expected_duration, log)?;
    Ok(MediaActionReport {
        action: "audio-mix".to_string(),
        input: inputs[0].clone(),
        output: output.to_string(),
        detail: format!("inputs={} duration={mode}", inputs.len()),
        size_bytes,
    })
}

/// 音频特效滤镜选项
#[derive(Debug, Clone, Default)]
pub struct AudioFilterOptions {
    /// 音量增益 dB（如 +6 / -6）
    pub volume_db: Option<f64>,
    /// EBU R128 响度归一化
    pub loudnorm: bool,
    /// 人声降噪（`highpass=200,lowpass=3000,afftdn`）
    pub denoise: bool,
    /// 淡入秒数
    pub fade_in: f64,
    /// 淡出秒数
    pub fade_out: f64,
    /// 变速倍率（0.25..=4.0）
    pub speed: Option<f64>,
    /// 音频倒放
    pub reverse: bool,
    /// 回声特效
    pub echo: bool,
    /// 前置音频延迟毫秒数（`adelay=N:all=1`）
    pub delay_ms: i64,
}

impl AudioFilterOptions {
    pub fn is_noop(&self) -> bool {
        self.volume_db.is_none()
            && !self.loudnorm
            && !self.denoise
            && self.fade_in <= 0.0
            && self.fade_out <= 0.0
            && self.speed.is_none()
            && !self.reverse
            && !self.echo
            && self.delay_ms <= 0
    }
}

pub fn filter_audio(
    runner: &ToolRunner,
    input: &str,
    output: &str,
    opts: &AudioFilterOptions,
    log: LogFn<'_>,
) -> Result<MediaActionReport, EngineError> {
    if opts.is_noop() {
        return Err(EngineError::Message(
            "至少指定一项音频特效（--volume-db / --loudnorm / --denoise / --fade-in / --fade-out / --speed / --reverse / --echo / --delay-ms）"
                .to_string(),
        ));
    }
    let info = probe::probe(runner, input)?;
    if info.audio.is_none() {
        return Err(EngineError::Message("输入文件没有音频流".to_string()));
    }
    let mut filters: Vec<String> = Vec::new();
    if opts.delay_ms > 0 {
        filters.push(format!("adelay={}:all=1", opts.delay_ms.min(600_000)));
    }
    if opts.denoise {
        filters.push("highpass=f=200".to_string());
        filters.push("lowpass=f=3000".to_string());
        filters.push("afftdn".to_string());
    }
    if let Some(db) = opts.volume_db {
        filters.push(format!("volume={:.1}dB", db.clamp(-40.0, 40.0)));
    }
    if opts.loudnorm {
        filters.push("loudnorm=I=-16:TP=-1.5:LRA=11".to_string());
    }
    if let Some(factor) = opts.speed {
        push_atempo_chain(factor.clamp(0.25, 4.0), &mut filters);
    }
    if opts.echo {
        filters.push("aecho=0.8:0.9:1000:0.3".to_string());
    }
    if opts.fade_in > 0.0 {
        filters.push(format!("afade=t=in:st=0:d={:.2}", opts.fade_in));
    }
    if opts.fade_out > 0.0 && info.duration_seconds > opts.fade_out {
        let start = (info.duration_seconds - opts.fade_out).max(0.0);
        filters.push(format!("afade=t=out:st={start:.2}:d={:.2}", opts.fade_out));
    }
    if opts.reverse {
        filters.push("areverse".to_string());
    }

    let af = filters.join(",");
    let mut args = plain_args();
    args.extend([
        "-i".to_string(),
        input.to_string(),
        "-vn".to_string(),
        "-af".to_string(),
        af.clone(),
    ]);
    push_audio_container_args(output, &mut args);
    log(format!("应用音频滤镜: {af}"));
    let size_bytes = run_to_output(runner, &args, output, info.duration_seconds, log)?;
    Ok(MediaActionReport {
        action: "audio-filter".to_string(),
        input: input.to_string(),
        output: output.to_string(),
        detail: af,
        size_bytes,
    })
}

/// 将任意 (0.25..=4.0) 变速倍率拆成 FFmpeg `atempo` 合法级联（单级范围 0.5..=2.0）
fn push_atempo_chain(mut factor: f64, filters: &mut Vec<String>) {
    while factor < 0.5 {
        filters.push("atempo=0.5".to_string());
        factor /= 0.5;
    }
    while factor > 2.0 {
        filters.push("atempo=2.0".to_string());
        factor /= 2.0;
    }
    filters.push(format!("atempo={factor:.4}"));
}

/// 根据音频输出扩展名追加最合适的容器/编码参数
fn push_audio_container_args(output: &str, args: &mut Vec<String>) {
    match container_ext_of(output) {
        "mp3" => args.extend(["-c:a".to_string(), "libmp3lame".to_string(), "-b:a".to_string(), "192k".to_string()]),
        "m4r" => args.extend(["-c:a".to_string(), "aac".to_string(), "-b:a".to_string(), "192k".to_string(), "-f".to_string(), "ipod".to_string()]),
        "m4a" | "aac" => args.extend(["-c:a".to_string(), "aac".to_string(), "-b:a".to_string(), "192k".to_string()]),
        "flac" => args.extend(["-c:a".to_string(), "flac".to_string()]),
        "wav" => args.extend(["-c:a".to_string(), "pcm_s16le".to_string()]),
        "ogg" | "opus" => args.extend(["-c:a".to_string(), "libopus".to_string(), "-b:a".to_string(), "128k".to_string()]),
        "ac3" => args.extend(["-c:a".to_string(), "ac3".to_string(), "-b:a".to_string(), "192k".to_string()]),
        "wma" => args.extend(["-c:a".to_string(), "wmav2".to_string(), "-b:a".to_string(), "192k".to_string()]),
        "mp2" => args.extend(["-c:a".to_string(), "mp2".to_string(), "-b:a".to_string(), "192k".to_string()]),
        "wv" => args.extend(["-c:a".to_string(), "wavpack".to_string()]),
        "aiff" | "aif" => args.extend(["-c:a".to_string(), "pcm_s16be".to_string(), "-f".to_string(), "aiff".to_string()]),
        "caf" => args.extend(["-c:a".to_string(), "pcm_s16le".to_string(), "-f".to_string(), "caf".to_string()]),
        "dts" => args.extend(["-c:a".to_string(), "dca".to_string(), "-strict".to_string(), "-2".to_string(), "-b:a".to_string(), "768k".to_string(), "-f".to_string(), "dts".to_string()]),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silk_v3_magic_detection_handles_standard_and_wechat_header() {
        let dir = std::env::temp_dir().join(format!("zpack-silk-magic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建目录");

        let standard = dir.join("std.silk");
        std::fs::write(&standard, b"#!SILK_V3\x00\x01\x02").expect("写标准头");
        assert!(is_silk_v3_file(&standard.to_string_lossy()));

        let wechat = dir.join("wx.amr");
        std::fs::write(&wechat, b"\x02#!SILK_V3\x00\x01").expect("写微信头");
        assert!(is_silk_v3_file(&wechat.to_string_lossy()));

        let plain = dir.join("plain.mp3");
        std::fs::write(&plain, b"ID3\x03\x00\x00\x00\x00\x00\x00").expect("写 mp3");
        assert!(!is_silk_v3_file(&plain.to_string_lossy()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn atempo_chain_splits_extreme_factors_cleanly() {
        let mut slow = Vec::new();
        push_atempo_chain(0.25, &mut slow);
        assert_eq!(slow.len(), 2);

        let mut fast = Vec::new();
        push_atempo_chain(4.0, &mut fast);
        assert_eq!(fast.len(), 2);
    }

    #[test]
    fn decode_text_smart_repairs_gbk_and_utf16_subtitles() {
        // GBK "中文字幕"
        let gbk_bytes = [0xD6, 0xD0, 0xCE, 0xC4, 0xD7, 0xD6, 0xC4, 0xBB];
        let (text, enc) = decode_text_smart(&gbk_bytes);
        assert_eq!(enc, "gbk");
        assert_eq!(text, "中文字幕");

        // UTF-8 BOM
        let mut bom = vec![0xEF, 0xBB, 0xBF];
        bom.extend_from_slice("你好".as_bytes());
        let (text2, enc2) = decode_text_smart(&bom);
        assert_eq!(enc2, "utf-8-bom");
        assert_eq!(text2, "你好");

        // UTF-16LE BOM
        let mut u16le = vec![0xFF, 0xFE];
        for unit in "字幕".encode_utf16() {
            u16le.extend_from_slice(&unit.to_le_bytes());
        }
        let (text3, enc3) = decode_text_smart(&u16le);
        assert_eq!(enc3, "utf-16le");
        assert_eq!(text3, "字幕");
    }

    #[test]
    fn parse_pad_spec_handles_ratios_and_dimensions() {
        assert_eq!(parse_pad_spec("16:9", 1080, 1080).unwrap(), (1920, 1080, "black".to_string()));
        assert_eq!(parse_pad_spec("9:16:white", 1080, 1080).unwrap(), (1080, 1920, "white".to_string()));
        assert_eq!(parse_pad_spec("1920x1080:#111111", 640, 480).unwrap(), (1920, 1080, "#111111".to_string()));
        assert!(parse_pad_spec("bad", 640, 480).is_err());
    }

    #[test]
    fn encoder_metadata_maps_native_keys_per_container() {
        let mut mp3_args = Vec::new();
        push_encoder_metadata_args("mp3", "zpack Studio", &mut mp3_args);
        assert_eq!(mp3_args, vec!["-metadata", "TSSE=zpack Studio"]);

        let mut m4a_args = Vec::new();
        push_encoder_metadata_args("m4a", "zpack Studio", &mut m4a_args);
        assert_eq!(m4a_args, vec!["-metadata", "encoding_tool=zpack Studio"]);

        let mut wav_args = Vec::new();
        push_encoder_metadata_args("wav", "zpack Studio", &mut wav_args);
        assert_eq!(wav_args, vec!["-metadata", "ISFT=zpack Studio"]);

        let mut flac_args = Vec::new();
        push_encoder_metadata_args("flac", "zpack Studio", &mut flac_args);
        assert_eq!(flac_args, vec!["-metadata", "encoded_by=zpack Studio"]);

        let mut clear_args = Vec::new();
        push_encoder_metadata_args("mp3", "  ", &mut clear_args);
        assert!(clear_args.contains(&"TSSE=".to_string()));
        assert!(clear_args.contains(&"encoder=".to_string()));

        let only_encoder = MetadataOptions {
            encoder: Some("MyTool".to_string()),
            ..MetadataOptions::default()
        };
        assert!(!only_encoder.is_noop());
    }
}
