//! 像素级几何：EXIF Orientation 物理化、五种几何变换、CatmullRom 缩放。
//!
//! 变换都是纯像素重排（无插值、无重采样）：解码 → 重排 → 编码，像素级无损。
//! 缩放用 CatmullRom 双三次插值（`fast_image_resize`，与 Go 侧 x/image/draw.CatmullRom 同一滤镜；
//! 它按预乘 alpha 处理半透明边缘，缩放后不会在透明处晕出黑边）。

use fast_image_resize::{FilterType, ResizeAlg, ResizeOptions, Resizer};
use image::{ImageBuffer, RgbaImage};

use crate::archive::EngineError;

/// 几何变换的种类（与 media 家族同名同义）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Transform {
    /// 逆时针 90°（同 media transpose=2）
    RotateLeft,
    /// 顺时针 90°（同 media transpose=1）
    RotateRight,
    Rotate180,
    /// 左右镜像（hflip）
    Mirror,
    /// 上下镜像（vflip）
    Flip,
}

impl Transform {
    /// 全部变换（命令名的顺序即帮助文本里的顺序）
    pub const ALL: [Transform; 5] = [
        Transform::RotateLeft,
        Transform::RotateRight,
        Transform::Rotate180,
        Transform::Mirror,
        Transform::Flip,
    ];

    /// 命令名
    pub fn name(self) -> &'static str {
        match self {
            Transform::RotateLeft => "rotate-left",
            Transform::RotateRight => "rotate-right",
            Transform::Rotate180 => "rotate-180",
            Transform::Mirror => "mirror",
            Transform::Flip => "flip",
        }
    }

    /// 按命令名取变换
    pub fn from_name(name: &str) -> Option<Self> {
        Transform::ALL
            .into_iter()
            .find(|transform| transform.name() == name)
    }
}

/// 按 EXIF Orientation（1–8）物理重排像素——「观看态」像素。
/// 1 原样 / 2 左右镜像 / 3 转 180° / 4 上下镜像 / 5 主对角线转置 / 6 顺时针 90° / 7 副对角线转置 / 8 逆时针 90°
pub(crate) fn apply_orientation(src: RgbaImage, orientation: i32) -> RgbaImage {
    match orientation {
        2 => transform(src, Transform::Mirror),
        3 => transform(src, Transform::Rotate180),
        4 => transform(src, Transform::Flip),
        5 => {
            let (width, height) = src.dimensions();
            relocate(&src, height, width, |dst_x, dst_y| (dst_y, dst_x))
        }
        6 => transform(src, Transform::RotateRight),
        7 => {
            let (width, height) = src.dimensions();
            relocate(&src, height, width, |dst_x, dst_y| {
                (width - 1 - dst_y, height - 1 - dst_x)
            })
        }
        8 => transform(src, Transform::RotateLeft),
        _ => src,
    }
}

/// 几何变换（纯像素重排）
pub(crate) fn transform(src: RgbaImage, kind: Transform) -> RgbaImage {
    let (width, height) = src.dimensions();
    match kind {
        // 顺时针：dst(h×w)，src(x,y) → dst(h−1−y, x)
        Transform::RotateRight => relocate(&src, height, width, |dst_x, dst_y| {
            (dst_y, height - 1 - dst_x)
        }),
        // 逆时针：dst(h×w)，src(x,y) → dst(y, w−1−x)
        Transform::RotateLeft => relocate(&src, height, width, |dst_x, dst_y| {
            (width - 1 - dst_y, dst_x)
        }),
        Transform::Rotate180 => relocate(&src, width, height, |dst_x, dst_y| {
            (width - 1 - dst_x, height - 1 - dst_y)
        }),
        Transform::Mirror => relocate(&src, width, height, |dst_x, dst_y| {
            (width - 1 - dst_x, dst_y)
        }),
        Transform::Flip => relocate(&src, width, height, |dst_x, dst_y| {
            (dst_x, height - 1 - dst_y)
        }),
    }
}

/// 按「目标坐标 → 源坐标」重排像素
fn relocate(
    src: &RgbaImage,
    dst_width: u32,
    dst_height: u32,
    locate: impl Fn(u32, u32) -> (u32, u32),
) -> RgbaImage {
    ImageBuffer::from_fn(dst_width, dst_height, |dst_x, dst_y| {
        let (src_x, src_y) = locate(dst_x, dst_y);
        *src.get_pixel(src_x, src_y)
    })
}

/// 一张图一条边的像素上限：JPEG / GIF 的硬上限，再大常用格式里也装不下
pub(crate) const MAX_SIDE_PIXELS: i64 = 65_535;

