//! asar 读取（Electron 应用归档）：一个 pickle 长度头 + JSON 目录树 + 连续排布的数据区。
//! 没有干净的 Rust 库：`asar` 0.3 拖进 clap / color-eyre / wax / walkdir，`asar-rust` 0.1 同样带 clap
//! 且要求整包读进内存，`asar2` 也要求整包进内存——格式只是一个头加一棵 JSON 目录树，自写。
//!
//! - 布局：`[u32 = 4][u32 头块长度 H][u32 字符串块长度 = H − 4][u32 JSON 长度 J][JSON J 字节][补齐]`
//!   `[数据区 @ 8 + H]`，文件的 `offset` 是相对数据区起点的十进制字符串；内容相同的文件共用同一个 offset。
//!   入库的 basic.asar 是 Go 侧手拼的老写法（少一个长度字段、JSON 从第 12 字节起），也认。
//! - `unpacked` 的文件（或没给 offset 的）不在包里，从兄弟目录 `<归档>.unpacked/` 读；
//!   目录带 `unpacked` 时里面的文件都是这样（它们没有 offset）。
//! - `link` 是符号链接；`executable` 给执行位；`integrity` 记着整文件与逐块的 SHA-256（Electron
//!   自己读包的时候也校验），这里解出与 `test` 都真校验。空文件 Electron 记一块「空数据的摘要」。
//!   unpacked 的文件只看在不在、不比尺寸——签名、打补丁之后尺寸跟目录里记的对不上是常态
//!   （本机五个 Electron 应用里有三个如此），Electron 自己也不比。
//!
//! 这是 `core/asar.go` 的移植，比 Go 多做对的：**真实的 Electron 归档读得了**——Go 的读取器把头当成
//! 三个长度字段（JSON 从第 12 字节起），入库夹具也照这个手拼，而 Electron 写的是四个（JSON 从第 16
//! 字节起），本机几个 Electron 应用的 app.asar 它一个都打不开；`link` 按链接落地（Go 当成缺数据的
//! unpacked 文件，报「unpacked 条目缺失」）；执行位（Go 一律 644）；`integrity` 的 SHA-256 真校验；
//! 空目录保留；数据伸出归档尾时报不完整（Go 照解出短文件）；`list / test / info` 支持。
//! 目录 JSON 的解析复用 `zpack json` 那套与 Go `encoding/json` 对齐的解析器，不另引依赖。

use std::fmt::Display;
use std::io::{self, Read};
use std::sync::Arc;

use sha2::{Digest, Sha256};

use super::cancel::{self, CancelAwareReader};
use super::common::LogSink;
use super::container::{
    ContainerEntry, ContainerEntryKind, EntryOpener, NameRegistry, decode_container_entry_name,
    extract_container_entries,
};
use super::format::Format;
use super::source::{ArchiveSource, RangesReader, read_exact_at};
use super::stream::StreamFailure;
use super::tarread::is_unsafe_symlink_target;
use super::{
    ArchiveEntry, ArchiveListing, EngineError, ExtractOptions, ExtractStats, Logger, TestReport,
};
use crate::contract::gostr::GoStr;
use crate::tools::json::{JsonValue, parse_json};

/// 头里的长度字段（各 4 字节小端）与两种布局里目录 JSON 的起点
const HEADER_FIELDS_BYTES: usize = 16;
const COMPACT_JSON_OFFSET: u64 = 12;
const ELECTRON_JSON_OFFSET: u64 = 16;

/// 头块（pickle 载荷）的起点：`[u32 JSON 长度][JSON][补齐]` 从这里开始，数据区紧跟在它之后
const HEADER_BLOCK_OFFSET: u64 = 8;

/// 外层 pickle 的固定长度值
const OUTER_PICKLE_LEN: u32 = 4;

/// SHA-256 摘要的字节数
const SHA256_BYTES: usize = 32;

/// 目录里记的校验算法（Electron 只用这一种；别的算法不校验）
const SHA256_ALGORITHM: &str = "SHA256";

/// 缺省 / 可执行文件的权限位
const DEFAULT_FILE_MODE: u32 = 0o644;
const EXECUTABLE_FILE_MODE: u32 = 0o755;

/// 解压并行度上限
const EXTRACT_MAX_WORKERS: usize = 32;

/// 数据不完整的文案
const TRUNCATED_DETAIL: &str = "asar 归档不完整（文件被截断）";

