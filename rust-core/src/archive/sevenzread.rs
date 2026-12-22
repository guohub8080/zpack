//! 7z 读取管线（`core/sevenzip.go` 的读侧与 `core/list.go` 的 7z 部分）。
//!
//! 容器与压缩算法由 `sevenz-rust2` 接管：LZMA / LZMA2 / BZIP2 / PPMd / Deflate 全系、BCJ·BCJ2·
//! ARM·Delta 等过滤器、AES-256 加密与加密头，条目 CRC 由库在读到声明尺寸时校验。
//! 这里只写 zpack 自己的编排——预扫全验（路径安全 / 重名 / 加密明示）→ 智能解压定根 →
//! 压缩块解出（块间并行、块内顺序：固实块里的文件共用一条解码流）。
//!
//! 与 Go 侧的有意不同（差分用例里逐条标了 skip，见 `verify/diff-go.d/archive-read.txt`）：
//! - 加密档案（含加密头）带密码能解；缺密码 / 密码错各有明确文案（Go 报「暂不支持加密 7z」
//!   或库的英文原话）
//! - `list` / `info` 对加密头档案同样出条目并标 `encrypted`（Go 列出空归档、exit 0）
//! - `test` 逐条解码验 CRC（Go 只看结构解析成功）；加密条目没密码计入失败，不再假通过
//! - 密码表逐块生效（块内首个带数据的文件的命中规则说了算；Go 只认 `*` 兜底）
//! - Unix 扩展属性里的符号链接按链接落地（Go 落成装着目标路径的普通文件）；anti 条目跳过
//! - 目标已存在的条目在块尾不解码（放弃整块），块中间照常解码以维持后续文件的历史
//! - 散装归档智能解压的根目录按归档基名去掉 `.7z`（Go 没把 .7z 算进基名，解不出来）
//!
//! 单条落地（跳过判定 / 符号链接载荷 / 半成品清理）在 [`ExtractPlan::extract_entry_stream`]，
//! 与 rar 的逐条目读流共用一份

use std::cell::RefCell;
use std::io::{self, Read};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::SystemTime;

use sevenz_rust2::{Archive, BlockDecoder, Error as SevenzError, Password};

use super::cancel::{self, CancelAwareReader};
use super::common::LogSink;
use super::container::{
    ContainerEntry, EntryOpener, EntryOutcome, ExtractPlan, NameRegistry, archive_password,
    decode_container_entry_name, directory_listing_name, entry_password, summarize_entry_names,
    unverified_encrypted_failure,
};
use super::format::Format;
use super::source::ArchiveSource;
use super::zipread::WRONG_PASSWORD_TEXT;
use super::{
    ArchiveEntry, ArchiveListing, EngineError, ExtractOptions, ExtractStats, Logger, TestReport,
};
use crate::contract::gopath;
use crate::contract::gostr::GoStr;

/// 解压并行度硬上限（与 zip 同款的 32 槽位）
const EXTRACT_MAX_WORKERS: usize = 32;

/// 单块内解码线程数上限（库的钳制值）
const MAX_BLOCK_THREADS: usize = 256;

/// 7z 条目属性里的只读位（FILE_ATTRIBUTE_READONLY）
const ATTRIBUTE_READONLY: u32 = 0x1;

/// Unix 扩展属性标记：7-Zip 在 Unix 上把 st_mode 写进属性的高 16 位
const ATTRIBUTE_UNIX_EXTENSION: u32 = 0x8000;

/// st_mode 的文件类型位与符号链接类型
const FILE_TYPE_MASK: u32 = 0o170_000;
const FILE_TYPE_SYMLINK: u32 = 0o120_000;

/// 7z 的加密方案名（未给密码时的文案用）
const SEVENZ_ENCRYPTION_SCHEME: &str = "7z AES-256";

/// `test` 解码时单块可用的线程数上限
const MAX_TEST_BLOCK_THREADS: usize = 8;

/// 7z 起始签名头的长度（6 字节魔数 + 2 字节版本 + 4 字节 CRC + 20 字节下一头定位）
const SEVENZ_SIGNATURE_HEADER_BYTES: u64 = 32;

