//! 归档引擎：容器（zip / tar）、单流压缩、分卷源、格式嗅探与解压管线。
//!
//! 容器与压缩算法由成熟 crate 接管，这里只写 zpack 自己的编排、安全校验与对外文案
//! （错误文案即 CLI 的 `error_info`）。对外的入口 [`extract`] / [`list_archive`] /
//! [`test_archive`] 是 `core.Extract`、`core.ListArchive`、
//! `core.TestArchiveWithPassword` 的移植，CLI 与 GUI 共用。
//!
//! 引擎不写流、不退出进程、不认识 JSON：过程日志经 [`LogSink`] 回调注入，结论用结构体返回。

pub mod arread;
pub mod asarread;
pub mod cabread;
pub mod cancel;
pub mod collect;
pub mod common;
pub mod container;
pub mod deflate;
pub mod format;
pub mod gbk;
#[allow(clippy::module_inception)]
pub mod gbk_table;
pub mod glob;
pub mod highratio;
pub mod isoread;
pub mod legacy;
pub mod passtable;
pub mod rarread;
pub mod sevenzcli;
pub mod sevenzread;
pub mod sevenzwrite;
pub mod single;
pub mod source;
pub mod stream;
pub mod tarlenient;
pub mod tarread;
pub mod tarwrite;
pub mod volumes;
pub mod wimread;
pub mod workqueue;
pub mod writeout;
pub mod zipaes;
pub mod zipread;
pub mod zipstore;
pub mod zipwrite;
pub mod zpackignore;

#[cfg(test)]
#[path = "containertests.rs"]
mod containertests;

#[cfg(test)]
#[path = "cabfixture.rs"]
pub(crate) mod cabfixture;

#[cfg(test)]
#[path = "tarfixture.rs"]
pub(crate) mod tarfixture;

#[cfg(test)]
#[path = "wimfixture.rs"]
pub(crate) mod wimfixture;

#[cfg(test)]
#[path = "isofixture.rs"]
pub(crate) mod isofixture;

#[cfg(test)]
#[path = "arfixture.rs"]
pub(crate) mod arfixture;

#[cfg(test)]
#[path = "asarfixture.rs"]
pub(crate) mod asarfixture;

use std::fmt;
use std::io;

use crate::contract::gopath;
use crate::contract::gostr::GoStr;

pub use collect::{CompressTask, EntryFilter, collect_all_entries};
pub use common::LogSink;
pub use format::{Format, SniffFailure, archive_base_name, detect_write_format, sniff};
pub use passtable::PasswordTable;
pub use source::ArchiveSource;
pub use zpackignore::IgnoreSet;

/// 过程日志出口：`None` = 静默（`--quiet` 与不需要日志的调用方）
pub type Logger = Option<LogSink>;

/// 引擎错误：带对外文案的失败，或用户取消（门面把取消转成「操作已被用户取消」）
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineError {
    /// 文案即 CLI 的 `error_info`
    Message(String),
    Cancelled,
}

impl From<String> for EngineError {
    fn from(text: String) -> Self {
        EngineError::Message(text)
    }
}

impl From<&str> for EngineError {
    fn from(text: &str) -> Self {
        EngineError::Message(text.to_string())
    }
}

impl fmt::Display for EngineError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EngineError::Message(text) => formatter.write_str(text),
            EngineError::Cancelled => formatter.write_str(cancel::CANCEL_MESSAGE),
        }
    }
}

impl EngineError {
    /// 读流 / 写盘的 io::Error：取消检查点 → [`EngineError::Cancelled`]；其余经 `describe` 变成对外文案
    pub fn from_io_with(io_err: &io::Error, describe: fn(&io::Error) -> String) -> Self {
        if cancel::is_cancel_error(io_err) {
            EngineError::Cancelled
        } else {
            EngineError::Message(describe(io_err))
        }
    }

    /// [`EngineError::from_io_with`] 的缺省形态：解码层 / tar 适配层给过中文要点的照用，
    /// 其余系统错误按 Go 的文案（截断类的要点带着 `UnexpectedEof` 类别，不能被系统 EOF 文案盖掉）
    pub fn from_io(io_err: &io::Error) -> Self {
        match stream::described_failure(io_err) {
            Some(described) => EngineError::Message(described),
            None => Self::from_io_with(io_err, gopath::go_io_error_text),
        }
    }
}

