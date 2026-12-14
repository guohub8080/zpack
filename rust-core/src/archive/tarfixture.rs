//! 测试夹具：手工拼 tar 头块。`tar` crate 的写入器拒收 `..` 路径，也不写老式的空白数值字段 /
//! 带符号校验和——这些头只能自己拼。

pub use super::tarlenient::{
    BLOCK_BYTES, CHECKSUM_OFFSET, CHECKSUM_WIDTH, SIZE_OFFSET, SIZE_WIDTH, TYPE_FLAG_OFFSET,
};

/// 头块里链接目标的偏移
const LINK_NAME_OFFSET: usize = 157;

/// 头块里魔数的偏移
const MAGIC_OFFSET: usize = 257;

/// 头块里主 / 次设备号的偏移
const DEV_MAJOR_OFFSET: usize = 329;
const DEV_MINOR_OFFSET: usize = 337;

/// GNU tar 的魔数（`ustar  \0`）
pub const GNU_MAGIC: [u8; 8] = *b"ustar  \0";

/// 没有魔数（原始 Seventh Edition tar）
pub const NO_MAGIC: [u8; 8] = [0; 8];

/// 普通文件
pub const TYPE_FILE: u8 = b'0';

/// 硬链接
pub const TYPE_HARDLINK: u8 = b'1';

/// 符号链接
pub const TYPE_SYMLINK: u8 = b'2';

/// 字符设备
pub const TYPE_CHAR_DEVICE: u8 = b'3';

/// 目录
pub const TYPE_DIRECTORY: u8 = b'5';

/// 管道
pub const TYPE_FIFO: u8 = b'6';

/// PAX 扩展头（`path` / `linkpath` 等记录）
pub const TYPE_PAX_EXTENDED: u8 = b'x';

/// GNU 长名 / 长链接目标
pub const TYPE_GNU_LONG_NAME: u8 = b'L';
pub const TYPE_GNU_LONG_LINK: u8 = b'K';

/// 一个手工拼的 tar 条目
#[derive(Clone)]
pub struct RawEntry {
    pub name: Vec<u8>,
    pub data: Vec<u8>,
    pub typeflag: u8,
    pub link_name: Vec<u8>,
    pub mode: u32,
    /// 写成全空的数值字段：`(偏移, 宽度, 填充字节)`
    pub blank_fields: Vec<(usize, usize, u8)>,
    /// PAX 扩展头里的 `path` 记录：非 ASCII 名 / 超长名走这里，头块里只留占位名
    pub pax_path: Option<Vec<u8>>,
    /// PAX 扩展头里的 `linkpath` 记录
    pub pax_link_path: Option<Vec<u8>>,
    /// GNU 长名条目（`L`）：头块里只留截断的名字
    pub gnu_long_name: Option<Vec<u8>>,
    /// GNU 长链接目标条目（`K`）
    pub gnu_long_link: Option<Vec<u8>>,
}

/// 普通文件（权限 0644）
pub fn file(name: &str, data: &[u8]) -> RawEntry {
    RawEntry {
        name: name.as_bytes().to_vec(),
        data: data.to_vec(),
        typeflag: TYPE_FILE,
        link_name: Vec::new(),
        mode: 0o644,
        blank_fields: Vec::new(),
        pax_path: None,
        pax_link_path: None,
        gnu_long_name: None,
        gnu_long_link: None,
    }
}

/// 目录
pub fn dir(name: &str) -> RawEntry {
    RawEntry {
        typeflag: TYPE_DIRECTORY,
        mode: 0o755,
        ..file(name, b"")
    }
}

/// 符号链接
pub fn symlink(name: &str, target: &str) -> RawEntry {
    RawEntry {
        typeflag: TYPE_SYMLINK,
        link_name: target.as_bytes().to_vec(),
        mode: 0o777,
        ..file(name, b"")
    }
}

/// 硬链接（指向归档内的另一个成员）
pub fn hardlink(name: &str, target: &str) -> RawEntry {
    RawEntry {
        typeflag: TYPE_HARDLINK,
        link_name: target.as_bytes().to_vec(),
        ..file(name, b"")
    }
}

/// 设备 / 管道等特殊条目
pub fn special(name: &str, typeflag: u8) -> RawEntry {
    RawEntry {
        typeflag,
        ..file(name, b"")
    }
}

/// 拼包选项
#[derive(Clone, Copy)]
pub struct BuildOptions {
    /// 校验和按带符号字符累加（古董工具的写法）
    pub signed_checksum: bool,
    /// 魔数位置的 8 个字节
    pub magic: [u8; 8],
    /// 流尾的全零收尾块个数
    pub end_blocks: usize,
}

impl Default for BuildOptions {
    fn default() -> Self {
        BuildOptions {
            signed_checksum: false,
            magic: GNU_MAGIC,
            end_blocks: 2,
        }
    }
}

/// 按 GNU 风格写一个数值字段：前导 0 的八进制，NUL 结尾
fn write_octal(field: &mut [u8], value: u64) {
    let digits_len = field.len() - 1;
    let octal_text = format!("{value:0digits_len$o}");
    field[..digits_len].copy_from_slice(octal_text.as_bytes());
    field[digits_len] = 0;
}

/// 重算并写回一个头块的无符号校验和
pub fn refresh_checksum(block: &mut [u8; BLOCK_BYTES]) {
    let checksum: u64 = block[..CHECKSUM_OFFSET]
        .iter()
        .chain(&block[CHECKSUM_OFFSET + CHECKSUM_WIDTH..])
        .fold(8 * 32, |running_sum, &block_byte| {
            running_sum + u64::from(block_byte)
        });
    let checksum_text = format!("{checksum:06o}");
    block[CHECKSUM_OFFSET..CHECKSUM_OFFSET + 6].copy_from_slice(checksum_text.as_bytes());
    block[CHECKSUM_OFFSET + 6] = 0;
    block[CHECKSUM_OFFSET + 7] = b' ';
}

