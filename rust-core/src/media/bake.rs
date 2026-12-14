//! bake 一级命令的判定：把显示元数据物理化（像素级固化）——「先烤再做别的」的统一入口。
//! 可烤清单（[`bakeable_kinds`]，与 `media info` 的 `bakeable` 字段同源）：
//!
//! ```text
//! rotation：display-matrix / rotate 标签 → transpose 像素重排（无损）
//! sar：     非方像素 → 缩放至显示尺寸 + setsar=1（重采样）
//! vfr：     变帧率 → fps 滤镜转恒定帧率（有损——丢 / 造帧）
//! hdr：     HDR → SDR（色域压缩，有损）
//! ```
//!
//! 判定就绪、执行未接的候选：interlace（field_order）、color-range——不进默认清单。

use crate::contract::json::Json;

use super::directives::display_dims;
use super::model::ExecResult;
use super::probe::ProbeResult;

/// 可烤种类名（结果 JSON 与 `info.bakeable` 同词表）
pub const BAKE_KIND_ROTATION: &str = "rotation";
pub const BAKE_KIND_SAR: &str = "sar";
/// 变帧率 → 恒定帧率（有损）
pub const BAKE_KIND_VFR: &str = "vfr";
/// HDR → SDR（有损）
pub const BAKE_KIND_HDR: &str = "hdr";

/// bake 命令能物理化的种类（无损几何 + 有损值变换）
pub const BAKE_SUPPORTED_KINDS: &[&str] = &[
    BAKE_KIND_ROTATION,
    BAKE_KIND_SAR,
    BAKE_KIND_VFR,
    BAKE_KIND_HDR,
];

/// 探测事实 → 本文件可烤清单（`info` 与 `bake` 命令共用）
pub fn bakeable_kinds(probe: &ProbeResult) -> Vec<&'static str> {
    let mut kinds = Vec::new();
    if probe.rotation != 0 {
        kinds.push(BAKE_KIND_ROTATION);
    }
    if let Some(video) = &probe.video {
        if video.sar_num > 0 && video.sar_den > 0 && video.sar_num != video.sar_den {
            kinds.push(BAKE_KIND_SAR);
        }
        if video.is_vfr {
            kinds.push(BAKE_KIND_VFR);
        }
    }
    if is_hdr(probe) {
        kinds.push(BAKE_KIND_HDR);
    }
    kinds
}

/// HDR：PQ / HLG 传输特性，或 bt2020 色彩空间
fn is_hdr(probe: &ProbeResult) -> bool {
    probe.video.as_ref().is_some_and(|video| {
        matches!(video.transfer_name.as_str(), "smpte2084" | "arib-std-b67")
            || matches!(video.color_space_name.as_str(), "bt2020nc" | "bt2020c")
    })
}

/// 烤入计划
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BakePlan {
    /// 将烤入的种类
    pub kinds: Vec<&'static str>,
    /// sar 烤入时的目标尺寸（显示坐标系）
    pub scale_width: i64,
    pub scale_height: i64,
    /// 变帧率 → 恒定帧率的目标帧率
    pub target_fps: f64,
    /// 有损类滤镜段（fps / colorspace）；没有就是空串
    pub lossy_filter: String,
}

/// 计划：有可烤 → 全编（rotation 烤入 + sar 缩放归一）；无可烤 → remux 直拷
pub fn plan_bake(probe: &ProbeResult) -> BakePlan {
    let kinds = bakeable_kinds(probe);
    let mut plan = BakePlan {
        kinds: kinds.clone(),
        ..BakePlan::default()
    };
    if kinds.contains(&BAKE_KIND_SAR) {
        // 显示尺寸 = 存储 × SAR，±90° 对调（transpose 先烤旋转，scale 落在显示坐标系）
        let (scale_width, scale_height) = display_dims(probe);
        plan.scale_width = scale_width;
        plan.scale_height = scale_height;
    }
    // 有损类滤镜追加在无损几何之后
    if kinds.contains(&BAKE_KIND_VFR) || kinds.contains(&BAKE_KIND_HDR) {
        plan.target_fps = probe.video.as_ref().map_or(0.0, |video| video.framerate);
        plan.lossy_filter = bake_filter_chain(&kinds, plan.target_fps);
    }
    plan
}

