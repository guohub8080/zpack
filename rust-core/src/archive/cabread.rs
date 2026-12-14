//! cab（Microsoft Cabinet）读取：容器头自写，文件夹的压缩算法交给成熟 crate
//! （MSZIP → flate2，LZX / Quantum → ms-compress）。
//!
//! 这是 `core/cab.go` 的移植，三处比 Go 多做对的：
//! - Quantum 文件夹能解了（Go 报「暂不支持」）
//! - 跨柜多卷能续了（Go 遇到 `iFolder` 的特殊值直接报「暂不支持」）。续接规则照 7-Zip：
//!   柜里带「从上一柜续来」标记的文件条目，说明本柜首文件夹接着上一柜的末文件夹；
//!   柜的末文件夹读完了就接到下一柜的首文件夹
//! - 文件属性位 0x80 是「文件名是 UTF-8」、0x10 是目录（Go 把 0x80 读成「目录名 \0 文件名」，
//!   带该标记的文件名会串进下一条记录的字节）
//!
//! 文件夹的数据只解一次：解出的字节留在内存里（超过上限溢写临时文件，落点由 `--temp-dir`
//! 指定），同一文件夹里的文件共用；未压缩的文件夹不经这一道，直接从柜里读。

use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use flate2::{Decompress, FlushDecompress, Status};
use ms_compress::lzx::CabinetLzxDecoder;
use ms_compress::quantum::QuantumDecoder;

use super::cancel::{self, CancelAwareReader};
use super::common::{
    LogSink, clean_entry_name, decode_entry_name, is_unsafe_entry_path, to_slash_name,
};
use super::container::{
    ContainerEntry, ContainerEntryKind, EntryOpener, NameRegistry, directory_listing_name,
    extract_container_entries,
};
use super::format::Format;
use super::source::{ArchiveSource, read_fill};
use super::stream::StreamFailure;
use super::{
    ArchiveEntry, ArchiveListing, EngineError, ExtractOptions, ExtractStats, Logger, TestReport,
};
use crate::contract::gopath;
use crate::contract::gostr::GoStr;
use crate::contract::gotext;

/// CFHEADER 的字节数（签名到 iCabinet）
const CABINET_HEADER_BYTES: u64 = 36;

/// CFFOLDER 记录的字节数
const FOLDER_RECORD_BYTES: u64 = 8;

/// CFFILE 记录的固定部分（名字跟在后面，`\0` 结尾）
const FILE_RECORD_BYTES: u64 = 16;

/// CFDATA 块头的字节数（校验和 + 压缩尺寸 + 解出尺寸）
const DATA_BLOCK_HEADER_BYTES: u64 = 8;

/// CFHEADER.flags：带上一柜的名字 / 带下一柜的名字 / 带保留区
const FLAG_PREV_CABINET: u16 = 0x0001;
const FLAG_NEXT_CABINET: u16 = 0x0002;
const FLAG_RESERVE_PRESENT: u16 = 0x0004;

/// CFFOLDER.typeCompress 低位的四个算法
const METHOD_NONE: u16 = 0x0000;
const METHOD_MSZIP: u16 = 0x0001;
const METHOD_QUANTUM: u16 = 0x0002;
const METHOD_LZX: u16 = 0x0003;

/// LZX / Quantum 合法的窗口位数（typeCompress 的高字节）
const LZX_WINDOW_BITS_RANGE: std::ops::RangeInclusive<u8> = 15..=21;
const QUANTUM_WINDOW_BITS_RANGE: std::ops::RangeInclusive<u8> = 10..=21;

/// CFFILE.iFolder 的特殊值：文件从上一柜续来 / 续到下一柜 / 两头都续
const FOLDER_CONTINUED_FROM_PREV: u16 = 0xFFFD;
const FOLDER_CONTINUED_TO_NEXT: u16 = 0xFFFE;
const FOLDER_CONTINUED_BOTH_WAYS: u16 = 0xFFFF;

/// CFFILE.attribs 的相关位：只读 / 目录 / 文件名是 UTF-8
const ATTRIBUTE_READONLY: u16 = 0x0001;
const ATTRIBUTE_DIRECTORY: u16 = 0x0010;
const ATTRIBUTE_NAME_IS_UTF8: u16 = 0x0080;

/// 一个数据块解出的上限（32K）
const BLOCK_OUTPUT_MAX: usize = 32_768;

/// MSZIP 块的签名（`CK`）
const MSZIP_SIGNATURE: [u8; 2] = *b"CK";

/// MSZIP 每块的预置字典：前一块输出的尾部 32K
const MSZIP_DICTIONARY_BYTES: usize = 32_768;

/// 一个文件夹留在内存里的上限，超过就溢写临时文件
const FOLDER_MEMORY_LIMIT_BYTES: usize = 64 << 20;

/// 条目读流每次触发解码的推进量（解到读位置之后这么多字节为止；取消请求在两次推进之间生效）
const READ_AHEAD_BYTES: u64 = 256 << 10;

/// 一套柜最多追多少柜（坏的链接成环时兜底）
const MAX_CABINETS: usize = 4096;

/// 头里名字串的字节上限（7-Zip 同款）
const NAME_BYTES_MAX: usize = 1 << 13;

/// 只读属性映射的权限位 / 其余文件的权限位
const READONLY_FILE_MODE: u32 = 0o444;
const DEFAULT_FILE_MODE: u32 = 0o644;

/// 解压并行度上限
const EXTRACT_MAX_WORKERS: usize = 32;

/// 溢写临时文件的命名序号（同一进程内唯一）
static SPILL_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// `core/cab.go` 的错误前缀：「无法读取 cab 归档: <细节>」
fn cab_error(detail: impl std::fmt::Display) -> EngineError {
    EngineError::Message(format!("无法读取 cab 归档: {detail}"))
}

/// 读到源尾还不满：文件被截断
fn truncated_error() -> EngineError {
    cab_error("归档不完整（数据被截断）")
}

/// 读流上的失败：文案已是中文要点，出口处原样透出
fn failure_io(failure_text: String) -> io::Error {
    io::Error::other(StreamFailure { text: failure_text })
}

/// 小端 16 位
fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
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

/// 文件夹的压缩算法与窗口参数（`typeCompress` 的解码结果；续接的段必须与首段一致）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FolderMethod {
    /// 不压缩：数据块原样就是解出的字节
    None,
    /// MSZIP：每块一条独立的 deflate 流，预置字典是前一块输出的尾部 32K
    MsZip,
    Lzx {
        window_bits: u8,
    },
    Quantum {
        window_bits: u8,
    },
}