/// 校验不过的文案
const MISMATCH_DETAIL: &str = "SHA-256 与目录里记的不符";

/// `core/asar.go` 的错误前缀：「无法读取 asar 归档: <细节>」
fn asar_error(detail: impl Display) -> EngineError {
    EngineError::Message(format!("无法读取 asar 归档: {detail}"))
}

/// 小端 32 位
fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

/// 目录树的根与数据区的起点
struct AsarDirectory {
    root: JsonValue,
    data_start: u64,
}

/// 头里的长度字段定下的两件事：目录 JSON 在哪、数据区从哪起
struct HeaderLayout {
    json_offset: u64,
    json_len: u64,
    data_start: u64,
}

/// 解头里的四个长度字段。Electron 的归档是 `[4][头块长度 H][字符串块长度][JSON 长度 J]`：
/// 字符串块是 `[u32 JSON 长度][JSON][最多 3 字节补齐]`，恰好是头块去掉它自己的长度字段，
/// 目录 JSON 从第 16 字节起。入库的 basic.asar 是 Go 侧手拼的老写法——只有三个长度字段、JSON 从
/// 第 12 字节起（Go 的读取器只认这一种，真实的 Electron 归档它读不了）——两种都认
fn parse_header(header: &[u8; HEADER_FIELDS_BYTES]) -> Result<HeaderLayout, EngineError> {
    let outer_len = u32_at(header, 0);
    let header_len = u64::from(u32_at(header, 4));
    let string_block_len = u64::from(u32_at(header, 8));
    let json_len = u64::from(u32_at(header, 12));
    if outer_len != OUTER_PICKLE_LEN {
        return Err(asar_error("外层 pickle 长度不符"));
    }
    let data_start = HEADER_BLOCK_OFFSET + header_len;
    let is_electron = string_block_len + 4 == header_len
        && json_len > 0
        && (4 + json_len..=7 + json_len).contains(&string_block_len);
    let is_compact = !is_electron
        && string_block_len > 0
        && string_block_len <= header_len
        && header[COMPACT_JSON_OFFSET as usize] == b'{';
    if is_electron {
        return Ok(HeaderLayout {
            json_offset: ELECTRON_JSON_OFFSET,
            json_len,
            data_start,
        });
    }
    if is_compact {
        return Ok(HeaderLayout {
            json_offset: COMPACT_JSON_OFFSET,
            json_len: string_block_len,
            data_start,
        });
    }
    Err(asar_error("头部长度非法"))
}

/// 读头：长度字段要自洽，目录 JSON 在归档里且解析得出
fn read_directory(source: &mut ArchiveSource) -> Result<AsarDirectory, EngineError> {
    let total_len = source.size();
    let mut header = [0u8; HEADER_FIELDS_BYTES];
    read_exact_at(source, &mut header, 0).map_err(|_| asar_error(TRUNCATED_DETAIL))?;
    let layout = parse_header(&header)?;
    if layout.json_offset + layout.json_len > total_len || layout.data_start > total_len {
        return Err(asar_error(TRUNCATED_DETAIL));
    }
    let mut json_bytes = vec![0u8; layout.json_len as usize];
    read_exact_at(source, &mut json_bytes, layout.json_offset)
        .map_err(|_| asar_error(TRUNCATED_DETAIL))?;
    let root = parse_json(&json_bytes)
        .map_err(|json_err| asar_error(format!("目录 JSON 非法: {json_err}")))?;
    Ok(AsarDirectory {
        root,
        data_start: layout.data_start,
    })
}

/// 目录节点里的 `files`（目录节点带它）
fn files_of(node: &JsonValue) -> Option<&[(String, JsonValue)]> {
    match node.get("files") {
        Some(JsonValue::Object(fields)) => Some(fields),
        _ => None,
    }
}

/// 数字字段：负数、小数、缺省一律当 0（JSON 的数字按 float64 存）
fn number_of(node: &JsonValue, key: &str) -> u64 {
    match node.get(key) {
        Some(JsonValue::Number(number)) if *number >= 0.0 && number.fract() == 0.0 => {
            *number as u64
        }
        _ => 0,
    }
}

/// 64 个十六进制位 → 32 字节摘要
fn decode_digest(text: &str) -> Option<[u8; SHA256_BYTES]> {
    let digest_bytes = text.as_bytes();
    if digest_bytes.len() != SHA256_BYTES * 2 {
        return None;
    }
    let mut digest = [0u8; SHA256_BYTES];
    for (byte_idx, digest_byte) in digest.iter_mut().enumerate() {
        let high = (digest_bytes[byte_idx * 2] as char).to_digit(16)?;
        let low = (digest_bytes[byte_idx * 2 + 1] as char).to_digit(16)?;
        *digest_byte = (high * 16 + low) as u8;
    }
    Some(digest)
}