/// 出错的位置：读头时还是解码数据时——库自己造的 io 错误只有英文短句，按位置给中文要点
#[derive(Clone, Copy, PartialEq, Eq)]
enum ErrorPhase {
    Header,
    Data,
}

/// 库的错误 → zpack 对外文案（库的 Display 是 Debug，英文原话不透出）
fn describe_sevenz_error(sevenz_err: &SevenzError) -> String {
    describe_sevenz_error_in(sevenz_err, ErrorPhase::Header)
}

/// 同上，按出错的位置区分「头坏了」与「数据坏了」
fn describe_sevenz_error_in(sevenz_err: &SevenzError, phase: ErrorPhase) -> String {
    match sevenz_err {
        SevenzError::PasswordRequired => "归档已加密（7z）：需要 --password 提供密码".to_string(),
        SevenzError::MaybeBadPassword(_) => WRONG_PASSWORD_TEXT.to_string(),
        SevenzError::ChecksumVerificationFailed => "数据损坏（CRC 校验失败）".to_string(),
        SevenzError::NextHeaderCrcMismatch => "归档头损坏（CRC 校验失败）".to_string(),
        SevenzError::BadSignature(_) => "文件头不是 7z 格式".to_string(),
        SevenzError::UnsupportedVersion { major, minor } => {
            format!("不支持的 7z 版本 {major}.{minor}")
        }
        SevenzError::UnsupportedCompressionMethod(method) => {
            format!("暂不支持的 7z 压缩算法: {method}")
        }
        SevenzError::Unsupported(what) => format!("暂不支持的 7z 特性: {what}"),
        SevenzError::ExternalUnsupported => "暂不支持的 7z 特性: 头数据存在附加流里".to_string(),
        SevenzError::Io(io_err, _) => {
            if let Some(inner_err) = io_err
                .get_ref()
                .and_then(|inner_err| inner_err.downcast_ref::<SevenzError>())
            {
                return describe_sevenz_error_in(inner_err, phase);
            }
            // 没有内层错误对象的是系统错误（磁盘读失败之类），照 Go 的文案报；
            // 库与解码器自己造的（"dist overflow" 这类英文短句）只报要点
            if io_err.get_ref().is_none() {
                return gopath::go_io_error_text(io_err);
            }
            if io_err.kind() == io::ErrorKind::UnexpectedEof {
                return "7z 归档不完整（数据被截断）".to_string();
            }
            match phase {
                ErrorPhase::Header => "归档头结构非法或已损坏".to_string(),
                ErrorPhase::Data => "数据损坏（解码失败）".to_string(),
            }
        }
        SevenzError::MaxMemLimited {
            actaul_kb: actual_kb,
            ..
        } => {
            format!("解压所需的字典内存（{actual_kb} KB）超出上限")
        }
        // 库的零散描述是英文短句，只报要点
        SevenzError::Other(_) => "归档头结构非法或已损坏".to_string(),
        SevenzError::FileOpen(_, _) => "无法打开归档文件".to_string(),
        SevenzError::FileNotFound => "归档里没有这个条目".to_string(),
        SevenzError::EntryLimitExceeded { max, actual } => {
            format!("归档声明的条目数（{actual}）超出上限 {max}")
        }
        SevenzError::TotalSizeLimitExceeded { max, actual } => {
            format!("归档声明的总尺寸（{actual} 字节）超出上限 {max} 字节")
        }
        _ => "归档头结构非法或已损坏".to_string(),
    }
}

/// 最里层的库错误（Io 包着另一个 7z 错误时拆到不再包为止）
fn root_sevenz_error(sevenz_err: &SevenzError) -> &SevenzError {
    match sevenz_err {
        SevenzError::Io(io_err, _) => match io_err
            .get_ref()
            .and_then(|inner_err| inner_err.downcast_ref::<SevenzError>())
        {
            Some(inner_err) => root_sevenz_error(inner_err),
            None => sevenz_err,
        },
        _ => sevenz_err,
    }
}

