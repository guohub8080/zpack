//! zip 读取管线（`core/zip.go` 的读侧与 `core/list.go` 的 zip 部分）。
//!
//! 容器由 `zip` crate 接管：AES / ZipCrypto 解密、deflate / bzip2 / zstd / lzma / ppmd / deflate64
//! 解压、CRC 与认证码校验都在里面。这里只写 zpack 自己的编排——
//! 预扫全验（加密明示 / 路径安全 / 重名拒绝）→ 智能解压定根 → 并行解出。
//!
//! 与 Go 侧的有意不同（差分用例里逐条标了 skip，见 `verify/diff-go.d/archive-read.txt`）：
//! - `list` 里的条目名同样做 GBK 修复（Go 侧列表里是替换符）；原始名重名的条目逐条列出，不并成一条
//! - 目录表打不开时 `list` 报错（Go 侧列出一个空归档、exit 0）
//! - bzip2 / LZMA / PPMd / Deflate64 压缩法能解（Go 的 archive/zip 不支持）；`.001` 分卷当完整归档读
//! - 写到一半失败的条目文件删掉（Go 留下空文件，重试会被「跳过已存在」吞掉）；Ctrl+C 如实报取消
//! - 数据损坏 / 目录表读不出的文案是中文要点，不透出 crate 的英文原话

use std::collections::HashSet;
use std::ffi::OsString;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::TimeZone as _;
use zip::extra_fields::ExtraField;
use zip::read::{HasZipMetadata, ZipArchive, ZipArchiveMetadata, ZipFileEntry, ZipReadOptions};
use zip::result::ZipError;
use zip::{AesMode, System};

use super::cancel::{self, CancelAwareReader};
use super::common::{
    LogSink, ProgressReporter, ScannedEntry, clean_entry_name, decode_entry_name,
    duplicate_check_key, is_unsafe_entry_path, prepare_extract_root, to_slash_name,
};
use super::container::{FailureRecord, MAX_SYMLINK_TARGET_BYTES};
use super::format::Format;
use super::source::{ArchiveSource, read_fill};
use super::tarread::is_unsafe_symlink_target;
use super::writeout::{self, CopyFileOptions, TargetFile};
use super::{ArchiveEntry, ArchiveListing, EngineError, ExtractOptions, ExtractStats, TestReport};
use crate::contract::gopath;
use crate::contract::gostr::GoStr;
use crate::contract::gotext;

/// 解压并行度硬上限（业界主流解压器同款的 32 槽位）
const EXTRACT_MAX_WORKERS: usize = 32;

/// 每个工作线程读归档源时的缓冲大小（128 KiB，减少 Store 与 Deflate 解压的裸系统调用）
const ZIP_READ_BUFFER_BYTES: usize = 128 * 1024;

/// 条目名的 UTF-8 标志位（EFS，bit 11）
const UTF8_FLAG_MASK: u16 = 0x800;

/// Unix `st_mode` 文件类型掩码（`S_IFMT`）与目录 / 符号链接类型位
const FILE_TYPE_MASK: u32 = 0o170_000;
const FILE_TYPE_DIRECTORY: u32 = 0o040_000;
const FILE_TYPE_SYMLINK: u32 = 0o120_000;

/// Windows 无符号链接特权的错误码（ERROR_PRIVILEGE_NOT_HELD）
const SYMLINK_PRIVILEGE_ERROR: i32 = 1314;

/// 中央目录条目头的定长部分（签名 4 + 定长字段 42）
const CENTRAL_DIRECTORY_HEADER_LEN: usize = 46;

/// 中央目录条目头的签名（`PK\x01\x02`）
const CENTRAL_DIRECTORY_SIGNATURE: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];

/// 中央目录头里文件名长度字段的偏移（其后依次是 extra 长度、注释长度，各 2 字节）
const CENTRAL_NAME_LENGTH_OFFSET: usize = 28;

/// 中央目录头里版本字段的偏移（高字节是创建方体系）
const VERSION_MADE_BY_OFFSET: usize = 4;

/// 中央目录头里通用位标记的偏移
const FLAGS_OFFSET: usize = 8;

/// 中央目录头里压缩 / 解压尺寸的偏移
const COMPRESSED_SIZE_OFFSET: usize = 20;
const UNCOMPRESSED_SIZE_OFFSET: usize = 24;

/// 中央目录头里外部属性的偏移
const EXTERNAL_ATTRIBUTES_OFFSET: usize = 38;

/// 通用位标记的加密位（bit 0）
const ENCRYPTED_FLAG_MASK: u16 = 0x1;

/// 创建方体系（版本字段的高字节）：Unix 与 macOS 的条目外部属性里带 Unix 类型 / 权限位
const UNIX_SYSTEM_CODE: u8 = 3;
const DARWIN_SYSTEM_CODE: u8 = 19;

/// 32 位尺寸字段写着这个值 = 真实尺寸在 zip64 扩展字段里
const ZIP64_SIZE_SENTINEL: u32 = u32::MAX;

/// zip64 扩展信息字段的头 ID；扩展字段头 = ID 2 字节 + 长度 2 字节
const ZIP64_EXTRA_FIELD_ID: u16 = 0x0001;
const EXTRA_FIELD_HEADER_BYTES: usize = 4;

/// 经典 PKWARE 加密的方案名
const ZIPCRYPTO_SCHEME: &str = "ZipCrypto";

/// 密码不对（或数据被改动）：AES 的认证码、ZipCrypto 的校验字节不过，都归这一句
pub const WRONG_PASSWORD_TEXT: &str = "密码错误或归档损坏";

/// 原始名单重名时扫中央目录的条目数上限（防畸形归档把扫描拖死）
const MAX_SCANNED_DIRECTORY_ENTRIES: usize = 1 << 24;

