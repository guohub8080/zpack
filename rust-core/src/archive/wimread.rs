//! wim（Windows Imaging Format）读取：头、查找表、镜像目录树与分块资源的解码
//! （LZX / XPRESS / LZMS——ESD 文件用的就是后两种）由 wim-format 负责，这里只写条目清单的
//! 编排与落地的安全校验。
//!
//! 这是 `core/wim.go`（nradchenko/go-wim）的移植，比 Go 多做对的：
//! - XPRESS / LZMS 压缩与可管道 WIM（`WLPWM`）都能读了（Go 的库只认 LZX）
//! - 符号链接 / 目录联接（重解析点）按链接落地（Go 的库遇到就报错，整个镜像解不出来）
//! - 文件数据读到尾时校验 SHA-1
//!
//! 多镜像归档按「N-镜像名/」前缀平铺成一棵树（Go 同款契约）。
//!
//! 重解析点的落地规则：目标在归档内的链接按符号链接落地（相对目标的反斜杠换成 `/`）；
//! 目标在归档外的（Windows 镜像里的绝对路径 / 目录联接）没法在别处复原，按普通文件落地，
//! 内容就是目标路径，并记一行日志——不因为它们让整个镜像解不出来。认不出的重解析点
//! （云盘占位符之类）同样按普通文件落地，内容是重解析数据（7-Zip 同款）。
//! 命名数据流（ADS）不落地；分卷 wim（.swm）暂不支持。

use std::fmt::Display;
use std::io::{self, Read};
use std::sync::Arc;

use sha1::{Digest, Sha1};
use wim_format::file_archive::{self, FileArchive};
use wim_format::lookup::LookupTable;
use wim_format::metadata::{Dentry, Metadata, StreamType};
use wim_format::xml::XmlInfo;
use wim_format::{Header, ParseError};

use super::cancel::{self, CancelAwareReader};
use super::common::LogSink;
use super::common::clean_entry_name;
use super::container::{
    ContainerEntry, ContainerEntryKind, EntryOpener, NameRegistry, decode_container_entry_name,
    directory_listing_name, extract_container_entries,
};
use super::format::Format;
use super::source::ArchiveSource;
use super::stream::StreamFailure;
use super::tarread::is_unsafe_symlink_target;
use super::{
    ArchiveEntry, ArchiveListing, EngineError, ExtractOptions, ExtractStats, Logger, TestReport,
};
use crate::contract::emit_log;
use crate::contract::gopath;
use crate::contract::gostr::GoStr;

/// 文件属性位：只读 / 重解析点 / EFS 加密
const ATTRIBUTE_READONLY: u32 = 0x0001;
const ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
const ATTRIBUTE_ENCRYPTED: u32 = 0x4000;

/// 重解析点标签：目录联接 / 符号链接 / WSL 的符号链接（数据是 UTF-8 路径）
const REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
const REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;
const REPARSE_TAG_WSL_SYMLINK: u32 = 0xA000_001D;

/// WSL 符号链接数据开头的版本号
const WSL_SYMLINK_VERSION: u32 = 2;

/// 符号链接标志：目标是相对路径（不带这个标志就是绝对的）
const SYMLINK_FLAG_RELATIVE: u32 = 1;

/// 重解析数据流开头的名字偏移表：替换名 / 显示名各一对偏移与长度
const NAME_TABLE_BYTES: usize = 8;

/// 符号链接在名字偏移表之后多一个 flags 字段，路径缓冲从它后面开始
const SYMLINK_FLAGS_BYTES: usize = 4;

/// 绝对路径的替换名带的 NT 前缀（`\??\`，UTF-16 单元）
const NT_PATH_PREFIX: [u16; 4] = [0x5C, 0x3F, 0x3F, 0x5C];

/// UNC 路径的 NT 前缀（`\??\UNC\`）
const NT_UNC_PREFIX: [u16; 8] = [0x5C, 0x3F, 0x3F, 0x5C, 0x55, 0x4E, 0x43, 0x5C];

/// 反斜杠 / 正斜杠的 UTF-16 单元
const BACKSLASH_UNIT: u16 = 0x5C;
const SLASH_UNIT: u16 = 0x2F;

/// 条目读流一次解码的跨度（数据按 32K 以上的块压缩，小块反复读只解码一次）
const BLOB_SPAN_BYTES: u64 = 1 << 20;

