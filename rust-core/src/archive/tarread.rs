//! tar / tar.gz / tar.xz / tar.bz2 / tar.zst 读取管线（`core/tar.go` 的读侧与 `core/list.go` 的
//! tar 部分）。
//!
//! 容器由 `tar` crate 接管（ustar / PAX / GNU 三系、长名、GNU sparse）；这里只写 zpack 自己的编排——
//! 预扫全验（路径穿越 / 符号链接逃逸 / 设备条目 / 重名）→ 智能解压定根 → 顺序流式写出。
//! tar 是顺序流、没有随机访问：预扫 + 解出共两遍读，`--jobs` 不参与。
//!
//! 与 Go 侧的有意不同（差分用例里逐条标了 skip，见 `verify/diff-go.d/archive-read.txt`）：
//! - `test` 读完全部条目后把压缩壳读到尾（gzip / xz / zstd / bzip2 的校验和与流尾真的被验了）
//! - 截断 / 坏头的 tar 在 `list` 里报错（Go 侧列出已读到的部分、exit 0）
//! - `list` 的条目名做 GBK 修复（Go 侧遇到非 UTF-8 名字 stdout 一片空白、exit 1）
//! - PAX 全局元数据头（`g`）不当条目列；类型 `7`（连续文件）按普通文件解出
//! - 老式头（空白数值字段 / 带符号校验和 / 没有魔数的 v7）经 [`LenientTarStream`] 规整后照读
//! - 截断 / 坏头 / 压缩壳出错的文案是中文要点；写到一半失败的文件删掉（取消时保留）

use std::collections::HashSet;
use std::ffi::OsStr;
use std::io::{self, BufReader, Read};
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tar::{Archive, EntryType, Header};

use super::cancel::{self, CancelAwareReader};
use super::common::{
    LogSink, ProgressReporter, ScannedEntry, clean_entry_name, decode_entry_name,
    duplicate_check_key, is_unsafe_entry_path, prepare_extract_root, to_slash_name,
};
use super::format::Format;
use super::source::ArchiveSource;
use super::stream::{self, open_decoder};
use super::tarlenient::{self, LenientTarStream};
use super::writeout::{self, CopyFileOptions, TargetFile};
use super::{
    ArchiveEntry, ArchiveListing, EngineError, ExtractOptions, ExtractStats, Logger, TestReport,
};
use crate::contract::gopath;
use crate::contract::gostr::GoStr;
use crate::contract::gotext;

/// Unix 权限位掩码（`FileMode.Perm()`）
const PERMISSION_MASK: u32 = 0o777;

/// Windows 无符号链接特权的错误码（ERROR_PRIVILEGE_NOT_HELD；Unix 上不会出现）
const SYMLINK_PRIVILEGE_ERROR: i32 = 1314;

/// tar 流两侧的读缓冲（压缩前的文件读、解压后的 512 字节块读）
const TAR_INPUT_BUFFER_BYTES: usize = 64 * 1024;

/// 预扫条目的落地类型
#[derive(Clone, Copy, PartialEq, Eq)]
enum EntryKind {
    File,
    Dir,
    Symlink,
    Hardlink,
}

/// 预扫后的 tar 条目：归一化名 + 类型 / 链接目标 / 尺寸 / 权限 / 修改时间
struct ScannedTarEntry {
    clean_name: GoStr,
    is_dir_entry: bool,
    entry_kind: EntryKind,
    /// 符号链接：目标原样保留（相对链接语义）；硬链接：归档内成员的归一化路径
    link_name: GoStr,
    entry_size: i64,
    entry_mode: u32,
    modified: Option<SystemTime>,
}

/// 一条打开的 tar 流：解压层外面套宽容适配层，再套读缓冲
type OpenTarStream = Archive<BufReader<LenientTarStream<Box<dyn Read>>>>;

