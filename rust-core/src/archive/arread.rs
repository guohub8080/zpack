//! ar 读取：Unix 归档（`.a` / `.ar`，Debian 的 `.deb` 也是它）——GNU 与 BSD 两系命名在这里解析。
//! 没有可用的 Rust 库（`ar` 0.9 把 GNU 的长名表 `//` 当成文件列出来、非 ASCII 的长名丢失），
//! 格式本身简单：全局魔数 + 一串 60 字节的成员头，数据紧随其后、按偶数对齐——自写。
//!
//! - **GNU 系**：短名以 `/` 结尾（老工具补空格）；`//`（或 `/ARFILENAMES/`）是长名表，成员名 `/N`
//!   是表内偏移；`/` 是符号表、`/SYM64/` 是 64 位符号表。
//! - **BSD 系**：`#1/N`，名字是数据区的前 N 字节（NUL 补齐）；`__.SYMDEF` 一族是符号表。
//! - 符号表与长名表不是文件内容，跳过。
//!
//! 这是 `core/ar.go` 的移植，比 Go 多做对的：BSD 的符号表不当文件解出；BSD 名字尾部的空格与斜杠
//! 照留（Go 一律削掉）；成员数据伸出归档尾时报不完整（Go 照解出短文件）；`list / test / info` 支持。

use std::fmt::Display;
use std::io::{self, Read};
use std::sync::Arc;

use super::common::LogSink;
use super::container::{
    ContainerEntry, ContainerEntryKind, EntryOpener, NameRegistry, decode_container_entry_name,
    extract_container_entries,
};
use super::format::Format;
use super::source::{ArchiveSource, RangesReader, read_exact_at};
use super::stream::describe_stream_error;
use super::{
    ArchiveEntry, ArchiveListing, EngineError, ExtractOptions, ExtractStats, Logger, TestReport,
};
use crate::contract::gostr::GoStr;

/// 全局魔数
const AR_MAGIC: &[u8; 8] = b"!<arch>\n";

/// 成员头的字节数
const HEADER_BYTES: u64 = 60;

/// 成员头里名字 / 权限 / 尺寸字段的位置与长度
const NAME_BYTES: usize = 16;
const MODE_OFFSET: usize = 40;
const MODE_BYTES: usize = 8;
const SIZE_OFFSET: usize = 48;
const SIZE_BYTES: usize = 10;

/// 成员头的结束标记及其位置
const END_MARKER_OFFSET: usize = 58;
const END_MARKER: &[u8; 2] = b"`\n";

/// BSD 名字前缀的标记（`#1/N`）
const BSD_NAME_PREFIX: &[u8] = b"#1/";

/// BSD 符号表的名字前缀（`__.SYMDEF`、`__.SYMDEF SORTED`、`__.SYMDEF_64`…）
const BSD_SYMBOL_TABLE_PREFIX: &[u8] = b"__.SYMDEF";

/// 权限位掩码（setuid 一类的位不带进落盘权限）
const PERMISSION_MASK: u64 = 0o777;

/// 解压并行度上限
const EXTRACT_MAX_WORKERS: usize = 32;

/// 归档不完整的文案
const TRUNCATED_DETAIL: &str = "ar 归档不完整（文件被截断）";

/// `core/ar.go` 的错误前缀：「无法读取 ar 归档: <细节>」
fn ar_error(detail: impl Display) -> EngineError {
    EngineError::Message(format!("无法读取 ar 归档: {detail}"))
}

/// 读源出错 → 「无法读取 ar 归档: <要点>」（读到源尾按不完整说，其余按系统错误）
fn read_failure(io_err: &io::Error) -> EngineError {
    if io_err.kind() == io::ErrorKind::UnexpectedEof {
        return ar_error(TRUNCATED_DETAIL);
    }
    ar_error(describe_stream_error(io_err))
}

/// 头里的数值字段（十进制 / 八进制）：两头的空白不算；空字段或夹着别的字符返回 `None`
fn parse_number(field: &[u8], radix: u32) -> Option<u64> {
    let text = std::str::from_utf8(field)
        .ok()?
        .trim_matches(|character: char| character.is_ascii_whitespace());
    if text.is_empty() {
        return None;
    }
    u64::from_str_radix(text, radix).ok()
}