/// zip crate 的错误 → zpack 对外文案（库层的英文报错在这里换成中文要点）
pub fn describe_zip_error(zip_err: &ZipError) -> String {
    match zip_err {
        ZipError::InvalidPassword => WRONG_PASSWORD_TEXT.to_string(),
        ZipError::Io(io_err) => describe_reader_error(io_err),
        ZipError::InvalidArchive(detail) => describe_invalid_zip_archive(detail),
        ZipError::UnsupportedArchive(detail) => format!("暂不支持的 zip 特性: {detail}"),
        ZipError::FileNotFound => "归档里没有这个条目".to_string(),
        ZipError::CompressionMethodNotSupported(method) => {
            format!("暂不支持的压缩算法编号: {method}")
        }
        ZipError::DecompressedSizeLimitExceeded { size, limit } => {
            format!("解压出的数据（{size} 字节）超出条目声明的 {limit} 字节")
        }
        ZipError::DecompressedSizeUnknown => "条目没有声明解压尺寸".to_string(),
        _ => zip_err.to_string(),
    }
}

/// 目录表读不出来的原因 → 中文要点：细节是 zip crate 的英文短句，按关键词归成三类；
/// 归不进去的保留原细节（诊断信息不吞）
fn describe_invalid_zip_archive(detail: &str) -> String {
    let lower_detail = detail.to_ascii_lowercase();
    let is_truncated = [
        "truncat",
        "beyond file boundary",
        "past the end",
        "unexpected end",
        "does not fit",
        "too small",
        "too short",
    ]
    .iter()
    .any(|keyword| lower_detail.contains(keyword));
    if is_truncated {
        return "归档不完整（数据被截断）".to_string();
    }
    let is_directory_trouble = ["eocd", "central directory", "cdfh"]
        .iter()
        .any(|keyword| lower_detail.contains(keyword));
    if is_directory_trouble {
        return "找不到或不完整的中央目录（归档不完整或不是 zip 文件）".to_string();
    }
    if lower_detail.contains("multi-disk") {
        return "多卷 zip（.z01/.z02 跨卷归档）暂不支持".to_string();
    }
    format!("归档结构非法: {detail}")
}

/// 读条目数据时的错误 → zpack 对外文案（`io::Error` 里可能包着 `ZipError`）
pub fn describe_read_error(read_err: &io::Error) -> String {
    match read_err
        .get_ref()
        .and_then(|inner_err| inner_err.downcast_ref::<ZipError>())
    {
        Some(zip_err) => describe_zip_error(zip_err),
        None => describe_reader_error(read_err),
    }
}

/// 读流上的错误：CRC / 认证码 / 尺寸越界按文案认出来，其余按系统错误文案透出
fn describe_reader_error(io_err: &io::Error) -> String {
    let detail = io_err.to_string();
    if detail.contains("Invalid checksum") {
        return "数据损坏（CRC 不符）".to_string();
    }
    if detail.contains("Invalid authentication code") {
        return WRONG_PASSWORD_TEXT.to_string();
    }
    if detail.contains("larger than its declared uncompressed size") {
        return "解压出的数据超出条目声明的尺寸".to_string();
    }
    gopath::go_io_error_text(io_err)
}

/// zip crate 的错误直接当引擎错误
fn zip_engine_error(zip_err: ZipError) -> EngineError {
    EngineError::Message(describe_zip_error(&zip_err))
}

/// 打开目录表：预扫、解出、列表、校验都从这一份元数据出发（工作线程各开各的读流）。
/// 返回 (元数据, 归档注释, 中央目录起始偏移)
fn open_zip_directory(
    source: &ArchiveSource,
) -> Result<(Arc<ZipArchiveMetadata>, GoStr, u64), EngineError> {
    let directory_source = source.open_stream()?;
    let archive = ZipArchive::new(directory_source).map_err(|zip_err| {
        EngineError::Message(format!(
            "无法读取 zip 归档: {}",
            describe_zip_error(&zip_err)
        ))
    })?;
    let directory_start = archive.central_directory_start();
    let comment = archive.comment().to_vec();
    Ok((
        archive.metadata(),
        GoStr::from_bytes(comment),
        directory_start,
    ))
}

/// 条目名是否带 UTF-8 标志位
fn has_utf8_flag(entry: &ZipFileEntry) -> bool {
    entry.flags().as_u16() & UTF8_FLAG_MASK != 0
}

/// Unix 属性里的文件类型与权限位（DOS 等体系创建的条目没有）
fn unix_mode_bits(entry: &ZipFileEntry) -> Option<u32> {
    matches!(entry.system(), System::Unix | System::OsDarwin)
        .then(|| entry.external_attributes() >> 16)
}

/// 条目是不是目录：名字以 `/` 结尾，或 Unix 属性带目录位
fn entry_is_dir(entry: &ZipFileEntry, decoded_name: &GoStr) -> bool {
    entry.is_dir()
        || is_directory_entry(
            matches!(entry.system(), System::Unix | System::OsDarwin),
            entry.external_attributes(),
            decoded_name,
        )
}

/// 目录判定的字段版：名字以 `/` 结尾，或 Unix 体系的属性高 16 位类型字段等于 `S_IFDIR`
fn is_directory_entry(unix_family: bool, external_attributes: u32, decoded_name: &GoStr) -> bool {
    decoded_name.ends_with(b"/")
        || (unix_family
            && ((external_attributes >> 16) & FILE_TYPE_MASK) == FILE_TYPE_DIRECTORY)
}

/// 条目是不是 Unix 符号链接（属性高 16 位类型字段等于 `S_IFLNK`）
fn entry_is_symlink(entry: &ZipFileEntry, is_dir_entry: bool) -> bool {
    !is_dir_entry
        && unix_mode_bits(entry).is_some_and(|mode| (mode & FILE_TYPE_MASK) == FILE_TYPE_SYMLINK)
}