/// 从归档源开一条 tar 读流（带压缩壳的先包解压层，再过宽容适配层）
fn open_tar_stream(
    source: &ArchiveSource,
    tar_variant: Format,
) -> Result<OpenTarStream, EngineError> {
    let stream = io::BufReader::with_capacity(TAR_INPUT_BUFFER_BYTES, source.open_stream()?);
    let decoded: Box<dyn Read> = match tar_variant.tar_compression_codec() {
        Some(codec) => open_decoder(codec, Box::new(stream))?,
        None => Box::new(stream),
    };
    Ok(Archive::new(io::BufReader::with_capacity(
        TAR_INPUT_BUFFER_BYTES,
        LenientTarStream::new(decoded),
    )))
}

/// 打不开 tar 流时的文案（Go 的 `无法读取归档: …`）
fn tar_open_error(open_err: EngineError) -> EngineError {
    match open_err {
        EngineError::Message(error_text) => {
            EngineError::Message(format!("无法读取归档: {error_text}"))
        }
        cancelled => cancelled,
    }
}

/// tar 读流上的错误 → 对外文案：适配层 / 解码层给过中文要点的照用；`tar` crate 在透传模式下的
/// 几句英文要点换成中文，其余按系统错误文案
fn describe_tar_error(io_err: &io::Error) -> String {
    if let Some(described) = stream::described_failure(io_err) {
        return described;
    }
    let detail = io_err.to_string();
    let is_truncated = detail == "unexpected EOF"
        || detail.contains("unexpected EOF during skip")
        || detail.contains("failed to read entire block");
    if is_truncated {
        return tarlenient::TAR_TRUNCATED_TEXT.to_string();
    }
    if detail.contains("checksum mismatch") || detail.contains("invalid tar header") {
        return tarlenient::TAR_HEADER_CHECKSUM_TEXT.to_string();
    }
    if detail.contains("numeric field") {
        return "tar 头字段无法识别（归档损坏）".to_string();
    }
    gopath::go_io_error_text(io_err)
}

/// 普通文件条目：`0` / 老式的 NUL / `7`（连续文件）/ GNU 稀疏（tar crate 折叠：读出即逻辑流）
fn is_regular_entry_type(entry_type: EntryType) -> bool {
    matches!(entry_type.as_byte(), b'0' | 0 | b'7' | b'S')
}

/// 条目的名字面信息：必须从 `Entry` 上取——PAX 的 `path` / `linkpath` 记录与 GNU 长名
/// 由 `tar` crate 折叠在这里，头块里的名字可能只是占位（非 ASCII 名字会被写成一串空格）
struct TarEntryNames {
    raw_path: GoStr,
    /// 链接目标原始字节（没有链接目标时为空）
    raw_link_name: GoStr,
}

fn tar_entry_names<Stream: Read>(entry: &tar::Entry<'_, Stream>) -> TarEntryNames {
    TarEntryNames {
        raw_path: GoStr::from_bytes(entry.path_bytes().into_owned()),
        raw_link_name: entry
            .link_name_bytes()
            .map(|link_bytes| GoStr::from_bytes(link_bytes.into_owned()))
            .unwrap_or_default(),
    }
}