/// 一张图的总像素上限（5 亿像素 ≈ 2GB 的 RGBA 缓冲）：再往上，一张图就能把常见内存的机器拖死。
/// 分配失败的进程是直接中止的——不是能兜成 JSON 的 panic（`image new x.png 1e9x1e9` 实测 exit 134、
/// stdout 零字节；`infx4` 实测占着内存不回头），所以尺寸必须挡在分配之前
pub(crate) const MAX_TOTAL_PIXELS: i64 = 500_000_000;

/// 目标尺寸合不合上限；不合时是给用户看的原因。宽高用 i64 传——调用方算出来的数可能远超 u32，
/// 先在这里比，过了上限的到不了分配那一步
pub(crate) fn dimension_issue(width: i64, height: i64) -> Option<String> {
    if width <= 0 || height <= 0 {
        return Some(format!(
            "缩放后的尺寸无效（{width}×{height}）：宽和高至少要有 1 像素，请给更大的目标尺寸"
        ));
    }
    let too_many = width
        .checked_mul(height)
        .is_none_or(|total| total > MAX_TOTAL_PIXELS);
    (width > MAX_SIDE_PIXELS || height > MAX_SIDE_PIXELS || too_many).then(|| {
        format!(
            "尺寸超出上限（{width}×{height}）：每边最多 {MAX_SIDE_PIXELS} 像素、总计最多 5 亿像素"
        )
    })
}

/// CatmullRom 缩放（高质量插值；缩小时滤镜按比例展宽，带抗锯齿）
pub(crate) fn resize(
    src: &RgbaImage,
    dst_width: i64,
    dst_height: i64,
) -> Result<RgbaImage, EngineError> {
    if let Some(reason) = dimension_issue(dst_width, dst_height) {
        return Err(EngineError::Message(reason));
    }
    let (src_width, src_height) = src.dimensions();
    if dst_width == i64::from(src_width) && dst_height == i64::from(src_height) {
        return Ok(src.clone());
    }
    // 上限之内，转 u32 不丢数
    let mut dst = RgbaImage::new(dst_width as u32, dst_height as u32);
    let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::CatmullRom));
    Resizer::new()
        .resize(src, &mut dst, &options)
        .map_err(|_| EngineError::Message("缩放失败：尺寸超出重采样器的上限".to_string()))?;
    Ok(dst)
}

