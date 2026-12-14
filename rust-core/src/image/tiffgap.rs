//! TIFF 读取缺口：调色板（PhotometricInterpretation=3）与 YCbCr（=6）两类 TIFF。
//!
//! `image` 与 `tiff` 两个库都解不了它们——tiff 0.11 的解码器把 Palette 当不支持的颜色类型，
//! 带色度子采样的 YCbCr 只认 JPEG 压缩——而伪彩显微图、扫描件、相机直出、ffmpeg 写的 TIFF 里
//! 这两类很常见（Go 侧的调色板 TIFF 读得了，这里不能退步）。
//!
//! 另补一维编码的 CCITT Group 3 传真（Compression=3）：`tiff` 只认 Group 4，一维的 Group 3
//! 交给它自带的 `fax`。二维编码的行 `fax` 解不了——那一种明确认出来之后交给内置的 FFmpeg
//! （[`ffmpeg_tail`]；FFmpeg 解不好的 TIFF 会静默吐出一帧垃圾，别的不交给它）。
//! 再补 2 / 4 位采样的灰度 TIFF（`tiff` 只认 1、8、16 位）：它就是一张色板为灰阶坡道的调色板图。
//! JPEG 压缩的 YCbCr 也在这里：`tiff` 库解得出采样，`image` 库却不认这种颜色类型。
//! `tiff` 没有 ZSTD / LZMA 的解压（内置的 FFmpeg 也没编这两种）：这两种压缩的条带在这里解，
//! 8 / 16 位的普通灰度与 RGB 也由这里读（带额外采样的不碰）。
//! 只补这几类：条带（strip）与瓦片（tile）、不压缩 / PackBits / LZW / Deflate / ZSTD / LZMA / JPEG、水平差分预测、
//! 经典 TIFF 与 BigTIFF。其余类型仍交给 `image`，这里不管。
//!
//! 「低位在前」的 TIFF（FillOrder=2，老式传真卡与绘图软件的写法）两个库都不认，由这里先在内存里
//! 翻成常规位序再解码（[`bits_are_lsb_first`] / [`normalize_bit_order`]）。
//! 色度子采样按 TIFF 的「块组」（clump）布局展开，读法与 libtiff 一致：
//! 块组里先是一组亮度（按行），再是 Cb，再是 Cr；YCbCr→RGB 用 JPEG 的全范围 BT.601 系数。
//! 4×2 / 4×4 的块组有两种写法（TIFF 6.0 规格给每 2 列 / 2 行亮度配一对色度，libtiff 整组只配一对），
//! 两种都认，按条带的长度区分。

use std::convert::Infallible;
use std::io::{BufRead, Read, Seek};
use std::ops::Range;

use fax::decoder::Group3Decoder;
use image::{Rgba, RgbaImage};

use crate::archive::EngineError;

use super::codec::MAX_DECODE_PIXELS;
use super::tiffmeta::{
    Ifd, TAG_BITS_PER_SAMPLE, TAG_COLOR_MAP, TAG_COMPRESSION, TAG_EXTRA_SAMPLES, TAG_IMAGE_LENGTH,
    TAG_IMAGE_WIDTH, TAG_JPEG_TABLES, TAG_PHOTOMETRIC, TAG_PLANAR_CONFIG, TAG_PREDICTOR,
    TAG_ROWS_PER_STRIP, TAG_STRIP_BYTE_COUNTS, TAG_STRIP_OFFSETS, TAG_TILE_BYTE_COUNTS,
    TAG_TILE_LENGTH, TAG_TILE_OFFSETS, TAG_TILE_WIDTH, TAG_YCBCR_SUBSAMPLING, TiffHeader,
    sample_size,
};

/// PhotometricInterpretation：调色板
const PHOTOMETRIC_PALETTE: u64 = 3;

/// PhotometricInterpretation：RGB
const PHOTOMETRIC_RGB: u64 = 2;

/// PhotometricInterpretation：YCbCr
const PHOTOMETRIC_YCBCR: u64 = 6;

/// PhotometricInterpretation：0 是白 / 0 是黑（双级图的两种标记，传真的写手两种都用）
const PHOTOMETRIC_WHITE_IS_ZERO: u64 = 0;
const PHOTOMETRIC_BLACK_IS_ZERO: u64 = 1;

/// Compression：不压缩
const COMPRESSION_NONE: u64 = 1;

/// Compression：LZW
const COMPRESSION_LZW: u64 = 5;

/// Compression：Deflate 的旧编号（个别早期写手用的）
const COMPRESSION_DEFLATE_LEGACY: u64 = 8;

/// Compression：CCITT Group 3 传真
const COMPRESSION_CCITT_FAX3: u64 = 3;

/// Compression：PackBits
const COMPRESSION_PACKBITS: u64 = 32773;

/// Compression：Deflate
const COMPRESSION_DEFLATE: u64 = 32946;

/// Compression=7：JPEG 的新式写法（每个条带 / 瓦片是一段缩略的 JPEG 流，表在 JPEGTables 里）
const COMPRESSION_JPEG: u64 = 7;

/// JPEG 的 SOI（图像开始）标记
const JPEG_SOI: [u8; 2] = [0xFF, 0xD8];

/// JPEG 的 EOI（图像结束）标记
const JPEG_EOI: [u8; 2] = [0xFF, 0xD9];

/// Compression=34925：LZMA（条带是 .lzma 的单独流：5 字节属性 + 8 字节解压后长度）
const COMPRESSION_LZMA: u64 = 34925;

/// Compression=50000：ZSTD
const COMPRESSION_ZSTD: u64 = 50000;

/// LZMA 解压的内存上限（KiB）：libtiff 缺省预设下字典是 8 MiB，1 GiB 够用，也挡得住写在头里的离谱字典
const LZMA_MEMORY_LIMIT_KB: u32 = 1024 * 1024;

/// PlanarConfiguration：每个像素的采样连续存放
const PLANAR_CHUNKY: u64 = 1;

/// Predictor：无预测
const PREDICTOR_NONE: u64 = 1;

/// Predictor：水平差分
const PREDICTOR_HORIZONTAL: u64 = 2;

/// RowsPerStrip 的缺省值（规范写作 2^32 − 1：一张条带装下整幅图）
const ROWS_PER_STRIP_ALL: u64 = 0xFFFF_FFFF;

/// YCbCrSubSampling 的缺省值（2 × 2，即 4:2:0）
const DEFAULT_SUBSAMPLING: u64 = 2;

/// PackBits 里「跳过、不输出」的控制字节
const PACKBITS_NO_OP: i8 = -128;

/// T4Options（Group 3 的选项）
const TAG_T4_OPTIONS: u16 = 292;

/// T4Options 第 0 位：行用二维编码（借上一行作参考）；传真机省流的常见写法
const T4_TWO_DIMENSIONAL: u64 = 1;

/// T4Options 第 1 位：行里有未压缩的数据
const T4_UNCOMPRESSED: u64 = 2;

/// FillOrder：每个字节里的位序（缺省 1 = 高位在前）
const TAG_FILL_ORDER: u16 = 266;

/// FillOrder 的取值：低位在前
const FILL_ORDER_LSB_FIRST: u64 = 2;

/// FillOrder 改回高位在前
const FILL_ORDER_MSB_FIRST: u64 = 1;

/// JBIG 压缩（与 JPEG 一样：libtiff 不替它反转数据块的位序）
const COMPRESSION_JBIG: u64 = 34661;

/// 不是缺口范围的 TIFF 返回 None（调用方照常报 `image` 的原因）；是的话给出解码结果。
/// 缺口 = 调色板、YCbCr、2 / 4 位灰度、Group 3 传真，以及 ZSTD / LZMA 压缩的 8 / 16 位灰度与 RGB
pub(crate) fn decode(bytes: &[u8]) -> Option<Result<RgbaImage, EngineError>> {
    let header = TiffHeader::parse(bytes)?;
    let first_ifd_offset = usize::try_from(header.first_ifd_offset).ok()?;
    let ifd = Ifd::parse(bytes, header, first_ifd_offset)?;
    let photometric = ifd.first_integer(TAG_PHOTOMETRIC);
    let is_gray = matches!(
        photometric,
        Some(PHOTOMETRIC_WHITE_IS_ZERO | PHOTOMETRIC_BLACK_IS_ZERO)
    );
    let bits_per_sample = ifd.first_integer(TAG_BITS_PER_SAMPLE);
    let low_bit_gray = is_gray && matches!(bits_per_sample, Some(2 | 4));
    // `tiff` 库没有 ZSTD / LZMA 的解压：这两种压缩的普通灰度与 RGB 也只能自己读（带额外采样的不碰）
    let packed_gray_or_rgb = matches!(
        ifd.first_integer(TAG_COMPRESSION),
        Some(COMPRESSION_ZSTD | COMPRESSION_LZMA)
    ) && matches!(bits_per_sample, Some(8 | 16))
        && (is_gray || photometric == Some(PHOTOMETRIC_RGB))
        && ifd.find(TAG_EXTRA_SAMPLES).is_none();
    if matches!(photometric, Some(PHOTOMETRIC_PALETTE | PHOTOMETRIC_YCBCR))
        || low_bit_gray
        || packed_gray_or_rgb
    {
        return Some(decode_gap(bytes, header, &ifd));
    }
    let is_fax3 = matches!(
        photometric,
        Some(PHOTOMETRIC_WHITE_IS_ZERO | PHOTOMETRIC_BLACK_IS_ZERO)
    ) && ifd.first_integer(TAG_COMPRESSION) == Some(COMPRESSION_CCITT_FAX3);
    is_fax3.then(|| decode_fax3(bytes, &ifd))
}

/// CCITT Group 3 传真（Compression=3）：每行前面一个 EOL，行内是白、黑交替的一维游程码（MH）。
/// 二维编码的行（T4Options 第 0 位）`fax` 解不了，如实报不支持
fn decode_fax3(bytes: &[u8], ifd: &Ifd) -> Result<RgbaImage, EngineError> {
    let width = dimension(ifd, TAG_IMAGE_WIDTH)?;
    let height = dimension(ifd, TAG_IMAGE_LENGTH)?;
    if width == 0 || height == 0 {
        return Err(EngineError::Message("TIFF 的宽或高为 0".to_string()));
    }
    let Some(pixel_count) = width.checked_mul(height) else {
        return Err(too_large());
    };
    if pixel_count > MAX_DECODE_PIXELS {
        return Err(too_large());
    }
    if ifd.first_integer(TAG_BITS_PER_SAMPLE).unwrap_or(1) != 1 {
        return Err(EngineError::Message(
            "传真 TIFF 不是每样本 1 位".to_string(),
        ));
    }
    let options = ifd.first_integer(TAG_T4_OPTIONS).unwrap_or(0);
    if options & T4_TWO_DIMENSIONAL != 0 {
        return Err(EngineError::Message(
            "暂不支持二维编码的 CCITT Group 3 传真 TIFF（只认一维编码的行）".to_string(),
        ));
    }
    if options & T4_UNCOMPRESSED != 0 {
        return Err(EngineError::Message(
            "暂不支持行内带未压缩数据的 CCITT Group 3 传真 TIFF".to_string(),
        ));
    }
    let layout = ChunkLayout::from_ifd(ifd, width, height, COMPRESSION_CCITT_FAX3, bytes.len())?;
    if layout.tiled {
        return Err(EngineError::Message(
            "暂不支持分块存放的传真 TIFF".to_string(),
        ));
    }
    // CCITT 的「白游程」是采样值 0 的游程，颜色由 PhotometricInterpretation 定：标「0 为白」
    // （规格对传真的要求）时它是白，标「0 为黑」时它是黑——libtiff 写的传真文件多半是后者，
    // 不看这个标签就整幅反色（Go 的 Group 3 / 4 正是这么反的）。
    // 条带不够时缺的行按 0 铺
    let zero_is_white = ifd.first_integer(TAG_PHOTOMETRIC) == Some(PHOTOMETRIC_WHITE_IS_ZERO);
    let mut pixels = RgbaImage::from_pixel(
        to_u32(width),
        to_u32(height),
        gray_pixel(if zero_is_white { u8::MAX } else { 0 }),
    );
    let zero = gray_pixel(if zero_is_white { u8::MAX } else { 0 });
    for (chunk_idx, offset) in layout.offsets.iter().copied().enumerate() {
        if offset == 0 {
            continue;
        }
        let Some(raw) = usize::try_from(offset).ok().and_then(|start| {
            usize::try_from(layout.counts[chunk_idx])
                .ok()
                .and_then(|byte_count| bytes.get(start..start + byte_count))
        }) else {
            return Err(EngineError::Message(
                "TIFF 的条带数据越界（文件被截断）".to_string(),
            ));
        };
        let top = chunk_idx * layout.chunk_height;
        let rows = layout.chunk_height.min(height - top);
        let stream = raw.iter().copied().map(Ok::<u8, Infallible>);
        let mut decoder = Group3Decoder::new(stream).map_err(|_| fax_damage(top))?;
        for row_in_strip in 0..rows {
            let y = to_u32(top + row_in_strip);
            match decoder.advance() {
                Ok(_) => paint_fax_line(&mut pixels, to_u32(width), y, decoder.transitions(), zero),
                // 解码器在每一行后面找 EOL；libtiff 这些写手是「每行前面一个 EOL、末尾不补收尾码」，
                // 条带最后一行的游程其实已经解满整行，只是没有 EOL 可找——这一行照样算数。
                // 游程没铺满整行的（数据被截断）不算，照常报损坏
                Err(_)
                    if row_in_strip + 1 == rows
                        && decoder.transitions().last().copied() == u16::try_from(width).ok() =>
                {
                    paint_fax_line(&mut pixels, to_u32(width), y, decoder.transitions(), zero);
                }
                Err(_) => return Err(fax_damage(top + row_in_strip)),
            }
        }
    }
    Ok(pixels)
}