/// 条目 → 预扫条目：名字解码（非 UTF-8 按 GBK 尽力修复）、路径穿越 / 符号链接逃逸 / 设备类型检查。
/// 返回 None = 根占位条目（无实体，跳过）。`log_decode` 控制是否打 GBK 转换日志（预扫打、解出遍不打）
fn tar_entry_from_header(
    names: &TarEntryNames,
    header: &Header,
    entry_size: u64,
    log_decode: bool,
    log: Option<&LogSink>,
) -> Result<Option<ScannedTarEntry>, EngineError> {
    let raw_name = &names.raw_path;
    let (decoded_name, converted) = decode_entry_name(raw_name, false);
    if is_unsafe_entry_path(raw_name) || is_unsafe_entry_path(&decoded_name) {
        return Err(format!("归档含不安全路径: {}", raw_name.lossy_text()).into());
    }
    if converted
        && log_decode
        && let Some(log) = log
    {
        crate::contract::emit_log(
            log.as_ref(),
            format!(
                "条目名按 GBK 解码: {} -> {}",
                gotext::quote_bytes(raw_name),
                gotext::quote_bytes(&decoded_name)
            ),
        );
    }
    let clean_name = clean_entry_name(&decoded_name);
    if clean_name.is_empty() {
        return Ok(None);
    }
    let modified = header
        .mtime()
        .ok()
        .filter(|&secs| secs > 0)
        .and_then(|secs| UNIX_EPOCH.checked_add(Duration::from_secs(secs)));
    let mut scanned = ScannedTarEntry {
        clean_name,
        is_dir_entry: false,
        entry_kind: EntryKind::File,
        link_name: GoStr::default(),
        entry_size: entry_size as i64,
        entry_mode: header.mode().unwrap_or(0),
        modified,
    };
    match header.entry_type() {
        regular_type if is_regular_entry_type(regular_type) => {}
        EntryType::Directory => {
            scanned.entry_kind = EntryKind::Dir;
            scanned.is_dir_entry = true;
        }
        EntryType::Symlink => {
            let link_name = &names.raw_link_name;
            if is_unsafe_symlink_target(&scanned.clean_name, link_name) {
                return Err(format!(
                    "归档含不安全符号链接: {} -> {}",
                    scanned.clean_name.lossy_text(),
                    link_name.lossy_text()
                )
                .into());
            }
            scanned.entry_kind = EntryKind::Symlink;
            scanned.link_name = link_name.clone();
        }
        EntryType::Link => {
            let raw_link = &names.raw_link_name;
            let clean_link = GoStr::from_bytes(gopath::clean_bytes(&to_slash_name(raw_link)));
            if is_unsafe_entry_path(raw_link) || clean_link.is_empty() {
                return Err(format!(
                    "归档含不安全硬链接: {} -> {}",
                    scanned.clean_name.lossy_text(),
                    raw_link.lossy_text()
                )
                .into());
            }
            scanned.entry_kind = EntryKind::Hardlink;
            scanned.link_name = clean_link;
        }
        other_entry_type => {
            return Err(format!(
                "归档含不安全条目类型（设备/管道/未知类型 {}）: {}",
                gotext::quote_bytes(&[other_entry_type.as_byte()]),
                scanned.clean_name.lossy_text()
            )
            .into());
        }
    }
    Ok(Some(scanned))
}

/// 符号链接逃逸判定：目标为绝对路径 / 盘符直接拒；相对目标以条目所在目录为锚点解析后逃出
/// 归档根（`..` 开头）也拒——放行归档内部的相对链接（如 `libfoo -> libfoo.1`）
pub fn is_unsafe_symlink_target(entry_name: &GoStr, link_target: &GoStr) -> bool {
    let slash_target = to_slash_name(link_target);
    if slash_target.first() == Some(&b'/') {
        return true;
    }
    let has_drive_segment = slash_target
        .split(|&target_byte| target_byte == b'/')
        .any(|segment| segment.len() == 2 && segment[1] == b':');
    if has_drive_segment {
        return true;
    }
    let resolved = parent_name(entry_name).join(&GoStr::from_bytes(slash_target));
    resolved.starts_with(b"../") || resolved.as_bytes() == b".."
}

/// `path.Dir`（输入已是归一过的条目名）：最后一个 `/` 之前的部分；没有 `/` 是 `.`
fn parent_name(clean_name: &GoStr) -> GoStr {
    match clean_name.iter().rposition(|&name_byte| name_byte == b'/') {
        Some(slash_pos) if slash_pos > 0 => GoStr::from_bytes(&clean_name[..slash_pos]),
        Some(_) => GoStr::from("/"),
        None => GoStr::from("."),
    }
}