impl FolderMethod {
    fn parse(type_compress: u16) -> Result<Self, String> {
        let window_bits = (type_compress >> 8) as u8;
        match type_compress & 0x000F {
            METHOD_NONE => Ok(Self::None),
            METHOD_MSZIP => Ok(Self::MsZip),
            METHOD_LZX if LZX_WINDOW_BITS_RANGE.contains(&window_bits) => {
                Ok(Self::Lzx { window_bits })
            }
            METHOD_QUANTUM if QUANTUM_WINDOW_BITS_RANGE.contains(&window_bits) => {
                Ok(Self::Quantum { window_bits })
            }
            METHOD_LZX => Err(format!(
                "无法读取 cab 归档: LZX 窗口位数非法: {window_bits}"
            )),
            METHOD_QUANTUM => Err(format!(
                "无法读取 cab 归档: Quantum 窗口位数非法: {window_bits}"
            )),
            unknown_method => Err(format!("暂不支持的 cab 压缩算法: {unknown_method}")),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::None => "NONE",
            Self::MsZip => "MSZIP",
            Self::Lzx { .. } => "LZX",
            Self::Quantum { .. } => "Quantum",
        }
    }
}

/// 一个柜的文件夹记录（CFFOLDER）
#[derive(Clone, Copy)]
struct FolderRecord {
    first_block_offset: u32,
    block_count: u16,
    type_compress: u16,
}

/// 一个柜的文件记录（CFFILE）
struct FileRecord {
    size: u32,
    folder_offset: u32,
    folder_index: u16,
    attributes: u16,
    name: GoStr,
}

/// 一个柜解析出来的头
struct CabinetHeader {
    set_id: u16,
    cabinet_number: u16,
    /// 每个数据块头的保留字节数（cbCFData）
    data_reserve: u64,
    folders: Vec<FolderRecord>,
    files: Vec<FileRecord>,
    /// 上一柜 / 下一柜的文件名（盘标不读，用不上）
    prev_cabinet: Option<GoStr>,
    next_cabinet: Option<GoStr>,
}

/// 柜数据的定点读：打开的归档源（可能是 .001 分卷拼接）与按路径再开的普通文件各一份
trait CabinetReader: Send {
    fn size(&self) -> u64;
    fn read_at(&mut self, buf: &mut [u8], offset: u64) -> io::Result<usize>;
}

impl CabinetReader for ArchiveSource {
    fn size(&self) -> u64 {
        ArchiveSource::size(self)
    }

    fn read_at(&mut self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        ArchiveSource::read_at(self, buf, offset)
    }
}

/// 按路径打开的普通柜文件
struct FileCabinetReader(File);

impl CabinetReader for FileCabinetReader {
    fn size(&self) -> u64 {
        self.0
            .metadata()
            .map(|file_info| file_info.len())
            .unwrap_or(0)
    }

    fn read_at(&mut self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        self.0.seek(SeekFrom::Start(offset))?;
        read_fill(&mut self.0, buf)
    }
}

/// 打开柜文件的失败文案（对齐 Go 的 `fs.PathError`）
fn open_cabinet_failed(os_path: &std::ffi::OsStr, open_err: &io::Error) -> String {
    gopath::go_path_error_os("open", os_path, open_err)
}

/// 定点读满；读到源尾还不满 = 文件被截断
fn read_exact_at(
    reader: &mut dyn CabinetReader,
    buf: &mut [u8],
    offset: u64,
) -> Result<(), EngineError> {
    let mut filled = 0usize;
    while filled < buf.len() {
        match reader.read_at(&mut buf[filled..], offset + filled as u64) {
            Ok(0) => return Err(truncated_error()),
            Ok(read_len) => filled += read_len,
            Err(io_err) if io_err.kind() == io::ErrorKind::Interrupted => {}
            Err(io_err) => return Err(cab_error(gopath::go_io_error_text(&io_err))),
        }
    }
    Ok(())
}

/// 从 `offset` 读一个 `\0` 结尾的名字串；返回名字与它占用的字节数（含结尾的 `\0`）
fn read_cstring(reader: &mut dyn CabinetReader, offset: u64) -> Result<(GoStr, u64), EngineError> {
    let mut name = Vec::new();
    let mut chunk = [0u8; 256];
    while name.len() < NAME_BYTES_MAX {
        let read_len = reader
            .read_at(&mut chunk, offset + name.len() as u64)
            .map_err(|io_err| cab_error(gopath::go_io_error_text(&io_err)))?;
        if read_len == 0 {
            return Err(truncated_error());
        }
        match chunk[..read_len].iter().position(|&byte| byte == 0) {
            Some(nul_pos) => {
                name.extend_from_slice(&chunk[..nul_pos]);
                let used = name.len() as u64 + 1;
                return Ok((GoStr::from_bytes(name), used));
            }
            None => name.extend_from_slice(&chunk[..read_len]),
        }
    }
    Err(cab_error("名字串超长"))
}

/// 解析一柜的头：CFHEADER → [保留区] → [上一柜 / 下一柜名字] → 文件夹表 → 文件表
fn parse_cabinet(reader: &mut dyn CabinetReader) -> Result<CabinetHeader, EngineError> {
    let mut header_bytes = [0u8; CABINET_HEADER_BYTES as usize];
    read_exact_at(reader, &mut header_bytes, 0)?;
    if header_bytes[..4] != *b"MSCF" {
        return Err(cab_error("魔数不符"));
    }
    let flags = u16_at(&header_bytes, 30);
    let folder_count = u16_at(&header_bytes, 26) as usize;
    let file_count = u16_at(&header_bytes, 28) as usize;
    let mut position = CABINET_HEADER_BYTES;
    let mut folder_reserve = 0u64;
    let mut data_reserve = 0u64;
    if flags & FLAG_RESERVE_PRESENT != 0 {
        let mut reserve_sizes = [0u8; 4];
        read_exact_at(reader, &mut reserve_sizes, position)?;
        folder_reserve = reserve_sizes[2] as u64;
        data_reserve = reserve_sizes[3] as u64;
        position += 4 + u16_at(&reserve_sizes, 0) as u64;
    }
    let mut prev_cabinet = None;
    if flags & FLAG_PREV_CABINET != 0 {
        let (name, used) = read_cstring(reader, position)?;
        position += used;
        let (_disk_label, used) = read_cstring(reader, position)?;
        position += used;
        prev_cabinet = Some(name);
    }
    let mut next_cabinet = None;
    if flags & FLAG_NEXT_CABINET != 0 {
        let (name, used) = read_cstring(reader, position)?;
        position += used;
        let (_disk_label, used) = read_cstring(reader, position)?;
        position += used;
        next_cabinet = Some(name);
    }

    let mut folders = Vec::with_capacity(folder_count);
    for _ in 0..folder_count {
        let mut record = [0u8; FOLDER_RECORD_BYTES as usize];
        read_exact_at(reader, &mut record, position)?;
        position += FOLDER_RECORD_BYTES + folder_reserve;
        folders.push(FolderRecord {
            first_block_offset: u32_at(&record, 0),
            block_count: u16_at(&record, 4),
            type_compress: u16_at(&record, 6),
        });
    }

    let mut files = Vec::with_capacity(file_count);
    let mut file_position = u32_at(&header_bytes, 16) as u64;
    for _ in 0..file_count {
        let mut record = [0u8; FILE_RECORD_BYTES as usize];
        read_exact_at(reader, &mut record, file_position)?;
        file_position += FILE_RECORD_BYTES;
        let (name, used) = read_cstring(reader, file_position)?;
        file_position += used;
        files.push(FileRecord {
            size: u32_at(&record, 0),
            folder_offset: u32_at(&record, 4),
            folder_index: u16_at(&record, 8),
            attributes: u16_at(&record, 14),
            name,
        });
    }
    Ok(CabinetHeader {
        set_id: u16_at(&header_bytes, 32),
        cabinet_number: u16_at(&header_bytes, 34),
        data_reserve,
        folders,
        files,
        prev_cabinet,
        next_cabinet,
    })
}