/// 文件是不是「低位在前」的 TIFF（FillOrder=2）：只读头与首张目录。两个库都不认这个标签——
/// 不压缩的文件解出一幅错图还不报错，压缩过的直接报数据损坏
pub(crate) fn bits_are_lsb_first<R: BufRead + Seek>(reader: &mut R) -> bool {
    let Some((ifd_bytes, header)) = super::exif::read_first_ifd(reader) else {
        return false;
    };
    Ifd::parse(&ifd_bytes, header, 0)
        .is_some_and(|ifd| ifd.first_integer(TAG_FILL_ORDER) == Some(FILL_ORDER_LSB_FIRST))
}

/// 把「低位在前」的 TIFF 翻成常规位序：每块数据逐字节反转位序，FillOrder 改回 1，之后照常解码。
/// libtiff 的写法就是这样——数据块落盘前整体反转，读的时候先转回来再解压；传真编码的数据本来就是
/// 低位在前的码流，反转之后与高位在前的写法逐位相同。JPEG / JBIG 压缩的数据 libtiff 不反转，这里也不动。
/// 目录解不出的原样返回
pub(crate) fn normalize_bit_order(mut bytes: Vec<u8>) -> Vec<u8> {
    let Some(edits) = bit_order_edits(&bytes) else {
        return bytes;
    };
    for range in edits.data_ranges {
        for byte in &mut bytes[range] {
            *byte = byte.reverse_bits();
        }
    }
    if let Some((slot, len)) = edits.fill_order_slot {
        bytes[slot..slot + len]
            .copy_from_slice(&edits.header.write_uint(FILL_ORDER_MSB_FIRST, len));
    }
    bytes
}

/// 位序归一要动的位置
struct BitOrderEdits {
    /// 各块数据落在文件里的字节范围（头与目录不在里面）
    data_ranges: Vec<Range<usize>>,
    /// FillOrder 条目的值槽在哪、写几个字节
    fill_order_slot: Option<(usize, usize)>,
    header: TiffHeader,
}

/// 算出「低位在前」的 TIFF 要反转哪些字节：条带或瓦片的数据块，越界的部分不算；
/// JPEG / JBIG 压缩的、没有数据块标签的、目录解不出的都返回 None（不用动）
fn bit_order_edits(bytes: &[u8]) -> Option<BitOrderEdits> {
    let header = TiffHeader::parse(bytes)?;
    let ifd_offset = usize::try_from(header.first_ifd_offset).ok()?;
    let ifd = Ifd::parse(bytes, header, ifd_offset)?;
    let compression = ifd
        .first_integer(TAG_COMPRESSION)
        .unwrap_or(COMPRESSION_NONE);
    if matches!(compression, COMPRESSION_JPEG | COMPRESSION_JBIG) {
        return None;
    }
    let (count_len, entry_size, value_start, value_len) = if header.big {
        (8usize, 20usize, 12usize, 8usize)
    } else {
        (2usize, 12usize, 8usize, 4usize)
    };
    let header_len = if header.big { 16 } else { 8 };
    // 头与目录里的字节不属于图像数据
    let ifd_end = ifd_offset + count_len + ifd.entries.len() * entry_size + count_len;
    let reserved = [
        0..header_len,
        ifd_offset.min(bytes.len())..ifd_end.min(bytes.len()),
    ];
    let (offsets_tag, counts_tag) = if ifd.find(TAG_TILE_WIDTH).is_some() {
        (TAG_TILE_OFFSETS, TAG_TILE_BYTE_COUNTS)
    } else {
        (TAG_STRIP_OFFSETS, TAG_STRIP_BYTE_COUNTS)
    };
    let offsets = ifd.integers(ifd.find(offsets_tag)?);
    let mut counts: Vec<u64> = ifd
        .find(counts_tag)
        .map(|entry| ifd.integers(entry))
        .unwrap_or_default();
    if compression == COMPRESSION_NONE {
        fill_missing_counts(&mut counts, &offsets, bytes.len());
    }
    let mut data_ranges = Vec::new();
    for (offset, count) in offsets.into_iter().zip(counts) {
        let Some(start) = usize::try_from(offset).ok() else {
            continue;
        };
        let Some(end) = start.checked_add(usize::try_from(count).unwrap_or(usize::MAX)) else {
            continue;
        };
        let end = end.min(bytes.len());
        if start >= end {
            continue;
        }
        // 压到头或目录上的那一段不算数据（不压缩的老文件不带字节数，末尾会多算到目录为止）
        let mut rest = Some(start..end);
        for keep_out in &reserved {
            let Some(piece) = rest.take() else {
                break;
            };
            let (before, after) = subtract(&piece, keep_out);
            data_ranges.extend(before);
            rest = after;
        }
        data_ranges.extend(rest);
    }
    let fill_order_slot = ifd
        .entries
        .iter()
        .position(|entry| entry.tag == TAG_FILL_ORDER)
        .and_then(|entry_idx| {
            let entry = &ifd.entries[entry_idx];
            let len = sample_size(entry.type_code)?.min(value_len);
            Some((
                ifd_offset + count_len + entry_idx * entry_size + value_start,
                len,
            ))
        });
    Some(BitOrderEdits {
        data_ranges,
        fill_order_slot,
        header,
    })
}

/// 库与缺口读取器都读不了、而内置的 FFmpeg 读得了的那一种 TIFF：条带存放的二维编码 Group 3 传真
/// （含行里带未压缩数据的）。返回文件头记的宽高——FFmpeg 这一路不带纠错保险（见 `super::libav`），
/// 解出来的尺寸要与它核对。只认这一种：FFmpeg 解不好的 TIFF（JPEG 压缩的、分块存放的）会静默吐出一帧垃圾，
/// 不能当万能兜底。文件被截断的在这里就报出来——FFmpeg 对缺的条带不吭声
pub(crate) fn ffmpeg_tail(bytes: &[u8]) -> Result<Option<(u32, u32)>, EngineError> {
    let Some(header) = TiffHeader::parse(bytes) else {
        return Ok(None);
    };
    let Some(ifd_offset) = usize::try_from(header.first_ifd_offset).ok() else {
        return Ok(None);
    };
    let Some(ifd) = Ifd::parse(bytes, header, ifd_offset) else {
        return Ok(None);
    };
    let is_fax3 = matches!(
        ifd.first_integer(TAG_PHOTOMETRIC),
        Some(PHOTOMETRIC_WHITE_IS_ZERO | PHOTOMETRIC_BLACK_IS_ZERO)
    ) && ifd.first_integer(TAG_COMPRESSION) == Some(COMPRESSION_CCITT_FAX3);
    if !is_fax3 || ifd.first_integer(TAG_BITS_PER_SAMPLE).unwrap_or(1) != 1 {
        return Ok(None);
    }
    let options = ifd.first_integer(TAG_T4_OPTIONS).unwrap_or(0);
    if options & (T4_TWO_DIMENSIONAL | T4_UNCOMPRESSED) == 0 {
        return Ok(None);
    }
    let width = dimension(&ifd, TAG_IMAGE_WIDTH)?;
    let height = dimension(&ifd, TAG_IMAGE_LENGTH)?;
    if width == 0 || height == 0 {
        return Err(EngineError::Message("TIFF 的宽或高为 0".to_string()));
    }
    let Some(pixel_count) = width.checked_mul(height) else {
        return Err(too_large());
    };
    if pixel_count > MAX_DECODE_PIXELS {
        return Err(too_large());
    }
    let layout = ChunkLayout::from_ifd(&ifd, width, height, COMPRESSION_CCITT_FAX3, bytes.len())?;
    if layout.tiled {
        return Ok(None);
    }
    for (offset, count) in layout.offsets.iter().zip(&layout.counts) {
        // 偏移为 0：稀疏文件里没写的块
        if *offset == 0 {
            continue;
        }
        let end = offset.checked_add(*count).unwrap_or(u64::MAX);
        if end > u64::try_from(bytes.len()).unwrap_or(u64::MAX) {
            return Err(EngineError::Message(
                "TIFF 的条带数据越界（文件被截断）".to_string(),
            ));
        }
    }
    Ok(Some((to_u32(width), to_u32(height))))
}

/// 从一个字节范围里挖掉另一个范围：剩下前面的一段、后面的一段（没交集就是原来的那一段）
fn subtract(
    piece: &Range<usize>,
    keep_out: &Range<usize>,
) -> (Option<Range<usize>>, Option<Range<usize>>) {
    let before = (piece.start < keep_out.start).then(|| piece.start..piece.end.min(keep_out.start));
    let after = (piece.end > keep_out.end).then(|| piece.start.max(keep_out.end)..piece.end);
    (before, after)
}

/// 不透明的灰阶像素（双级图只有 0 与 255）
fn gray_pixel(gray: u8) -> Rgba<u8> {
    Rgba([gray, gray, gray, u8::MAX])
}

/// 传真数据解不出的原因（行号从 1 起，给人看的）
fn fax_damage(row_idx: usize) -> EngineError {
    EngineError::Message(format!(
        "传真 TIFF 的数据损坏或不是一维编码（第 {} 行起解不出）",
        row_idx + 1
    ))
}

/// 按「变色位置」铺一行：从采样值 0 的游程起（CCITT 叫它白游程），每到一个位置换一次
/// （零长度的游程也换）；最后一段之后是让总段数为偶数的那个值。
/// `zero` 是采样值 0 的颜色（随 PhotometricInterpretation 变）
fn paint_fax_line(pixels: &mut RgbaImage, width: u32, y: u32, transitions: &[u16], zero: Rgba<u8>) {
    let one = gray_pixel(u8::MAX - zero.0[0]);
    let mut start = 0u32;
    let mut color = zero;
    for &position in transitions {
        let end = u32::from(position).min(width);
        for x in start..end {
            pixels.put_pixel(x, y, color);
        }
        // 位置只会往后走，出了行尾就收工
        start = start.max(end);
        color = if color == zero { one } else { zero };
        if end >= width {
            break;
        }
    }
    for x in start..width {
        pixels.put_pixel(x, y, color);
    }
}