/// 预扫一遍全部头：安全检查先全验后动工 + 智能解压判定数据 + 进度总量
fn scan_tar_archive(
    source: &ArchiveSource,
    tar_variant: Format,
    log: Option<&LogSink>,
) -> Result<Vec<ScannedTarEntry>, EngineError> {
    let mut archive = open_tar_stream(source, tar_variant).map_err(tar_open_error)?;
    let mut entries = Vec::new();
    let mut seen_names: HashSet<GoStr> = HashSet::new();
    for next_entry in archive
        .entries()
        .map_err(|io_err| EngineError::from_io(&io_err))?
    {
        let entry = next_entry.map_err(|io_err| {
            EngineError::Message(format!(
                "无法读取 tar 归档: {}",
                describe_tar_error(&io_err)
            ))
        })?;
        if entry.header().entry_type() == EntryType::XGlobalHeader {
            continue; // PAX 全局元数据：无实体
        }
        if cancel::is_cancel_requested() {
            return Err(EngineError::Cancelled);
        }
        let Some(scanned) = tar_entry_from_header(
            &tar_entry_names(&entry),
            entry.header(),
            entry.size(),
            true,
            log,
        )?
        else {
            continue;
        };
        let dedup_key = duplicate_check_key(&scanned.clean_name);
        if !scanned.is_dir_entry && seen_names.contains(&dedup_key) {
            return Err(format!("归档含重复条目名: {}", scanned.clean_name.lossy_text()).into());
        }
        seen_names.insert(dedup_key);
        entries.push(scanned);
    }
    Ok(entries)
}

/// tar / tar.gz 解压管线入口（源可为普通文件或分卷拼接流）：预扫全验 → 智能解压定根 → 顺序写出
pub fn extract_tar(
    source: &ArchiveSource,
    tar_variant: Format,
    options: &ExtractOptions,
    log: Logger,
) -> Result<ExtractStats, EngineError> {
    let scanned_entries = scan_tar_archive(source, tar_variant, log.as_ref())?;

    let mut root_entries = Vec::with_capacity(scanned_entries.len());
    let mut total_files = 0i64;
    let mut total_bytes = 0i64;
    for scanned in &scanned_entries {
        root_entries.push(ScannedEntry {
            clean_name: scanned.clean_name.clone(),
            is_dir_entry: scanned.is_dir_entry,
        });
        if scanned.entry_kind != EntryKind::Dir {
            total_files += 1;
            total_bytes += scanned.entry_size;
        }
    }

    let absolute_target_root =
        prepare_extract_root(&options.output_dir, &source.display_path, &root_entries)?;
    let progress = ProgressReporter::new(total_files, total_bytes, log.clone());
    let mut progress_stop = progress.start("解压中");
    let skipped_files = AtomicI64::new(0);
    let extract_result = extract_tar_stream(
        source,
        tar_variant,
        &absolute_target_root,
        options.force,
        &progress,
        &skipped_files,
        log.as_ref(),
    );
    progress_stop.stop();
    extract_result.map_err(|extract_err| match extract_err {
        EngineError::Cancelled => EngineError::Cancelled,
        EngineError::Message(error_text) => EngineError::Message(format!("解压失败: {error_text}")),
    })?;

    Ok(ExtractStats {
        output: absolute_target_root,
        file_count: progress.done_files(),
        size_bytes: progress.done_bytes(),
        skipped: skipped_files.load(Ordering::SeqCst),
    })
}

