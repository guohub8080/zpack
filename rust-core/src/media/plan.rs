//! 压缩计划：业界主流压缩公式族（总码率 = 目标×8÷时长；音频阶梯 128k；下限 = 原始×10% + 音频）。
//! 纯逻辑，不碰文件。

/// 容器开销余量（占目标大小的比例——moov / 索引等结构开销）
pub const COMPRESS_CONTAINER_OVERHEAD: f64 = 0.01;

/// 压缩时音频码率上限（阶梯顶 128k：源高于此则降，低于则保留）
pub const COMPRESS_AUDIO_CEILING: i64 = 128_000;

/// minimumCompressionSize 惯例的 10% 系数（原始大小下限保护）
pub const COMPRESS_MINIMUM_RATIO: f64 = 0.1;

/// 编码器的有效下限 bps
pub(crate) const VIDEO_BITRATE_FLOOR: i64 = 32_000;

/// 介质模板的标称容量（SI 精确字节——与分卷模板 `--volume-size` 同值）
const SIZE_TEMPLATES: &[(&str, i64)] = &[
    ("gmail", 25_000_000),
    ("cd650", 650_000_000),
    ("cd", 700_000_000),
    ("vcd", 700_000_000),
    ("dvd", 4_700_000_000),
    ("dvd9", 8_500_000_000),
    ("bd", 25_000_000_000),
    ("bd50", 50_000_000_000),
];

/// 压缩执行计划
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompressPlan {
    /// 目标大小（字节）
    pub target_bytes: i64,
    /// 计划视频码率 bps
    pub video_bitrate: i64,
    /// 计划音频码率 bps（0 = 保留原值或无声）
    pub audio_bitrate: i64,
    pub audio_action: &'static str,
    /// 下限：原始×10% + 音频大小
    pub minimum_bytes: i64,
}

/// 音频这一路的去向说明
const AUDIO_COPY_OR_KEEP: &str = "copy-or-keep";
const AUDIO_SILENT: &str = "silent";
const AUDIO_DOWN_TO_128K: &str = "down-to-128k";
const AUDIO_ONLY_ALLOCATE: &str = "audio-only-allocate";

/// 总码率 → 取整后的整数 bps：`目标×8 ÷ 时长 × (1−容器开销)`，向零截断
fn total_bitrate(target_bytes: i64, duration_seconds: f64) -> i64 {
    (target_bytes as f64 * 8.0 / duration_seconds * (1.0 - COMPRESS_CONTAINER_OVERHEAD)) as i64
}

/// 压缩公式：
///
/// ```text
/// 总码率  = 目标×8 ÷ 时长 × (1−容器开销)
/// 音频    = min(源码率, 128k)；视频 = 总 − 音频（下限 32k）
/// 下限    = 原始×10% + 音频目标大小        ——低于下限报错（音频不可压没）
/// 纯音频输入：码率 = 大小×8÷时长，全给音频
/// ```
pub fn plan_compression(
    original_bytes: i64,
    duration_seconds: f64,
    source_audio_bitrate: i64,
    target_bytes: i64,
    has_video: bool,
) -> Result<CompressPlan, String> {
    if duration_seconds <= 0.0 {
        return Err(format!("时长无效: {}", go_float(duration_seconds)));
    }
    if target_bytes <= 0 {
        return Err(format!("目标大小必须 > 0，收到: {target_bytes}"));
    }

    // 音频动作：源音频 > 128k → 降到 128k；≤128k → 保留原码率（重编或拷贝由执行层定）
    let mut audio_bitrate = source_audio_bitrate;
    let mut audio_action = AUDIO_COPY_OR_KEEP;
    if audio_bitrate <= 0 {
        audio_action = AUDIO_SILENT;
        audio_bitrate = 0;
    } else if audio_bitrate > COMPRESS_AUDIO_CEILING {
        audio_bitrate = COMPRESS_AUDIO_CEILING;
        audio_action = AUDIO_DOWN_TO_128K;
    }

    // 纯音频压缩：总码率全给音频（视频 0）
    if !has_video {
        return Ok(CompressPlan {
            target_bytes,
            video_bitrate: 0,
            audio_bitrate: total_bitrate(target_bytes, duration_seconds),
            audio_action: AUDIO_ONLY_ALLOCATE,
            minimum_bytes: (original_bytes as f64 * COMPRESS_MINIMUM_RATIO) as i64,
        });
    }

    // 音频目标大小 = 音频码率×时长/8
    let audio_bytes = (audio_bitrate as f64 * duration_seconds / 8.0) as i64;
    let minimum_bytes = (original_bytes as f64 * COMPRESS_MINIMUM_RATIO) as i64 + audio_bytes;
    if target_bytes < minimum_bytes {
        return Err(format!(
            "目标大小低于下限 {minimum_bytes} 字节（原始×10% + 音频 {audio_bytes} 字节）——音频不可压没，请提高目标"
        ));
    }

    // 总码率 → 视频码率
    let video_bitrate =
        (total_bitrate(target_bytes, duration_seconds) - audio_bitrate).max(VIDEO_BITRATE_FLOOR);
    Ok(CompressPlan {
        target_bytes,
        video_bitrate,
        audio_bitrate,
        audio_action,
        minimum_bytes,
    })
}