fn decode_gap(bytes: &[u8], header: TiffHeader, ifd: &Ifd) -> Result<RgbaImage, EngineError> {
    let width = dimension(ifd, TAG_IMAGE_WIDTH)?;
    let height = dimension(ifd, TAG_IMAGE_LENGTH)?;
    if width == 0 || height == 0 {
        return Err(EngineError::Message("TIFF 的宽或高为 0".to_string()));
    }
    let Some(pixel_count) = width.checked_mul(height) else {
        return Err(too_large());
    };
    if pixel_count > MAX_DECODE_PIXELS {
        return Err(too_large());
    }
    if ifd
        .first_integer(TAG_PLANAR_CONFIG)
        .unwrap_or(PLANAR_CHUNKY)
        != PLANAR_CHUNKY
    {
        return Err(EngineError::Message(
            "暂不支持按平面分别存放采样的 TIFF（PlanarConfiguration=2）".to_string(),
        ));
    }
    let bits_per_sample = ifd.first_integer(TAG_BITS_PER_SAMPLE).unwrap_or(1);
    let reader = PixelReader::for_ifd(ifd, bits_per_sample)?;
    let compression = ifd
        .first_integer(TAG_COMPRESSION)
        .unwrap_or(COMPRESSION_NONE);
    let predictor = ifd.first_integer(TAG_PREDICTOR).unwrap_or(PREDICTOR_NONE);
    let layout = ChunkLayout::from_ifd(ifd, width, height, compression, bytes.len())?;
    // JPEG 压缩的 YCbCr：`tiff` 库解得出采样、`image` 库不认这种颜色类型——每块直接当一段 JPEG 解，
    // 出来就是这一块的像素（色度上采样由 JPEG 解码器做）。表在 JPEGTables 里
    let jpeg_tables: &[u8] = if compression == COMPRESSION_JPEG {
        ifd.find(TAG_JPEG_TABLES)
            .and_then(|entry| ifd.raw_bytes(entry))
            .unwrap_or(&[])
    } else {
        &[]
    };
    let mut pixels = RgbaImage::new(to_u32(width), to_u32(height));
    for (chunk_idx, offset) in layout.offsets.iter().copied().enumerate() {
        // 偏移为 0：稀疏文件里没写的块，留着不动
        if offset == 0 {
            continue;
        }
        let Some(raw) = usize::try_from(offset).ok().and_then(|start| {
            usize::try_from(layout.counts[chunk_idx])
                .ok()
                .and_then(|byte_count| bytes.get(start..start + byte_count))
        }) else {
            return Err(EngineError::Message(
                "TIFF 的条带数据越界（文件被截断）".to_string(),
            ));
        };
        let rect = ChunkRect::new(&reader, &layout, width, height, chunk_idx);
        if compression == COMPRESSION_JPEG && matches!(reader, PixelReader::YcbCr { .. }) {
            paint_jpeg_chunk(raw, jpeg_tables, &rect, &mut pixels)?;
            continue;
        }
        let mut data = decompress(raw, compression)?;
        let chroma = reader.chroma_layout(rect.padded_width, rect.padded_rows, data.len());
        let Some(needed_bytes) = reader.encoded_bytes(rect.padded_width, rect.padded_rows, chroma)
        else {
            return Err(too_large());
        };
        let Some(data) = data.get_mut(..needed_bytes) else {
            return Err(EngineError::Message(
                "TIFF 的条带数据不完整（解压后的大小对不上）".to_string(),
            ));
        };
        undo_prediction(predictor, &reader, data, rect.padded_width, header)?;
        reader.paint(data, &rect, chroma, header, &mut pixels);
    }
    Ok(pixels)
}

fn too_large() -> EngineError {
    EngineError::Message("图片过大，超出解码内存上限".to_string())
}

fn to_u32(value: usize) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

/// 尺寸类的标签值：必须有、必须装进本机的字长
fn dimension_value(value: u64) -> Result<usize, EngineError> {
    usize::try_from(value).map_err(|_| too_large())
}

fn dimension(ifd: &Ifd, tag: u16) -> Result<usize, EngineError> {
    let value = ifd
        .first_integer(tag)
        .ok_or_else(|| EngineError::Message("TIFF 的目录里缺宽或高的标签".to_string()))?;
    dimension_value(value)
}

fn round_up(value: usize, multiple: usize) -> usize {
    value.div_ceil(multiple) * multiple
}

// ── 像素解读：调色板 / YCbCr ──

/// 一块数据在图像里的落点与它在数据里的铺法
struct ChunkRect {
    origin_x: usize,
    origin_y: usize,
    /// 块里真实存在的列数 / 行数（图像边缘的块可能不满）
    columns: usize,
    rows: usize,
    /// 数据里每行的宽度（YCbCr 向上取整到整组）
    padded_width: usize,
    /// 数据里的行数（瓦片是整块；条带是真实行数，YCbCr 向上取整到整组）
    padded_rows: usize,
}

impl ChunkRect {
    fn new(
        reader: &PixelReader,
        layout: &ChunkLayout,
        width: usize,
        height: usize,
        chunk_idx: usize,
    ) -> Self {
        let origin_x = chunk_idx % layout.columns * layout.chunk_width;
        let origin_y = chunk_idx / layout.columns * layout.chunk_height;
        let columns = layout.chunk_width.min(width - origin_x);
        let rows = layout.chunk_height.min(height - origin_y);
        let data_width = if layout.tiled {
            layout.chunk_width
        } else {
            width
        };
        let data_rows = if layout.tiled {
            layout.chunk_height
        } else {
            rows
        };
        ChunkRect {
            origin_x,
            origin_y,
            columns,
            rows,
            padded_width: reader.padded_width(data_width),
            padded_rows: reader.padded_rows(data_rows),
        }
    }
}

enum PixelReader {
    Palette {
        bits: usize,
        color_map: ColorMap,
    },
    YcbCr {
        horizontal: usize,
        vertical: usize,
        /// 规格（TIFF 6.0）写法下块组里色度样本的（列数，行数）。只有 4×2 / 4×4 与 libtiff 的写法
        /// （整组一对色度）不同，其余组合都是 `None`
        spec_chroma: Option<(usize, usize)>,
    },
    /// 逐像素交错的普通采样：ZSTD / LZMA 压缩的灰度（1 路）与 RGB（3 路）
    Interleaved {
        samples: usize,
        bits: usize,
        zero_is_white: bool,
    },
}

/// 一个块组里色度样本的（列数，行数）
type ChromaLayout = (usize, usize);

/// 调色板的三张查找表（红、绿、蓝，各 2^位深 项，16 位）
type ColorMap = (Vec<u16>, Vec<u16>, Vec<u16>);

impl PixelReader {
    fn for_ifd(ifd: &Ifd, bits_per_sample: u64) -> Result<Self, EngineError> {
        match ifd.first_integer(TAG_PHOTOMETRIC) {
            Some(PHOTOMETRIC_PALETTE) => {
                let bits = dimension_value(bits_per_sample)?;
                if !matches!(bits, 1 | 2 | 4 | 8 | 16) {
                    return Err(EngineError::Message(format!(
                        "调色板 TIFF 的位深不合法（{bits}）"
                    )));
                }
                let entry_count = 1usize << bits;
                let map_entry = ifd.find(TAG_COLOR_MAP).ok_or_else(|| {
                    EngineError::Message("调色板 TIFF 缺 ColorMap 标签".to_string())
                })?;
                let raw_map: Vec<u16> = ifd
                    .integers(map_entry)
                    .into_iter()
                    .map(|value| u16::try_from(value).unwrap_or(u16::MAX))
                    .collect();
                if raw_map.len() < entry_count * 3 {
                    return Err(EngineError::Message(
                        "调色板 TIFF 的 ColorMap 不完整".to_string(),
                    ));
                }
                let red = raw_map[..entry_count].to_vec();
                let green = raw_map[entry_count..entry_count * 2].to_vec();
                let blue = raw_map[entry_count * 2..entry_count * 3].to_vec();
                Ok(PixelReader::Palette {
                    bits,
                    color_map: (red, green, blue),
                })
            }
            Some(PHOTOMETRIC_YCBCR) => {
                if bits_per_sample != 8 {
                    return Err(EngineError::Message(
                        "只支持 8 位采样的 YCbCr TIFF".to_string(),
                    ));
                }
                let subsampling_entry = ifd.find(TAG_YCBCR_SUBSAMPLING);
                let subsampling: Vec<u64> = subsampling_entry
                    .map(|entry| ifd.integers(entry))
                    .unwrap_or_default();
                let horizontal =
                    dimension_value(subsampling.first().copied().unwrap_or(DEFAULT_SUBSAMPLING))?;
                let vertical =
                    dimension_value(subsampling.get(1).copied().unwrap_or(DEFAULT_SUBSAMPLING))?;
                // libtiff 认的七种子采样，别的比例没见过
                let spec_chroma = match (horizontal, vertical) {
                    (1, 1) | (2, 1) | (1, 2) | (2, 2) | (4, 1) => None,
                    (4, 2) => Some((2, 1)),
                    (4, 4) => Some((2, 2)),
                    _ => {
                        return Err(EngineError::Message(format!(
                            "暂不支持色度子采样 {horizontal}×{vertical} 的 YCbCr TIFF"
                        )));
                    }
                };
                Ok(PixelReader::YcbCr {
                    horizontal,
                    vertical,
                    spec_chroma,
                })
            }
            // 灰度：2 / 4 位的色板就是灰阶坡道（「0 为白」的文件把坡道倒过来），8 / 16 位是普通采样
            Some(photometric @ (PHOTOMETRIC_WHITE_IS_ZERO | PHOTOMETRIC_BLACK_IS_ZERO)) => {
                let bits = dimension_value(bits_per_sample)?;
                let zero_is_white = photometric == PHOTOMETRIC_WHITE_IS_ZERO;
                match bits {
                    2 | 4 => Ok(PixelReader::Palette {
                        bits,
                        color_map: gray_color_map(bits, zero_is_white),
                    }),
                    8 | 16 => Ok(PixelReader::Interleaved {
                        samples: 1,
                        bits,
                        zero_is_white,
                    }),
                    _ => Err(EngineError::Message(
                        "不是调色板、YCbCr 或低位深灰度的 TIFF".to_string(),
                    )),
                }
            }
            Some(PHOTOMETRIC_RGB) => {
                let bits = dimension_value(bits_per_sample)?;
                if !matches!(bits, 8 | 16) {
                    return Err(EngineError::Message(
                        "只支持 8 位 / 16 位采样的 RGB TIFF".to_string(),
                    ));
                }
                Ok(PixelReader::Interleaved {
                    samples: 3,
                    bits,
                    zero_is_white: false,
                })
            }
            _ => Err(EngineError::Message(
                "不是调色板、YCbCr 或低位深灰度的 TIFF".to_string(),
            )),
        }
    }

    fn padded_width(&self, width: usize) -> usize {
        match self {
            PixelReader::Palette { .. } | PixelReader::Interleaved { .. } => width,
            PixelReader::YcbCr { horizontal, .. } => round_up(width, *horizontal),
        }
    }

    fn padded_rows(&self, rows: usize) -> usize {
        match self {
            PixelReader::Palette { .. } | PixelReader::Interleaved { .. } => rows,
            PixelReader::YcbCr { vertical, .. } => round_up(rows, *vertical),
        }
    }

    /// 一块数据（给定了铺开的宽高）解压后该有多少字节：调色板是逐行的索引，
    /// YCbCr 是按「块组行」排的块组（每组 `horizontal × vertical` 个亮度 + 色度）
    fn encoded_bytes(
        &self,
        padded_width: usize,
        padded_rows: usize,
        chroma: ChromaLayout,
    ) -> Option<usize> {
        match self {
            PixelReader::Palette { bits, .. } => {
                (padded_width * bits).div_ceil(8).checked_mul(padded_rows)
            }
            PixelReader::YcbCr {
                horizontal,
                vertical,
                ..
            } => (padded_width / horizontal)
                .checked_mul(horizontal * vertical + 2 * chroma.0 * chroma.1)?
                .checked_mul(padded_rows / vertical),
            PixelReader::Interleaved { samples, bits, .. } => padded_width
                .checked_mul(*samples)?
                .checked_mul(bits / 8)?
                .checked_mul(padded_rows),
        }
    }

    /// 这块数据按哪种色度写法解读。4×2 / 4×4 两种写法的块组长度不同：先认长度正好对得上的那种；
    /// 都不是正好时取数据够用的（规格写法在前——现实的 libtiff 写手不留填充），都不够按 libtiff 的报
    fn chroma_layout(
        &self,
        padded_width: usize,
        padded_rows: usize,
        data_len: usize,
    ) -> ChromaLayout {
        // libtiff 的写法：整组一对色度
        let single: ChromaLayout = (1, 1);
        let PixelReader::YcbCr { spec_chroma, .. } = self else {
            return single;
        };
        let Some(spec) = *spec_chroma else {
            return single;
        };
        let single_bytes = self.encoded_bytes(padded_width, padded_rows, single);
        let spec_bytes = self.encoded_bytes(padded_width, padded_rows, spec);
        if single_bytes == Some(data_len) {
            return single;
        }
        if spec_bytes == Some(data_len) || spec_bytes.is_some_and(|needed| data_len >= needed) {
            return spec;
        }
        single
    }

    /// 水平差分预测用得上时的（每行字节数，每个采样的字节数）；
    /// 子字节调色板与 YCbCr 用不上
    fn predictor_layout(&self, padded_width: usize) -> Option<(usize, usize)> {
        match self {
            PixelReader::Palette { bits: 8, .. } => Some(((padded_width * 8).div_ceil(8), 1)),
            PixelReader::Palette { bits: 16, .. } => Some(((padded_width * 16).div_ceil(8), 2)),
            PixelReader::Interleaved { samples, bits, .. } => {
                Some((padded_width * samples * (bits / 8), bits / 8))
            }
            _ => None,
        }
    }

