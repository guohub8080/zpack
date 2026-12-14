//! `media info` 分析层：探测事实 + 确定性压缩建议——AI / 用户先读报告再挑旗标。
//! 建议规则全部可单测：代际收益系数、像素密度保持、码率健康度、音频阶梯。

use crate::contract::json::Json;

use super::bake::bakeable_kinds;
use super::directives::{display_dims, fit_within_box};
use super::plan::COMPRESS_AUDIO_CEILING;
use super::probe::{ProbeResult, StreamKind, StreamProbe};

/// 体检报告（stdout JSON 的数据源）
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InfoReport {
    /// 容器名（逗号分隔的名字表里取第一个：mov / matroska / webm / …）
    pub format: String,
    pub duration_seconds: f64,
    pub size_bytes: i64,
    pub rotation: i32,
    pub video: Option<InfoStream>,
    pub audio: Option<InfoStream>,
    pub suggestions: Vec<InfoAdvice>,
    /// 可烤显示元数据清单（`media bake` 的作用面）
    pub bakeable: Vec<&'static str>,
}

/// 单流事实
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InfoStream {
    pub codec: String,
    pub bitrate: i64,
    pub width: i64,
    pub height: i64,
    pub fps: f64,
    pub sar_num: i64,
    pub sar_den: i64,
    /// limited / full；空 = 未知
    pub color_range: String,
    /// bt709 / bt2020nc / unknown / …
    pub color_space: String,
    /// smpte2084（PQ）/ arib-std-b67（HLG）/ bt709（SDR）；空 = 其余
    pub transfer: String,
    /// 变帧率
    pub is_vfr: bool,
    pub sample_rate: i64,
    pub channels: i64,
}

impl InfoStream {
    /// 键序 = Go 结构体的声明序；空字符串省略，数字与布尔值零值照出（`encoding/json/v2` 的口径）
    pub fn to_json(&self) -> Json {
        let mut fields: Vec<(&'static str, Json)> = vec![
            ("codec", Json::str(self.codec.clone())),
            ("bitrate", Json::Int(self.bitrate)),
            ("width", Json::Int(self.width)),
            ("height", Json::Int(self.height)),
            ("fps", Json::Float(self.fps)),
            ("sar_num", Json::Int(self.sar_num)),
            ("sar_den", Json::Int(self.sar_den)),
        ];
        for (key, value) in [
            ("color_range", &self.color_range),
            ("color_space", &self.color_space),
            ("transfer", &self.transfer),
        ] {
            if !value.is_empty() {
                fields.push((key, Json::str(value.clone())));
            }
        }
        fields.push(("is_vfr", Json::Bool(self.is_vfr)));
        fields.push(("sample_rate", Json::Int(self.sample_rate)));
        fields.push(("channels", Json::Int(self.channels)));
        Json::object(fields)
    }
}

/// 单条压缩建议（机器可执行：kind 对应旗标策略）
#[derive(Debug, Clone, PartialEq)]
pub struct InfoAdvice {
    /// bakeable / resolution / aspect-ratio / codec-generation / bitrate-inflated / audio
    pub kind: &'static str,
    /// 执行序（1 = bake 先行，2 = 几何 / 码率，3 = 换码最后）
    pub order: i64,
    /// 对应的 zpack 旗标（没有就是 None）
    pub flag: Option<&'static str>,
    pub note: String,
    /// 预计输出 / 原始（0 = 不可估）
    pub estimated_ratio: f64,
}

impl InfoAdvice {
    fn to_json(&self) -> Json {
        let mut fields: Vec<(&'static str, Json)> = vec![
            ("kind", Json::str(self.kind)),
            ("order", Json::Int(self.order)),
        ];
        if let Some(flag) = self.flag {
            fields.push(("flag", Json::str(flag)));
        }
        fields.push(("note", Json::str(self.note.clone())));
        fields.push(("estimated_ratio", Json::Float(self.estimated_ratio)));
        Json::object(fields)
    }
}

/// 建议的执行档位
const ORDER_BAKE_FIRST: i64 = 1;
const ORDER_GEOMETRY_OR_BITRATE: i64 = 2;
const ORDER_CODEC_LAST: i64 = 3;