/// 目录里记的校验信息：块尺寸、整文件的摘要、各块的摘要。算法不是 SHA-256、摘要不是 32 字节的
/// 十六进制、或者记了块却没给块尺寸，都不校验（当作没记）
struct Integrity {
    block_size: u64,
    file_digest: [u8; SHA256_BYTES],
    block_digests: Vec<[u8; SHA256_BYTES]>,
}

fn integrity_of(node: &JsonValue) -> Option<Integrity> {
    let integrity = node.get("integrity")?;
    if !matches!(integrity.get("algorithm"), Some(JsonValue::Str(algorithm)) if algorithm == SHA256_ALGORITHM)
    {
        return None;
    }
    let file_digest = decode_digest(match integrity.get("hash")? {
        JsonValue::Str(text) => text,
        _ => return None,
    })?;
    let block_size = number_of(integrity, "blockSize");
    let JsonValue::Array(blocks) = integrity.get("blocks")? else {
        return None;
    };
    let block_digests = blocks
        .iter()
        .map(|block| match block {
            JsonValue::Str(text) => decode_digest(text),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    if block_size == 0 && !block_digests.is_empty() {
        return None;
    }
    Some(Integrity {
        block_size,
        file_digest,
        block_digests,
    })
}

/// 文件数据在哪
enum FileSource {
    /// 在包里：相对数据区起点的偏移、尺寸，以及目录里记的校验信息
    Packed {
        offset: u64,
        size: u64,
        integrity: Option<Integrity>,
    },
    /// 不在包里（unpacked）：从兄弟目录读
    Unpacked { size: u64 },
}

impl FileSource {
    fn size(&self) -> u64 {
        match self {
            FileSource::Packed { size, .. } | FileSource::Unpacked { size } => *size,
        }
    }
}

/// 预扫得到的一个条目
enum AsarEntryKind {
    Directory,
    File(FileSource),
    Link { target: GoStr },
}

struct AsarEntry {
    path: GoStr,
    file_mode: u32,
    kind: AsarEntryKind,
}

/// 目录节点里的一个文件：`unpacked` 标记或没给 offset 的不在包里
fn file_source(node: &JsonValue, path: &GoStr) -> Result<FileSource, EngineError> {
    let size = number_of(node, "size");
    let is_unpacked = matches!(node.get("unpacked"), Some(JsonValue::Bool(true)));
    let Some(JsonValue::Str(offset_text)) = node.get("offset") else {
        return Ok(FileSource::Unpacked { size });
    };
    if is_unpacked {
        return Ok(FileSource::Unpacked { size });
    }
    let offset = offset_text
        .parse::<u64>()
        .map_err(|_| asar_error(format!("条目偏移非法: {}", path.lossy_text())))?;
    Ok(FileSource::Packed {
        offset,
        size,
        integrity: integrity_of(node),
    })
}

/// 顺着目录 JSON 走出全部条目（按目录里的书写顺序）
fn walk_directory(
    directory: &JsonValue,
    prefix: &GoStr,
    entries: &mut Vec<AsarEntry>,
) -> Result<(), EngineError> {
    let Some(fields) = files_of(directory) else {
        return Ok(());
    };
    for (name, node) in fields {
        let name = GoStr::from(name.clone());
        let path = if prefix.as_bytes().is_empty() {
            name.clone()
        } else {
            prefix.join(&name)
        };
        if files_of(node).is_some() {
            entries.push(AsarEntry {
                path: path.clone(),
                file_mode: 0,
                kind: AsarEntryKind::Directory,
            });
            walk_directory(node, &path, entries)?;
            continue;
        }
        let file_mode = if matches!(node.get("executable"), Some(JsonValue::Bool(true))) {
            EXECUTABLE_FILE_MODE
        } else {
            DEFAULT_FILE_MODE
        };
        let kind = match node.get("link") {
            Some(JsonValue::Str(target)) => AsarEntryKind::Link {
                target: GoStr::from(target.clone()),
            },
            _ => AsarEntryKind::File(file_source(node, &path)?),
        };
        entries.push(AsarEntry {
            path,
            file_mode,
            kind,
        });
    }
    Ok(())
}

fn collect_entries(directory: &AsarDirectory) -> Result<Vec<AsarEntry>, EngineError> {
    let mut entries = Vec::new();
    walk_directory(&directory.root, &GoStr::default(), &mut entries)?;
    Ok(entries)
}

/// 边读边校验的读流：整文件与逐块各算一份 SHA-256，读完时与目录里记的比对
struct IntegrityReader {
    inner: RangesReader,
    block_size: u64,
    file_hasher: Sha256,
    block_hasher: Sha256,
    block_filled: u64,
    /// 读到过数据（空文件的收尾另有一套约定）
    saw_data: bool,
    expected_blocks: std::vec::IntoIter<[u8; SHA256_BYTES]>,
    expected_file_digest: [u8; SHA256_BYTES],
    finished: bool,
}

impl IntegrityReader {
    fn mismatch() -> io::Error {
        io::Error::other(StreamFailure {
            text: MISMATCH_DETAIL.to_string(),
        })
    }

    /// 当前这一块读满了：算摘要、与目录里记的比对，然后开始下一块
    fn check_block(&mut self) -> io::Result<()> {
        let actual: [u8; SHA256_BYTES] = self.block_hasher.clone().finalize().into();
        if self.expected_blocks.next() != Some(actual) {
            return Err(Self::mismatch());
        }
        self.block_hasher = Sha256::new();
        self.block_filled = 0;
        Ok(())
    }

    /// 数据读完：最后一块（不满一块的尾巴）与整文件的摘要
    fn finish(&mut self) -> io::Result<usize> {
        if self.finished {
            return Ok(0);
        }
        if self.block_filled > 0 {
            self.check_block()?;
        } else if !self.saw_data
            && let Some(only_block) = self.expected_blocks.next()
        {
            // 空文件：Electron 记一块「空数据的摘要」（真实的 Electron 归档里都是这样），
            // 也有什么都不记的；记了别的就是不符
            if only_block != Sha256::digest([])[..] || self.expected_blocks.next().is_some() {
                return Err(Self::mismatch());
            }
        }
        // 目录里记的块比数据多
        if self.expected_blocks.next().is_some() {
            return Err(Self::mismatch());
        }
        if self.file_hasher.clone().finalize()[..] != self.expected_file_digest[..] {
            return Err(Self::mismatch());
        }
        self.finished = true;
        Ok(0)
    }
}

impl Read for IntegrityReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read_len = self.inner.read(buf)?;
        if read_len == 0 {
            return self.finish();
        }
        self.saw_data = true;
        self.file_hasher.update(&buf[..read_len]);
        let mut fed = 0usize;
        while fed < read_len {
            let take = (read_len - fed).min((self.block_size - self.block_filled) as usize);
            self.block_hasher.update(&buf[fed..fed + take]);
            fed += take;
            self.block_filled += take as u64;
            if self.block_filled >= self.block_size {
                self.check_block()?;
            }
        }
        Ok(read_len)
    }
}

