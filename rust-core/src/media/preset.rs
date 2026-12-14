//! 预设库：平台 / 设备档位（官方公开规格整理，见 `presets.json` 的 source_note）。
//! 社区共建 = 直接改 JSON 提 PR。JSON 与 Go 侧的 `media/presets.json` 是同一份内容，
//! Go 的媒体家族退役后删那边。

use std::sync::OnceLock;

use crate::contract::gopath;
use crate::tools::json::{JsonValue, parse_json};

use super::directives::{display_dims, fit_within_box};
use super::model::ExecParams;
use super::probe::ProbeResult;

/// 单个设备 / 平台预设
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preset {
    pub id: String,
    pub name: String,
    pub group: String,
    /// 目标扩展名（mp4 / mkv / …）
    pub container: String,
    /// 0 = 跟随源；>0 = 适配上限（只降不升、保比例）
    pub width: i64,
    pub height: i64,
    /// 0 = 跟随源；>0 = 上限（源超 1.1× 强制重编）
    pub video_bitrate: i64,
    /// 0 = 默认 128k
    pub audio_bitrate: i64,
    /// >0 = messaging 类压缩目标上限
    pub max_size_bytes: i64,
    pub note: String,
}

/// 预设码率档的容差：源码率超过它的 1.1 倍才算超预算
const BITRATE_HEADROOM_PERCENT: i64 = 110;

const PRESETS_DOCUMENT: &str = include_str!("presets.json");

static REGISTRY: OnceLock<Vec<Preset>> = OnceLock::new();

/// 全部预设，按 ID 排序（分组列出时组内因此有序——稳定输出）
pub fn presets() -> &'static [Preset] {
    REGISTRY.get_or_init(|| {
        let mut list = parse_presets(PRESETS_DOCUMENT).expect("内嵌的预设文件损坏");
        list.sort_by(|left, right| left.id.cmp(&right.id));
        list
    })
}

/// 预设总数
pub fn preset_count() -> usize {
    presets().len()
}

/// 按 ID 查预设
pub fn lookup_preset(id: &str) -> Option<&'static Preset> {
    presets().iter().find(|preset| preset.id == id)
}

fn parse_presets(document: &str) -> Result<Vec<Preset>, String> {
    let root = parse_json(document.as_bytes()).map_err(|err| err.to_string())?;
    let mut list = Vec::new();
    for (id, fields) in match root.get("presets") {
        Some(JsonValue::Object(entries)) => entries.iter(),
        _ => return Err("缺 presets".to_string()),
    } {
        let text = |key: &str| match fields.get(key) {
            Some(JsonValue::Str(value)) => value.clone(),
            _ => String::new(),
        };
        let number = |key: &str| match fields.get(key) {
            Some(JsonValue::Number(value)) => *value as i64,
            _ => 0,
        };
        list.push(Preset {
            id: id.clone(),
            name: text("name"),
            group: text("group"),
            container: text("container"),
            width: number("width"),
            height: number("height"),
            video_bitrate: number("video_bitrate"),
            audio_bitrate: number("audio_bitrate"),
            max_size_bytes: number("max_size_bytes"),
            note: text("note"),
        });
    }
    Ok(list)
}

/// 输出路径的扩展名（不含点；没有就是空串）——只看文件名里的最后一个点
pub fn container_ext_of(path: &str) -> &str {
    gopath::ext(path).strip_prefix('.').unwrap_or("")
}

