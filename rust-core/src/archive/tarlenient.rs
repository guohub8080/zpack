//! tar 流的宽容适配层：夹在解压流与 `tar` crate 之间。
//!
//! `tar` crate 对头块比主流工具（GNU tar / bsdtar / Python / Go）严两处：
//!
//! - 数值字段全空（NUL 或空格）判「不是数字」——老工具给目录 / 符号链接写的头就是这样，
//!   别家都按 0 读；
//! - 校验和按带符号字符累加的老式头判「校验和不符」——古董工具把名字里的高位字节当负数加。
//!
//! 这一层按 512 字节块跟着流走，把两种头规整成标准形态：只改过路的这几个字节，不动归档。
//! 跟不了的结构（收尾零块、GNU 稀疏文件、字段读不出的头）原样透传，交给 `tar` crate 自己裁决；
//! 校验和对不上的头直接报错（改过的头后面读什么都不是它说的那个条目了）。
//! 流在条目数据 / 头块中间断掉时如实报截断，不让它看起来像读完了。

use std::io::{self, Read};

/// tar 块长（头与数据的最小对齐单位）
pub const BLOCK_BYTES: usize = 512;

/// 头块里尺寸字段的偏移与宽度
pub const SIZE_OFFSET: usize = 124;
pub const SIZE_WIDTH: usize = 12;

/// 头块里校验和字段的偏移与宽度
pub const CHECKSUM_OFFSET: usize = 148;
pub const CHECKSUM_WIDTH: usize = 8;

/// 头块里类型标志的偏移
pub const TYPE_FLAG_OFFSET: usize = 156;

/// 头块里 `tar` crate 与本引擎会读的数值字段：权限 / uid / gid / 尺寸 / 修改时间
/// （设备号不在此列：GNU tar 给普通文件写的本来就是空的）
const NUMERIC_FIELDS: [(usize, usize); 5] = [
    (100, 8),
    (108, 8),
    (116, 8),
    (SIZE_OFFSET, SIZE_WIDTH),
    (136, 12),
];

/// GNU 稀疏文件的类型标志（`S`）：数据区由稀疏表决定，这里跟不了
const GNU_SPARSE_TYPE_FLAG: u8 = b'S';

/// 512 字节头块的校验和：头块里除了校验和字段以外的字节求和，字段本身按 8 个空格算
fn unsigned_checksum(block: &[u8; BLOCK_BYTES]) -> u64 {
    block[..CHECKSUM_OFFSET]
        .iter()
        .chain(&block[CHECKSUM_OFFSET + CHECKSUM_WIDTH..])
        .fold(8 * 32, |running_sum, &block_byte| {
            running_sum + u64::from(block_byte)
        })
}

/// 带符号校验和：字节按有符号数累加（古董工具的写法）
fn signed_checksum(block: &[u8; BLOCK_BYTES]) -> i64 {
    block[..CHECKSUM_OFFSET]
        .iter()
        .chain(&block[CHECKSUM_OFFSET + CHECKSUM_WIDTH..])
        .fold(8 * 32, |running_sum, &block_byte| {
            running_sum + i64::from(i8::from_ne_bytes([block_byte]))
        })
}

/// 头块是不是一个完整的 512 字节 tar 头：存的校验和与算出来的对得上（无符号 / 带符号任一）。
/// v7 tar 没有魔数，`file` / libmagic 也是靠这一条认的
pub fn is_tar_header_block(block: &[u8]) -> bool {
    <&[u8; BLOCK_BYTES]>::try_from(block)
        .ok()
        .is_some_and(|full_block| {
            parse_numeric_field(&full_block[CHECKSUM_OFFSET..CHECKSUM_OFFSET + CHECKSUM_WIDTH])
                .is_some_and(|stored_checksum| checksum_matches(full_block, stored_checksum))
        })
}

/// 存的校验和与算出来的对得上：无符号（标准写法）或带符号（古董写法）任一
fn checksum_matches(block: &[u8; BLOCK_BYTES], stored_checksum: u64) -> bool {
    let signed_sum = signed_checksum(block);
    unsigned_checksum(block) == stored_checksum
        || i64::try_from(stored_checksum).is_ok_and(|signed_stored| signed_stored == signed_sum)
}