/// 解码数据时的库错误 → 对外文案。加密条目解不出来多半是密码不对——库分不清密码错与数据坏
/// （拿到的是一堆乱码，LZMA 报的什么控制字节非法），统一按密码错报；解密认证书通过、只是
/// 文件 CRC 不符的才是真损坏
fn describe_sevenz_data_error(sevenz_err: &SevenzError, encrypted: bool) -> String {
    if encrypted
        && !matches!(
            root_sevenz_error(sevenz_err),
            SevenzError::ChecksumVerificationFailed
        )
    {
        return WRONG_PASSWORD_TEXT.to_string();
    }
    describe_sevenz_error_in(sevenz_err, ErrorPhase::Data)
}

/// 条目读流上的 io 错误 → 对外文案：库里包着的 7z 错误拆出来报；解码器直接抛上来的
/// io 错误（没有内层对象的是系统错误，其余是英文短句）同样按加密与否给要点
fn describe_sevenz_data_io_error(io_err: &io::Error, encrypted: bool) -> String {
    match io_err
        .get_ref()
        .and_then(|inner_err| inner_err.downcast_ref::<SevenzError>())
    {
        Some(sevenz_err) => describe_sevenz_data_error(sevenz_err, encrypted),
        None if encrypted => WRONG_PASSWORD_TEXT.to_string(),
        None if io_err.get_ref().is_none() => gopath::go_io_error_text(io_err),
        None if io_err.kind() == io::ErrorKind::UnexpectedEof => {
            "7z 归档不完整（数据被截断）".to_string()
        }
        None => "数据损坏（解码失败）".to_string(),
    }
}

/// 库给的条目读流：io 错误在源头换成 zpack 文案（校验失败等库错误包在 io::Error 里）
struct SevenzEntryStream<'stream> {
    inner: &'stream mut dyn Read,
    /// 这一条带加密（解不出来按密码错报）
    encrypted: bool,
}

impl Read for SevenzEntryStream<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf).map_err(|io_err| {
            io::Error::other(describe_sevenz_data_io_error(&io_err, self.encrypted))
        })
    }
}

/// 读归档头（加密头用 `password` 解开）；失败文案带「无法读取 7z 归档」前缀
fn read_archive(source: &ArchiveSource, password: &str) -> Result<Archive, EngineError> {
    // 连签名头都不够长：库会拿后面的杂字节当版本号报「不支持的版本」，这里直接说截断
    if source.size() < SEVENZ_SIGNATURE_HEADER_BYTES {
        return Err("无法读取 7z 归档: 归档头不完整（文件被截断）"
            .to_string()
            .into());
    }
    let mut stream = source.open_stream()?;
    Archive::read(&mut stream, &Password::from(password)).map_err(|sevenz_err| {
        // 给了密码还是 PasswordRequired：库拿条目 CRC 验过，是这个密码不对
        let error_text = match &sevenz_err {
            SevenzError::PasswordRequired if !password.is_empty() => {
                WRONG_PASSWORD_TEXT.to_string()
            }
            _ => describe_sevenz_error(&sevenz_err),
        };
        EngineError::Message(format!("无法读取 7z 归档: {error_text}"))
    })
}

/// 预扫结果：条目清单、归档文件下标 → 条目下标、每个压缩块的密码
struct SevenzPlan {
    entries: Vec<ContainerEntry>,
    /// 条目带数据流（要解码）；false = 目录 / 空文件，不需要解码
    streamed: Vec<bool>,
    /// 归档文件下标 → 条目下标（anti 条目与根占位条目为 None）
    entry_index_of_file: Vec<Option<usize>>,
    block_passwords: Vec<Password>,
    /// 带数据却没密码可解的加密条目名（`test` 的「未校验」明细；解压时直接报错）
    unverified_names: Vec<GoStr>,
    /// 含没密码可解的加密条目的压缩块（`test` 整块跳过，不重复点名）
    unverified_blocks: Vec<bool>,
}

/// 空读流（目录 / 空文件条目的 opener）
fn empty_opener() -> EntryOpener {
    Arc::new(|| Ok(Box::new(io::empty()) as Box<dyn Read + Send>))
}

