//! 执行层：流计划 → ffmpeg 命令行 → 子进程 → 进度 → 清理。
//!
//! 命令是「本二进制 + 内部命令」的子进程（见 [`super::toolprocess`]）。角度在决策层是顺时针为正，
//! 到这里换算回 ffprobe 的口径：写矩阵用 `-display_rotation X`，X 与 ffprobe 报的值同号，等于「负的顺时针度数」。
//!
//! 比 Go 引擎多做对的（都量过，记在 AGENTS.md「Rust 换栈」P4）：
//! - 输出先写同目录同扩展名的临时文件，成功后改名覆盖：失败不留半成品，也不毁已有的同名文件；
//!   缺省输出与输入同名时就地压缩（Go 这里会把原片截成残片，还报成功）
//! - ffmpeg 非零退出一律报失败并删掉临时文件（Go 中途出错只记日志，照样报成功）
//! - 滤镜链先 transpose 再 scale：旋转源缩放时目标宽高落在显示坐标系上
//! - 压缩时音频真的降到 128k（Go 的决策层算了、执行层却原样拷贝，结果超目标）
//! - 立体声转 mp3 还是立体声（Go 取编码器支持表的首项当声道目标，libmp3lame 的首项是单声道）
//! - 文本字幕转到容器认的编码（Go 不兼容就丢）；hevc 在 mp4 里写 `hvc1`（QuickTime 不认 `hev1`）
//! - 内嵌封面图在直拷的路径上照拷
//!
//! 没给目标码率的全编（转格式、换码、烤入）是「质量跟随源、源码率封顶」，不是 Go 文档里写的
//! 「码率跟随源」：换了更高效的编码文件却一点不小，和 `media info` 自己的建议（转 hevc 同画质约省 45%）
//! 对不上；画面简单的内容还会白占体积。压缩命令照旧是定向码率。
//! （Go 引擎的「跟随源」从没真正生效：请求 1.47 Mbps 的 hevc 实际只编出 38 kbps。）

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::archive::EngineError;
use crate::contract::gopath;

use super::decide::{
    FallbackBitrate, Mode, audio_only_target_codec, container_compat, container_for_ext,
    subtitle_compat,
};
use super::directives::transpose_filter;
use super::ffmpegcli::Tool;
use super::model::{ExecParams, ExecResult, StreamAction};
use super::plan::COMPRESS_AUDIO_CEILING;
use super::preset::container_ext_of;
use super::probe::{ProbeResult, StreamKind, StreamProbe};
use super::toolprocess::{ToolRunner, tool_error};

/// 过了这么久还没处理完才开始报进度（秒级瞬间操作不刷日志）
const PROGRESS_DELAY: Duration = Duration::from_secs(2);

/// 百分比推进触发日志时的最小间隔（防止高速任务刷屏）
const PROGRESS_MIN_INTERVAL: Duration = Duration::from_secs(2);

/// 慢速大文件保底强制刷新间隔（即使进度涨幅不足 1% 或未知总时长，每 10 秒也必刷一次）
const PROGRESS_FORCE_INTERVAL: Duration = Duration::from_secs(10);

/// 触发常规进度刷新的最小百分比增量（百分点）
const PROGRESS_PERCENT_STEP: f64 = 1.0;

/// 进度条字符宽度（与归档 / 刻录模块保持一致）
const PROGRESS_BAR_WIDTH: usize = 30;

/// 视频编码名 → ffmpeg 的编码器（与 Go 用的 libav 缺省编码器是同一批，并补充老容器兼容编码器）
const VIDEO_ENCODERS: &[(&str, &str)] = &[
    ("h264", "libx264"),
    ("hevc", "libx265"),
    ("vp9", "libvpx-vp9"),
    ("vp8", "libvpx"),
    ("av1", "libaom-av1"),
    ("mpeg4", "mpeg4"),
    ("mpeg2video", "mpeg2video"),
    ("wmv2", "wmv2"),
    ("flv1", "flv"),
];

/// 音频编码名 → ffmpeg 的编码器
const AUDIO_ENCODERS: &[(&str, &str)] = &[
    ("aac", "aac"),
    ("mp3", "libmp3lame"),
    ("flac", "flac"),
    ("opus", "libopus"),
    ("pcm_s16le", "pcm_s16le"),
    ("pcm_s16be", "pcm_s16be"),
    ("ac3", "ac3"),
    ("wmav2", "wmav2"),
    ("mp2", "mp2"),
    ("amr_nb", "libopencore_amrnb"),
    ("wavpack", "wavpack"),
    ("dts", "dca"),
];

/// 字幕编码名 → ffmpeg 的编码器
const SUBTITLE_ENCODERS: &[(&str, &str)] = &[("mov_text", "mov_text"), ("webvtt", "webvtt")];

/// 文本类字幕（可互转——区别于 pgssub / dvdsub 这类位图字幕，那种只能丢）
const TEXT_SUBTITLE_CODECS: &[&str] = &["subrip", "srt", "ssa", "ass", "mov_text", "webvtt"];

/// 不吃码率选项的音频编码器（无损编码，给码率没有意义）
pub(crate) const BITRATELESS_AUDIO_ENCODERS: &[&str] =
    &["flac", "pcm_s16le", "pcm_s16be", "wavpack"];

/// 各编码器认的采样率。给的采样率不在表里时取表首（Go 同款规则：libopus 只吃 48k 系，
/// 直接把 44.1k 喂给 libopus 会报错）
const SAMPLE_RATES: &[(&str, &[i64])] = &[
    ("libopus", &[48_000, 24_000, 16_000, 12_000, 8_000]),
    (
        "libmp3lame",
        &[
            48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 11_025, 8_000,
        ],
    ),
    (
        "flac",
        &[
            96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 11_025, 8_000,
        ],
    ),
    (
        "aac",
        &[
            96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025,
            8_000, 7_350,
        ],
    ),
];

/// 质量跟随源时的恒定质量档（x264 / x265 与 ffmpeg CLI 的缺省同值；vp9 / av1 取 30——
/// 主流播放端在这个档上「看着不比源差」且体积明显小）
const QUALITY_LEVELS: &[(&str, &str)] = &[
    ("libx264", "23"),
    ("libx265", "28"),
    ("libvpx-vp9", "30"),
    ("libaom-av1", "30"),
];

/// 封顶码率的缓冲区大小（秒）：码率的这么多倍——封顶只在持续超速时才压，不削瞬时峰值
const CEILING_BUFFER_SECONDS: i64 = 2;

/// libaom 的缺省速度档（cpu-used=1）慢到没法用：同码率下提速几十倍，效率只让出一点
const LIBAOM_CPU_USED: &str = "6";

/// 每次 ffmpeg 调用共用的参数前缀：只留错误级别的日志、不读标准输入、覆盖已有文件、
/// 进度写到 stdout
const GLOBAL_ARGS: &[&str] = &[
    "-hide_banner",
    "-loglevel",
    "error",
    "-nostdin",
    "-y",
    "-nostats",
    "-progress",
    "pipe:1",
];

/// 过程日志回调
pub type LogFn<'a> = &'a dyn Fn(String);

/// 单条流的执行计划
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StreamPlan {
    /// 输入流下标
    pub index: i64,
    pub kind: StreamKind,
    /// 源编码名
    pub codec_name: String,
    pub action: StreamAction,
    /// 目标编码名（encode 时才有意义）
    pub target_codec: &'static str,
    /// encode 的码率 bps（copy 时是源码率；封顶 / 纯质量模式下是上限，没有上限是 0）
    pub bitrate: i64,
    /// 视频编码器怎么定码率
    pub rate_control: RateControl,
    pub mono: bool,
    /// 目标采样率（0 = 跟随源）
    pub sample_rate: i64,
}

/// 视频编码器怎么定码率
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RateControl {
    /// 压缩计划 / 预设码率档给了目标：平均码率对准它
    #[default]
    Target,
    /// 质量跟随源、源码率封顶：同画质不变大，简单画面不白占体积
    Ceiling,
    /// 源码率未知：只按质量档编，不封顶
    Quality,
}

/// 字幕轨的去向
enum SubtitlePlan {
    /// 容器原样放得下
    Copy,
    /// 文本字幕转成容器认的编码
    Convert(&'static str),
    /// 位图字幕转不了、或音频容器放不下
    Drop,
}

/// 容器认的文本字幕编码；None = 原样什么都放得下（mkv 与没登记的容器）
fn container_subtitle_codec(container: &str) -> Option<&'static str> {
    match container {
        "mp4" => Some("mov_text"),
        "webm" => Some("webvtt"),
        _ => None,
    }
}

fn subtitle_plan(target_ext: &str, container: &str, codec_name: &str) -> SubtitlePlan {
    if audio_only_target_codec(target_ext).is_some() {
        return SubtitlePlan::Drop;
    }
    match subtitle_compat(container) {
        None => SubtitlePlan::Copy,
        Some(accepted) if accepted.contains(&codec_name) => SubtitlePlan::Copy,
        Some(_) => match container_subtitle_codec(container) {
            _ if !TEXT_SUBTITLE_CODECS.contains(&codec_name) => SubtitlePlan::Drop,
            Some(target) => SubtitlePlan::Convert(target),
            None => SubtitlePlan::Drop,
        },
    }
}