/// 可烤种类里有损类的滤镜段。链序：transpose（无损）→ hflip（无损）→ scale + setsar（重采样）→
/// fps（变帧率 → 恒定帧率）→ colorspace（HDR → SDR）→ format
pub fn bake_filter_chain(kinds: &[&str], target_fps: f64) -> String {
    let mut chain = String::new();
    for kind in kinds {
        let segment = match *kind {
            BAKE_KIND_VFR if target_fps > 0.0 => Some(format!("fps={}", percent_g(target_fps))),
            // HDR → SDR：原生 colorspace 做色域转换归一 bt709
            BAKE_KIND_HDR => Some("colorspace=bt709:iall=bt2020:fast=1,format=yuv420p".to_string()),
            _ => None,
        };
        if let Some(segment) = segment {
            if !chain.is_empty() {
                chain.push(',');
            }
            chain.push_str(&segment);
        }
    }
    chain
}

/// Go `%g`（给定精度，这里恒为 6 位有效数字）：`29.97002997` → `29.97`，`30` → `30`，`1000` → `1000`
fn percent_g(value: f64) -> String {
    // 先按 6 位有效数字取科学计数法，再决定用十进制还是指数写法
    let scientific = format!("{:.5e}", value);
    let (mantissa, exponent_text) = scientific.split_once('e').expect("科学计数法必含 e");
    let exponent: i32 = exponent_text.parse().expect("指数是整数");
    let digits: String = mantissa.chars().filter(|c| c.is_ascii_digit()).collect();
    let mut out = String::new();
    if (-4..6).contains(&exponent) {
        // 小数点落在首位数字之后第 exponent 位；小数部分末尾的 0 去掉
        let point = exponent + 1;
        let text = if point <= 0 {
            format!("0.{}{}", "0".repeat((-point) as usize), digits)
        } else if (point as usize) >= digits.len() {
            // 整数：补零到小数点，没有小数部分
            format!("{}{}", digits, "0".repeat(point as usize - digits.len()))
        } else {
            format!(
                "{}.{}",
                &digits[..point as usize],
                digits[point as usize..].trim_end_matches('0')
            )
        };
        out.push_str(text.trim_end_matches('0').trim_end_matches('.'));
    } else {
        out.push_str(&digits[..1]);
        if digits.len() > 1 {
            out.push('.');
            out.push_str(digits[1..].trim_end_matches('0'));
        }
        out.push('e');
        if exponent >= 0 {
            out.push('+');
        }
        // 指数至少两位（符号上面已写）：`e+06` / `e-07`
        out.push_str(&format!("{exponent:02}"));
    }
    out
}

