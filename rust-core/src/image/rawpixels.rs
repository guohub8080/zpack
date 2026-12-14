//! HDR 家族（EXR / Radiance HDR / JXL）的原始像素 → RGBA8。
//!
//! 要的是解码器原样吐出的像素，不向 ffmpeg 要某一种固定的像素格式：
//! - swscale 在像素格式之间转换要经过 16 位整数，超过 1 的浮点值被钳到 1（实测）——真 HDR 的高光就没了
//! - 解码器按文件内容挑输出格式：EXR 有半精度 / 单精度 / 整数三种采样、RGB / 灰度、带不带 alpha；
//!   JXL 的位深与通道数写在码流里，探测时格式名还是 unknown
//!
//! 这里按格式名自己解释原始字节（平面顺序、字节序都是 ffmpeg 的像素格式定义里的写法）。
//! 亮度映射：先扫场景白点，最大值超过 [`HDR_TONEMAP_THRESHOLD`] 的走 Reinhard 滚降，否则原样；
//! 整数采样归一化之后都在 1 以内，不会触发。

use image::RgbaImage;

/// 场景最大值不超过它就算 SDR 值域：直通、不压曲线（常规图逐字节不变）
const HDR_TONEMAP_THRESHOLD: f32 = 1.05;

/// RGBA8 每个像素的字节数
const RGBA_PIXEL_BYTES: usize = 4;

/// 半精度浮点偏置指数的偏移量
const HALF_EXPONENT_BIAS: i32 = 15;

/// 半精度浮点次正规数的指数（偏置指数记 0 时按 1 算：1 - 偏置量；10 位尾数 × 2^-14，最小是 2^-24）
const HALF_SUBNORMAL_POWER: i32 = -14;

/// 一路分量；`Luma` 是只有亮度一路的图（三路颜色都取它）
#[derive(Clone, Copy, PartialEq, Eq)]
enum Component {
    Luma,
    Red,
    Green,
    Blue,
    Alpha,
}

/// 一个采样的写法
#[derive(Clone, Copy)]
enum Sample {
    F16 { big_endian: bool },
    F32 { big_endian: bool },
    U8,
    U16 { big_endian: bool },
}

impl Sample {
    /// 采样占的字节数
    fn byte_count(self) -> usize {
        match self {
            Self::U8 => 1,
            Self::F16 { .. } | Self::U16 { .. } => 2,
            Self::F32 { .. } => 4,
        }
    }

    /// 读出一个采样，归一化到 0–1 附近（HDR 可以超过 1）
    fn read(self, raw: &[u8]) -> f32 {
        match self {
            Self::F32 { big_endian } => {
                let bytes: [u8; 4] = raw.try_into().expect("采样恰好 4 字节");
                if big_endian {
                    f32::from_be_bytes(bytes)
                } else {
                    f32::from_le_bytes(bytes)
                }
            }
            Self::F16 { big_endian } => {
                let bytes: [u8; 2] = raw.try_into().expect("采样恰好 2 字节");
                half_to_f32(if big_endian {
                    u16::from_be_bytes(bytes)
                } else {
                    u16::from_le_bytes(bytes)
                })
            }
            Self::U8 => f32::from(raw[0]) / 255.0,
            Self::U16 { big_endian } => {
                let bytes: [u8; 2] = raw.try_into().expect("采样恰好 2 字节");
                let value = if big_endian {
                    u16::from_be_bytes(bytes)
                } else {
                    u16::from_le_bytes(bytes)
                };
                f32::from(value) / 65535.0
            }
        }
    }
}

/// IEEE 754 半精度 → 单精度
fn half_to_f32(bits: u16) -> f32 {
    let sign = if bits & 0x8000 == 0 { 1.0 } else { -1.0 };
    let exponent = i32::from((bits >> 10) & 0x1F);
    let fraction = f32::from(bits & 0x03FF) / 1024.0;
    if exponent == 0 {
        // 次正规数：没有隐含的前导 1
        return sign * fraction * 2.0f32.powi(HALF_SUBNORMAL_POWER);
    }
    if exponent == 0x1F {
        // 无穷大 / NaN
        return sign
            * if fraction == 0.0 {
                f32::INFINITY
            } else {
                f32::NAN
            };
    }
    sign * (1.0 + fraction) * 2.0f32.powi(exponent - HALF_EXPONENT_BIAS)
}

