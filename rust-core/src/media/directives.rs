//! 正交指令：`--screen`（尺寸上限）与 `--codec`（编码代际）——任何模式可叠加。
//! 与决策矩阵的协作规则：需要缩放或换码且与源不同 → 强制全编。
//! `media info` 的 `suggestions[].flag` 直接对应这里的旗标。

use super::decide::{container_compat, container_for_ext};
use super::model::ExecParams;
use super::probe::ProbeResult;

/// 屏幕档位 → 适配框（只降不升、保比例）
pub const SCREEN_BOXES: &[(&str, i64, i64)] = &[
    ("2160p", 3840, 2160),
    ("1440p", 2560, 1440),
    ("1080p", 1920, 1080),
    ("720p", 1280, 720),
    ("480p", 854, 480),
    ("360p", 640, 360),
];

/// 支持的 `--codec` 值（容器兼容性另由决策矩阵的白名单校验）
pub const SCREEN_CODEC_NAMES: &[&str] = &["h264", "hevc", "vp9", "av1"];

/// 校验 `--screen` 档位
pub fn validate_screen(name: &str) -> Result<(i64, i64), String> {
    SCREEN_BOXES
        .iter()
        .find(|(level, _, _)| *level == name)
        .map(|(_, width, height)| (*width, *height))
        .ok_or_else(|| format!("--screen 支持 2160p/1440p/1080p/720p/480p/360p，收到: {name}"))
}

/// 校验 `--codec` 编码名（且须与输出容器兼容）；空 = 未启用，直接放行
pub fn validate_codec(name: &str, target_ext: &str) -> Result<(), String> {
    if name.is_empty() {
        return Ok(());
    }
    if !SCREEN_CODEC_NAMES.contains(&name) {
        return Err(format!("--codec 支持 h264/hevc/vp9/av1，收到: {name}"));
    }
    let container = container_for_ext(target_ext);
    // 没登记的容器按决策矩阵的安全侧处理
    if container.is_empty() {
        return Ok(());
    }
    let compat = container_compat(container);
    let Some(accepted) = compat.video else {
        return Ok(());
    };
    if accepted.contains(&name) {
        return Ok(());
    }
    // 接受的编码按字母序列出（表是按代际登记的，不是字母序）
    let mut accepted_names: Vec<&str> = accepted.to_vec();
    accepted_names.sort_unstable();
    Err(format!(
        "--codec {name} 与容器 {container} 不兼容（该容器接受: {}）",
        accepted_names.join("/")
    ))
}

/// 指令叠加：`--screen` 给出缩放目标，`--codec` 覆盖目标编码。返回更新后的参数与是否需要全编
/// （需要缩放，或换的码与源不同）
pub fn apply_directives(
    probe: &ProbeResult,
    screen: &str,
    codec: &str,
    mut params: ExecParams,
) -> Result<(ExecParams, bool), String> {
    let mut needs_full = false;
    if !screen.is_empty() {
        let (box_width, box_height) = validate_screen(screen)?;
        if probe.video.is_some() {
            // ±90° 时按显示尺寸适配
            let (source_width, source_height) = display_dims(probe);
            let (target_width, target_height) =
                fit_within_box(source_width, source_height, box_width, box_height);
            if target_width > 0 {
                params.scale_width = target_width;
                params.scale_height = target_height;
                // 缩放必须重编
                needs_full = true;
            }
        }
    }
    params.rotation = probe.rotation;
    if !codec.is_empty() {
        params.video_codec = codec.to_string();
        // 换码 ≠ 源码 → 重编；同码可维持 remux
        needs_full |= probe
            .video
            .as_ref()
            .is_some_and(|video| video.codec_name != codec);
    }
    Ok((params, needs_full))
}