/// 条目的原始修改时间（预扫阶段兜底）：MS-DOS 本地时间；读流阶段优先取扩展时间戳 `0x5455`（UTC 整秒）
fn dos_modified_time(dos_dt: Option<zip::DateTime>) -> Option<SystemTime> {
    let dos_dt = dos_dt?;
    if dos_dt.year() < 1980 || dos_dt.month() == 0 || dos_dt.day() == 0 {
        return None;
    }
    let local_dt = chrono::Local
        .with_ymd_and_hms(
            i32::from(dos_dt.year()),
            u32::from(dos_dt.month()),
            u32::from(dos_dt.day()),
            u32::from(dos_dt.hour()),
            u32::from(dos_dt.minute()),
            u32::from(dos_dt.second()),
        )
        .earliest()?;
    let secs = local_dt.timestamp();
    if secs >= 0 {
        UNIX_EPOCH.checked_add(Duration::from_secs(secs as u64))
    } else {
        UNIX_EPOCH.checked_sub(Duration::from_secs(secs.unsigned_abs()))
    }
}

/// 从打开的 `ZipFile` 读流取修改时间：优先扩展时间戳 `0x5455`（UTC 整秒），其次回退 MS-DOS 时间
fn zip_file_modified_time<R: Read>(
    zip_file: &zip::read::ZipFile<'_, R>,
    fallback: Option<SystemTime>,
) -> Option<SystemTime> {
    if let Some(mod_secs) = zip_file.extra_data_fields().find_map(|field| match field {
        ExtraField::ExtendedTimestamp(stamp) => stamp.mod_time(),
        _ => None,
    }) {
        return UNIX_EPOCH.checked_add(Duration::from_secs(u64::from(mod_secs)));
    }
    dos_modified_time(zip_file.last_modified()).or(fallback)
}

/// 落盘权限位：Unix 条目取权限位；DOS 族条目只读位 → 0444、其余 0666；都没有 → 0644
fn entry_file_mode(entry: &ZipFileEntry) -> u32 {
    let file_mode = match entry.system() {
        System::Unix | System::OsDarwin => unix_mode_bits(entry).unwrap_or(0) & 0o777,
        System::Dos | System::WindowsNTFS | System::VFAT => {
            if entry.external_attributes() & 0o1 != 0 {
                0o444
            } else {
                0o666
            }
        }
        _ => 0,
    };
    if file_mode == 0 { 0o644 } else { file_mode }
}

/// 加密方案名——未给密码时写进「需要 --password」的文案：WinZip AES 按强度点名，其余是 ZipCrypto。
/// AES 条目在 zip crate 里 `compression()` 已经是内层算法，加密方案要看 extra 字段里的 AES 记录
fn encryption_scheme_name(entry: &ZipFileEntry) -> String {
    match entry.get_metadata().aes_settings() {
        Some((AesMode::Aes128, _)) => "WinZip AES-128",
        Some((AesMode::Aes192, _)) => "WinZip AES-192",
        Some((AesMode::Aes256, _)) => "WinZip AES-256",
        None => ZIPCRYPTO_SCHEME,
    }
    .to_string()
}

/// 预扫得到的一个 zip 条目
struct PlannedEntry {
    /// 在目录表里的下标（工作线程按它开读流）
    entry_index: usize,
    /// 归档里的原始条目名（报错用）
    raw_name: GoStr,
    /// 解码、归一后的名字（落盘用）
    clean_name: GoStr,
    is_dir_entry: bool,
    is_symlink: bool,
    file_mode: u32,
    uncompressed_size: u64,
    modified: Option<SystemTime>,
    /// 解密用的密码（非加密条目为空串）
    password: String,
}

/// 预扫：加密识别 + 名字解码 + zip-slip 检查 + 重名拒绝（先全验后动工）
fn plan_entries(
    metadata: &ZipArchiveMetadata,
    directory_start: u64,
    source: &ArchiveSource,
    options: &ExtractOptions,
    log: Option<&LogSink>,
) -> Result<Vec<PlannedEntry>, EngineError> {
    let mut planned = Vec::with_capacity(metadata.len());
    for entry_index in 0..metadata.len() {
        let entry = metadata.entry(entry_index).map_err(zip_engine_error)?;
        let raw_name = GoStr::from_bytes(entry.name_raw());
        let mut entry_password = options.password.clone();
        if let Some(resolver) = &options.password_resolver
            && let Some(resolved) = resolver.resolve(&raw_name)
        {
            entry_password = resolved;
        }
        if entry.encrypted() && entry_password.is_empty() {
            let scheme_name = encryption_scheme_name(&entry);
            return Err(format!("归档已加密（{scheme_name}）：需要 --password 提供密码").into());
        }
        let (decoded_name, converted) = decode_entry_name(&raw_name, has_utf8_flag(&entry));
        if is_unsafe_entry_path(&raw_name) || is_unsafe_entry_path(&decoded_name) {
            return Err(format!("归档含不安全路径: {}", raw_name.lossy_text()).into());
        }
        if converted && let Some(log) = log {
            crate::contract::emit_log(
                log.as_ref(),
                format!(
                    "条目名按 GBK 解码: {} -> {}",
                    gotext::quote_bytes(&raw_name),
                    gotext::quote_bytes(&decoded_name)
                ),
            );
        }
        let is_dir_entry = entry_is_dir(&entry, &decoded_name);
        let is_symlink = entry_is_symlink(&entry, is_dir_entry);
        let clean_name = clean_entry_name(&decoded_name);
        if clean_name.is_empty() {
            continue; // 空名 / 根目录占位条目：无实体，跳过
        }
        planned.push(PlannedEntry {
            entry_index,
            raw_name,
            clean_name,
            is_dir_entry,
            is_symlink,
            file_mode: entry_file_mode(&entry),
            uncompressed_size: entry.size(),
            modified: dos_modified_time(entry.last_modified()),
            password: entry_password,
        });
    }

    // 原始名完全相同的条目在目录表里并成了一条（留最后一个）：重名判定另走一遍中央目录的原始名单
    if metadata.has_duplicate_names()
        && let Some(duplicate_name) = first_raw_duplicate(source, directory_start, metadata.len())?
    {
        return Err(format!("归档含重复条目名: {}", duplicate_name.lossy_text()).into());
    }

    // 重复条目名拒绝：并行写出同名目标会互相践踏，无法安全解压（Windows / macOS 同步折叠大小写）
    let mut seen_names: HashSet<GoStr> = HashSet::new();
    for planned_entry in &planned {
        let dedup_key = duplicate_check_key(&planned_entry.clean_name);
        if !planned_entry.is_dir_entry && seen_names.contains(&dedup_key) {
            return Err(format!(
                "归档含重复条目名: {}",
                planned_entry.clean_name.lossy_text()
            )
            .into());
        }
        seen_names.insert(dedup_key);
    }
    Ok(planned)
}