/// 柜链上的一柜
struct Cabinet {
    path: GoStr,
    header: CabinetHeader,
    /// 是不是用户打开的那个源（块数据从归档源读，而不是按路径再开）
    opened: bool,
}

/// 逻辑文件夹的一段：某个柜里的一个文件夹记录
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct FolderSegment {
    cabinet_index: usize,
    folder_index: usize,
}

/// 解出来的一个文件条目（跨柜续接时在两柜里重复登记的已并掉）
struct CabFile {
    /// 所在的逻辑文件夹；`None` = 首段在找不到的上一柜里
    folder: Option<usize>,
    offset: u64,
    size: u64,
    /// 目录条目（属性位 0x10）
    is_dir: bool,
    /// 文件名带 UTF-8 标记（属性位 0x80）
    name_is_utf8: bool,
    readonly: bool,
    name: GoStr,
}

/// 一套柜：单个 .cab，或跨柜多卷的整条链（上一柜在前）
struct CabSet {
    cabinets: Vec<Cabinet>,
    /// 逻辑文件夹的首段；`None` = 只知道它存在（后面的柜接着它），首段找不到
    logical_folders: Vec<Option<FolderSegment>>,
    files: Vec<CabFile>,
    /// 链首之前还有柜、但找不到（或者接不上）
    missing_prev: Option<GoStr>,
    /// 链尾之后还有柜、但找不到（或者接不上）
    missing_next: Option<GoStr>,
    /// 用户打开的归档源（首柜的块数据从这里再开流读）
    opened_stream: ArchiveSource,
    /// 按起始段缓存的解码链
    chains: Mutex<HashMap<FolderSegment, Arc<FolderChain>>>,
}

/// 按路径打开一柜并解析头
fn load_linked_cabinet(path: &GoStr) -> Result<CabinetHeader, EngineError> {
    let os_path = path.to_os_string();
    let opened = File::open(&os_path)
        .map_err(|open_err| cab_error(open_cabinet_failed(&os_path, &open_err)))?;
    parse_cabinet(&mut FileCabinetReader(opened))
}

/// `later` 是不是紧接着 `earlier` 的下一柜：同一套（setID 相同）且序号大 1
fn adjacent_in_set(earlier: &CabinetHeader, later: &CabinetHeader) -> bool {
    later.set_id == earlier.set_id && later.cabinet_number == earlier.cabinet_number.wrapping_add(1)
}

/// 打开一套柜：解析用户指的那一柜，再顺着头里的上一柜 / 下一柜名字把整条链补齐。
/// 链接指向的柜找不到或者接不上不算错——用到它的条目在解的时候才报「分卷缺失」
fn open_cabinet_set(source: &ArchiveSource) -> Result<CabSet, EngineError> {
    let mut opened_stream = source.open_stream()?;
    let opened_header = parse_cabinet(&mut opened_stream)?;
    let cabinet_dir = GoStr::from_utf8(gopath::dir(&source.display_path));
    let mut cabinets = vec![Cabinet {
        path: GoStr::from_utf8(source.display_path.clone()),
        header: opened_header,
        opened: true,
    }];

    let mut missing_prev: Option<GoStr> = None;
    while let Some(prev_name) = cabinets[0].header.prev_cabinet.clone() {
        let prev_path = cabinet_dir.join(&prev_name);
        let linked_header = if cabinets.len() < MAX_CABINETS
            && !cabinets.iter().any(|cabinet| cabinet.path == prev_path)
        {
            load_linked_cabinet(&prev_path)
        } else {
            // 链接成环（有的坏柜指向自己）或者柜数超限
            Err(truncated_error())
        };
        match linked_header {
            Ok(prev_header) if adjacent_in_set(&prev_header, &cabinets[0].header) => {
                cabinets.insert(
                    0,
                    Cabinet {
                        path: prev_path,
                        header: prev_header,
                        opened: false,
                    },
                );
            }
            _ => {
                missing_prev = Some(prev_path);
                break;
            }
        }
    }

    let mut missing_next: Option<GoStr> = None;
    while let Some(next_name) = cabinets
        .last()
        .and_then(|last_cabinet| last_cabinet.header.next_cabinet.clone())
    {
        let next_path = cabinet_dir.join(&next_name);
        let linked_header = if cabinets.len() < MAX_CABINETS
            && !cabinets.iter().any(|cabinet| cabinet.path == next_path)
        {
            load_linked_cabinet(&next_path)
        } else {
            Err(truncated_error())
        };
        match linked_header {
            Ok(next_header)
                if adjacent_in_set(
                    &cabinets.last().expect("柜链至少有用户打开的那一柜").header,
                    &next_header,
                ) =>
            {
                cabinets.push(Cabinet {
                    path: next_path,
                    header: next_header,
                    opened: false,
                });
            }
            _ => {
                missing_next = Some(next_path);
                break;
            }
        }
    }
    build_cabinet_set(cabinets, missing_prev, missing_next, opened_stream)
}