/// 分量表：平面 G、B、R（EXR 的通道按字母序排，解码器吐出的也是这个顺序）
const GBR: &[Component] = &[Component::Green, Component::Blue, Component::Red];

/// 分量表：平面 G、B、R、A
const GBRA: &[Component] = &[
    Component::Green,
    Component::Blue,
    Component::Red,
    Component::Alpha,
];

/// 分量表：一路亮度
const LUMA: &[Component] = &[Component::Luma];

/// 分量表：逐像素交错的亮度、alpha（ffmpeg 的 `ya` 系都是交错存——`ya8` / `ya16` / `yaf32` 没有平面标志）
const LUMA_ALPHA: &[Component] = &[Component::Luma, Component::Alpha];

/// 分量表：逐像素交错的 R、G、B
const RGB: &[Component] = &[Component::Red, Component::Green, Component::Blue];

/// 分量表：逐像素交错的 R、G、B、A
const RGBA: &[Component] = &[
    Component::Red,
    Component::Green,
    Component::Blue,
    Component::Alpha,
];

/// 一种像素格式：分量表 + 采样写法 + 平面存储还是逐像素交错
struct NativeFormat {
    components: &'static [Component],
    sample: Sample,
    planar: bool,
}

/// ffmpeg 的像素格式名 → 布局。三个解码器（EXR / Radiance HDR / JXL）吐得出来的都在表里，其余返回 None
fn native_format(name: &str) -> Option<NativeFormat> {
    use Sample::{F16, F32, U8, U16};
    let (components, sample, planar) = match name {
        // EXR 与 Radiance HDR：平面 GBR 浮点
        "gbrpf32le" => (GBR, F32 { big_endian: false }, true),
        "gbrpf32be" => (GBR, F32 { big_endian: true }, true),
        "gbrapf32le" => (GBRA, F32 { big_endian: false }, true),
        "gbrapf32be" => (GBRA, F32 { big_endian: true }, true),
        "grayf32le" => (LUMA, F32 { big_endian: false }, true),
        "grayf32be" => (LUMA, F32 { big_endian: true }, true),
        // EXR 的亮度 + alpha 通道：逐像素交错的 YA
        "yaf32le" => (LUMA_ALPHA, F32 { big_endian: false }, false),
        "yaf32be" => (LUMA_ALPHA, F32 { big_endian: true }, false),
        // EXR 的半精度通道
        "gbrpf16le" => (GBR, F16 { big_endian: false }, true),
        "gbrpf16be" => (GBR, F16 { big_endian: true }, true),
        "gbrapf16le" => (GBRA, F16 { big_endian: false }, true),
        "gbrapf16be" => (GBRA, F16 { big_endian: true }, true),
        "grayf16le" => (LUMA, F16 { big_endian: false }, true),
        "grayf16be" => (LUMA, F16 { big_endian: true }, true),
        "yaf16le" => (LUMA_ALPHA, F16 { big_endian: false }, false),
        "yaf16be" => (LUMA_ALPHA, F16 { big_endian: true }, false),
        // JXL 的浮点输出是逐像素交错的
        "rgbf32le" => (RGB, F32 { big_endian: false }, false),
        "rgbf32be" => (RGB, F32 { big_endian: true }, false),
        "rgbaf32le" => (RGBA, F32 { big_endian: false }, false),
        "rgbaf32be" => (RGBA, F32 { big_endian: true }, false),
        // 整数采样（EXR 的 UINT 通道、8 位 / 16 位的 JXL）
        "rgb24" => (RGB, U8, false),
        "rgba" => (RGBA, U8, false),
        "gray" => (LUMA, U8, true),
        "ya8" => (LUMA_ALPHA, U8, false),
        "rgb48le" => (RGB, U16 { big_endian: false }, false),
        "rgb48be" => (RGB, U16 { big_endian: true }, false),
        "rgba64le" => (RGBA, U16 { big_endian: false }, false),
        "rgba64be" => (RGBA, U16 { big_endian: true }, false),
        "gray16le" => (LUMA, U16 { big_endian: false }, true),
        "gray16be" => (LUMA, U16 { big_endian: true }, true),
        "ya16le" => (LUMA_ALPHA, U16 { big_endian: false }, false),
        "ya16be" => (LUMA_ALPHA, U16 { big_endian: true }, false),
        _ => return None,
    };
    Some(NativeFormat {
        components,
        sample,
        planar,
    })
}