    fn paint(
        &self,
        data: &[u8],
        rect: &ChunkRect,
        chroma: ChromaLayout,
        header: TiffHeader,
        pixels: &mut RgbaImage,
    ) {
        match self {
            PixelReader::Palette { bits, color_map } => {
                paint_palette(data, rect, *bits, color_map, header, pixels);
            }
            PixelReader::YcbCr {
                horizontal,
                vertical,
                ..
            } => paint_ycbcr(
                data,
                rect,
                (*horizontal, *vertical, chroma.0, chroma.1),
                pixels,
            ),
            PixelReader::Interleaved {
                samples,
                bits,
                zero_is_white,
            } => paint_interleaved(data, rect, *samples, *bits, *zero_is_white, header, pixels),
        }
    }
}

/// 灰阶坡道色板（16 位，与 ColorMap 同一种存法）：第 `value` 项是 `value × 65535 ÷（级数 − 1）`
fn gray_color_map(bits: usize, zero_is_white: bool) -> ColorMap {
    let levels = u32::try_from(1usize << bits).unwrap_or(u32::MAX);
    let ramp: Vec<u16> = (0..levels)
        .map(|value| {
            u16::try_from(value * (u32::from(u16::MAX) / (levels - 1))).unwrap_or(u16::MAX)
        })
        .collect();
    let ramp = if zero_is_white {
        ramp.iter().map(|value| u16::MAX - value).collect()
    } else {
        ramp
    };
    (ramp.clone(), ramp.clone(), ramp)
}

fn paint_palette(
    data: &[u8],
    rect: &ChunkRect,
    bits: usize,
    color_map: &ColorMap,
    header: TiffHeader,
    pixels: &mut RgbaImage,
) {
    let (red, green, blue) = color_map;
    // 小于 8 位的索引在一个字节里从高位往低位排
    let index_mask = u8::try_from((1usize << bits).wrapping_sub(1)).unwrap_or(u8::MAX);
    let row_stride = (rect.padded_width * bits).div_ceil(8);
    for row_idx in 0..rect.rows {
        let line = &data[row_idx * row_stride..(row_idx + 1) * row_stride];
        for column_idx in 0..rect.columns {
            let index = match bits {
                8 => usize::from(line[column_idx]),
                16 => usize::from(header.read_u16(&line[column_idx * 2..])),
                _ => {
                    let bit_offset = column_idx * bits;
                    let shift = 8 - bits - bit_offset % 8;
                    usize::from((line[bit_offset / 8] >> shift) & index_mask)
                }
            };
            // 索引伸出查找表：当 0 号色（文件不太规矩，但不至于解不出来）
            let lookup = |table: &[u16]| table.get(index).copied().unwrap_or(0);
            let to_byte = |value: u16| (value >> 8) as u8;
            pixels.put_pixel(
                to_u32(rect.origin_x + column_idx),
                to_u32(rect.origin_y + row_idx),
                Rgba([
                    to_byte(lookup(red)),
                    to_byte(lookup(green)),
                    to_byte(lookup(blue)),
                    255,
                ]),
            );
        }
    }
}

/// JPEG 压缩的 YCbCr 的一个条带 / 瓦片：一段缩略的 JPEG 流（量化 / 哈夫曼表在 JPEGTables 里），
/// 接成完整的流再解。块里的 JPEG 按 MCU 对齐补过行，只取落在这块实际范围内的像素
fn paint_jpeg_chunk(
    raw: &[u8],
    jpeg_tables: &[u8],
    rect: &ChunkRect,
    pixels: &mut RgbaImage,
) -> Result<(), EngineError> {
    let damaged = || EngineError::Message("TIFF 的 JPEG 数据损坏".to_string());
    // JPEGTables 以 SOI 起、EOI 止，条带自己的流以 SOI 起：去掉表的 EOI 与条带的 SOI 接起来（libtiff 的接法）
    let mut stream = Vec::with_capacity(jpeg_tables.len() + raw.len());
    stream.extend_from_slice(jpeg_tables.strip_suffix(&JPEG_EOI).unwrap_or(jpeg_tables));
    let raw = raw.strip_prefix(&JPEG_SOI).unwrap_or(raw);
    stream.extend_from_slice(raw);
    let decoded = image::load_from_memory_with_format(&stream, image::ImageFormat::Jpeg)
        .map_err(|_| damaged())?
        .into_rgba8();
    if decoded.width() < to_u32(rect.columns) || decoded.height() < to_u32(rect.rows) {
        return Err(EngineError::Message(
            "TIFF 的 JPEG 条带不完整（解出来的尺寸比条带小）".to_string(),
        ));
    }
    for row_idx in 0..rect.rows {
        for column_idx in 0..rect.columns {
            pixels.put_pixel(
                to_u32(rect.origin_x + column_idx),
                to_u32(rect.origin_y + row_idx),
                *decoded.get_pixel(to_u32(column_idx), to_u32(row_idx)),
            );
        }
    }
    Ok(())
}

/// 逐像素交错的灰度 / RGB 采样：16 位样本四舍五入到 8 位（与 `image` 库读 16 位图同一口径），
/// 「0 为白」的灰度倒过来
fn paint_interleaved(
    data: &[u8],
    rect: &ChunkRect,
    samples: usize,
    bits: usize,
    zero_is_white: bool,
    header: TiffHeader,
    pixels: &mut RgbaImage,
) {
    let sample_bytes = bits / 8;
    let row_stride = rect.padded_width * samples * sample_bytes;
    let to_byte = |sample: &[u8]| -> u8 {
        let mut value = match sample_bytes {
            1 => u16::from(sample[0]),
            _ => header.read_u16(sample),
        };
        if zero_is_white {
            value = u16::MAX - value;
        }
        match sample_bytes {
            1 => value as u8,
            _ => ((u32::from(value) * 255 + 32_767) / 65_535) as u8,
        }
    };
    for row_idx in 0..rect.rows {
        let line = &data[row_idx * row_stride..(row_idx + 1) * row_stride];
        for column_idx in 0..rect.columns {
            let pixel = &line[column_idx * samples * sample_bytes..][..samples * sample_bytes];
            let gray = to_byte(pixel);
            let (red, green, blue) = match samples {
                1 => (gray, gray, gray),
                _ => (
                    gray,
                    to_byte(&pixel[sample_bytes..]),
                    to_byte(&pixel[sample_bytes * 2..]),
                ),
            };
            pixels.put_pixel(
                to_u32(rect.origin_x + column_idx),
                to_u32(rect.origin_y + row_idx),
                Rgba([red, green, blue, u8::MAX]),
            );
        }
    }
}

fn paint_ycbcr(
    data: &[u8],
    rect: &ChunkRect,
    layout: (usize, usize, usize, usize),
    pixels: &mut RgbaImage,
) {
    let (horizontal, vertical, chroma_columns, chroma_rows) = layout;
    let luma_per_clump = horizontal * vertical;
    let chroma_per_clump = chroma_columns * chroma_rows;
    let clumps_across = rect.padded_width / horizontal;
    let clump_rows = rect.padded_rows / vertical;
    let row_stride = clumps_across * (luma_per_clump + 2 * chroma_per_clump);
    for clump_row_idx in 0..clump_rows {
        for clump_col_idx in 0..clumps_across {
            let base = clump_row_idx * row_stride
                + clump_col_idx * (luma_per_clump + 2 * chroma_per_clump);
            for luma_row_idx in 0..vertical {
                let pixel_y = clump_row_idx * vertical + luma_row_idx;
                if pixel_y >= rect.rows {
                    break;
                }
                for luma_col_idx in 0..horizontal {
                    let pixel_x = clump_col_idx * horizontal + luma_col_idx;
                    if pixel_x >= rect.columns {
                        continue;
                    }
                    let luma = data[base + luma_row_idx * horizontal + luma_col_idx];
                    let chroma_idx = (luma_row_idx * chroma_rows / vertical) * chroma_columns
                        + (luma_col_idx * chroma_columns / horizontal);
                    let cb = data[base + luma_per_clump + chroma_idx];
                    let cr = data[base + luma_per_clump + chroma_per_clump + chroma_idx];
                    pixels.put_pixel(
                        to_u32(rect.origin_x + pixel_x),
                        to_u32(rect.origin_y + pixel_y),
                        ycbcr_to_rgba(luma, cb, cr),
                    );
                }
            }
        }
    }
}

/// YCbCr → RGB：JPEG 与 TIFF 通用的全范围 BT.601 系数
fn ycbcr_to_rgba(luma: u8, cb: u8, cr: u8) -> Rgba<u8> {
    let luma = f32::from(luma);
    let cb_offset = f32::from(cb) - 128.0;
    let cr_offset = f32::from(cr) - 128.0;
    let clamp = |channel: f32| channel.round().clamp(0.0, 255.0) as u8;
    Rgba([
        clamp(luma + 1.402 * cr_offset),
        clamp(luma - 0.344136 * cb_offset - 0.714136 * cr_offset),
        clamp(luma + 1.772 * cb_offset),
        255,
    ])
}

/// 撤销预测器：水平差分 = 每行里每个采样加上左边同类采样的差
fn undo_prediction(
    predictor: u64,
    reader: &PixelReader,
    data: &mut [u8],
    padded_width: usize,
    header: TiffHeader,
) -> Result<(), EngineError> {
    match predictor {
        PREDICTOR_NONE => Ok(()),
        PREDICTOR_HORIZONTAL => {
            let Some((row_stride, sample_bytes)) = reader.predictor_layout(padded_width) else {
                return Err(EngineError::Message(
                    "暂不支持这种 TIFF 的水平差分预测（子字节调色板或带色度子采样）".to_string(),
                ));
            };
            for row in data.chunks_exact_mut(row_stride) {
                match sample_bytes {
                    1 => {
                        for byte_idx in 1..row.len() {
                            row[byte_idx] = row[byte_idx].wrapping_add(row[byte_idx - 1]);
                        }
                    }
                    _ => {
                        let sample_count = row.len() / 2;
                        for sample_idx in 1..sample_count {
                            let previous = header.read_u16(&row[(sample_idx - 1) * 2..]);
                            let current = header.read_u16(&row[sample_idx * 2..]);
                            row[sample_idx * 2..sample_idx * 2 + 2]
                                .copy_from_slice(&header.write_u16(previous.wrapping_add(current)));
                        }
                    }
                }
            }
            Ok(())
        }
        _ => Err(EngineError::Message("暂不支持这种 TIFF 预测器".to_string())),
    }
}

// ── 块布局：条带 / 瓦片 ──

struct ChunkLayout {
    /// 瓦片存放（否则是条带）
    tiled: bool,
    /// 每行几块
    columns: usize,
    chunk_width: usize,
    chunk_height: usize,
    /// 各块在文件里的偏移与字节数
    offsets: Vec<u64>,
    counts: Vec<u64>,
}

impl ChunkLayout {
    fn from_ifd(
        ifd: &Ifd,
        width: usize,
        height: usize,
        compression: u64,
        file_len: usize,
    ) -> Result<Self, EngineError> {
        let (tiled, chunk_width, chunk_height, offsets_tag, counts_tag) = match (
            ifd.first_integer(TAG_TILE_WIDTH),
            ifd.first_integer(TAG_TILE_LENGTH),
        ) {
            (Some(tile_width), Some(tile_length)) => (
                true,
                dimension_value(tile_width)?,
                dimension_value(tile_length)?,
                TAG_TILE_OFFSETS,
                TAG_TILE_BYTE_COUNTS,
            ),
            _ => {
                let rows_per_strip = ifd
                    .first_integer(TAG_ROWS_PER_STRIP)
                    .unwrap_or(ROWS_PER_STRIP_ALL);
                (
                    false,
                    width,
                    dimension_value(rows_per_strip)?.min(height),
                    TAG_STRIP_OFFSETS,
                    TAG_STRIP_BYTE_COUNTS,
                )
            }
        };
        if chunk_width == 0 || chunk_height == 0 {
            return Err(EngineError::Message(
                "TIFF 的瓦片 / 条带尺寸为 0".to_string(),
            ));
        }
        let columns = width.div_ceil(chunk_width);
        let mut rows = height.div_ceil(chunk_height);
        let offsets_entry = ifd
            .find(offsets_tag)
            .ok_or_else(|| EngineError::Message("TIFF 缺条带偏移标签".to_string()))?;
        let mut offsets = ifd.integers(offsets_entry);
        // 条带数以偏移标签实际给的为准（个别写手的 RowsPerStrip 与条带数对不上）
        if offsets.len() < columns * rows {
            rows = offsets.len() / columns;
        }
        if rows == 0 {
            return Err(EngineError::Message("TIFF 没有任何条带数据".to_string()));
        }
        offsets.truncate(columns * rows);
        let mut counts: Vec<u64> = ifd
            .find(counts_tag)
            .map(|entry| ifd.integers(entry))
            .unwrap_or_default();
        counts.truncate(offsets.len());
        if compression == COMPRESSION_NONE {
            fill_missing_counts(&mut counts, &offsets, file_len);
        }
        if counts.len() < offsets.len() {
            return Err(EngineError::Message("TIFF 缺条带字节数标签".to_string()));
        }
        Ok(ChunkLayout {
            tiled,
            columns,
            chunk_width,
            chunk_height,
            offsets,
            counts,
        })
    }
}