/// 解压并行度上限
const EXTRACT_MAX_WORKERS: usize = 32;

/// 只读属性映射的权限位 / 其余文件的权限位
const READONLY_FILE_MODE: u32 = 0o444;
const DEFAULT_FILE_MODE: u32 = 0o644;

/// 全零的 SHA-1：空文件的占位
const EMPTY_HASH: [u8; 20] = [0; 20];

/// 读到源尾还不满的文案
const TRUNCATED_DETAIL: &str = "wim 归档不完整（文件被截断）";

/// `core/wim.go` 的错误前缀：「无法读取 wim 归档: <细节>」
fn wim_error(detail: impl Display) -> EngineError {
    EngineError::Message(format!("无法读取 wim 归档: {detail}"))
}

/// 读流上的失败：文案已是中文要点，出口处原样透出
fn failure_io(failure_text: String) -> io::Error {
    io::Error::other(StreamFailure { text: failure_text })
}

/// 小端 16 位；越界返回 `None`
fn u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
    let field = bytes.get(offset..offset + 2)?;
    Some(u16::from_le_bytes([field[0], field[1]]))
}

/// wim-format 的错误码 → 中文要点（不含「无法读取 wim 归档」前缀：条目读流上的失败直接用）
fn wim_detail(wim_err: ParseError) -> String {
    match wim_err {
        ParseError::NotAWimFile => "不是 wim 归档".to_string(),
        ParseError::UnexpectedEndOfFile => "wim 归档不完整（文件被截断）".to_string(),
        ParseError::InvalidHeader => "归档头损坏".to_string(),
        ParseError::InvalidPipableWim => "可管道 wim 的头损坏".to_string(),
        ParseError::UnknownVersion => "不支持的 wim 版本".to_string(),
        ParseError::InvalidCompressionType => "不支持的压缩类型".to_string(),
        ParseError::InvalidChunkSize => "块尺寸非法".to_string(),
        ParseError::InvalidLookupTableEntry => "查找表损坏".to_string(),
        ParseError::InvalidMetadataResource => "镜像目录数据损坏".to_string(),
        ParseError::InvalidResourceHash => "数据损坏（SHA-1 校验失败）".to_string(),
        ParseError::ResourceNotFound => "找不到文件数据（分卷 wim 的其它卷缺失？）".to_string(),
        ParseError::Decompression => "数据损坏（解码失败）".to_string(),
        ParseError::InvalidReparseData => "重解析点数据损坏".to_string(),
        ParseError::ImageCount | ParseError::InvalidImage => "镜像序号或镜像数对不上".to_string(),
        other_wim_err => format!("归档损坏（wimlib 错误码 {}）", other_wim_err.as_i32()),
    }
}

/// UTF-16LE 的名字 → 字节串（WTF-8，孤立的代理项也不丢）
fn decode_utf16(raw_name: &[u8]) -> Result<GoStr, EngineError> {
    wim_format::platform_text::utf16le_to_wtf8(raw_name)
        .map(GoStr::from_bytes)
        .map_err(|utf16_err| wim_error(wim_detail(utf16_err)))
}

/// 打开后的 wim：头、查找表与各镜像的名字前缀。读数据时各开各的流，共用这一份查找表
struct WimArchive {
    /// 归档路径（每次读数据再开一条流）
    archive_path: String,
    header: Header,
    lookup: Arc<LookupTable>,
    /// 每个镜像的条目名前缀（单镜像为空串）
    image_prefixes: Vec<GoStr>,
}

impl WimArchive {
    /// 共用头与查找表，只再开一条流（不重读查找表）
    fn open_reader(&self) -> Result<FileArchive<ArchiveSource>, String> {
        let stream = ArchiveSource::open_extract_source(&self.archive_path)?;
        Ok(FileArchive::with_lookup(
            stream,
            self.header.clone(),
            self.lookup.clone(),
        ))
    }

    /// 文件数据的尺寸；找不到（分卷 wim 的其它卷缺失）即报
    fn blob_size(&self, data_hash: &[u8; 20]) -> Result<u64, EngineError> {
        if *data_hash == EMPTY_HASH {
            return Ok(0);
        }
        self.lookup
            .find(data_hash)
            .map(|blob| blob.size)
            .ok_or_else(|| wim_error(wim_detail(ParseError::ResourceNotFound)))
    }
}