/// 预扫：名字解码 / 路径安全 / 重名 / 加密识别，算出每个压缩块用的密码（先全验后动工）
fn plan_sevenz_entries(
    archive: &Archive,
    options: &ExtractOptions,
    log: Option<&LogSink>,
) -> Result<SevenzPlan, EngineError> {
    let mut plan = SevenzPlan {
        entries: Vec::with_capacity(archive.files.len()),
        streamed: Vec::with_capacity(archive.files.len()),
        entry_index_of_file: vec![None; archive.files.len()],
        block_passwords: vec![Password::empty(); archive.blocks.len()],
        unverified_names: Vec::new(),
        unverified_blocks: vec![false; archive.blocks.len()],
    };
    let mut resolved_blocks = vec![false; archive.blocks.len()];
    let mut registry = NameRegistry::new();
    for (file_index, file) in archive.files.iter().enumerate() {
        if file.is_anti_item {
            continue; // 反条目是增量归档的删除标记：没有本体
        }
        let raw_name = GoStr::from_utf8(file.name.clone());
        let Some(clean_name) = decode_container_entry_name(&raw_name, log)? else {
            continue;
        };
        let block_index = archive.stream_map.file_block_index[file_index];
        let encrypted = archive.is_file_encrypted(file_index);
        if encrypted
            && file.has_stream
            && let Some(block_index) = block_index
            && !resolved_blocks[block_index]
        {
            // 块密码：块内首个带数据的文件说了算（同块文件共用一条解码流）
            resolved_blocks[block_index] = true;
            let block_password = entry_password(&raw_name, options);
            plan.block_passwords[block_index] = Password::from(block_password.as_str());
        }
        // 空条目没有数据流可解，加密块里也不需要密码
        let needs_password = encrypted && file.has_stream;
        let has_password = !needs_password
            || block_index.is_some_and(|block_index| !plan.block_passwords[block_index].is_empty());
        let unix_mode = (file.has_windows_attributes
            && file.windows_attributes & ATTRIBUTE_UNIX_EXTENSION != 0)
            .then_some(file.windows_attributes >> 16);
        let is_symlink_payload = !file.is_directory
            && unix_mode.is_some_and(|mode| mode & FILE_TYPE_MASK == FILE_TYPE_SYMLINK);
        let unix_file_mode = unix_mode.map(|mode| mode & 0o777).filter(|mode| *mode != 0);
        let file_mode =
            unix_file_mode.unwrap_or(if file.windows_attributes & ATTRIBUTE_READONLY != 0 {
                0o444
            } else {
                0o644
            });
        let mut entry = if file.is_directory {
            ContainerEntry::dir(raw_name.clone(), clean_name.clone())
        } else if is_symlink_payload {
            ContainerEntry::symlink_payload(
                raw_name.clone(),
                clean_name.clone(),
                file_mode,
                empty_opener(),
            )
        } else {
            ContainerEntry::file(
                raw_name.clone(),
                clean_name.clone(),
                file_mode,
                empty_opener(),
            )
        };
        entry.size = file.size;
        entry.encrypted = encrypted;
        if file.has_last_modified_date {
            entry.modified = Some(SystemTime::from(file.last_modified_date));
        }
        registry.register(&clean_name, entry.kind)?;
        if !has_password {
            plan.unverified_names.push(raw_name);
            plan.unverified_blocks[block_index.expect("带数据的条目必属于某个压缩块")] = true;
        }
        plan.entry_index_of_file[file_index] = Some(plan.entries.len());
        plan.streamed.push(file.has_stream);
        plan.entries.push(entry);
    }
    Ok(plan)
}

/// 压缩块的清单：带数据的块下标，以及每块里最后一个带数据的文件下标
/// （它之后只剩空条目：跳过它就能放弃整块）
fn collect_data_blocks(archive: &Archive) -> (Vec<usize>, Vec<Option<usize>>) {
    let block_count = archive.blocks.len();
    let last_stream_file: Vec<Option<usize>> = (0..block_count)
        .map(|block_index| {
            // 块的文件区间到下一块的起点为止（末块到文件清单末尾）
            let first_file = archive.stream_map.block_first_file_index[block_index];
            let end_file = archive
                .stream_map
                .block_first_file_index
                .get(block_index + 1)
                .copied()
                .unwrap_or(archive.files.len());
            (first_file..end_file)
                .rev()
                .take_while(|&file_index| {
                    archive.stream_map.file_block_index[file_index] == Some(block_index)
                })
                .find(|&file_index| archive.files[file_index].has_stream)
        })
        .collect();
    let data_blocks: Vec<usize> = (0..block_count)
        .filter(|&block_index| last_stream_file[block_index].is_some())
        .collect();
    (data_blocks, last_stream_file)
}

