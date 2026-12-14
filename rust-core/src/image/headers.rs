//! `image info` 的只读头部解析：尺寸、色彩模型与 EXIF 方向——不解码像素。
//!
//! 色彩模型的叫法沿用 Go 侧 `image.DecodeConfig` 那一套（rgba / nrgba / gray / gray16 / cmyk /
//! ycbcr / ycbcra / other / unknown），逐格式从文件头推出：
//! - PNG：1–8 位灰度 gray、16 位灰度 gray16；8 位真彩 rgba；8 位带透明通道（灰+alpha、RGBA）nrgba；
//!   调色板与全部 16 位彩色的变体 other
//! - JPEG：单分量 gray；三分量 ycbcr（没有 JFIF、Adobe transform 为 0、或分量标识是 `R` `G` `B`
//!   的 RGB 图是 rgba）；四分量 cmyk
//! - GIF：有全局色表 other，没有 unknown
//! - BMP：8 位及以下 other，24 / 32 位 rgba
//! - TIFF：按 PhotometricInterpretation、BitsPerSample、ExtraSamples 推；Go 侧解不了的 YCbCr / CMYK
//!   的 TIFF 这里照样报出来
//! - WebP：有损 VP8 ycbcr、带透明通道的 ycbcra、无损 VP8L nrgba

use std::io::{BufRead, Read, Seek, SeekFrom};

use image::ImageFormat;

use super::exif::{JpegFrame, JpegScan, orientation_of, read_first_ifd, scan_jpeg};
use super::tiffmeta::{
    Ifd, TAG_BITS_PER_SAMPLE, TAG_EXTRA_SAMPLES, TAG_IMAGE_LENGTH, TAG_IMAGE_WIDTH, TAG_PHOTOMETRIC,
};

/// 读不完整时的原因
const TRUNCATED_TEXT: &str = "文件头不完整（文件被截断或不是该格式）";

/// 头部信息
pub(crate) struct ImageHeader {
    pub width: u32,
    pub height: u32,
    pub color_model: &'static str,
    /// EXIF Orientation（0 = 无标签）
    pub orientation: i32,
}

/// 从文件头读出尺寸、色彩模型与 EXIF 方向。失败的原因是对外的文案
pub(crate) fn read_header<R: BufRead + Seek>(
    reader: &mut R,
    format: ImageFormat,
) -> Result<ImageHeader, String> {
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|seek_err| seek_err.to_string())?;
    match format {
        ImageFormat::Jpeg => read_jpeg(reader),
        ImageFormat::Png => read_png(reader),
        ImageFormat::Gif => read_gif(reader),
        ImageFormat::Bmp => read_bmp(reader),
        ImageFormat::Tiff => read_tiff(reader),
        ImageFormat::WebP => read_webp(reader),
        _ => Err("无法识别的图片格式".to_string()),
    }
}

fn read_array<R: Read, const SIZE: usize>(reader: &mut R) -> Result<[u8; SIZE], String> {
    let mut buffer = [0u8; SIZE];
    reader.read_exact(&mut buffer).map_err(|_| TRUNCATED_TEXT)?;
    Ok(buffer)
}

fn be_u32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn le_u16(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}

fn le_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

/// 3 字节的小端整数（WebP 的画布尺寸少一个字节）
fn le_u24(bytes: &[u8]) -> u32 {
    u32::from(bytes[0]) | (u32::from(bytes[1]) << 8) | (u32::from(bytes[2]) << 16)
}

fn zero_size_error() -> String {
    "宽或高为 0（不是有效的图片）".to_string()
}

// ── JPEG ──

fn read_jpeg<R: BufRead + Seek>(reader: &mut R) -> Result<ImageHeader, String> {
    let scan = scan_jpeg(reader);
    let Some(frame) = scan.frame else {
        return Err(TRUNCATED_TEXT.to_string());
    };
    if frame.width == 0 || frame.height == 0 {
        return Err("宽或高为 0（高度靠 DNL 标记补的 JPEG 不支持）".to_string());
    }
    let color_model = match frame.components {
        1 => "gray",
        3 => {
            if is_rgb_jpeg(&scan, &frame) {
                "rgba"
            } else {
                "ycbcr"
            }
        }
        4 => "cmyk",
        _ => return Err(format!("分量数异常（{}）", frame.components)),
    };
    Ok(ImageHeader {
        width: frame.width,
        height: frame.height,
        color_model,
        orientation: scan.orientation,
    })
}

