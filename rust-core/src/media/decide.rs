//! 决策矩阵：业界主流「优转」的 SmartRender 判定矩阵（设计来源 docs/unicoverter-reverse.md §5）
//! 与容器兼容表。纯逻辑，不碰文件。
//!
//! 三级瀑布：①目标容器全兼容 → remux（全流拷贝，秒级，逐位一致）②视频兼容、音频不兼容 →
//! 拷视频、只重编音频 ③其余 → 全编（码率跟随源）。纯音频容器输出 → 抽音轨。
//! 旋转不否决直拷：remux 时显示矩阵随流参数原样保留，只有重编路径才需要 transpose 烤入。

use super::model::ExecParams;
use super::probe::ProbeResult;

/// 转换路径（决策瀑布的三级，外加变换与 bake 命令的路径名）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// 全流拷贝——秒级，逐位一致
    #[default]
    Remux,
    /// 拷视频 + 只重编音频
    AudioOnly,
    /// 视频重编（码率跟随源）
    Full,
    /// 音频容器输出（抽音轨）
    AudioTrack,
    /// 几何变换·零损写矩阵（编码不变）
    TransformMatrix,
    /// 几何变换·烤入（重编码）
    TransformBake,
    /// 显示元数据物理化（一级命令）
    Bake,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Remux => "remux",
            Mode::AudioOnly => "audio-only",
            Mode::Full => "full",
            Mode::AudioTrack => "audio-only-output",
            Mode::TransformMatrix => "transform-matrix",
            Mode::TransformBake => "transform-bake",
            Mode::Bake => "bake",
        }
    }
}

/// 容器的兼容白名单；None = 通配（什么都放）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContainerCompat {
    pub video: Option<&'static [&'static str]>,
    pub audio: Option<&'static [&'static str]>,
}

/// 通配：mkv 与没登记的容器（Go 对没登记的键取到零值，两个表都是 nil）
const WILDCARD: ContainerCompat = ContainerCompat {
    video: None,
    audio: None,
};

const MP4_VIDEO: &[&str] = &["h264", "hevc", "av1"];
const MP4_AUDIO: &[&str] = &["aac", "mp3", "ac3", "eac3", "alac"];
const WEBM_VIDEO: &[&str] = &["vp8", "vp9", "av1"];
const WEBM_AUDIO: &[&str] = &["opus", "vorbis"];
const FLV_VIDEO: &[&str] = &["h264", "flv1"];
const FLV_AUDIO: &[&str] = &["aac", "mp3"];
const AVI_VIDEO: &[&str] = &["mpeg4", "h264", "mjpeg"];
const AVI_AUDIO: &[&str] = &["mp3", "pcm_s16le", "ac3"];
const WMV_VIDEO: &[&str] = &["wmv2", "wmv1", "wmv3", "vc1"];
const WMV_AUDIO: &[&str] = &["wmav2", "wmav1", "mp3"];
const MPG_VIDEO: &[&str] = &["mpeg2video", "mpeg1video"];
const MPG_AUDIO: &[&str] = &["mp2", "mp3", "ac3"];
const THREEGP_VIDEO: &[&str] = &["h264", "mpeg4", "h263"];
const THREEGP_AUDIO: &[&str] = &["aac", "amr_nb"];
const OGV_VIDEO: &[&str] = &["theora", "vp8", "vp9"];
const OGV_AUDIO: &[&str] = &["opus", "vorbis"];
const MPEGTS_VIDEO: &[&str] = &["h264", "hevc", "mpeg2video"];
const MPEGTS_AUDIO: &[&str] = &["aac", "mp2", "ac3", "mp3"];
const SWF_VIDEO: &[&str] = &["flv1"];
const SWF_AUDIO: &[&str] = &["mp3"];
/// wav 里一条视频流都放不下
const NO_VIDEO: &[&str] = &[];
const WAV_AUDIO: &[&str] = &["pcm_s16le", "pcm_s24le", "pcm_f32le"];

