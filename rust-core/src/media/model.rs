//! 媒体家族（media / audio）的模型：探测结果、执行参数、结果、正交指令。
//!
//! 引擎是本二进制自带的官方 FFmpeg：探测走 ffprobe 的 JSON 报告，转码由 ffmpeg 命令行完成。
//! 这一层只放数据形状，决策在 `decide` / `plan` / `directives` / `preset` / `transform` / `bake` / `info`，
//! 执行在 `ffmpeg`。错误经 [`crate::archive::EngineError`] 返回，不碰 stdout、不退出进程。

use super::decide::Mode;

/// 正交指令（`--screen` / `--codec` / `--bake` 与音频质量旗标；零值 = 未启用）
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Options {
    pub screen: String,
    pub codec: String,
    /// 目标音频码率 bps（>0 = 同格式也强制重编码）
    pub audio_bitrate: i64,
    /// 单声道（体积约减半）
    pub mono: bool,
    /// 采样率 Hz（0 = 跟随源）
    pub sample_rate: i64,
    /// 自定义恒定质量 CRF（0..=51；None = 引擎默认）
    pub crf: Option<u8>,
    /// 两遍编码（2-Pass，提升压缩率与码率精准度）
    pub two_pass: bool,
    /// GPU 硬件加速策略（空 / off / auto / nvenc / qsv / amf / videotoolbox / mf）
    pub hwaccel: String,
    /// 单遍转码/压缩时同步把可烤显示元数据（旋转 / SAR / VFR / HDR）物理固化进像素
    pub bake: bool,
}

/// 流在执行时的去向
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StreamAction {
    /// 流拷贝（不重编）
    Copy,
    /// 重编码
    Encode,
    /// 丢弃（音频容器输出时的视频、容器不放的字幕）
    Drop,
    /// 没有这一类流
    #[default]
    None,
}

impl StreamAction {
    pub fn as_str(self) -> &'static str {
        match self {
            StreamAction::Copy => "copy",
            StreamAction::Encode => "encode",
            StreamAction::Drop => "drop",
            StreamAction::None => "none",
        }
    }
}

/// 执行结果（CLI 契约层数据源）
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ExecResult {
    pub mode: Option<Mode>,
    pub video_action: StreamAction,
    /// 目标视频编码名（copy 时 = 源名；没有视频流时为空）
    pub video_codec: String,
    pub audio_action: StreamAction,
    pub audio_codec: String,
    /// 实际生效码率 bps（copy = 源码率）
    pub video_bitrate: i64,
    pub audio_bitrate: i64,
    /// 实际落地的目标采样率（重编且给了采样率时；编码器不认原值时是对齐后的）
    pub audio_sample_rate: i64,
    pub output_bytes: i64,
    /// 预设压缩：源已符合上限走了直拷贝
    pub already_fit: bool,
    /// bake 命令：实际烤入的种类（无可烤 = 空）
    pub baked: Vec<String>,
}

impl ExecResult {
    pub fn new() -> Self {
        Self::default()
    }
}

/// 执行参数：决策层算出来、交给 ffmpeg 命令行的值（码率 0 = 跟随源 / 默认；缩放 0 = 原尺寸）
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExecParams {
    pub video_bitrate: i64,
    pub audio_bitrate: i64,
    /// 单声道目标（混音下变换）
    pub audio_mono: bool,
    /// 采样率目标（0 = 跟随源）
    pub audio_sample_rate: i64,
    pub scale_width: i64,
    pub scale_height: i64,
    /// 目标视频编码名（空 = 容器默认；h264 / hevc / vp9 / av1）
    pub video_codec: String,
    /// 重编时烤入的旋转角（顺时针度数，与 [`crate::media::probe::ProbeResult::rotation`] 同号）
    pub rotation: i32,
    /// 显式前置视频滤镜段（几何变换命令用；排在 rotation 的 transpose 之后）
    pub video_filter: String,
    /// 矩阵写入角度（transform-matrix 路径，顺时针度数）
    pub write_matrix_angle: i32,
    pub has_matrix_write: bool,
    /// 自定义恒定质量 CRF（None = 缺省）
    pub crf: Option<u8>,
    /// 两遍编码
    pub two_pass: bool,
    /// GPU 硬件加速策略（空 / off / auto / nvenc / qsv / amf / videotoolbox / mf）
    pub hwaccel: String,
}