/// 中央目录里的一条原始记录：逐字节读出来的，原始名重名的条目各算各的
/// （zip crate 的目录表按原始名去重，只留最后一条）
struct RawDirectoryRecord {
    raw_name: GoStr,
    /// 通用位标记（bit 0 加密、bit 11 UTF-8 名）
    flags: u16,
    uncompressed_size: u64,
    compressed_size: u64,
    /// 版本字段的高字节：创建方体系
    made_by_system: u8,
    external_attributes: u32,
}

/// 中央目录里原始名重复的条目：按预扫的规则找第一个重名的文件；目录条目重名不算
fn first_raw_duplicate(
    source: &ArchiveSource,
    directory_start: u64,
    entry_count: usize,
) -> Result<Option<GoStr>, EngineError> {
    let Some(records) = scan_raw_records(source, directory_start, entry_count) else {
        // 说不清完整的原始名单（畸形归档）：重名是事实，照样拒
        return Err("归档含重复条目名".to_string().into());
    };
    let mut seen_names: HashSet<GoStr> = HashSet::new();
    for record in &records {
        let has_utf8 = record.flags & UTF8_FLAG_MASK != 0;
        let (decoded_name, _) = decode_entry_name(&record.raw_name, has_utf8);
        let clean_name = clean_entry_name(&decoded_name);
        if clean_name.is_empty() {
            continue;
        }
        // 目录条目重名不算（沿用与 plan_entries 一致的目录判定，含无尾斜杠的 Unix 目录条目）
        let is_dir = is_directory_entry(
            matches!(record.made_by_system, UNIX_SYSTEM_CODE | DARWIN_SYSTEM_CODE),
            record.external_attributes,
            &decoded_name,
        );
        let dedup_key = duplicate_check_key(&clean_name);
        if !is_dir && seen_names.contains(&dedup_key) {
            return Ok(Some(clean_name));
        }
        seen_names.insert(dedup_key);
    }
    Ok(None)
}

/// 顺着 zip crate 给出的中央目录起点读出全部原始记录（保持中央目录顺序）。
/// 读不满 `entry_count`（crate 认得出的条目数）或中途断了 = None：这份中央目录说不清，
/// 调用方回退到 crate 的目录表视图
fn scan_raw_records(
    source: &ArchiveSource,
    directory_start: u64,
    entry_count: usize,
) -> Option<Vec<RawDirectoryRecord>> {
    let mut scan_source = source.open_stream().ok()?;
    let mut records = Vec::new();
    let mut offset = directory_start;
    let total_size = scan_source.size();
    while offset + CENTRAL_DIRECTORY_HEADER_LEN as u64 <= total_size
        && records.len() < MAX_SCANNED_DIRECTORY_ENTRIES
    {
        scan_source.seek(SeekFrom::Start(offset)).ok()?;
        let mut header = [0u8; CENTRAL_DIRECTORY_HEADER_LEN];
        if read_fill(&mut scan_source, &mut header).ok()? != header.len() {
            return None;
        }
        if header[..4] != CENTRAL_DIRECTORY_SIGNATURE {
            break;
        }
        let name_len = usize::from(u16::from_le_bytes([
            header[CENTRAL_NAME_LENGTH_OFFSET],
            header[CENTRAL_NAME_LENGTH_OFFSET + 1],
        ]));
        let extra_len = usize::from(u16::from_le_bytes([
            header[CENTRAL_NAME_LENGTH_OFFSET + 2],
            header[CENTRAL_NAME_LENGTH_OFFSET + 3],
        ]));
        let comment_len = usize::from(u16::from_le_bytes([
            header[CENTRAL_NAME_LENGTH_OFFSET + 4],
            header[CENTRAL_NAME_LENGTH_OFFSET + 5],
        ]));
        let mut name_bytes = vec![0u8; name_len];
        let mut extra_bytes = vec![0u8; extra_len];
        if read_fill(&mut scan_source, &mut name_bytes).ok()? != name_bytes.len()
            || read_fill(&mut scan_source, &mut extra_bytes).ok()? != extra_bytes.len()
        {
            return None;
        }
        records.push(raw_directory_record(&header, name_bytes, &extra_bytes));
        // 注释不读，按长度跳过
        offset += (CENTRAL_DIRECTORY_HEADER_LEN + name_len + extra_len + comment_len) as u64;
    }
    (records.len() >= entry_count).then_some(records)
}