/// 不压缩的老文件可以不带字节数：到下一个偏移（或文件尾）之间的字节都算这一条的
fn fill_missing_counts(counts: &mut Vec<u64>, offsets: &[u64], file_len: usize) {
    while counts.len() < offsets.len() {
        let chunk_idx = counts.len();
        let start = offsets[chunk_idx];
        let end = offsets[chunk_idx + 1..]
            .iter()
            .copied()
            .filter(|next_offset| *next_offset > start)
            .min()
            .or_else(|| u64::try_from(file_len).ok())
            .unwrap_or(start);
        counts.push(end.saturating_sub(start));
    }
}

// ── 解压 ──

fn decompress(raw: &[u8], compression: u64) -> Result<Vec<u8>, EngineError> {
    let damaged = |what: &str| EngineError::Message(format!("TIFF 的 {what} 数据损坏"));
    match compression {
        COMPRESSION_NONE => Ok(raw.to_vec()),
        COMPRESSION_PACKBITS => unpack_packbits(raw),
        COMPRESSION_LZW => weezl::decode::Decoder::with_tiff_size_switch(weezl::BitOrder::Msb, 8)
            .decode(raw)
            .map_err(|_| damaged("LZW")),
        COMPRESSION_DEFLATE_LEGACY | COMPRESSION_DEFLATE => inflate(raw),
        COMPRESSION_ZSTD => zstd::stream::decode_all(raw).map_err(|_| damaged("ZSTD")),
        COMPRESSION_LZMA => decompress_lzma(raw).map_err(damaged),
        other => Err(EngineError::Message(format!(
            "暂不支持这种 TIFF 压缩方法（编号 {other}）"
        ))),
    }
}

/// TIFF 的 LZMA 压缩，每块数据各是一条流，两种写法并存：libtiff 4.6 起写的是 `.xz` 容器流
/// （魔数 `FD 7zXZ 00`，DELTA + LZMA2 滤镜），更早的版本写的是带 13 字节头的 LZMA_ALONE 流。
/// 返回读不出的那种的名字
fn decompress_lzma(raw: &[u8]) -> Result<Vec<u8>, &'static str> {
    /// `.xz` 流的魔数
    const XZ_MAGIC: [u8; 6] = [0xFD, b'7', b'z', b'X', b'Z', 0x00];
    let mut out = Vec::new();
    if raw.starts_with(&XZ_MAGIC) {
        lzma_rust2::XzReader::new_mem_limit(raw, false, LZMA_MEMORY_LIMIT_KB)
            .read_to_end(&mut out)
            .map_err(|_| "XZ")?;
        return Ok(out);
    }
    lzma_rust2::LzmaReader::new_mem_limit(raw, LZMA_MEMORY_LIMIT_KB, None)
        .and_then(|mut decoder| decoder.read_to_end(&mut out))
        .map_err(|_| "LZMA")?;
    Ok(out)
}

fn inflate(raw: &[u8]) -> Result<Vec<u8>, EngineError> {
    // 规范是 zlib 流；个别老写手存的是裸 deflate 流，按 zlib 解不动时退而按裸流解
    let mut inflated = Vec::new();
    if flate2::read::ZlibDecoder::new(raw)
        .read_to_end(&mut inflated)
        .is_ok()
    {
        return Ok(inflated);
    }
    flate2::read::DeflateDecoder::new(raw)
        .read_to_end(&mut inflated)
        .map_err(|_| EngineError::Message("TIFF 的 Deflate 数据损坏".to_string()))?;
    Ok(inflated)
}