/// 把各柜的文件夹记录并成逻辑文件夹、文件条目并上重复登记：
/// 柜里带「从上一柜续来」标记的文件，说明本柜首文件夹接着上一柜的末文件夹（7-Zip 同款规则）
fn build_cabinet_set(
    cabinets: Vec<Cabinet>,
    missing_prev: Option<GoStr>,
    missing_next: Option<GoStr>,
    opened_stream: ArchiveSource,
) -> Result<CabSet, EngineError> {
    let mut logical_folders: Vec<Option<FolderSegment>> = Vec::new();
    // 每柜每个文件夹记录 → 全套归档范围内的文件夹序号；负数 = 首段在缺失的上一柜里
    let mut folder_ids: Vec<Vec<i64>> = Vec::with_capacity(cabinets.len());
    let mut running_index: i64 = 0;
    for (cabinet_index, cabinet) in cabinets.iter().enumerate() {
        let continues_previous = cabinet.header.files.iter().any(|file| {
            matches!(
                file.folder_index,
                FOLDER_CONTINUED_FROM_PREV | FOLDER_CONTINUED_BOTH_WAYS
            )
        });
        if continues_previous {
            running_index -= 1;
        }
        let start_index = running_index;
        running_index += cabinet.header.folders.len() as i64;
        let mut ids = Vec::with_capacity(cabinet.header.folders.len());
        for folder_index in 0..cabinet.header.folders.len() {
            let global_index = start_index + folder_index as i64;
            if global_index >= 0 {
                while logical_folders.len() <= global_index as usize {
                    logical_folders.push(None);
                }
                if logical_folders[global_index as usize].is_none() {
                    logical_folders[global_index as usize] = Some(FolderSegment {
                        cabinet_index,
                        folder_index,
                    });
                }
            }
            ids.push(global_index);
        }
        folder_ids.push(ids);
    }

    let mut files = Vec::new();
    let mut seen_files: HashSet<(usize, u64, u64, GoStr)> = HashSet::new();
    for (cabinet_index, cabinet) in cabinets.iter().enumerate() {
        let folder_count = cabinet.header.folders.len();
        for record in &cabinet.header.files {
            let is_dir = record.attributes & ATTRIBUTE_DIRECTORY != 0;
            let mut file = CabFile {
                folder: None,
                offset: record.folder_offset as u64,
                size: record.size as u64,
                is_dir,
                name_is_utf8: record.attributes & ATTRIBUTE_NAME_IS_UTF8 != 0,
                readonly: record.attributes & ATTRIBUTE_READONLY != 0,
                name: if is_dir {
                    strip_trailing_separators(&record.name)
                } else {
                    record.name.clone()
                },
            };
            if is_dir {
                files.push(file);
                continue;
            }
            let local_index = match record.folder_index {
                FOLDER_CONTINUED_FROM_PREV | FOLDER_CONTINUED_BOTH_WAYS => Some(0),
                FOLDER_CONTINUED_TO_NEXT => folder_count.checked_sub(1),
                plain_index if (plain_index as usize) < folder_count => Some(plain_index as usize),
                _ => None,
            }
            .ok_or_else(|| cab_error("文件夹索引越界"))?;
            let global_index = folder_ids[cabinet_index]
                .get(local_index)
                .copied()
                .ok_or_else(|| cab_error("文件夹索引越界"))?;
            file.folder = (global_index >= 0).then_some(global_index as usize);
            // 上一柜登记过的续接文件在这一柜重复出现：同一个逻辑文件夹、同一段数据，只留一条
            if let Some(logical_index) = file.folder {
                let seen_key = (logical_index, file.offset, file.size, file.name.clone());
                if !seen_files.insert(seen_key) {
                    continue;
                }
            }
            files.push(file);
        }
    }
    Ok(CabSet {
        cabinets,
        logical_folders,
        files,
        missing_prev,
        missing_next,
        opened_stream,
        chains: Mutex::new(HashMap::new()),
    })
}

/// 目录条目的名字去掉尾部的路径分隔符
fn strip_trailing_separators(name: &GoStr) -> GoStr {
    let mut bytes = name.as_bytes();
    while matches!(bytes.last(), Some(b'\\') | Some(b'/')) {
        bytes = &bytes[..bytes.len() - 1];
    }
    GoStr::from_bytes(bytes.to_vec())
}

impl CabSet {
    /// 这一柜的读流：用户打开的那柜从归档源再开一条，其余按路径开
    fn open_reader(&self, cabinet_index: usize) -> Result<Box<dyn CabinetReader>, String> {
        let cabinet = &self.cabinets[cabinet_index];
        if cabinet.opened {
            return self
                .opened_stream
                .open_stream()
                .map(|stream| Box::new(stream) as Box<dyn CabinetReader>);
        }
        let os_path = cabinet.path.to_os_string();
        File::open(&os_path)
            .map(FileCabinetReader)
            .map(|reader| Box::new(reader) as Box<dyn CabinetReader>)
            .map_err(|open_err| open_cabinet_failed(&os_path, &open_err))
    }

    /// 某个逻辑文件夹的解码链（按首段缓存，同一文件夹里的文件共用）
    fn folder_chain(self: &Arc<Self>, logical_index: usize) -> Result<Arc<FolderChain>, String> {
        let first = match self.logical_folders[logical_index] {
            Some(first) => first,
            None => return Err(self.missing_start_text()),
        };
        let first_record = self.cabinets[first.cabinet_index].header.folders[first.folder_index];
        let method = FolderMethod::parse(first_record.type_compress)?;
        let mut chains = self.chains.lock().expect("cab 解码链表的锁不该中毒");
        Ok(chains
            .entry(first)
            .or_insert_with(|| {
                Arc::new(FolderChain::new(
                    method,
                    first,
                    first_record.first_block_offset,
                ))
            })
            .clone())
    }

    /// 首段在缺失的上一柜里
    fn missing_start_text(&self) -> String {
        match &self.missing_prev {
            Some(prev_path) => {
                cab_error(format!("分卷缺失: {}", prev_path.lossy_text())).to_string()
            }
            None => cab_error("文件夹索引越界").to_string(),
        }
    }

    /// 数据到头了还没到条目的范围：多半是下一柜缺失，否则是条目的范围越过了文件夹的数据
    fn data_ended_text(&self) -> String {
        match &self.missing_next {
            Some(next_path) => {
                cab_error(format!("分卷缺失: {}", next_path.lossy_text())).to_string()
            }
            None => cab_error("条目越界").to_string(),
        }
    }

    /// `cabinet_index` 的末文件夹读完后能接上的段：下一柜的首文件夹（压缩参数还得对得上）
    fn continuation_after(
        &self,
        cabinet_index: usize,
        method: FolderMethod,
    ) -> Option<Result<FolderSegment, String>> {
        let next_index = cabinet_index + 1;
        let next_cabinet = self.cabinets.get(next_index)?;
        let first_record = next_cabinet.header.folders.first()?;
        match FolderMethod::parse(first_record.type_compress) {
            Ok(next_method) if next_method == method => Some(Ok(FolderSegment {
                cabinet_index: next_index,
                folder_index: 0,
            })),
            Ok(_) => Some(Err(format!(
                "无法读取 cab 归档: 分卷的压缩参数不一致: {}",
                next_cabinet.path.lossy_text()
            ))),
            Err(failure_text) => Some(Err(failure_text)),
        }
    }
}

