//! TIFF 目录（IFD）的只读解析：EXIF Orientation（[`super::exif`]）、`image info` 的 TIFF 字段
//! （[`super::headers`]）、缺口读取器（[`super::tiffgap`]）三处共用。
//!
//! TIFF 文件本体、JPEG 的 APP1 段、BigTIFF 都是同一套结构：头给字节序与首张目录的偏移，
//! 目录是「项数 + 一串定长条目」，值放不进条目的 4（BigTIFF 8）字节时记偏移。
//! 这里只取标签的值，不校验数据区——那是各调用方的事。

/// 字节序（头的头两个字节：`II` 小端 / `MM` 大端）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ByteOrder {
    Little,
    Big,
}

/// TIFF 头：字节序、是否 BigTIFF、首张目录的偏移
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TiffHeader {
    pub order: ByteOrder,
    pub big: bool,
    pub first_ifd_offset: u64,
}

/// 目录里的一项；经典 TIFF 的值槽是 4 字节，BigTIFF 是 8 字节（不满的部分补零）
#[derive(Clone, Copy, Debug)]
pub(crate) struct IfdEntry {
    pub tag: u16,
    pub type_code: u16,
    pub count: u64,
    pub value: [u8; 8],
}

/// 一张目录（IFD）。放不进值槽的值在 `data` 里按偏移取
#[derive(Debug)]
pub(crate) struct Ifd<'a> {
    header: TiffHeader,
    pub entries: Vec<IfdEntry>,
    data: &'a [u8],
}

// ── 字段类型（TIFF 6.0 的编号）──

/// 8 位无符号字节
const TYPE_BYTE: u16 = 1;

/// 8 位 ASCII 字符
const TYPE_ASCII: u16 = 2;

/// 16 位无符号整数
const TYPE_SHORT: u16 = 3;

/// 32 位无符号整数
const TYPE_LONG: u16 = 4;

/// 两个 32 位无符号整数组成的分数
const TYPE_RATIONAL: u16 = 5;

/// 8 位带符号整数
const TYPE_SBYTE: u16 = 6;

/// 8 位未解释字节
const TYPE_UNDEFINED: u16 = 7;

/// 16 位带符号整数
const TYPE_SSHORT: u16 = 8;

/// 32 位带符号整数
const TYPE_SLONG: u16 = 9;

/// 两个 32 位带符号整数组成的分数
const TYPE_SRATIONAL: u16 = 10;

/// 32 位 IEEE 浮点
const TYPE_FLOAT: u16 = 11;

/// 64 位 IEEE 浮点
const TYPE_DOUBLE: u16 = 12;

/// 32 位目录偏移
const TYPE_IFD: u16 = 13;

/// 64 位无符号整数（BigTIFF）
const TYPE_LONG8: u16 = 16;

/// 64 位带符号整数（BigTIFF）
const TYPE_SLONG8: u16 = 17;

/// 64 位目录偏移（BigTIFF）
const TYPE_IFD8: u16 = 18;

/// 字段类型一个样本占的字节数；不认识的类型返回 None
pub(crate) fn sample_size(type_code: u16) -> Option<usize> {
    match type_code {
        TYPE_BYTE | TYPE_ASCII | TYPE_SBYTE | TYPE_UNDEFINED => Some(1),
        TYPE_SHORT | TYPE_SSHORT => Some(2),
        TYPE_LONG | TYPE_SLONG | TYPE_FLOAT | TYPE_IFD => Some(4),
        TYPE_RATIONAL | TYPE_SRATIONAL | TYPE_DOUBLE | TYPE_LONG8 | TYPE_SLONG8 | TYPE_IFD8 => {
            Some(8)
        }
        _ => None,
    }
}

/// 一张目录最多认的条目数（再多的目录不是图片，是坏文件）
const MAX_IFD_ENTRIES: u64 = 100_000;

// ── 用到的标签（按编号升序；名字是 TIFF 6.0 规范里的原名）──

/// ImageWidth
pub(crate) const TAG_IMAGE_WIDTH: u16 = 256;

/// ImageLength（高度）
pub(crate) const TAG_IMAGE_LENGTH: u16 = 257;

/// BitsPerSample
pub(crate) const TAG_BITS_PER_SAMPLE: u16 = 258;

/// Compression
pub(crate) const TAG_COMPRESSION: u16 = 259;