/// XML 数据里的镜像名；没有 XML 或读不出时返回 `None`（镜像目录退回「image-N」）
fn xml_image_names(source: &ArchiveSource, header: &Header) -> Option<XmlInfo> {
    if header.xml_data.uncompressed_size == 0 {
        return None;
    }
    let mut stream = source.open_stream().ok()?;
    let xml_bytes = file_archive::read_resource(&mut stream, header, &header.xml_data).ok()?;
    XmlInfo::parse_utf16le(&xml_bytes).ok()
}

/// 各镜像的条目名前缀：单镜像没有前缀；多镜像按「N-镜像名/」平铺（Go 同款契约）。
/// 镜像名取自 XML，没有可用的名字（或者只是 `.` / `..` / `/`）就退回「image-N」
fn image_prefixes(
    source: &ArchiveSource,
    header: &Header,
    lookup: &LookupTable,
) -> Result<Vec<GoStr>, EngineError> {
    let image_count = lookup.metadata.len();
    if image_count == 0 {
        return Err(wim_error("无镜像"));
    }
    if header.image_count as usize > image_count {
        return Err(wim_error(format!(
            "有 {} 个镜像，目录数据只找得到 {image_count} 个",
            header.image_count
        )));
    }
    if image_count == 1 {
        return Ok(vec![GoStr::default()]);
    }
    let xml_names = xml_image_names(source, header);
    Ok((1..=image_count)
        .map(|image_number| {
            let usable_name = xml_names
                .as_ref()
                .and_then(|xml| xml.name_bytes(image_number as i32))
                .map(GoStr::from_bytes)
                .map(|raw_name| GoStr::from_bytes(gopath::clean_bytes(raw_name.as_bytes())))
                .filter(|cleaned_name| {
                    !matches!(cleaned_name.as_bytes(), b"" | b"." | b".." | b"/")
                })
                .unwrap_or_else(|| GoStr::from_utf8(format!("image-{image_number}")));
            GoStr::from_utf8(format!("{image_number}-{usable_name}"))
        })
        .collect())
}

/// 打开 wim：读头与查找表 → 分卷检查 → 定各镜像的名字前缀
fn open_wim(source: &ArchiveSource) -> Result<WimArchive, EngineError> {
    let opened = FileArchive::open(source.open_stream()?)
        .map_err(|wim_err| wim_error(wim_detail(wim_err)))?;
    let header = opened.header;
    if header.total_parts > 1 {
        return Err(wim_error(format!(
            "这是分卷 wim 的第 {} 卷（共 {} 卷）：暂不支持分卷 wim",
            header.part_number, header.total_parts
        )));
    }
    let lookup = opened.lookup;
    let image_prefixes = image_prefixes(source, &header, &lookup)?;
    Ok(WimArchive {
        archive_path: source.display_path.clone(),
        header,
        lookup,
        image_prefixes,
    })
}

/// 镜像内的条目路径：根下的条目就是名字本身，其余接在父路径后面
/// （单镜像的前缀是空串，不能带出前导斜杠）
fn child_path(parent_path: &GoStr, name: &GoStr) -> GoStr {
    if parent_path.as_bytes().is_empty() {
        name.clone()
    } else {
        parent_path.join(name)
    }
}

/// 预扫得到的一个条目
enum WimEntryKind {
    Directory,
    /// 普通文件：数据块的 SHA-1（全零 = 空文件）
    File {
        data_hash: [u8; 20],
    },
    /// 符号链接 / 目录联接：目标在归档内，按链接落地
    Link {
        target: GoStr,
    },
    /// 链接的目标在归档外（绝对路径，或者逃出归档根）：按普通文件落地，内容就是目标路径
    DetachedLink {
        target: GoStr,
    },
    /// 认不出的重解析点：按普通文件落地，内容是重解析数据
    ReparseFile {
        data_hash: [u8; 20],
    },
}

/// 预扫得到的一个条目
struct WimEntry {
    /// 含镜像前缀的完整路径
    path: GoStr,
    readonly: bool,
    size: u64,
    kind: WimEntryKind,
}