/// 成员名所属的那一类
#[derive(Clone, Copy, PartialEq, Eq)]
enum MemberKind {
    /// 符号表（GNU 的 `/`、`/SYM64/`；BSD 的 `__.SYMDEF` 一族写在名字里，读出名字后再认）
    SymbolTable,
    /// GNU 长名表（`//`，也有写成 `/ARFILENAMES/` 的）
    LongNameTable,
    /// BSD 长名：名字是数据区的前 N 字节
    BsdName,
    /// GNU 长名：`/N` 是长名表里的偏移
    LongNameIndex,
    /// 普通的短名
    Plain,
}

fn classify_member(name_field: &[u8]) -> MemberKind {
    match name_field {
        b"/" | b"/SYM64/" => MemberKind::SymbolTable,
        b"//" | b"/ARFILENAMES/" => MemberKind::LongNameTable,
        name if name.starts_with(BSD_NAME_PREFIX) => MemberKind::BsdName,
        name if name.first() == Some(&b'/') => MemberKind::LongNameIndex,
        _ => MemberKind::Plain,
    }
}

/// 预扫得到的一个成员：数据在归档里的位置与长度
struct ArMember {
    raw_name: GoStr,
    file_mode: u32,
    data_offset: u64,
    data_len: u64,
}

/// 读出来的一个成员头
struct MemberHeader {
    /// 名字字段去掉尾部空格后的原文（`#1/N`、`/N` 要再解）
    name_field: Vec<u8>,
    file_mode: u32,
    data_len: u64,
}

/// 读一个成员头：结束标记、尺寸都要对；权限字段坏了不挡路（有的工具留空），落盘用缺省权限
fn read_header(
    source: &mut ArchiveSource,
    header_offset: u64,
) -> Result<MemberHeader, EngineError> {
    let mut header = [0u8; HEADER_BYTES as usize];
    read_exact_at(source, &mut header, header_offset).map_err(|io_err| read_failure(&io_err))?;
    if &header[END_MARKER_OFFSET..] != END_MARKER {
        return Err(ar_error("条目头边界符不符"));
    }
    let Some(data_len) = parse_number(&header[SIZE_OFFSET..SIZE_OFFSET + SIZE_BYTES], 10) else {
        return Err(ar_error("条目尺寸非法"));
    };
    let padding = header[..NAME_BYTES]
        .iter()
        .rev()
        .take_while(|&&byte| byte == b' ')
        .count();
    Ok(MemberHeader {
        name_field: header[..NAME_BYTES - padding].to_vec(),
        file_mode: parse_number(&header[MODE_OFFSET..MODE_OFFSET + MODE_BYTES], 8).unwrap_or(0)
            as u32
            & PERMISSION_MASK as u32,
        data_len,
    })
}

/// 解析出来的成员名：名字的字节，以及 BSD 名字占了数据区多少字节（GNU 系是 0）
struct MemberName {
    bytes: Vec<u8>,
    bytes_in_data: u64,
}