/// PhotometricInterpretation
pub(crate) const TAG_PHOTOMETRIC: u16 = 262;

/// StripOffsets
pub(crate) const TAG_STRIP_OFFSETS: u16 = 273;

/// RowsPerStrip
pub(crate) const TAG_ROWS_PER_STRIP: u16 = 278;

/// StripByteCounts
pub(crate) const TAG_STRIP_BYTE_COUNTS: u16 = 279;

/// PlanarConfiguration
pub(crate) const TAG_PLANAR_CONFIG: u16 = 284;

/// IFD0 中的方向标签（EXIF Orientation）
pub(crate) const TAG_ORIENTATION: u16 = 0x0112;

/// Predictor
pub(crate) const TAG_PREDICTOR: u16 = 317;

/// ColorMap
pub(crate) const TAG_COLOR_MAP: u16 = 320;

/// TileWidth
pub(crate) const TAG_TILE_WIDTH: u16 = 322;

/// TileLength
pub(crate) const TAG_TILE_LENGTH: u16 = 323;

/// TileOffsets
pub(crate) const TAG_TILE_OFFSETS: u16 = 324;

/// TileByteCounts
pub(crate) const TAG_TILE_BYTE_COUNTS: u16 = 325;

/// ExtraSamples
pub(crate) const TAG_EXTRA_SAMPLES: u16 = 338;

/// YCbCrSubSampling
pub(crate) const TAG_YCBCR_SUBSAMPLING: u16 = 530;

/// JPEG 压缩的 TIFF 共用的量化 / 哈夫曼表（一段以 SOI 起、EOI 止的 JPEG 流）
pub(crate) const TAG_JPEG_TABLES: u16 = 347;

impl TiffHeader {
    /// 解析头：`II*\0` / `MM\0*` 是经典 TIFF（8 字节），`II+\0` / `MM\0+` 是 BigTIFF（16 字节）
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let (order, big) = match bytes.get(..4)? {
            b"II*\0" => (ByteOrder::Little, false),
            b"MM\0*" => (ByteOrder::Big, false),
            b"II+\0" => (ByteOrder::Little, true),
            b"MM\0+" => (ByteOrder::Big, true),
            _ => return None,
        };
        let mut header = TiffHeader {
            order,
            big,
            first_ifd_offset: 0,
        };
        let first_ifd_offset = if big {
            header.read_uint(bytes.get(8..16)?)
        } else {
            u64::from(header.read_u32(bytes.get(4..8)?))
        };
        header.first_ifd_offset = first_ifd_offset;
        Some(header)
    }

    /// 按头的字节序读一个多字节整数（`raw` 不足 8 字节时高位补零）
    pub fn read_uint(&self, raw: &[u8]) -> u64 {
        // 小端从高位字节起累加，大端从低位字节起——两头都不用乘除
        let fold = |acc: u64, byte: u8| (acc << 8) | u64::from(byte);
        match self.order {
            ByteOrder::Little => raw.iter().rev().fold(0u64, |acc, byte| fold(acc, *byte)),
            ByteOrder::Big => raw.iter().fold(0u64, |acc, byte| fold(acc, *byte)),
        }
    }

    pub fn read_u16(&self, bytes: &[u8]) -> u16 {
        u16::try_from(self.read_uint(&bytes[..2])).unwrap_or(u16::MAX)
    }

    pub fn read_u32(&self, bytes: &[u8]) -> u32 {
        u32::try_from(self.read_uint(&bytes[..4])).unwrap_or(u32::MAX)
    }

    /// 按头的字节序写一个占 `len` 字节的整数（小端取低位的字节、大端取高位的字节）
    pub fn write_uint(&self, value: u64, len: usize) -> Vec<u8> {
        match self.order {
            ByteOrder::Little => value.to_le_bytes()[..len].to_vec(),
            ByteOrder::Big => value.to_be_bytes()[8 - len..].to_vec(),
        }
    }

    /// 按头的字节序写一个 16 位整数
    pub fn write_u16(&self, value: u16) -> [u8; 2] {
        match self.order {
            ByteOrder::Little => value.to_le_bytes(),
            ByteOrder::Big => value.to_be_bytes(),
        }
    }
}