/// 逻辑文件夹里的一段原始数据（未压缩的文件夹用：直接从柜里读，不落第二份）
struct StoredBlock {
    /// 这一块在逻辑文件夹里的起始偏移
    start: u64,
    cabinet_index: usize,
    data_offset: u64,
    data_len: u64,
}

/// 解出的数据：先留在内存里，超过 [`FOLDER_MEMORY_LIMIT_BYTES`] 就转存临时文件
enum DecodedStore {
    Memory(Vec<u8>),
    Spill {
        path: PathBuf,
        /// 只在 Drop 之后的瞬间才是 `None`（先关句柄再删文件——Windows 上「关闭先于删除」）
        file: Option<File>,
        length: u64,
    },
}

impl DecodedStore {
    fn len(&self) -> u64 {
        match self {
            Self::Memory(buffer) => buffer.len() as u64,
            Self::Spill { length, .. } => *length,
        }
    }

    fn append(&mut self, bytes: &[u8], temp_dir: &str) -> io::Result<()> {
        if let Self::Memory(buffer) = self
            && buffer.len() + bytes.len() <= FOLDER_MEMORY_LIMIT_BYTES
        {
            buffer.extend_from_slice(bytes);
            return Ok(());
        }
        if let Self::Memory(buffer) = self {
            // 内存额度用完：已有的数据连同这一块一起转存到临时文件
            let (path, file) = create_spill_file(temp_dir)?;
            let existing = std::mem::take(buffer);
            *self = Self::Spill {
                path,
                file: Some(file),
                length: 0,
            };
            self.append(&existing, temp_dir)?;
        }
        let Self::Spill { path, file, length } = self else {
            unreachable!("上面刚转成临时文件")
        };
        let spill_file = file.as_mut().expect("溢写文件的句柄只在 Drop 时才取走");
        spill_file.seek(SeekFrom::End(0))?;
        spill_file.write_all(bytes).map_err(|io_err| {
            io::Error::other(format!(
                "写入临时文件失败: {}: {}",
                path.display(),
                gopath::go_io_error_text(&io_err)
            ))
        })?;
        *length += bytes.len() as u64;
        Ok(())
    }

    fn read_at(&mut self, position: u64, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Memory(buffer) => {
                let start = position as usize;
                if start >= buffer.len() {
                    return Ok(0);
                }
                let copy_len = buf.len().min(buffer.len() - start);
                buf[..copy_len].copy_from_slice(&buffer[start..start + copy_len]);
                Ok(copy_len)
            }
            Self::Spill { file, .. } => {
                let spill_file = file.as_mut().expect("溢写文件的句柄只在 Drop 时才取走");
                spill_file.seek(SeekFrom::Start(position))?;
                read_fill(spill_file, buf)
            }
        }
    }
}

impl Drop for DecodedStore {
    fn drop(&mut self) {
        if let Self::Spill { path, file, .. } = self {
            file.take();
            let _ = std::fs::remove_file(path);
        }
    }
}

/// 在 `temp_dir`（空串 = 系统临时目录）下独占新建一个溢写文件
fn create_spill_file(temp_dir: &str) -> io::Result<(PathBuf, File)> {
    let base_dir = if temp_dir.is_empty() {
        std::env::temp_dir()
    } else {
        PathBuf::from(temp_dir)
    };
    let spill_failed = |io_err: &io::Error| {
        io::Error::other(format!(
            "无法创建临时文件: {}: {}",
            base_dir.display(),
            gopath::go_io_error_text(io_err)
        ))
    };
    std::fs::create_dir_all(&base_dir).map_err(|io_err| spill_failed(&io_err))?;
    let nanos_stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since_epoch| since_epoch.as_nanos());
    for _ in 0..100 {
        let sequence = SPILL_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let candidate = base_dir.join(format!(
            "zpack-cab-{:x}-{nanos_stamp:x}-{sequence:x}.folder",
            std::process::id()
        ));
        match OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(io_err) if io_err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(io_err) => return Err(spill_failed(&io_err)),
        }
    }
    Err(spill_failed(&io::Error::new(
        io::ErrorKind::AlreadyExists,
        "临时文件名重试超限",
    )))
}

/// 一个文件夹的解码器（跨块、跨柜常驻：MSZIP 留着预置字典，LZX / Quantum 留着窗口）
enum FolderDecoder {
    MsZip { dictionary: Vec<u8> },
    Lzx(Box<CabinetLzxDecoder>),
    Quantum(Box<QuantumDecoder>),
}

impl FolderDecoder {
    fn new(method: FolderMethod) -> Self {
        match method {
            FolderMethod::None => unreachable!("未压缩的文件夹没有解码器"),
            FolderMethod::MsZip => Self::MsZip {
                dictionary: Vec::new(),
            },
            FolderMethod::Lzx { window_bits } => Self::Lzx(Box::new(
                CabinetLzxDecoder::new(window_bits).expect("窗口位数在解析算法时卡过范围"),
            )),
            FolderMethod::Quantum { window_bits } => Self::Quantum(Box::new(
                QuantumDecoder::new(window_bits).expect("窗口位数在解析算法时卡过范围"),
            )),
        }
    }

    /// 解一个数据块（`frame` = 块里的压缩数据，前面可能接着上一块的余量）；返回解出的字节数
    fn decode(
        &mut self,
        frame: &[u8],
        output: &mut [u8],
        has_history: bool,
    ) -> Result<usize, String> {
        match self {
            Self::MsZip { dictionary } => {
                let dictionary_slice = if has_history {
                    dictionary.as_slice()
                } else {
                    &[]
                };
                let written = decode_mszip_block(frame, output, dictionary_slice)?;
                dictionary.extend_from_slice(&output[..written]);
                if dictionary.len() > MSZIP_DICTIONARY_BYTES {
                    dictionary.drain(..dictionary.len() - MSZIP_DICTIONARY_BYTES);
                }
                Ok(written)
            }
            Self::Lzx(decoder) => {
                decoder
                    .decompress_frame(frame, output)
                    .map_err(|_| String::from("无法读取 cab 归档: LZX 解压失败"))?;
                Ok(output.len())
            }
            Self::Quantum(decoder) => {
                decoder
                    .decompress_frame(frame, output)
                    .map_err(|_| String::from("无法读取 cab 归档: Quantum 解压失败"))?;
                Ok(output.len())
            }
        }
    }
}