/// 音频旗标是否生效（码率 / 声道 / 采样率任一给了值）
fn audio_quality_active(params: &ExecParams) -> bool {
    params.audio_bitrate > 0 || params.audio_mono || params.audio_sample_rate > 0
}

/// 目标视频编码名：容器的缺省（webm/ogv 是 vp9，avi 是 mpeg4，wmv 是 wmv2，mpg 是 mpeg2video，其余 h264），`--codec` 指令覆盖
fn target_video_codec(params: &ExecParams, container: &str) -> &'static str {
    let default = match container {
        "webm" | "ogv" => "vp9",
        "avi" => "mpeg4",
        "wmv" => "wmv2",
        "mpg" => "mpeg2video",
        "swf" => "flv1",
        _ => "h264",
    };
    VIDEO_ENCODERS
        .iter()
        .find(|(codec, _)| *codec == params.video_codec)
        .map_or(default, |(codec, _)| *codec)
}

/// 目标音频编码名：音频容器由容器定；其余按容器生态选最通用默认编码器
fn target_audio_codec(
    container: &str,
    audio_container_codec: Option<&'static str>,
) -> &'static str {
    if let Some(codec) = audio_container_codec {
        return codec;
    }
    match container {
        "webm" | "ogv" => "opus",
        "avi" | "swf" => "mp3",
        "wmv" => "wmav2",
        "mpg" => "mp2",
        _ => "aac",
    }
}

/// 按模式生成每条流的计划。`mode` 只会是一级瀑布的四种（remux / audio-only / full / audio-only-output）——
/// 变换与 bake 命令落在其中一种上，事后再改结果里的模式名
pub fn plan_streams(
    mode: Mode,
    probe: &ProbeResult,
    params: &ExecParams,
    target_ext: &str,
) -> Vec<StreamPlan> {
    let container = container_for_ext(target_ext);
    let audio_container_codec = audio_only_target_codec(target_ext);
    let video_codec = target_video_codec(params, container);
    let audio_codec = target_audio_codec(container, audio_container_codec);
    let audio_compatible = |codec_name: &str| container_compat(container).accepts_audio(codec_name);
    let quality_active = audio_quality_active(params);

    let mut plans = Vec::with_capacity(probe.streams.len());
    for stream in &probe.streams {
        let mut plan = StreamPlan {
            index: stream.index,
            kind: stream.kind,
            codec_name: stream.codec_name.clone(),
            ..StreamPlan::default()
        };
        match stream.kind {
            // 内嵌封面图：直拷的路径上照拷（保住封面），要重编的路径上丢弃
            StreamKind::Video if stream.attached_pic => {
                plan.action = if mode == Mode::Remux {
                    StreamAction::Copy
                } else {
                    StreamAction::Drop
                };
            }
            StreamKind::Video => match mode {
                Mode::Remux | Mode::AudioOnly => plan.action = StreamAction::Copy,
                Mode::AudioTrack => plan.action = StreamAction::Drop,
                _ => {
                    plan.action = StreamAction::Encode;
                    plan.target_codec = video_codec;
                    // 给了目标码率就定向；否则质量跟随源、源码率封顶
                    (plan.rate_control, plan.bitrate) = if params.video_bitrate > 0 {
                        (RateControl::Target, params.video_bitrate)
                    } else if stream.bitrate > 0 {
                        (RateControl::Ceiling, stream.bitrate)
                    } else {
                        (RateControl::Quality, 0)
                    };
                }
            },
            StreamKind::Subtitle => {
                plan.action = match subtitle_plan(target_ext, container, &stream.codec_name) {
                    SubtitlePlan::Copy => StreamAction::Copy,
                    SubtitlePlan::Convert(target) => {
                        plan.target_codec = target;
                        StreamAction::Encode
                    }
                    SubtitlePlan::Drop => StreamAction::Drop,
                };
            }
            StreamKind::Audio => match mode {
                Mode::Remux => plan.action = StreamAction::Copy,
                // 音频容器：同编码直接拷；指定了质量旗标就重编（压缩 / 调声道语义）
                Mode::AudioTrack => {
                    if Some(plan.codec_name.as_str()) == audio_container_codec && !quality_active {
                        plan.action = StreamAction::Copy;
                    } else {
                        plan.action = StreamAction::Encode;
                        plan.target_codec = audio_codec;
                        plan.bitrate = params.audio_bitrate;
                        plan.mono = params.audio_mono;
                        plan.sample_rate = params.audio_sample_rate;
                    }
                }
                // 拷视频 + 重编音频：码率跟随指令，没给就取 min(源码率, 128k)
                Mode::AudioOnly => {
                    plan.action = StreamAction::Encode;
                    plan.target_codec = audio_codec;
                    plan.bitrate = if params.audio_bitrate > 0 {
                        params.audio_bitrate
                    } else {
                        stream.bitrate.min(COMPRESS_AUDIO_CEILING)
                    };
                    plan.mono = params.audio_mono;
                    plan.sample_rate = params.audio_sample_rate;
                }
                // 全编：音频容器同上；其余容器——放得下、不用降码率、没调质量就照拷，否则重编
                _ => {
                    let same_codec_as_container =
                        Some(plan.codec_name.as_str()) == audio_container_codec;
                    if audio_container_codec.is_some() {
                        if same_codec_as_container && !quality_active {
                            plan.action = StreamAction::Copy;
                        } else {
                            plan.action = StreamAction::Encode;
                            plan.target_codec = audio_codec;
                            plan.bitrate = params.audio_bitrate;
                            plan.mono = params.audio_mono;
                            plan.sample_rate = params.audio_sample_rate;
                        }
                    } else {
                        // 码率只有比源低才算「要压」；单声道 / 采样率改的是形状，给了就得重编
                        let compatible = audio_compatible(&stream.codec_name);
                        let lower_requested =
                            params.audio_bitrate > 0 && stream.bitrate > params.audio_bitrate;
                        let reshaped = params.audio_mono || params.audio_sample_rate > 0;
                        if compatible && !lower_requested && !reshaped {
                            plan.action = StreamAction::Copy;
                        } else {
                            plan.action = StreamAction::Encode;
                            plan.target_codec = audio_codec;
                            plan.bitrate = if params.audio_bitrate > 0 {
                                params.audio_bitrate
                            } else if compatible {
                                stream.bitrate
                            } else {
                                0
                            };
                            plan.mono = params.audio_mono;
                            plan.sample_rate = params.audio_sample_rate;
                        }
                    }
                }
            },
        }
        // 采样率按编码器认的档对齐（libopus 只吃 48k 系）——结果里报的是对齐后的值
        if plan.kind == StreamKind::Audio {
            let encoder = encoder_name(AUDIO_ENCODERS, plan.target_codec);
            plan.sample_rate = align_sample_rate(encoder, plan.sample_rate);
        }
        // 音频没给码率又没有源的可用：兜底 128k。视频的保底已并入封顶模式（源码率未知 = 不封顶）
        if plan.action == StreamAction::Encode
            && plan.kind != StreamKind::Video
            && plan.bitrate <= 0
        {
            plan.bitrate = FallbackBitrate::Audio.bps();
        }
        plans.push(plan);
    }
    plans
}

/// 输出的落点：先写同目录同扩展名的临时文件，成功后改名覆盖目标。没提交就析构 = 删掉半成品
struct StagedOutput {
    final_path: String,
    temp_path: String,
    committed: bool,
}

impl StagedOutput {
    fn new(output: &str) -> Self {
        Self::with_extension(output, gopath::ext(output))
    }

    /// 临时文件可以换扩展名（中间产物用另一种格式时）
    fn with_extension(output: &str, extension: &str) -> Self {
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let temp_name = format!(
            ".zpack-{}-{}{extension}",
            std::process::id(),
            SEQUENCE.fetch_add(1, Ordering::Relaxed)
        );
        Self {
            temp_path: gopath::join(&[&gopath::dir(output), &temp_name]),
            final_path: output.to_string(),
            committed: false,
        }
    }

    /// 改名覆盖目标
    fn commit(mut self) -> Result<(), EngineError> {
        std::fs::rename(&self.temp_path, &self.final_path).map_err(|rename_err| {
            EngineError::Message(format!(
                "写入输出失败: {}",
                gopath::go_path_error("rename", &self.final_path, &rename_err)
            ))
        })?;
        self.committed = true;
        Ok(())
    }
}

impl Drop for StagedOutput {
    fn drop(&mut self) {
        if !self.committed {
            let _ = std::fs::remove_file(&self.temp_path);
        }
    }
}

/// ffmpeg 失败时的错误：stderr 的最后一行（临时文件名换回输出路径），找不到输出格式时用 Go 同款文案
fn ffmpeg_failure(stderr_text: &str, staged: &StagedOutput) -> EngineError {
    let readable = stderr_text.replace(&staged.temp_path, &staged.final_path);
    if readable.contains("Unable to choose an output format") {
        return EngineError::Message("输出格式创建失败（检查扩展名）".to_string());
    }
    let reason = readable
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .unwrap_or("未知原因");
    EngineError::Message(format!("转码失败: {reason}"))
}