/// 无符号的整数类型（有理数、浮点、ASCII 不算）
fn is_integer_type(type_code: u16) -> bool {
    matches!(type_code, TYPE_BYTE | TYPE_SHORT | TYPE_LONG | TYPE_LONG8)
}

impl<'a> Ifd<'a> {
    /// 解析落在 `data[offset..]` 上的目录
    pub fn parse(data: &'a [u8], header: TiffHeader, offset: usize) -> Option<Self> {
        let body = data.get(offset..)?;
        let (entry_count, count_len, entry_size, value_start, value_len) = if header.big {
            (
                header.read_uint(body.get(..8)?),
                8usize,
                20usize,
                12usize,
                8usize,
            )
        } else {
            (
                header.read_uint(body.get(..2)?),
                2usize,
                12usize,
                8usize,
                4usize,
            )
        };
        if entry_count > MAX_IFD_ENTRIES {
            return None;
        }
        let entry_bytes = body.get(count_len..count_len + entry_count as usize * entry_size)?;
        let mut entries = Vec::with_capacity(entry_count as usize);
        for entry_bytes in entry_bytes.chunks_exact(entry_size) {
            let count = if header.big {
                header.read_uint(&entry_bytes[4..12])
            } else {
                header.read_uint(&entry_bytes[4..8])
            };
            let mut value = [0u8; 8];
            value[..value_len].copy_from_slice(&entry_bytes[value_start..value_start + value_len]);
            entries.push(IfdEntry {
                tag: header.read_u16(&entry_bytes[0..2]),
                type_code: header.read_u16(&entry_bytes[2..4]),
                count,
                value,
            });
        }
        Some(Ifd {
            header,
            entries,
            data,
        })
    }

    /// 按标签号取第一项
    pub fn find(&self, tag: u16) -> Option<&IfdEntry> {
        self.entries.iter().find(|entry| entry.tag == tag)
    }

    /// 整数型标签的首个取值（BYTE / SHORT / LONG / LONG8 与带符号的对应类型）；其余类型或没有值时返回 None
    pub fn first_integer(&self, tag: u16) -> Option<u64> {
        self.find(tag)
            .and_then(|entry| self.integers(entry).first().copied())
    }

    /// 整数型标签的全部取值；不是整数型（有理数、浮点、ASCII……）或数据越界时返回空
    pub fn integers(&self, entry: &IfdEntry) -> Vec<u64> {
        let signed = matches!(
            entry.type_code,
            TYPE_SBYTE | TYPE_SSHORT | TYPE_SLONG | TYPE_SLONG8
        );
        let Some(type_size) = sample_size(entry.type_code) else {
            return Vec::new();
        };
        if !signed && !is_integer_type(entry.type_code) {
            return Vec::new();
        }
        let type_bits = u32::try_from(type_size * 8).unwrap_or(u32::MAX);
        let Some(total_len) = (entry.count as usize).checked_mul(type_size) else {
            return Vec::new();
        };
        let inline_len = if self.header.big { 8 } else { 4 };
        let data: &[u8] = if total_len <= inline_len {
            &entry.value[..total_len]
        } else {
            let offset_len = inline_len;
            let offset = self.header.read_uint(&entry.value[..offset_len]) as usize;
            let Some(data) = self.data.get(offset..offset.saturating_add(total_len)) else {
                return Vec::new();
            };
            data
        };
        data.chunks_exact(type_size)
            .map(|raw| {
                let value = self.header.read_uint(raw);
                if signed {
                    // 按类型的位宽符号扩展
                    let shift = 64 - type_bits;
                    (((value << shift) as i64) >> shift) as u64
                } else {
                    value
                }
            })
            .collect()
    }