/// 预设 → 执行参数：缩放目标 + 码率上限。返回更新后的参数与是否需要全编
pub fn apply_preset_to_params(
    preset: &Preset,
    probe: &ProbeResult,
    mut params: ExecParams,
) -> (ExecParams, bool) {
    let mut needs_full = false;
    // 码率超限 1.1× → 强制重编（源画质超预算）
    if preset.video_bitrate > 0
        && probe.video.as_ref().is_some_and(|video| {
            video.bitrate > preset.video_bitrate * BITRATE_HEADROOM_PERCENT / 100
        })
    {
        needs_full = true;
    }
    // 尺寸超框 → 需要缩放 → 必须重编（±90° 按显示尺寸适配）
    if probe.video.is_some() && preset.width > 0 && preset.height > 0 {
        let (source_width, source_height) = display_dims(probe);
        let (target_width, target_height) =
            fit_within_box(source_width, source_height, preset.width, preset.height);
        if target_width > 0 {
            params.scale_width = target_width;
            params.scale_height = target_height;
            needs_full = true;
        }
    }
    if preset.video_bitrate > 0 && needs_full {
        params.video_bitrate = preset.video_bitrate;
    }
    if preset.audio_bitrate > 0 {
        params.audio_bitrate = preset.audio_bitrate;
    }
    // 重编时烤入源旋转——漏了则降档重编丢矩阵，竖拍输出躺倒
    params.rotation = probe.rotation;
    (params, needs_full)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::probe::{StreamKind, StreamProbe};

    /// 八档起步集都在，数值与 presets.json 一致（Go `media_test.go` 的 TestPresets）
    #[test]
    fn registry_matches_the_document() {
        assert_eq!(preset_count(), 8);
        let youtube = lookup_preset("youtube").expect("youtube 在");
        assert_eq!(youtube.group, "social");
        assert_eq!(youtube.container, "mp4");
        assert_eq!((youtube.width, youtube.height), (1920, 1080));
        assert_eq!(youtube.video_bitrate, 8_000_000);
        assert_eq!(youtube.audio_bitrate, 128_000);
        assert_eq!(youtube.max_size_bytes, 0);

        let discord = lookup_preset("discord").expect("discord 在");
        assert_eq!(discord.max_size_bytes, 25_000_000);
        assert_eq!(discord.video_bitrate, 0);
        // 抖音竖屏
        let douyin = lookup_preset("douyin").expect("douyin 在");
        assert_eq!((douyin.width, douyin.height), (1080, 1920));
        assert!(lookup_preset("nosuch").is_none());

        // 按 ID 排序：分组列出时组内有序
        let ids: Vec<&str> = presets().iter().map(|preset| preset.id.as_str()).collect();
        let mut sorted = ids.clone();
        sorted.sort();
        assert_eq!(ids, sorted);
    }

    fn video_probe(width: i64, height: i64, bitrate: i64, rotation: i32) -> ProbeResult {
        let video = StreamProbe {
            kind: StreamKind::Video,
            width,
            height,
            bitrate,
            ..StreamProbe::default()
        };
        ProbeResult {
            video: Some(video.clone()),
            streams: vec![video],
            rotation,
            ..ProbeResult::default()
        }
    }

    /// 码率超限 1.1× 或尺寸超框 → 全编；重编时码率取预设、旋转照记
    #[test]
    fn preset_params() {
        let youtube = lookup_preset("youtube").unwrap();
        // 4K 20Mbps 源：两项都超 → 缩到 1080p、码率 8M
        let (params, needs_full) = apply_preset_to_params(
            youtube,
            &video_probe(3840, 2160, 20_000_000, 0),
            ExecParams::default(),
        );
        assert!(needs_full);
        assert_eq!((params.scale_width, params.scale_height), (1920, 1080));
        assert_eq!(params.video_bitrate, 8_000_000);
        assert_eq!(params.audio_bitrate, 128_000);

        // 1080p 8M 源：都没超 → 不重编，码率跟随源
        let (params, needs_full) = apply_preset_to_params(
            youtube,
            &video_probe(1920, 1080, 8_000_000, 0),
            ExecParams::default(),
        );
        assert!(!needs_full);
        assert_eq!(params.video_bitrate, 0);
        assert_eq!((params.scale_width, params.scale_height), (0, 0));

        // 码率恰好是上限的 1.1 倍：不算超
        let (_, needs_full) = apply_preset_to_params(
            youtube,
            &video_probe(1920, 1080, 8_800_000, 0),
            ExecParams::default(),
        );
        assert!(!needs_full);

        // 竖拍源按显示尺寸适配：2160x3840 → 608x1080
        let (params, needs_full) = apply_preset_to_params(
            youtube,
            &video_probe(3840, 2160, 20_000_000, -90),
            ExecParams::default(),
        );
        assert!(needs_full);
        assert_eq!((params.scale_width, params.scale_height), (608, 1080));
        assert_eq!(params.rotation, -90);

        // 没有码率档的预设（messaging 类）：超框也只缩放、不定码率
        let discord = lookup_preset("discord").unwrap();
        let (params, needs_full) = apply_preset_to_params(
            discord,
            &video_probe(3840, 2160, 20_000_000, 0),
            ExecParams::default(),
        );
        assert!(needs_full);
        assert_eq!(params.video_bitrate, 0);
    }

    #[test]
    fn extension_of_output_path() {
        assert_eq!(container_ext_of("/a/b/out.mp4"), "mp4");
        assert_eq!(container_ext_of("clip.webm"), "webm");
        assert_eq!(container_ext_of("/a.b/noext"), "");
        assert_eq!(container_ext_of("/a.b/c.mp4"), "mp4");
    }
}