/// 解析一个成员头里的名字；符号表与长名表返回 `None`（不产出条目，长名表顺手记下）
fn resolve_member_name(
    source: &mut ArchiveSource,
    header: &MemberHeader,
    data_start: u64,
    total_len: u64,
    long_names: &mut Vec<u8>,
) -> Result<Option<MemberName>, EngineError> {
    match classify_member(&header.name_field) {
        MemberKind::SymbolTable => {
            // 符号表不产出条目，但它的数据也得在归档里——头在、数据缺了就是归档不完整
            if data_start.saturating_add(header.data_len) > total_len {
                return Err(ar_error(TRUNCATED_DETAIL));
            }
            Ok(None)
        }
        MemberKind::LongNameTable => {
            if data_start.saturating_add(header.data_len) > total_len {
                return Err(ar_error(TRUNCATED_DETAIL));
            }
            let mut table = vec![0u8; header.data_len as usize];
            read_exact_at(source, &mut table, data_start)
                .map_err(|io_err| read_failure(&io_err))?;
            *long_names = table;
            Ok(None)
        }
        MemberKind::BsdName => {
            // 名字的前缀不能长过整个数据区
            let Some(prefix_len) = parse_number(&header.name_field[BSD_NAME_PREFIX.len()..], 10)
                .filter(|prefix_len| *prefix_len <= header.data_len)
            else {
                return Err(ar_error("BSD 名前缀非法"));
            };
            if data_start + prefix_len > total_len {
                return Err(ar_error(TRUNCATED_DETAIL));
            }
            let mut name_bytes = vec![0u8; prefix_len as usize];
            read_exact_at(source, &mut name_bytes, data_start)
                .map_err(|io_err| read_failure(&io_err))?;
            // BSD 的名字用 NUL 补齐
            while name_bytes.last() == Some(&0) {
                name_bytes.pop();
            }
            // BSD 的符号表也是 `#1/N` 的写法（名字是 `__.SYMDEF SORTED`）
            if name_bytes.starts_with(BSD_SYMBOL_TABLE_PREFIX) {
                return Ok(None);
            }
            Ok(Some(MemberName {
                bytes: name_bytes,
                bytes_in_data: prefix_len,
            }))
        }
        MemberKind::LongNameIndex => {
            let Some(name_index) = parse_number(&header.name_field[1..], 10) else {
                return Err(ar_error("长名索引非法"));
            };
            // 索引要落在长名表里（表是空的、或者归档根本没带长名表，都算越界）
            let Some(table_tail) = usize::try_from(name_index)
                .ok()
                .and_then(|name_index| long_names.get(name_index..))
                .filter(|table_tail| !table_tail.is_empty())
            else {
                return Err(ar_error("长名索引越界"));
            };
            // 表里的名字以换行结尾，也有以 NUL 结尾的
            let name_end = table_tail
                .iter()
                .position(|&byte| byte == b'\n' || byte == 0)
                .unwrap_or(table_tail.len());
            Ok(Some(MemberName {
                bytes: table_tail[..name_end].to_vec(),
                bytes_in_data: 0,
            }))
        }
        MemberKind::Plain => Ok(Some(MemberName {
            bytes: header.name_field.clone(),
            bytes_in_data: 0,
        })),
    }
}

/// 走读全部成员头（数据不读，只算位置）。数据伸出归档尾的成员照常列进来，解到它时才报不完整
fn scan_members(source: &mut ArchiveSource) -> Result<Vec<ArMember>, EngineError> {
    let total_len = source.size();
    let mut magic = [0u8; AR_MAGIC.len()];
    if read_exact_at(source, &mut magic, 0).is_err() || &magic != AR_MAGIC {
        return Err(ar_error("魔数不符"));
    }
    let mut long_names = Vec::new();
    let mut members = Vec::new();
    let mut offset = AR_MAGIC.len() as u64;
    while offset + HEADER_BYTES <= total_len {
        let header = read_header(source, offset)?;
        let data_start = offset + HEADER_BYTES;
        if let Some(member_name) =
            resolve_member_name(source, &header, data_start, total_len, &mut long_names)?
        {
            // GNU 的短名与长名以 `/` 结尾（只削一个）
            let MemberName {
                bytes: mut name_bytes,
                bytes_in_data,
            } = member_name;
            if bytes_in_data == 0 && name_bytes.last() == Some(&b'/') {
                name_bytes.pop();
            }
            let raw_name = GoStr::from_bytes(name_bytes);
            if !raw_name.as_bytes().is_empty() && raw_name.as_bytes() != b"." {
                members.push(ArMember {
                    raw_name,
                    file_mode: header.file_mode,
                    data_offset: data_start + bytes_in_data,
                    data_len: header.data_len - bytes_in_data,
                });
            }
        }
        // 推进到下一头：数据区 + 奇数尺寸的补齐字节（末尾的补齐字节可能缺）
        offset = data_start + header.data_len + (header.data_len & 1);
    }
    // 走完最后一个头之后还剩不到一个头的字节：全是填充就不管，否则是条目头被截了
    if offset < total_len {
        let mut leftover = vec![0u8; (total_len - offset) as usize];
        read_exact_at(source, &mut leftover, offset).map_err(|io_err| read_failure(&io_err))?;
        if leftover
            .iter()
            .any(|&byte| !matches!(byte, b'\n' | b'\0' | b' '))
        {
            return Err(ar_error(TRUNCATED_DETAIL));
        }
    }
    Ok(members)
}