/// 中央目录的一条定长头 + 文件名 + 扩展字段 → 原始记录（zip64 的真实尺寸从扩展字段里取）
fn raw_directory_record(
    header: &[u8; CENTRAL_DIRECTORY_HEADER_LEN],
    name_bytes: Vec<u8>,
    extra_bytes: &[u8],
) -> RawDirectoryRecord {
    let fixed_uncompressed = u32::from_le_bytes(
        header[UNCOMPRESSED_SIZE_OFFSET..UNCOMPRESSED_SIZE_OFFSET + 4]
            .try_into()
            .expect("4 字节字段"),
    );
    let fixed_compressed = u32::from_le_bytes(
        header[COMPRESSED_SIZE_OFFSET..COMPRESSED_SIZE_OFFSET + 4]
            .try_into()
            .expect("4 字节字段"),
    );
    // 定长字段写着哨兵值的尺寸，才在 zip64 扩展字段里（解压尺寸在前、压缩尺寸在后）；
    // 没写着哨兵值的尺寸与扩展字段残缺的归档都按定长字段走
    let fixed_sizes = (u64::from(fixed_uncompressed), u64::from(fixed_compressed));
    let (uncompressed_size, compressed_size) = zip64_extra_sizes(
        extra_bytes,
        fixed_uncompressed == ZIP64_SIZE_SENTINEL,
        fixed_compressed == ZIP64_SIZE_SENTINEL,
    )
    .map(|(zip64_uncompressed, zip64_compressed)| {
        (
            if fixed_uncompressed == ZIP64_SIZE_SENTINEL {
                zip64_uncompressed
            } else {
                fixed_sizes.0
            },
            if fixed_compressed == ZIP64_SIZE_SENTINEL {
                zip64_compressed
            } else {
                fixed_sizes.1
            },
        )
    })
    .unwrap_or(fixed_sizes);
    RawDirectoryRecord {
        raw_name: GoStr::from_bytes(name_bytes),
        flags: u16::from_le_bytes([header[FLAGS_OFFSET], header[FLAGS_OFFSET + 1]]),
        uncompressed_size,
        compressed_size,
        made_by_system: header[VERSION_MADE_BY_OFFSET + 1],
        external_attributes: u32::from_le_bytes(
            header[EXTERNAL_ATTRIBUTES_OFFSET..EXTERNAL_ATTRIBUTES_OFFSET + 4]
                .try_into()
                .expect("4 字节字段"),
        ),
    }
}

/// zip64 扩展信息字段里的解压 / 压缩尺寸：只有对应定长字段写着哨兵值的才出现（各 8 字节，先解压后压缩）
fn zip64_extra_sizes(
    extra_bytes: &[u8],
    has_uncompressed: bool,
    has_compressed: bool,
) -> Option<(u64, u64)> {
    let mut remaining = extra_bytes;
    while remaining.len() >= EXTRA_FIELD_HEADER_BYTES {
        let field_id = u16::from_le_bytes([remaining[0], remaining[1]]);
        let field_len = usize::from(u16::from_le_bytes([remaining[2], remaining[3]]));
        let (field_body, rest) =
            remaining[EXTRA_FIELD_HEADER_BYTES..].split_at_checked(field_len)?;
        if field_id == ZIP64_EXTRA_FIELD_ID {
            // 字段里没写齐 = 畸形归档：当作没有这节
            let mut cursor = field_body;
            let uncompressed_size = if has_uncompressed {
                take_u64(&mut cursor)?
            } else {
                0
            };
            let compressed_size = if has_compressed {
                take_u64(&mut cursor)?
            } else {
                0
            };
            return Some((uncompressed_size, compressed_size));
        }
        remaining = rest;
    }
    None
}

/// 从游标处取一个小端 u64
fn take_u64(cursor: &mut &[u8]) -> Option<u64> {
    let (value_bytes, rest) = cursor.split_first_chunk::<8>()?;
    *cursor = rest;
    Some(u64::from_le_bytes(*value_bytes))
}

/// 待解出的 zip 条目（工作线程按它开读流、落盘）
struct ZipExtractTask {
    entry_index: usize,
    /// 归档里的原始条目名（报错用）
    raw_name: GoStr,
    /// 解码、归一后的条目名（符号链接逃逸校验用）
    clean_name: GoStr,
    target_path: OsString,
    is_dir_entry: bool,
    is_symlink: bool,
    file_mode: u32,
    uncompressed_size: u64,
    modified: Option<SystemTime>,
    /// 解密用的密码（非加密条目为空串）
    password: String,
}

/// Windows 无符号链接特权时的降级待办：所有普通文件解完后再拷贝归档内目标
struct PendingZipSymlink {
    task_order: usize,
    raw_name: GoStr,
    clean_name: GoStr,
    target_path: OsString,
    link_target: GoStr,
    modified: Option<SystemTime>,
}

/// 单个条目的解出结果
enum EntryOutcome {
    /// 文件已写出
    Extracted,
    /// 目标已存在，跳过
    Skipped,
    /// 目录条目：不计数
    Directory,
    /// Windows 无符号链接特权：延迟到全部普通文件落盘后再做内容拷贝
    DeferredSymlink,
}

/// 并行解出的共享状态：任务队列游标、停止标记、错误记录、进度与跳过计数
struct WorkerPool<'a> {
    metadata: Arc<ZipArchiveMetadata>,
    source: &'a ArchiveSource,
    tasks: &'a [ZipExtractTask],
    next_task: AtomicUsize,
    stop: AtomicBool,
    failures: FailureRecord,
    skipped_files: AtomicI64,
    progress: Arc<ProgressReporter>,
    force_overwrite: bool,
    log: Option<LogSink>,
    pending_symlinks: Mutex<Vec<PendingZipSymlink>>,
}