/// 压缩块解出的共享状态：归档头、预扫结果、块游标
struct SevenzJob {
    archive: Arc<Archive>,
    plan: Arc<SevenzPlan>,
    /// 每个压缩块里最后一个带数据的文件下标
    last_stream_file: Vec<Option<usize>>,
    /// 带数据的压缩块下标（工人的任务队列）
    data_blocks: Vec<usize>,
    next_block: AtomicUsize,
    /// 单块内解码用的线程数（LZMA2 多线程流才用得上）
    threads_per_block: u32,
}

impl SevenzJob {
    fn new(archive: Archive, plan: SevenzPlan, threads_per_block: usize) -> Self {
        let (data_blocks, last_stream_file) = collect_data_blocks(&archive);
        SevenzJob {
            archive: Arc::new(archive),
            plan: Arc::new(plan),
            last_stream_file,
            data_blocks,
            next_block: AtomicUsize::new(0),
            threads_per_block: threads_per_block as u32,
        }
    }

    /// 带数据的压缩块数（并行度按它封顶）
    fn data_block_count(archive: &Archive) -> usize {
        collect_data_blocks(archive).0.len()
    }

    /// 工人领下一个压缩块；首错 / 取消之后不再领
    fn next_block(&self, extract_plan: &ExtractPlan) -> Option<usize> {
        if extract_plan.stopped() {
            return None;
        }
        let next_index = self.next_block.fetch_add(1, Ordering::SeqCst);
        self.data_blocks.get(next_index).copied()
    }
}

/// 回调里塞不进 zpack 的错误类型：先记进单元格，再给库一个中止信号
const ABORT_SIGNAL: &str = "zpack abort";

/// 给库的中止信号（zpack 自己的错误另存在单元格）
fn abort_signal() -> SevenzError {
    SevenzError::from(io::Error::other(ABORT_SIGNAL))
}

/// 回调正在处理的归档文件下标：出错时点名用
fn current_file_name(job: &SevenzJob, first_file_index: usize, visited_files: usize) -> GoStr {
    let current_index = first_file_index + visited_files.saturating_sub(1);
    job.archive
        .files
        .get(current_index)
        .map(|file| GoStr::from_utf8(file.name.clone()))
        .unwrap_or_default()
}