/// 第二遍：重新开流逐条落地。串行流式（预扫已全验，此处校验理论上不再触发——
/// 触发即归档在两遍之间被改动，如实报错）
fn extract_tar_stream(
    source: &ArchiveSource,
    tar_variant: Format,
    absolute_root: &str,
    force_overwrite: bool,
    progress: &ProgressReporter,
    skipped_files: &AtomicI64,
    log: Option<&LogSink>,
) -> Result<(), EngineError> {
    let mut archive = open_tar_stream(source, tar_variant)?;
    let root_name = GoStr::from_utf8(absolute_root.to_string());
    // Windows 无特权降级拷贝的前向引用待办
    let mut pending_symlinks: Vec<ScannedTarEntry> = Vec::new();

    for next_entry in archive
        .entries()
        .map_err(|io_err| EngineError::from_io(&io_err))?
    {
        let mut entry =
            next_entry.map_err(|io_err| EngineError::from_io_with(&io_err, describe_tar_error))?;
        if entry.header().entry_type() == EntryType::XGlobalHeader {
            continue;
        }
        if cancel::is_cancel_requested() {
            return Err(EngineError::Cancelled);
        }
        let Some(scanned) = tar_entry_from_header(
            &tar_entry_names(&entry),
            entry.header(),
            entry.size(),
            false,
            log,
        )?
        else {
            continue;
        };
        let target_path = root_name.join(&scanned.clean_name).to_os_string();
        match scanned.entry_kind {
            EntryKind::Dir => {
                writeout::ensure_directory(&target_path)?;
            }
            EntryKind::File => {
                let mut entry_reader = CancelAwareReader::new(&mut entry);
                let copy_options = CopyFileOptions {
                    expected_size: (scanned.entry_size > 0).then_some(scanned.entry_size as u64),
                    modified: scanned.modified,
                };
                let skipped_file = tar_write_out_file(
                    &mut entry_reader,
                    &target_path,
                    scanned.entry_mode,
                    copy_options,
                    force_overwrite,
                    skipped_files,
                    log,
                )
                .map_err(|write_err| wrap_write_failure(&scanned.clean_name, write_err))?;
                if !skipped_file {
                    progress.add_done_file();
                    progress.add_done_bytes(scanned.entry_size);
                }
            }
            EntryKind::Symlink => {
                let link_err = match writeout::create_target_symlink(
                    &target_path,
                    &scanned.link_name,
                    force_overwrite,
                    skipped_files,
                    log,
                ) {
                    Ok(skipped_link) => {
                        if !skipped_link {
                            progress.add_done_file();
                        }
                        continue;
                    }
                    Err(link_err) => link_err,
                };
                if !is_symlink_privilege_error(&link_err) {
                    return Err(EngineError::Message(format!(
                        "写出符号链接 {} 失败: symlink {}: {}",
                        scanned.clean_name.lossy_text(),
                        target_path.to_string_lossy(),
                        gopath::go_io_error_text(&link_err)
                    )));
                }
                // Windows 无符号链接特权（未开开发者模式）：降级为拷贝归档内目标成员。
                // 目标可能前向引用（尚未解出）——先试即拷，不成立入待办，流结束后统一补拷
                if let Some(log) = log {
                    crate::contract::emit_log(
                        log.as_ref(),
                        format!(
                            "Windows 无符号链接特权，降级为内容拷贝: {} -> {}",
                            scanned.clean_name.lossy_text(),
                            scanned.link_name.lossy_text()
                        ),
                    );
                }
                let resolved_name = parent_name(&scanned.clean_name).join(&scanned.link_name);
                let copy_source = root_name.join(&resolved_name).to_os_string();
                if std::fs::symlink_metadata(&copy_source).is_ok() {
                    copy_extracted_file(
                        &copy_source,
                        &target_path,
                        force_overwrite,
                        skipped_files,
                        log,
                    )
                    .map_err(|copy_err| {
                        EngineError::Message(format!(
                            "写出符号链接 {} 失败: {copy_err}",
                            scanned.clean_name.lossy_text()
                        ))
                    })?;
                    progress.add_done_file();
                } else {
                    pending_symlinks.push(scanned);
                }
            }
            EntryKind::Hardlink => {
                let link_source = root_name.join(&scanned.link_name).to_os_string();
                let skipped_hard = copy_extracted_file(
                    &link_source,
                    &target_path,
                    force_overwrite,
                    skipped_files,
                    log,
                )
                .map_err(|copy_err| {
                    EngineError::Message(format!(
                        "写出硬链接 {} 失败: {copy_err}",
                        scanned.clean_name.lossy_text()
                    ))
                })?;
                if !skipped_hard {
                    progress.add_done_file();
                }
            }
        }
    }
    flush_pending_symlink_copies(
        &pending_symlinks,
        absolute_root,
        force_overwrite,
        progress,
        skipped_files,
        log,
    )
}

/// 写出失败的统一包装（取消不包：门面要把它认成取消）
fn wrap_write_failure(clean_name: &GoStr, write_err: EngineError) -> EngineError {
    match write_err {
        EngineError::Cancelled => EngineError::Cancelled,
        EngineError::Message(error_text) => EngineError::Message(format!(
            "写出 {} 失败: {error_text}",
            clean_name.lossy_text()
        )),
    }
}