/// 三个分量的 JPEG 是 RGB 而不是 YCbCr：JFIF 的一定不是；Adobe transform 为 0 的一定是；
/// 否则看分量标识是不是 `R` `G` `B`
fn is_rgb_jpeg(scan: &JpegScan, frame: &JpegFrame) -> bool {
    if scan.jfif {
        return false;
    }
    if scan.adobe_transform == Some(0) {
        return true;
    }
    let component_ids = frame.component_ids;
    component_ids[0] == b'R' && component_ids[1] == b'G' && component_ids[2] == b'B'
}

// ── PNG ──

/// PNG 的文件签名
const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// IHDR 数据块的字节数：长度 4 + 类型 4 + 数据 13 + CRC 4
const PNG_IHDR_CHUNK_BYTES: usize = 25;

fn read_png<R: Read>(reader: &mut R) -> Result<ImageHeader, String> {
    let signature = read_array::<R, 8>(reader)?;
    if signature != PNG_SIGNATURE {
        return Err("文件头不是 PNG".to_string());
    }
    let chunk = read_array::<R, PNG_IHDR_CHUNK_BYTES>(reader)?;
    if &chunk[4..8] != b"IHDR" || be_u32(&chunk[0..4]) != 13 {
        return Err("首个数据块不是 IHDR".to_string());
    }
    if crc32fast::hash(&chunk[4..21]) != be_u32(&chunk[21..25]) {
        return Err("IHDR 的 CRC 不符（文件损坏）".to_string());
    }
    let width = be_u32(&chunk[8..12]);
    let height = be_u32(&chunk[12..16]);
    if width == 0 || height == 0 {
        return Err(zero_size_error());
    }
    let bit_depth = chunk[16];
    let color_type = chunk[17];
    let color_model = match (color_type, bit_depth) {
        (0, 1 | 2 | 4 | 8) => "gray",
        (0, 16) => "gray16",
        (2, 8) => "rgba",
        (2, 16) => "other",
        (3, 1 | 2 | 4 | 8) => "other",
        (4, 8) | (6, 8) => "nrgba",
        (4, 16) | (6, 16) => "other",
        _ => {
            return Err(format!(
                "色彩类型 {color_type} 与位深 {bit_depth} 的组合不合法"
            ));
        }
    };
    Ok(ImageHeader {
        width,
        height,
        color_model,
        orientation: 0,
    })
}

// ── GIF ──

/// GIF 的逻辑屏幕描述符里「有全局色表」的标志位
const GIF_GLOBAL_COLOR_TABLE_FLAG: u8 = 0x80;

fn read_gif<R: Read>(reader: &mut R) -> Result<ImageHeader, String> {
    // 签名 6 字节 + 逻辑屏幕描述符 7 字节
    let header = read_array::<R, 13>(reader)?;
    if &header[..6] != b"GIF87a" && &header[..6] != b"GIF89a" {
        return Err("文件头不是 GIF 87a / 89a".to_string());
    }
    let width = u32::from(le_u16(&header[6..8]));
    let height = u32::from(le_u16(&header[8..10]));
    if width == 0 || height == 0 {
        return Err(zero_size_error());
    }
    let color_model = if header[10] & GIF_GLOBAL_COLOR_TABLE_FLAG != 0 {
        "other"
    } else {
        "unknown"
    };
    Ok(ImageHeader {
        width,
        height,
        color_model,
        orientation: 0,
    })
}

// ── BMP ──

/// BITMAPCOREHEADER 的长度（OS/2 的 12 字节头，宽高是 16 位）
const BMP_CORE_HEADER_BYTES: u32 = 12;