/// 容器的兼容白名单（没登记的容器一律通配）
pub fn container_compat(container: &str) -> ContainerCompat {
    match container {
        "mp4" => ContainerCompat {
            video: Some(MP4_VIDEO),
            audio: Some(MP4_AUDIO),
        },
        "webm" => ContainerCompat {
            video: Some(WEBM_VIDEO),
            audio: Some(WEBM_AUDIO),
        },
        "flv" => ContainerCompat {
            video: Some(FLV_VIDEO),
            audio: Some(FLV_AUDIO),
        },
        "avi" => ContainerCompat {
            video: Some(AVI_VIDEO),
            audio: Some(AVI_AUDIO),
        },
        "wmv" => ContainerCompat {
            video: Some(WMV_VIDEO),
            audio: Some(WMV_AUDIO),
        },
        "mpg" => ContainerCompat {
            video: Some(MPG_VIDEO),
            audio: Some(MPG_AUDIO),
        },
        "3gp" => ContainerCompat {
            video: Some(THREEGP_VIDEO),
            audio: Some(THREEGP_AUDIO),
        },
        "ogv" => ContainerCompat {
            video: Some(OGV_VIDEO),
            audio: Some(OGV_AUDIO),
        },
        "mpegts" => ContainerCompat {
            video: Some(MPEGTS_VIDEO),
            audio: Some(MPEGTS_AUDIO),
        },
        "swf" => ContainerCompat {
            video: Some(SWF_VIDEO),
            audio: Some(SWF_AUDIO),
        },
        "wav" => ContainerCompat {
            video: Some(NO_VIDEO),
            audio: Some(WAV_AUDIO),
        },
        _ => WILDCARD,
    }
}

impl ContainerCompat {
    pub(crate) fn accepts_video(self, codec_name: &str) -> bool {
        self.video.is_none_or(|codecs| codecs.contains(&codec_name))
    }

    pub(crate) fn accepts_audio(self, codec_name: &str) -> bool {
        self.audio.is_none_or(|codecs| codecs.contains(&codec_name))
    }
}

/// 纯音频输出容器 → 目标编码名
pub const AUDIO_ONLY_TARGETS: &[(&str, &str)] = &[
    ("mp3", "mp3"),
    ("m4a", "aac"),
    ("m4r", "aac"),
    ("aac", "aac"),
    ("flac", "flac"),
    ("opus", "opus"),
    ("ogg", "opus"),
    ("wav", "pcm_s16le"),
    ("ac3", "ac3"),
    ("wma", "wmav2"),
    ("mp2", "mp2"),
    ("amr", "amr_nb"),
    ("wv", "wavpack"),
    ("aiff", "pcm_s16be"),
    ("aif", "pcm_s16be"),
    ("caf", "pcm_s16le"),
    ("dts", "dts"),
];

/// 扩展名是纯音频容器时给出目标编码名
pub fn audio_only_target_codec(target_ext: &str) -> Option<&'static str> {
    AUDIO_ONLY_TARGETS
        .iter()
        .find(|(ext, _)| *ext == target_ext)
        .map(|(_, codec)| *codec)
}

/// 字幕轨的容器兼容表（None = 全兼容）
pub fn subtitle_compat(container: &str) -> Option<&'static [&'static str]> {
    match container {
        "mp4" => Some(&["mov_text"]),
        "webm" => Some(&["webvtt"]),
        _ => None,
    }
}

/// 扩展名 → 容器键（mp4 家族归并；音频容器单列）。扩展名区分大小写——Go 同款
pub fn container_for_ext(ext: &str) -> &'static str {
    match ext {
        "mp4" | "m4v" | "mov" => "mp4",
        "mkv" => "mkv",
        "webm" => "webm",
        "avi" => "avi",
        "flv" => "flv",
        "wmv" => "wmv",
        "mpg" | "mpeg" | "vob" => "mpg",
        "ts" | "m2ts" => "mpegts",
        "swf" => "swf",
        "3gp" | "3g2" => "3gp",
        "ogv" => "ogv",
        "wav" => "wav",
        audio_target => AUDIO_ONLY_TARGETS
            .iter()
            .find(|(target_ext, _)| *target_ext == audio_target)
            .map(|(target_ext, _)| *target_ext)
            .unwrap_or(""),
    }
}