/// 符号链接特权降级的前向引用收尾：流读完后目标必然全部解出
fn flush_pending_symlink_copies(
    pending_symlinks: &[ScannedTarEntry],
    absolute_root: &str,
    force_overwrite: bool,
    progress: &ProgressReporter,
    skipped_files: &AtomicI64,
    log: Option<&LogSink>,
) -> Result<(), EngineError> {
    let root_name = GoStr::from_utf8(absolute_root.to_string());
    for scanned in pending_symlinks {
        let resolved_name = parent_name(&scanned.clean_name).join(&scanned.link_name);
        let copy_source = root_name.join(&resolved_name).to_os_string();
        let target_path = root_name.join(&scanned.clean_name).to_os_string();
        copy_extracted_file(
            &copy_source,
            &target_path,
            force_overwrite,
            skipped_files,
            log,
        )
        .map_err(|copy_err| {
            EngineError::Message(format!(
                "写出符号链接 {} 失败: {copy_err}",
                scanned.clean_name.lossy_text()
            ))
        })?;
        progress.add_done_file();
    }
    Ok(())
}

/// 是否 Windows 无符号链接特权（未开开发者模式 / 非管理员）
fn is_symlink_privilege_error(link_err: &io::Error) -> bool {
    link_err.raw_os_error() == Some(SYMLINK_PRIVILEGE_ERROR)
}

/// 顺序写出普通文件：独占新建跳过已存在 / force 截断重写（与 zip 同语义）。返回是否跳过
fn tar_write_out_file(
    entry_reader: &mut (impl Read + ?Sized),
    target_path: &OsStr,
    entry_mode: u32,
    copy_options: CopyFileOptions,
    force_overwrite: bool,
    skipped_files: &AtomicI64,
    log: Option<&LogSink>,
) -> Result<bool, EngineError> {
    writeout::ensure_parent_dir(target_path)?;
    let TargetFile::Created(target_file) = writeout::open_target_file(
        target_path,
        entry_mode & PERMISSION_MASK,
        force_overwrite,
        log,
    )?
    else {
        skipped_files.fetch_add(1, Ordering::SeqCst);
        return Ok(true);
    };
    writeout::copy_into_file_with_options(entry_reader, target_file, target_path, copy_options)
        .map_err(|io_err| EngineError::from_io(&io_err))?;
    Ok(false)
}

/// 硬链接落地：复制归档内已解出的目标成员（内容拷贝，跳过 / 覆盖语义与普通文件一致——
/// 不用硬链接系统调用是为了 Windows 无特权场景同样可用）。返回是否跳过
fn copy_extracted_file(
    source_path: &OsStr,
    target_path: &OsStr,
    force_overwrite: bool,
    skipped_files: &AtomicI64,
    log: Option<&LogSink>,
) -> Result<bool, String> {
    let mut source_file = std::fs::File::open(source_path)
        .map_err(|_| format!("硬链接目标未解出: {}", source_path.to_string_lossy()))?;
    let source_meta = source_file.metadata().ok();
    let source_mode = source_meta
        .as_ref()
        .map(|source_info| unix_perm_bits(source_info) & PERMISSION_MASK)
        .unwrap_or(0);
    let copy_options = CopyFileOptions {
        expected_size: source_meta.as_ref().map(std::fs::Metadata::len),
        modified: source_meta.and_then(|meta| meta.modified().ok()),
    };
    tar_write_out_file(
        &mut source_file,
        target_path,
        source_mode,
        copy_options,
        force_overwrite,
        skipped_files,
        log,
    )
    .map_err(|engine_err| engine_err.to_string())
}

/// 元数据里的 Unix 权限位（非 Unix 平台恒为 0）
#[cfg(unix)]
fn unix_perm_bits(source_info: &std::fs::Metadata) -> u32 {
    use std::os::unix::fs::MetadataExt as _;
    source_info.mode()
}

#[cfg(not(unix))]
fn unix_perm_bits(_source_info: &std::fs::Metadata) -> u32 {
    0
}