/// 成员数据的开读流闭包（每次各开一条流）
fn member_opener(archive_path: &str, data_offset: u64, data_len: u64) -> EntryOpener {
    let archive_path = archive_path.to_string();
    Arc::new(move || {
        let source = ArchiveSource::open_extract_source(&archive_path)?;
        Ok(Box::new(RangesReader::new(
            source,
            vec![(data_offset, data_len)],
            data_len,
            TRUNCATED_DETAIL,
        )) as Box<dyn Read + Send>)
    })
}

/// 预扫全验：名字解码 / 路径安全 / 重名拒绝 → 条目清单
fn plan_ar_entries(
    archive_path: &str,
    members: &[ArMember],
    log: Option<&LogSink>,
) -> Result<Vec<ContainerEntry>, EngineError> {
    let mut registry = NameRegistry::new();
    let mut entries = Vec::with_capacity(members.len());
    for member in members {
        let raw_name = member.raw_name.clone();
        let Some(clean_name) = decode_container_entry_name(&raw_name, log)? else {
            continue;
        };
        registry.register(&clean_name, ContainerEntryKind::File)?;
        let mut entry = ContainerEntry::file(
            raw_name,
            clean_name,
            member.file_mode,
            member_opener(archive_path, member.data_offset, member.data_len),
        );
        entry.size = member.data_len;
        entries.push(entry);
    }
    Ok(entries)
}

/// ar 解压入口：预扫全部成员头 → 安全校验 → 智能解压定根 → 线程池解出
pub fn extract_ar(
    source: &ArchiveSource,
    options: &ExtractOptions,
    log: Logger,
) -> Result<ExtractStats, EngineError> {
    let mut stream = source.open_stream()?;
    let members = scan_members(&mut stream)?;
    let entries = plan_ar_entries(&source.display_path, &members, log.as_ref())?;
    let worker_count = options.jobs.clamp(1, EXTRACT_MAX_WORKERS);
    extract_container_entries(source, options, entries, worker_count, log)
}

/// ar 完整性校验（`test`）：成员头都读得出、每个成员的数据都在归档里（格式没有校验和，
/// 截断的归档在这里露出来）。头读不出（伪头 / 截断）同样是判定失败而不是 error_info
pub fn test_ar(source: &ArchiveSource) -> Result<TestReport, EngineError> {
    let mut stream = source.open_stream()?;
    let members = match scan_members(&mut stream) {
        Ok(scanned) => scanned,
        Err(EngineError::Message(open_err)) => {
            return Ok(TestReport {
                format: Format::Ar.name(),
                tested_entries: 0,
                failures: vec![open_err],
            });
        }
        Err(cancelled @ EngineError::Cancelled) => return Err(cancelled),
    };
    let total_len = source.size();
    let mut tested_entries = 0i64;
    let mut failures = Vec::new();
    for member in &members {
        if member.data_offset.saturating_add(member.data_len) > total_len {
            failures.push(format!(
                "数据校验失败: {}: {TRUNCATED_DETAIL}",
                member.raw_name.lossy_text()
            ));
        } else {
            tested_entries += 1;
        }
    }
    Ok(TestReport {
        format: Format::Ar.name(),
        tested_entries,
        failures,
    })
}

/// 列出归档内容（不解压）：符号表与长名表不算条目
pub fn list_ar(source: &ArchiveSource) -> Result<ArchiveListing, EngineError> {
    let mut stream = source.open_stream()?;
    let members = scan_members(&mut stream)?;
    let entries = members
        .iter()
        .map(|member| ArchiveEntry {
            name: member.raw_name.clone(),
            size: member.data_len as i64,
            compressed_size: 0,
            is_dir: false,
            encrypted: false,
        })
        .collect();
    Ok(ArchiveListing {
        format: Format::Ar,
        comment: GoStr::default(),
        entries,
    })
}