/// 头里的数值字段：八进制（NUL / 空格结尾，前后空白随意，全空算 0）或 base-256（首字节最高位为 1）
fn parse_numeric_field(field: &[u8]) -> Option<u64> {
    if field
        .first()
        .is_some_and(|&first_byte| first_byte & 0x80 != 0)
    {
        // base-256：首字节去掉标志位后整段按大端读
        return field
            .iter()
            .enumerate()
            .try_fold(0u64, |field_value, (byte_idx, &field_byte)| {
                let value_byte = if byte_idx == 0 {
                    field_byte & 0x7f
                } else {
                    field_byte
                };
                field_value
                    .checked_mul(256)
                    .and_then(|shifted| shifted.checked_add(u64::from(value_byte)))
            });
    }
    let digits_end = field
        .iter()
        .position(|&field_byte| field_byte == 0)
        .unwrap_or(field.len());
    let digits = std::str::from_utf8(&field[..digits_end])
        .ok()?
        .trim_matches([' ', '\t']);
    if digits.is_empty() {
        return Some(0);
    }
    u64::from_str_radix(digits, 8).ok()
}

/// tar 流在条目数据 / 头块中间断掉（没读完就到了尾）
pub const TAR_TRUNCATED_TEXT: &str = "tar 流被截断（条目数据不完整）";

/// 头块的校验和对不上，或校验和字段本身读不出
pub const TAR_HEADER_CHECKSUM_TEXT: &str = "tar 头校验和不符（归档损坏）";

/// 把头块规整成 `tar` crate 认的标准形态，返回这个条目在流里占的数据字节数（已按块对齐）。
/// 调用前校验和已经验过
fn normalize_header_block(block: &mut [u8; BLOCK_BYTES]) -> Option<u64> {
    let data_bytes = parse_numeric_field(&block[SIZE_OFFSET..SIZE_OFFSET + SIZE_WIDTH])?;

    let mut normalized = *block;
    for &(field_offset, field_width) in &NUMERIC_FIELDS {
        let field = &mut normalized[field_offset..field_offset + field_width];
        let is_blank = field
            .iter()
            .all(|&field_byte| field_byte == 0 || field_byte == b' ');
        if is_blank {
            // 全空按 0：写成 NUL 结尾的八进制 0
            field[..field_width - 1].fill(b'0');
            field[field_width - 1] = 0;
        }
    }
    // 带符号校验和、或改过字段：重写成无符号校验和
    let checksum_text = format!("{:06o}", unsigned_checksum(&normalized));
    normalized[CHECKSUM_OFFSET..CHECKSUM_OFFSET + 6].copy_from_slice(checksum_text.as_bytes());
    normalized[CHECKSUM_OFFSET + 6] = 0;
    normalized[CHECKSUM_OFFSET + 7] = b' ';
    *block = normalized;
    data_bytes
        .checked_add(BLOCK_BYTES as u64 - 1)
        .map(|padded_size| padded_size & !(BLOCK_BYTES as u64 - 1))
}

/// 头块边界上的裁决
#[derive(Clone, Copy, PartialEq, Eq)]
enum HeaderVerdict {
    /// 常规条目头：头块已规整，`data_bytes` 是数据区的字节数（已按块对齐）
    Entry(u64),
    /// 这一层不再解析、只透传（收尾零块 / GNU 稀疏头 / 字段读不出的头）
    Passthrough,
}

/// 裁决流上遇到的一个头块。校验和对不上直接报错——数据被改过的头不能往下读
fn judge_header_block(block: &mut [u8; BLOCK_BYTES]) -> Result<HeaderVerdict, io::Error> {
    // 全零块 = 归档收尾（可能连着好几个），交给 `tar` crate 认
    if block.iter().all(|&block_byte| block_byte == 0) {
        return Ok(HeaderVerdict::Passthrough);
    }
    let Some(stored_checksum) =
        parse_numeric_field(&block[CHECKSUM_OFFSET..CHECKSUM_OFFSET + CHECKSUM_WIDTH])
    else {
        return Err(header_checksum_error());
    };
    if !checksum_matches(block, stored_checksum) {
        return Err(header_checksum_error());
    }
    // GNU 稀疏文件的数据区由稀疏表决定，这里跟不了
    if block[TYPE_FLAG_OFFSET] == GNU_SPARSE_TYPE_FLAG {
        return Ok(HeaderVerdict::Passthrough);
    }
    match normalize_header_block(block) {
        Some(data_bytes) => Ok(HeaderVerdict::Entry(data_bytes)),
        // 尺寸字段读不出：原样放过去，`tar` crate 会报出这个坏字段
        None => Ok(HeaderVerdict::Passthrough),
    }
}