/// 原始字节解不出来的原因
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NativeError {
    /// 格式名不在表里（解码器吐出了一种没接线的情况）
    UnknownFormat,
    /// 字节数与「宽 × 高 × 分量数 × 每个采样的字节数」对不上
    SizeMismatch,
}

/// 解码器原样吐出的一帧（格式名取自 `showinfo` 的日志）→ 观看态 RGBA8
pub(crate) fn decode(
    bytes: &[u8],
    pixel_format: &str,
    width: u32,
    height: u32,
) -> Result<RgbaImage, NativeError> {
    let Some(format) = native_format(pixel_format) else {
        return Err(NativeError::UnknownFormat);
    };
    let pixel_count = width as usize * height as usize;
    let sample_bytes = format.sample.byte_count();
    let expected = pixel_count
        .checked_mul(format.components.len())
        .and_then(|samples| samples.checked_mul(sample_bytes));
    if expected != Some(bytes.len()) {
        return Err(NativeError::SizeMismatch);
    }
    // 每一路分量在分量表里的位置；灰度图的三路颜色共用亮度
    let position_of = |wanted: Component, fallback: Component| {
        format
            .components
            .iter()
            .position(|component| *component == wanted)
            .or_else(|| {
                format
                    .components
                    .iter()
                    .position(|component| *component == fallback)
            })
    };
    let red = position_of(Component::Red, Component::Luma);
    let green = position_of(Component::Green, Component::Luma);
    let blue = position_of(Component::Blue, Component::Luma);
    let alpha = format
        .components
        .iter()
        .position(|component| *component == Component::Alpha);
    let read = |position: usize, pixel: usize| -> f32 {
        let index = if format.planar {
            position * pixel_count + pixel
        } else {
            pixel * format.components.len() + position
        };
        format
            .sample
            .read(&bytes[index * sample_bytes..index * sample_bytes + sample_bytes])
    };
    let color = |position: Option<usize>, pixel: usize| position.map_or(0.0, |at| read(at, pixel));
    // 场景白点：全图三路颜色的最大值（确定性的；NaN 不参与）
    let mut scene_max = 0f32;
    for pixel in 0..pixel_count {
        for value in [color(red, pixel), color(green, pixel), color(blue, pixel)] {
            if value > scene_max {
                scene_max = value;
            }
        }
    }
    let mut out = Vec::with_capacity(pixel_count * RGBA_PIXEL_BYTES);
    for pixel in 0..pixel_count {
        out.push(float_to_byte(tonemap_reinhard(
            color(red, pixel),
            scene_max,
        )));
        out.push(float_to_byte(tonemap_reinhard(
            color(green, pixel),
            scene_max,
        )));
        out.push(float_to_byte(tonemap_reinhard(
            color(blue, pixel),
            scene_max,
        )));
        // 没有 alpha 就是全不透明；alpha 不参与滚降
        out.push(float_to_byte(alpha.map_or(1.0, |at| read(at, pixel))));
    }
    RgbaImage::from_raw(width, height, out).ok_or(NativeError::SizeMismatch)
}

/// 扩展 Reinhard：白点映射到 1.0，高亮平滑滚降不硬裁。场景最大值没超 [`HDR_TONEMAP_THRESHOLD`] 时原样返回
fn tonemap_reinhard(value: f32, scene_max: f32) -> f32 {
    if scene_max <= HDR_TONEMAP_THRESHOLD {
        return value;
    }
    value * (1.0 + value / (scene_max * scene_max)) / (1.0 + value)
}