/// 包里的文件的开读流闭包（每次各开一条流；记了校验信息的边读边校验）
fn packed_opener(
    archive_path: &str,
    data_offset: u64,
    size: u64,
    integrity: Option<&Integrity>,
) -> EntryOpener {
    let archive_path = archive_path.to_string();
    let integrity = integrity.map(|integrity| {
        (
            integrity.block_size,
            integrity.file_digest,
            integrity.block_digests.clone(),
        )
    });
    Arc::new(move || {
        let source = ArchiveSource::open_extract_source(&archive_path)?;
        let reader = RangesReader::new(source, vec![(data_offset, size)], size, TRUNCATED_DETAIL);
        match &integrity {
            None => Ok(Box::new(reader) as Box<dyn Read + Send>),
            Some((block_size, file_digest, block_digests)) => Ok(Box::new(IntegrityReader {
                inner: reader,
                block_size: *block_size,
                file_hasher: Sha256::new(),
                block_hasher: Sha256::new(),
                block_filled: 0,
                saw_data: false,
                expected_blocks: block_digests.clone().into_iter(),
                expected_file_digest: *file_digest,
                finished: false,
            })
                as Box<dyn Read + Send>),
        }
    })
}

/// unpacked 文件的落点：兄弟目录 `<归档>.unpacked/` 下按条目路径
fn unpacked_path(unpacked_base: &str, clean_name: &GoStr) -> String {
    std::path::Path::new(unpacked_base)
        .join(clean_name.to_os_string())
        .to_string_lossy()
        .into_owned()
}

