//! EXIF Orientation（标签 0x0112）读取——图片界的「可烤旋转」。
//!
//! 手机 JPEG / TIFF 的像素按传感器方向存储、观看器按标签转。只取这一个 SHORT 值：
//! JPEG 扫段找 APP1 的 `Exif\0\0`，TIFF 的目录本身就在文件开头。
//! JPEG 的段扫描顺带记下 `image info` 要的帧信息与色彩线索（[`JpegScan`]）。

use std::io::{BufRead, Read, Seek, SeekFrom};

use image::ImageFormat;

use super::tiffmeta::{Ifd, TAG_ORIENTATION, TiffHeader, sample_size};

/// 字段类型：16 位无符号整数（Orientation 规定用 SHORT）
const TYPE_SHORT: u16 = 3;

/// JPEG 的 SOI
const JPEG_SOI: [u8; 2] = [0xFF, 0xD8];

/// 段标记的前导字节
const MARKER_PREFIX: u8 = 0xFF;

/// SOS：压缩数据从这里开始，元数据段到此为止
const MARKER_SOS: u8 = 0xDA;

/// EOI：文件结束
const MARKER_EOI: u8 = 0xD9;

/// TEM：不带长度的独立段
const MARKER_TEM: u8 = 0x01;

/// RSTn 的首尾（不带长度的独立段）
const MARKER_RST_FIRST: u8 = 0xD0;
const MARKER_RST_LAST: u8 = 0xD7;

/// APP0（JFIF）
const MARKER_APP0: u8 = 0xE0;

/// APP1（EXIF）
const MARKER_APP1: u8 = 0xE1;

/// APP14（Adobe）
const MARKER_APP14: u8 = 0xEE;

/// SOF0–SOF15 的范围（中间挖掉三个不是帧头的）
const MARKER_SOF_FIRST: u8 = 0xC0;
const MARKER_SOF_LAST: u8 = 0xCF;

/// DHT：定义 Huffman 表，编号落在 SOF 的范围里但不是帧头
const MARKER_DHT: u8 = 0xC4;

/// JPG：保留的扩展段，同上
const MARKER_JPG: u8 = 0xC8;

/// DAC：算术编码的条件表，同上
const MARKER_DAC: u8 = 0xCC;

/// 一个段最多认的载荷长度（再大的不是元数据，是坏文件）
const MAX_SEGMENT_BYTES: usize = 256 * 1024 * 1024;

/// 目录里单个标签的值最多认的字节数（再大的不是元数据，是坏文件）
const MAX_TAG_VALUE_BYTES: usize = 256 * 1024 * 1024;

/// JPEG 段扫描的收获
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct JpegScan {
    /// 见过 JFIF 的 APP0
    pub jfif: bool,
    /// Adobe APP14 的 transform 字节（0 = 未知/实为 RGB，1 = YCbCr，2 = YCCK）
    pub adobe_transform: Option<u8>,
    pub orientation: i32,
    /// 首个帧头
    pub frame: Option<JpegFrame>,
}

/// 帧头（SOF）里的尺寸、分量数与各分量的标识（RGB 的三个 JPEG 用 `R` `G` `B` 作标识）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct JpegFrame {
    /// 帧头的段标记：C0 基线、C1 扩展、C2 渐进、C3 无损、C9 起算术编码……
    pub marker: u8,
    /// 样本精度（位）：常规是 8，医学 / 老扫描仪有 12
    pub precision: u8,
    pub width: u32,
    pub height: u32,
    pub components: u8,
    pub component_ids: [u8; 4],
    /// 各分量的采样因子（高 4 位横向、低 4 位纵向），没用到的分量是 0
    pub sampling: [u8; 4],
}

/// 从 JPEG 源文件提取首段 `Exif\0\0` APP1 载荷，并把其中的 IFD0 Orientation 标签原地复位为 1
/// （因 zpack 已将像素物理定向为观看态，复位可避免相册二次旋转，同时完整保留相机/时间/GPS 等 EXIF）。
pub(crate) fn extract_normalized_jpeg_exif(path: &str) -> Option<Vec<u8>> {
    let file = std::fs::File::open(path).ok()?;
    let mut reader = std::io::BufReader::new(file);
    extract_normalized_jpeg_exif_from_reader(&mut reader)
}