/// 转换路径决策：音频容器输出 → 抽音轨；全兼容 → remux；视频兼容音频不兼容 → 拷视频编音频；
/// 其余（含没登记的容器——安全侧）→ 全编
pub fn decide(probe: &ProbeResult, target_ext: &str) -> Mode {
    let container = container_for_ext(target_ext);
    if container.is_empty() {
        return Mode::Full;
    }
    if audio_only_target_codec(target_ext).is_some() {
        // 音频容器一律走抽音轨：视频必丢（同编码拷贝还是重编，执行层再定）
        return Mode::AudioTrack;
    }
    let compat = container_compat(container);
    let video_ok = probe
        .video
        .as_ref()
        .is_none_or(|video| compat.accepts_video(&video.codec_name));
    let audio_ok = probe
        .audio
        .as_ref()
        .is_none_or(|audio| compat.accepts_audio(&audio.codec_name));
    match (video_ok, audio_ok) {
        (true, true) => Mode::Remux,
        (true, false) => Mode::AudioOnly,
        (false, _) => Mode::Full,
    }
}

/// 音频质量旗标（码率 / 声道 / 采样率）干预时修正决策模式：同容器 remux 变成要重编音频——
/// 视频容器是「拷视频 + 重编音频」，音频容器是抽音轨；其余模式不动（音频计划在执行层按码率强制编码）
pub fn force_audio_encode(mode: Mode, probe: &ProbeResult) -> Mode {
    match (mode, probe.audio.is_some(), probe.video.is_some()) {
        (Mode::Remux, true, true) => Mode::AudioOnly,
        (Mode::Remux, true, false) => Mode::AudioTrack,
        _ => mode,
    }
}

/// 探测结果的流概况（过程日志用）：`视频:h264 音频:aac`
pub fn describe_streams(probe: &ProbeResult) -> String {
    let mut parts: Vec<String> = Vec::with_capacity(2);
    if let Some(video) = &probe.video {
        parts.push(format!("视频:{}", video.codec_name));
    }
    if let Some(audio) = &probe.audio {
        parts.push(format!("音频:{}", audio.codec_name));
    }
    if parts.is_empty() {
        return "无流".to_string();
    }
    parts.join(" ")
}

/// 兜底码率（源码率未知时）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FallbackBitrate {
    Video,
    Audio,
}

impl FallbackBitrate {
    pub fn bps(self) -> i64 {
        match self {
            FallbackBitrate::Video => 2_000_000,
            FallbackBitrate::Audio => super::plan::COMPRESS_AUDIO_CEILING,
        }
    }
}