fn unpack_packbits(raw: &[u8]) -> Result<Vec<u8>, EngineError> {
    let damaged = || EngineError::Message("TIFF 的 PackBits 数据损坏".to_string());
    let mut out = Vec::with_capacity(raw.len() * 2);
    let mut cursor = 0;
    while cursor < raw.len() {
        let control = raw[cursor] as i8;
        cursor += 1;
        if control == PACKBITS_NO_OP {
            continue;
        }
        if control >= 0 {
            // 0..127：后面跟「控制字节 + 1」个原样字节
            let literal_len = usize::try_from(control).unwrap_or(0) + 1;
            let literal = raw.get(cursor..cursor + literal_len).ok_or_else(damaged)?;
            out.extend_from_slice(literal);
            cursor += literal_len;
        } else {
            // −127..−1：后面那一个字节重复「1 − 控制字节」次
            let repeated = *raw.get(cursor).ok_or_else(damaged)?;
            out.extend(std::iter::repeat_n(
                repeated,
                usize::try_from(1 - isize::from(control)).unwrap_or(1),
            ));
            cursor += 1;
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use super::*;

    /// TIFF 字段类型：16 位 / 32 位无符号整数
    const TYPE_SHORT: u16 = 3;
    const TYPE_LONG: u16 = 4;

    /// 条目的值写成这个数：表示「指向数据区里的下一块」
    const AT_BLOB: u32 = u32::MAX;

    /// 像素的 RGBA 字节
    fn rgba_at(pixels: &RgbaImage, x: u32, y: u32) -> [u8; 4] {
        pixels.get_pixel(x, y).0
    }

    /// 造一张单目录 TIFF：`entries` 是（标签，类型，个数，值），值为 [`AT_BLOB`] 的条目
    /// 依次指向 `blobs` 里的各块数据（数据区接在目录后面）
    pub(super) fn build_tiff(
        big_endian: bool,
        entries: &[(u16, u16, u32, u32)],
        blobs: &[&[u8]],
    ) -> Vec<u8> {
        let to16 = |value: u16| {
            if big_endian {
                value.to_be_bytes().to_vec()
            } else {
                value.to_le_bytes().to_vec()
            }
        };
        let to32 = |value: u32| {
            if big_endian {
                value.to_be_bytes().to_vec()
            } else {
                value.to_le_bytes().to_vec()
            }
        };
        let mut next_offset = 8 + 2 + entries.len() as u32 * 12 + 4;
        let mut bytes = if big_endian {
            b"MM\0*".to_vec()
        } else {
            b"II*\0".to_vec()
        };
        bytes.extend(to32(8));
        bytes.extend(to16(entries.len() as u16));
        let mut blob_iter = blobs.iter();
        for (tag, type_code, count, value) in entries {
            let value = if *value == AT_BLOB {
                let blob = blob_iter.next().expect("AT_BLOB 条目数不能多于数据块数");
                let offset = next_offset;
                next_offset += blob.len() as u32;
                offset
            } else {
                *value
            };
            bytes.extend(to16(*tag));
            bytes.extend(to16(*type_code));
            bytes.extend(to32(*count));
            // 单个 SHORT 的值靠在值槽的前两个字节（大端文件里也这样左对齐），后面补零
            let value_bytes = if *type_code == TYPE_SHORT && *count == 1 {
                [to16(u16::try_from(value).unwrap()), vec![0, 0]].concat()
            } else {
                to32(value)
            };
            bytes.extend(value_bytes);
        }
        bytes.extend(to32(0));
        for blob in blobs {
            bytes.extend_from_slice(blob);
        }
        bytes
    }

    fn shorts(values: &[u16]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect()
    }

    fn shorts_be(values: &[u16]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_be_bytes())
            .collect()
    }

    fn longs(values: &[u32]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|value| value.to_le_bytes())
            .collect()
    }

    /// 4 位调色板的颜色表：第 i 号色 =（i，15 − i，偶数号满蓝否则不蓝），16 位样本
    pub(super) fn nibble_color_map() -> Vec<u8> {
        let mut table = Vec::new();
        for shade in 0..16u16 {
            table.push(shade * 0x1111);
        }
        for shade in 0..16u16 {
            table.push((15 - shade) * 0x1111);
        }
        for shade in 0..16u16 {
            table.push(if shade % 2 == 0 { 0xFFFF } else { 0 });
        }
        shorts(&table)
    }

    /// 4×2 的 4 位调色板图：一行两个字节，索引 0 1 2 3 / 15 14 13 12
    pub(super) fn nibble_pixels() -> Vec<u8> {
        vec![0x01, 0x23, 0xFE, 0xDC]
    }

    pub(super) fn nibble_entries(strip_byte_counts: bool) -> Vec<(u16, u16, u32, u32)> {
        let mut entries = vec![
            (256, TYPE_SHORT, 1, 4),
            (257, TYPE_SHORT, 1, 2),
            (258, TYPE_SHORT, 1, 4),
            (259, TYPE_SHORT, 1, 1),
            (262, TYPE_SHORT, 1, 3),
            (273, TYPE_LONG, 1, AT_BLOB),
            (278, TYPE_SHORT, 1, 2),
        ];
        if strip_byte_counts {
            entries.push((279, TYPE_LONG, 1, 4));
        }
        entries.push((320, TYPE_SHORT, 48, AT_BLOB));
        entries
    }

    /// 子字节的调色板索引按高位在前展开，颜色表的 16 位样本取高 8 位
    #[test]
    fn decodes_nibble_palette() {
        let bytes = build_tiff(
            false,
            &nibble_entries(true),
            &[&nibble_pixels(), &nibble_color_map()],
        );
        let pixels = decode(&bytes).unwrap().unwrap();
        assert_eq!(pixels.dimensions(), (4, 2));
        assert_eq!(rgba_at(&pixels, 0, 0), [0, 255, 255, 255]);
        assert_eq!(rgba_at(&pixels, 1, 0), [17, 238, 0, 255]);
        assert_eq!(rgba_at(&pixels, 3, 1), [204, 51, 255, 255]);
        assert_eq!(rgba_at(&pixels, 0, 1), [255, 0, 0, 255]);
    }

    /// 不压缩的老文件可以不带 StripByteCounts：到文件尾都算这一条
    #[test]
    fn palette_without_byte_counts() {
        let bytes = build_tiff(
            false,
            &nibble_entries(false),
            &[&nibble_pixels(), &nibble_color_map()],
        );
        let pixels = decode(&bytes).unwrap().unwrap();
        assert_eq!(rgba_at(&pixels, 1, 0), [17, 238, 0, 255]);
    }

    /// 16 位调色板 + 大端 + 水平差分预测：索引按头的字节序读、差分按字撤销
    #[test]
    fn decodes_sixteen_bit_big_endian_palette() {
        let mut color_map = Vec::new();
        for shade in 0..=0xFFFFu32 {
            color_map.push(u16::try_from(shade).unwrap());
        }
        for shade in 0..=0xFFFFu32 {
            color_map.push(u16::try_from(0xFFFF - shade).unwrap());
        }
        color_map.extend(std::iter::repeat_n(0, 0x1_0000));
        let color_map = shorts_be(&color_map);
        // 两个索引 0x1234、0x2345：第二个存成差 0x1111
        let pixel_data = shorts_be(&[0x1234, 0x1111]);
        let entries = [
            (256, TYPE_SHORT, 1, 2),
            (257, TYPE_SHORT, 1, 1),
            (258, TYPE_SHORT, 1, 16),
            (262, TYPE_SHORT, 1, 3),
            (273, TYPE_LONG, 1, AT_BLOB),
            (279, TYPE_LONG, 1, 4),
            (317, TYPE_SHORT, 1, 2),
            (320, TYPE_SHORT, 0x3_0000, AT_BLOB),
        ];
        let bytes = build_tiff(true, &entries, &[&pixel_data, &color_map]);
        let pixels = decode(&bytes).unwrap().unwrap();
        assert_eq!(rgba_at(&pixels, 0, 0), [0x12, 0xED, 0, 255]);
        assert_eq!(rgba_at(&pixels, 1, 0), [0x23, 0xDC, 0, 255]);
    }

    /// 8 位调色板按 2×2 分块存放（瓦片），带水平差分预测；瓦片在数据里是整块大小
    #[test]
    fn decodes_tiled_palette_with_predictor() {
        let mut color_map = Vec::new();
        for shade in 0..256u16 {
            color_map.push(shade << 8);
        }
        for shade in 0..256u16 {
            color_map.push((255 - shade) << 8);
        }
        for shade in 0..256u16 {
            color_map.push((shade % 51 * 5) << 8);
        }
        let color_map = shorts(&color_map);
        // 四个 2×2 的瓦片各存四个差分：[a, b, c, d] 还原成 [a, a+b] / [c, c+d]
        let tile_data: [u8; 16] = [1, 2, 3, 4, 10, 7, 200, 100, 0, 0, 0, 0, 255, 1, 1, 1];
        let entry_count = 11;
        let tile_data_offset = 8 + 2 + entry_count * 12 + 4 + color_map.len() as u32 + 16 + 16;
        let tile_offsets = longs(&[
            tile_data_offset,
            tile_data_offset + 4,
            tile_data_offset + 8,
            tile_data_offset + 12,
        ]);
        let tile_counts = longs(&[4, 4, 4, 4]);
        let entries = [
            (256, TYPE_SHORT, 1, 4),
            (257, TYPE_SHORT, 1, 4),
            (258, TYPE_SHORT, 1, 8),
            (259, TYPE_SHORT, 1, 1),
            (262, TYPE_SHORT, 1, 3),
            (317, TYPE_SHORT, 1, 2),
            (320, TYPE_SHORT, 768, AT_BLOB),
            (322, TYPE_SHORT, 1, 2),
            (323, TYPE_SHORT, 1, 2),
            (324, TYPE_LONG, 4, AT_BLOB),
            (325, TYPE_LONG, 4, AT_BLOB),
        ];
        let blobs: [&[u8]; 4] = [&color_map, &tile_offsets, &tile_counts, &tile_data];
        let bytes = build_tiff(false, &entries, &blobs);
        let pixels = decode(&bytes).unwrap().unwrap();
        assert_eq!(pixels.dimensions(), (4, 4));
        let expected: [[u8; 4]; 16] = [
            [1, 254, 5, 255],
            [3, 252, 15, 255],
            [10, 245, 50, 255],
            [17, 238, 85, 255],
            [3, 252, 15, 255],
            [7, 248, 35, 255],
            [200, 55, 235, 255],
            [44, 211, 220, 255],
            [0, 255, 0, 255],
            [0, 255, 0, 255],
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 255, 0, 255],
            [0, 255, 0, 255],
            [1, 254, 5, 255],
            [2, 253, 10, 255],
        ];
        for (pixel_idx, want) in expected.iter().enumerate() {
            let (x, y) = ((pixel_idx % 4) as u32, (pixel_idx / 4) as u32);
            assert_eq!(rgba_at(&pixels, x, y), *want, "pixel {pixel_idx}");
        }
    }

    /// YCbCr 条带图的目录：宽 `width`、高 `height`、一张条带、子采样（2，2）
    pub(super) fn ycbcr_entries(
        width: u32,
        height: u32,
        byte_count: u32,
    ) -> Vec<(u16, u16, u32, u32)> {
        vec![
            (256, TYPE_SHORT, 1, width),
            (257, TYPE_SHORT, 1, height),
            (258, TYPE_SHORT, 1, 8),
            (259, TYPE_SHORT, 1, 1),
            (262, TYPE_SHORT, 1, 6),
            (273, TYPE_LONG, 1, AT_BLOB),
            (278, TYPE_SHORT, 1, height),
            (279, TYPE_LONG, 1, byte_count),
            // 两个 SHORT 恰好塞进值槽：横向 2、纵向 2
            (530, TYPE_SHORT, 2, 0x0002_0002),
        ]
    }

    /// 子采样 2×2 的 YCbCr：一个块组 6 字节（4 个亮度按行 + Cb + Cr），整组共用一对色度
    #[test]
    fn decodes_subsampled_ycbcr() {
        let entries = ycbcr_entries(2, 2, 6);
        let data = [76, 150, 30, 200, 85, 255];
        let bytes = build_tiff(false, &entries, &[&data]);
        let pixels = decode(&bytes).unwrap().unwrap();
        assert_eq!(pixels.dimensions(), (2, 2));
        assert_eq!(rgba_at(&pixels, 0, 0), ycbcr_to_rgba(76, 85, 255).0);
        assert_eq!(rgba_at(&pixels, 1, 0), ycbcr_to_rgba(150, 85, 255).0);
        assert_eq!(rgba_at(&pixels, 0, 1), ycbcr_to_rgba(30, 85, 255).0);
        assert_eq!(rgba_at(&pixels, 1, 1), ycbcr_to_rgba(200, 85, 255).0);
    }

    /// 条带的行数不是整组时向上补齐：第三行来自第二个块组行，补出来的第四行不落盘
    #[test]
    fn ycbcr_rows_are_padded_to_whole_clumps() {
        let entries = ycbcr_entries(2, 3, 12);
        let data = [50, 50, 50, 50, 128, 128, 90, 90, 99, 99, 128, 128];
        let bytes = build_tiff(false, &entries, &[&data]);
        let pixels = decode(&bytes).unwrap().unwrap();
        assert_eq!(pixels.dimensions(), (2, 3));
        for x in 0..2 {
            assert_eq!(rgba_at(&pixels, x, 0), [50, 50, 50, 255]);
            assert_eq!(rgba_at(&pixels, x, 1), [50, 50, 50, 255]);
            assert_eq!(rgba_at(&pixels, x, 2), [90, 90, 90, 255]);
        }
    }

    /// 子采样 4×2（4:2:0）按 TIFF 6.0 规格写：块组是 8 个亮度 + 2 个 Cb + 2 个 Cr（12 字节）
    #[test]
    fn decodes_ycbcr_420_clumps_in_the_spec_layout() {
        let mut entries = ycbcr_entries(4, 2, 12);
        // 值槽里是小端的两个 SHORT：横向 4、纵向 2
        entries[8].3 = 0x0002_0004;
        // 亮度两行各 4 个；Cb 两个（左右各一）、Cr 两个
        let data = [76, 76, 150, 150, 76, 76, 150, 150, 85, 20, 255, 0];
        let bytes = build_tiff(false, &entries, &[&data]);
        let pixels = decode(&bytes).unwrap().unwrap();
        assert_eq!(pixels.dimensions(), (4, 2));
        assert_eq!(rgba_at(&pixels, 0, 0), ycbcr_to_rgba(76, 85, 255).0);
        assert_eq!(rgba_at(&pixels, 2, 0), ycbcr_to_rgba(150, 20, 0).0);
        assert_eq!(rgba_at(&pixels, 3, 1), ycbcr_to_rgba(150, 20, 0).0);
    }

    /// 子采样 4×2 按 libtiff 写：块组是 8 个亮度 + 1 个 Cb + 1 个 Cr（10 字节），整组共用一对色度。
    /// 与规格写法长度不同，按条带长度认；真实的 libtiff 写手都是这种（tiff2rgba 核对过）
    #[test]
    fn decodes_ycbcr_420_clumps_in_the_libtiff_layout() {
        let mut entries = ycbcr_entries(4, 2, 10);
        entries[8].3 = 0x0002_0004;
        let data = [76, 76, 150, 150, 76, 76, 150, 150, 85, 255];
        let bytes = build_tiff(false, &entries, &[&data]);
        let pixels = decode(&bytes).unwrap().unwrap();
        assert_eq!(pixels.dimensions(), (4, 2));
        assert_eq!(rgba_at(&pixels, 0, 0), ycbcr_to_rgba(76, 85, 255).0);
        assert_eq!(rgba_at(&pixels, 2, 0), ycbcr_to_rgba(150, 85, 255).0);
        assert_eq!(rgba_at(&pixels, 3, 1), ycbcr_to_rgba(150, 85, 255).0);
    }

    /// 4 位灰度的条带图：一个字节两个采样
    #[test]
    fn decodes_four_and_two_bit_gray() {
        let gray_entries =
            |bits: u32, width: u32, height: u32, photometric: u32, byte_count: u32| {
                vec![
                    (256, TYPE_SHORT, 1, width),
                    (257, TYPE_SHORT, 1, height),
                    (258, TYPE_SHORT, 1, bits),
                    (259, TYPE_SHORT, 1, 1),
                    (262, TYPE_SHORT, 1, photometric),
                    (273, TYPE_LONG, 1, AT_BLOB),
                    (278, TYPE_SHORT, 1, height),
                    (279, TYPE_LONG, 1, byte_count),
                ]
            };
        // 0 为黑：采样 v 的灰度是 v × 17
        let nibbles = [0x0F, 0x56, 0x78, 0x9A];
        let entries = gray_entries(4, 4, 2, 1, 4);
        let pixels = decode(&build_tiff(false, &entries, &[&nibbles]))
            .unwrap()
            .unwrap();
        assert_eq!(pixels.dimensions(), (4, 2));
        for (x, gray) in [0, 255, 85, 102].into_iter().enumerate() {
            assert_eq!(
                rgba_at(&pixels, x as u32, 0),
                [gray, gray, gray, 255],
                "x={x}"
            );
        }
        // 0 为白：整幅反相
        let entries = gray_entries(4, 4, 2, 0, 4);
        let pixels = decode(&build_tiff(false, &entries, &[&nibbles]))
            .unwrap()
            .unwrap();
        assert_eq!(rgba_at(&pixels, 1, 0), [0, 0, 0, 255]);
        assert_eq!(rgba_at(&pixels, 2, 0), [170, 170, 170, 255]);

        // 2 位：一个字节四个采样，灰度是 v × 85
        let quads = [0b01_10_11_00, 0b00_11_10_01];
        let entries = gray_entries(2, 8, 1, 1, 2);
        let pixels = decode(&build_tiff(false, &entries, &[&quads]))
            .unwrap()
            .unwrap();
        for (x, gray) in [85u8, 170, 255, 0, 0, 255, 170, 85].into_iter().enumerate() {
            assert_eq!(
                rgba_at(&pixels, x as u32, 0),
                [gray, gray, gray, 255],
                "x={x}"
            );
        }

        // 1 / 8 / 16 位的灰度不归这条缺口路径
        let entries = gray_entries(8, 4, 1, 1, 4);
        assert!(decode(&build_tiff(false, &entries, &[&nibbles])).is_none());
    }

    /// 把 0 / 1 的位串拼成字节（长度要是 8 的倍数）
    fn pack_bits(spec: &str) -> Vec<u8> {
        assert_eq!(spec.len() % 8, 0, "位串长度要是 8 的倍数: {}", spec.len());
        spec.as_bytes()
            .chunks(8)
            .map(|digit_str| {
                u8::from_str_radix(std::str::from_utf8(digit_str).unwrap(), 2).unwrap()
            })
            .collect()
    }

    /// 一维 Group 3 传真的目录（单条带）
    fn fax3_entries(byte_count: u32, options: u32) -> Vec<(u16, u16, u32, u32)> {
        vec![
            (256, TYPE_SHORT, 1, 8),
            (257, TYPE_SHORT, 1, 2),
            (258, TYPE_SHORT, 1, 1),
            (259, TYPE_SHORT, 1, 3),
            (262, TYPE_SHORT, 1, 0),
            (273, TYPE_LONG, 1, AT_BLOB),
            (278, TYPE_SHORT, 1, 2),
            (279, TYPE_LONG, 1, byte_count),
            (292, TYPE_SHORT, 1, options),
        ]
    }

    /// 一维的 Group 3 传真：每行前一个 EOL，行内是白、黑交替的游程码，6 个 EOL 收尾
    #[test]
    fn decodes_one_dimensional_fax3() {
        const EOL: &str = "000000000001";
        // 第一行：白 4（1011）黑 4（011）；第二行：白 8（10011）
        let bits = format!("{EOL}1011011{EOL}10011{EOL}{EOL}{EOL}{EOL}{EOL}");
        let data = pack_bits(&bits);
        let bytes = build_tiff(false, &fax3_entries(data.len() as u32, 0), &[&data]);
        let pixels = decode(&bytes).unwrap().unwrap();
        assert_eq!(pixels.dimensions(), (8, 2));
        for x in 0..8 {
            let gray = if x < 4 { 255 } else { 0 };
            assert_eq!(rgba_at(&pixels, x, 0), [gray, gray, gray, 255]);
            assert_eq!(rgba_at(&pixels, x, 1), [255, 255, 255, 255]);
        }

        // 二维编码、带未压缩的行：如实报不支持
        let two_dimensional = build_tiff(false, &fax3_entries(data.len() as u32, 1), &[&data]);
        assert!(
            decode(&two_dimensional)
                .unwrap()
                .unwrap_err()
                .to_string()
                .contains("二维编码")
        );
        let uncompressed = build_tiff(false, &fax3_entries(data.len() as u32, 2), &[&data]);
        assert!(
            decode(&uncompressed)
                .unwrap()
                .unwrap_err()
                .to_string()
                .contains("未压缩")
        );

        // 条带在第一行中间断掉：点名解不出的行
        let truncated = build_tiff(false, &fax3_entries(3, 0), &[&data]);
        let message = decode(&truncated).unwrap().unwrap_err().to_string();
        assert!(message.contains("第 1 行"), "{message}");

        // 标「0 为黑」的传真文件（libtiff 的写法）：同样的数据，整幅反色
        let mut inverted = fax3_entries(data.len() as u32, 0);
        inverted[4].3 = 1;
        let pixels = decode(&build_tiff(false, &inverted, &[&data]))
            .unwrap()
            .unwrap();
        assert_eq!(rgba_at(&pixels, 0, 0), [0, 0, 0, 255]);
        assert_eq!(rgba_at(&pixels, 7, 0), [255, 255, 255, 255]);
        assert_eq!(rgba_at(&pixels, 7, 1), [0, 0, 0, 255]);

        // libtiff 的写法：末行后面没有 EOL 与收尾码——游程解满整行，照样算数
        let no_tail = pack_bits(&format!("{EOL}1011011{EOL}100110000"));
        let bytes = build_tiff(false, &fax3_entries(no_tail.len() as u32, 0), &[&no_tail]);
        let pixels = decode(&bytes).unwrap().unwrap();
        assert_eq!(rgba_at(&pixels, 7, 0), [0, 0, 0, 255]);
        assert_eq!(rgba_at(&pixels, 7, 1), [255, 255, 255, 255]);

        // Group 4 与别的压缩不归这条缺口路径
        let mut g4 = fax3_entries(data.len() as u32, 0);
        g4[3].3 = 4;
        assert!(decode(&build_tiff(false, &g4, &[&data])).is_none());
    }

    /// 条带偏移排成多个 LONG 时放在数据区（值槽放不下）
    #[test]
    fn decodes_multi_strip_palette() {
        let offsets_array_offset = 8 + 2 + 8 * 12 + 4;
        let pixel_data_offset = offsets_array_offset + 8 + 8 + nibble_color_map().len() as u32;
        let strip_offsets = longs(&[pixel_data_offset, pixel_data_offset + 2]);
        let strip_counts = longs(&[2, 2]);
        let entries = [
            (256, TYPE_SHORT, 1, 4),
            (257, TYPE_SHORT, 1, 2),
            (258, TYPE_SHORT, 1, 4),
            (262, TYPE_SHORT, 1, 3),
            (273, TYPE_LONG, 2, AT_BLOB),
            (278, TYPE_SHORT, 1, 1),
            (279, TYPE_LONG, 2, AT_BLOB),
            (320, TYPE_SHORT, 48, AT_BLOB),
        ];
        let blobs: [&[u8]; 4] = [
            &strip_offsets,
            &strip_counts,
            &nibble_color_map(),
            &nibble_pixels(),
        ];
        let bytes = build_tiff(false, &entries, &blobs);
        let pixels = decode(&bytes).unwrap().unwrap();
        assert_eq!(rgba_at(&pixels, 1, 0), [17, 238, 0, 255]);
        assert_eq!(rgba_at(&pixels, 3, 1), [204, 51, 255, 255]);
    }

    /// 三种压缩各解得回来；不认识的压缩方法明确拒绝
    #[test]
    fn compressors_round_trip() {
        // PackBits：原样段、重复段、空操作
        assert_eq!(
            unpack_packbits(&[0x02, b'A', b'B', b'C', 0xFF, b'D', 0x80, 0xFE, b'E']).unwrap(),
            b"ABCDDEEE".to_vec()
        );
        assert!(unpack_packbits(&[0x05, b'A']).is_err());
        // LZW（TIFF 的提前进位变体）
        let text = b"TOBEORNOTTOBEORTOBEORNOT";
        let lzw = weezl::encode::Encoder::with_tiff_size_switch(weezl::BitOrder::Msb, 8)
            .encode(text)
            .unwrap();
        assert_eq!(decompress(&lzw, COMPRESSION_LZW).unwrap(), text.to_vec());
        // Deflate：zlib 流与裸流都认
        let mut zlib = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        zlib.write_all(text).unwrap();
        let zlib = zlib.finish().unwrap();
        assert_eq!(
            decompress(&zlib, COMPRESSION_DEFLATE).unwrap(),
            text.to_vec()
        );
        let mut bare =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        bare.write_all(text).unwrap();
        let bare = bare.finish().unwrap();
        assert_eq!(
            decompress(&bare, COMPRESSION_DEFLATE_LEGACY).unwrap(),
            text.to_vec()
        );
        assert!(decompress(&[], 7).is_err());
    }

    /// YCbCr → RGB：JPEG 的 BT.601 系数，超界夹到 0–255
    #[test]
    fn ycbcr_conversion() {
        assert_eq!(ycbcr_to_rgba(128, 128, 128).0, [128, 128, 128, 255]);
        assert_eq!(ycbcr_to_rgba(0, 128, 128).0, [0, 0, 0, 255]);
        assert_eq!(ycbcr_to_rgba(255, 128, 128).0, [255, 255, 255, 255]);
        assert_eq!(ycbcr_to_rgba(128, 255, 128).0, [128, 84, 255, 255]);
        // JPEG 的「正红 / 正绿 / 正蓝」（Y 76,85,255 / 150,91,0 / 29,255,107）
        assert_eq!(ycbcr_to_rgba(76, 85, 255).0, [254, 0, 0, 255]);
        assert_eq!(ycbcr_to_rgba(150, 91, 0).0, [0, 254, 84, 255]);
        assert_eq!(ycbcr_to_rgba(29, 255, 107).0, [0, 0, 254, 255]);
    }

    /// 不是缺口范围的 TIFF 交回给调用方（None）；缺口里的坏文件报中文要点
    #[test]
    fn declines_and_reports_damage() {
        let rgb = build_tiff(
            false,
            &[
                (256, TYPE_SHORT, 1, 4),
                (257, TYPE_SHORT, 1, 2),
                (262, TYPE_SHORT, 1, 2),
            ],
            &[],
        );
        assert!(decode(&rgb).is_none());
        assert!(decode(b"not a tiff").is_none());

        // 条带偏移指向文件之外
        let mut dangling = nibble_entries(true);
        dangling[5].3 = 999_999;
        let dangling = build_tiff(false, &dangling, &[&nibble_color_map()]);
        assert!(
            decode(&dangling)
                .unwrap()
                .unwrap_err()
                .to_string()
                .contains("越界")
        );

        // 解压后的大小对不上（字节数说是 4，实际只剩 2）
        let mut short = nibble_entries(true);
        short[7].3 = 2;
        let short = build_tiff(false, &short, &[&nibble_pixels()[..2], &nibble_color_map()]);
        assert!(
            decode(&short)
                .unwrap()
                .unwrap_err()
                .to_string()
                .contains("不完整")
        );

        // 按平面存放：明确拒绝
        let mut planar = nibble_entries(true);
        planar.push((284, TYPE_SHORT, 1, 2));
        let planar = build_tiff(false, &planar, &[&nibble_pixels(), &nibble_color_map()]);
        assert!(
            decode(&planar)
                .unwrap()
                .unwrap_err()
                .to_string()
                .contains("平面")
        );

        // 颜色表不完整
        let mut stub_map = nibble_entries(true);
        stub_map.last_mut().unwrap().2 = 6;
        let stub_map = build_tiff(false, &stub_map, &[&nibble_pixels(), &nibble_color_map()]);
        assert!(
            decode(&stub_map)
                .unwrap()
                .unwrap_err()
                .to_string()
                .contains("ColorMap")
        );

        // 压缩过的条带不带字节数标签：推不出长度，明确报错
        let mut lzw_without_counts = nibble_entries(false);
        lzw_without_counts[3].3 = 5;
        let lzw_without_counts = build_tiff(
            false,
            &lzw_without_counts,
            &[&nibble_pixels(), &nibble_color_map()],
        );
        assert!(
            decode(&lzw_without_counts)
                .unwrap()
                .unwrap_err()
                .to_string()
                .contains("字节数")
        );
    }

    /// ZSTD 压缩的 4 位调色板：解出来与不压缩的同一张图
    #[test]
    fn zstd_palette() {
        let strip = zstd::stream::encode_all(&nibble_pixels()[..], 0).unwrap();
        let entries: Vec<_> = nibble_entries(true)
            .into_iter()
            .map(|(tag, kind, count, value)| match tag {
                259 => (tag, kind, count, COMPRESSION_ZSTD as u32),
                279 => (tag, kind, count, u32::try_from(strip.len()).unwrap()),
                _ => (tag, kind, count, value),
            })
            .collect();
        let bytes = build_tiff(false, &entries, &[&strip, &nibble_color_map()]);
        let pixels = decode(&bytes).unwrap().unwrap();
        assert_eq!(rgba_at(&pixels, 0, 0), [0, 255, 255, 255]);
        assert_eq!(rgba_at(&pixels, 1, 0), [17, 238, 0, 255]);
        assert_eq!(rgba_at(&pixels, 3, 1), [204, 51, 255, 255]);
    }

    /// LZMA 压缩的 8 位 RGB（条带是 .lzma 的单独流）：普通采样走缺口读取器
    #[test]
    fn lzma_rgb() {
        let raw: Vec<u8> = (0..48u8).collect();
        let mut writer = lzma_rust2::LzmaWriter::new_use_header(
            Vec::new(),
            &lzma_rust2::LzmaOptions::default(),
            None,
        )
        .unwrap();
        writer.write_all(&raw).unwrap();
        let strip = writer.finish().unwrap();
        let entries = [
            (256, TYPE_SHORT, 1, 4),
            (257, TYPE_SHORT, 1, 4),
            (258, TYPE_SHORT, 1, 8),
            (259, TYPE_SHORT, 1, COMPRESSION_LZMA as u32),
            (262, TYPE_SHORT, 1, 2),
            (273, TYPE_LONG, 1, AT_BLOB),
            (279, TYPE_LONG, 1, u32::try_from(strip.len()).unwrap()),
        ];
        let bytes = build_tiff(false, &entries, &[&strip]);
        let pixels = decode(&bytes).unwrap().unwrap();
        assert_eq!(pixels.dimensions(), (4, 4));
        assert_eq!(rgba_at(&pixels, 0, 0), [0, 1, 2, 255]);
        assert_eq!(rgba_at(&pixels, 3, 3), [45, 46, 47, 255]);
    }

    /// 16 位灰度 + ZSTD + 水平差分预测 + 大端 +「0 为白」：按字撤销差分，16 位四舍五入到 8 位，颜色倒过来
    #[test]
    fn zstd_sixteen_bit_gray_with_predictor() {
        // 2×2：32768（→128）、33011（→129）、65535（→255）、0（→0）；第二列存成与左边的差
        let stored = [32_768u16, 279, 65_535, 1];
        let raw = shorts_be(&stored);
        let strip = zstd::stream::encode_all(&raw[..], 0).unwrap();
        let entries = [
            (256, TYPE_SHORT, 1, 2),
            (257, TYPE_SHORT, 1, 2),
            (258, TYPE_SHORT, 1, 16),
            (259, TYPE_SHORT, 1, COMPRESSION_ZSTD as u32),
            (262, TYPE_SHORT, 1, 0),
            (273, TYPE_LONG, 1, AT_BLOB),
            (279, TYPE_LONG, 1, u32::try_from(strip.len()).unwrap()),
            (317, TYPE_SHORT, 1, 2),
        ];
        let bytes = build_tiff(true, &entries, &[&strip]);
        let pixels = decode(&bytes).unwrap().unwrap();
        // 「0 为白」：值越大越黑
        assert_eq!(rgba_at(&pixels, 0, 0), [127, 127, 127, 255]);
        assert_eq!(rgba_at(&pixels, 1, 0), [126, 126, 126, 255]);
        assert_eq!(rgba_at(&pixels, 0, 1), [0, 0, 0, 255]);
        assert_eq!(rgba_at(&pixels, 1, 1), [255, 255, 255, 255]);
    }

    /// 带额外采样（alpha 等）的 ZSTD / LZMA 图不在缺口范围：返回 None，调用方照常报库的原因
    #[test]
    fn extra_samples_are_left_alone() {
        let strip = zstd::stream::encode_all(&[0u8; 48][..], 0).unwrap();
        let entries = [
            (256, TYPE_SHORT, 1, 4),
            (257, TYPE_SHORT, 1, 4),
            (258, TYPE_SHORT, 1, 8),
            (259, TYPE_SHORT, 1, COMPRESSION_ZSTD as u32),
            (262, TYPE_SHORT, 1, 2),
            (273, TYPE_LONG, 1, AT_BLOB),
            (279, TYPE_LONG, 1, u32::try_from(strip.len()).unwrap()),
            (338, TYPE_SHORT, 1, 2),
        ];
        let bytes = build_tiff(false, &entries, &[&strip]);
        assert!(decode(&bytes).is_none());
    }

    /// 坏了的 ZSTD 条带：报损坏，不崩
    #[test]
    fn damaged_zstd_strip() {
        let entries: Vec<_> = nibble_entries(true)
            .into_iter()
            .map(|(tag, kind, count, value)| match tag {
                259 => (tag, kind, count, COMPRESSION_ZSTD as u32),
                279 => (tag, kind, count, 6),
                _ => (tag, kind, count, value),
            })
            .collect();
        let bytes = build_tiff(
            false,
            &entries,
            &[&[0x28, 0xB5, 0x2F, 0xFD, 0xFF, 0xFF], &nibble_color_map()],
        );
        let reason = decode(&bytes).unwrap().err().unwrap().to_string();
        assert!(
            reason.contains("ZSTD") && reason.contains("损坏"),
            "{reason}"
        );
    }

    /// LZMA 压缩的 8 位 RGB，条带是 libtiff 4.6 起的写法：一条 `.xz` 容器流（DELTA + LZMA2 滤镜、不带校验）
    #[test]
    fn lzma_xz_strips() {
        let raw: Vec<u8> = (0..48u8).collect();
        let mut options = lzma_rust2::XzOptions::default();
        options.set_check_sum_type(lzma_rust2::CheckType::None);
        options.prepend_pre_filter(lzma_rust2::FilterType::Delta, 1);
        let mut writer = lzma_rust2::XzWriter::new(Vec::new(), options).unwrap();
        writer.write_all(&raw).unwrap();
        let strip = writer.finish().unwrap();
        let entries = [
            (256, TYPE_SHORT, 1, 4),
            (257, TYPE_SHORT, 1, 4),
            (258, TYPE_SHORT, 1, 8),
            (259, TYPE_SHORT, 1, COMPRESSION_LZMA as u32),
            (262, TYPE_SHORT, 1, 2),
            (273, TYPE_LONG, 1, AT_BLOB),
            (279, TYPE_LONG, 1, u32::try_from(strip.len()).unwrap()),
        ];
        let pixels = decode(&build_tiff(false, &entries, &[&strip]))
            .unwrap()
            .unwrap();
        assert_eq!(rgba_at(&pixels, 0, 0), [0, 1, 2, 255]);
        assert_eq!(rgba_at(&pixels, 3, 3), [45, 46, 47, 255]);
        // 坏了的 `.xz` 条带照旧报损坏
        let mut damaged = strip.clone();
        let last = damaged.len() - 3;
        damaged[last..].copy_from_slice(&[0; 3]);
        let mut entries = entries;
        entries[6].3 = u32::try_from(damaged.len()).unwrap();
        let reason = decode(&build_tiff(false, &entries, &[&damaged]))
            .unwrap()
            .err()
            .unwrap()
            .to_string();
        assert!(reason.contains("XZ") && reason.contains("损坏"), "{reason}");
    }

    // ── 位序（FillOrder=2）──

    /// 16×2 的双级图：一行两个字节，高位在前
    const BILEVEL_ROWS: [u8; 4] = [0b1010_1001, 0b0110_0011, 0b1111_0000, 0b0000_1111];

    /// 1 位灰度的条带图目录（不压缩、单条带）：`fill_order` 是 FillOrder 的取值，`byte_count` 为 None 时不带字节数
    fn bilevel_entries(fill_order: u32, byte_count: Option<u32>) -> Vec<(u16, u16, u32, u32)> {
        let mut entries = vec![
            (256, TYPE_SHORT, 1, 16),
            (257, TYPE_SHORT, 1, 2),
            (258, TYPE_SHORT, 1, 1),
            (259, TYPE_SHORT, 1, 1),
            (262, TYPE_SHORT, 1, 1),
            (TAG_FILL_ORDER, TYPE_SHORT, 1, fill_order),
            (273, TYPE_LONG, 1, AT_BLOB),
            (278, TYPE_SHORT, 1, 2),
        ];
        if let Some(count) = byte_count {
            entries.push((279, TYPE_LONG, 1, count));
        }
        entries
    }

    /// 按块存放的双级图目录：4×4 的图、2×2 的瓦片四块，`fill_order` 是 FillOrder 的取值
    fn bilevel_tile_entries(fill_order: u32) -> Vec<(u16, u16, u32, u32)> {
        vec![
            (256, TYPE_SHORT, 1, 4),
            (257, TYPE_SHORT, 1, 4),
            (258, TYPE_SHORT, 1, 1),
            (259, TYPE_SHORT, 1, 1),
            (262, TYPE_SHORT, 1, 1),
            (TAG_FILL_ORDER, TYPE_SHORT, 1, fill_order),
            (322, TYPE_SHORT, 1, 2),
            (323, TYPE_SHORT, 1, 2),
            (324, TYPE_LONG, 4, AT_BLOB),
            (325, TYPE_LONG, 4, AT_BLOB),
        ]
    }

    /// 四个 2×2 的瓦片：每块一个字节，依次是 0xC4、0x80、0x30、0x0C
    const BILEVEL_TILES: [u8; 4] = [0b1100_0100, 0b1000_0000, 0b0011_0000, 0b0000_1100];

    fn reversed(bytes: &[u8]) -> Vec<u8> {
        bytes.iter().map(|byte| byte.reverse_bits()).collect()
    }

    /// 逐字节反转位序：归一之后与常规写法的文件逐字节相同（两种字节序都一样）
    #[test]
    fn lsb_first_strips_are_normalized() {
        for big_endian in [false, true] {
            for byte_count in [Some(4), None] {
                let regular = build_tiff(
                    big_endian,
                    &bilevel_entries(1, byte_count),
                    &[&BILEVEL_ROWS],
                );
                let lsb_first = build_tiff(
                    big_endian,
                    &bilevel_entries(2, byte_count),
                    &[&reversed(&BILEVEL_ROWS)],
                );
                assert!(bits_are_lsb_first(&mut Cursor::new(lsb_first.clone())));
                assert!(!bits_are_lsb_first(&mut Cursor::new(regular.clone())));
                assert_eq!(normalize_bit_order(lsb_first), regular);
            }
        }
    }

    /// 瓦片存放的也归一：每块各自反转
    #[test]
    fn lsb_first_tiles_are_normalized() {
        let entry_count = bilevel_tile_entries(1).len() as u32;
        let first_tile = 8 + 2 + entry_count * 12 + 4 + 16 + 16;
        let offsets = longs(&[first_tile, first_tile + 1, first_tile + 2, first_tile + 3]);
        let counts = longs(&[1, 1, 1, 1]);
        let regular = build_tiff(
            false,
            &bilevel_tile_entries(1),
            &[&offsets, &counts, &BILEVEL_TILES],
        );
        let lsb_first = build_tiff(
            false,
            &bilevel_tile_entries(2),
            &[&offsets, &counts, &reversed(&BILEVEL_TILES)],
        );
        assert_eq!(normalize_bit_order(lsb_first), regular);
    }

    /// JPEG 压缩的数据 libtiff 不反转位序：带 FillOrder=2 也原样不动
    #[test]
    fn jpeg_strips_are_left_alone() {
        let mut entries = bilevel_entries(2, Some(4));
        entries[3].3 = COMPRESSION_JPEG as u32;
        let bytes = build_tiff(false, &entries, &[&[0xFF, 0xD8, 0xFF, 0xD9]]);
        assert_eq!(normalize_bit_order(bytes.clone()), bytes);
    }

    /// 归一之后的 1 位灰度图，`image` 库解得出、像素是对的（常规文件解出来是什么它就是什么）
    #[test]
    fn normalized_bilevel_decodes_like_the_regular_file() {
        use std::io::Cursor as IoCursor;
        let regular = build_tiff(false, &bilevel_entries(1, Some(4)), &[&BILEVEL_ROWS]);
        let lsb_first = build_tiff(
            false,
            &bilevel_entries(2, Some(4)),
            &[&reversed(&BILEVEL_ROWS)],
        );
        let decode = |bytes: &[u8]| {
            image::ImageReader::with_format(IoCursor::new(bytes), image::ImageFormat::Tiff)
                .decode()
                .unwrap()
                .into_rgba8()
        };
        let want = decode(&regular);
        // 不归一的话库不报错、解出来是另一幅图
        assert_ne!(decode(&lsb_first), want);
        assert_eq!(decode(&normalize_bit_order(lsb_first)), want);
        assert_eq!(rgba_at(&want, 0, 0), [255, 255, 255, 255]);
        assert_eq!(rgba_at(&want, 1, 0), [0, 0, 0, 255]);
    }

    // ── 交给 FFmpeg 的那一种 ──

    /// 条带存放的二维 Group 3 传真认得出（带出文件头的宽高）；一维的、分块存放的不认
    #[test]
    fn two_dimensional_fax3_is_the_ffmpeg_tail() {
        // 载荷随便给：认不认只看目录
        let payload = [0u8; 8];
        let byte_count = u32::try_from(payload.len()).unwrap();
        for options in [1, 3] {
            let bytes = build_tiff(false, &fax3_entries(byte_count, options), &[&payload]);
            assert_eq!(ffmpeg_tail(&bytes).unwrap(), Some((8, 2)));
        }
        let bytes = build_tiff(false, &fax3_entries(byte_count, 0), &[&payload]);
        assert_eq!(ffmpeg_tail(&bytes).unwrap(), None);

        // 分块存放的二维传真：FFmpeg 对分块的 TIFF 会解出垃圾，不认
        let entries = [
            (256, TYPE_SHORT, 1, 8),
            (257, TYPE_SHORT, 1, 2),
            (258, TYPE_SHORT, 1, 1),
            (259, TYPE_SHORT, 1, 3),
            (262, TYPE_SHORT, 1, 0),
            (292, TYPE_SHORT, 1, 1),
            (322, TYPE_SHORT, 1, 8),
            (323, TYPE_SHORT, 1, 2),
            (324, TYPE_LONG, 1, AT_BLOB),
            (325, TYPE_LONG, 1, byte_count),
        ];
        let bytes = build_tiff(false, &entries, &[&payload]);
        assert_eq!(ffmpeg_tail(&bytes).unwrap(), None);
    }

    /// 条带伸出文件尾的二维传真：FFmpeg 对缺的条带不吭声，这里先报截断
    #[test]
    fn truncated_ffmpeg_tail_is_reported() {
        let entries = fax3_entries(999, 1);
        let bytes = build_tiff(false, &entries, &[&[0; 4]]);
        let reason = ffmpeg_tail(&bytes).unwrap_err().to_string();
        assert!(reason.contains("截断"), "{reason}");
    }
}