/// 从任意 JPEG 字节流提取首段 `Exif\0\0` APP1 载荷并把 Orientation 原地复位为 1
pub(crate) fn extract_normalized_jpeg_exif_from_reader<R: BufRead + Seek>(
    reader: &mut R,
) -> Option<Vec<u8>> {
    let mut soi = [0u8; 2];
    reader.read_exact(&mut soi).ok()?;
    if soi != JPEG_SOI {
        return None;
    }
    loop {
        let marker = read_marker(reader)?;
        if marker == MARKER_SOS || marker == MARKER_EOI {
            return None;
        }
        if marker == MARKER_TEM || (MARKER_RST_FIRST..=MARKER_RST_LAST).contains(&marker) {
            continue;
        }
        let payload_len = read_segment_length(reader)?;
        if marker == MARKER_APP1 && payload_len <= 65_533 {
            let mut payload = vec![0u8; payload_len];
            reader.read_exact(&mut payload).ok()?;
            if payload.starts_with(b"Exif\0\0") {
                reset_exif_orientation_in_place(&mut payload[6..]);
                return Some(payload);
            }
        } else {
            reader.seek(SeekFrom::Current(payload_len as i64)).ok()?;
        }
    }
}

/// 在 TIFF 字节块首张 IFD 中查找 Orientation (0x0112) 并将其 SHORT 值原地改为 1
fn reset_exif_orientation_in_place(tiff: &mut [u8]) {
    let Some(header) = TiffHeader::parse(tiff) else {
        return;
    };
    if header.big {
        return;
    }
    let ifd_offset = header.first_ifd_offset as usize;
    if ifd_offset + 2 > tiff.len() {
        return;
    }
    let count = usize::from(header.read_u16(&tiff[ifd_offset..ifd_offset + 2]));
    for idx in 0..count {
        let entry_start = ifd_offset + 2 + idx * 12;
        if entry_start + 12 > tiff.len() {
            break;
        }
        let tag = header.read_u16(&tiff[entry_start..entry_start + 2]);
        let kind = header.read_u16(&tiff[entry_start + 2..entry_start + 4]);
        let items = header.read_uint(&tiff[entry_start + 4..entry_start + 8]);
        if tag == TAG_ORIENTATION && kind == TYPE_SHORT && items == 1 {
            let one_bytes = if header.order == super::tiffmeta::ByteOrder::Little {
                1u16.to_le_bytes()
            } else {
                1u16.to_be_bytes()
            };
            tiff[entry_start + 8] = one_bytes[0];
            tiff[entry_start + 9] = one_bytes[1];
            break;
        }
    }
}

/// 将 `Exif\0\0...` APP1 载荷注入编码好的 JPEG 字节流（紧接 SOI 或 JFIF APP0 之后）
pub(crate) fn inject_jpeg_exif(jpeg_bytes: &[u8], exif_payload: &[u8]) -> Vec<u8> {
    if jpeg_bytes.len() < 4
        || jpeg_bytes[..2] != JPEG_SOI
        || exif_payload.len() + 2 > usize::from(u16::MAX)
    {
        return jpeg_bytes.to_vec();
    }
    let mut insert_pos = 2usize;
    // 若紧接 SOI 是 JFIF APP0 段，放到 APP0 之后，保持 JFIF 合规
    if jpeg_bytes.len() >= 6 && jpeg_bytes[2] == MARKER_PREFIX && jpeg_bytes[3] == MARKER_APP0 {
        let seg_len = usize::from(u16::from_be_bytes([jpeg_bytes[4], jpeg_bytes[5]]));
        if seg_len >= 2 && 4 + seg_len <= jpeg_bytes.len() {
            insert_pos = 4 + seg_len;
        }
    }
    let seg_len = (exif_payload.len() + 2) as u16;
    let mut out = Vec::with_capacity(jpeg_bytes.len() + 4 + exif_payload.len());
    out.extend_from_slice(&jpeg_bytes[..insert_pos]);
    out.push(MARKER_PREFIX);
    out.push(MARKER_APP1);
    out.extend_from_slice(&seg_len.to_be_bytes());
    out.extend_from_slice(exif_payload);
    out.extend_from_slice(&jpeg_bytes[insert_pos..]);
    out
}