/// 流被截断（条目数据 / 头块没读全就到了尾）
fn truncated_stream_error() -> io::Error {
    stream_failure(io::ErrorKind::UnexpectedEof, TAR_TRUNCATED_TEXT)
}

fn header_checksum_error() -> io::Error {
    stream_failure(io::ErrorKind::InvalidData, TAR_HEADER_CHECKSUM_TEXT)
}

/// 适配层自己的报错：文案已是中文要点，包成下游认得的 [`StreamFailure`]
fn stream_failure(error_kind: io::ErrorKind, text: &str) -> io::Error {
    io::Error::new(
        error_kind,
        super::stream::StreamFailure {
            text: text.to_string(),
        },
    )
}

/// 宽容适配层：见模块文档
pub struct LenientTarStream<R: Read> {
    inner: R,
    /// 当前条目的数据区还没放过的字节数（> 0 = 正在放数据）
    data_bytes_left: u64,
    /// 待放的头块与已放走的字节数
    pending_block: Box<[u8; BLOCK_BYTES]>,
    pending_served: usize,
    /// 跟踪失败后（块不认）不再解析，只透传
    passthrough_only: bool,
    /// 报过错之后记住（类别, 文案）：之后的读请求一律重复同一个错（流的位置已经说不清了）
    sticky_error: Option<(io::ErrorKind, String)>,
}

impl<R: Read> LenientTarStream<R> {
    pub fn new(inner: R) -> Self {
        LenientTarStream {
            inner,
            data_bytes_left: 0,
            pending_block: Box::new([0; BLOCK_BYTES]),
            pending_served: BLOCK_BYTES,
            passthrough_only: false,
            sticky_error: None,
        }
    }

    /// 记住这个错并原样返回：之后的读请求都重复它
    fn stick(&mut self, stream_err: io::Error) -> io::Error {
        let error_kind = stream_err.kind();
        let failure_text = stream_err.to_string();
        self.sticky_error = Some((error_kind, failure_text));
        stream_err
    }

    /// 从待放的头块里拷一段给调用方
    fn serve_pending_block(&mut self, buf: &mut [u8]) -> usize {
        let copy_len = buf.len().min(BLOCK_BYTES - self.pending_served);
        buf[..copy_len].copy_from_slice(
            &self.pending_block[self.pending_served..self.pending_served + copy_len],
        );
        self.pending_served += copy_len;
        copy_len
    }
}