/// 显示尺寸（可烤元数据全感知）：存储尺寸 → × SAR（像素宽高比）→ ±90° 对调。
/// `--screen` / 预设的适配与 info 的显示尺寸统一走它——坐标系错了就会压扁 / 裁错
pub fn display_dims(probe: &ProbeResult) -> (i64, i64) {
    let Some(video) = &probe.video else {
        return (0, 0);
    };
    let mut width = video.width;
    let height = video.height;
    if video.sar_num > 0 && video.sar_den > 0 {
        width = width * video.sar_num / video.sar_den;
    }
    if probe.rotation % 180 != 0 {
        return (height, width);
    }
    (width, height)
}

/// 旋转烤入的滤镜段（顺时针角度；空 = 无需）。旋转是像素重排——无损
pub fn transpose_filter(rotation: i32) -> &'static str {
    // 归一到 0 / 90 / 180 / 270
    match rotation.rem_euclid(360) {
        90 => "transpose=1",
        180 => "transpose=1,transpose=1",
        270 => "transpose=2",
        _ => "",
    }
}

/// 适配目标尺寸：源不超框 → (0, 0) 不缩放；超框 → 等比缩入（偶数对齐——编码器要求）
pub fn fit_within_box(
    source_width: i64,
    source_height: i64,
    box_width: i64,
    box_height: i64,
) -> (i64, i64) {
    if source_width <= 0 || source_height <= 0 || box_width <= 0 || box_height <= 0 {
        return (0, 0);
    }
    if source_width <= box_width && source_height <= box_height {
        return (0, 0);
    }
    let scale_ratio =
        (box_width as f64 / source_width as f64).min(box_height as f64 / source_height as f64);
    let target_width = even_align((source_width as f64 * scale_ratio + 0.5) as i64);
    let target_height = even_align((source_height as f64 * scale_ratio + 0.5) as i64);
    if target_width < 2 || target_height < 2 {
        return (0, 0);
    }
    (target_width, target_height)
}