/// 读 EXIF Orientation（1–8；0 = 无标签）。只有 JPEG 与 TIFF 有这个惯例；
/// 读不出、文件残缺一律当没有（Go 侧同样不因此报错）。
/// 从流的开头读起——调用方刚嗅完魔数，游标还停在文件头之后
pub(crate) fn read_orientation<R: BufRead + Seek>(reader: &mut R, format: ImageFormat) -> i32 {
    if reader.rewind().is_err() {
        return 0;
    }
    match format {
        ImageFormat::Jpeg => scan_jpeg(reader).orientation,
        ImageFormat::Tiff => orientation_in_tiff_file(reader),
        _ => 0,
    }
}

/// 顺序扫 JPEG 的段直到 SOS：收集 JFIF / Adobe 标记、EXIF 方向与帧头
pub(crate) fn scan_jpeg<R: BufRead + Seek>(reader: &mut R) -> JpegScan {
    let mut scan = JpegScan::default();
    let mut signature = [0u8; 2];
    if reader.read_exact(&mut signature).is_err() || signature != JPEG_SOI {
        return scan;
    }
    let mut exif_seen = false;
    loop {
        let Some(marker) = read_marker(reader) else {
            return scan;
        };
        if marker == MARKER_SOS || marker == MARKER_EOI {
            return scan;
        }
        if marker == MARKER_TEM || (MARKER_RST_FIRST..=MARKER_RST_LAST).contains(&marker) {
            continue;
        }
        let Some(payload_len) = read_segment_length(reader) else {
            return scan;
        };
        if matches!(marker, MARKER_APP0 | MARKER_APP1 | MARKER_APP14) || is_sof(marker) {
            let Some(mut payload) = vec_of(payload_len) else {
                return scan;
            };
            if reader.read_exact(&mut payload).is_err() {
                return scan;
            }
            absorb_segment(&mut scan, marker, &payload, &mut exif_seen);
        } else if reader.seek(SeekFrom::Current(payload_len as i64)).is_err() {
            return scan;
        }
    }
}

fn absorb_segment(scan: &mut JpegScan, marker: u8, payload: &[u8], exif_seen: &mut bool) {
    match marker {
        MARKER_APP0 => {
            if payload.starts_with(b"JFIF\0") {
                scan.jfif = true;
            }
        }
        MARKER_APP1 => {
            // 只认第一个 EXIF 段（后续的多半是别家塞的副本）
            if !*exif_seen && payload.starts_with(b"Exif\0\0") {
                *exif_seen = true;
                scan.orientation = orientation_in_tiff(&payload[6..]);
            }
        }
        MARKER_APP14 => {
            if payload.starts_with(b"Adobe") && payload.len() >= 12 {
                scan.adobe_transform = Some(payload[11]);
            }
        }
        _ => {
            if scan.frame.is_none()
                && let Some(frame) = parse_frame(marker, payload)
            {
                scan.frame = Some(frame);
            }
        }
    }
}

fn is_sof(marker: u8) -> bool {
    (MARKER_SOF_FIRST..=MARKER_SOF_LAST).contains(&marker)
        && !matches!(marker, MARKER_DHT | MARKER_JPG | MARKER_DAC)
}

/// 读下一个段标记（跳过填充的 0xFF）
fn read_marker<R: Read>(reader: &mut R) -> Option<u8> {
    let mut current = [0u8; 1];
    reader.read_exact(&mut current).ok()?;
    if current[0] != MARKER_PREFIX {
        return None;
    }
    loop {
        reader.read_exact(&mut current).ok()?;
        if current[0] != MARKER_PREFIX {
            return Some(current[0]);
        }
    }
}