/// 浮点亮度 → 8 位：钳到 0–255，半值进位（确定性舍入）
fn float_to_byte(value: f32) -> u8 {
    let scaled = value * 255.0 + 0.5;
    if scaled <= 0.0 {
        0
    } else if scaled >= 255.0 {
        u8::MAX
    } else {
        scaled as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一行 2×1 的平面图：每个平面按给出的顺序依次是各像素的值
    fn planar(planes: [[f32; 2]; 4], used: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        for plane in planes.iter().take(used) {
            for value in plane {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
        }
        bytes
    }

    /// 一行 2×1 的交错图：每个像素依次是各分量的值
    fn packed(pixels: [[f32; 4]; 2], used: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        for pixel in pixels {
            for value in pixel.iter().take(used) {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
        }
        bytes
    }

    /// RGBA8 的通道字节
    fn channel_bytes(pixels: &RgbaImage) -> Vec<u8> {
        pixels.pixels().flat_map(|pixel| pixel.0).collect()
    }

    fn decode_f32(bytes: &[u8], pixel_format: &str) -> Result<RgbaImage, NativeError> {
        decode(bytes, pixel_format, 2, 1)
    }

    #[test]
    fn sdr_range_passes_through() {
        // 平面顺序 G、B、R
        let image = decode_f32(
            &planar([[0.5, 0.5], [0.0, 1.0], [1.0, 0.0], [0.0; 2]], 3),
            "gbrpf32le",
        )
        .expect("字节数对");
        assert_eq!(
            channel_bytes(&image),
            vec![255, 128, 0, 255, 0, 128, 255, 255]
        );
    }

    /// 门禁里的手算值：W=4 时 Reinhard 把 4 压到 1.0、2 压到 0.75、1 压到 0.53125
    #[test]
    fn true_hdr_rolls_off_with_reinhard() {
        assert_eq!(tonemap_reinhard(4.0, 4.0), 1.0);
        assert!((tonemap_reinhard(2.0, 4.0) - 0.75).abs() < 1e-6);
        assert!((tonemap_reinhard(1.0, 4.0) - 0.53125).abs() < 1e-6);
        let image = decode_f32(
            &planar([[2.0, 2.0], [1.0, 1.0], [4.0, 4.0], [0.0; 2]], 3),
            "gbrpf32le",
        )
        .expect("字节数对");
        assert_eq!(
            channel_bytes(&image),
            vec![255, 191, 135, 255, 255, 191, 135, 255]
        );
    }

    #[test]
    fn alpha_is_kept_and_not_rolled_off() {
        let image = decode_f32(
            &planar([[4.0, 4.0], [4.0, 4.0], [4.0, 4.0], [0.25, 1.0]], 4),
            "gbrapf32le",
        )
        .expect("字节数对");
        assert_eq!(
            channel_bytes(&image),
            vec![255, 255, 255, 64, 255, 255, 255, 255]
        );
    }

    #[test]
    fn big_endian_planes_are_read() {
        let mut bytes = Vec::new();
        for plane in [[2.0f32; 2], [1.0; 2], [4.0; 2]] {
            for value in plane {
                bytes.extend_from_slice(&value.to_be_bytes());
            }
        }
        let image = decode_f32(&bytes, "gbrpf32be").expect("字节数对");
        assert_eq!(
            channel_bytes(&image),
            vec![255, 191, 135, 255, 255, 191, 135, 255]
        );
    }

    #[test]
    fn luma_only_is_planar() {
        let gray = decode_f32(
            &planar([[0.25, 0.75], [0.0; 2], [0.0; 2], [0.0; 2]], 1),
            "grayf32le",
        )
        .expect("字节数对");
        assert_eq!(
            channel_bytes(&gray),
            vec![64, 64, 64, 255, 191, 191, 191, 255]
        );
    }

    /// `ya` 系（亮度 + alpha）是逐像素交错的：OpenEXR 写的 Y+A 通道文件经 ffmpeg 吐出来就是这个布局
    #[test]
    fn luma_alpha_is_interleaved() {
        let luma_alpha = decode_f32(
            &packed([[0.5, 0.25, 0.0, 0.0], [0.5, 1.0, 0.0, 0.0]], 2),
            "yaf32le",
        )
        .expect("字节数对");
        assert_eq!(
            channel_bytes(&luma_alpha),
            vec![128, 128, 128, 64, 128, 128, 128, 255]
        );
        // 8 位的 YA 同理：逐像素 (Y, A)
        let image = decode(&[200, 255, 100, 51], "ya8", 2, 1).expect("字节数对");
        assert_eq!(
            channel_bytes(&image),
            vec![200, 200, 200, 255, 100, 100, 100, 51]
        );
    }

    #[test]
    fn packed_float_planes() {
        // JXL 的浮点输出：逐像素交错的 R、G、B、A
        let image = decode_f32(
            &packed([[4.0, 2.0, 1.0, 0.5], [4.0, 2.0, 1.0, 1.0]], 4),
            "rgbaf32le",
        )
        .expect("字节数对");
        assert_eq!(
            channel_bytes(&image),
            vec![255, 191, 135, 128, 255, 191, 135, 255]
        );
    }

    #[test]
    fn half_precision_samples() {
        assert_eq!(half_to_f32(0x3C00), 1.0);
        assert_eq!(half_to_f32(0x4200), 3.0);
        assert_eq!(half_to_f32(0xBC00), -1.0);
        assert_eq!(half_to_f32(0x7BFF), 65504.0);
        assert_eq!(half_to_f32(0x0001), 2.0f32.powi(-24));
        assert!(half_to_f32(0x7C00).is_infinite());
        assert!(half_to_f32(0x7E00).is_nan());
        // 手拼半精度平面：G=2、B=1、R=4、A=0.25
        let mut half_bytes = Vec::new();
        for bits in [0x4000u16, 0x3C00, 0x4400, 0x3400] {
            half_bytes.extend_from_slice(&bits.to_be_bytes());
            half_bytes.extend_from_slice(&bits.to_be_bytes());
        }
        let image = decode(&half_bytes, "gbrapf16be", 2, 1).expect("字节数对");
        assert_eq!(
            channel_bytes(&image),
            vec![255, 191, 135, 64, 255, 191, 135, 64]
        );
    }

    #[test]
    fn integer_samples() {
        let mut bytes = Vec::new();
        for pixel in [[200u8, 100, 50], [0, 255, 128]] {
            bytes.extend_from_slice(&pixel);
        }
        let image = decode(&bytes, "rgb24", 2, 1).expect("字节数对");
        assert_eq!(
            channel_bytes(&image),
            vec![200, 100, 50, 255, 0, 255, 128, 255]
        );
        // 16 位：四舍五入到 8 位
        let mut bytes = Vec::new();
        for value in [0x8000u16, 0xFFFF, 0x0001, 0x0100] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        let image = decode(&bytes, "gray16le", 4, 1).expect("字节数对");
        assert_eq!(
            channel_bytes(&image),
            vec![
                128, 128, 128, 255, 255, 255, 255, 255, 0, 0, 0, 255, 1, 1, 1, 255
            ]
        );
    }

    #[test]
    fn unknown_format_or_wrong_size_is_an_error() {
        assert_eq!(
            decode_f32(&[0; 24], "yuv420p"),
            Err(NativeError::UnknownFormat)
        );
        assert_eq!(
            decode_f32(&[0; 23], "gbrpf32le"),
            Err(NativeError::SizeMismatch)
        );
    }

    #[test]
    fn byte_conversion_clamps_and_rounds() {
        assert_eq!(float_to_byte(-3.0), 0);
        assert_eq!(float_to_byte(0.0), 0);
        assert_eq!(float_to_byte(0.5), 128);
        assert_eq!(float_to_byte(0.998), 254);
        assert_eq!(float_to_byte(0.999), 255);
        assert_eq!(float_to_byte(7.0), 255);
        assert_eq!(float_to_byte(f32::NAN), 0);
    }

    /// 表里每种格式都得能解出一个最小样本（宽 × 高 = 2 × 1）
    #[test]
    fn every_supported_format_decodes() {
        let names = [
            "gbrpf32le",
            "gbrpf32be",
            "gbrapf32le",
            "gbrapf32be",
            "grayf32le",
            "grayf32be",
            "yaf32le",
            "yaf32be",
            "gbrpf16le",
            "gbrpf16be",
            "gbrapf16le",
            "gbrapf16be",
            "grayf16le",
            "grayf16be",
            "yaf16le",
            "yaf16be",
            "rgbf32le",
            "rgbf32be",
            "rgbaf32le",
            "rgbaf32be",
            "rgb24",
            "rgba",
            "gray",
            "ya8",
            "rgb48le",
            "rgb48be",
            "rgba64le",
            "rgba64be",
            "gray16le",
            "gray16be",
            "ya16le",
            "ya16be",
        ];
        for name in names {
            let format = native_format(name).expect("表里有");
            let byte_count = 2 * format.components.len() * format.sample.byte_count();
            let decoded = decode(&vec![0x00; byte_count], name, 2, 1);
            assert!(decoded.is_ok(), "{name}");
            // 字节数不对一律报错
            assert_eq!(
                decode(&vec![0x00; byte_count - 1], name, 2, 1),
                Err(NativeError::SizeMismatch),
                "{name}"
            );
        }
    }
}