/// unpacked 文件在磁盘上的实际尺寸；读不到（解到它时才报缺失）就用目录里记的
fn unpacked_file_len(unpacked_base: &str, clean_name: &GoStr) -> Option<u64> {
    std::fs::metadata(unpacked_path(unpacked_base, clean_name))
        .ok()
        .map(|info| info.len())
}

/// 文件的开读流闭包：包里的按区段读（记了校验信息的边读边校验），unpacked 的从兄弟目录读
fn file_opener(
    archive_path: &str,
    unpacked_base: &str,
    data_start: u64,
    clean_name: &GoStr,
    source: &FileSource,
) -> EntryOpener {
    match source {
        FileSource::Packed {
            offset,
            size,
            integrity,
        } => packed_opener(archive_path, data_start + offset, *size, integrity.as_ref()),
        FileSource::Unpacked { .. } => {
            let unpacked_path = unpacked_path(unpacked_base, clean_name);
            Arc::new(move || {
                let opened = std::fs::File::open(&unpacked_path)
                    .map_err(|_| format!("unpacked 条目缺失: {unpacked_path}"))?;
                Ok(Box::new(opened) as Box<dyn Read + Send>)
            })
        }
    }
}

/// 预扫全验：名字解码 / 路径安全 / 重名拒绝 / 链接目标安全 → 可落地的条目清单
fn plan_container_entries(
    archive_path: &str,
    unpacked_base: &str,
    directory: &AsarDirectory,
    log: Option<&LogSink>,
) -> Result<Vec<ContainerEntry>, EngineError> {
    let mut registry = NameRegistry::new();
    let mut entries = Vec::new();
    for entry in collect_entries(directory)? {
        let raw_name = entry.path;
        let Some(clean_name) = decode_container_entry_name(&raw_name, log)? else {
            continue;
        };
        let container_entry = match entry.kind {
            AsarEntryKind::Directory => {
                registry.register(&clean_name, ContainerEntryKind::Dir)?;
                ContainerEntry::dir(raw_name, clean_name)
            }
            AsarEntryKind::Link { target } => {
                registry.register(&clean_name, ContainerEntryKind::File)?;
                if is_unsafe_symlink_target(&clean_name, &target) {
                    return Err(format!(
                        "归档含不安全符号链接: {} -> {}",
                        clean_name.lossy_text(),
                        target.lossy_text()
                    )
                    .into());
                }
                ContainerEntry::symlink(raw_name, clean_name, target)
            }
            AsarEntryKind::File(source) => {
                registry.register(&clean_name, ContainerEntryKind::File)?;
                let opener = file_opener(
                    archive_path,
                    unpacked_base,
                    directory.data_start,
                    &clean_name,
                    &source,
                );
                let mut file_entry =
                    ContainerEntry::file(raw_name, clean_name, entry.file_mode, opener);
                // unpacked 的文件以磁盘上的实际尺寸为准（签名、打补丁之后会跟目录里记的对不上）
                file_entry.size = match &source {
                    FileSource::Unpacked { size } => {
                        unpacked_file_len(unpacked_base, &file_entry.clean_name).unwrap_or(*size)
                    }
                    packed => packed.size(),
                };
                file_entry
            }
        };
        entries.push(container_entry);
    }
    Ok(entries)
}

/// asar 解压入口：读目录 → 预扫全验 → 智能解压定根 → 线程池解出
pub fn extract_asar(
    source: &ArchiveSource,
    options: &ExtractOptions,
    log: Logger,
) -> Result<ExtractStats, EngineError> {
    let mut stream = source.open_stream()?;
    let directory = read_directory(&mut stream)?;
    let unpacked_base = format!("{}.unpacked", source.display_path);
    let entries = plan_container_entries(
        &source.display_path,
        &unpacked_base,
        &directory,
        log.as_ref(),
    )?;
    let worker_count = options.jobs.clamp(1, EXTRACT_MAX_WORKERS);
    extract_container_entries(source, options, entries, worker_count, log)
}

