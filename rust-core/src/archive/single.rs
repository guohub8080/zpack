//! 单流压缩格式解压（`core/single.go`）：gzip / bzip2 / zstd / xz / lz4 / brotli / .Z / lzip
//! 不是容器，解出为单个文件（名 = 归档基名去扩展名）；uuencode / xxencode 的内嵌文件名优先。
//! 输出语义：`--output` 显式目录或当前目录；跳过 / 覆盖与容器条目一致。

use std::ffi::OsStr;
use std::io::Read;

use super::cancel::{self, CancelAwareReader};
use super::common::{LogSink, ProgressReporter, is_unsafe_entry_path};
use super::format::{Format, archive_base_name};
use super::legacy::{new_uu_decode_reader, peek_uu_embedded_name};
use super::source::ArchiveSource;
use super::source::strip_split_suffix;
use super::stream::{self, open_decoder};
use super::writeout::{self, TargetFile};
use super::{EngineError, ExtractOptions, ExtractStats, Logger, TestReport};
use crate::contract::gopath;
use crate::contract::gostr::GoStr;

/// 单流解出的文件权限（压缩流里不带权限位）
const SINGLE_FILE_MODE: u32 = 0o644;

/// 单流格式解压：解出为单文件（基名去压缩扩展名），流式拷贝内存有界
pub fn single_stream_extract(
    source: &ArchiveSource,
    format: Format,
    options: &ExtractOptions,
    log: Logger,
) -> Result<ExtractStats, EngineError> {
    if !format.is_single_stream() {
        return Err(format!("暂不支持的单流格式: {}", source.display_path).into());
    }
    extract_single_file_named(
        source,
        |stream| open_decoder(format, stream),
        options,
        GoStr::default(),
        log,
    )
}

/// 单文件压缩流的完整性校验（`test`）：整条流解到尾，不写盘。解码器自带的校验（gzip / zstd /
/// lz4 / lzip 的 CRC、xz 的校验和、bzip2 的块校验）对不上、流被截断，都在读的过程中报出来。
/// 校验通过计 1 个条目；读不出来是判定失败（结论照常带回），不是 error_info
pub fn test_single_stream(
    source: &ArchiveSource,
    format: Format,
) -> Result<TestReport, EngineError> {
    let stream = source.open_stream()?;
    let mut decoded = open_decoder(format, Box::new(stream))?;
    let mut cancel_aware = CancelAwareReader::new(decoded.as_mut());
    let mut failures = Vec::new();
    if let Err(read_err) = cancel::drain(&mut cancel_aware) {
        if cancel::is_cancel_error(&read_err) {
            return Err(EngineError::Cancelled);
        }
        failures.push(stream::describe_stream_error(&read_err));
    }
    let passed = failures.is_empty();
    Ok(TestReport {
        format: format.name(),
        tested_entries: i64::from(passed),
        failures,
    })
}

/// 分卷内层不是归档：按原始字节拼接还原为单文件（透传解码还原）
pub fn restore_split_raw_file(
    source: &ArchiveSource,
    options: &ExtractOptions,
    log: Logger,
) -> Result<ExtractStats, EngineError> {
    extract_single_file_named(source, passthrough_decoder, options, GoStr::default(), log)
}

/// 透传解码：原样读出
fn passthrough_decoder(stream: Box<dyn Read>) -> Result<Box<dyn Read>, String> {
    Ok(stream)
}

/// uuencode / xxencode 解出：内嵌文件名优先（begin 行），缺省用基名去扩展名
pub fn uue_extract(
    source: &ArchiveSource,
    options: &ExtractOptions,
    xx_style: bool,
    log: Logger,
) -> Result<ExtractStats, EngineError> {
    // 先窥 begin 行拿内嵌文件名（只读头部几行，代价极小）
    let mut peek_stream = source.open_stream()?;
    let embedded_name =
        peek_uu_embedded_name(&mut peek_stream).map_err(|io_err| EngineError::from_io(&io_err))?;
    drop(peek_stream);
    let mut target_name = embedded_name.unwrap_or_default();
    if !target_name.is_empty() {
        if is_unsafe_entry_path(&target_name) {
            return Err(format!("归档含不安全路径: {}", target_name.lossy_text()).into());
        }
        // 内嵌名只取文件名部分，不建子目录
        if let Some(slash_pos) = target_name
            .iter()
            .rposition(|&name_byte| name_byte == b'/' || name_byte == b'\\')
        {
            target_name = GoStr::from_bytes(target_name[slash_pos + 1..].to_vec());
        }
    }
    extract_single_file_named(
        source,
        |stream| Ok(Box::new(new_uu_decode_reader(stream, xx_style))),
        options,
        target_name,
        log,
    )
}