/// 采样率对齐：给了采样率、且编码器有支持表时，不在表里就取表首（Go 同款）
fn align_sample_rate(encoder: &str, requested: i64) -> i64 {
    if requested <= 0 {
        return 0;
    }
    match SAMPLE_RATES.iter().find(|(name, _)| *name == encoder) {
        Some((_, rates)) if !rates.contains(&requested) => rates[0],
        _ => requested,
    }
}

fn encoder_name(table: &[(&'static str, &'static str)], codec: &str) -> &'static str {
    table
        .iter()
        .find(|(name, _)| *name == codec)
        .map_or("", |(_, encoder)| *encoder)
}

fn kind_slot(kind: StreamKind) -> usize {
    match kind {
        StreamKind::Video => 0,
        StreamKind::Audio => 1,
        StreamKind::Subtitle => 2,
    }
}

/// 视频滤镜链：transpose（烤入源旋转）→ 显式滤镜（镜像 / 帧率 / 色域）→ 缩放并归一方像素 →
/// 补到偶数边 → 像素格式。缩放必须排在 transpose 之后：目标宽高是显示坐标系里的
fn video_filter_chain(video: &StreamProbe, params: &ExecParams, encoder: &str) -> String {
    let mut segments: Vec<String> = Vec::new();
    let transpose = transpose_filter(params.rotation);
    if !transpose.is_empty() {
        segments.push(transpose.to_string());
    }
    if !params.video_filter.is_empty() {
        segments.push(params.video_filter.clone());
    }
    let scaling = params.scale_width > 0 && params.scale_height > 0;
    if scaling {
        segments.push(format!(
            "scale={}:{},setsar=1",
            params.scale_width, params.scale_height
        ));
    }
    let (final_width, final_height) = if scaling {
        (params.scale_width, params.scale_height)
    } else if params.rotation % 180 != 0 {
        (video.height, video.width)
    } else {
        (video.width, video.height)
    };
    if final_width % 2 != 0 || final_height % 2 != 0 {
        segments.push("pad=ceil(iw/2)*2:ceil(ih/2)*2".to_string());
    }
    // 10 位的 hevc 源转 hevc：保位深（HDR 不掉成 8 位）；其余一律归到兼容面最大的 yuv420p
    let keeps_bit_depth = encoder == "libx265" && video.is_high_bit_depth();
    if !keeps_bit_depth {
        segments.push("format=yuv420p".to_string());
    }
    segments.join(",")
}

/// 编码器的附加参数（不随流的）
fn encoder_tuning(encoder: &str, container: &str, args: &mut Vec<String>) {
    match encoder {
        // Apple 的播放器只认 hvc1（参数集放在样本描述里）；ffmpeg 的缺省是 hev1
        "libx265" if container == "mp4" => args.extend(["-tag:v".to_string(), "hvc1".to_string()]),
        // 按行多线程：纯提速，不动码流
        "libvpx-vp9" => args.extend(["-row-mt".to_string(), "1".to_string()]),
        "libaom-av1" => args.extend(["-cpu-used".to_string(), LIBAOM_CPU_USED.to_string()]),
        _ => {}
    }
}

/// 质量跟随源的编码参数：恒定质量档 + 源码率封顶（没有上限就不封）。
/// x264 / x265 的封顶是 VBV 约束（`maxrate` + `bufsize`）；vp9 / av1 同时给码率与质量档就是「受限质量」模式
fn encoder_quality_args(encoder: &str, ceiling: i64, spec: &str, args: &mut Vec<String>) {
    let Some((_, quality)) = QUALITY_LEVELS.iter().find(|(name, _)| *name == encoder) else {
        // 表外的编码器（vp8）：只能用码率
        if ceiling > 0 {
            args.push(format!("-b:{spec}"));
            args.push(ceiling.to_string());
        }
        return;
    };
    match encoder {
        "libx264" | "libx265" => {
            // `-crf` 不接受流序号：一个输出只有一条主视频在编
            args.push("-crf".to_string());
            args.push((*quality).to_string());
            if ceiling > 0 {
                args.push(format!("-maxrate:{spec}"));
                args.push(ceiling.to_string());
                args.push(format!("-bufsize:{spec}"));
                args.push((ceiling * CEILING_BUFFER_SECONDS).to_string());
            }
        }
        _ => {
            args.push("-crf".to_string());
            args.push((*quality).to_string());
            // 码率给 0 = 纯质量模式
            args.push(format!("-b:{spec}"));
            args.push(ceiling.to_string());
        }
    }
}

/// 一条已映射的流：计划 + 它在输出里的位置（`v:0` / `a:0` / `s:0`）
struct MappedStream<'a> {
    plan: &'a StreamPlan,
    spec: String,
}

/// 拼出 ffmpeg 的参数。None = 没有可输出的流
fn build_args(
    input: &str,
    output: &str,
    plans: &[StreamPlan],
    probe: &ProbeResult,
    params: &ExecParams,
    hw_encoder_override: Option<&'static str>,
) -> Option<Vec<String>> {
    let mut args: Vec<String> = plain_args();
    // 旋转由决策层显式烤入，不让 ffmpeg 自作主张（净角度 = 源旋转 + 命令增量）。
    // FFmpeg 9.0 起 `-noautorotate` 下重编码会把输入流的 displaymatrix 侧数据透传到输出流与每一帧；
    // 视频重编码且源带旋转而未显式写新矩阵时，用 `-display_rotation 0` 清掉输入矩阵，避免烤实后被二次旋转。
    // 直拷（remux）不走此分支，原样保留源矩阵。
    args.push("-noautorotate".to_string());
    if params.has_matrix_write {
        // ffprobe 是逆时针为正，决策层是顺时针为正——差一个负号
        args.push("-display_rotation".to_string());
        args.push(i64::from(-params.write_matrix_angle).to_string());
    } else if probe.rotation != 0
        && plans
            .iter()
            .any(|plan| plan.kind == StreamKind::Video && plan.action == StreamAction::Encode)
    {
        args.push("-display_rotation".to_string());
        args.push("0".to_string());
    }
    args.push("-i".to_string());
    args.push(input.to_string());

    let mut ordinals = [0usize; 3];
    let mut mapped: Vec<MappedStream> = Vec::new();
    for plan in plans {
        if plan.action == StreamAction::Drop {
            continue;
        }
        let letter = match plan.kind {
            StreamKind::Video => 'v',
            StreamKind::Audio => 'a',
            StreamKind::Subtitle => 's',
        };
        let slot = kind_slot(plan.kind);
        args.push("-map".to_string());
        args.push(format!("0:{}", plan.index));
        mapped.push(MappedStream {
            plan,
            spec: format!("{letter}:{}", ordinals[slot]),
        });
        ordinals[slot] += 1;
    }
    if mapped.is_empty() {
        return None;
    }

    let container = container_for_ext(container_ext_of(output));
    let mut main_video_filter: Option<(String, String)> = None;
    for entry in &mapped {
        let spec = entry.spec.as_str();
        let plan = entry.plan;
        match (plan.kind, plan.action) {
            (_, StreamAction::Copy) => {
                args.push(format!("-c:{spec}"));
                args.push("copy".to_string());
            }
            (StreamKind::Video, StreamAction::Encode) => {
                let encoder = hw_encoder_override
                    .unwrap_or_else(|| encoder_name(VIDEO_ENCODERS, plan.target_codec));
                args.push(format!("-c:{spec}"));
                args.push(encoder.to_string());
                if let Some(crf) = params.crf {
                    if encoder.ends_with("_nvenc") {
                        args.push("-cq".to_string());
                        args.push(crf.to_string());
                    } else if encoder.ends_with("_qsv") {
                        args.push("-global_quality".to_string());
                        args.push(crf.to_string());
                    } else {
                        args.push("-crf".to_string());
                        args.push(crf.to_string());
                    }
                } else {
                    match plan.rate_control {
                        RateControl::Target => {
                            args.push(format!("-b:{spec}"));
                            args.push(plan.bitrate.to_string());
                        }
                        RateControl::Ceiling | RateControl::Quality => {
                            encoder_quality_args(encoder, plan.bitrate, spec, &mut args);
                        }
                    }
                }
                encoder_tuning(encoder, container, &mut args);
                if let Some(video) = &probe.video
                    && video.index == plan.index
                {
                    let chain = video_filter_chain(video, params, encoder);
                    if !chain.is_empty() {
                        main_video_filter = Some((spec.to_string(), chain));
                    }
                }
            }
            (StreamKind::Audio, StreamAction::Encode) => {
                let encoder = encoder_name(AUDIO_ENCODERS, plan.target_codec);
                args.push(format!("-c:{spec}"));
                args.push(encoder.to_string());
                if plan.bitrate > 0 && !BITRATELESS_AUDIO_ENCODERS.contains(&encoder) {
                    args.push(format!("-b:{spec}"));
                    args.push(plan.bitrate.to_string());
                }
                if plan.mono {
                    args.push(format!("-ac:{spec}"));
                    args.push("1".to_string());
                }
                if plan.sample_rate > 0 {
                    args.push(format!("-ar:{spec}"));
                    args.push(plan.sample_rate.to_string());
                } else if container == "swf" {
                    // SWF 容器只允许 11025 / 22050 / 44100 Hz MP3
                    args.push(format!("-ar:{spec}"));
                    args.push("44100".to_string());
                }
                if encoder == "dca" {
                    args.extend(["-strict".to_string(), "-2".to_string()]);
                }
                // flac 是无损编码：钉 16 位采样（自动协商会挑更高精度，对有损源只是白占体积）
                if encoder == "flac" {
                    args.push(format!("-sample_fmt:{spec}"));
                    args.push("s16".to_string());
                }
            }
            (StreamKind::Subtitle, StreamAction::Encode) => {
                args.push(format!("-c:{spec}"));
                args.push(encoder_name(SUBTITLE_ENCODERS, plan.target_codec).to_string());
            }
            _ => {}
        }
    }
    if let Some((spec, chain)) = main_video_filter {
        args.push(format!("-filter:{spec}"));
        args.push(chain);
    }
    match container_ext_of(output) {
        "m4r" => args.extend(["-f".to_string(), "ipod".to_string()]),
        "vob" => args.extend(["-f".to_string(), "vob".to_string()]),
        "ts" | "m2ts" => args.extend(["-f".to_string(), "mpegts".to_string()]),
        "3g2" => args.extend(["-f".to_string(), "3g2".to_string()]),
        "swf" => args.extend(["-f".to_string(), "swf".to_string()]),
        "aiff" | "aif" => args.extend(["-f".to_string(), "aiff".to_string()]),
        "caf" => args.extend(["-f".to_string(), "caf".to_string()]),
        "dts" => args.extend(["-f".to_string(), "dts".to_string()]),
        _ => {}
    }
    args.push(output.to_string());
    Some(args)
}