/// 列出 tar 内容（不解压）：名字做 GBK 修复，原样列出（不像解压那样归一）。
/// PAX 全局元数据头（`g`）不是文件，略过
pub fn list_tar(
    source: &ArchiveSource,
    tar_variant: Format,
) -> Result<ArchiveListing, EngineError> {
    let mut archive = open_tar_stream(source, tar_variant).map_err(tar_open_error)?;
    let mut entries = Vec::new();
    for next_entry in archive
        .entries()
        .map_err(|io_err| EngineError::from_io(&io_err))?
    {
        let entry = next_entry.map_err(|io_err| {
            EngineError::Message(format!(
                "无法读取 tar 归档: {}",
                describe_tar_error(&io_err)
            ))
        })?;
        if entry.header().entry_type() == EntryType::XGlobalHeader {
            continue;
        }
        let raw_name = GoStr::from_bytes(entry.path_bytes().into_owned());
        let (decoded_name, _) = decode_entry_name(&raw_name, false);
        entries.push(ArchiveEntry {
            name: decoded_name,
            size: entry.size() as i64,
            compressed_size: 0, // tar 无逐条压缩尺寸
            is_dir: entry.header().entry_type() == EntryType::Directory,
            encrypted: false,
        });
    }
    Ok(ArchiveListing {
        format: tar_variant,
        comment: GoStr::default(),
        entries,
    })
}

/// tar 完整性校验：逐条读到尾——读得出、读出的字节数与头里声明的一致；读完后把压缩壳读到尾，
/// gzip / xz / zstd / bzip2 的校验和与流尾在这一步才真的被验。不写盘。
/// `tested_entries` 只计真正读完的非目录条目；流断了到此为止（判定类命令：结论照常带回）
pub fn test_tar(source: &ArchiveSource, tar_variant: Format) -> Result<TestReport, EngineError> {
    let mut archive = match open_tar_stream(source, tar_variant) {
        Ok(archive) => archive,
        Err(EngineError::Cancelled) => return Err(EngineError::Cancelled),
        Err(EngineError::Message(error_text)) => {
            return Ok(TestReport {
                format: tar_variant.name(),
                tested_entries: 0,
                failures: vec![error_text],
            });
        }
    };
    let mut tested_entries = 0i64;
    let mut failures = Vec::new();
    let mut reached_end = true;
    for next_entry in archive
        .entries()
        .map_err(|io_err| EngineError::from_io(&io_err))?
    {
        let mut entry = match next_entry {
            Ok(entry) => entry,
            Err(io_err) => {
                failures.push(format!("条目读取失败: {}", describe_tar_error(&io_err)));
                reached_end = false;
                break;
            }
        };
        if entry.header().entry_type() == EntryType::XGlobalHeader {
            continue; // PAX 全局元数据头：没有要校验的数据
        }
        let declared_size = entry.size();
        let is_dir_entry = entry.header().entry_type() == EntryType::Directory;
        let (decoded_name, _) =
            decode_entry_name(&GoStr::from_bytes(entry.path_bytes().into_owned()), false);
        let mut entry_reader = CancelAwareReader::new(&mut entry);
        let copy_result = cancel::drain(&mut entry_reader);
        let read_failure = match copy_result {
            Ok(copied_bytes) if copied_bytes == declared_size => {
                if !is_dir_entry {
                    tested_entries += 1;
                }
                None
            }
            Ok(_) => Some(tarlenient::TAR_TRUNCATED_TEXT.to_string()),
            Err(io_err) => {
                let described = EngineError::from_io_with(&io_err, describe_tar_error);
                if described == EngineError::Cancelled {
                    return Err(EngineError::Cancelled);
                }
                Some(described.to_string())
            }
        };
        if let Some(failure_text) = read_failure {
            failures.push(format!(
                "数据校验失败: {}: {failure_text}",
                decoded_name.lossy_text()
            ));
        }
    }
    if reached_end {
        // 条目全部读完：把压缩壳的剩余部分读到尾（流尾校验）
        let mut inner_reader = archive.into_inner();
        if let Err(io_err) = inner_reader.read_to_end(&mut Vec::new()) {
            if cancel::is_cancel_error(&io_err) {
                return Err(EngineError::Cancelled);
            }
            failures.push(format!(
                "数据校验失败: 压缩流: {}",
                describe_tar_error(&io_err)
            ));
        }
    }
    Ok(TestReport {
        format: tar_variant.name(),
        tested_entries,
        failures,
    })
}

#[cfg(test)]
#[path = "tarread_tests.rs"]
mod tests;