/// 解一个压缩块：块内条目顺序解出；首错记下并放弃这一块
fn decode_block(
    job: &SevenzJob,
    extract_plan: &ExtractPlan,
    block_index: usize,
    stream: &mut ArchiveSource,
) {
    let first_file_index = job.archive.stream_map.block_first_file_index[block_index];
    let mut visited_files = 0usize;
    // zpack 自己的失败（出错的条目下标 + 原因）：库只拿到一个中止信号
    let failure: RefCell<Option<(usize, EngineError)>> = RefCell::new(None);
    let decoder = BlockDecoder::new(
        job.threads_per_block,
        block_index,
        &job.archive,
        &job.plan.block_passwords[block_index],
        stream,
    );
    let decode_result = decoder.for_each_entries(&mut |file, reader| {
        let file_index = first_file_index + visited_files;
        visited_files += 1;
        if !file.has_stream {
            return Ok(true); // 目录 / 空文件已在第一阶段落地
        }
        let Some(entry_index) = job.plan.entry_index_of_file[file_index] else {
            return Ok(true); // anti 条目：照常读过，不落地
        };
        if extract_plan.cancel_requested() {
            *failure.borrow_mut() = Some((entry_index, EngineError::Cancelled));
            return Err(abort_signal());
        }
        let entry = &job.plan.entries[entry_index];
        // 目标已存在即跳过（不解码）；符号链接载荷条目读完目标再换成链接
        let mut entry_stream = SevenzEntryStream {
            inner: reader,
            encrypted: job.archive.is_file_encrypted(file_index),
        };
        match extract_plan.extract_entry_stream(entry, &mut entry_stream) {
            Ok(EntryOutcome::Extracted) => {
                extract_plan.note_outcome(entry, EntryOutcome::Extracted);
                Ok(true)
            }
            Ok(EntryOutcome::Skipped) => {
                extract_plan.note_outcome(entry, EntryOutcome::Skipped);
                // 块尾的条目跳过即可放弃整块；块中间的照常解码，后面的文件要它的历史
                Ok(job.last_stream_file[block_index] != Some(file_index))
            }
            Ok(EntryOutcome::Directory) => Ok(true),
            Err(entry_err) => {
                *failure.borrow_mut() = Some((entry_index, entry_err));
                Err(abort_signal())
            }
        }
    });
    let Err(sevenz_err) = decode_result else {
        return;
    };
    match failure.borrow_mut().take() {
        Some((entry_index, entry_err)) => {
            // 块之间是并行的：带着条目下标记，多个块同时失败时对外报归档顺序最靠前的那个
            extract_plan.fail_entry_at(entry_index, &job.plan.entries[entry_index], entry_err);
        }
        None => {
            // 回调之外出错：还没访问到的第一条带数据的文件就是出事的那条
            let stream_files = stream_files_in_block(&job.archive, block_index);
            let failing_index = stream_files
                .iter()
                .copied()
                .find(|&file_index| file_index >= first_file_index + visited_files)
                .or_else(|| stream_files.first().copied());
            extract_plan.fail(EngineError::Message(format!(
                "写出 {} 失败: {}",
                current_file_name(job, first_file_index, visited_files).lossy_text(),
                describe_sevenz_data_error(
                    &sevenz_err,
                    failing_index
                        .is_some_and(|file_index| job.archive.is_file_encrypted(file_index))
                )
            )))
        }
    }
}

/// 工人循环：领压缩块 → 解码落地；出错 / 取消即收工
fn run_sevenz_worker(job: &SevenzJob, extract_plan: &ExtractPlan, source: &ArchiveSource) {
    let opened_stream = source.open_stream();
    let mut stream = match opened_stream {
        Ok(opened) => opened,
        Err(open_err) => {
            extract_plan.fail(EngineError::Message(open_err));
            return;
        }
    };
    while let Some(block_index) = job.next_block(extract_plan) {
        decode_block(job, extract_plan, block_index, &mut stream);
    }
}

/// 解压并行度：钳到 [1, 32]
fn clamp_worker_count(jobs: usize) -> usize {
    jobs.clamp(1, EXTRACT_MAX_WORKERS)
}

/// 7z 解压入口：读头 → 预扫全验 → 智能解压定根 → 空条目先落地 → 压缩块解出（块间并行）
pub fn extract_sevenz(
    source: &ArchiveSource,
    options: &ExtractOptions,
    log: Logger,
) -> Result<ExtractStats, EngineError> {
    let archive = read_archive(
        source,
        &archive_password(&options.password, options.password_resolver.as_ref()),
    )?;
    let plan = plan_sevenz_entries(&archive, options, log.as_ref())?;
    if !plan.unverified_names.is_empty() {
        return Err(
            format!("归档已加密（{SEVENZ_ENCRYPTION_SCHEME}）：需要 --password 提供密码").into(),
        );
    }
    let extract_plan = ExtractPlan::new(source, options, &plan.entries, log)?;
    let mut progress_stop = extract_plan.progress.start("解压中");

    // 第一阶段：不占数据流的条目（目录 / 空文件）不需要解码，直接落地
    let mut aborted = false;
    for (entry_index, entry) in plan.entries.iter().enumerate() {
        if plan.streamed[entry_index] {
            continue;
        }
        match extract_plan.extract_entry(entry) {
            Ok(outcome) => extract_plan.note_outcome(entry, outcome),
            Err(entry_err) => {
                extract_plan.fail_entry(entry, entry_err);
                aborted = true;
                break;
            }
        }
    }

    if !aborted {
        // 第二阶段：压缩块。单块（典型固实归档）用满并行度做 LZMA2 多线程解码，多块则块间并行
        let jobs = clamp_worker_count(options.jobs);
        let worker_count = jobs.min(SevenzJob::data_block_count(&archive)).max(1);
        let job = SevenzJob::new(
            archive,
            plan,
            (jobs / worker_count).clamp(1, MAX_BLOCK_THREADS),
        );
        std::thread::scope(|thread_scope| {
            let spawned: Vec<_> = (1..worker_count)
                .map(|_| thread_scope.spawn(|| run_sevenz_worker(&job, &extract_plan, source)))
                .collect();
            run_sevenz_worker(&job, &extract_plan, source);
            for handle in spawned {
                let _ = handle.join();
            }
        });
    }
    progress_stop.stop();
    extract_plan.finish()
}