/// 清理两遍编码临时日志文件（`*-0.log` / `*-0.log.mbtree`）
fn cleanup_pass_logs(prefix: &std::path::Path) {
    let Some(parent) = prefix.parent() else {
        return;
    };
    let Some(stem) = prefix.file_name().and_then(|name| name.to_str()) else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with(stem) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// 音视频统一进度跟踪器：
/// - 按媒体已输出时长占目标总时长的比例计算真实百分比（与归档/刻录同款 `处理中 ███░░ 42.5% | ...` 契约）；
/// - 超过 2 秒起报：每推进 ≥1% 且距上次 ≥2 秒平滑刷新；
/// - 遇到慢编码或超大文件时，每满 **10 秒强制刷新**一次（含未知总时长流），杜绝界面假死。
struct ProgressTracker<'a> {
    duration_us: i64,
    started: Instant,
    /// 上一次发出进度日志的相对耗时
    last_log: Option<Duration>,
    /// 上一次报出的百分比（用于判断涨幅是否达到常规步进）
    last_percent: f64,
    /// 是否已经报过至少一条进度（结束时补发 100.0%）
    announced: bool,
    log: LogFn<'a>,
}

impl<'a> ProgressTracker<'a> {
    fn new(duration_seconds: f64, log: LogFn<'a>) -> Self {
        Self {
            duration_us: if duration_seconds.is_finite() && duration_seconds > 0.0 {
                (duration_seconds * 1_000_000.0) as i64
            } else {
                0
            },
            started: Instant::now(),
            last_log: None,
            last_percent: -1.0,
            announced: false,
            log,
        }
    }

    fn on_line(&mut self, line: &str) {
        self.on_line_at(line, self.started.elapsed());
    }

    fn on_line_at(&mut self, line: &str, elapsed: Duration) {
        let line = line.trim_end();
        if line == "progress=end" {
            if self.announced && self.duration_us > 0 {
                let full_bar =
                    crate::archive::common::render_progress_bar(1.0, PROGRESS_BAR_WIDTH);
                (self.log)(format!("处理中 {full_bar} 100.0%"));
            }
            return;
        }
        let Some(out_time_us) = line
            .strip_prefix("out_time_us=")
            .and_then(|value| value.trim().parse::<i64>().ok())
        else {
            return;
        };
        if out_time_us < 0 || elapsed < PROGRESS_DELAY {
            return;
        }

        let since_last = self.last_log.map(|last| elapsed.saturating_sub(last));
        let force_due = match since_last {
            None => elapsed >= PROGRESS_FORCE_INTERVAL,
            Some(gap) => gap >= PROGRESS_FORCE_INTERVAL,
        };

        if self.duration_us <= 0 {
            // 未知总时长：仅按 10 秒心跳强制上报已输出媒体时长
            if self.last_log.is_none() || force_due {
                let out_secs = out_time_us as f64 / 1_000_000.0;
                (self.log)(format!("处理中 已输出 {}", format_media_clock(out_secs, out_secs)));
                self.last_log = Some(elapsed);
                self.announced = true;
            }
            return;
        }

        let percent = ((out_time_us as f64) * 100.0 / (self.duration_us as f64)).clamp(0.0, 99.9);
        let step_due = match since_last {
            None => true,
            Some(gap) => {
                gap >= PROGRESS_MIN_INTERVAL && (percent - self.last_percent) >= PROGRESS_PERCENT_STEP
            }
        };
        if !step_due && !force_due {
            return;
        }

        let bar = crate::archive::common::render_progress_bar(percent / 100.0, PROGRESS_BAR_WIDTH);
        let out_secs = out_time_us as f64 / 1_000_000.0;
        let total_secs = self.duration_us as f64 / 1_000_000.0;
        let elapsed_secs = elapsed.as_secs_f64();
        let mut parts = vec![format!(
            "{}/{}",
            format_media_clock(out_secs, total_secs),
            format_media_clock(total_secs, total_secs)
        )];
        if elapsed_secs >= 0.5 && out_secs > 0.0 {
            let speed_ratio = out_secs / elapsed_secs;
            if speed_ratio >= 0.05 {
                parts.push(format!("速度 {speed_ratio:.1}x"));
                if out_secs < total_secs {
                    let remaining_secs = (total_secs - out_secs) / speed_ratio;
                    if remaining_secs >= 1.0 {
                        parts.push(format!(
                            "剩余 {}",
                            crate::archive::common::format_duration_secs(remaining_secs)
                        ));
                    }
                }
            }
        }
        (self.log)(format!(
            "处理中 {bar} {percent:.1}% | {}",
            parts.join(" | ")
        ));
        self.last_log = Some(elapsed);
        self.last_percent = percent;
        self.announced = true;
    }
}

/// 将媒体秒数格式化为 `MM:SS`（总时长达 1 小时及以上时统一为 `HH:MM:SS`）
fn format_media_clock(seconds: f64, reference_total: f64) -> String {
    let clamped = seconds.max(0.0).floor() as u64;
    let hours = clamped / 3600;
    let minutes = (clamped % 3600) / 60;
    let secs = clamped % 60;
    if reference_total >= 3600.0 || hours > 0 {
        format!("{hours:02}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes:02}:{secs:02}")
    }
}