/// 单文件落地骨架：定名（去 .001 与压缩扩展名，或调用方指定的名字）→ 定目录 → 流式解出；
/// 跳过 / 覆盖语义与容器条目一致
fn extract_single_file_named(
    source: &ArchiveSource,
    decoder: impl FnOnce(Box<dyn Read>) -> Result<Box<dyn Read>, String>,
    options: &ExtractOptions,
    forced_name: GoStr,
    log: Logger,
) -> Result<ExtractStats, EngineError> {
    // 输出目录：显式指定直接用；缺省落当前目录（单文件没有「散落」问题，不走智能解压）
    let mut output_dir = options.output_dir.clone();
    if output_dir.is_empty() {
        output_dir = gopath::current_dir_go().map_err(|cwd_err| {
            EngineError::Message(format!(
                "获取当前目录失败: {}",
                gopath::go_io_error_text(&cwd_err)
            ))
        })?;
    }
    let absolute_output_dir = gopath::abs(&output_dir).unwrap_or(output_dir);
    writeout::ensure_directory(std::ffi::OsStr::new(absolute_output_dir.as_str()))
        .map_err(|mkdir_err| EngineError::Message(format!("创建输出目录失败: {mkdir_err}")))?;
    let target_name = if forced_name.is_empty() {
        GoStr::from_utf8(archive_base_name(&gopath::base(&strip_split_suffix(
            &source.display_path,
        ))))
    } else {
        forced_name
    };
    let target_path = GoStr::from_utf8(absolute_output_dir.clone())
        .join(&target_name)
        .to_os_string();

    let progress = ProgressReporter::new(1, source.size() as i64, log.clone());
    let mut progress_stop = progress.start("解压中");

    let stream = source.open_stream()?;
    let mut decoded = decoder(Box::new(stream))?;
    let written_bytes = match write_single_extracted_file(
        decoded.as_mut(),
        &target_path,
        options.force,
        log.as_ref(),
    ) {
        Ok(SingleWriteOutcome::Written(written_bytes)) => {
            progress.add_done_file();
            progress.add_done_bytes(written_bytes as i64);
            progress_stop.stop();
            written_bytes
        }
        Ok(SingleWriteOutcome::Skipped) => {
            progress_stop.stop();
            return Ok(ExtractStats {
                output: absolute_output_dir,
                file_count: 0,
                size_bytes: 0,
                skipped: 1,
            });
        }
        Err(EngineError::Cancelled) => return Err(EngineError::Cancelled),
        Err(EngineError::Message(write_err)) => {
            return Err(EngineError::Message(format!("解压失败: {write_err}")));
        }
    };
    Ok(ExtractStats {
        output: absolute_output_dir,
        file_count: 1,
        size_bytes: written_bytes as i64,
        skipped: 0,
    })
}

/// 单文件落地的结果
enum SingleWriteOutcome {
    Written(u64),
    Skipped,
}

/// 落地单文件：独占新建跳过已存在 / force 截断重写（与容器条目同语义）
fn write_single_extracted_file(
    decoded: &mut (impl Read + ?Sized),
    target_path: &OsStr,
    force_overwrite: bool,
    log: Option<&LogSink>,
) -> Result<SingleWriteOutcome, EngineError> {
    let TargetFile::Created(target_file) =
        writeout::open_target_file(target_path, SINGLE_FILE_MODE, force_overwrite, log)?
    else {
        return Ok(SingleWriteOutcome::Skipped);
    };
    let mut cancel_aware = CancelAwareReader::new(decoded);
    let written_bytes = writeout::copy_into_file(&mut cancel_aware, target_file, target_path)
        .map_err(|io_err| EngineError::from_io_with(&io_err, stream::describe_stream_error))?;
    Ok(SingleWriteOutcome::Written(written_bytes))
}

#[cfg(test)]
#[path = "single_tests.rs"]
mod tests;