/// 文件头 + BITMAPCOREHEADER 的字节数
const BMP_CORE_HEAD_BYTES: usize = 14 + 12;

/// 文件头 + 读到 32 位头的位深字段为止的字节数
const BMP_INFO_HEAD_BYTES: usize = 30;

/// BITMAPINFOHEADER 的长度（40 字节起，宽高是 32 位）
const BMP_INFO_HEADER_BYTES: u32 = 40;

fn read_bmp<R: Read>(reader: &mut R) -> Result<ImageHeader, String> {
    // 文件头 14 字节 + 头 12 字节（BITMAPCOREHEADER 到此为止；更长的头再补读位深那一段）
    let mut header = [0u8; BMP_INFO_HEAD_BYTES];
    reader
        .read_exact(&mut header[..BMP_CORE_HEAD_BYTES])
        .map_err(|_| TRUNCATED_TEXT)?;
    if &header[..2] != b"BM" {
        return Err("文件头不是 BMP".to_string());
    }
    let header_len = le_u32(&header[14..18]);
    if header_len >= BMP_INFO_HEADER_BYTES {
        reader
            .read_exact(&mut header[BMP_CORE_HEAD_BYTES..])
            .map_err(|_| TRUNCATED_TEXT)?;
    }
    let (width, height, bits_per_pixel) = if header_len == BMP_CORE_HEADER_BYTES {
        (
            u32::from(le_u16(&header[18..20])),
            u32::from(le_u16(&header[20..22])),
            u32::from(le_u16(&header[24..26])),
        )
    } else if header_len >= BMP_INFO_HEADER_BYTES {
        let signed_width = i32::from_le_bytes([header[18], header[19], header[20], header[21]]);
        // 高度为负 = 自上而下存储，绝对值才是高度
        let signed_height = i32::from_le_bytes([header[22], header[23], header[24], header[25]]);
        if signed_width < 0 {
            return Err("宽度为负（BMP 头损坏）".to_string());
        }
        (
            signed_width.unsigned_abs(),
            signed_height.unsigned_abs(),
            u32::from(le_u16(&header[28..30])),
        )
    } else {
        return Err(format!("DIB 头的长度异常（{header_len}）"));
    };
    if width == 0 || height == 0 {
        return Err(zero_size_error());
    }
    // 调色板位深没有统一的色彩模型可报；16 位（RGB565 之类）同理
    let color_model = if bits_per_pixel == 24 || bits_per_pixel == 32 {
        "rgba"
    } else {
        "other"
    };
    Ok(ImageHeader {
        width,
        height,
        color_model,
        orientation: 0,
    })
}

// ── WebP ──

fn read_webp<R: BufRead + Seek>(reader: &mut R) -> Result<ImageHeader, String> {
    let riff = read_array::<R, 12>(reader)?;
    if &riff[..4] != b"RIFF" || &riff[8..12] != b"WEBP" {
        return Err("文件头不是 WebP（缺 RIFF / WEBP 标记）".to_string());
    }
    loop {
        // 第一个图像数据块说了算：VP8X 的画布尺寸先于实际的图像块
        let Ok(chunk_head) = read_array::<R, 8>(reader) else {
            return Err("没有图像数据块（只有容器头）".to_string());
        };
        let chunk_size = u64::from(le_u32(&chunk_head[4..8]));
        match &chunk_head[..4] {
            b"VP8X" => {
                let flags = read_array::<R, 10>(reader)?;
                let color_model = if flags[0] & WEBP_ALPHA_FLAG != 0 {
                    "ycbcra"
                } else {
                    "ycbcr"
                };
                return Ok(ImageHeader {
                    width: le_u24(&flags[4..7]) + 1,
                    height: le_u24(&flags[7..10]) + 1,
                    color_model,
                    orientation: 0,
                });
            }
            b"VP8 " => {
                let frame_head = read_array::<R, 10>(reader)?;
                if frame_head[3..6] != [0x9D, 0x01, 0x2A] {
                    return Err("VP8 帧头损坏（缺起始码）".to_string());
                }
                return Ok(ImageHeader {
                    width: u32::from(le_u16(&frame_head[6..8])) & WEBP_DIMENSION_MASK,
                    height: u32::from(le_u16(&frame_head[8..10])) & WEBP_DIMENSION_MASK,
                    color_model: "ycbcr",
                    orientation: 0,
                });
            }
            b"VP8L" => {
                let frame_head = read_array::<R, 5>(reader)?;
                if frame_head[0] != WEBP_LOSSLESS_MARKER {
                    return Err("VP8L 帧头损坏".to_string());
                }
                let dimensions = le_u32(&frame_head[1..5]);
                return Ok(ImageHeader {
                    width: (dimensions & WEBP_DIMENSION_MASK) + 1,
                    height: ((dimensions >> 14) & WEBP_DIMENSION_MASK) + 1,
                    color_model: "nrgba",
                    orientation: 0,
                });
            }
            _ => {
                // 其他块跳过；块的字节数为奇数时补 1 字节
                let padded_size = chunk_size + (chunk_size & 1);
                reader
                    .seek(SeekFrom::Current(padded_size as i64))
                    .map_err(|_| TRUNCATED_TEXT.to_string())?;
            }
        }
    }
}