/// asar 完整性校验（`test`）：每个文件的数据都在归档里、记了校验信息的逐块核 SHA-256、
/// unpacked 的文件在兄弟目录里。目录读不出（伪头 / 截断）同样是判定失败而不是 error_info
pub fn test_asar(source: &ArchiveSource) -> Result<TestReport, EngineError> {
    let mut stream = source.open_stream()?;
    let directory = match read_directory(&mut stream).and_then(|directory| {
        collect_entries(&directory)?;
        Ok(directory)
    }) {
        Ok(directory) => directory,
        Err(EngineError::Message(open_err)) => {
            return Ok(TestReport {
                format: Format::Asar.name(),
                tested_entries: 0,
                failures: vec![open_err],
            });
        }
        Err(cancelled @ EngineError::Cancelled) => return Err(cancelled),
    };
    let archive_path = source.display_path.clone();
    let unpacked_base = format!("{archive_path}.unpacked");
    let mut tested_entries = 0i64;
    let mut failures = Vec::new();
    for entry in collect_entries(&directory)? {
        let path_text = entry.path.lossy_text();
        // `test` 只核数据，路径安全由解压把关（zip / tar / iso / ar 同一个口径）：路径不安全的条目
        // 包里的数据照核（核数据用不到路径），unpacked 的不去碰兄弟目录
        let clean_name = match decode_container_entry_name(&entry.path, None) {
            Ok(Some(clean_name)) => Some(clean_name),
            Ok(None) => continue,
            Err(EngineError::Message(_)) => None,
            Err(cancelled @ EngineError::Cancelled) => return Err(cancelled),
        };
        let detail = match entry.kind {
            AsarEntryKind::Directory => continue,
            AsarEntryKind::Link { .. } => None,
            AsarEntryKind::File(FileSource::Unpacked { .. }) => {
                // 只看在不在：unpacked 的文件签名、打过补丁之后尺寸跟目录里记的对不上是常态
                //（Electron 自己也不比）
                let Some(clean_name) = clean_name.as_ref() else {
                    continue;
                };
                let unpacked_file = unpacked_path(&unpacked_base, clean_name);
                match std::fs::metadata(&unpacked_file) {
                    Err(_) => Some(format!("unpacked 条目缺失: {unpacked_file}")),
                    Ok(_) => None,
                }
            }
            AsarEntryKind::File(FileSource::Packed {
                offset,
                size,
                integrity,
            }) => {
                let data_end = directory
                    .data_start
                    .saturating_add(offset)
                    .saturating_add(size);
                // 空文件没有数据可截：offset 伸到归档尾之外也不算不完整（截掉的恰好是它前面的
                // 文件时，它的 offset 就落在截掉的那一段里）
                if size > 0 && data_end > source.size() {
                    Some(TRUNCATED_DETAIL.to_string())
                } else {
                    // 包里的文件核数据用不到条目路径
                    let opened = packed_opener(
                        &archive_path,
                        directory.data_start + offset,
                        size,
                        integrity.as_ref(),
                    )();
                    match opened {
                        Err(missing) => Some(missing),
                        Ok(mut reader) => {
                            let mut cancel_aware = CancelAwareReader::new(&mut reader);
                            match cancel::drain(&mut cancel_aware) {
                                Ok(_) => None,
                                Err(io_err) if cancel::is_cancel_error(&io_err) => {
                                    return Err(EngineError::Cancelled);
                                }
                                Err(io_err) => Some(super::stream::describe_stream_error(&io_err)),
                            }
                        }
                    }
                }
            }
        };
        if let Some(detail) = detail {
            failures.push(format!("数据校验失败: {path_text}: {detail}"));
        } else {
            tested_entries += 1;
        }
    }
    Ok(TestReport {
        format: Format::Asar.name(),
        tested_entries,
        failures,
    })
}

/// 列出归档内容（不解压）：目录补尾斜杠；链接的尺寸是目标的长度
pub fn list_asar(source: &ArchiveSource) -> Result<ArchiveListing, EngineError> {
    let mut stream = source.open_stream()?;
    let directory = read_directory(&mut stream)?;
    let entries = collect_entries(&directory)?
        .into_iter()
        .map(|entry| {
            let (is_dir, size) = match &entry.kind {
                AsarEntryKind::Directory => (true, 0),
                AsarEntryKind::File(source) => (false, source.size() as i64),
                AsarEntryKind::Link { target } => (false, target.len() as i64),
            };
            ArchiveEntry {
                name: super::container::directory_listing_name(&entry.path, is_dir),
                size,
                compressed_size: 0,
                is_dir,
                encrypted: false,
            }
        })
        .collect();
    Ok(ArchiveListing {
        format: Format::Asar,
        comment: GoStr::default(),
        entries,
    })
}