/// 重解析数据流里的替换名（UTF-16 单元）。流不带 REPARSE_DATA_BUFFER 的头：
/// [替换名偏移][替换名长度][显示名偏移][显示名长度][符号链接多 4 字节 flags][路径缓冲]。
/// 偏移与长度按字节计、必须落在路径缓冲内
fn reparse_substitute_name(reparse_data: &[u8], header_bytes: usize) -> Result<Vec<u16>, String> {
    let malformed = || "重解析点数据损坏".to_string();
    let substitute_offset = u16_at(reparse_data, 0).ok_or_else(malformed)? as usize;
    let substitute_len = u16_at(reparse_data, 2).ok_or_else(malformed)? as usize;
    let path_buffer = reparse_data
        .get(NAME_TABLE_BYTES + header_bytes..)
        .ok_or_else(malformed)?;
    let offset_odd = !substitute_offset.is_multiple_of(2);
    let within_buffer = substitute_len <= path_buffer.len()
        && substitute_offset <= path_buffer.len() - substitute_len;
    if offset_odd || !within_buffer {
        return Err(malformed());
    }
    Ok(
        path_buffer[substitute_offset..substitute_offset + substitute_len]
            .chunks_exact(2)
            .map(|unit| u16::from_le_bytes([unit[0], unit[1]]))
            .collect(),
    )
}

/// UTF-16 单元 → 字节串（孤立的代理项按替换字符处理）
fn units_to_bytes(units: &[u16]) -> GoStr {
    GoStr::from_utf8(String::from_utf16_lossy(units))
}

/// 去掉绝对路径的 NT 前缀：`\??\C:\…` → `C:\…`，`\??\UNC\server\share` → `\\server\share`
fn strip_nt_prefix(mut units: Vec<u16>) -> Vec<u16> {
    if units.starts_with(&NT_UNC_PREFIX) {
        units.drain(..NT_UNC_PREFIX.len());
        units.insert(0, BACKSLASH_UNIT);
    } else if units.starts_with(&NT_PATH_PREFIX) {
        units.drain(..NT_PATH_PREFIX.len());
    }
    units
}

/// 重解析数据流里的链接目标。符号链接 / 目录联接给出替换名，WSL 符号链接给出 UTF-8 路径；
/// 其余重解析点不是链接，返回 `None`
fn reparse_link_target(tag: u32, reparse_data: &[u8]) -> Result<Option<GoStr>, String> {
    let malformed = || "重解析点数据损坏".to_string();
    match tag {
        REPARSE_TAG_MOUNT_POINT => Ok(Some(units_to_bytes(&strip_nt_prefix(
            reparse_substitute_name(reparse_data, 0)?,
        )))),
        REPARSE_TAG_SYMLINK => {
            let substitute = reparse_substitute_name(reparse_data, SYMLINK_FLAGS_BYTES)?;
            let flags_bytes = reparse_data
                .get(NAME_TABLE_BYTES..NAME_TABLE_BYTES + SYMLINK_FLAGS_BYTES)
                .ok_or_else(malformed)?;
            let flags = u32::from_le_bytes([
                flags_bytes[0],
                flags_bytes[1],
                flags_bytes[2],
                flags_bytes[3],
            ]);
            if flags & SYMLINK_FLAG_RELATIVE != 0 {
                // 相对目标用的是 Windows 的反斜杠，换成 `/` 才是本机能用的链接
                let slash_units: Vec<u16> = substitute
                    .into_iter()
                    .map(|unit| {
                        if unit == BACKSLASH_UNIT {
                            SLASH_UNIT
                        } else {
                            unit
                        }
                    })
                    .collect();
                return Ok(Some(units_to_bytes(&slash_units)));
            }
            Ok(Some(units_to_bytes(&strip_nt_prefix(substitute))))
        }
        REPARSE_TAG_WSL_SYMLINK => {
            let version_bytes = reparse_data.get(..4).ok_or_else(malformed)?;
            let version = u32::from_le_bytes([
                version_bytes[0],
                version_bytes[1],
                version_bytes[2],
                version_bytes[3],
            ]);
            if version != WSL_SYMLINK_VERSION {
                return Ok(None);
            }
            let path_bytes = reparse_data[4..]
                .split(|&path_byte| path_byte == 0)
                .next()
                .unwrap_or_default();
            Ok(Some(GoStr::from_bytes(path_bytes)))
        }
        _ => Ok(None),
    }
}

