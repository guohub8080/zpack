//! 几何变换的判定：rotate-left / rotate-right / rotate-180 / mirror / flip。
//!
//! 旋转族两条路径：零损写 display-matrix（源没有矩阵、容器认它的编码、没强制 `--bake`——秒级、编码不变）
//! 或 transpose 烤入（重编）。mirror / flip 恒烤入（矩阵镜像播放器支持不可靠）。
//! 角度都是顺时针度数（与 [`crate::media::probe::ProbeResult::rotation`] 同号）。

use super::decide::{container_compat, container_for_ext};
use super::probe::ProbeResult;

/// 变换种类
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransformKind {
    /// 逆时针 90°
    RotateLeft,
    /// 顺时针 90°
    RotateRight,
    Rotate180,
    /// 水平镜像（左右翻）
    Mirror,
    /// 垂直镜像（上下翻）
    Flip,
}

impl TransformKind {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "rotate-left" => Some(TransformKind::RotateLeft),
            "rotate-right" => Some(TransformKind::RotateRight),
            "rotate-180" => Some(TransformKind::Rotate180),
            "mirror" => Some(TransformKind::Mirror),
            "flip" => Some(TransformKind::Flip),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            TransformKind::RotateLeft => "rotate-left",
            TransformKind::RotateRight => "rotate-right",
            TransformKind::Rotate180 => "rotate-180",
            TransformKind::Mirror => "mirror",
            TransformKind::Flip => "flip",
        }
    }

    /// 顺时针角度增量（镜像没有角度语义）
    fn clockwise_delta(self) -> Option<i32> {
        match self {
            TransformKind::RotateLeft => Some(-90),
            TransformKind::RotateRight => Some(90),
            TransformKind::Rotate180 => Some(180),
            TransformKind::Mirror | TransformKind::Flip => None,
        }
    }

    /// 是不是镜像（恒烤入）
    pub fn is_mirror(self) -> bool {
        matches!(self, TransformKind::Mirror | TransformKind::Flip)
    }

    /// 变换 → 烤入滤镜段（方向经 ffmpeg autorotate 的参考帧校准，与 `transpose_filter` 同一套约定）
    pub fn bake_filter(self) -> &'static str {
        match self {
            TransformKind::RotateLeft => "transpose=2",
            TransformKind::RotateRight => "transpose=1",
            TransformKind::Rotate180 => "transpose=1,transpose=1",
            TransformKind::Mirror => "hflip",
            TransformKind::Flip => "vflip",
        }
    }

    /// ±90° 交换宽高；180° 与镜像不变
    pub fn swaps_dims(self) -> bool {
        matches!(self, TransformKind::RotateLeft | TransformKind::RotateRight)
    }
}

/// 矩阵模式的角度合成：源旋转 + 变换增量，归一到 (-180, 180]
pub fn net_matrix_angle(source_rotation: i32, kind: TransformKind) -> i32 {
    let Some(delta) = kind.clockwise_delta() else {
        return source_rotation;
    };
    let mut net = (source_rotation + delta) % 360;
    if net > 180 {
        net -= 360;
    }
    if net <= -180 {
        net += 360;
    }
    net
}

/// 变换执行计划
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransformPlan {
    /// 零损写矩阵路径（不重编）
    pub matrix_mode: bool,
    /// 矩阵模式的目标角度（顺时针度数）
    pub matrix_angle: i32,
    /// 烤入滤镜段（矩阵模式为空串）
    pub filter: &'static str,
}

/// 变换计划：旋转族在源无矩阵、容器兼容、未强制烤入时走零损矩阵；否则烤入。
/// mirror / flip 恒烤入
pub fn plan_transform(
    probe: &ProbeResult,
    kind: TransformKind,
    target_ext: &str,
    force_bake: bool,
) -> TransformPlan {
    if kind.is_mirror() {
        return TransformPlan {
            matrix_mode: false,
            matrix_angle: 0,
            filter: kind.bake_filter(),
        };
    }
    let container = container_for_ext(target_ext);
    let video_compatible = probe
        .video
        .as_ref()
        .is_some_and(|video| container_compat(container).accepts_video(&video.codec_name));
    let can_matrix =
        !force_bake && probe.rotation == 0 && video_compatible && !container.is_empty();
    if can_matrix {
        return TransformPlan {
            matrix_mode: true,
            matrix_angle: net_matrix_angle(probe.rotation, kind),
            filter: "",
        };
    }
    // 烤入路径：源有矩阵、只能追加不能替换时也是这里
    TransformPlan {
        matrix_mode: false,
        matrix_angle: 0,
        filter: kind.bake_filter(),
    }
}