/// 解压入参
#[derive(Clone, Debug)]
pub struct ExtractOptions {
    /// 归档路径（绝对路径；格式由魔数识别，不靠扩展名）
    pub archive_path: String,
    /// 显式输出目录；空串 = 智能解压（unar 语义）
    pub output_dir: String,
    /// true 覆盖已存在；false 原子跳过（结果 Skipped 计数）
    pub force: bool,
    /// 并行度：zip 解压有效（上限 32）；tar 单流忽略
    pub jobs: usize,
    /// 加密归档密码；空串遇加密报「需要 --password」
    pub password: String,
    /// 逐文件密码解析（`--password-table`）；命中的条目用它，未命中回退 `password`
    pub password_resolver: Option<PasswordTable>,
    /// 临时落点（`--temp-dir`）；空串 = 系统临时目录。cab 这类要整文件夹先解出来的格式会把
    /// 装不下的数据溢写到这里（Windows 上 %TEMP% 几乎总在 C: 盘，大归档指定到目标盘更稳）
    pub temp_dir: String,
}

/// 压缩入参（路径由调用方解析为可直用形式；校验语义见各字段注释）
#[derive(Clone, Debug)]
pub struct CompressOptions {
    /// 输入（目录/文件混合，目录以目录名为包内根前缀）
    pub inputs: Vec<String>,
    /// 归档输出路径（绝对路径；扩展名决定写格式）
    pub output: String,
    /// 按名 / glob 排除（默认垃圾清单之外追加）
    pub excludes: Vec<String>,
    /// 0-9 压缩档：zip 的 deflate、各压缩壳与 7z 共用（0 = 全 Store 或最快档）。
    /// zip 的整条目小文件在 7-9 档走 libdeflate（[`highratio`]），大文件分块仍是 zlib
    pub level: u32,
    /// 并行度：zip 条目级 / 分块并行（上限 64）、tar.gz 并行 gzip、tar.zst 多线程、7z `-mmt=`（0 交给引擎自动调度）
    pub jobs: usize,
    /// 分卷大小（字节）；> 0 = 整档写完后按此大小切分 `.001/.002/...`（下限 64KB）
    pub volume_size: i64,
    /// 加密 zip / 7z 写入密码；空串 = 不加密
    pub password: String,
    /// zip 归档注释（EOCD comment，最长 65535 字节）
    pub comment: String,
    /// 逐文件密码解析（`--password-table`）；命中的条目用它，未命中回退 `password`
    pub password_resolver: Option<PasswordTable>,
    /// 临时落点（`--temp-dir`）；空串 = 系统临时目录
    pub temp_dir: String,
}

/// 压缩产物统计（成功输出契约的 data 载荷）
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompressStats {
    /// 归档绝对路径（分卷时是首卷）
    pub archive: String,
    /// 入包条目数
    pub file_count: usize,
    /// 归档字节数（分卷时是各卷之和）
    pub size_bytes: i64,
}

/// 解压统计（成功输出契约的 data 载荷）
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtractStats {
    /// 实际解压根目录（绝对路径）
    pub output: String,
    /// 解出条目数（不含目录条目）
    pub file_count: i64,
    /// 解出总字节
    pub size_bytes: i64,
    /// 因已存在而跳过的条目数
    pub skipped: i64,
}

/// 归档条目（列表输出用）
#[derive(Clone, Debug)]
pub struct ArchiveEntry {
    pub name: GoStr,
    pub size: i64,
    pub compressed_size: i64,
    pub is_dir: bool,
    pub encrypted: bool,
}

/// 列出来的归档内容
#[derive(Clone, Debug)]
pub struct ArchiveListing {
    pub format: Format,
    /// 归档注释（目前只有 zip 有）
    pub comment: GoStr,
    pub entries: Vec<ArchiveEntry>,
}

/// 归档元数据（list / info 的载荷来源）
#[derive(Clone, Debug)]
pub struct ArchiveInfo {
    pub format: &'static str,
    /// 归档注释（目前只有 zip 有）
    pub comment: GoStr,
    pub entries: Vec<ArchiveEntry>,
    /// 归档文件尺寸（分卷归档 = 各卷之和）
    pub archive_size: i64,
    /// 非目录条目数 / 目录条目数
    pub file_count: i64,
    pub dir_count: i64,
    pub total_uncompressed: i64,
    pub total_compressed: i64,
    /// 归档尺寸 ÷ 解压后总尺寸（两者都大于 0 才有，否则为 0）
    pub compression_ratio: f64,
    /// 任一条目带加密标记即 true
    pub encrypted: bool,
}

/// 完整性校验的结论：有没有失败明细由调用方判定（判定类命令）
#[derive(Clone, Debug)]
pub struct TestReport {
    pub format: &'static str,
    /// 真正校验过的文件数
    pub tested_entries: i64,
    pub failures: Vec<String>,
}