impl WorkerPool<'_> {
    /// 按 `worker_count` 跑完任务队列；只有一个工人时就在当前线程干（不起线程）
    fn run(&self, worker_count: usize) {
        if worker_count <= 1 {
            self.run_worker();
            return;
        }
        // 建目录的登记处按线程装：带给每个工人线程
        let inherited = writeout::CreatedDirectories::current();
        std::thread::scope(|thread_scope| {
            let spawned: Vec<_> = (1..worker_count)
                .map(|_| {
                    thread_scope.spawn(|| {
                        writeout::CreatedDirectories::carry(inherited.clone(), || self.run_worker())
                    })
                })
                .collect();
            self.run_worker();
            for handle in spawned {
                let _ = handle.join();
            }
        });
    }

    fn run_worker(&self) {
        let mut worker_source = match self.source.open_stream() {
            Ok(opened) => BufReader::with_capacity(ZIP_READ_BUFFER_BYTES, opened),
            Err(open_err) => {
                self.fail(open_err.into());
                return;
            }
        };
        while !self.stop.load(Ordering::SeqCst) && !cancel::is_cancel_requested() {
            let next_index = self.next_task.fetch_add(1, Ordering::SeqCst);
            let Some(task) = self.tasks.get(next_index) else {
                return;
            };
            match self.extract_one(next_index, task, &mut worker_source) {
                Ok(EntryOutcome::Extracted) => {
                    self.progress.add_done_file();
                    self.progress.add_done_bytes(task.uncompressed_size as i64);
                }
                Ok(EntryOutcome::Skipped) => {
                    self.skipped_files.fetch_add(1, Ordering::SeqCst);
                }
                Ok(EntryOutcome::Directory | EntryOutcome::DeferredSymlink) => {}
                Err(EngineError::Cancelled) => {
                    self.fail(EngineError::Cancelled);
                    return;
                }
                Err(extract_err) => {
                    // 带着任务下标记：并行里多个条目同时失败（如密码错）时对外报最靠前的那个
                    self.fail_at(
                        next_index,
                        EngineError::Message(format!(
                            "写出 {} 失败: {}",
                            task.raw_name.lossy_text(),
                            extract_err
                        )),
                    );
                    return;
                }
            }
        }
    }

    fn extract_one(
        &self,
        task_order: usize,
        task: &ZipExtractTask,
        worker_source: &mut BufReader<ArchiveSource>,
    ) -> Result<EntryOutcome, EngineError> {
        if task.is_dir_entry {
            writeout::ensure_directory(&task.target_path)?;
            return Ok(EntryOutcome::Directory);
        }
        writeout::ensure_parent_dir(&task.target_path)?;
        // 先探目标再开条目：目标已存在就跳过，不为它解密
        let TargetFile::Created(target_file) = writeout::open_target_file(
            &task.target_path,
            task.file_mode,
            self.force_overwrite,
            self.log.as_ref(),
        )?
        else {
            return Ok(EntryOutcome::Skipped);
        };
        let outcome = self.extract_opened_entry(task_order, task, target_file, worker_source);
        writeout::discard_created_file_on_failure(outcome, &task.target_path)
    }

    /// 目标文件已经建出来：开条目读流（解密在这里就能失败）→ 普通文件拷贝 / 符号链接落地
    fn extract_opened_entry(
        &self,
        task_order: usize,
        task: &ZipExtractTask,
        target_file: std::fs::File,
        worker_source: &mut BufReader<ArchiveSource>,
    ) -> Result<EntryOutcome, EngineError> {
        let password_bytes = task.password.as_bytes();
        let mut entry_reader = self
            .metadata
            .entry(task.entry_index)
            .map_err(zip_engine_error)?
            .with_reader(
                worker_source,
                ZipReadOptions::new().password(Some(password_bytes)),
            )
            .map_err(zip_engine_error)?;
        let resolved_modified = zip_file_modified_time(&entry_reader, task.modified);
        let mut cancel_aware = CancelAwareReader::new(&mut entry_reader);
        if task.is_symlink {
            let mut payload = Vec::new();
            let read_result = (&mut cancel_aware)
                .take(MAX_SYMLINK_TARGET_BYTES + 1)
                .read_to_end(&mut payload);
            drop(target_file);
            drop(entry_reader);
            read_result.map_err(|io_err| EngineError::from_io_with(&io_err, describe_read_error))?;
            if payload.len() as u64 > MAX_SYMLINK_TARGET_BYTES {
                return Err("符号链接目标过长".to_string().into());
            }
            let link_target = GoStr::from_bytes(payload);
            if is_unsafe_symlink_target(&task.clean_name, &link_target) {
                return Err(format!(
                    "归档含不安全符号链接: {} -> {}",
                    task.clean_name.lossy_text(),
                    link_target.lossy_text()
                )
                .into());
            }
            std::fs::remove_file(&task.target_path)
                .map_err(|remove_err| EngineError::Message(gopath::go_io_error_text(&remove_err)))?;
            return match writeout::create_symlink(&link_target.to_os_string(), &task.target_path) {
                Ok(()) => Ok(EntryOutcome::Extracted),
                Err(link_err) if link_err.raw_os_error() == Some(SYMLINK_PRIVILEGE_ERROR) => {
                    if let Some(log) = &self.log {
                        crate::contract::emit_log(
                            log.as_ref(),
                            format!(
                                "Windows 无符号链接特权，降级为内容拷贝: {} -> {}",
                                task.clean_name.lossy_text(),
                                link_target.lossy_text()
                            ),
                        );
                    }
                    self.pending_symlinks
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push(PendingZipSymlink {
                            task_order,
                            raw_name: task.raw_name.clone(),
                            clean_name: task.clean_name.clone(),
                            target_path: task.target_path.clone(),
                            link_target,
                            modified: resolved_modified,
                        });
                    Ok(EntryOutcome::DeferredSymlink)
                }
                Err(link_err) => Err(EngineError::Message(format!(
                    "symlink {}: {}",
                    task.target_path.to_string_lossy(),
                    gopath::go_io_error_text(&link_err)
                ))),
            };
        }
        let copy_options = CopyFileOptions {
            expected_size: (task.uncompressed_size > 0).then_some(task.uncompressed_size),
            modified: resolved_modified,
        };
        writeout::copy_into_file_with_options(
            &mut cancel_aware,
            target_file,
            &task.target_path,
            copy_options,
        )
        .map_err(|io_err| EngineError::from_io_with(&io_err, describe_read_error))?;
        drop(entry_reader);
        Ok(EntryOutcome::Extracted)
    }

    /// Windows 无符号链接特权的降级收尾：全部普通文件落盘后再按归档内目标路径做内容拷贝
    fn flush_pending_symlinks(&self, root_name: &GoStr) {
        let mut pending = self
            .pending_symlinks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        pending.sort_by_key(|item| item.task_order);
        for item in pending.drain(..) {
            if self.stop.load(Ordering::SeqCst) || cancel::is_cancel_requested() {
                return;
            }
            let parent = match item.clean_name.iter().rposition(|&byte| byte == b'/') {
                Some(slash_pos) if slash_pos > 0 => GoStr::from_bytes(&item.clean_name[..slash_pos]),
                Some(_) => GoStr::from("/"),
                None => GoStr::from("."),
            };
            let resolved_name = parent.join(&item.link_target);
            let copy_source = root_name.join(&resolved_name).to_os_string();
            let copy_result = (|| -> Result<u64, String> {
                let mut source_file = std::fs::File::open(&copy_source).map_err(|_| {
                    format!("符号链接目标未解出: {}", copy_source.to_string_lossy())
                })?;
                let TargetFile::Created(target_file) = writeout::open_target_file(
                    &item.target_path,
                    0o644,
                    self.force_overwrite,
                    self.log.as_ref(),
                )?
                else {
                    self.skipped_files.fetch_add(1, Ordering::SeqCst);
                    return Ok(0);
                };
                let copy_options = CopyFileOptions {
                    expected_size: source_file.metadata().ok().map(|meta| meta.len()),
                    modified: item.modified,
                };
                writeout::copy_into_file_with_options(
                    &mut source_file,
                    target_file,
                    &item.target_path,
                    copy_options,
                )
                .map_err(|io_err| gopath::go_io_error_text(&io_err))
            })();
            match copy_result {
                Ok(written_bytes) => {
                    self.progress.add_done_file();
                    self.progress.add_done_bytes(written_bytes as i64);
                }
                Err(copy_err) => {
                    self.fail_at(
                        item.task_order,
                        EngineError::Message(format!(
                            "写出 {} 失败: {copy_err}",
                            item.raw_name.lossy_text()
                        )),
                    );
                    return;
                }
            }
        }
    }

    /// 记下一个没有归档顺序的错误（开流失败、取消）并叫停其他工人
    fn fail(&self, worker_err: EngineError) {
        self.stop.store(true, Ordering::SeqCst);
        self.failures.record_unordered(worker_err);
    }

    /// 记下某个任务的错误并叫停其他工人；并行时对外报下标最小的那个（见 [`FailureRecord`]）
    fn fail_at(&self, task_order: usize, worker_err: EngineError) {
        self.stop.store(true, Ordering::SeqCst);
        self.failures.record(task_order, worker_err);
    }
}