/// 编码代际（越大越新；代际差 = 可收割的效率）。表外的老编码按 0 算
const CODEC_GENERATIONS: &[(&str, i64)] = &[
    ("mpeg2video", 0),
    ("mpeg4", 0),
    ("vp8", 1),
    ("h264", 1),
    ("vp9", 2),
    ("hevc", 2),
    ("av1", 3),
];

/// 「建议换 hevc」的代际门槛：这一代及更老的源才建议
const HEVC_ADVICE_GENERATION_CEILING: i64 = 1;

/// h264 → hevc 同画质的输出 / 原始（约省 45%）
const H264_TO_HEVC_RATIO: f64 = 0.55;

/// 分辨率建议的落点：1080p 适配框
const ADVICE_BOX: (i64, i64) = (1920, 1080);

/// 码率密度（每像素每帧比特）超过它算明显虚高
const BITS_PER_PIXEL_CEILING: f64 = 0.25;

/// 探测事实 → 体检报告 + 建议
pub fn build_info_report(probe: &ProbeResult) -> InfoReport {
    let mut format_name = probe.format_name.as_str();
    // 容器名可能逗号串联多个后缀（`mov,mp4,m4a,3gp,3g2,mj2`）——取首个
    if let Some(comma_idx) = format_name.find(',') {
        format_name = &format_name[..comma_idx];
    }
    InfoReport {
        format: format_name.to_string(),
        duration_seconds: probe.duration_seconds,
        size_bytes: probe.size_bytes,
        rotation: probe.rotation,
        video: probe.video.as_ref().map(InfoStream::from_probe),
        audio: probe.audio.as_ref().map(InfoStream::from_probe),
        suggestions: analyze_compression(probe),
        bakeable: bakeable_kinds(probe),
    }
}

impl InfoStream {
    fn from_probe(stream: &StreamProbe) -> Self {
        InfoStream {
            codec: stream.codec_name.clone(),
            bitrate: stream.bitrate,
            width: stream.width,
            height: stream.height,
            fps: stream.framerate,
            sar_num: stream.sar_num,
            sar_den: stream.sar_den,
            color_range: stream.color_range_name.clone(),
            color_space: stream.color_space_name.clone(),
            transfer: stream.transfer_name.clone(),
            is_vfr: stream.is_vfr,
            sample_rate: stream.sample_rate,
            channels: stream.channels,
        }
    }
}

/// `media info` 的输出载荷（键序 = Go 结构体的声明序）
pub fn info_json(input: &str, report: &InfoReport) -> Json {
    // 显示尺寸 = 存储 × SAR，±90° 对调（SAR 是可烤元数据）；没有视频流就是 0x0
    let mut probe = ProbeResult {
        rotation: report.rotation,
        ..ProbeResult::default()
    };
    if let Some(video) = &report.video {
        probe.video = Some(StreamProbe {
            kind: StreamKind::Video,
            width: video.width,
            height: video.height,
            sar_num: video.sar_num,
            sar_den: video.sar_den,
            ..StreamProbe::default()
        });
    }
    let (display_width, display_height) = display_dims(&probe);
    Json::object(vec![
        ("input", Json::str(input)),
        ("format", Json::str(report.format.clone())),
        ("duration_seconds", Json::Float(report.duration_seconds)),
        ("size_bytes", Json::Int(report.size_bytes)),
        // 恒显示（0 = 无旋转）——缺字段的歧义比冗余糟
        ("rotation", Json::Int(report.rotation as i64)),
        ("display_width", Json::Int(display_width)),
        ("display_height", Json::Int(display_height)),
        (
            "video",
            report
                .video
                .as_ref()
                .map_or(Json::Null, InfoStream::to_json),
        ),
        (
            "audio",
            report
                .audio
                .as_ref()
                .map_or(Json::Null, InfoStream::to_json),
        ),
        (
            "suggestions",
            Json::Array(report.suggestions.iter().map(InfoAdvice::to_json).collect()),
        ),
        (
            "bakeable",
            Json::Array(
                report
                    .bakeable
                    .iter()
                    .map(|kind| Json::str(*kind))
                    .collect(),
            ),
        ),
    ])
}