/// VP8X 标志里的「带透明通道」位
const WEBP_ALPHA_FLAG: u8 = 0x10;

/// 帧头里尺寸字段的位数（14 位；VP8 的高 2 位是别的标志）
const WEBP_DIMENSION_MASK: u32 = 0x3FFF;

/// VP8L 帧头的首个字节
const WEBP_LOSSLESS_MARKER: u8 = 0x2F;

// ── TIFF ──

fn read_tiff<R: BufRead + Seek>(reader: &mut R) -> Result<ImageHeader, String> {
    let Some((ifd_bytes, tiff_header)) = read_first_ifd(reader) else {
        return Err(TRUNCATED_TEXT.to_string());
    };
    let Some(ifd) = Ifd::parse(&ifd_bytes, tiff_header, 0) else {
        return Err(TRUNCATED_TEXT.to_string());
    };
    let Some(width) = ifd.first_integer(TAG_IMAGE_WIDTH) else {
        return Err("缺 ImageWidth 标签".to_string());
    };
    let Some(height) = ifd.first_integer(TAG_IMAGE_LENGTH) else {
        return Err("缺 ImageLength 标签".to_string());
    };
    let (Ok(width), Ok(height)) = (u32::try_from(width), u32::try_from(height)) else {
        return Err("尺寸超出 32 位".to_string());
    };
    if width == 0 || height == 0 {
        return Err(zero_size_error());
    }
    // 规范里 BitsPerSample 缺省是 1
    let mut bits_per_sample: Vec<u32> = ifd
        .find(TAG_BITS_PER_SAMPLE)
        .map(|entry| ifd.integers(entry))
        .unwrap_or_default()
        .into_iter()
        .map(|bits| u32::try_from(bits).unwrap_or(u32::MAX))
        .collect();
    if bits_per_sample.is_empty() {
        bits_per_sample.push(1);
    }
    let color_model = tiff_color_model(&ifd, &bits_per_sample);
    Ok(ImageHeader {
        width,
        height,
        color_model,
        orientation: orientation_of(&ifd),
    })
}