/// zip 解压管线入口（源可为普通文件或 .001 拼接流）：预扫全验 → 智能解压定根 → 并行解出
pub fn extract_zip(
    source: &ArchiveSource,
    options: &ExtractOptions,
    log: Option<LogSink>,
) -> Result<ExtractStats, EngineError> {
    let (metadata, _comment, directory_start) = open_zip_directory(source)?;
    let planned = plan_entries(&metadata, directory_start, source, options, log.as_ref())?;

    let root_entries: Vec<ScannedEntry> = planned
        .iter()
        .map(|planned_entry| ScannedEntry {
            clean_name: planned_entry.clean_name.clone(),
            is_dir_entry: planned_entry.is_dir_entry,
        })
        .collect();
    let absolute_target_root =
        prepare_extract_root(&options.output_dir, &source.display_path, &root_entries)?;
    let root_name = GoStr::from_utf8(absolute_target_root.clone());
    let total_files = planned
        .iter()
        .filter(|planned_entry| !planned_entry.is_dir_entry)
        .count() as i64;
    let total_bytes: u64 = planned
        .iter()
        .filter(|planned_entry| !planned_entry.is_dir_entry)
        .map(|planned_entry| planned_entry.uncompressed_size)
        .sum();
    let tasks: Vec<ZipExtractTask> = planned
        .into_iter()
        .map(|planned_entry| ZipExtractTask {
            target_path: root_name.join(&planned_entry.clean_name).to_os_string(),
            entry_index: planned_entry.entry_index,
            raw_name: planned_entry.raw_name,
            clean_name: planned_entry.clean_name,
            is_dir_entry: planned_entry.is_dir_entry,
            is_symlink: planned_entry.is_symlink,
            file_mode: planned_entry.file_mode,
            uncompressed_size: planned_entry.uncompressed_size,
            modified: planned_entry.modified,
            password: planned_entry.password,
        })
        .collect();

    // 调用方给的并行度钳到 [1, 32]，再被任务数封顶（没任务就不起线程）
    let worker_count = options.jobs.clamp(1, EXTRACT_MAX_WORKERS).min(tasks.len());
    let progress = ProgressReporter::new(total_files, total_bytes as i64, log.clone());
    let mut progress_stop = progress.start("解压中");
    let pool = WorkerPool {
        metadata,
        source,
        tasks: &tasks,
        next_task: AtomicUsize::new(0),
        stop: AtomicBool::new(false),
        failures: FailureRecord::default(),
        skipped_files: AtomicI64::new(0),
        progress,
        force_overwrite: options.force,
        log,
        pending_symlinks: Mutex::new(Vec::new()),
    };
    pool.run(worker_count);
    pool.flush_pending_symlinks(&root_name);
    progress_stop.stop();

    let first_error = pool.failures.take();
    let skipped = pool.skipped_files.load(Ordering::SeqCst);
    let (done_files, done_bytes) = (pool.progress.done_files(), pool.progress.done_bytes());
    match first_error {
        Some(EngineError::Cancelled) => Err(EngineError::Cancelled),
        Some(EngineError::Message(error_text)) => {
            Err(EngineError::Message(format!("解压失败: {error_text}")))
        }
        None if cancel::is_cancel_requested() => Err(EngineError::Cancelled),
        None => Ok(ExtractStats {
            output: absolute_target_root,
            file_count: done_files,
            size_bytes: done_bytes,
            skipped,
        }),
    }
}