/// 压缩建议规则（确定性，逐条可测）：
/// ① 分辨率：高度超 1080p 且建议 `--screen 1080p`（像素密度不变，预计比例 = 像素比）
/// ② 像素宽高比：非方像素——缩放路径自动归一
/// ③ 代际：h264 / vp8 / 更老的源建议 `--codec hevc`（预计 0.55）
/// ④ 码率虚高：bpp > 0.25（同代编码器下明显超量）→ 质量压缩即省
/// ⑤ 音频：> 128k 建议降 128k（compress 会做，提示即可）
///
/// 按 order 稳定排序（bake 先行 → 几何 / 码率 → 换码最后）
pub fn analyze_compression(probe: &ProbeResult) -> Vec<InfoAdvice> {
    let mut advice: Vec<InfoAdvice> = Vec::new();
    let kinds = bakeable_kinds(probe);
    if !kinds.is_empty() {
        advice.push(InfoAdvice {
            kind: "bakeable",
            order: ORDER_BAKE_FIRST,
            flag: None,
            note: format!(
                "含可烤显示元数据 {}——`zpack media bake` 一键物理化（先烤再裁剪/缩放，坐标系才正确）",
                go_string_list(&kinds)
            ),
            estimated_ratio: 0.0,
        });
    }
    let Some(video) = &probe.video else {
        if let Some(audio) = &probe.audio
            && audio.bitrate > COMPRESS_AUDIO_CEILING
        {
            advice.push(audio_advice(audio.bitrate, true));
        }
        return advice;
    };

    // ① 分辨率收割：超 1080p → --screen 1080p（像素密度保持，观感不变）
    if video.height > ADVICE_BOX.1 {
        let (target_width, target_height) =
            fit_within_box(video.width, video.height, ADVICE_BOX.0, ADVICE_BOX.1);
        if target_width > 0 {
            advice.push(InfoAdvice {
                kind: "resolution",
                order: ORDER_GEOMETRY_OR_BITRATE,
                flag: Some("--screen 1080p"),
                note: format!(
                    "{}x{} 超 1080p 常见屏幕；降至 {}x{} 像素密度不变（观看于 1080p 屏观感无损）",
                    video.width, video.height, target_width, target_height
                ),
                estimated_ratio: (target_width * target_height) as f64
                    / (video.width * video.height).max(1) as f64,
            });
        }
    }

    // ② 像素宽高比（可烤元数据）：非方像素
    if video.sar_num > 0 && video.sar_den > 0 && video.sar_num != video.sar_den {
        let display_width = video.width * video.sar_num / video.sar_den;
        advice.push(InfoAdvice {
            kind: "aspect-ratio",
            order: ORDER_BAKE_FIRST,
            flag: None,
            note: format!(
                "非方像素 SAR {}:{}（存储 {}x{} 显示 {}x{}）；缩放路径自动归一方像素",
                video.sar_num,
                video.sar_den,
                video.width,
                video.height,
                display_width,
                video.height
            ),
            estimated_ratio: 0.0,
        });
    }

    // ③ 代际收割：h264 / vp8 / 更老 → hevc
    if codec_generation(&video.codec_name) <= HEVC_ADVICE_GENERATION_CEILING {
        advice.push(InfoAdvice {
            kind: "codec-generation",
            order: ORDER_CODEC_LAST,
            flag: Some("--codec hevc"),
            note: format!(
                "源为 {}；转 hevc 同画质约省 45%（播放环境支持 HEVC 时建议）",
                video.codec_name
            ),
            estimated_ratio: H264_TO_HEVC_RATIO,
        });
    }

    // ④ 码率健康度：bpp > 0.25 → 明显虚高
    if video.framerate > 0.0 && video.width > 0 && video.height > 0 && video.bitrate > 0 {
        let bits_per_pixel =
            video.bitrate as f64 / (video.width * video.height) as f64 / video.framerate;
        if bits_per_pixel > BITS_PER_PIXEL_CEILING {
            advice.push(InfoAdvice {
                kind: "bitrate-inflated",
                order: ORDER_GEOMETRY_OR_BITRATE,
                flag: None,
                note: format!(
                    "码率密度 {bits_per_pixel:.2} bpp 明显偏高（1080p30 健康区间约 0.08-0.15）；质量压缩即可显著瘦身"
                ),
                estimated_ratio: 0.0,
            });
        }
    }

    // ⑤ 音频
    if let Some(audio) = &probe.audio
        && audio.bitrate > COMPRESS_AUDIO_CEILING
    {
        advice.push(audio_advice(audio.bitrate, false));
    }
    advice.sort_by_key(|item| item.order);
    advice
}