/// 判定一个目录树节点的类型：重解析点先看（读它的数据块，SHA-1 由库校验），再看目录 / 文件
fn classify_entry(
    archive: &WimArchive,
    reader: &FileArchive<ArchiveSource>,
    path: &GoStr,
    entry: &Dentry<'_>,
    log: Option<&LogSink>,
) -> Result<WimEntryKind, EngineError> {
    if entry.attributes & ATTRIBUTE_ENCRYPTED != 0 {
        return Err(wim_error(format!(
            "暂不支持 EFS 加密的条目: {}",
            path.lossy_text()
        )));
    }
    if entry.attributes & ATTRIBUTE_REPARSE_POINT != 0 {
        let reparse_hash = entry
            .streams
            .iter()
            .find(|stream| stream.kind == StreamType::ReparsePoint)
            .map(|stream| stream.hash)
            .filter(|stream_hash| *stream_hash != EMPTY_HASH);
        if let Some(reparse_hash) = reparse_hash {
            let reparse_data = reader
                .read_blob(&reparse_hash)
                .map_err(|wim_err| wim_error(wim_detail(wim_err)))?;
            let tag = entry.reparse_fields().map_or(0, |(tag, ..)| tag);
            let link_target = reparse_link_target(tag, &reparse_data).map_err(wim_error)?;
            return Ok(match link_target {
                Some(target) => {
                    let clean_path = clean_entry_name(path);
                    if !is_unsafe_symlink_target(&clean_path, &target) {
                        WimEntryKind::Link { target }
                    } else {
                        if let Some(log) = log {
                            emit_log(
                                log.as_ref(),
                                format!(
                                    "链接的目标在归档外，按普通文件落地: {} -> {}",
                                    clean_path.lossy_text(),
                                    target.lossy_text()
                                ),
                            );
                        }
                        WimEntryKind::DetachedLink { target }
                    }
                }
                // 不是链接的重解析点：内容就是重解析数据
                None => WimEntryKind::ReparseFile {
                    data_hash: reparse_hash,
                },
            });
        }
    }
    if entry.is_directory() {
        return Ok(WimEntryKind::Directory);
    }
    let data_hash = entry
        .streams
        .iter()
        .find(|stream| stream.kind == StreamType::Data && stream.name.is_empty())
        .map_or(EMPTY_HASH, |stream| stream.hash);
    archive.blob_size(&data_hash)?;
    Ok(WimEntryKind::File { data_hash })
}

/// 预扫：逐镜像读目录树（SHA-1 由库校验）→ 判定类型 → 条目清单
fn collect_entries(
    archive: &WimArchive,
    log: Option<&LogSink>,
) -> Result<Vec<WimEntry>, EngineError> {
    let reader = archive.open_reader()?;
    let mut entries = Vec::new();
    let mut named_stream_count = 0u64;
    for (image_index, image_prefix) in archive.image_prefixes.iter().enumerate() {
        let metadata_bytes = reader
            .read_metadata(image_index as u32 + 1)
            .map_err(|wim_err| wim_error(wim_detail(wim_err)))?;
        let metadata =
            Metadata::parse(&metadata_bytes).map_err(|wim_err| wim_error(wim_detail(wim_err)))?;
        // 节点按先序排列：父节点的路径总在子节点之前算好
        let mut paths: Vec<GoStr> = Vec::with_capacity(metadata.nodes.len());
        for node in &metadata.nodes {
            let is_root = node.parent.is_none();
            let entry_name = decode_utf16(node.entry.name)?;
            let full_path = match node.parent {
                None => image_prefix.clone(),
                Some(parent_index) => child_path(&paths[parent_index], &entry_name),
            };
            paths.push(full_path.clone());
            if is_root {
                continue;
            }
            let kind = classify_entry(archive, &reader, &full_path, &node.entry, log)?;
            let size = match &kind {
                WimEntryKind::File { data_hash } | WimEntryKind::ReparseFile { data_hash } => {
                    archive.blob_size(data_hash)?
                }
                WimEntryKind::DetachedLink { target } => target.len() as u64,
                WimEntryKind::Directory | WimEntryKind::Link { .. } => 0,
            };
            named_stream_count += u64::from(
                node.entry
                    .streams
                    .iter()
                    .any(|stream| !stream.name.is_empty()),
            );
            entries.push(WimEntry {
                readonly: node.entry.attributes & ATTRIBUTE_READONLY != 0,
                path: full_path,
                size,
                kind,
            });
        }
    }
    if named_stream_count > 0
        && let Some(log) = log
    {
        emit_log(
            log.as_ref(),
            format!("命名数据流（ADS）不落地，已跳过 {named_stream_count} 个"),
        );
    }
    Ok(entries)
}