/// TIFF 的色彩模型叫法：PhotometricInterpretation（0 白为零 / 1 黑为零 / 2 RGB / 3 调色板 /
/// 5 CMYK / 6 YCbCr）加上位深与 ExtraSamples（1 关联 alpha / 2 非关联 alpha）
fn tiff_color_model(ifd: &Ifd, bits_per_sample: &[u32]) -> &'static str {
    const PHOTOMETRIC_WHITE_IS_ZERO: u64 = 0;
    const PHOTOMETRIC_BLACK_IS_ZERO: u64 = 1;
    const PHOTOMETRIC_RGB: u64 = 2;
    const PHOTOMETRIC_PALETTE: u64 = 3;
    const PHOTOMETRIC_CMYK: u64 = 5;
    const PHOTOMETRIC_YCBCR: u64 = 6;

    const EXTRA_SAMPLE_UNASSOCIATED_ALPHA: u64 = 2;

    let all_eight_bit = bits_per_sample.iter().all(|bits| *bits == 8);
    match ifd
        .first_integer(TAG_PHOTOMETRIC)
        .unwrap_or(PHOTOMETRIC_WHITE_IS_ZERO)
    {
        PHOTOMETRIC_RGB => match bits_per_sample.len() {
            3 => {
                if all_eight_bit {
                    "rgba"
                } else {
                    "other"
                }
            }
            4 => {
                if !all_eight_bit {
                    "other"
                } else if ifd.first_integer(TAG_EXTRA_SAMPLES)
                    == Some(EXTRA_SAMPLE_UNASSOCIATED_ALPHA)
                {
                    "nrgba"
                } else {
                    "rgba"
                }
            }
            _ => "other",
        },
        PHOTOMETRIC_PALETTE => "other",
        PHOTOMETRIC_WHITE_IS_ZERO | PHOTOMETRIC_BLACK_IS_ZERO => {
            if bits_per_sample == [16] {
                "gray16"
            } else if bits_per_sample == [1] || bits_per_sample == [8] {
                "gray"
            } else {
                "other"
            }
        }
        PHOTOMETRIC_CMYK => "cmyk",
        PHOTOMETRIC_YCBCR => "ycbcr",
        _ => "other",
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn header_of(format: ImageFormat, bytes: &[u8]) -> Result<ImageHeader, String> {
        read_header(&mut Cursor::new(bytes), format)
    }

    /// 13 字节的 IHDR：宽、高、位深、色彩类型，CRC 现算
    fn png_header(
        width: u32,
        height: u32,
        bit_depth: u8,
        color_type: u8,
    ) -> [u8; PNG_IHDR_CHUNK_BYTES] {
        let mut chunk = [0u8; PNG_IHDR_CHUNK_BYTES];
        chunk[3] = 13;
        chunk[4..8].copy_from_slice(b"IHDR");
        chunk[8..12].copy_from_slice(&width.to_be_bytes());
        chunk[12..16].copy_from_slice(&height.to_be_bytes());
        chunk[16] = bit_depth;
        chunk[17] = color_type;
        let checksum = crc32fast::hash(&chunk[4..21]);
        chunk[21..25].copy_from_slice(&checksum.to_be_bytes());
        chunk
    }

    fn png_bytes(width: u32, height: u32, bit_depth: u8, color_type: u8) -> Vec<u8> {
        let mut bytes = PNG_SIGNATURE.to_vec();
        bytes.extend_from_slice(&png_header(width, height, bit_depth, color_type));
        bytes
    }

    /// PNG 的色彩模型逐组合验证；坏 CRC、零尺寸、非法组合报错
    #[test]
    fn png_header_models() {
        let cases = [
            (1, 0, "gray"),
            (2, 0, "gray"),
            (4, 0, "gray"),
            (8, 0, "gray"),
            (16, 0, "gray16"),
            (8, 2, "rgba"),
            (16, 2, "other"),
            (1, 3, "other"),
            (8, 3, "other"),
            (8, 4, "nrgba"),
            (16, 4, "other"),
            (8, 6, "nrgba"),
            (16, 6, "other"),
        ];
        for (bit_depth, color_type, want) in cases {
            let bytes = png_bytes(640, 480, bit_depth, color_type);
            let header = header_of(ImageFormat::Png, &bytes).unwrap();
            assert_eq!(
                (header.width, header.height, header.color_model),
                (640, 480, want)
            );
        }
        let bad = png_bytes(10, 10, 8, 7);
        assert!(header_of(ImageFormat::Png, &bad).is_err());
        let zero = png_bytes(0, 10, 8, 2);
        assert!(header_of(ImageFormat::Png, &zero).is_err());
        let mut corrupt = png_bytes(10, 10, 8, 2);
        corrupt[20] ^= 0xFF;
        assert!(header_of(ImageFormat::Png, &corrupt).is_err());
        // 只有签名
        assert!(header_of(ImageFormat::Png, &PNG_SIGNATURE).is_err());
    }

    #[test]
    fn gif_header_models() {
        let mut with_table = b"GIF89a".to_vec();
        with_table.extend_from_slice(&320u16.to_le_bytes());
        with_table.extend_from_slice(&240u16.to_le_bytes());
        with_table.extend_from_slice(&[0x80 | 0x07, 0, 0]);
        let header = header_of(ImageFormat::Gif, &with_table).unwrap();
        assert_eq!(
            (header.width, header.height, header.color_model),
            (320, 240, "other")
        );
        with_table[10] = 0x07;
        let header = header_of(ImageFormat::Gif, &with_table).unwrap();
        assert_eq!(header.color_model, "unknown");
        let mut local_only = b"GIF87a\x01\x00\x01\x00\x00\x00\x00".to_vec();
        local_only[0] = b'X';
        assert!(header_of(ImageFormat::Gif, &local_only).is_err());
        assert!(header_of(ImageFormat::Gif, b"GIF89a\x10\x00").is_err());
    }

    #[test]
    fn bmp_header_models() {
        // 40 字节头、24 位
        let mut info = vec![b'B', b'M', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        info.extend_from_slice(&40u32.to_le_bytes());
        info.extend_from_slice(&640i32.to_le_bytes());
        info.extend_from_slice(&(-480i32).to_le_bytes());
        info.extend_from_slice(&1u16.to_le_bytes());
        info.extend_from_slice(&24u16.to_le_bytes());
        let header = header_of(ImageFormat::Bmp, &info).unwrap();
        assert_eq!(
            (header.width, header.height, header.color_model),
            (640, 480, "rgba")
        );
        info[28] = 8;
        let header = header_of(ImageFormat::Bmp, &info).unwrap();
        assert_eq!(header.color_model, "other");
        // OS/2 的 12 字节头
        let mut core = vec![b'B', b'M', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        core.extend_from_slice(&12u32.to_le_bytes());
        core.extend_from_slice(&100u16.to_le_bytes());
        core.extend_from_slice(&50u16.to_le_bytes());
        core.extend_from_slice(&1u16.to_le_bytes());
        core.extend_from_slice(&4u16.to_le_bytes());
        let header = header_of(ImageFormat::Bmp, &core).unwrap();
        assert_eq!(
            (header.width, header.height, header.color_model),
            (100, 50, "other")
        );
        // 魔数不对
        info[0] = b'X';
        assert!(header_of(ImageFormat::Bmp, &info).is_err());
    }

    /// VP8X 说画布尺寸与透明标志；没有 VP8X 时看第一个图像块
    #[test]
    fn webp_header_models() {
        let riff = |body_len: u32| {
            let mut bytes = b"RIFF".to_vec();
            bytes.extend_from_slice(&body_len.to_le_bytes());
            bytes.extend_from_slice(b"WEBP");
            bytes
        };
        let mut extended = riff(18);
        extended.extend_from_slice(b"VP8X\x0a\x00\x00\x00");
        extended.push(0x10);
        extended.extend_from_slice(&[0, 0, 0]);
        extended.extend_from_slice(&[99, 0, 0, 199, 0, 0]);
        let header = header_of(ImageFormat::WebP, &extended).unwrap();
        assert_eq!(
            (header.width, header.height, header.color_model),
            (100, 200, "ycbcra")
        );
        extended[20] = 0;
        let header = header_of(ImageFormat::WebP, &extended).unwrap();
        assert_eq!(header.color_model, "ycbcr");

        let mut lossy = riff(18);
        lossy.extend_from_slice(b"VP8 \x0a\x00\x00\x00");
        lossy.extend_from_slice(&[0, 0, 0, 0x9D, 0x01, 0x2A]);
        lossy.extend_from_slice(&640u16.to_le_bytes());
        lossy.extend_from_slice(&480u16.to_le_bytes());
        let header = header_of(ImageFormat::WebP, &lossy).unwrap();
        assert_eq!(
            (header.width, header.height, header.color_model),
            (640, 480, "ycbcr")
        );

        let mut lossless = riff(13);
        lossless.extend_from_slice(b"VP8L\x05\x00\x00\x00");
        let dimensions = (639u32) | (479u32 << 14);
        lossless.push(0x2F);
        lossless.extend_from_slice(&dimensions.to_le_bytes());
        let header = header_of(ImageFormat::WebP, &lossless).unwrap();
        assert_eq!(
            (header.width, header.height, header.color_model),
            (640, 480, "nrgba")
        );

        // 先来一个不认识的块（奇数长度补 1 字节）也不碍事
        let mut skipped = riff(0);
        skipped.extend_from_slice(b"ICCP\x03\x00\x00\x00abc\x00");
        skipped.extend_from_slice(&lossless[12..]);
        assert_eq!(
            header_of(ImageFormat::WebP, &skipped).unwrap().color_model,
            "nrgba"
        );

        let mut no_image = riff(4);
        no_image.extend_from_slice(b"ICCP\x00\x00\x00\x00");
        assert!(header_of(ImageFormat::WebP, &no_image).is_err());
        assert!(header_of(ImageFormat::WebP, b"RIFF\x00\x00\x00\x00WAVA").is_err());
    }

    /// JPEG 的四种色彩模型：gray / ycbcr / rgba（Adobe transform 0、分量标识 R G B）/ cmyk
    #[test]
    fn jpeg_header_models() {
        fn jpeg(marker: u8, app: &[u8], frame: &[u8]) -> Vec<u8> {
            let mut bytes = vec![0xFF, 0xD8, 0xFF, marker];
            bytes.extend((app.len() as u16 + 2).to_be_bytes());
            bytes.extend_from_slice(app);
            bytes.push(0xFF);
            bytes.push(0xC0);
            bytes.extend((frame.len() as u16 + 2).to_be_bytes());
            bytes.extend_from_slice(frame);
            bytes
        }
        fn frame(components: &[u8]) -> Vec<u8> {
            let mut frame = vec![8];
            frame.extend(300u16.to_be_bytes());
            frame.extend(200u16.to_be_bytes());
            frame.push(components.len() as u8);
            for component_id in components {
                frame.extend_from_slice(&[*component_id, 0x11, 0]);
            }
            frame
        }
        let plain = jpeg(
            0xE0,
            b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0",
            &frame(&[1, 2, 3]),
        );
        assert_eq!(
            header_of(ImageFormat::Jpeg, &plain).unwrap().color_model,
            "ycbcr"
        );
        assert_eq!(
            header_of(ImageFormat::Jpeg, &jpeg(0xE0, b"", &frame(&[1])))
                .unwrap()
                .color_model,
            "gray"
        );
        assert_eq!(
            header_of(
                ImageFormat::Jpeg,
                &jpeg(0xEE, b"Adobe\x00\x64\0\0\0\0\0", &frame(&[1, 2, 3]))
            )
            .unwrap()
            .color_model,
            "rgba"
        );
        assert_eq!(
            header_of(ImageFormat::Jpeg, &jpeg(0xE0, b"", &frame(b"RGB")))
                .unwrap()
                .color_model,
            "rgba"
        );
        // JFIF 优先：分量标识是 R G B 也当 YCbCr
        assert_eq!(
            header_of(
                ImageFormat::Jpeg,
                &jpeg(0xE0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0", &frame(b"RGB"))
            )
            .unwrap()
            .color_model,
            "ycbcr"
        );
        assert_eq!(
            header_of(ImageFormat::Jpeg, &jpeg(0xE0, b"", &frame(&[1, 2, 3, 4])))
                .unwrap()
                .color_model,
            "cmyk"
        );
        // 没有帧头
        assert!(header_of(ImageFormat::Jpeg, &[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x02]).is_err());
        let header = header_of(ImageFormat::Jpeg, &plain).unwrap();
        assert_eq!((header.width, header.height), (200, 300));
    }

    /// TIFF 的色彩模型：RGB / 带 alpha / 灰度 / 调色板 / YCbCr / CMYK
    #[test]
    fn tiff_header_models() {
        /// 小端的单目录 TIFF：每项给（标签，类型，个数，值或偏移）；放不进值槽的数据跟在目录后面
        fn tiff(entries: &[(u16, u16, u32, u32)], out_of_line: &[u16]) -> Vec<u8> {
            let mut bytes = b"II*\0\x08\x00\x00\x00".to_vec();
            bytes.extend((entries.len() as u16).to_le_bytes());
            let data_offset = (8 + 2 + entries.len() * 12 + 4) as u32;
            for (tag, type_code, count, value) in entries {
                // 值给 0 而数据放不进值槽（多于两个 SHORT）：把数据区的偏移填进去
                let value = if *count > 2 && *value == 0 {
                    data_offset
                } else {
                    *value
                };
                bytes.extend(tag.to_le_bytes());
                bytes.extend(type_code.to_le_bytes());
                bytes.extend(count.to_le_bytes());
                bytes.extend(value.to_le_bytes());
            }
            bytes.extend(0u32.to_le_bytes());
            assert_eq!(bytes.len(), data_offset as usize);
            for value in out_of_line {
                bytes.extend(value.to_le_bytes());
            }
            bytes
        }
        /// （首 IFD 的条目，BitsPerSample，期望的彩色模型）
        type ColorCase<'a> = (&'a [(u16, u16, u32, u32)], &'a [u16], &'a str);
        const SHORT: u16 = 3;
        const LONG: u16 = 4;
        let width = (256u16, LONG, 1u32, 640u32);
        let height = (257u16, LONG, 1u32, 480u32);
        let photometric = |value: u32| (262u16, SHORT, 1u32, value);
        let cases: [ColorCase; 11] = [
            (
                &[width, height, (258, SHORT, 3, 0), photometric(2)],
                &[8, 8, 8],
                "rgba",
            ),
            (
                &[width, height, (258, SHORT, 3, 0), photometric(2)],
                &[16, 16, 16],
                "other",
            ),
            (
                &[
                    width,
                    height,
                    (258, SHORT, 4, 0),
                    photometric(2),
                    (338, SHORT, 1, 1),
                ],
                &[8, 8, 8, 8],
                "rgba",
            ),
            (
                &[
                    width,
                    height,
                    (258, SHORT, 4, 0),
                    photometric(2),
                    (338, SHORT, 1, 2),
                ],
                &[8, 8, 8, 8],
                "nrgba",
            ),
            (
                &[width, height, (258, SHORT, 1, 8), photometric(1)],
                &[],
                "gray",
            ),
            (&[width, height, photometric(0)], &[], "gray"),
            (
                &[width, height, (258, SHORT, 1, 16), photometric(1)],
                &[],
                "gray16",
            ),
            (
                &[width, height, (258, SHORT, 1, 1), photometric(1)],
                &[],
                "gray",
            ),
            (&[width, height, photometric(3)], &[], "other"),
            (&[width, height, photometric(6)], &[], "ycbcr"),
            (&[width, height, photometric(5)], &[], "cmyk"),
        ];
        for (entries, out_of_line, want) in cases {
            let header = header_of(ImageFormat::Tiff, &tiff(entries, out_of_line)).unwrap();
            assert_eq!(
                (header.width, header.height, header.color_model),
                (640, 480, want)
            );
        }
        let missing_width = [(257u16, LONG, 1u32, 480u32), photometric(1)];
        assert!(header_of(ImageFormat::Tiff, &tiff(&missing_width, &[])).is_err());
        let zero_width = [(256u16, LONG, 1u32, 0u32), height, photometric(1)];
        assert!(header_of(ImageFormat::Tiff, &tiff(&zero_width, &[])).is_err());
        // 头在、目录不在
        assert!(header_of(ImageFormat::Tiff, b"II*\0\xff\xff\xff\xff").is_err());
    }
}