/// 统一执行器：一个执行器伺候四种模式（remux = 全拷、audio-only = 拷视频编音频、full = 全编、
/// audio-only-output = 抽音轨）。过程日志经 `log` 回调出去
pub fn execute(
    runner: &ToolRunner,
    input: &str,
    output: &str,
    mode: Mode,
    probe: &ProbeResult,
    params: &ExecParams,
    log: LogFn<'_>,
) -> Result<ExecResult, EngineError> {
    let target_ext = container_ext_of(output);
    let plans = plan_streams(mode, probe, params, target_ext);
    for plan in &plans {
        if plan.kind != StreamKind::Subtitle {
            continue;
        }
        match plan.action {
            // 丢弃必告警，不静默
            StreamAction::Drop => log(format!(
                "跳过字幕流 #{}（{} 不兼容容器 {target_ext}）",
                plan.index, plan.codec_name
            )),
            StreamAction::Encode => log(format!(
                "字幕流转码: #{} {} → {}（容器 {target_ext} 不认原样）",
                plan.index, plan.codec_name, plan.target_codec
            )),
            _ => {}
        }
    }

    let staged = StagedOutput::new(output);
    let main_video_plan = probe.video.as_ref().and_then(|video| {
        plans.iter().find(|plan| {
            plan.index == video.index
                && plan.kind == StreamKind::Video
                && plan.action == StreamAction::Encode
        })
    });
    let hw_encoder = main_video_plan.and_then(|plan| {
        let resolved = super::studio::resolve_hw_encoder(runner, &params.hwaccel, plan.target_codec);
        if let Some(enc) = resolved {
            log(format!("启用 GPU 硬件编码器: {enc}"));
        } else if !params.hwaccel.is_empty() && params.hwaccel != "off" {
            log(format!("未检测到可用硬件编码器（{}），自动回退软件编码", params.hwaccel));
        }
        resolved
    });
    let Some(mut args) = build_args(input, &staged.temp_path, &plans, probe, params, hw_encoder) else {
        return Err(EngineError::Message("无可输出流".to_string()));
    };
    let main_video_encoding = main_video_plan.is_some();
    if main_video_encoding {
        if params.rotation != 0 {
            log(format!(
                "烤入旋转 {}°（transpose 无损像素重排）",
                params.rotation
            ));
        }
        if !params.video_filter.is_empty() {
            log(format!("应用滤镜: {}", params.video_filter));
        }
    }
    let progress_duration = if main_video_encoding {
        probe.duration_seconds
    } else {
        0.0
    };
    // 两遍编码（2-Pass）：仅软件视频重编码时生效；Pass 1 输出到空设备统计码率分布
    let mut pass_log_prefix: Option<std::path::PathBuf> = None;
    if params.two_pass && main_video_encoding && hw_encoder.is_none() {
        let suffix: u32 = rand::RngExt::random(&mut rand::rng());
        let prefix = std::env::temp_dir().join(format!("zpack-2pass-{suffix}"));
        let prefix_str = prefix.to_string_lossy().into_owned();
        let null_sink = if cfg!(windows) { "NUL" } else { "/dev/null" };
        let mut pass1_args = args.clone();
        pass1_args.pop(); // 去掉临时输出路径
        pass1_args.extend([
            "-pass".to_string(),
            "1".to_string(),
            "-passlogfile".to_string(),
            prefix_str.clone(),
            "-an".to_string(),
            "-f".to_string(),
            "null".to_string(),
            null_sink.to_string(),
        ]);
        log("两遍编码：第 1 遍码率分析中…".to_string());
        let run1 = runner.run(Tool::Ffmpeg, &pass1_args).map_err(tool_error)?;
        if run1.exit_code != 0 {
            cleanup_pass_logs(&prefix);
            return Err(ffmpeg_failure(&run1.stderr_text(), &staged));
        }
        let out_arg = args.pop().unwrap_or_default();
        args.extend([
            "-pass".to_string(),
            "2".to_string(),
            "-passlogfile".to_string(),
            prefix_str,
            out_arg,
        ]);
        pass_log_prefix = Some(prefix);
        log("两遍编码：第 2 遍正式编码中…".to_string());
    }
    let mut progress = ProgressTracker::new(progress_duration, log);
    let mut run = runner
        .run_streaming(Tool::Ffmpeg, &args, &mut |line| progress.on_line(line))
        .map_err(tool_error)?;
    if let Some(prefix) = &pass_log_prefix {
        cleanup_pass_logs(prefix);
    }
    // 硬件编码无感降级回退：若 GPU 硬件编码因驱动限制、色深、分辨率越界或会话上限报错（且非用户主动取消），
    // 自动清理临时半成品并回退至 CPU 软件编码完成任务
    if run.exit_code != 0
        && let Some(hw_name) = hw_encoder
        && !crate::archive::cancel::is_cancel_requested()
        && let Some(sw_args) = build_args(input, &staged.temp_path, &plans, probe, params, None)
    {
        let _ = std::fs::remove_file(&staged.temp_path);
        let brief = last_nonempty_stderr(&run.stderr_text());
        log(format!(
            "硬件编码器 {hw_name} 运行失败（{brief}），已自动清理半成品并回退 CPU 软件编码继续处理"
        ));
        let mut sw_progress = ProgressTracker::new(progress_duration, log);
        run = runner
            .run_streaming(Tool::Ffmpeg, &sw_args, &mut |line| sw_progress.on_line(line))
            .map_err(tool_error)?;
    }
    if run.exit_code != 0 {
        return Err(ffmpeg_failure(&run.stderr_text(), &staged));
    }
    staged.commit()?;

    let mut result = ExecResult::new();
    if let Some(video) = &probe.video
        && let Some(plan) = plans.iter().find(|plan| plan.index == video.index)
    {
        result.video_action = plan.action;
        // 直拷贝报源码率
        result.video_bitrate = if plan.action == StreamAction::Copy {
            video.bitrate
        } else {
            plan.bitrate
        };
        result.video_codec = if plan.action == StreamAction::Copy {
            plan.codec_name.clone()
        } else {
            plan.target_codec.to_string()
        };
    }
    if let Some(audio) = &probe.audio
        && let Some(plan) = plans.iter().find(|plan| plan.index == audio.index)
    {
        result.audio_action = plan.action;
        result.audio_bitrate = if plan.action == StreamAction::Copy {
            audio.bitrate
        } else if BITRATELESS_AUDIO_ENCODERS.contains(&plan.target_codec) {
            // 无损编码器（WAV / FLAC）没吃过码率：计划里的那个数没有落地，不报
            0
        } else {
            plan.bitrate
        };
        result.audio_sample_rate = plan.sample_rate;
        result.audio_codec = if plan.action == StreamAction::Copy {
            plan.codec_name.clone()
        } else {
            plan.target_codec.to_string()
        };
    }
    result.output_bytes = std::fs::metadata(output)
        .map(|metadata| metadata.len() as i64)
        .unwrap_or(0);
    Ok(result)
}

// ── 剪辑类命令（`extras`）用的公共件 ──

/// 通用参数前缀
pub(crate) fn plain_args() -> Vec<String> {
    GLOBAL_ARGS.iter().map(|arg| arg.to_string()).collect()
}

/// 剪辑类命令的公共执行：`args` 不含输出路径；输出走同目录的临时文件、成功后改名覆盖，
/// 失败清理并报 ffmpeg 的原因。返回产物字节数。`progress_duration` > 0 才报进度
pub(crate) fn run_to_output(
    runner: &ToolRunner,
    args: &[String],
    output: &str,
    progress_duration: f64,
    log: LogFn<'_>,
) -> Result<i64, EngineError> {
    let staged = StagedOutput::new(output);
    let mut full_args = args.to_vec();
    full_args.push(staged.temp_path.clone());
    let mut progress = ProgressTracker::new(progress_duration, log);
    let mut run = runner
        .run_streaming(Tool::Ffmpeg, &full_args, &mut |line| progress.on_line(line))
        .map_err(tool_error)?;
    if run.exit_code != 0
        && !crate::archive::cancel::is_cancel_requested()
        && let Some((hw_name, mut sw_full_args)) = rewrite_args_hw_to_software(args)
    {
        let _ = std::fs::remove_file(&staged.temp_path);
        let brief = last_nonempty_stderr(&run.stderr_text());
        log(format!(
            "硬件编码器 {hw_name} 运行失败（{brief}），已自动清理半成品并回退 CPU 软件编码继续处理"
        ));
        sw_full_args.push(staged.temp_path.clone());
        let mut sw_progress = ProgressTracker::new(progress_duration, log);
        run = runner
            .run_streaming(Tool::Ffmpeg, &sw_full_args, &mut |line| {
                sw_progress.on_line(line)
            })
            .map_err(tool_error)?;
    }
    if run.exit_code != 0 {
        return Err(ffmpeg_failure(&run.stderr_text(), &staged));
    }
    staged.commit()?;
    Ok(std::fs::metadata(output)
        .map(|metadata| metadata.len() as i64)
        .unwrap_or(0))
}

fn last_nonempty_stderr(stderr_text: &str) -> String {
    stderr_text
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .unwrap_or("硬件编码异常")
        .to_string()
}

/// 将含 GPU 硬编参数列表无损改写为等价的 CPU 软编参数列表；若原本就是软编则返回 `None`
pub(crate) fn rewrite_args_hw_to_software(args: &[String]) -> Option<(String, Vec<String>)> {
    let mut replaced_hw: Option<String> = None;
    let mut rewritten = Vec::with_capacity(args.len());
    let mut idx = 0usize;
    while idx < args.len() {
        let token = &args[idx];
        if (token == "-c:v" || token.starts_with("-c:v:") || token == "-vcodec")
            && let Some(enc) = args.get(idx + 1)
            && let Some(sw_enc) = software_fallback_for_hw_encoder(enc)
        {
            replaced_hw = Some(enc.clone());
            rewritten.push(token.clone());
            rewritten.push(sw_enc.to_string());
            idx += 2;
            continue;
        }
        if matches!(token.as_str(), "-cq" | "-global_quality") {
            rewritten.push("-crf".to_string());
            idx += 1;
            continue;
        }
        rewritten.push(token.clone());
        idx += 1;
    }
    replaced_hw.map(|hw_name| (hw_name, rewritten))
}

fn software_fallback_for_hw_encoder(encoder: &str) -> Option<&'static str> {
    if encoder.starts_with("h264_") {
        Some("libx264")
    } else if encoder.starts_with("hevc_") {
        Some("libx265")
    } else if encoder.starts_with("av1_") {
        Some("libaom-av1")
    } else if encoder.starts_with("vp9_") {
        Some("libvpx-vp9")
    } else {
        None
    }
}

/// 中间文件：与 `output` 同目录、指定的扩展名，析构即删
pub(crate) struct ScratchFile(StagedOutput);

impl ScratchFile {
    pub(crate) fn beside(output: &str, extension: &str) -> Self {
        Self(StagedOutput::with_extension(output, extension))
    }

    pub(crate) fn path(&self) -> &str {
        &self.0.temp_path
    }
}

/// 编码表里的那一项（编码名, 编码器）；表里没有返回 None
fn encoder_entry(
    table: &[(&'static str, &'static str)],
    codec_name: &str,
) -> Option<(&'static str, &'static str)> {
    table
        .iter()
        .find(|(codec, _)| *codec == codec_name)
        .copied()
}

/// 音频编码名对应的 ffmpeg 编码器（表里没有返回 None）
pub(crate) fn audio_encoder_for(codec_name: &str) -> Option<&'static str> {
    encoder_entry(AUDIO_ENCODERS, codec_name).map(|(_, encoder)| encoder)
}