/// MSZIP 的一个数据块：`CK` 签名 + 一条 raw deflate 流，预置字典是前一块输出的尾部 32K。
/// 流必须正好解满 `output`（块的解出尺寸）
fn decode_mszip_block(frame: &[u8], output: &mut [u8], dictionary: &[u8]) -> Result<usize, String> {
    if frame.len() < MSZIP_SIGNATURE.len() || frame[..MSZIP_SIGNATURE.len()] != MSZIP_SIGNATURE {
        return Err(cab_error("MSZIP 块签名不符").to_string());
    }
    let deflate_input = &frame[MSZIP_SIGNATURE.len()..];
    let mut decompressor = Decompress::new(false);
    if !dictionary.is_empty() {
        decompressor
            .set_dictionary(dictionary)
            .map_err(|_| cab_error("MSZIP 解压失败（预置字典非法）").to_string())?;
    }
    let mut input_pos = 0usize;
    let mut written = 0usize;
    let status = loop {
        if input_pos >= deflate_input.len() {
            return Err(cab_error("MSZIP 解压失败（压缩数据不完整）").to_string());
        }
        let consumed_before = decompressor.total_in();
        let produced_before = decompressor.total_out();
        let status = decompressor
            .decompress(
                &deflate_input[input_pos..],
                &mut output[written..],
                FlushDecompress::None,
            )
            .map_err(|_| cab_error("MSZIP 解压失败（数据损坏）").to_string())?;
        let consumed = (decompressor.total_in() - consumed_before) as usize;
        let produced = (decompressor.total_out() - produced_before) as usize;
        input_pos += consumed;
        written += produced;
        match status {
            Status::StreamEnd => break status,
            Status::Ok | Status::BufError if written >= output.len() => {
                // 输出已满：流必须正好在这里结束
                let mut probe = [0u8; 1];
                return match decompressor.decompress(
                    &deflate_input[input_pos..],
                    &mut probe,
                    FlushDecompress::Finish,
                ) {
                    Ok(Status::StreamEnd) => Ok(written),
                    _ => Err(cab_error("MSZIP 解压失败（解出的数据超出声明尺寸）").to_string()),
                };
            }
            Status::Ok | Status::BufError if consumed == 0 && produced == 0 => {
                return Err(cab_error("MSZIP 解压失败（数据损坏）").to_string());
            }
            Status::Ok | Status::BufError => {}
        }
    };
    debug_assert_eq!(status, Status::StreamEnd);
    if written != output.len() {
        return Err(cab_error("MSZIP 解压失败（解出的尺寸与声明不符）").to_string());
    }
    Ok(written)
}

/// 一条解码链：从逻辑文件夹的首段起，柜的末文件夹读完后接到下一柜的首文件夹
struct FolderChain {
    method: FolderMethod,
    state: Mutex<ChainState>,
}

/// 读到哪一段的哪一块
struct SegmentCursor {
    segment: FolderSegment,
    next_block: usize,
    block_offset: u64,
}

enum ChainData {
    /// 未压缩：记下每一块在柜里的位置，读的时候直接从柜里取
    Stored(Vec<StoredBlock>),
    /// 压缩的：解出的数据 + 常驻解码器
    Decoded {
        store: DecodedStore,
        decoder: Option<FolderDecoder>,
        /// 已经成功解过至少一块（MSZIP 的预置字典、LZX / Quantum 的历史窗口这时才管用）
        has_history: bool,
    },
}

struct ChainState {
    data: ChainData,
    cursor: SegmentCursor,
    /// 「续到下一柜」的标记块留下的压缩数据，接到下一块的前面
    pending_input: Vec<u8>,
    /// 这条链出过的错：之后的读取直接报它
    failure: Option<String>,
    reader: Option<(usize, Box<dyn CabinetReader>)>,
}

impl SegmentCursor {
    fn start(segment: FolderSegment, set: &CabSet) -> Self {
        let first_block_offset = set.cabinets[segment.cabinet_index].header.folders
            [segment.folder_index]
            .first_block_offset;
        SegmentCursor {
            segment,
            next_block: 0,
            block_offset: first_block_offset as u64,
        }
    }
}

impl ChainState {
    fn reader_for(
        &mut self,
        set: &CabSet,
        cabinet_index: usize,
    ) -> Result<&mut dyn CabinetReader, String> {
        if self
            .reader
            .as_ref()
            .is_none_or(|(current, _)| *current != cabinet_index)
        {
            self.reader = Some((cabinet_index, set.open_reader(cabinet_index)?));
        }
        Ok(self
            .reader
            .as_mut()
            .map(|(_, reader)| reader.as_mut())
            .expect("上面刚放进读流"))
    }

    fn advance(
        &mut self,
        set: &CabSet,
        method: FolderMethod,
        temp_dir: &str,
    ) -> Result<bool, String> {
        loop {
            let segment = self.cursor.segment;
            let header = &set.cabinets[segment.cabinet_index].header;
            let record = header.folders[segment.folder_index];
            if self.cursor.next_block >= record.block_count as usize {
                let continuation = (segment.folder_index + 1 == header.folders.len())
                    .then(|| set.continuation_after(segment.cabinet_index, method))
                    .flatten();
                match continuation {
                    Some(Ok(next_segment)) => {
                        self.cursor = SegmentCursor::start(next_segment, set);
                    }
                    Some(Err(failure_text)) => return Err(failure_text),
                    None => return Ok(false),
                }
                continue;
            }
            let block_offset = self.cursor.block_offset;
            self.cursor.next_block += 1;
            let mut block_header = [0u8; DATA_BLOCK_HEADER_BYTES as usize];
            let reader_size = {
                let reader = self.reader_for(set, segment.cabinet_index)?;
                read_exact_at(reader, &mut block_header, block_offset)
                    .map_err(|read_err| read_err.to_string())?;
                reader.size()
            };
            let packed_len = u16_at(&block_header, 4) as u64;
            let unpacked_len = u16_at(&block_header, 6) as usize;
            let data_offset = block_offset + DATA_BLOCK_HEADER_BYTES + header.data_reserve;
            self.cursor.block_offset = data_offset + packed_len;
            if data_offset + packed_len > reader_size {
                return Err(truncated_error().to_string());
            }
            if matches!(self.data, ChainData::Stored(_)) {
                let ChainData::Stored(blocks) = &mut self.data else {
                    unreachable!("上面刚判过是未压缩文件夹")
                };
                let start = blocks
                    .last()
                    .map_or(0, |block| block.start + block.data_len);
                blocks.push(StoredBlock {
                    start,
                    cabinet_index: segment.cabinet_index,
                    data_offset,
                    data_len: packed_len,
                });
                return Ok(true);
            }
            if unpacked_len > BLOCK_OUTPUT_MAX {
                return Err(cab_error(format!("数据块的解出尺寸非法: {unpacked_len}")).to_string());
            }
            let mut frame = std::mem::take(&mut self.pending_input);
            let pending_len = frame.len();
            frame.resize(pending_len + packed_len as usize, 0);
            {
                let reader = self.reader_for(set, segment.cabinet_index)?;
                read_exact_at(reader, &mut frame[pending_len..], data_offset)
                    .map_err(|read_err| read_err.to_string())?;
            }
            if unpacked_len == 0 {
                self.pending_input = frame;
                continue;
            }
            return self
                .decode_frame(&frame, unpacked_len, method, temp_dir)
                .map(|()| true);
        }
    }