/// 源已达标却还要重编（点名了缩放 / 换码）时的视频码率：按目标算出来的码率封顶在源码率。
/// 目标比源大时公式给出的码率远高于源——编码器花不掉那么多比特，只会写出一个更大的文件、
/// 画质还白损一代；封顶之后同画质不变大（与 convert 的「质量跟随源 + 源码率封顶」同口径）。
/// 源码率未知（0）不封顶
pub fn cap_to_source_bitrate(planned_bitrate: i64, source_bitrate: i64) -> i64 {
    if source_bitrate > 0 {
        planned_bitrate.min(source_bitrate).max(VIDEO_BITRATE_FLOOR)
    } else {
        planned_bitrate
    }
}

/// Go `%f` 的写法（小数点后六位）
fn go_float(value: f64) -> String {
    format!("{value:.6}")
}

/// 解析 `--target-size`：百分比（50%）、人读尺寸（100MB / 1GB / 65536，1024 基）、
/// 介质模板（cd / dvd / bd50）。大小写不敏感
pub fn resolve_target_bytes(text: &str, original_bytes: i64) -> Result<i64, String> {
    let text = text.trim().to_lowercase();
    if text.is_empty() {
        return Err("--target-size 为空".to_string());
    }
    // 百分比
    if let Some(percent_text) = text.strip_suffix('%') {
        let percent = percent_text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|percent| *percent > 0.0 && *percent <= 100.0);
        return match percent {
            Some(percent) => Ok((original_bytes as f64 * percent / 100.0) as i64),
            None => Err(format!("--target-size 百分比需 0-100，收到: {text}")),
        };
    }
    // 介质模板
    if let Some((_, bytes)) = SIZE_TEMPLATES.iter().find(|(name, _)| *name == text) {
        return Ok(*bytes);
    }
    // 人读尺寸（1024 基）
    let (multiplier, value_text) = cut_size_suffix(&text);
    let value = value_text
        .trim()
        .parse::<i64>()
        .ok()
        .filter(|value| *value > 0);
    // 乘法溢出按 Go 的口径回绕（int64 乘法不检查）
    value.map(|value| value.wrapping_mul(multiplier)).ok_or_else(|| {
        format!("--target-size 需百分比（50%）、尺寸（100MB）或模板（cd/dvd/bd50），收到: {value_text}")
    })
}