/// 剪辑类命令重编视频时的目标（编码名, 编码器）：源的编码家族容器放得下就沿用（h264 进 mkv 还是 h264），
/// 否则容器的缺省（webm 是 vp9，其余 h264）——h264 原样喂给 webm 容器不收
pub(crate) fn video_target_for(
    source_codec: &str,
    container: &str,
) -> (&'static str, &'static str) {
    let container_default = if container == "webm" { "vp9" } else { "h264" };
    encoder_entry(VIDEO_ENCODERS, source_codec)
        .filter(|_| container_compat(container).accepts_video(source_codec))
        .or_else(|| encoder_entry(VIDEO_ENCODERS, container_default))
        .unwrap_or(("h264", "libx264"))
}

/// 这一路音频能原样放进目标容器吗（aac 进 webm、opus 进 mp4 都不行）
pub(crate) fn audio_fits_container(codec_name: &str, container: &str) -> bool {
    container_compat(container).accepts_audio(codec_name)
}

/// 剪辑类命令重编音频时的编码器：源编码家族容器放得下就沿用，否则容器的缺省（webm 是 opus，其余 aac）
pub(crate) fn audio_encoder_for_container(source_codec: &str, container: &str) -> &'static str {
    let container_default = if container == "webm" { "opus" } else { "aac" };
    audio_encoder_for(source_codec)
        .filter(|_| audio_fits_container(source_codec, container))
        .or_else(|| audio_encoder_for(container_default))
        .unwrap_or("aac")
}

/// 质量跟随源的编码参数（恒定质量档 + 源码率封顶）
pub(crate) fn push_quality_args(encoder: &str, ceiling: i64, spec: &str, args: &mut Vec<String>) {
    encoder_quality_args(encoder, ceiling, spec, args);
}

/// 编码器的附加参数
pub(crate) fn push_tuning_args(encoder: &str, container: &str, args: &mut Vec<String>) {
    encoder_tuning(encoder, container, args);
}

/// 字幕轨在某容器里的去向
pub(crate) fn subtitle_disposition(
    target_ext: &str,
    container: &str,
    codec_name: &str,
) -> SubtitleDisposition {
    match subtitle_plan(target_ext, container, codec_name) {
        SubtitlePlan::Copy => SubtitleDisposition::Copy,
        SubtitlePlan::Convert(target) => SubtitleDisposition::Convert(target),
        SubtitlePlan::Drop => SubtitleDisposition::Drop,
    }
}