impl<R: Read> Read for LenientTarStream<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if let Some((error_kind, failure_text)) = &self.sticky_error {
            return Err(stream_failure(*error_kind, failure_text));
        }
        if self.pending_served < BLOCK_BYTES {
            return Ok(self.serve_pending_block(buf));
        }
        if self.passthrough_only {
            return self.inner.read(buf);
        }
        if self.data_bytes_left > 0 {
            // 只放到数据区边界为止，下一字节一定是下一个头块
            let limit =
                usize::try_from(self.data_bytes_left.min(buf.len() as u64)).unwrap_or(buf.len());
            let read_len = self.inner.read(&mut buf[..limit])?;
            if read_len == 0 {
                return Err(self.stick(truncated_stream_error()));
            }
            self.data_bytes_left -= read_len as u64;
            return Ok(read_len);
        }

        // 头块边界：整块读进来
        let mut block = Box::new([0u8; BLOCK_BYTES]);
        let mut filled = 0;
        while filled < BLOCK_BYTES {
            match self.inner.read(&mut block[filled..]) {
                Ok(0) => break,
                Ok(read_len) => filled += read_len,
                Err(read_err) if read_err.kind() == io::ErrorKind::Interrupted => continue,
                Err(read_err) => return Err(read_err),
            }
        }
        if filled == 0 {
            return Ok(0); // 干净的流尾（没有收尾零块的归档也到这里结束）
        }
        if filled < BLOCK_BYTES {
            return Err(self.stick(truncated_stream_error()));
        }
        let verdict = match judge_header_block(&mut block) {
            Ok(verdict) => verdict,
            Err(header_err) => return Err(self.stick(header_err)),
        };
        match verdict {
            HeaderVerdict::Entry(data_bytes) => self.data_bytes_left = data_bytes,
            HeaderVerdict::Passthrough => self.passthrough_only = true,
        }
        self.pending_block = block;
        self.pending_served = 0;
        Ok(self.serve_pending_block(buf))
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;

    use super::*;
    use crate::archive::tarfixture::{self, BuildOptions, NO_MAGIC};

    /// 读空整条流（边读边验证它不变样）
    fn drain(mut stream: impl Read) -> io::Result<Vec<u8>> {
        let mut collected = Vec::new();
        stream.read_to_end(&mut collected)?;
        Ok(collected)
    }

    fn listed_names(archive_bytes: &[u8]) -> Vec<String> {
        let stream = LenientTarStream::new(archive_bytes);
        let mut archive = tar::Archive::new(stream);
        archive
            .entries()
            .expect("开 tar")
            .map(|next_entry| {
                let entry = next_entry.expect("读条目");
                String::from_utf8_lossy(&entry.path_bytes()).into_owned()
            })
            .collect()
    }

    /// 开一条过适配层的 tar 流，逐条读出 (名字, 类型字节, 内容)
    fn read_entries(archive_bytes: &[u8]) -> Vec<(String, u8, Vec<u8>)> {
        let stream = LenientTarStream::new(archive_bytes);
        let mut archive = tar::Archive::new(stream);
        archive
            .entries()
            .expect("开 tar")
            .map(|next_entry| {
                let mut entry = next_entry.expect("读条目");
                let mut data = Vec::new();
                entry.read_to_end(&mut data).expect("读数据");
                let entry_type = entry.header().entry_type().as_byte();
                (
                    String::from_utf8_lossy(&entry.path_bytes()).into_owned(),
                    entry_type,
                    data,
                )
            })
            .collect()
    }

    /// 全空数值字段（NUL 与空格两种写法）：按 0 读出来，类型 / 链接目标 / 数据都不变
    #[test]
    fn blank_numeric_fields_are_zeroed() {
        let blank_dir = |name: &str, blank_fill: u8| tarfixture::RawEntry {
            blank_fields: vec![(SIZE_OFFSET, SIZE_WIDTH, blank_fill), (100, 8, blank_fill)],
            ..tarfixture::dir(name)
        };
        let mut link_entry = tarfixture::symlink("root/link", "a.txt");
        link_entry.blank_fields = vec![(SIZE_OFFSET, SIZE_WIDTH, b' ')];
        let mut file_entry = tarfixture::file("root/a.txt", b"payload");
        file_entry.blank_fields = vec![(100, 8, b' ')];
        let entries = read_entries(&tarfixture::build_tar(
            &[
                blank_dir("one/", 0),
                blank_dir("two/", b' '),
                link_entry,
                file_entry,
            ],
            BuildOptions::default(),
        ));
        assert_eq!(
            entries,
            vec![
                ("one/".to_string(), tarfixture::TYPE_DIRECTORY, Vec::new()),
                ("two/".to_string(), tarfixture::TYPE_DIRECTORY, Vec::new()),
                (
                    "root/link".to_string(),
                    tarfixture::TYPE_SYMLINK,
                    Vec::new()
                ),
                (
                    "root/a.txt".to_string(),
                    tarfixture::TYPE_FILE,
                    b"payload".to_vec()
                ),
            ]
        );
    }

    /// 带符号校验和的头：放行后条目照常读出
    #[test]
    fn signed_checksum_is_accepted() {
        let archive_bytes = tarfixture::build_tar(
            &[tarfixture::file("root/a.txt", b"hello signed world")],
            BuildOptions {
                signed_checksum: true,
                ..BuildOptions::default()
            },
        );
        assert_eq!(listed_names(&archive_bytes), vec!["root/a.txt".to_string()]);
    }

    /// 标准归档原样过流；校验和对不上的头不替它圆场，直接报错（之后重复同一个错）
    #[test]
    fn standard_archives_pass_through_unchanged() {
        let archive_bytes = tarfixture::build_tar(
            &[
                tarfixture::dir("root/"),
                tarfixture::file("root/a.txt", b"hello world"),
                tarfixture::symlink("root/link", "a.txt"),
            ],
            BuildOptions::default(),
        );
        let mut chunked = LenientTarStream::new(&archive_bytes[..]);
        let mut seen = Vec::new();
        let mut chunk = [0u8; 7]; // 奇数长度的缓冲：验证块边界不串
        loop {
            let read_len = chunked.read(&mut chunk).unwrap();
            if read_len == 0 {
                break;
            }
            seen.extend_from_slice(&chunk[..read_len]);
        }
        assert_eq!(seen, archive_bytes);

        let mut corrupted = archive_bytes.clone();
        corrupted[0] = b'R'; // 改了名字却不重算校验和
        let mut stream = LenientTarStream::new(&corrupted[..]);
        let read_err = stream.read(&mut chunk).expect_err("校验和不符该报错");
        assert_eq!(read_err.to_string(), TAR_HEADER_CHECKSUM_TEXT);
        assert_eq!(read_err.kind(), io::ErrorKind::InvalidData);
        // 报过错之后再读：还是同一个错
        let replayed = stream.read(&mut chunk).expect_err("报错后不该继续");
        assert_eq!(replayed.to_string(), TAR_HEADER_CHECKSUM_TEXT);
    }

    /// 第二个头坏了（第一个条目照常读出）；校验和字段本身被改成垃圾也算校验和不符
    #[test]
    fn corrupt_later_header_is_reported() {
        let archive_bytes = tarfixture::build_tar(
            &[
                tarfixture::file("root/a.txt", b"first"),
                tarfixture::file("root/b.txt", b"second"),
            ],
            BuildOptions::default(),
        );
        assert_eq!(
            listed_names(&archive_bytes),
            vec!["root/a.txt".to_string(), "root/b.txt".to_string()]
        );

        let second_header = 2 * BLOCK_BYTES;
        let mut flipped = archive_bytes.clone();
        flipped[second_header + 10] ^= 0x01;
        let mut archive = tar::Archive::new(LenientTarStream::new(&flipped[..]));
        let mut entries = archive.entries().expect("开 tar");
        entries.next().expect("第一条读得出").expect("第一条完好");
        let read_err = entries.next().expect("第二条在").err().expect("坏头该报错");
        assert_eq!(read_err.to_string(), TAR_HEADER_CHECKSUM_TEXT);

        let mut garbage_checksum = archive_bytes.clone();
        garbage_checksum[second_header + CHECKSUM_OFFSET..second_header + CHECKSUM_OFFSET + 8]
            .copy_from_slice(b"\xff\xfe\xfd\xfc\xfb\xfa\xf9\xf8");
        let mut archive = tar::Archive::new(LenientTarStream::new(&garbage_checksum[..]));
        let read_err = archive
            .entries()
            .expect("开 tar")
            .nth(1)
            .expect("第二条在")
            .err()
            .expect("校验和字段读不出该报错");
        assert_eq!(read_err.to_string(), TAR_HEADER_CHECKSUM_TEXT);
    }

    /// 没有 ustar 魔数的 v7 归档：靠校验和认头
    #[test]
    fn v7_archive_without_magic() {
        let archive_bytes = tarfixture::build_tar(
            &[tarfixture::file("root/a.txt", b"v7 payload")],
            BuildOptions {
                magic: NO_MAGIC,
                end_blocks: 0,
                ..BuildOptions::default()
            },
        );
        assert!(is_tar_header_block(&archive_bytes[..BLOCK_BYTES]));
        assert!(!is_tar_header_block(&[0u8; BLOCK_BYTES]));
        assert!(!is_tar_header_block(
            b"definitely not a tar header at all, far too short"
        ));
    }

    /// 流在条目数据中间断掉：读到截断点报错，不装作读完了
    #[test]
    fn truncated_data_is_an_error() {
        let archive_bytes = tarfixture::build_tar(
            &[tarfixture::file(
                "root/big.bin",
                &vec![7u8; 3 * BLOCK_BYTES],
            )],
            BuildOptions::default(),
        );
        let truncated = &archive_bytes[..BLOCK_BYTES + BLOCK_BYTES + 5];
        let read_err = drain(LenientTarStream::new(truncated)).expect_err("截断该报错");
        assert_eq!(read_err.to_string(), TAR_TRUNCATED_TEXT);
        assert_eq!(read_err.kind(), io::ErrorKind::UnexpectedEof);
        // 头块本身没读全：同样是截断（第一个条目数据完整，第二个头只有 300 字节）
        let two_entries = tarfixture::build_tar(
            &[
                tarfixture::file("root/a.txt", b"first"),
                tarfixture::file("root/b.txt", b"second"),
            ],
            BuildOptions::default(),
        );
        let partial_header = &two_entries[..BLOCK_BYTES + BLOCK_BYTES + 300];
        assert_eq!(
            drain(LenientTarStream::new(partial_header))
                .expect_err("半个头块该报错")
                .to_string(),
            TAR_TRUNCATED_TEXT
        );
        // 收尾块一个都没有、但数据完整的归档照常读完
        let no_tail = &archive_bytes[..archive_bytes.len() - 2 * BLOCK_BYTES];
        assert!(drain(LenientTarStream::new(no_tail)).is_ok());
    }

    /// 收尾零块原样透传（`tar` crate 在这里收工）：一个收尾块、两个收尾块都读得到头
    #[test]
    fn end_blocks_pass_through() {
        for end_blocks in [1, 2, 3] {
            let archive_bytes = tarfixture::build_tar(
                &[tarfixture::file("root/a.txt", b"payload")],
                BuildOptions {
                    end_blocks,
                    ..BuildOptions::default()
                },
            );
            assert_eq!(
                listed_names(&archive_bytes),
                vec!["root/a.txt".to_string()],
                "{end_blocks} 个收尾块"
            );
        }
    }

    /// base-256 尺寸的条目：数据区边界照样跟得住（后面的条目不被错位）
    #[test]
    fn base256_size_is_followed() {
        const SECOND_PAYLOAD: &[u8] = b"second entry";
        let mut archive_bytes = tarfixture::build_tar(
            &[
                tarfixture::file("root/a.txt", b"first"),
                tarfixture::file("root/b.txt", SECOND_PAYLOAD),
                tarfixture::file("root/c.txt", b"third"),
            ],
            BuildOptions::default(),
        );
        // 第二个头的尺寸改成 base-256 写法（值不变），重算校验和
        let second_header = 2 * BLOCK_BYTES;
        let size_field = &mut archive_bytes
            [second_header + SIZE_OFFSET..second_header + SIZE_OFFSET + SIZE_WIDTH];
        size_field.fill(0);
        size_field[0] = 0x80;
        size_field[SIZE_WIDTH - 1] = SECOND_PAYLOAD.len() as u8;
        tarfixture::refresh_checksum(
            (&mut archive_bytes[second_header..second_header + BLOCK_BYTES])
                .try_into()
                .unwrap(),
        );
        assert_eq!(
            read_entries(&archive_bytes)
                .into_iter()
                .map(|(name, _entry_type, data)| (name, data))
                .collect::<Vec<_>>(),
            vec![
                ("root/a.txt".to_string(), b"first".to_vec()),
                ("root/b.txt".to_string(), SECOND_PAYLOAD.to_vec()),
                ("root/c.txt".to_string(), b"third".to_vec()),
            ]
        );
    }

    #[test]
    fn numeric_field_forms() {
        let octal = |text: &str| parse_numeric_field(text.as_bytes());
        assert_eq!(octal("0000644\0"), Some(0o644));
        assert_eq!(octal("    644 "), Some(0o644));
        assert_eq!(octal("000000000000"), Some(0));
        assert_eq!(octal("  \0\0\0\0\0"), Some(0));
        assert_eq!(octal("0000999\0"), None);
        let mut big = [0u8; 12];
        big[0] = 0x80;
        big[11] = 5;
        assert_eq!(parse_numeric_field(&big), Some(5));
    }
}