/// 剥掉人读尺寸的后缀，给出倍数（1024 基；没有后缀就是字节）。
/// `100MB` 与 `100M` 都认，先认两个字母的
fn cut_size_suffix(text: &str) -> (i64, &str) {
    const KIB: i64 = 1 << 10;
    const MIB: i64 = 1 << 20;
    const GIB: i64 = 1 << 30;
    for (suffixes, multiplier) in [
        (&["gb", "g"][..], GIB),
        (&["mb", "m"][..], MIB),
        (&["kb", "k"][..], KIB),
        (&["b"][..], 1),
    ] {
        for suffix in suffixes {
            if let Some(rest) = text.strip_suffix(suffix) {
                return (multiplier, rest);
            }
        }
    }
    (1, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Go `media_test.go` 的 TestPlanCompression：公式与下限
    #[test]
    fn formula_matches_the_reference_numbers() {
        // 100MB 原始、100 秒、源音频 192k → 音频降到 128k；
        // 总码率 = 50_000_000×8/100×0.99 = 3_960_000；视频 = 3_960_000 − 128_000
        let plan = plan_compression(100_000_000, 100.0, 192_000, 50_000_000, true).unwrap();
        assert_eq!(plan.video_bitrate, 3_960_000 - 128_000);
        assert_eq!(plan.audio_bitrate, 128_000);
        assert_eq!(plan.audio_action, "down-to-128k");
        // 下限 = 100_000_000×0.1 + 128_000×100/8 = 10_000_000 + 1_600_000
        assert_eq!(plan.minimum_bytes, 11_600_000);

        // 源音频 ≤ 128k：保留
        let plan = plan_compression(100_000_000, 100.0, 96_000, 50_000_000, true).unwrap();
        assert_eq!(plan.audio_bitrate, 96_000);
        assert_eq!(plan.audio_action, "copy-or-keep");

        // 没有音频
        let plan = plan_compression(100_000_000, 100.0, 0, 50_000_000, true).unwrap();
        assert_eq!(plan.audio_bitrate, 0);
        assert_eq!(plan.audio_action, "silent");
        assert_eq!(plan.video_bitrate, 3_960_000);
    }

    /// 下限保护：目标低于「原始×10% + 音频」报错
    #[test]
    fn target_below_the_floor_is_rejected() {
        // 音频先封顶到 128k，再算它在下限里占的大小
        let err = plan_compression(100_000_000, 10.0, 320_000, 100_000, true).unwrap_err();
        assert_eq!(
            err,
            "目标大小低于下限 10160000 字节（原始×10% + 音频 160000 字节）——音频不可压没，请提高目标"
        );
        // 恰好等于下限：放行
        assert!(plan_compression(100_000_000, 10.0, 320_000, 10_160_000, true).is_ok());
    }

    /// 纯音频：码率全给音频
    #[test]
    fn audio_only_allocates_everything_to_audio() {
        let plan = plan_compression(1_000_000, 50.0, 256_000, 320_000, false).unwrap();
        assert_eq!(plan.video_bitrate, 0);
        assert_eq!(plan.audio_bitrate, (320_000.0 * 8.0 / 50.0 * 0.99) as i64);
        assert_eq!(plan.audio_action, "audio-only-allocate");
        assert_eq!(plan.minimum_bytes, 100_000);
    }

    /// 视频码率的有效下限 32k
    #[test]
    fn video_bitrate_has_a_floor() {
        // 原始文件很小、音频很长：目标刚过下限时总码率还不够付音频 → 抬到下限
        let plan = plan_compression(10_000, 600.0, 128_000, 9_601_000, true).unwrap();
        // 总码率 9_601_000×8/600×0.99 ≈ 126_733 − 128_000 → 负数 → 抬到下限
        assert_eq!(plan.video_bitrate, 32_000);
    }

    #[test]
    fn degenerate_inputs() {
        assert_eq!(
            plan_compression(1, 0.0, 0, 1, true).unwrap_err(),
            "时长无效: 0.000000"
        );
        assert_eq!(
            plan_compression(1, 1.0, 0, 0, true).unwrap_err(),
            "目标大小必须 > 0，收到: 0"
        );
    }

    /// 源已达标还要重编时码率封顶在源码率；本来就低于源码率的不动；源码率未知不封顶；
    /// 封顶不低于视频下限
    #[test]
    fn bitrate_is_capped_at_the_source_once_the_target_is_met() {
        assert_eq!(cap_to_source_bitrate(51_779_512, 686_700), 686_700);
        assert_eq!(
            cap_to_source_bitrate(281_082, 686_700),
            281_082,
            "本来就低于源码率的不动"
        );
        assert_eq!(
            cap_to_source_bitrate(5_000_000, 0),
            5_000_000,
            "源码率未知不封顶"
        );
        assert_eq!(
            cap_to_source_bitrate(5_000_000, 8_000),
            VIDEO_BITRATE_FLOOR,
            "封顶不低于下限"
        );
    }

    /// 百分比、人读尺寸、介质模板（Go TestResolveTargetBytes 同一组）
    #[test]
    fn target_size_forms() {
        let original = 800_000_000;
        assert_eq!(resolve_target_bytes("50%", original).unwrap(), 400_000_000);
        assert_eq!(resolve_target_bytes("100%", original).unwrap(), original);
        assert_eq!(
            resolve_target_bytes(" 25% ", original).unwrap(),
            200_000_000
        );
        assert_eq!(resolve_target_bytes("100MB", original).unwrap(), 100 << 20);
        assert_eq!(resolve_target_bytes("1GB", original).unwrap(), 1 << 30);
        assert_eq!(resolve_target_bytes("1g", original).unwrap(), 1 << 30);
        assert_eq!(resolve_target_bytes("64KB", original).unwrap(), 64 << 10);
        assert_eq!(resolve_target_bytes("65536", original).unwrap(), 65_536);
        assert_eq!(resolve_target_bytes("65536b", original).unwrap(), 65_536);
        assert_eq!(resolve_target_bytes("cd", original).unwrap(), 700_000_000);
        assert_eq!(
            resolve_target_bytes("DVD", original).unwrap(),
            4_700_000_000
        );
        assert_eq!(
            resolve_target_bytes("bd50", original).unwrap(),
            50_000_000_000
        );
    }

    #[test]
    fn bad_target_size_texts() {
        let err = |text: &str| resolve_target_bytes(text, 1000).unwrap_err();
        assert_eq!(err(""), "--target-size 为空");
        assert_eq!(err("   "), "--target-size 为空");
        assert_eq!(err("0%"), "--target-size 百分比需 0-100，收到: 0%");
        assert_eq!(err("101%"), "--target-size 百分比需 0-100，收到: 101%");
        assert_eq!(err("abc%"), "--target-size 百分比需 0-100，收到: abc%");
        assert_eq!(
            err("100xb"),
            "--target-size 需百分比（50%）、尺寸（100MB）或模板（cd/dvd/bd50），收到: 100x"
        );
        assert_eq!(
            err("-5"),
            "--target-size 需百分比（50%）、尺寸（100MB）或模板（cd/dvd/bd50），收到: -5"
        );
    }
}