/// 一个压缩块的校验结果
struct BlockTest {
    /// 真正读到尾的带数据条目数
    tested: usize,
    /// 出错的归档文件下标与原因（None = 这一块全过）
    failure: Option<(usize, String)>,
    /// 出错之后没轮到的归档文件下标（固实块断了，后面的都解不了）
    unreached: Vec<usize>,
    cancelled: bool,
}

/// 压缩块里带数据的归档文件下标（升序）
fn stream_files_in_block(archive: &Archive, block_index: usize) -> Vec<usize> {
    let first_file = archive.stream_map.block_first_file_index[block_index];
    let end_file = archive
        .stream_map
        .block_first_file_index
        .get(block_index + 1)
        .copied()
        .unwrap_or(archive.files.len());
    (first_file..end_file)
        .filter(|&file_index| {
            archive.stream_map.file_block_index[file_index] == Some(block_index)
                && archive.files[file_index].has_stream
        })
        .collect()
}

/// 校验一个压缩块：条目逐个读到尾（库在读尽时验 CRC 与声明尺寸），不写盘
fn test_block(job: &SevenzJob, block_index: usize, stream: &mut ArchiveSource) -> BlockTest {
    let stream_files = stream_files_in_block(&job.archive, block_index);
    let first_file_index = job.archive.stream_map.block_first_file_index[block_index];
    let mut visited_files = 0usize;
    let mut tested = 0usize;
    // 回调里正在读的那一条出错：记下下标；回调之外出错（解码器都建不起来）时留空
    let mut failing_in_callback: Option<usize> = None;
    let mut cancelled = false;
    let decoder = BlockDecoder::new(
        job.threads_per_block,
        block_index,
        &job.archive,
        &job.plan.block_passwords[block_index],
        stream,
    );
    let decode_result = decoder.for_each_entries(&mut |file, reader| {
        let file_index = first_file_index + visited_files;
        visited_files += 1;
        if !file.has_stream {
            return Ok(true);
        }
        let mut cancel_aware = CancelAwareReader::new(reader);
        match cancel::drain(&mut cancel_aware) {
            Ok(_) => {
                tested += 1;
                Ok(true)
            }
            Err(copy_err) if cancel::is_cancel_error(&copy_err) => {
                cancelled = true;
                Err(abort_signal())
            }
            Err(copy_err) => {
                failing_in_callback = Some(file_index);
                Err(SevenzError::from(copy_err))
            }
        }
    });
    let failure = if cancelled {
        None
    } else {
        match decode_result {
            Ok(_) => None,
            Err(sevenz_err) => {
                // 回调之外出错：还没访问到的第一条带数据的文件就是出事的那条
                failing_in_callback
                    .or_else(|| {
                        stream_files
                            .iter()
                            .copied()
                            .find(|&file_index| file_index >= first_file_index + visited_files)
                    })
                    .map(|file_index| {
                        (
                            file_index,
                            describe_sevenz_data_error(
                                &sevenz_err,
                                job.archive.is_file_encrypted(file_index),
                            ),
                        )
                    })
            }
        }
    };
    let unreached = match failure {
        Some((failing_index, _)) => stream_files
            .into_iter()
            .skip_while(|&file_index| file_index <= failing_index)
            .collect(),
        None => Vec::new(),
    };
    BlockTest {
        tested,
        failure,
        unreached,
        cancelled,
    }
}