/// 等比缩放到 `percent`%（宽高各自取整，至少 1 像素）
pub(crate) fn scale_percent(src: &RgbaImage, percent: i64) -> Result<RgbaImage, EngineError> {
    let (width, height) = src.dimensions();
    let scale = |extent: u32| (i64::from(extent) * percent / 100).max(1);
    resize(src, scale(width), scale(height))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// （EXIF 方向，结果尺寸，各行像素的红通道）
    type OrientationCase = (i32, (u32, u32), Vec<Vec<u8>>);

    /// 3×2 的样图，六个像素的红通道依次是 10..15
    fn sample() -> RgbaImage {
        ImageBuffer::from_fn(3, 2, |x, y| {
            let red = (10 + y * 3 + x) as u8;
            image::Rgba([red, 0, 0, 255])
        })
    }

    /// 各行像素的红通道
    fn rows(pixels: &RgbaImage) -> Vec<Vec<u8>> {
        (0..pixels.height())
            .map(|y| {
                (0..pixels.width())
                    .map(|x| pixels.get_pixel(x, y).0[0])
                    .collect()
            })
            .collect()
    }

    #[test]
    fn transforms_rearrange_pixels() {
        let cases = [
            (
                Transform::RotateRight,
                vec![vec![13, 10], vec![14, 11], vec![15, 12]],
            ),
            (
                Transform::RotateLeft,
                vec![vec![12, 15], vec![11, 14], vec![10, 13]],
            ),
            (
                Transform::Rotate180,
                vec![vec![15, 14, 13], vec![12, 11, 10]],
            ),
            (Transform::Mirror, vec![vec![12, 11, 10], vec![15, 14, 13]]),
            (Transform::Flip, vec![vec![13, 14, 15], vec![10, 11, 12]]),
        ];
        for (kind, want) in cases {
            let moved = transform(sample(), kind);
            assert_eq!(rows(&moved), want, "{kind:?}");
            // 再做一次逆操作回到原图（镜像自逆；±90° 与 180° 各自的逆）
            let back = match kind {
                Transform::RotateLeft => Transform::RotateRight,
                Transform::RotateRight => Transform::RotateLeft,
                other => other,
            };
            assert_eq!(
                rows(&transform(moved, back)),
                rows(&sample()),
                "{kind:?} 往返"
            );
        }
        assert_eq!(
            transform(sample(), Transform::RotateLeft).dimensions(),
            (2, 3)
        );
    }

    /// 八种方向：与「源像素落到目标的位置」的原定义逐个核对
    #[test]
    fn orientation_matches_exif_definitions() {
        let cases: [OrientationCase; 8] = [
            (1, (3, 2), vec![vec![10, 11, 12], vec![13, 14, 15]]),
            (2, (3, 2), vec![vec![12, 11, 10], vec![15, 14, 13]]),
            (3, (3, 2), vec![vec![15, 14, 13], vec![12, 11, 10]]),
            (4, (3, 2), vec![vec![13, 14, 15], vec![10, 11, 12]]),
            (5, (2, 3), vec![vec![10, 13], vec![11, 14], vec![12, 15]]),
            (6, (2, 3), vec![vec![13, 10], vec![14, 11], vec![15, 12]]),
            (7, (2, 3), vec![vec![15, 12], vec![14, 11], vec![13, 10]]),
            (8, (2, 3), vec![vec![12, 15], vec![11, 14], vec![10, 13]]),
        ];
        for (orientation, dimensions, want) in cases {
            let oriented = apply_orientation(sample(), orientation);
            assert_eq!(
                oriented.dimensions(),
                dimensions,
                "orientation {orientation}"
            );
            assert_eq!(rows(&oriented), want, "orientation {orientation}");
        }
        // 0 与越界的方向：原样
        assert_eq!(rows(&apply_orientation(sample(), 0)), rows(&sample()));
        assert_eq!(rows(&apply_orientation(sample(), 9)), rows(&sample()));
    }

    #[test]
    fn transform_names_round_trip() {
        for kind in Transform::ALL {
            assert_eq!(Transform::from_name(kind.name()), Some(kind));
        }
        assert_eq!(Transform::from_name("rotate-90"), None);
    }

    /// 缩放：同尺寸原样返回、零尺寸报错、纯色图缩放后仍是纯色
    #[test]
    fn resize_edges() {
        let solid: RgbaImage = ImageBuffer::from_pixel(16, 16, image::Rgba([7, 140, 250, 255]));
        assert_eq!(resize(&solid, 16, 16).unwrap(), solid);
        assert_eq!(
            resize(&solid, 4, 9).unwrap().dimensions(),
            (4, 9),
            "不保比例也照给定的尺寸缩"
        );
        assert_eq!(
            *resize(&solid, 4, 9).unwrap().get_pixel(2, 4),
            image::Rgba([7, 140, 250, 255])
        );
        assert!(resize(&solid, 0, 9).is_err());
        assert!(resize(&solid, 9, 0).is_err());
        assert_eq!(scale_percent(&solid, 25).unwrap().dimensions(), (4, 4));
        assert_eq!(scale_percent(&solid, 5).unwrap().dimensions(), (1, 1));
    }

    /// 尺寸上限：A0 @ 300ppi 这种正经大图放行；一条边超、总像素超、乘法都溢出的一律拒，
    /// 原因里点名实际尺寸与上限
    #[test]
    fn the_dimension_cap_admits_posters_and_refuses_the_absurd() {
        assert_eq!(dimension_issue(1, 1), None);
        assert_eq!(dimension_issue(9933, 14042), None, "A0 @ 300ppi");
        // 一条边顶到上限、总面积没到：放行；两条边都顶到上限就是 42.9 亿像素，拒
        assert_eq!(dimension_issue(MAX_SIDE_PIXELS, 7_629), None);
        assert!(dimension_issue(MAX_SIDE_PIXELS, MAX_SIDE_PIXELS).is_some());
        assert!(
            dimension_issue(0, 9)
                .unwrap()
                .starts_with("缩放后的尺寸无效（0×9）"),
            "零尺寸仍是缩放器自己的话"
        );
        assert_eq!(
            dimension_issue(MAX_SIDE_PIXELS + 1, 4),
            Some("尺寸超出上限（65536×4）：每边最多 65535 像素、总计最多 5 亿像素".to_owned())
        );
        // 两边都没超，乘起来超了
        let wide = dimension_issue(60_000, 60_000).unwrap();
        assert!(wide.starts_with("尺寸超出上限（60000×60000）"), "{wide}");
        let overflowing = dimension_issue(i64::MAX, i64::MAX).unwrap();
        assert!(overflowing.starts_with("尺寸超出上限（9223372036854775807×9223372036854775807）"));
        // 缩放器自己就挡住了：给多大的目标都到不了分配
        let solid: RgbaImage = ImageBuffer::from_pixel(16, 16, image::Rgba([7, 140, 250, 255]));
        let reason = resize(&solid, 1_000_000_000, 1_000_000_000).unwrap_err();
        assert!(
            reason
                .to_string()
                .starts_with("尺寸超出上限（1000000000×1000000000）")
        );
    }
}