    /// 标签的全部原始字节（内联的短值，或数据区里的一段）；类型不认识或数据越界时返回 None
    pub fn raw_bytes<'data>(&'data self, entry: &'data IfdEntry) -> Option<&'data [u8]> {
        let type_size = sample_size(entry.type_code)?;
        let total_len = usize::try_from(entry.count).ok()?.checked_mul(type_size)?;
        let inline_len = if self.header.big { 8 } else { 4 };
        if total_len <= inline_len {
            return entry.value.get(..total_len);
        }
        let offset_len = inline_len;
        let offset = usize::try_from(self.header.read_uint(&entry.value[..offset_len])).ok()?;
        self.data.get(offset..offset.checked_add(total_len)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 小端经典 TIFF：一项 SHORT（内联值在低 2 字节）、一项 LONG
    #[test]
    fn parses_classic_entries() {
        let mut bytes = b"II*\0\x08\x00\x00\x00".to_vec();
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&0x0112u16.to_le_bytes());
        bytes.extend_from_slice(&3u16.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&[6, 0, 0, 0]);
        bytes.extend_from_slice(&256u16.to_le_bytes());
        bytes.extend_from_slice(&4u16.to_le_bytes());
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&640u32.to_le_bytes());
        let header = TiffHeader::parse(&bytes).unwrap();
        assert_eq!(header.order, ByteOrder::Little);
        assert!(!header.big);
        let ifd = Ifd::parse(&bytes, header, header.first_ifd_offset as usize).unwrap();
        assert_eq!(ifd.first_integer(0x0112), Some(6));
        assert_eq!(ifd.first_integer(256), Some(640));
        assert_eq!(ifd.first_integer(999), None);
    }

    /// 大端 BigTIFF：项数与偏移都是 8 字节，值槽 8 字节
    #[test]
    fn parses_bigtiff_entries() {
        let mut bytes = b"MM\0+".to_vec();
        // 头 16 字节：偏移宽度（8）+ 2 字节保留 + 首张目录的 8 字节偏移
        bytes.extend_from_slice(&[0, 8, 0, 0]);
        bytes.extend_from_slice(&16u64.to_be_bytes());
        bytes.extend_from_slice(&1u64.to_be_bytes());
        bytes.extend_from_slice(&257u16.to_be_bytes());
        bytes.extend_from_slice(&4u16.to_be_bytes());
        bytes.extend_from_slice(&1u64.to_be_bytes());
        bytes.extend_from_slice(&480u32.to_be_bytes());
        bytes.extend_from_slice(&[0; 4]);
        let header = TiffHeader::parse(&bytes).unwrap();
        assert!(header.big);
        let ifd = Ifd::parse(&bytes, header, 16).unwrap();
        assert_eq!(ifd.first_integer(257), Some(480));
    }

    /// 值放不进值槽的标签（三个 SHORT）：数据跟在偏移后面
    #[test]
    fn reads_out_of_line_values() {
        let mut bytes = b"II*\0\x08\x00\x00\x00".to_vec();
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&258u16.to_le_bytes());
        bytes.extend_from_slice(&3u16.to_le_bytes());
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(&26u32.to_le_bytes());
        while bytes.len() < 26 {
            bytes.push(0);
        }
        bytes.extend_from_slice(&8u16.to_le_bytes());
        bytes.extend_from_slice(&8u16.to_le_bytes());
        bytes.extend_from_slice(&8u16.to_le_bytes());
        let header = TiffHeader::parse(&bytes).unwrap();
        let ifd = Ifd::parse(&bytes, header, 8).unwrap();
        let bits_per_sample = ifd.find(258).unwrap();
        assert_eq!(ifd.integers(bits_per_sample), vec![8, 8, 8]);
    }

    /// 坏头、被截断的目录、离谱的项数都解不出目录；越界的偏移取不到值
    #[test]
    fn rejects_malformed_input() {
        assert!(TiffHeader::parse(b"XX*\0\x08\x00\x00\x00").is_none());
        let header = TiffHeader::parse(b"II*\0\x08\x00\x00\x00").unwrap();
        // 目录只有项数、没有条目
        assert!(Ifd::parse(b"II*\0\x08\x00\x00\x00\x02\x00", header, 8).is_none());
        // 项数大得离谱
        let mut bogus = b"II*\0\x08\x00\x00\x00".to_vec();
        bogus.extend_from_slice(&0xFFFFu16.to_le_bytes());
        assert!(Ifd::parse(&bogus, header, 8).is_none());
        // 三个 SHORT 但偏移指向文件之外
        let mut dangling = b"II*\0\x08\x00\x00\x00\x01\x00".to_vec();
        dangling.extend_from_slice(&258u16.to_le_bytes());
        dangling.extend_from_slice(&3u16.to_le_bytes());
        dangling.extend_from_slice(&3u32.to_le_bytes());
        dangling.extend_from_slice(&0xFFFFu32.to_le_bytes());
        let ifd = Ifd::parse(&dangling, header, 8).unwrap();
        assert!(ifd.integers(ifd.find(258).unwrap()).is_empty());
    }
}