#[cfg(test)]
mod library_evidence {
    use std::io::Cursor;

    use image::{ImageError, ImageFormat, ImageReader};

    use super::tests::{
        build_tiff, nibble_color_map, nibble_entries, nibble_pixels, ycbcr_entries,
    };
    use super::{COMPRESSION_LZMA, COMPRESSION_ZSTD};

    /// 证据（2026-12-09 实测 image 0.25.10 / tiff 0.11.3）：这两个库把调色板与 YCbCr 的 TIFF
    /// 当不支持的颜色类型——所以才有上面这个缺口读取器。哪天库支持了，这条测试会失败，提醒把读取器删掉
    #[test]
    fn image_library_declines_palette_and_ycbcr_tiffs() {
        let palette = build_tiff(
            false,
            &nibble_entries(true),
            &[&nibble_pixels(), &nibble_color_map()],
        );
        let refused = ImageReader::with_format(Cursor::new(&palette), ImageFormat::Tiff)
            .decode()
            .unwrap_err();
        assert!(
            matches!(refused, ImageError::Unsupported(_)),
            "调色板：{refused}"
        );

        let entries = ycbcr_entries(2, 2, 6);
        let ycbcr = build_tiff(false, &entries, &[&[76, 150, 30, 200, 85, 255]]);
        let refused = ImageReader::with_format(Cursor::new(&ycbcr), ImageFormat::Tiff)
            .decode()
            .unwrap_err();
        assert!(
            matches!(refused, ImageError::Unsupported(_)),
            "YCbCr：{refused}"
        );
    }

    /// 同一份证据：`tiff` 0.11.3 的解码器没有 ZSTD / LZMA 的解压（编号 50000 / 34925），内置的 FFmpeg 也没编这两种——
    /// 所以这两种压缩连普通的灰度与 RGB 都要自己读
    #[test]
    fn image_library_declines_zstd_and_lzma_tiffs() {
        for compression in [COMPRESSION_ZSTD, COMPRESSION_LZMA] {
            let mut entries = nibble_entries(true);
            for (tag, _, _, value) in &mut entries {
                if *tag == 259 {
                    *value = compression as u32;
                }
            }
            let refused = ImageReader::with_format(
                Cursor::new(build_tiff(
                    false,
                    &entries,
                    &[&nibble_pixels(), &nibble_color_map()],
                )),
                ImageFormat::Tiff,
            )
            .decode()
            .unwrap_err();
            assert!(
                matches!(refused, ImageError::Unsupported(_)),
                "压缩 {compression}：{refused}"
            );
        }
    }
}