    fn decode_frame(
        &mut self,
        frame: &[u8],
        output_len: usize,
        method: FolderMethod,
        temp_dir: &str,
    ) -> Result<(), String> {
        let ChainData::Decoded {
            store,
            decoder,
            has_history,
        } = &mut self.data
        else {
            unreachable!("未压缩的文件夹走不到解码")
        };
        if decoder.is_none() {
            *decoder = Some(FolderDecoder::new(method));
        }
        let active_decoder = decoder.as_mut().expect("上面刚建好解码器");
        let mut output = vec![0u8; output_len];
        let written = active_decoder.decode(frame, &mut output, *has_history)?;
        *has_history = true;
        if written != output_len {
            return Err(cab_error(format!(
                "{} 解压失败（解出的尺寸与声明不符）",
                method.name()
            ))
            .to_string());
        }
        store
            .append(&output, temp_dir)
            .map_err(|store_err| store_err.to_string())?;
        Ok(())
    }
}

impl FolderChain {
    fn new(method: FolderMethod, first: FolderSegment, first_block_offset: u32) -> Self {
        let data = match method {
            FolderMethod::None => ChainData::Stored(Vec::new()),
            _ => ChainData::Decoded {
                store: DecodedStore::Memory(Vec::new()),
                decoder: None,
                has_history: false,
            },
        };
        FolderChain {
            method,
            state: Mutex::new(ChainState {
                data,
                cursor: SegmentCursor {
                    segment: first,
                    next_block: 0,
                    block_offset: first_block_offset as u64,
                },
                pending_input: Vec::new(),
                failure: None,
                reader: None,
            }),
        }
    }

    fn lock_state(&self) -> MutexGuard<'_, ChainState> {
        self.state.lock().expect("cab 文件夹的解码状态锁不该中毒")
    }

    fn decoded_len_of(state: &ChainState) -> u64 {
        match &state.data {
            ChainData::Stored(blocks) => blocks
                .last()
                .map_or(0, |block| block.start + block.data_len),
            ChainData::Decoded { store, .. } => store.len(),
        }
    }

    /// 这条链已经解出的字节数
    fn decoded_len(&self) -> u64 {
        Self::decoded_len_of(&self.lock_state())
    }

    /// 解到 `needed` 字节为止（到头为止）。这条链出过错就一直报那个错；
    /// 解码按块推进，取消请求在两块之间生效
    fn ensure_decoded(&self, set: &CabSet, needed: u64, temp_dir: &str) -> Result<(), io::Error> {
        let mut state = self.lock_state();
        if let Some(failure_text) = &state.failure {
            return Err(failure_io(failure_text.clone()));
        }
        while Self::decoded_len_of(&state) < needed {
            if cancel::is_cancel_requested() {
                return Err(cancel::checkpoint_error());
            }
            match state.advance(set, self.method, temp_dir) {
                Ok(true) => {}
                Ok(false) => break,
                Err(failure_text) => {
                    state.failure = Some(failure_text.clone());
                    return Err(failure_io(failure_text));
                }
            }
        }
        Ok(())
    }

    /// 从解出的数据里读一段（调用方保证 `position` 在已解出的范围内）
    fn read_decoded(&self, set: &CabSet, position: u64, buf: &mut [u8]) -> io::Result<usize> {
        let mut state = self.lock_state();
        // 未压缩的文件夹：块与块之间隔着块头，一次读只能读到所在块的末尾
        let stored_location = match &state.data {
            ChainData::Stored(blocks) => blocks
                .iter()
                .find(|block| position >= block.start && position < block.start + block.data_len)
                .map(|block| {
                    (
                        block.cabinet_index,
                        block.data_offset + (position - block.start),
                        (block.start + block.data_len - position) as usize,
                    )
                }),
            ChainData::Decoded { .. } => None,
        };
        match stored_location {
            Some((cabinet_index, file_offset, block_remaining)) => {
                let reader = state.reader_for(set, cabinet_index).map_err(failure_io)?;
                let clipped_len = buf.len().min(block_remaining);
                reader
                    .read_at(&mut buf[..clipped_len], file_offset)
                    .map_err(|io_err| failure_io(gopath::go_io_error_text(&io_err)))
            }
            None => match &mut state.data {
                ChainData::Stored(_) => Ok(0),
                ChainData::Decoded { store, .. } => store.read_at(position, buf),
            },
        }
    }
}

/// 条目读流：按需推进所属文件夹的解码，再从解出的数据里取
struct CabEntryReader {
    set: Arc<CabSet>,
    chain: Arc<FolderChain>,
    temp_dir: String,
    position: u64,
    end: u64,
}

impl Read for CabEntryReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.position >= self.end {
            return Ok(0);
        }
        let wanted_end = self.end.min(self.position + READ_AHEAD_BYTES);
        self.chain
            .ensure_decoded(&self.set, wanted_end, &self.temp_dir)?;
        let available = self.chain.decoded_len();
        if available <= self.position {
            // 到头了还没到条目的范围：下一柜缺失，或者条目的范围越过了文件夹的数据
            return Err(failure_io(self.set.data_ended_text()));
        }
        let copy_end = available
            .min(self.end)
            .min(self.position + buf.len() as u64);
        let read_len = self.chain.read_decoded(
            &self.set,
            self.position,
            &mut buf[..(copy_end - self.position) as usize],
        )?;
        self.position += read_len as u64;
        Ok(read_len)
    }
}

/// 开一条条目读流
fn open_entry_stream(
    set: &Arc<CabSet>,
    file_index: usize,
    temp_dir: &str,
) -> Result<Box<dyn Read + Send>, String> {
    let file = &set.files[file_index];
    let logical_index = file.folder.ok_or_else(|| set.missing_start_text())?;
    let chain = set.folder_chain(logical_index)?;
    Ok(Box::new(CabEntryReader {
        set: set.clone(),
        chain,
        temp_dir: temp_dir.to_string(),
        position: file.offset,
        end: file.offset + file.size,
    }))
}