/// `test` 解码单块用的线程数：核数的一半，钳到 [1, 8]
fn test_block_threads() -> usize {
    let cpu_count = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1);
    (cpu_count / 2).clamp(1, MAX_TEST_BLOCK_THREADS)
}

/// 7z 完整性校验：逐条解码到尾验 CRC，不写盘。没给密码的加密条目无法校验，计入失败明细；
/// 头都读不出（加密头没密码 / 伪头）同样是判定失败而不是 error_info
pub fn test_sevenz(source: &ArchiveSource, password: &str) -> Result<TestReport, EngineError> {
    let archive = match read_archive(source, password) {
        Ok(archive) => archive,
        Err(EngineError::Message(open_err)) => {
            return Ok(TestReport {
                format: Format::SevenZ.name(),
                tested_entries: 0,
                failures: vec![open_err],
            });
        }
        Err(cancelled @ EngineError::Cancelled) => return Err(cancelled),
    };
    let options = ExtractOptions {
        archive_path: source.display_path.clone(),
        output_dir: String::new(),
        force: false,
        jobs: 1,
        password: password.to_string(),
        password_resolver: None,
        temp_dir: String::new(),
    };
    let plan = plan_sevenz_entries(&archive, &options, None)?;
    // 空条目没有数据可验，计为通过
    let mut tested_entries: i64 = plan
        .entries
        .iter()
        .zip(&plan.streamed)
        .filter(|(entry, streamed)| !**streamed && !entry.is_dir())
        .count() as i64;
    let mut failures = Vec::new();
    if !plan.unverified_names.is_empty() {
        failures.push(unverified_encrypted_failure(
            &plan.unverified_names,
            SEVENZ_ENCRYPTION_SCHEME,
        ));
    }
    let job = SevenzJob::new(archive, plan, test_block_threads());
    let mut stream = source.open_stream()?;
    for &block_index in &job.data_blocks {
        // 块里带数据的加密条目没密码：整块没法验，已计入「加密条目未校验」
        if job.plan.unverified_blocks[block_index] {
            continue;
        }
        let block_test = test_block(&job, block_index, &mut stream);
        if block_test.cancelled {
            return Err(EngineError::Cancelled);
        }
        tested_entries += block_test.tested as i64;
        if let Some((failing_index, failure_text)) = block_test.failure {
            failures.push(format!(
                "CRC 校验失败: {}: {failure_text}",
                GoStr::from_utf8(job.archive.files[failing_index].name.clone()).lossy_text()
            ));
            if !block_test.unreached.is_empty() {
                // 固实块从这里断了，后面的条目都没解到
                let unreached_names: Vec<GoStr> = block_test
                    .unreached
                    .iter()
                    .map(|&file_index| GoStr::from_utf8(job.archive.files[file_index].name.clone()))
                    .collect();
                failures.push(format!(
                    "校验中断，其后 {} 个条目未校验: {}",
                    unreached_names.len(),
                    summarize_entry_names(&unreached_names)
                ));
            }
        }
    }
    Ok(TestReport {
        format: Format::SevenZ.name(),
        tested_entries,
        failures,
    })
}

/// 列出 7z 内容（不解压）：名字原样列出（目录带尾斜杠）；加密头档案要密码才列得出
pub fn list_sevenz(source: &ArchiveSource, password: &str) -> Result<ArchiveListing, EngineError> {
    let archive = read_archive(source, password)?;
    let entries = archive
        .files
        .iter()
        .enumerate()
        .map(|(file_index, file)| ArchiveEntry {
            name: directory_listing_name(&GoStr::from_utf8(file.name.clone()), file.is_directory),
            size: file.size as i64,
            compressed_size: 0, // 固实块里的文件分不出逐条压缩尺寸
            is_dir: file.is_directory,
            encrypted: archive.is_file_encrypted(file_index),
        })
        .collect();
    Ok(ArchiveListing {
        format: Format::SevenZ,
        comment: GoStr::default(),
        entries,
    })
}