/// 读段的长度字段，换成载荷长度（长度含自身 2 字节）
fn read_segment_length<R: Read>(reader: &mut R) -> Option<usize> {
    let mut length_bytes = [0u8; 2];
    reader.read_exact(&mut length_bytes).ok()?;
    let segment_length = u16::from_be_bytes(length_bytes) as usize;
    segment_length.checked_sub(2)
}

fn vec_of(len: usize) -> Option<Vec<u8>> {
    if len > MAX_SEGMENT_BYTES {
        return None;
    }
    Some(vec![0u8; len])
}

/// 帧头：精度(1) 高(2) 宽(2) 分量数(1)，随后每个分量 3 字节（标识、采样、量化表）
fn parse_frame(marker: u8, payload: &[u8]) -> Option<JpegFrame> {
    let header = payload.get(..6)?;
    let components = header[5] as usize;
    // 多于 4 个分量的 JPEG 没有色彩模型可报
    if components == 0 || components > 4 {
        return None;
    }
    let mut component_ids = [0u8; 4];
    let mut sampling = [0u8; 4];
    for (component_idx, (id_slot, sampling_slot)) in component_ids
        .iter_mut()
        .zip(&mut sampling)
        .enumerate()
        .take(components)
    {
        *id_slot = *payload.get(6 + component_idx * 3)?;
        *sampling_slot = *payload.get(7 + component_idx * 3)?;
    }
    Some(JpegFrame {
        marker,
        precision: header[0],
        height: u16::from_be_bytes([header[1], header[2]]) as u32,
        width: u16::from_be_bytes([header[3], header[4]]) as u32,
        components: header[5],
        component_ids,
        sampling,
    })
}

/// TIFF 字节流（自头部起）首张目录里的方向
fn orientation_in_tiff(tiff: &[u8]) -> i32 {
    let Some(header) = TiffHeader::parse(tiff) else {
        return 0;
    };
    let Some(ifd) = Ifd::parse(tiff, header, header.first_ifd_offset as usize) else {
        return 0;
    };
    orientation_of(&ifd)
}

fn orientation_in_tiff_file<R: BufRead + Seek>(reader: &mut R) -> i32 {
    let Some((ifd_bytes, header)) = read_first_ifd(reader) else {
        return 0;
    };
    let Some(ifd) = Ifd::parse(&ifd_bytes, header, 0) else {
        return 0;
    };
    orientation_of(&ifd)
}

/// 读 TIFF 文件的头与首张目录：返回（目录的字节，头）。目录字节从项数起，条目按偏零解析，
/// 放不进值槽的值（BitsPerSample、ColorMap 这些数组）已经接在条目后面、偏移也改成了缓冲内的位置；
/// 读不出返回 None
pub(crate) fn read_first_ifd<R: BufRead + Seek>(reader: &mut R) -> Option<(Vec<u8>, TiffHeader)> {
    if reader.seek(SeekFrom::Start(0)).is_err() {
        return None;
    }
    let mut head = [0u8; 16];
    // 经典 TIFF 的头只有 8 字节：读到第 8 个就够，后面读不满不算错
    reader.read_exact(&mut head[..8]).ok()?;
    let _ = reader.read_exact(&mut head[8..]);
    let header = TiffHeader::parse(&head)?;
    let mut ifd_bytes = Vec::new();
    if !read_ifd_bytes(reader, header, header.first_ifd_offset, &mut ifd_bytes) {
        return None;
    }
    relocate_out_of_line_values(reader, header, &mut ifd_bytes)?;
    Some((ifd_bytes, header))
}