/// 一条 PAX 记录：`<长度> <键>=<值>\n`，长度把长度数字本身也算进去
fn pax_record(key: &str, value: &[u8]) -> Vec<u8> {
    // 长度数字之后还有一个空格，也算在长度里
    let body_len = key.len() + value.len() + 3;
    let mut length_digits = body_len.to_string().len();
    while (body_len + length_digits).to_string().len() > length_digits {
        length_digits += 1;
    }
    let mut record = format!("{} {}=", body_len + length_digits, key).into_bytes();
    record.extend_from_slice(value);
    record.push(b'\n');
    record
}

/// 写一个条目：头块 + 数据（按块补零）
fn push_entry(archive_bytes: &mut Vec<u8>, entry: &RawEntry, options: &BuildOptions) {
    let mut block = [0u8; BLOCK_BYTES];
    block[..entry.name.len()].copy_from_slice(&entry.name);
    write_octal(&mut block[100..108], u64::from(entry.mode));
    write_octal(&mut block[108..116], 0);
    write_octal(&mut block[116..124], 0);
    write_octal(
        &mut block[SIZE_OFFSET..SIZE_OFFSET + SIZE_WIDTH],
        entry.data.len() as u64,
    );
    write_octal(&mut block[136..148], 0);
    block[CHECKSUM_OFFSET..CHECKSUM_OFFSET + CHECKSUM_WIDTH].fill(b' ');
    block[TYPE_FLAG_OFFSET] = entry.typeflag;
    block[LINK_NAME_OFFSET..LINK_NAME_OFFSET + entry.link_name.len()]
        .copy_from_slice(&entry.link_name);
    block[MAGIC_OFFSET..MAGIC_OFFSET + options.magic.len()].copy_from_slice(&options.magic);
    if entry.typeflag == TYPE_CHAR_DEVICE {
        write_octal(&mut block[DEV_MAJOR_OFFSET..DEV_MAJOR_OFFSET + 8], 1);
        write_octal(&mut block[DEV_MINOR_OFFSET..DEV_MINOR_OFFSET + 8], 3);
    }
    for &(field_offset, field_width, blank_fill) in &entry.blank_fields {
        block[field_offset..field_offset + field_width].fill(blank_fill);
    }
    if options.signed_checksum {
        let signed_sum = block[..CHECKSUM_OFFSET]
            .iter()
            .chain(&block[CHECKSUM_OFFSET + CHECKSUM_WIDTH..])
            .fold(8 * 32, |running_sum, &block_byte| {
                running_sum + i32::from(i8::from_ne_bytes([block_byte]))
            });
        let checksum_text = format!("{signed_sum:06o}");
        block[CHECKSUM_OFFSET..CHECKSUM_OFFSET + 6].copy_from_slice(checksum_text.as_bytes());
        block[CHECKSUM_OFFSET + 6] = 0;
        block[CHECKSUM_OFFSET + 7] = b' ';
    } else {
        refresh_checksum(&mut block);
    }
    archive_bytes.extend_from_slice(&block);
    archive_bytes.extend_from_slice(&entry.data);
    let padding = (BLOCK_BYTES - entry.data.len() % BLOCK_BYTES) % BLOCK_BYTES;
    archive_bytes.extend(std::iter::repeat_n(0u8, padding));
}

/// 写一个「元数据条目」：固定名字的头 + 一块数据（PAX / GNU 长名都是这个形态）
fn push_meta_entry(
    archive_bytes: &mut Vec<u8>,
    typeflag: u8,
    placeholder_name: &[u8],
    data: &[u8],
) {
    let meta_entry = RawEntry {
        name: placeholder_name.to_vec(),
        typeflag,
        ..file("", data)
    };
    push_entry(archive_bytes, &meta_entry, &BuildOptions::default());
}

/// 拼一个 tar：逐条写头块 + 数据（按块补零），流尾按选项补收尾块。
/// 名字 / 链接目标另有元数据条目时（PAX 记录、GNU 长名），照真实工具的顺序先写元数据再写本体
pub fn build_tar(entries: &[RawEntry], options: BuildOptions) -> Vec<u8> {
    let mut archive_bytes = Vec::new();
    for entry in entries {
        if let Some(pax_path) = &entry.pax_path {
            let mut records = pax_record("path", pax_path);
            if let Some(pax_link) = &entry.pax_link_path {
                records.extend(pax_record("linkpath", pax_link));
            }
            push_meta_entry(
                &mut archive_bytes,
                TYPE_PAX_EXTENDED,
                b"PaxHeaders.0/placeholder",
                &records,
            );
        }
        if let Some(long_name) = &entry.gnu_long_name {
            let mut data = long_name.clone();
            data.push(0);
            push_meta_entry(
                &mut archive_bytes,
                TYPE_GNU_LONG_NAME,
                b"././@LongLink",
                &data,
            );
        }
        if let Some(long_link) = &entry.gnu_long_link {
            let mut data = long_link.clone();
            data.push(0);
            push_meta_entry(
                &mut archive_bytes,
                TYPE_GNU_LONG_LINK,
                b"././@LongLink",
                &data,
            );
        }
        push_entry(&mut archive_bytes, entry, &options);
    }
    archive_bytes.extend(std::iter::repeat_n(0u8, BLOCK_BYTES * options.end_blocks));
    archive_bytes
}