/// 烤入路径的参数：旋转族烤「净角度」（源旋转 + 命令增量——源矩阵随重编丢失，必须一并烤实）；
/// 镜像 = 先烤实源旋转，再做镜像
pub fn bake_params(
    probe: &ProbeResult,
    kind: TransformKind,
    plan: &TransformPlan,
) -> super::model::ExecParams {
    let mut params = super::model::ExecParams::default();
    if kind.is_mirror() {
        params.rotation = probe.rotation;
        params.video_filter = plan.filter.to_string();
    } else {
        params.rotation = net_matrix_angle(probe.rotation, kind);
    }
    params
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::probe::{StreamKind, StreamProbe};

    fn source(rotation: i32) -> ProbeResult {
        let video = StreamProbe {
            kind: StreamKind::Video,
            codec_name: "h264".to_string(),
            ..StreamProbe::default()
        };
        ProbeResult {
            video: Some(video.clone()),
            streams: vec![video],
            rotation,
            ..ProbeResult::default()
        }
    }

    /// 滤镜段与宽高交换（Go `media_test.go` 的 TestTransform）
    #[test]
    fn filters_and_axis_swaps() {
        assert_eq!(TransformKind::RotateLeft.bake_filter(), "transpose=2");
        assert_eq!(TransformKind::RotateRight.bake_filter(), "transpose=1");
        assert_eq!(
            TransformKind::Rotate180.bake_filter(),
            "transpose=1,transpose=1"
        );
        assert_eq!(TransformKind::Mirror.bake_filter(), "hflip");
        assert_eq!(TransformKind::Flip.bake_filter(), "vflip");
        assert!(TransformKind::RotateLeft.swaps_dims());
        assert!(TransformKind::RotateRight.swaps_dims());
        assert!(!TransformKind::Rotate180.swaps_dims());
        assert!(!TransformKind::Mirror.swaps_dims());
    }

    /// 净角度 = 源旋转 + 变换增量（顺时针为正）：源 -90°（竖拍）上再顺时针 90° = 0°（转正）；归一到 (-180, 180]
    #[test]
    fn net_angles() {
        assert_eq!(net_matrix_angle(0, TransformKind::RotateRight), 90);
        assert_eq!(net_matrix_angle(0, TransformKind::RotateLeft), -90);
        assert_eq!(net_matrix_angle(0, TransformKind::Rotate180), 180);
        assert_eq!(net_matrix_angle(-90, TransformKind::RotateRight), 0);
        // -180° 归一到 180°
        assert_eq!(net_matrix_angle(-90, TransformKind::RotateLeft), 180);
        assert_eq!(net_matrix_angle(90, TransformKind::RotateRight), 180);
        // 镜像：原值
        assert_eq!(net_matrix_angle(45, TransformKind::Mirror), 45);
    }

    /// 无矩阵的源 + 认它的容器 → 零损矩阵；其余烤入
    #[test]
    fn plan_chooses_matrix_when_possible() {
        let plan = plan_transform(&source(0), TransformKind::RotateRight, "mp4", false);
        assert!(plan.matrix_mode);
        assert_eq!(plan.matrix_angle, 90);
        assert_eq!(plan.filter, "");

        // --bake 强制烤入
        let plan = plan_transform(&source(0), TransformKind::RotateRight, "mp4", true);
        assert!(!plan.matrix_mode);
        assert_eq!(plan.filter, "transpose=1");

        // 源已有矩阵：只能烤入
        let plan = plan_transform(&source(-90), TransformKind::RotateRight, "mp4", false);
        assert!(!plan.matrix_mode);

        // 镜像恒烤入
        let plan = plan_transform(&source(0), TransformKind::Mirror, "mp4", false);
        assert!(!plan.matrix_mode);
        assert_eq!(plan.filter, "hflip");

        // 容器不认源编码 → 烤入
        let mut vp9 = source(0);
        vp9.video.as_mut().unwrap().codec_name = "vp9".to_string();
        let plan = plan_transform(&vp9, TransformKind::RotateRight, "mp4", false);
        assert!(!plan.matrix_mode);
        // mkv 通配 → 矩阵
        let plan = plan_transform(&vp9, TransformKind::RotateRight, "mkv", false);
        assert!(plan.matrix_mode);

        // 没有视频流：烤入（执行层会先报「无视频流」）
        let plan = plan_transform(
            &ProbeResult::default(),
            TransformKind::RotateRight,
            "mp4",
            false,
        );
        assert!(!plan.matrix_mode);
    }

    /// 烤入参数：旋转族烤净角度；镜像先烤实源旋转再镜像
    #[test]
    fn bake_params_carry_the_net_angle() {
        let plan = plan_transform(&source(-90), TransformKind::RotateRight, "mp4", false);
        let params = bake_params(&source(-90), TransformKind::RotateRight, &plan);
        assert_eq!(params.rotation, 0);
        assert_eq!(params.video_filter, "");

        let plan = plan_transform(&source(-90), TransformKind::Mirror, "mp4", false);
        let params = bake_params(&source(-90), TransformKind::Mirror, &plan);
        assert_eq!(params.rotation, -90);
        assert_eq!(params.video_filter, "hflip");
    }
}