/// 普通文件条目的开读流闭包
fn cab_entry_opener(set: Arc<CabSet>, file_index: usize, temp_dir: String) -> EntryOpener {
    Arc::new(move || open_entry_stream(&set, file_index, &temp_dir))
}

/// 空文件的开读流闭包（没有数据可读，不碰文件夹）
fn empty_opener() -> EntryOpener {
    Arc::new(|| Ok(Box::new(io::empty()) as Box<dyn Read + Send>))
}

/// 文件记录的名字：反斜杠归一 → 按 UTF 标记解码（没标记且不是 UTF-8 时按 GBK 尽力解码）
/// → 路径安全检查。失败文案沿用 Go 的「归档含不安全路径」
fn decoded_file_name(file: &CabFile, log: Option<&LogSink>) -> Result<GoStr, EngineError> {
    let slash_name = GoStr::from_bytes(to_slash_name(&file.name));
    let (decoded_name, converted) = decode_entry_name(&slash_name, file.name_is_utf8);
    if is_unsafe_entry_path(&slash_name) || is_unsafe_entry_path(&decoded_name) {
        return Err(format!("归档含不安全路径: {}", slash_name.lossy_text()).into());
    }
    if converted && let Some(log) = log {
        crate::contract::emit_log(
            log.as_ref(),
            format!(
                "条目名按 GBK 解码: {} -> {}",
                gotext::quote_bytes(&slash_name),
                gotext::quote_bytes(&decoded_name)
            ),
        );
    }
    Ok(decoded_name)
}

/// 预扫全验：名字解码 / 路径安全 / 重名拒绝 → 条目清单（目录直接落地，文件带开读流闭包）
fn plan_cab_entries(
    set: &Arc<CabSet>,
    options: &ExtractOptions,
    log: Option<&LogSink>,
) -> Result<Vec<ContainerEntry>, EngineError> {
    let mut registry = NameRegistry::new();
    let mut entries = Vec::with_capacity(set.files.len());
    for (file_index, file) in set.files.iter().enumerate() {
        let raw_name = GoStr::from_bytes(to_slash_name(&file.name));
        let clean_name = clean_entry_name(&decoded_file_name(file, log)?);
        if clean_name.is_empty() {
            continue;
        }
        let entry = if file.is_dir {
            registry.register(&clean_name, ContainerEntryKind::Dir)?;
            ContainerEntry::dir(raw_name, clean_name)
        } else {
            registry.register(&clean_name, ContainerEntryKind::File)?;
            let file_mode = if file.readonly {
                READONLY_FILE_MODE
            } else {
                DEFAULT_FILE_MODE
            };
            let opener = if file.size == 0 {
                empty_opener()
            } else {
                cab_entry_opener(set.clone(), file_index, options.temp_dir.clone())
            };
            let mut entry = ContainerEntry::file(raw_name, clean_name, file_mode, opener);
            entry.size = file.size;
            entry
        };
        entries.push(entry);
    }
    Ok(entries)
}

/// cab 解压入口：打开整套柜 → 预扫全验 → 智能解压定根 → 线程池解出
/// （同一文件夹里的文件共用一条解码链）
pub fn extract_cab(
    source: &ArchiveSource,
    options: &ExtractOptions,
    log: Logger,
) -> Result<ExtractStats, EngineError> {
    let set = Arc::new(open_cabinet_set(source)?);
    let entries = plan_cab_entries(&set, options, log.as_ref())?;
    let worker_count = options.jobs.clamp(1, EXTRACT_MAX_WORKERS);
    extract_container_entries(source, options, entries, worker_count, log)
}

/// cab 完整性校验：逐条解码读到尾，不写盘（柜没有逐文件的校验和，解得完、尺寸对得上就算过）。
/// 头都读不出（伪头 / 截断）同样是判定失败而不是 error_info
pub fn test_cab(source: &ArchiveSource) -> Result<TestReport, EngineError> {
    let set = match open_cabinet_set(source) {
        Ok(opened) => Arc::new(opened),
        Err(EngineError::Message(open_err)) => {
            return Ok(TestReport {
                format: Format::Cab.name(),
                tested_entries: 0,
                failures: vec![open_err],
            });
        }
        Err(cancelled @ EngineError::Cancelled) => return Err(cancelled),
    };
    let mut tested_entries = 0i64;
    let mut failures = Vec::new();
    for (file_index, file) in set.files.iter().enumerate() {
        if cancel::is_cancel_requested() {
            return Err(EngineError::Cancelled);
        }
        if file.is_dir {
            continue;
        }
        // 空文件没有数据可验，计为通过
        let failure_text = if file.size == 0 {
            None
        } else {
            match open_entry_stream(&set, file_index, "") {
                Err(open_err) => Some(open_err),
                Ok(mut reader) => {
                    let mut cancel_aware = CancelAwareReader::new(reader.as_mut());
                    match cancel::drain(&mut cancel_aware) {
                        Ok(_) => None,
                        Err(copy_err) if cancel::is_cancel_error(&copy_err) => {
                            return Err(EngineError::Cancelled);
                        }
                        Err(copy_err) => Some(super::stream::describe_stream_error(&copy_err)),
                    }
                }
            }
        };
        match failure_text {
            None => tested_entries += 1,
            Some(text) => failures.push(format!(
                "数据校验失败: {}: {text}",
                GoStr::from_bytes(to_slash_name(&file.name)).lossy_text()
            )),
        }
    }
    Ok(TestReport {
        format: Format::Cab.name(),
        tested_entries,
        failures,
    })
}

/// 列出 cab 内容（不解压）：目录补尾斜杠；跨柜续接时重复登记的文件只列一次。
/// 压缩尺寸是按文件夹算的，分不出逐条的，记 0
pub fn list_cab(source: &ArchiveSource) -> Result<ArchiveListing, EngineError> {
    let set = open_cabinet_set(source)?;
    let entries = set
        .files
        .iter()
        .map(|file| {
            let slash_name = GoStr::from_bytes(to_slash_name(&file.name));
            let (decoded_name, _) = decode_entry_name(&slash_name, file.name_is_utf8);
            ArchiveEntry {
                name: directory_listing_name(&decoded_name, file.is_dir),
                size: file.size as i64,
                compressed_size: 0,
                is_dir: file.is_dir,
                encrypted: false,
            }
        })
        .collect();
    Ok(ArchiveListing {
        format: Format::Cab,
        comment: GoStr::default(),
        entries,
    })
}