/// 偶数对齐：奇数减一
pub fn even_align(value: i64) -> i64 {
    if value % 2 == 1 { value - 1 } else { value }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::probe::{StreamKind, StreamProbe};

    fn video_probe(
        width: i64,
        height: i64,
        sar_num: i64,
        sar_den: i64,
        rotation: i32,
    ) -> ProbeResult {
        let video = StreamProbe {
            kind: StreamKind::Video,
            width,
            height,
            sar_num,
            sar_den,
            ..StreamProbe::default()
        };
        ProbeResult {
            video: Some(video.clone()),
            streams: vec![video],
            rotation,
            ..ProbeResult::default()
        }
    }

    /// Go `media_test.go` 的 TestFitWithinBox
    #[test]
    fn fit_within_box_keeps_aspect_and_even_edges() {
        // 不超框：不缩放
        assert_eq!(fit_within_box(1280, 720, 1920, 1080), (0, 0));
        assert_eq!(fit_within_box(1920, 1080, 1920, 1080), (0, 0));
        // 4K → 1080p 框
        assert_eq!(fit_within_box(3840, 2160, 1920, 1080), (1920, 1080));
        // 竖屏：宽是约束边
        assert_eq!(fit_within_box(2160, 3840, 1920, 1080), (608, 1080));
        // 16:10 放进 16:9 框：高是约束边
        assert_eq!(fit_within_box(1920, 1200, 1920, 1080), (1728, 1080));
        // 退化：缩到不足 2 像素
        assert_eq!(fit_within_box(10000, 20, 100, 100), (0, 0));
        assert_eq!(fit_within_box(0, 720, 1920, 1080), (0, 0));
    }

    /// 显示尺寸：× SAR，再按 ±90° 对调（Go TestApplyDirectives 的夹具）
    #[test]
    fn display_dims_apply_sar_and_rotation() {
        assert_eq!(display_dims(&video_probe(720, 576, 16, 15, 0)), (768, 576));
        assert_eq!(
            display_dims(&video_probe(720, 576, 16, 15, -90)),
            (576, 768)
        );
        assert_eq!(
            display_dims(&video_probe(720, 576, 16, 15, 180)),
            (768, 576)
        );
        // 没记 SAR：存储尺寸就是显示尺寸
        assert_eq!(display_dims(&video_probe(1280, 720, 0, 0, 0)), (1280, 720));
        assert_eq!(display_dims(&ProbeResult::default()), (0, 0));
    }

    #[test]
    fn transpose_segments() {
        assert_eq!(transpose_filter(90), "transpose=1");
        assert_eq!(transpose_filter(180), "transpose=1,transpose=1");
        assert_eq!(transpose_filter(270), "transpose=2");
        assert_eq!(transpose_filter(0), "");
        assert_eq!(transpose_filter(360), "");
        // 逆时针 90° 与顺时针 270° 是同一个角度
        assert_eq!(transpose_filter(-90), "transpose=2");
        assert_eq!(transpose_filter(-270), "transpose=1");
    }

    /// 校验文案与兼容判定
    #[test]
    fn validation_texts() {
        assert_eq!(validate_screen("1080p"), Ok((1920, 1080)));
        assert_eq!(
            validate_screen("1080i"),
            Err("--screen 支持 2160p/1440p/1080p/720p/480p/360p，收到: 1080i".to_string())
        );
        assert_eq!(validate_codec("", "mp4"), Ok(()));
        assert_eq!(validate_codec("h264", "mp4"), Ok(()));
        assert_eq!(validate_codec("vp9", "webm"), Ok(()));
        assert_eq!(
            validate_codec("mpeg2", "mp4"),
            Err("--codec 支持 h264/hevc/vp9/av1，收到: mpeg2".to_string())
        );
        assert_eq!(
            validate_codec("h264", "webm"),
            Err("--codec h264 与容器 webm 不兼容（该容器接受: av1/vp8/vp9）".to_string())
        );
        assert_eq!(
            validate_codec("vp9", "mp4"),
            Err("--codec vp9 与容器 mp4 不兼容（该容器接受: av1/h264/hevc）".to_string())
        );
        // mkv 全兼容；avi 接受 h264；没登记的容器不校验
        assert_eq!(validate_codec("av1", "mkv"), Ok(()));
        assert_eq!(validate_codec("h264", "avi"), Ok(()));
        assert_eq!(validate_codec("av1", "rmvb"), Ok(()));
    }

    /// 缩放必须重编；换的码与源不同才重编
    #[test]
    fn directives_decide_when_full_reencode_is_needed() {
        let source = video_probe(3840, 2160, 1, 1, 0);
        let (params, needs_full) =
            apply_directives(&source, "1080p", "", ExecParams::default()).unwrap();
        assert!(needs_full);
        assert_eq!((params.scale_width, params.scale_height), (1920, 1080));

        // 源不超框：不缩放、不重编
        let small = video_probe(1280, 720, 1, 1, 0);
        let (_, needs_full) = apply_directives(&small, "1080p", "", ExecParams::default()).unwrap();
        assert!(!needs_full);

        // 换码与源不同 → 重编；rotation 照记
        let mut h264 = small.clone();
        h264.video.as_mut().unwrap().codec_name = "h264".to_string();
        let (params, needs_full) =
            apply_directives(&h264, "", "hevc", ExecParams::default()).unwrap();
        assert!(needs_full);
        assert_eq!(params.video_codec, "hevc");
        assert_eq!(params.rotation, 0);
        let (_params, needs_full) =
            apply_directives(&h264, "", "h264", ExecParams::default()).unwrap();
        assert!(!needs_full);

        // 没有视频流：指令不触发重编
        let (_, needs_full) = apply_directives(
            &ProbeResult::default(),
            "1080p",
            "hevc",
            ExecParams::default(),
        )
        .unwrap();
        assert!(!needs_full);

        // 非法档位照报错
        assert!(apply_directives(&small, "720i", "", ExecParams::default()).is_err());
    }
}