/// 原始名重名的条目在 zip crate 的目录表里并成了一条（留最后一个）：`list` 要原样列出，
/// 这时逐条读中央目录。读不出完整名单就退回目录表视图
fn raw_records_for_duplicates(
    source: &ArchiveSource,
    metadata: &ZipArchiveMetadata,
    directory_start: u64,
) -> Option<Vec<RawDirectoryRecord>> {
    metadata
        .has_duplicate_names()
        .then(|| scan_raw_records(source, directory_start, metadata.len()))
        .flatten()
}

/// 原始记录 → 列表条目：名字解码（非 UTF-8 且无标志位的按 GBK 尽力修复）后按 `/` 归一再 Clean
fn raw_record_entry(record: &RawDirectoryRecord) -> ArchiveEntry {
    let has_utf8_flag = record.flags & UTF8_FLAG_MASK != 0;
    let (decoded_name, _) = decode_entry_name(&record.raw_name, has_utf8_flag);
    ArchiveEntry {
        name: GoStr::from_bytes(gopath::clean_bytes(&to_slash_name(&decoded_name))),
        size: record.uncompressed_size as i64,
        compressed_size: record.compressed_size as i64,
        is_dir: is_directory_entry(
            matches!(record.made_by_system, UNIX_SYSTEM_CODE | DARWIN_SYSTEM_CODE),
            record.external_attributes,
            &decoded_name,
        ),
        encrypted: record.flags & ENCRYPTED_FLAG_MASK != 0,
    }
}

/// 列出 zip 内容（不解压）：名字做 GBK 修复后按 `/` 归一再 Clean
pub fn list_zip(source: &ArchiveSource) -> Result<ArchiveListing, EngineError> {
    let (metadata, comment, directory_start) = open_zip_directory(source)?;
    let entries = match raw_records_for_duplicates(source, &metadata, directory_start) {
        Some(raw_records) => raw_records.iter().map(raw_record_entry).collect(),
        None => {
            let mut entries = Vec::with_capacity(metadata.len());
            for entry_index in 0..metadata.len() {
                let entry = metadata.entry(entry_index).map_err(zip_engine_error)?;
                let raw_name = GoStr::from_bytes(entry.name_raw());
                let (decoded_name, _) = decode_entry_name(&raw_name, has_utf8_flag(&entry));
                entries.push(ArchiveEntry {
                    name: GoStr::from_bytes(gopath::clean_bytes(&to_slash_name(&decoded_name))),
                    size: entry.size() as i64,
                    compressed_size: entry.compressed_size() as i64,
                    is_dir: entry_is_dir(&entry, &decoded_name),
                    encrypted: entry.encrypted(),
                });
            }
            entries
        }
    };
    Ok(ArchiveListing {
        format: Format::Zip,
        comment,
        entries,
    })
}

/// zip 完整性校验：逐条读到尾（CRC / 认证码在读尽时校验），不写盘。
/// 没给密码的加密条目无法校验，计入失败明细；`tested_entries` 只计真正校验过的文件
pub fn test_zip(source: &ArchiveSource, password: &str) -> Result<TestReport, EngineError> {
    let (metadata, _comment, _directory_start) = match open_zip_directory(source) {
        Ok(opened) => opened,
        Err(EngineError::Cancelled) => return Err(EngineError::Cancelled),
        // 目录表打不开：判定类命令照常带回结论，不降级成 error_info
        Err(EngineError::Message(open_err)) => {
            let open_detail = open_err
                .strip_prefix("无法读取 zip 归档: ")
                .unwrap_or(&open_err);
            return Ok(TestReport {
                format: Format::Zip.name(),
                tested_entries: 0,
                failures: vec![format!("无法打开归档: {open_detail}")],
            });
        }
    };
    let mut read_source = source.open_stream()?;
    let password_bytes = password.as_bytes();
    let mut tested_entries = 0i64;
    let mut failures = Vec::new();
    let mut unverified: Vec<GoStr> = Vec::new();
    let mut scheme_names: Vec<String> = Vec::new();
    for entry_index in 0..metadata.len() {
        let entry = metadata.entry(entry_index).map_err(zip_engine_error)?;
        let raw_name = GoStr::from_bytes(entry.name_raw());
        let (decoded_name, _) = decode_entry_name(&raw_name, has_utf8_flag(&entry));
        if entry_is_dir(&entry, &decoded_name) {
            continue; // 目录条目无数据可验
        }
        if entry.encrypted() && password.is_empty() {
            unverified.push(decoded_name);
            let scheme_name = encryption_scheme_name(&entry);
            if !scheme_names.contains(&scheme_name) {
                scheme_names.push(scheme_name);
            }
            continue;
        }
        let mut entry_reader = match metadata.entry(entry_index).and_then(|probe_entry| {
            probe_entry.with_reader(
                &mut read_source,
                ZipReadOptions::new().password(Some(password_bytes)),
            )
        }) {
            Ok(opened) => opened,
            Err(zip_err) => {
                failures.push(format!(
                    "打开失败: {}: {}",
                    decoded_name.lossy_text(),
                    describe_zip_error(&zip_err)
                ));
                continue;
            }
        };
        let mut cancel_aware = CancelAwareReader::new(&mut entry_reader);
        match cancel::drain(&mut cancel_aware) {
            Ok(_) => tested_entries += 1,
            Err(read_err) => {
                let described = EngineError::from_io_with(&read_err, describe_read_error);
                if described == EngineError::Cancelled {
                    return Err(EngineError::Cancelled);
                }
                let EngineError::Message(failure_text) = described else {
                    unreachable!("上面已处理取消")
                };
                failures.push(format!(
                    "CRC 校验失败: {}: {failure_text}",
                    decoded_name.lossy_text()
                ));
            }
        }
    }
    if !unverified.is_empty() {
        failures.push(super::container::unverified_encrypted_failure(
            &unverified,
            &scheme_names.join("/"),
        ));
    }
    Ok(TestReport {
        format: Format::Zip.name(),
        tested_entries,
        failures,
    })
}

#[cfg(test)]
#[path = "zipread_tests.rs"]
mod tests;