/// `bake` 的结果 JSON 里 `baked` 字段：恒出字段（无可烤 = `[]`，不缺省——字段缺失的歧义比冗余糟）
pub fn baked_json(result: &ExecResult) -> Json {
    let items: Vec<Json> = result
        .baked
        .iter()
        .map(|kind| Json::str(kind.clone()))
        .collect();
    Json::Array(items)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::probe::{StreamKind, StreamProbe};

    fn video_probe(
        sar_num: i64,
        sar_den: i64,
        rotation: i32,
        is_vfr: bool,
        transfer: &str,
        space: &str,
    ) -> ProbeResult {
        let video = StreamProbe {
            kind: StreamKind::Video,
            width: 720,
            height: 576,
            framerate: 29.97002997,
            sar_num,
            sar_den,
            is_vfr,
            transfer_name: transfer.to_string(),
            color_space_name: space.to_string(),
            ..StreamProbe::default()
        };
        ProbeResult {
            video: Some(video.clone()),
            streams: vec![video],
            rotation,
            ..ProbeResult::default()
        }
    }

    /// 可烤清单（Go `media_test.go` 的 TestBake）
    #[test]
    fn bakeable_kinds_follow_the_probe() {
        assert_eq!(
            bakeable_kinds(&video_probe(1, 1, 0, false, "", "bt709")),
            Vec::<&str>::new()
        );
        assert_eq!(
            bakeable_kinds(&video_probe(1, 1, -90, false, "", "bt709")),
            vec!["rotation"]
        );
        assert_eq!(
            bakeable_kinds(&video_probe(16, 15, 0, false, "", "bt709")),
            vec!["sar"]
        );
        assert_eq!(
            bakeable_kinds(&video_probe(16, 15, -90, false, "", "bt709")),
            vec!["rotation", "sar"]
        );
        assert_eq!(
            bakeable_kinds(&video_probe(1, 1, 0, true, "", "bt709")),
            vec!["vfr"]
        );
        assert_eq!(
            bakeable_kinds(&video_probe(1, 1, 0, false, "smpte2084", "bt2020nc")),
            vec!["hdr"]
        );
        assert_eq!(
            bakeable_kinds(&video_probe(1, 1, 0, false, "arib-std-b67", "bt709")),
            vec!["hdr"]
        );
        assert_eq!(
            bakeable_kinds(&video_probe(1, 1, 0, false, "", "bt2020c")),
            vec!["hdr"]
        );
        // 全占
        assert_eq!(
            bakeable_kinds(&video_probe(16, 15, -90, true, "smpte2084", "bt2020nc")),
            vec!["rotation", "sar", "vfr", "hdr"]
        );
        // 没有视频流
        assert_eq!(bakeable_kinds(&ProbeResult::default()), Vec::<&str>::new());
    }

    /// 计划：sar 烤到显示尺寸；有损类给出滤镜段
    #[test]
    fn plan_scales_to_display_dims_and_builds_lossy_filters() {
        let clean = plan_bake(&video_probe(1, 1, 0, false, "", "bt709"));
        assert!(clean.kinds.is_empty());
        assert_eq!((clean.scale_width, clean.scale_height), (0, 0));
        assert_eq!(clean.lossy_filter, "");

        // 720x576 SAR 16:15 → 显示 768x576
        let sar = plan_bake(&video_probe(16, 15, 0, false, "", "bt709"));
        assert_eq!((sar.scale_width, sar.scale_height), (768, 576));
        assert!(sar.lossy_filter.is_empty());

        // 双烤（旋转 + SAR）：显示尺寸 ±90° 对调 → 576x768
        let dual = plan_bake(&video_probe(16, 15, -90, false, "", "bt709"));
        assert_eq!((dual.scale_width, dual.scale_height), (576, 768));

        let vfr = plan_bake(&video_probe(1, 1, 0, true, "", "bt709"));
        assert_eq!(vfr.target_fps, 29.97002997);
        assert_eq!(vfr.lossy_filter, "fps=29.97");

        let hdr = plan_bake(&video_probe(1, 1, 0, false, "smpte2084", "bt2020nc"));
        assert_eq!(
            hdr.lossy_filter,
            "colorspace=bt709:iall=bt2020:fast=1,format=yuv420p"
        );

        let both = plan_bake(&video_probe(1, 1, 0, true, "smpte2084", "bt2020nc"));
        assert_eq!(
            both.lossy_filter,
            "fps=29.97,colorspace=bt709:iall=bt2020:fast=1,format=yuv420p"
        );
    }

    /// `%g` 的六位有效数字写法
    #[test]
    fn percent_g_matches_go() {
        assert_eq!(percent_g(29.97002997), "29.97");
        assert_eq!(percent_g(30.0), "30");
        assert_eq!(percent_g(23.976_023_976), "23.976");
        assert_eq!(percent_g(59.94), "59.94");
        assert_eq!(percent_g(1000.0), "1000");
        assert_eq!(percent_g(0.5), "0.5");
        assert_eq!(percent_g(1234567.0), "1.23457e+06");
    }

    /// `baked` 恒出：空的时候是 `[]`
    #[test]
    fn baked_field_is_always_an_array() {
        assert_eq!(baked_json(&ExecResult::default()).encode(), "[]");
        let result = ExecResult {
            baked: vec!["rotation".to_string(), "sar".to_string()],
            ..ExecResult::default()
        };
        assert_eq!(baked_json(&result).encode(), r#"["rotation","sar"]"#);
    }
}