/// 音频阶梯建议。纯音频输入时给出可估的比例（= 128k / 源码率）
fn audio_advice(source_bitrate: i64, with_ratio: bool) -> InfoAdvice {
    InfoAdvice {
        kind: "audio",
        order: ORDER_GEOMETRY_OR_BITRATE,
        flag: None,
        note: format!(
            "音频 {} kbps 高于 128k 常用档，压缩将降至 128k",
            source_bitrate / 1000
        ),
        estimated_ratio: if with_ratio {
            COMPRESS_AUDIO_CEILING as f64 / source_bitrate.max(1) as f64
        } else {
            0.0
        },
    }
}

fn codec_generation(codec_name: &str) -> i64 {
    CODEC_GENERATIONS
        .iter()
        .find(|(name, _)| *name == codec_name)
        .map_or(0, |(_, generation)| *generation)
}

/// Go `%v` 打印字符串切片的写法：`[rotation sar]`
fn go_string_list(items: &[&str]) -> String {
    format!("[{}]", items.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn probe(
        codec: &str,
        width: i64,
        height: i64,
        framerate: f64,
        bitrate: i64,
        audio_bitrate: i64,
    ) -> ProbeResult {
        let video = StreamProbe {
            kind: StreamKind::Video,
            codec_name: codec.to_string(),
            width,
            height,
            framerate,
            bitrate,
            color_space_name: "unknown".to_string(),
            ..StreamProbe::default()
        };
        let mut result = ProbeResult {
            video: Some(video.clone()),
            streams: vec![video],
            ..ProbeResult::default()
        };
        if audio_bitrate > 0 {
            let audio = StreamProbe {
                kind: StreamKind::Audio,
                codec_name: "aac".to_string(),
                bitrate: audio_bitrate,
                ..StreamProbe::default()
            };
            result.audio = Some(audio.clone());
            result.streams.push(audio);
        }
        result
    }

    fn kinds(advice: &[InfoAdvice]) -> Vec<&'static str> {
        advice.iter().map(|item| item.kind).collect()
    }

    /// Go `media_test.go` 的 TestAnalyzeCompression
    #[test]
    fn analyze_rules() {
        // 4K h264：分辨率 + 代际两条（顺序：几何 / 码率在前，换码在后）
        let advice = analyze_compression(&probe("h264", 3840, 2160, 30.0, 24_000_000, 128_000));
        assert_eq!(kinds(&advice), vec!["resolution", "codec-generation"]);
        assert_eq!(advice[0].flag, Some("--screen 1080p"));
        assert!((advice[0].estimated_ratio - 0.25).abs() < 1e-9);
        assert_eq!(advice[1].estimated_ratio, 0.55);

        // 1080p hevc 健康码率：无建议
        assert!(analyze_compression(&probe("hevc", 1920, 1080, 30.0, 6_000_000, 0)).is_empty());

        // 码率虚高：1080p30 40Mbps → bpp=0.64
        let advice = analyze_compression(&probe("hevc", 1920, 1080, 30.0, 40_000_000, 0));
        assert_eq!(kinds(&advice), vec!["bitrate-inflated"]);
        assert!(
            advice[0].note.starts_with("码率密度 0.64 bpp"),
            "{}",
            advice[0].note
        );

        // 纯音频高码率：只有音频一条，带比例
        let audio_only = ProbeResult {
            audio: Some(StreamProbe {
                kind: StreamKind::Audio,
                bitrate: 320_000,
                ..StreamProbe::default()
            }),
            ..ProbeResult::default()
        };
        let advice = analyze_compression(&audio_only);
        assert_eq!(kinds(&advice), vec!["audio"]);
        assert_eq!(
            advice[0].note,
            "音频 320 kbps 高于 128k 常用档，压缩将降至 128k"
        );
        assert_eq!(advice[0].estimated_ratio, 0.4);

        // 有视频时音频建议不带比例
        let advice = analyze_compression(&probe("av1", 1280, 720, 30.0, 1_000_000, 320_000));
        assert_eq!(kinds(&advice), vec!["audio"]);
        assert_eq!(advice[0].estimated_ratio, 0.0);
    }

    /// 排序：bake 先行 → 非方像素 → 分辨率 / 码率 / 音频（保持出现序）→ 换码最后
    #[test]
    fn advice_is_ordered_by_execution_step() {
        let mut source = probe("h264", 3840, 2160, 30.0, 100_000_000, 320_000);
        source.rotation = -90;
        if let Some(video) = source.video.as_mut() {
            video.sar_num = 16;
            video.sar_den = 15;
        }
        let advice = analyze_compression(&source);
        assert_eq!(
            kinds(&advice),
            vec![
                "bakeable",
                "aspect-ratio",
                "resolution",
                "bitrate-inflated",
                "audio",
                "codec-generation"
            ]
        );
        assert_eq!(
            advice[0].note,
            "含可烤显示元数据 [rotation sar]——`zpack media bake` 一键物理化（先烤再裁剪/缩放，坐标系才正确）"
        );
        assert_eq!(
            advice[1].note,
            "非方像素 SAR 16:15（存储 3840x2160 显示 4096x2160）；缩放路径自动归一方像素"
        );
    }

    /// 未知 / 老编码按第 0 代算：照样建议换 hevc；vp9 / av1 不建议
    #[test]
    fn codec_generation_table() {
        for name in ["mpeg4", "prores", "somecodec"] {
            assert_eq!(
                kinds(&analyze_compression(&probe(
                    name, 640, 360, 25.0, 500_000, 0
                ))),
                vec!["codec-generation"],
                "{name}"
            );
        }
        for name in ["vp9", "av1"] {
            assert!(
                analyze_compression(&probe(name, 640, 360, 25.0, 500_000, 0)).is_empty(),
                "{name}"
            );
        }
    }

    /// 流事实与报告的 JSON：键序、零值照出、空字符串省略
    #[test]
    fn json_shapes() {
        let report = build_info_report(&probe(
            "h264",
            1280,
            720,
            29.97002997002997,
            2_639_876,
            128_000,
        ));
        let payload = info_json("/a/b.mp4", &report).encode();
        assert_eq!(
            payload,
            r#"{"input":"/a/b.mp4","format":"","duration_seconds":0,"size_bytes":0,"rotation":0,"display_width":1280,"display_height":720,"video":{"codec":"h264","bitrate":2639876,"width":1280,"height":720,"fps":29.97002997002997,"sar_num":0,"sar_den":0,"color_space":"unknown","is_vfr":false,"sample_rate":0,"channels":0},"audio":{"codec":"aac","bitrate":128000,"width":0,"height":0,"fps":0,"sar_num":0,"sar_den":0,"is_vfr":false,"sample_rate":0,"channels":0},"suggestions":[{"kind":"codec-generation","order":3,"flag":"--codec hevc","note":"源为 h264；转 hevc 同画质约省 45%（播放环境支持 HEVC 时建议）","estimated_ratio":0.55}],"bakeable":[]}"#
        );

        // 纯音频：video 是 null，显示尺寸 0x0
        let audio_only = ProbeResult {
            duration_seconds: 5.0,
            size_bytes: 83_231,
            format_name: "mov,mp4,m4a,3gp,3g2,mj2".to_string(),
            audio: Some(StreamProbe {
                kind: StreamKind::Audio,
                codec_name: "aac".to_string(),
                bitrate: 129_886,
                sample_rate: 44_100,
                channels: 1,
                ..StreamProbe::default()
            }),
            ..ProbeResult::default()
        };
        let payload = info_json("/a/b.m4a", &build_info_report(&audio_only)).encode();
        assert_eq!(
            payload,
            r#"{"input":"/a/b.m4a","format":"mov","duration_seconds":5,"size_bytes":83231,"rotation":0,"display_width":0,"display_height":0,"video":null,"audio":{"codec":"aac","bitrate":129886,"width":0,"height":0,"fps":0,"sar_num":0,"sar_den":0,"is_vfr":false,"sample_rate":44100,"channels":1},"suggestions":[{"kind":"audio","order":2,"note":"音频 129 kbps 高于 128k 常用档，压缩将降至 128k","estimated_ratio":0.9854795743960089}],"bakeable":[]}"#
        );
    }
}