/// 文件数据的开读流闭包（每次各开一条流，共用查找表）
fn blob_opener(archive: Arc<WimArchive>, data_hash: [u8; 20], size: u64) -> EntryOpener {
    Arc::new(move || {
        let reader = archive.open_reader()?;
        Ok(Box::new(WimBlobReader::new(reader, data_hash, size)) as Box<dyn Read + Send>)
    })
}

/// 内存字节的开读流闭包（目标在归档外的链接：内容就是目标路径）
fn memory_opener(bytes: Vec<u8>) -> EntryOpener {
    Arc::new(move || Ok(Box::new(io::Cursor::new(bytes.clone())) as Box<dyn Read + Send>))
}

/// 空文件的开读流闭包
fn empty_opener() -> EntryOpener {
    Arc::new(|| Ok(Box::new(io::empty()) as Box<dyn Read + Send>))
}

/// 预扫全验：名字解码 / 路径安全 / 重名拒绝 → 条目清单
fn plan_wim_entries(
    archive: &Arc<WimArchive>,
    wim_entries: &[WimEntry],
    log: Option<&LogSink>,
) -> Result<Vec<ContainerEntry>, EngineError> {
    let mut registry = NameRegistry::new();
    let mut entries = Vec::with_capacity(wim_entries.len());
    for wim_entry in wim_entries {
        let raw_name = wim_entry.path.clone();
        let Some(clean_name) = decode_container_entry_name(&wim_entry.path, log)? else {
            continue;
        };
        let file_mode = if wim_entry.readonly {
            READONLY_FILE_MODE
        } else {
            DEFAULT_FILE_MODE
        };
        let entry = match &wim_entry.kind {
            WimEntryKind::Directory => {
                registry.register(&clean_name, ContainerEntryKind::Dir)?;
                ContainerEntry::dir(raw_name, clean_name)
            }
            WimEntryKind::Link { target } => {
                registry.register(&clean_name, ContainerEntryKind::File)?;
                ContainerEntry::symlink(raw_name, clean_name, target.clone())
            }
            WimEntryKind::File { data_hash } | WimEntryKind::ReparseFile { data_hash } => {
                registry.register(&clean_name, ContainerEntryKind::File)?;
                let opener = if wim_entry.size == 0 {
                    empty_opener()
                } else {
                    blob_opener(archive.clone(), *data_hash, wim_entry.size)
                };
                let mut entry = ContainerEntry::file(raw_name, clean_name, file_mode, opener);
                entry.size = wim_entry.size;
                entry
            }
            WimEntryKind::DetachedLink { target } => {
                registry.register(&clean_name, ContainerEntryKind::File)?;
                let mut entry = ContainerEntry::file(
                    raw_name,
                    clean_name,
                    DEFAULT_FILE_MODE,
                    memory_opener(target.as_bytes().to_vec()),
                );
                entry.size = wim_entry.size;
                entry
            }
        };
        entries.push(entry);
    }
    Ok(entries)
}

/// 条目读流：按段读数据块，读到尾时校验 SHA-1
struct WimBlobReader {
    reader: FileArchive<ArchiveSource>,
    data_hash: [u8; 20],
    /// 在整个数据块里读到的位置
    position: u64,
    size: u64,
    /// 当前已解出的一段
    span: Vec<u8>,
    span_position: usize,
    digest: Sha1,
}

impl WimBlobReader {
    fn new(reader: FileArchive<ArchiveSource>, data_hash: [u8; 20], size: u64) -> Self {
        WimBlobReader {
            reader,
            data_hash,
            position: 0,
            size,
            span: Vec::new(),
            span_position: 0,
            digest: Sha1::new(),
        }
    }
}

impl Read for WimBlobReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.span_position >= self.span.len() {
            if self.position >= self.size {
                let actual_hash: [u8; 20] = self.digest.clone().finalize().into();
                if self.data_hash != EMPTY_HASH && actual_hash != self.data_hash {
                    return Err(failure_io(wim_detail(ParseError::InvalidResourceHash)));
                }
                return Ok(0);
            }
            let span_end = self.position.saturating_add(BLOB_SPAN_BYTES).min(self.size);
            let span = self
                .reader
                .read_blob_range(&self.data_hash, self.position..span_end)
                .map_err(|wim_err| failure_io(wim_detail(wim_err)))?;
            if span.len() as u64 != span_end - self.position {
                return Err(failure_io(TRUNCATED_DETAIL.to_string()));
            }
            self.digest.update(&span);
            self.span = span;
            self.span_position = 0;
        }
        let copy_len = buf.len().min(self.span.len() - self.span_position);
        buf[..copy_len]
            .copy_from_slice(&self.span[self.span_position..self.span_position + copy_len]);
        self.span_position += copy_len;
        self.position += copy_len as u64;
        Ok(copy_len)
    }
}