/// 刚才只读了项数与条目：放不进值槽的值还散在文件里。逐个按偏移读出来接到缓冲尾部，
/// 条目里的偏移改成缓冲内的位置——之后的解析（含 JPEG 的 APP1 段）都按同一套规矩走
fn relocate_out_of_line_values<R: Read + Seek>(
    reader: &mut R,
    header: TiffHeader,
    ifd_bytes: &mut Vec<u8>,
) -> Option<()> {
    let (count_len, entry_size, value_start, value_len) = if header.big {
        (8usize, 20usize, 12usize, 8usize)
    } else {
        (2usize, 12usize, 8usize, 4usize)
    };
    let entry_count = usize::try_from(header.read_uint(&ifd_bytes[..count_len])).ok()?;
    let mut fetches = Vec::new();
    for entry_idx in 0..entry_count {
        let entry_start = count_len + entry_idx * entry_size;
        let entry = ifd_bytes.get(entry_start..entry_start + entry_size)?;
        let sample_size = sample_size(header.read_u16(&entry[2..4]))?;
        let item_count = usize::try_from(header.read_uint(&entry[4..4 + count_len])).ok()?;
        let total_len = item_count.checked_mul(sample_size)?;
        if total_len <= value_len {
            continue;
        }
        if total_len > MAX_TAG_VALUE_BYTES {
            return None;
        }
        fetches.push((
            header.read_uint(&entry[value_start..value_start + value_len]),
            total_len,
            entry_start + value_start,
        ));
    }
    let mut fetched = Vec::new();
    for (offset, total_len, patch_at) in fetches {
        reader.seek(SeekFrom::Start(offset)).ok()?;
        let mut value_bytes = vec![0u8; total_len];
        reader.read_exact(&mut value_bytes).ok()?;
        fetched.push((value_bytes, patch_at));
    }
    let mut append_at = ifd_bytes.len();
    for (value_bytes, patch_at) in fetched {
        let new_offset = u64::try_from(append_at).ok()?;
        ifd_bytes[patch_at..patch_at + value_len]
            .copy_from_slice(&header.write_uint(new_offset, value_len));
        append_at += value_bytes.len();
        ifd_bytes.extend_from_slice(&value_bytes);
    }
    Some(())
}

/// 把落在 `offset` 上的目录（项数 + 条目）读进 `out`，偏移归零
fn read_ifd_bytes<R: BufRead + Seek>(
    reader: &mut R,
    header: TiffHeader,
    offset: u64,
    out: &mut Vec<u8>,
) -> bool {
    if reader.seek(SeekFrom::Start(offset)).is_err() {
        return false;
    }
    let (count_len, entry_size) = if header.big {
        (8usize, 20usize)
    } else {
        (2usize, 12usize)
    };
    let mut count_bytes = vec![0u8; count_len];
    if reader.read_exact(&mut count_bytes).is_err() {
        return false;
    }
    let entry_count = header.read_uint(&count_bytes);
    out.extend_from_slice(&count_bytes);
    let Some(total_len) = (entry_count as usize).checked_mul(entry_size) else {
        return false;
    };
    let Some(mut entries) = vec_of(total_len) else {
        return false;
    };
    if reader.read_exact(&mut entries).is_err() {
        return false;
    }
    out.extend_from_slice(&entries);
    true
}