/// 字幕轨的去向（给剪辑类命令看）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SubtitleDisposition {
    Copy,
    Convert(&'static str),
    Drop,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::probe::StreamProbe;

    fn stream(index: i64, kind: StreamKind, codec_name: &str, bitrate: i64) -> StreamProbe {
        StreamProbe {
            index,
            kind,
            codec_name: codec_name.to_string(),
            bitrate,
            ..StreamProbe::default()
        }
    }

    /// 视频（2M）+ 音频（96k）+ 字幕的源，流按下标顺排
    fn probe(video: Option<&str>, audio: Option<&str>, subtitle: Option<&str>) -> ProbeResult {
        let mut result = ProbeResult::default();
        for (kind, codec_name, bitrate) in [
            (StreamKind::Video, video, 2_000_000),
            (StreamKind::Audio, audio, 96_000),
            (StreamKind::Subtitle, subtitle, 0),
        ] {
            let Some(codec_name) = codec_name else {
                continue;
            };
            let entry = stream(result.streams.len() as i64, kind, codec_name, bitrate);
            result.streams.push(entry.clone());
            match kind {
                StreamKind::Video => result.video = Some(entry),
                StreamKind::Audio => result.audio = Some(entry),
                StreamKind::Subtitle => {}
            }
        }
        result
    }

    fn args_for(probe: &ProbeResult, mode: Mode, params: &ExecParams, output: &str) -> Vec<String> {
        let plans = plan_streams(mode, probe, params, container_ext_of(output));
        build_args("/in/video.mkv", output, &plans, probe, params, None).expect("有可输出的流")
    }

    /// 旗标对应的值（`-c:v:0 libx264` → `libx264`）
    fn value_of<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
        args.iter()
            .position(|arg| arg == flag)
            .and_then(|idx| args.get(idx + 1))
            .map(String::as_str)
    }

    /// 全拷：每条流都映射，编码全是 copy，没有滤镜也没有矩阵
    #[test]
    fn remux_copies_every_mapped_stream() {
        let args = args_for(
            &probe(Some("h264"), Some("aac"), None),
            Mode::Remux,
            &ExecParams::default(),
            "/out/video.mp4",
        );
        assert_eq!(value_of(&args, "-map"), Some("0:0"));
        assert_eq!(value_of(&args, "-c:v:0"), Some("copy"));
        assert_eq!(value_of(&args, "-c:a:0"), Some("copy"));
        assert!(args.iter().any(|arg| arg == "-noautorotate"));
        assert!(!args.iter().any(|arg| arg == "-display_rotation"));
        assert!(!args.iter().any(|arg| arg.starts_with("-filter:")));
        // 输出路径收尾，前面是 `-map` 的流序与编码
        assert_eq!(args.last().unwrap(), "/out/video.mp4");
    }

    /// 全编：编码器、码率、不兼容的音频转 AAC（兜底 128k）、像素格式归一
    #[test]
    fn full_encode_names_encoders_and_bitrates() {
        let params = ExecParams {
            video_bitrate: 1_500_000,
            ..ExecParams::default()
        };
        let args = args_for(
            &probe(Some("vp9"), Some("opus"), None),
            Mode::Full,
            &params,
            "/out/video.mp4",
        );
        assert_eq!(value_of(&args, "-c:v:0"), Some("libx264"));
        assert_eq!(value_of(&args, "-b:v:0"), Some("1500000"));
        assert_eq!(value_of(&args, "-c:a:0"), Some("aac"));
        assert_eq!(value_of(&args, "-b:a:0"), Some("128000"));
        assert_eq!(value_of(&args, "-filter:v:0"), Some("format=yuv420p"));

        // webm 的缺省编码是 vp9 + opus
        let args = args_for(
            &probe(Some("h264"), Some("aac"), None),
            Mode::Full,
            &ExecParams::default(),
            "/out/video.webm",
        );
        assert_eq!(value_of(&args, "-c:v:0"), Some("libvpx-vp9"));
        // 没给码率：质量跟随源、源码率封顶（vp9 同时给质量档与码率 = 受限质量）
        assert_eq!(value_of(&args, "-crf"), Some("30"));
        assert_eq!(value_of(&args, "-b:v:0"), Some("2000000"));
        assert_eq!(value_of(&args, "-c:a:0"), Some("libopus"));

        // `--codec` 指令覆盖容器的缺省
        let params = ExecParams {
            video_codec: "hevc".to_string(),
            ..ExecParams::default()
        };
        let args = args_for(
            &probe(Some("h264"), Some("aac"), None),
            Mode::Full,
            &params,
            "/out/video.mp4",
        );
        assert_eq!(value_of(&args, "-c:v:0"), Some("libx265"));
        // 质量档 28 + 源码率封顶（缓冲区是码率的 2 倍）
        assert_eq!(value_of(&args, "-crf"), Some("28"));
        assert_eq!(value_of(&args, "-maxrate:v:0"), Some("2000000"));
        assert_eq!(value_of(&args, "-bufsize:v:0"), Some("4000000"));
        // QuickTime 只认 hvc1
        assert_eq!(value_of(&args, "-tag:v"), Some("hvc1"));
    }

    /// 源码率未知：只按质量档编、不封顶
    #[test]
    fn unknown_source_bitrate_encodes_at_pure_quality() {
        let mut source = probe(Some("h264"), Some("aac"), None);
        for video in source
            .streams
            .iter_mut()
            .filter(|entry| entry.kind == StreamKind::Video)
        {
            video.bitrate = 0;
        }
        let args = args_for(
            &source,
            Mode::Full,
            &ExecParams::default(),
            "/out/video.webm",
        );
        assert_eq!(value_of(&args, "-crf"), Some("30"));
        // 码率给 0 = 纯质量模式
        assert_eq!(value_of(&args, "-b:v:0"), Some("0"));

        // x264 / x265 的封顶靠 VBV：没有上限就没有 maxrate
        let args = args_for(
            &source,
            Mode::Full,
            &ExecParams::default(),
            "/out/video.mp4",
        );
        assert_eq!(value_of(&args, "-c:v:0"), Some("libx264"));
        assert_eq!(value_of(&args, "-crf"), Some("23"));
        assert!(!args.iter().any(|arg| arg.starts_with("-maxrate")));
    }

    /// 音频质量旗标：码率、单声道、采样率；libopus 只认 48k 系
    #[test]
    fn audio_quality_flags_reach_the_encoder() {
        let params = ExecParams {
            audio_bitrate: 64_000,
            audio_mono: true,
            audio_sample_rate: 22_050,
            ..ExecParams::default()
        };
        let args = args_for(
            &probe(None, Some("aac"), None),
            Mode::AudioTrack,
            &params,
            "/out/song.mp3",
        );
        assert_eq!(value_of(&args, "-c:a:0"), Some("libmp3lame"));
        assert_eq!(value_of(&args, "-b:a:0"), Some("64000"));
        assert_eq!(value_of(&args, "-ac:a:0"), Some("1"));
        assert_eq!(value_of(&args, "-ar:a:0"), Some("22050"));
        // 没有视频流：不映射、也不给视频编码
        assert!(!args.iter().any(|arg| arg == "-c:v:0"));

        // 同编码、没给旗标：直拷
        let args = args_for(
            &probe(None, Some("aac"), None),
            Mode::AudioTrack,
            &ExecParams::default(),
            "/out/song.m4a",
        );
        assert_eq!(value_of(&args, "-c:a:0"), Some("copy"));

        // 44.1k 喂给 libopus 会被拒：对齐到表首 48000
        let params = ExecParams {
            audio_sample_rate: 44_100,
            ..ExecParams::default()
        };
        let args = args_for(
            &probe(None, Some("aac"), None),
            Mode::AudioTrack,
            &params,
            "/out/song.opus",
        );
        assert_eq!(value_of(&args, "-c:a:0"), Some("libopus"));
        assert_eq!(value_of(&args, "-ar:a:0"), Some("48000"));
        // 编码器认这个采样率：照给
        let args = args_for(
            &probe(None, Some("aac"), None),
            Mode::AudioTrack,
            &params,
            "/out/song.mp3",
        );
        assert_eq!(value_of(&args, "-ar:a:0"), Some("44100"));

        // 无损编码不喂码率
        let args = args_for(
            &probe(None, Some("aac"), None),
            Mode::AudioTrack,
            &ExecParams::default(),
            "/out/song.flac",
        );
        assert_eq!(value_of(&args, "-c:a:0"), Some("flac"));
        assert!(value_of(&args, "-b:a:0").is_none());
        assert_eq!(value_of(&args, "-sample_fmt:a:0"), Some("s16"));
    }

    /// 压缩时音频真的降码率（源高于目标才重编，否则照拷）
    #[test]
    fn full_mode_loud_audio_is_lowered_to_the_requested_bitrate() {
        let mut source = probe(Some("h264"), Some("aac"), None);
        // 计划按 streams 里那条音频生成：改它，而不是首音频流的副本
        for audio in source
            .streams
            .iter_mut()
            .filter(|entry| entry.kind == StreamKind::Audio)
        {
            audio.bitrate = 320_000;
        }
        let params = ExecParams {
            video_bitrate: 1_000_000,
            audio_bitrate: 128_000,
            ..ExecParams::default()
        };
        let args = args_for(&source, Mode::Full, &params, "/out/video.mp4");
        assert_eq!(value_of(&args, "-c:a:0"), Some("aac"));
        assert_eq!(value_of(&args, "-b:a:0"), Some("128000"));

        // 源不比目标响：照拷
        let params = ExecParams {
            video_bitrate: 1_000_000,
            audio_bitrate: 400_000,
            ..ExecParams::default()
        };
        let args = args_for(&source, Mode::Full, &params, "/out/video.mp4");
        assert_eq!(value_of(&args, "-c:a:0"), Some("copy"));
    }

    /// 拷视频 + 重编音频：码率取 min(源, 128k)，指令给了就用指令的
    #[test]
    fn audio_only_mode_follows_the_source_up_to_the_ceiling() {
        let mut source = probe(Some("h264"), Some("opus"), None);
        // 计划按 streams 里那条音频生成：改它，而不是首音频流的副本
        for audio in source
            .streams
            .iter_mut()
            .filter(|entry| entry.kind == StreamKind::Audio)
        {
            audio.bitrate = 320_000;
        }
        let args = args_for(
            &source,
            Mode::AudioOnly,
            &ExecParams::default(),
            "/out/video.mp4",
        );
        assert_eq!(value_of(&args, "-c:v:0"), Some("copy"));
        assert_eq!(value_of(&args, "-c:a:0"), Some("aac"));
        assert_eq!(value_of(&args, "-b:a:0"), Some("128000"));

        let args = args_for(
            &probe(Some("h264"), Some("opus"), None),
            Mode::AudioOnly,
            &ExecParams::default(),
            "/out/video.mp4",
        );
        assert_eq!(value_of(&args, "-b:a:0"), Some("96000"));
    }

    /// 写矩阵：角度换算回 ffprobe 的口径（差一个负号）
    #[test]
    fn matrix_write_translates_the_angle() {
        let params = ExecParams {
            has_matrix_write: true,
            write_matrix_angle: 90,
            ..ExecParams::default()
        };
        let args = args_for(
            &probe(Some("h264"), Some("aac"), None),
            Mode::Remux,
            &params,
            "/out/video.mp4",
        );
        assert_eq!(value_of(&args, "-display_rotation"), Some("-90"));
        assert_eq!(value_of(&args, "-c:v:0"), Some("copy"));
        // 输入选项排在 `-i` 前面
        let rotation_idx = args
            .iter()
            .position(|arg| arg == "-display_rotation")
            .unwrap();
        let input_idx = args.iter().position(|arg| arg == "-i").unwrap();
        assert!(rotation_idx < input_idx);
    }

    /// 带旋转源重编码时清掉输入 displaymatrix（FFmpeg 9.0 起 -noautorotate 会透传侧数据），直拷保留原矩阵
    #[test]
    fn encoded_rotated_video_clears_input_display_matrix() {
        let mut source = probe(Some("h264"), Some("aac"), None);
        source.rotation = -90;
        let encoded_args = args_for(
            &source,
            Mode::Full,
            &ExecParams::default(),
            "/out/baked.mp4",
        );
        assert_eq!(value_of(&encoded_args, "-display_rotation"), Some("0"));
        let rotation_idx = encoded_args
            .iter()
            .position(|arg| arg == "-display_rotation")
            .unwrap();
        let input_idx = encoded_args.iter().position(|arg| arg == "-i").unwrap();
        assert!(rotation_idx < input_idx);

        let remux_args = args_for(
            &source,
            Mode::Remux,
            &ExecParams::default(),
            "/out/remux.mkv",
        );
        assert!(!remux_args.iter().any(|arg| arg == "-display_rotation"));
    }

    /// 滤镜链：transpose 在前、缩放在后（目标宽高是显示坐标系的），末尾归像素格式
    #[test]
    fn filter_chain_bakes_rotation_before_scaling() {
        let mut source = probe(Some("h264"), Some("aac"), None);
        let video = source.video.as_mut().unwrap();
        video.width = 3840;
        video.height = 2160;
        let params = ExecParams {
            rotation: -90,
            scale_width: 608,
            scale_height: 1080,
            video_filter: "hflip".to_string(),
            ..ExecParams::default()
        };
        let args = args_for(&source, Mode::Full, &params, "/out/video.mp4");
        assert_eq!(
            value_of(&args, "-filter:v:0"),
            Some("transpose=2,hflip,scale=608:1080,setsar=1,format=yuv420p")
        );
    }

    /// 奇数边补到偶数（4:2:0 的编码器不吃奇数宽高）
    #[test]
    fn odd_dimensions_are_padded() {
        let mut source = probe(Some("h264"), Some("aac"), None);
        let video = source.video.as_mut().unwrap();
        video.width = 191;
        video.height = 107;
        let args = args_for(
            &source,
            Mode::Full,
            &ExecParams::default(),
            "/out/video.mp4",
        );
        assert_eq!(
            value_of(&args, "-filter:v:0"),
            Some("pad=ceil(iw/2)*2:ceil(ih/2)*2,format=yuv420p")
        );
        // 偶数边不补
        let video = source.video.as_mut().unwrap();
        video.width = 192;
        video.height = 108;
        let args = args_for(
            &source,
            Mode::Full,
            &ExecParams::default(),
            "/out/video.mp4",
        );
        assert_eq!(value_of(&args, "-filter:v:0"), Some("format=yuv420p"));
    }

    /// 10 位的 hevc 源转 hevc：保位深
    #[test]
    fn ten_bit_hevc_keeps_its_depth() {
        let mut source = probe(Some("hevc"), None, None);
        source.video.as_mut().unwrap().pix_fmt = "yuv420p10le".to_string();
        let params = ExecParams {
            video_codec: "hevc".to_string(),
            ..ExecParams::default()
        };
        let args = args_for(&source, Mode::Full, &params, "/out/video.mp4");
        assert!(value_of(&args, "-filter:v:0").is_none());
        // 换成 h264（只有 8 位）照样归一
        let params = ExecParams {
            video_codec: "h264".to_string(),
            ..ExecParams::default()
        };
        let args = args_for(&source, Mode::Full, &params, "/out/video.mp4");
        assert_eq!(value_of(&args, "-filter:v:0"), Some("format=yuv420p"));
    }

    /// 内嵌封面图：直拷的路径上照拷，要重编的路径上丢弃；不算视频流
    #[test]
    fn attached_cover_art_is_copied_only_on_the_lossless_path() {
        let audio = stream(0, StreamKind::Audio, "aac", 128_000);
        let mut cover = stream(1, StreamKind::Video, "mjpeg", 0);
        cover.attached_pic = true;
        let source = ProbeResult {
            streams: vec![audio.clone(), cover],
            audio: Some(audio),
            ..ProbeResult::default()
        };
        let args = args_for(
            &source,
            Mode::Remux,
            &ExecParams::default(),
            "/out/song.m4a",
        );
        assert_eq!(value_of(&args, "-map"), Some("0:0"));
        assert!(args.iter().any(|arg| arg == "0:1"));
        assert_eq!(value_of(&args, "-c:v:0"), Some("copy"));

        let args = args_for(
            &source,
            Mode::AudioTrack,
            &ExecParams::default(),
            "/out/song.mp3",
        );
        assert!(!args.iter().any(|arg| arg == "0:1"));
        assert!(value_of(&args, "-c:v:0").is_none());
    }

    /// 字幕轨：原样放得下就拷，文本字幕转成容器认的编码，位图字幕丢弃
    #[test]
    fn subtitle_tracks_are_kept_converted_or_dropped() {
        let subtitles = |codec: &str| probe(Some("h264"), Some("aac"), Some(codec));
        let plans = |source: &ProbeResult, output: &str| {
            plan_streams(
                Mode::Remux,
                source,
                &ExecParams::default(),
                container_ext_of(output),
            )
            .into_iter()
            .find(|plan| plan.kind == StreamKind::Subtitle)
            .expect("有字幕计划")
        };

        // mkv 什么都放得下
        let plan = plans(&subtitles("subrip"), "/out/video.mkv");
        assert_eq!((plan.action, plan.target_codec), (StreamAction::Copy, ""));
        // mp4 只认 mov_text：subrip 转过去
        let plan = plans(&subtitles("subrip"), "/out/video.mp4");
        assert_eq!(
            (plan.action, plan.target_codec),
            (StreamAction::Encode, "mov_text")
        );
        let plan = plans(&subtitles("mov_text"), "/out/video.mp4");
        assert_eq!(plan.action, StreamAction::Copy);
        // 位图字幕转不了
        let plan = plans(&subtitles("hdmv_pgs_subtitle"), "/out/video.mp4");
        assert_eq!(plan.action, StreamAction::Drop);
        // webm 认 webvtt；mov_text 也转得过去
        let plan = plans(&subtitles("mov_text"), "/out/video.webm");
        assert_eq!(
            (plan.action, plan.target_codec),
            (StreamAction::Encode, "webvtt")
        );
        // 音频容器放不下字幕
        let plan = plans(&subtitles("subrip"), "/out/song.mp3");
        assert_eq!(plan.action, StreamAction::Drop);
    }

    /// 只剩丢弃的流：没有可输出的流
    #[test]
    fn nothing_left_to_output() {
        let source = probe(None, None, Some("hdmv_pgs_subtitle"));
        let plans = plan_streams(Mode::Remux, &source, &ExecParams::default(), "mp3");
        assert!(build_args("/in", "/out.mp3", &plans, &source, &ExecParams::default(), None).is_none());
    }

    /// 临时落点：同目录、同扩展名；提交 = 改名覆盖，没提交 = 不留文件
    #[test]
    fn staged_output_lives_beside_its_target() {
        let base = std::env::temp_dir().join(format!("zpack-staged-{}", std::process::id()));
        std::fs::create_dir_all(&base).expect("建临时目录");
        let output = base.join("out.mp4");
        let output_text = output.to_string_lossy().into_owned();

        let staged = StagedOutput::new(&output_text);
        let temp_text = staged.temp_path.clone();
        let temp_path_obj = std::path::Path::new(&temp_text);
        assert_eq!(temp_path_obj.parent(), Some(base.as_path()));
        assert!(
            temp_path_obj
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(".zpack-"))
        );
        assert!(temp_text.ends_with(".mp4"));
        std::fs::write(&staged.temp_path, b"half").expect("写半成品");
        drop(staged);
        assert!(
            !std::path::Path::new(&temp_text).exists(),
            "没提交要清掉半成品"
        );
        assert!(!output.exists());

        let staged = StagedOutput::new(&output_text);
        let temp_text = staged.temp_path.clone();
        std::fs::write(&staged.temp_path, b"done").expect("写产物");
        std::fs::write(&output, b"old").expect("预置旧文件");
        staged.commit().expect("改名覆盖");
        assert_eq!(std::fs::read(&output).unwrap(), b"done");
        assert!(!std::path::Path::new(&temp_text).exists());

        // 没有扩展名的输出：临时文件也没有
        // 没有扩展名的输出：临时文件也不带（ffmpeg 同样认不出格式，照实报错）
        assert!(!StagedOutput::new("/a/b/noext").temp_path.ends_with(".mp4"));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// ffmpeg 的失败原因：取 stderr 最后一行，临时文件名换回输出路径
    #[test]
    fn failure_reason_comes_from_the_last_stderr_line() {
        let staged = StagedOutput::new("/out/video.mp4");
        let stderr_text = format!(
            "[out#0/mp4 @ 0x1] Error opening output file {}\nError opening output files: Permission denied\n",
            staged.temp_path
        );
        assert_eq!(
            ffmpeg_failure(&stderr_text, &staged).to_string(),
            "转码失败: Error opening output files: Permission denied"
        );
        assert_eq!(
            ffmpeg_failure(
                "[AVFormatContext @ 0x1] Unable to choose an output format for 'x.xyz'; use a standard extension for the filename or specify the format manually.\nError opening output files: Invalid argument\n",
                &staged
            )
            .to_string(),
            "输出格式创建失败（检查扩展名）"
        );
        assert_eq!(
            ffmpeg_failure("", &staged).to_string(),
            "转码失败: 未知原因"
        );
    }

    /// 采样率对齐
    #[test]
    fn sample_rate_alignment() {
        assert_eq!(align_sample_rate("libopus", 44_100), 48_000);
        assert_eq!(align_sample_rate("libopus", 24_000), 24_000);
        assert_eq!(align_sample_rate("libmp3lame", 192_000), 48_000);
        assert_eq!(align_sample_rate("pcm_s16le", 123_456), 123_456);
        assert_eq!(align_sample_rate("aac", 0), 0);
    }

    /// 换容器重编时编码器跟着容器走：h264 进 webm 出 vp9，aac 进 webm 出 opus；放得下就沿用
    #[test]
    fn container_aware_encoders() {
        assert_eq!(video_target_for("h264", "mp4"), ("h264", "libx264"));
        assert_eq!(video_target_for("hevc", "mkv"), ("hevc", "libx265"));
        assert_eq!(video_target_for("h264", "webm"), ("vp9", "libvpx-vp9"));
        // vp9 进 mp4 按兼容表不放（苹果一系的播放器不认）：退到 h264
        assert_eq!(video_target_for("vp9", "mp4"), ("h264", "libx264"));
        assert_eq!(video_target_for("mpeg4", "mp4"), ("h264", "libx264"));
        assert_eq!(audio_encoder_for_container("aac", "mp4"), "aac");
        assert_eq!(audio_encoder_for_container("mp3", "mkv"), "libmp3lame");
        assert_eq!(audio_encoder_for_container("aac", "webm"), "libopus");
        assert_eq!(audio_encoder_for_container("opus", "mp4"), "aac");
        assert!(audio_fits_container("aac", "mp4"));
        assert!(audio_fits_container("opus", "webm"));
        assert!(!audio_fits_container("opus", "mp4"));
        assert!(!audio_fits_container("aac", "webm"));
        // mkv 什么都放
        assert!(audio_fits_container("opus", "mkv"));

        // 硬编回退软编参数改写验证
        let hw_argv: Vec<String> = ["-i", "in.mp4", "-c:v", "h264_nvenc", "-cq", "23"]
            .into_iter()
            .map(str::to_string)
            .collect();
        let (hw, sw) = rewrite_args_hw_to_software(&hw_argv).expect("recognizes nvenc");
        assert_eq!(hw, "h264_nvenc");
        assert_eq!(sw, vec!["-i", "in.mp4", "-c:v", "libx264", "-crf", "23"]);
    }

    /// 进度条统一契约：2 秒后起报百分比，常规按 ≥1%/≥2 秒平滑刷，慢任务满 10 秒强制心跳刷新
    #[test]
    fn progress_tracker_emits_unified_bar_and_10s_forced_heartbeat() {
        let lines = std::cell::RefCell::new(Vec::<String>::new());
        let log = |message: String| lines.borrow_mut().push(message);
        let mut tracker = ProgressTracker::new(1000.0, &log);

        // 头 2 秒静默
        tracker.on_line_at("out_time_us=10000000", Duration::from_millis(1500));
        assert!(lines.borrow().is_empty());

        // 满 2 秒首次出带进度条的标准行
        tracker.on_line_at("out_time_us=100000000", Duration::from_secs(2));
        assert_eq!(lines.borrow().len(), 1);
        assert!(lines.borrow()[0].starts_with("处理中 "));
        assert!(lines.borrow()[0].contains("10.0%"));
        assert!(lines.borrow()[0].contains("01:40/16:40"));

        // 涨幅不足 1% 且未满 10 秒：节流不刷
        tracker.on_line_at("out_time_us=104000000", Duration::from_secs(6));
        assert_eq!(lines.borrow().len(), 1);

        // 涨幅仍不足 1%，但距上次满 10 秒：触发 10 秒强制刷新心跳
        tracker.on_line_at("out_time_us=105000000", Duration::from_secs(12));
        assert_eq!(lines.borrow().len(), 2);
        assert!(lines.borrow()[1].contains("10.5%"));

        // 结束补发 100.0%
        tracker.on_line_at("progress=end", Duration::from_secs(15));
        assert_eq!(lines.borrow().len(), 3);
        assert!(lines.borrow()[2].contains("100.0%"));
    }
}