/// 压缩前的统一收集：`.zpackignore` + 排除规则 → 条目，再把输出文件自己摘出去。
/// 输出路径同时是输入之一 = 直接报错（归档会把自己写没）；输出文件落在某个被遍历的
/// 输入目录里（`compress . --output ./out.zip`）= 跳过它并提示（Go 会把正在写的归档打进去）
pub fn collect_for_compress(
    options: &CompressOptions,
    log: Logger,
) -> Result<Vec<CompressTask>, EngineError> {
    let ignores = IgnoreSet::load(&options.inputs);
    let tasks = collect::collect_compress_tasks(&options.inputs, &options.excludes, &ignores)?;
    let absolute_output = gopath::abs(&options.output).unwrap_or_else(|_| options.output.clone());
    let output_path = std::path::Path::new(&absolute_output);
    let is_output = |input: &str| {
        gopath::abs(input).is_ok_and(|absolute_input| absolute_input == absolute_output)
    };
    if options.inputs.iter().any(|input| is_output(input)) {
        return Err(format!("输出路径同时是输入之一: {absolute_output}").into());
    }
    let mut kept = Vec::with_capacity(tasks.len());
    for task in tasks {
        if std::path::Path::new(&task.source_path) == output_path {
            common::report_log(&log, format!("跳过输出文件自身: {}", task.display_path()));
            continue;
        }
        kept.push(task);
    }
    Ok(kept)
}

/// 压缩统一入口：按输出扩展名分发格式，整档写完后按需分卷。
/// 中途失败会删掉半成品（zip / tar / 7z 同一纪律），错误文案人类可读
pub fn compress(options: &CompressOptions, log: Logger) -> Result<CompressStats, EngineError> {
    let tasks = collect_for_compress(options, log.clone())?;
    compress_tasks(options, &tasks, log)
}

/// 写入已收集好的条目（格式转换自己收集中转目录，再走这里）：按输出扩展名分发格式，
/// 整档写完后按需分卷；中途失败删半成品
pub fn compress_tasks(
    options: &CompressOptions,
    tasks: &[CompressTask],
    log: Logger,
) -> Result<CompressStats, EngineError> {
    let write_format = detect_write_format(&options.output);
    // 分卷大小在动工前就验：低于下限不出任何文件
    if options.volume_size > 0 {
        volumes::validate_volume_size(options.volume_size)?;
    }
    let stats = match write_format {
        tar_format if tar_format.is_tar_family() => {
            tarwrite::compress_tar(options, tasks, tar_format, log.clone())?
        }
        Format::SevenZ => sevenzwrite::compress_sevenz(options, tasks, log.clone())?,
        _ => zipwrite::compress_zip(options, tasks, log.clone())?,
    };
    let (archive, size_bytes) = if options.volume_size > 0 {
        volumes::split_archive_into_volumes(&stats.archive, options.volume_size, log)?
    } else {
        (stats.archive, stats.size_bytes)
    };
    Ok(CompressStats {
        archive,
        file_count: stats.file_count,
        size_bytes,
    })
}

/// 解压统一入口：开归档源（.001 分卷首卷自动拼接）→ 魔数识别 → 分发。
/// 安全纪律（路径穿越 / 链接逃逸 / 设备条目 / 重复条目名 / 加密明示）先全验后动工；
/// 失败即返回错误——已写出的文件不回滚，但这一轮才建出来、还空着的目录收走（不留空壳）
pub fn extract(options: &ExtractOptions, log: Logger) -> Result<ExtractStats, EngineError> {
    let created = writeout::CreatedDirectories::default();
    let outcome = created.clone().install(|| extract_within(options, log));
    if outcome.is_err() {
        created.remove_empty();
    }
    outcome
}

/// [`extract`] 的本体：在装着目录登记处的线程上跑
fn extract_within(options: &ExtractOptions, log: Logger) -> Result<ExtractStats, EngineError> {
    let mut source = ArchiveSource::open_extract_source(&options.archive_path)?;
    let format = match sniff(&mut source) {
        Ok(format) => format,
        // 分卷内层不是任何已知归档：按原始字节拼接还原为单文件。认得出是哪种压缩流、只是流坏了的
        // 不算——照实报损坏（还原出来的是同一个坏文件，还会报成功）
        Err(SniffFailure::NotAnArchive(_)) if source.is_joined() => {
            return single::restore_split_raw_file(&source, options, log);
        }
        Err(sniff_failure) => return Err(sniff_failure.text().into()),
    };
    dispatch_extract(&source, format, options, log)
}

/// 按识别出的格式分发解压
fn dispatch_extract(
    source: &ArchiveSource,
    format: Format,
    options: &ExtractOptions,
    log: Logger,
) -> Result<ExtractStats, EngineError> {
    match format {
        tar_format if tar_format.is_tar_family() => {
            tarread::extract_tar(source, tar_format, options, log)
        }
        Format::Zip => zipread::extract_zip(source, options, log),
        Format::Uue => single::uue_extract(source, options, false, log),
        Format::Xxe => single::uue_extract(source, options, true, log),
        Format::SevenZ => sevenzread::extract_sevenz(source, options, log),
        Format::Rar => rarread::extract_rar(source, options, log),
        Format::Cab => cabread::extract_cab(source, options, log),
        Format::Wim => wimread::extract_wim(source, options, log),
        Format::Iso => isoread::extract_iso(source, options, log),
        Format::Ar => arread::extract_ar(source, options, log),
        Format::Asar => asarread::extract_asar(source, options, log),
        stream_format => single::single_stream_extract(source, stream_format, options, log),
    }
}