/// wim 解压入口：打开 → 预扫全验 → 智能解压定根 → 线程池解出（各条目各开各的流）
pub fn extract_wim(
    source: &ArchiveSource,
    options: &ExtractOptions,
    log: Logger,
) -> Result<ExtractStats, EngineError> {
    let archive = Arc::new(open_wim(source)?);
    let wim_entries = collect_entries(&archive, log.as_ref())?;
    let entries = plan_wim_entries(&archive, &wim_entries, log.as_ref())?;
    let worker_count = options.jobs.clamp(1, EXTRACT_MAX_WORKERS);
    extract_container_entries(source, options, entries, worker_count, log)
}

/// wim 完整性校验：文件数据逐条读到尾验 SHA-1（链接的数据块在预扫时已验），不写盘。
/// 头都读不出（伪头 / 截断 / 分卷）同样是判定失败而不是 error_info
pub fn test_wim(source: &ArchiveSource) -> Result<TestReport, EngineError> {
    let archive = match open_wim(source).map(Arc::new) {
        Ok(opened) => opened,
        Err(EngineError::Message(open_err)) => {
            return Ok(TestReport {
                format: Format::Wim.name(),
                tested_entries: 0,
                failures: vec![open_err],
            });
        }
        Err(cancelled @ EngineError::Cancelled) => return Err(cancelled),
    };
    let wim_entries = match collect_entries(&archive, None) {
        Ok(collected) => collected,
        Err(EngineError::Message(scan_err)) => {
            return Ok(TestReport {
                format: Format::Wim.name(),
                tested_entries: 0,
                failures: vec![scan_err],
            });
        }
        Err(cancelled @ EngineError::Cancelled) => return Err(cancelled),
    };
    let mut tested_entries = 0i64;
    let mut failures = Vec::new();
    for wim_entry in &wim_entries {
        if cancel::is_cancel_requested() {
            return Err(EngineError::Cancelled);
        }
        let failure_text = match &wim_entry.kind {
            WimEntryKind::Directory => continue,
            // 数据块在预扫时已经验过 SHA-1
            WimEntryKind::Link { .. } | WimEntryKind::DetachedLink { .. } => None,
            WimEntryKind::File { data_hash } | WimEntryKind::ReparseFile { data_hash } => {
                let mut reader =
                    WimBlobReader::new(archive.open_reader()?, *data_hash, wim_entry.size);
                let mut cancel_aware = CancelAwareReader::new(&mut reader);
                match cancel::drain(&mut cancel_aware) {
                    Ok(_) => None,
                    Err(copy_err) if cancel::is_cancel_error(&copy_err) => {
                        return Err(EngineError::Cancelled);
                    }
                    Err(copy_err) => Some(super::stream::describe_stream_error(&copy_err)),
                }
            }
        };
        match failure_text {
            None => tested_entries += 1,
            Some(text) => failures.push(format!(
                "数据校验失败: {}: {text}",
                wim_entry.path.lossy_text()
            )),
        }
    }
    Ok(TestReport {
        format: Format::Wim.name(),
        tested_entries,
        failures,
    })
}

/// 列出 wim 内容（不解压）：目录补尾斜杠；多镜像按「N-镜像名/」前缀平铺
pub fn list_wim(source: &ArchiveSource) -> Result<ArchiveListing, EngineError> {
    let archive = open_wim(source)?;
    let wim_entries = collect_entries(&archive, None)?;
    let entries = wim_entries
        .iter()
        .map(|wim_entry| ArchiveEntry {
            name: directory_listing_name(
                &wim_entry.path,
                matches!(wim_entry.kind, WimEntryKind::Directory),
            ),
            size: wim_entry.size as i64,
            compressed_size: 0,
            is_dir: matches!(wim_entry.kind, WimEntryKind::Directory),
            encrypted: false,
        })
        .collect();
    Ok(ArchiveListing {
        format: Format::Wim,
        comment: GoStr::default(),
        entries,
    })
}