/// 音频旗标是否生效（任一给了值）
pub fn audio_quality_active(params: &ExecParams) -> bool {
    params.audio_bitrate > 0 || params.audio_mono || params.audio_sample_rate > 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::probe::{StreamKind, StreamProbe};

    fn probe(video: Option<&str>, audio: Option<&str>) -> ProbeResult {
        let make = |kind: StreamKind, codec_name: &str| StreamProbe {
            kind,
            codec_name: codec_name.to_string(),
            ..StreamProbe::default()
        };
        let mut result = ProbeResult::default();
        if let Some(codec_name) = video {
            result.video = Some(make(StreamKind::Video, codec_name));
            result.streams.push(make(StreamKind::Video, codec_name));
        }
        if let Some(codec_name) = audio {
            result.audio = Some(make(StreamKind::Audio, codec_name));
            result.streams.push(make(StreamKind::Audio, codec_name));
        }
        result
    }

    /// 三级瀑布（Go `media_test.go` 的 TestDecide 同一组用例）
    #[test]
    fn decide_follows_the_waterfall() {
        let cases: &[(&str, Option<&str>, Option<&str>, Mode)] = &[
            // mkv 全兼容 → remux
            ("mkv", Some("h264"), Some("aac"), Mode::Remux),
            ("mkv", Some("hevc"), Some("flac"), Mode::Remux),
            // mp4：视频兼容、音频不兼容 → 拷视频编音频
            ("mp4", Some("h264"), Some("opus"), Mode::AudioOnly),
            // mp4：视频不兼容 → 全编
            ("mp4", Some("vp9"), Some("aac"), Mode::Full),
            ("mp4", Some("vp9"), Some("opus"), Mode::Full),
            // webm：h264 不兼容 → 全编
            ("webm", Some("h264"), Some("aac"), Mode::Full),
            ("webm", Some("vp9"), Some("opus"), Mode::Remux),
            // 没视频流：只看音频
            ("mp4", None, Some("aac"), Mode::Remux),
            ("mp4", None, Some("opus"), Mode::AudioOnly),
            // 纯音频容器 → 抽音轨
            ("mp3", Some("h264"), Some("aac"), Mode::AudioTrack),
            ("m4a", Some("h264"), Some("aac"), Mode::AudioTrack),
            // avi 已登记容器：h264+mp3 直拷，h264+aac 只重编音频
            ("avi", Some("h264"), Some("mp3"), Mode::Remux),
            ("avi", Some("h264"), Some("aac"), Mode::AudioOnly),
            // 没登记的容器 → 全编
            ("rmvb", Some("h264"), Some("aac"), Mode::Full),
            // 扩展名区分大小写：.MP4 不认
            ("MP4", Some("h264"), Some("aac"), Mode::Full),
            // wav 也是纯音频容器：一律抽音轨
            ("wav", Some("h264"), Some("pcm_s16le"), Mode::AudioTrack),
            ("wav", None, Some("pcm_s16le"), Mode::AudioTrack),
            ("wav", None, Some("aac"), Mode::AudioTrack),
        ];
        for (target_ext, video, audio, want) in cases {
            assert_eq!(
                decide(&probe(*video, *audio), target_ext),
                *want,
                "→ .{target_ext}（{video:?} / {audio:?}）"
            );
        }
    }

    /// mp4 家族归并；音频容器各自成键
    #[test]
    fn container_keys() {
        assert_eq!(container_for_ext("mp4"), "mp4");
        assert_eq!(container_for_ext("mov"), "mp4");
        assert_eq!(container_for_ext("m4v"), "mp4");
        assert_eq!(container_for_ext("m4a"), "m4a");
        assert_eq!(container_for_ext("ogg"), "ogg");
        assert_eq!(container_for_ext("avi"), "avi");
        assert_eq!(container_for_ext("flv"), "flv");
        assert_eq!(container_for_ext("m4r"), "m4r");
        assert_eq!(container_for_ext("rmvb"), "");
        assert_eq!(audio_only_target_codec("ogg"), Some("opus"));
        assert_eq!(audio_only_target_codec("wav"), Some("pcm_s16le"));
        assert_eq!(audio_only_target_codec("mp4"), None);
    }

    #[test]
    fn subtitle_tables() {
        assert_eq!(subtitle_compat("mp4"), Some(&["mov_text"][..]));
        assert_eq!(subtitle_compat("webm"), Some(&["webvtt"][..]));
        assert_eq!(subtitle_compat("mkv"), None);
        assert_eq!(subtitle_compat("avi"), None);
    }

    /// 音频旗标只在 remux 上改模式
    #[test]
    fn audio_flags_force_reencode_only_on_remux() {
        assert_eq!(
            force_audio_encode(Mode::Remux, &probe(Some("h264"), Some("aac"))),
            Mode::AudioOnly
        );
        assert_eq!(
            force_audio_encode(Mode::Remux, &probe(None, Some("aac"))),
            Mode::AudioTrack
        );
        // 没有音频流：无从重编
        assert_eq!(
            force_audio_encode(Mode::Remux, &probe(Some("h264"), None)),
            Mode::Remux
        );
        assert_eq!(
            force_audio_encode(Mode::Full, &probe(None, Some("aac"))),
            Mode::Full
        );
    }

    #[test]
    fn stream_summary() {
        assert_eq!(
            describe_streams(&probe(Some("h264"), Some("aac"))),
            "视频:h264 音频:aac"
        );
        assert_eq!(describe_streams(&probe(None, None)), "无流");
    }
}