/// 目录里的方向标签：规定是 SHORT，值在 1–8；别的类型、别的值、没有这一项都当无标签
pub(super) fn orientation_of(ifd: &Ifd) -> i32 {
    let Some(entry) = ifd.find(TAG_ORIENTATION) else {
        return 0;
    };
    if entry.type_code != TYPE_SHORT {
        return 0;
    }
    match ifd.integers(entry).first() {
        Some(value @ 1..=8) => *value as i32,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    /// TIFF 字段类型：32 位无符号整数（冒充类型不对的方向标签）
    const TYPE_LONG: u16 = 4;

    /// 一张只有一项的 TIFF 目录（方向标签 + 值）。`big_endian` 定字节序
    fn tiff_with_orientation(big_endian: bool, orientation: u16, type_code: u16) -> Vec<u8> {
        let put16 = |value: u16| {
            if big_endian {
                value.to_be_bytes().to_vec()
            } else {
                value.to_le_bytes().to_vec()
            }
        };
        let put32 = |value: u32| {
            if big_endian {
                value.to_be_bytes().to_vec()
            } else {
                value.to_le_bytes().to_vec()
            }
        };
        let mut bytes = if big_endian {
            b"MM\0*".to_vec()
        } else {
            b"II*\0".to_vec()
        };
        bytes.extend(put32(8));
        bytes.extend(put16(1));
        bytes.extend(put16(TAG_ORIENTATION));
        bytes.extend(put16(type_code));
        bytes.extend(put32(1));
        bytes.extend(put16(orientation));
        bytes.extend([0, 0]);
        bytes
    }

    /// 一段 JPEG 的段（不含 SOI）：标记 + 长度 + 载荷
    fn segment(marker: u8, payload: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0xFF, marker];
        bytes.extend((payload.len() as u16 + 2).to_be_bytes());
        bytes.extend_from_slice(payload);
        bytes
    }

    /// SOI + 一串段 + SOS 的头
    fn jpeg_with(segments: &[Vec<u8>]) -> Vec<u8> {
        let mut bytes = JPEG_SOI.to_vec();
        for part in segments {
            bytes.extend_from_slice(part);
        }
        bytes.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x08]);
        bytes
    }

    /// 帧头载荷：8 位精度，300×400，3 个分量（每个分量 3 字节）
    fn frame_payload() -> Vec<u8> {
        let mut frame = vec![8];
        frame.extend(300u16.to_be_bytes());
        frame.extend(400u16.to_be_bytes());
        frame.push(3);
        frame.extend_from_slice(&[1, 0x22, 0, 2, 0x11, 0, 3, 0x11, 0]);
        frame
    }

    #[test]
    fn reads_orientation_from_tiff_in_both_byte_orders() {
        for big_endian in [false, true] {
            for orientation in 1..=8u16 {
                let bytes = tiff_with_orientation(big_endian, orientation, TYPE_SHORT);
                let mut cursor = Cursor::new(&bytes);
                assert_eq!(
                    read_orientation(&mut cursor, ImageFormat::Tiff),
                    orientation as i32,
                    "big_endian={big_endian}"
                );
            }
            // 标签值超出 1–8、类型不是 SHORT：都当无标签
            let bogus_value = tiff_with_orientation(big_endian, 9, TYPE_SHORT);
            assert_eq!(
                read_orientation(&mut Cursor::new(&bogus_value), ImageFormat::Tiff),
                0
            );
            let bogus_type = tiff_with_orientation(big_endian, 6, TYPE_LONG);
            assert_eq!(
                read_orientation(&mut Cursor::new(&bogus_type), ImageFormat::Tiff),
                0
            );
        }
    }

    /// BigTIFF 的头 16 字节、项数与偏移 8 字节、值槽 8 字节
    #[test]
    fn reads_orientation_from_bigtiff() {
        let mut bytes = b"II+\0".to_vec();
        // 头 16 字节：偏移宽度（8）+ 2 字节保留 + 首张目录的 8 字节偏移
        bytes.extend_from_slice(&[8, 0, 0, 0]);
        bytes.extend(16u64.to_le_bytes());
        bytes.extend(1u64.to_le_bytes());
        bytes.extend(TAG_ORIENTATION.to_le_bytes());
        bytes.extend(TYPE_SHORT.to_le_bytes());
        bytes.extend(1u64.to_le_bytes());
        bytes.extend(5u16.to_le_bytes());
        bytes.extend([0; 6]);
        let mut cursor = Cursor::new(&bytes);
        assert_eq!(read_orientation(&mut cursor, ImageFormat::Tiff), 5);
    }

    #[test]
    fn reads_orientation_from_jpeg_app1() {
        let mut exif = b"Exif\0\0".to_vec();
        exif.extend(tiff_with_orientation(true, 6, TYPE_SHORT));
        let jfif = segment(0xE0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
        let bytes = jpeg_with(&[jfif, segment(0xE1, &exif)]);
        let scan = scan_jpeg(&mut Cursor::new(&bytes));
        assert_eq!(scan.orientation, 6, "big-endian EXIF");
        assert!(scan.jfif);

        // 小端的 EXIF 同样读得出；填充字节与独立段不碍事
        let mut exif_le = b"Exif\0\0".to_vec();
        exif_le.extend(tiff_with_orientation(false, 8, TYPE_SHORT));
        let mut padded = vec![0xFF, 0xFF, 0xFF, 0x01];
        padded.extend(segment(0xE1, &exif_le));
        padded.extend_from_slice(&[0xFF, 0xD3]);
        let bytes = jpeg_with(&[padded]);
        assert_eq!(
            scan_jpeg(&mut Cursor::new(&bytes)).orientation,
            8,
            "little-endian EXIF with fill bytes and standalone markers"
        );

        // 第二个 EXIF 段不算数
        let mut second = b"Exif\0\0".to_vec();
        second.extend(tiff_with_orientation(false, 3, TYPE_SHORT));
        let bytes = jpeg_with(&[segment(0xE1, &exif), segment(0xE1, &second)]);
        assert_eq!(scan_jpeg(&mut Cursor::new(&bytes)).orientation, 6);
    }

    #[test]
    fn jpeg_scan_collects_frame_and_colour_hints() {
        let adobe = segment(0xEE, b"Adobe\x00\x64\x00\x00\x00\x00\x01");
        let frame = segment(0xC0, &frame_payload());
        let scan = scan_jpeg(&mut Cursor::new(jpeg_with(&[adobe, frame])));
        assert_eq!(scan.adobe_transform, Some(1));
        assert!(!scan.jfif);
        assert_eq!(
            scan.frame,
            Some(JpegFrame {
                marker: 0xC0,
                precision: 8,
                width: 400,
                height: 300,
                components: 3,
                component_ids: [1, 2, 3, 0],
                sampling: [0x22, 0x11, 0x11, 0],
            })
        );
    }

    /// 分量数超出 1–4 的帧头不认；分量标识读得出
    #[test]
    fn frame_parsing_edges() {
        let mut five = frame_payload();
        five[5] = 5;
        assert!(parse_frame(0xC0, &five).is_none());
        let mut rgb_ids = frame_payload();
        rgb_ids[6] = b'R';
        rgb_ids[9] = b'G';
        rgb_ids[12] = b'B';
        assert_eq!(
            parse_frame(0xC1, &rgb_ids).unwrap().component_ids,
            [b'R', b'G', b'B', 0]
        );
    }

    #[test]
    fn missing_or_broken_tags_read_as_zero() {
        let jfif = segment(0xE0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
        assert_eq!(
            read_orientation(&mut Cursor::new(jpeg_with(&[jfif])), ImageFormat::Jpeg),
            0
        );
        // 截在段中间
        let truncated = [0xFFu8, 0xD8, 0xFF, 0xE1, 0x00, 0x20, 0x45];
        assert_eq!(
            read_orientation(&mut Cursor::new(&truncated), ImageFormat::Jpeg),
            0
        );
        // 不是 SOI 开头
        assert_eq!(
            read_orientation(&mut Cursor::new(b"\x89PNG"), ImageFormat::Jpeg),
            0
        );
        // 其他格式不看
        assert_eq!(
            read_orientation(&mut Cursor::new(b"xxxx"), ImageFormat::Png),
            0
        );
        // 不是 TIFF 头
        assert_eq!(
            read_orientation(&mut Cursor::new(b"IIxx\0\0\0\0"), ImageFormat::Tiff),
            0
        );
    }

    #[test]
    fn extract_normalized_and_inject_exif_resets_orientation_to_one() {
        let mut exif = b"Exif\0\0".to_vec();
        exif.extend(tiff_with_orientation(true, 6, TYPE_SHORT));
        let jfif = segment(0xE0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
        let src = jpeg_with(&[jfif.clone(), segment(0xE1, &exif)]);
        assert_eq!(scan_jpeg(&mut Cursor::new(&src)).orientation, 6);

        let normalized = extract_normalized_jpeg_exif_from_reader(&mut Cursor::new(&src))
            .expect("应提取出 EXIF 载荷");
        assert!(normalized.starts_with(b"Exif\0\0"));

        let stripped = jpeg_with(&[jfif]);
        assert_eq!(scan_jpeg(&mut Cursor::new(&stripped)).orientation, 0);

        let reinjected = inject_jpeg_exif(&stripped, &normalized);
        let scan = scan_jpeg(&mut Cursor::new(&reinjected));
        assert!(scan.jfif, "原有 JFIF APP0 应保留在 EXIF APP1 之前");
        assert_eq!(scan.orientation, 1, "旋转落盘后 EXIF Orientation 应归一为 1");
    }
}