/// 列出归档内容（list / info 共用）：各格式的归档都出条目明细
/// `password` 给加密头的归档用（没密码连条目都列不出）
pub fn list_archive(archive_path: &str, password: &str) -> Result<ArchiveInfo, EngineError> {
    let mut source = ArchiveSource::open_extract_source(archive_path)?;
    let format = format::sniff_source(&mut source)?;
    let listing = match format {
        Format::Zip => zipread::list_zip(&source)?,
        tar_format if tar_format.is_tar_family() => tarread::list_tar(&source, tar_format)?,
        Format::SevenZ => sevenzread::list_sevenz(&source, password)?,
        Format::Rar => rarread::list_rar(&source, password)?,
        Format::Cab => cabread::list_cab(&source)?,
        Format::Wim => wimread::list_wim(&source)?,
        Format::Iso => isoread::list_iso(&source)?,
        Format::Ar => arread::list_ar(&source)?,
        Format::Asar => asarread::list_asar(&source)?,
        other => return Err(no_listing_note(other).into()),
    };
    Ok(build_archive_info(listing, source.size() as i64))
}

/// 聚合归档信息（`buildArchiveInfo`）：条目数、文件 / 目录数、总尺寸、压缩比、加密状态
pub fn build_archive_info(listing: ArchiveListing, archive_size: i64) -> ArchiveInfo {
    let mut file_count = 0i64;
    let mut dir_count = 0i64;
    let mut total_uncompressed = 0i64;
    let mut total_compressed = 0i64;
    let mut encrypted = false;
    for entry in &listing.entries {
        if entry.is_dir {
            dir_count += 1;
        } else {
            file_count += 1;
        }
        total_uncompressed += entry.size;
        total_compressed += entry.compressed_size;
        encrypted |= entry.encrypted;
    }
    let compression_ratio = if total_uncompressed > 0 && archive_size > 0 {
        archive_size as f64 / total_uncompressed as f64
    } else {
        0.0
    };
    ArchiveInfo {
        format: listing.format.name(),
        comment: listing.comment,
        entries: listing.entries,
        archive_size,
        file_count,
        dir_count,
        total_uncompressed,
        total_compressed,
        compression_ratio,
        encrypted,
    }
}

/// 验证归档完整性（`test`）：逐条读到 EOF 验 CRC / 认证码，不写盘。
/// 没给密码的加密条目无法校验，计入失败明细
pub fn test_archive(archive_path: &str, password: &str) -> Result<TestReport, EngineError> {
    let mut source = ArchiveSource::open_extract_source(archive_path)?;
    let format = match sniff(&mut source) {
        Ok(format) => format,
        // 压缩流在能看清内层之前就坏了：头都读不出也是判定失败（与 7z 的加密头同一处置），
        // 结论照常带回
        Err(SniffFailure::Damaged { codec, reason }) => {
            return Ok(TestReport {
                format: codec.name(),
                tested_entries: 0,
                failures: vec![reason],
            });
        }
        Err(sniff_failure) => return Err(sniff_failure.text().into()),
    };
    match format {
        Format::Zip => zipread::test_zip(&source, password),
        tar_format if tar_format.is_tar_family() => tarread::test_tar(&source, tar_format),
        Format::SevenZ => sevenzread::test_sevenz(&source, password),
        Format::Rar => rarread::test_rar(&source, password),
        Format::Cab => cabread::test_cab(&source),
        Format::Wim => wimread::test_wim(&source),
        Format::Iso => isoread::test_iso(&source),
        Format::Ar => arread::test_ar(&source),
        Format::Asar => asarread::test_asar(&source),
        // 单文件压缩流：整条流解到尾，解码器自带的校验对不上、流被截断都在这一步报出来
        single_stream if single_stream.is_single_stream() => {
            single::test_single_stream(&source, single_stream)
        }
        other => Err(format!("暂不支持校验 {} 格式（可以直接解压）", other.name()).into()),
    }
}

/// 单文件流没有条目可列时的话（list / info 共用）：说清楚这不是坏了、也不是不支持——
/// 这种格式本来就没有内容清单
fn no_listing_note(format: Format) -> String {
    if format.is_single_stream() {
        format!(
            "{} 格式是单个文件的压缩流，没有内容清单——可以直接解压或校验",
            format.name()
        )
    } else {
        format!(
            "{} 格式是单个文件的编码流，没有内容清单——可以直接解压",
            format.name()
        )
    }
}
