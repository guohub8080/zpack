//! tar 写入：PAX 格式确定性写入——Uid/Gid/Uname/Gname 归零、ModTime 截秒、权限只取 perm 位，
//! 同输入产出字节确定；长名 / 长链接目标 / 超大尺寸走 PAX 扩展记录；符号链接原样保留；
//! 空目录不保留。`core/tar.go` 的 `tarCompress` 的移植。
//!
//! 头块自己写：`tar` crate 的 Builder 长名只出 GNU 风格（`L` 条目），这里是 PAX（`x` 条目 +
//! `path=` 记录），7-Zip / bsdtar / GNU tar / Python 都认。
//!
//! 压缩壳：gzip（并行 / 单流）、xz、zstd、bzip2。两处比 Go 多做对的：`--level` 作用于全部
//! 压缩壳（Go 只管 gzip）；tar.bz2 能写（Go 没有纯 Go 的 bzip2 编码器，只读不写）。

use std::fs::File;
use std::io::{self, BufWriter, Read, Write};
use std::num::NonZeroU64;
use std::ops::Range;
use std::path::Path;
use std::time::SystemTime;

use bzip2::write::BzEncoder;

use super::cancel::{self, CancelAwareReader};
use super::collect::{CompressTask, total_input_bytes};
use super::common::ProgressReporter;
use super::deflate::{DeflateLevel, GzipStream, ParallelGzip};
use super::format::Format;
use super::{CompressOptions, CompressStats, EngineError, Logger};
use crate::contract::gopath;
use crate::contract::gostr::os_str_to_bytes;
use crate::contract::gotext;

/// tar 块长（字节）
const BLOCK_BYTES: usize = 512;

/// 归档收尾的全零块数
const TRAILER_BLOCKS: usize = 2;

/// ustar 头的名字字段长度（字节）
const NAME_LEN: usize = 100;

/// ustar 头的前缀字段长度（字节）
const PREFIX_LEN: usize = 155;

/// 11 位八进制的上限（ustar 的 size / mtime 字段；超出走 PAX 记录）
const MAX_OCTAL11: u64 = 0o77_777_777_777;

/// 并行 gzip 的线程上限（与 zip 压缩侧同一预算，对齐 `--jobs 1..=64` 的契约范围）
const GZIP_MAX_WORKERS: usize = 64;

/// zstd 多线程压缩的线程上限（同上；libzstd 自己的线程池）
const ZSTD_MAX_WORKERS: usize = 64;

/// xz 多线程压缩的线程上限（结合物理内存护栏防大字典 OOM）
const XZ_MAX_WORKERS: usize = 32;

/// xz 多线程分块的下限（4 MiB；实际取 `max(dict_size, 4 MiB)` 兼顾并行块数与压缩率）
const XZ_MT_MIN_BLOCK_BYTES: u64 = 4 << 20;

/// 归档输出写缓冲大小（256 KiB）
const TAR_OUTPUT_BUFFER_BYTES: usize = 256 << 10;

/// zstd 的压缩档下限（libzstd 中 `0` 表示默认档 3 而非最快档；`--level 0` 归一到最快档 1）
const ZSTD_MINIMUM_LEVEL: u32 = 1;

/// 拷贝文件内容的缓冲（字节）
const COPY_BUFFER_BYTES: usize = 128 << 10;

/// bzip2 的压缩档下限（`--level 0` 按最快档算）
const BZIP2_MINIMUM_LEVEL: u32 = 1;

/// bzip2 的压缩档上限
const BZIP2_MAXIMUM_LEVEL: u32 = 9;

/// ustar 魔数（PAX 条目的实体头同样是它）
const USTAR_MAGIC: [u8; 6] = *b"ustar\0";

/// ustar 版本
const USTAR_VERSION: [u8; 2] = *b"00";

/// 条目类型标记：普通文件
const TYPEFLAG_REGULAR: u8 = b'0';

/// 条目类型标记：符号链接
const TYPEFLAG_SYMLINK: u8 = b'2';

/// 条目类型标记：PAX 扩展头
const TYPEFLAG_PAX_EXTENDED: u8 = b'x';

/// ustar 头各字段在 512 字节块里的位置
const MODE_RANGE: Range<usize> = 100..108;
const UID_RANGE: Range<usize> = 108..116;
const GID_RANGE: Range<usize> = 116..124;
const SIZE_RANGE: Range<usize> = 124..136;
const MTIME_RANGE: Range<usize> = 136..148;
const CHKSUM_RANGE: Range<usize> = 148..156;
const TYPEFLAG_OFFSET: usize = 156;
const LINK_NAME_RANGE: Range<usize> = 157..257;
const MAGIC_RANGE: Range<usize> = 257..263;
const VERSION_RANGE: Range<usize> = 263..265;
const DEVMAJOR_RANGE: Range<usize> = 329..337;
const DEVMINOR_RANGE: Range<usize> = 337..345;
const PREFIX_RANGE: Range<usize> = 345..500;

/// 新建（或截断）输出文件；失败给出 Go 的 PathError 文案
pub fn create_output_file(output_path: &str) -> io::Result<File> {
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(output_path)
        .map_err(|io_err| io::Error::other(gopath::go_path_error("open", output_path, &io_err)))
}

/// 输出文件尺寸（Go `os.Stat` 的错误文案）
pub fn output_size(output_path: &str) -> Result<i64, EngineError> {
    let metadata = std::fs::metadata(output_path).map_err(|io_err| {
        EngineError::Message(format!(
            "读取归档大小失败: {}",
            gopath::go_path_error("stat", output_path, &io_err)
        ))
    })?;
    Ok(metadata.len() as i64)
}

/// 打开源文件：失败给 Go 的 `open <路径>: …`
pub fn open_source(source: &Path) -> io::Result<File> {
    File::open(source).map_err(|io_err| {
        io::Error::other(gopath::go_path_error_os(
            "open",
            source.as_os_str(),
            &io_err,
        ))
    })
}

/// 读源文件失败的文案；取消检查点原样上抛
pub fn read_failure(source: &Path, io_err: io::Error) -> io::Error {
    if cancel::is_cancel_error(&io_err) {
        io_err
    } else {
        io::Error::other(gopath::go_path_error_os(
            "read",
            source.as_os_str(),
            &io_err,
        ))
    }
}

/// 包内名不是合法 UTF-8：zip / tar 各有自己的文案（Go 同款）
pub fn invalid_name_error(entry_name: &[u8], format_label: &str) -> io::Error {
    io::Error::other(format!(
        "文件名不是有效 UTF-8，无法安全写入 {format_label}: {}",
        gotext::quote_bytes(entry_name)
    ))
}

/// 条目写入的 io::Error → 对外文案（取消检查点转成 `Cancelled`）
pub fn entry_failure(io_err: io::Error) -> EngineError {
    if cancel::is_cancel_error(&io_err) {
        EngineError::Cancelled
    } else {
        EngineError::Message(format!("写入文件失败: {io_err}"))
    }
}

/// 修改时间截到整秒（向下取整——1970 年前的时间也是更早的那个整秒）
pub fn seconds_floor(modified: SystemTime) -> i64 {
    match modified.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(since_epoch) => since_epoch.as_secs() as i64,
        Err(before_epoch) => {
            let before = before_epoch.duration();
            let mut secs = -(before.as_secs() as i64);
            if before.subsec_nanos() > 0 {
                secs -= 1;
            }
            secs
        }
    }
}

/// tar 的压缩壳：顺序写 + 显式收尾（编码器都要收尾并刷空内层写入器才算落盘完成）
enum TarSink<W: Write = BufWriter<File>> {
    Plain(W),
    Gzip(ParallelGzip<W>),
    GzipStream(GzipStream<W>),
    /// `Option` 是为了收尾：`XzWriter::finish` 吃掉自身
    Xz(Option<lzma_rust2::XzWriter<W>>),
    /// 多线程分块 xz（`--jobs > 1`）
    XzMt(Option<lzma_rust2::XzWriterMt<W>>),
    Zstd(zstd::stream::write::Encoder<'static, W>),
    Bzip2(BzEncoder<W>),
}

impl<W: Write> Write for TarSink<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            TarSink::Plain(sink) => sink.write(buf),
            TarSink::Gzip(sink) => sink.write(buf),
            TarSink::GzipStream(sink) => sink.write(buf),
            TarSink::Xz(sink) => sink.as_mut().expect("收尾后不再写").write(buf),
            TarSink::XzMt(sink) => sink.as_mut().expect("收尾后不再写").write(buf),
            TarSink::Zstd(sink) => sink.write(buf),
            TarSink::Bzip2(sink) => sink.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            TarSink::Plain(sink) => sink.flush(),
            TarSink::Gzip(sink) => sink.flush(),
            TarSink::GzipStream(sink) => sink.flush(),
            TarSink::Xz(sink) => sink.as_mut().expect("收尾后不再写").flush(),
            TarSink::XzMt(sink) => sink.as_mut().expect("收尾后不再写").flush(),
            TarSink::Zstd(sink) => sink.flush(),
            TarSink::Bzip2(sink) => sink.flush(),
        }
    }
}

impl<W: Write> TarSink<W> {
    /// 收尾：吐完压缩流的尾部并显式刷空内层写入器（防 `BufWriter::drop` 静默吞掉落盘失败）
    fn finish(&mut self) -> io::Result<()> {
        match self {
            TarSink::Plain(sink) => sink.flush(),
            TarSink::Gzip(sink) => sink.finish(),
            TarSink::GzipStream(sink) => sink.finish(),
            TarSink::Xz(sink) => {
                let mut inner = sink.take().expect("只收尾一次").finish()?;
                inner.flush()
            }
            TarSink::XzMt(sink) => {
                let mut inner = sink.take().expect("只收尾一次").finish()?;
                inner.flush()
            }
            TarSink::Zstd(sink) => {
                sink.do_finish()?;
                sink.get_mut().flush()
            }
            TarSink::Bzip2(sink) => {
                sink.try_finish()?;
                sink.get_mut().flush()
            }
        }
    }
}

/// 按输出格式建压缩壳（`output` 是刚建出的空文件）
fn build_sink(
    output: File,
    tar_format: Format,
    level: DeflateLevel,
    jobs: usize,
) -> Result<TarSink, EngineError> {
    build_sink_with(
        BufWriter::with_capacity(TAR_OUTPUT_BUFFER_BYTES, output),
        tar_format,
        level,
        jobs,
    )
}

/// 泛型构造压缩壳（主路径包 `BufWriter<File>`，单测可注入故障写入器验证收尾刷盘）
fn build_sink_with<W: Write>(
    buffered: W,
    tar_format: Format,
    level: DeflateLevel,
    jobs: usize,
) -> Result<TarSink<W>, EngineError> {
    let stream_failed = |stream_name: &str, io_err: io::Error| {
        EngineError::Message(format!(
            "创建 {stream_name} 流失败: {}",
            gopath::go_io_error_text(&io_err)
        ))
    };
    Ok(match tar_format {
        Format::Tar => TarSink::Plain(buffered),
        Format::TarGz => {
            if jobs > 1 {
                TarSink::Gzip(
                    ParallelGzip::new(buffered, jobs.min(GZIP_MAX_WORKERS), level)
                        .map_err(|io_err| stream_failed("gzip", io_err))?,
                )
            } else {
                TarSink::GzipStream(
                    GzipStream::new(buffered, level)
                        .map_err(|io_err| stream_failed("gzip", io_err))?,
                )
            }
        }
        Format::TarXz => {
            let mut xz_options = lzma_rust2::XzOptions::with_preset(level);
            let xz_workers = super::sevenzwrite::safe_sevenz_threads(
                level,
                jobs.min(XZ_MAX_WORKERS),
                super::sevenzwrite::host_physical_memory_bytes(),
            );
            if xz_workers > 1 {
                let block_bytes = u64::from(xz_options.lzma_options.dict_size)
                    .max(XZ_MT_MIN_BLOCK_BYTES);
                xz_options.block_size = NonZeroU64::new(block_bytes);
                TarSink::XzMt(Some(
                    lzma_rust2::XzWriterMt::new(buffered, xz_options, xz_workers as u32)
                        .map_err(|io_err| stream_failed("xz", io_err))?,
                ))
            } else {
                TarSink::Xz(Some(
                    lzma_rust2::XzWriter::new(buffered, xz_options)
                        .map_err(|io_err| stream_failed("xz", io_err))?,
                ))
            }
        }
        Format::TarZst => {
            let zstd_level = level.max(ZSTD_MINIMUM_LEVEL) as i32;
            let mut encoder = zstd::stream::write::Encoder::new(buffered, zstd_level)
                .map_err(|io_err| stream_failed("zstd", io_err))?;
            // 多线程压缩：线程数按并行度给（单线程不开）。同一个并行度产出确定
            if jobs > 1 {
                encoder
                    .multithread(jobs.min(ZSTD_MAX_WORKERS) as u32)
                    .map_err(|io_err| stream_failed("zstd", io_err))?;
            }
            TarSink::Zstd(encoder)
        }
        Format::TarBz2 => {
            let bzip2_level = level.clamp(BZIP2_MINIMUM_LEVEL, BZIP2_MAXIMUM_LEVEL);
            TarSink::Bzip2(BzEncoder::new(
                buffered,
                bzip2::Compression::new(bzip2_level),
            ))
        }
        other => {
            return Err(EngineError::Message(format!(
                "{} 不是 tar 家族的格式",
                other.name()
            )));
        }
    })
}

/// 要写进 tar 的一个条目（收集期已解析好）
struct TarEntry<'a> {
    /// 包内名（`/` 风格）
    name: &'a [u8],
    /// 权限位（只取 perm 位）
    perm: u32,
    /// 修改时间
    modified: SystemTime,
    /// 普通文件 / 符号链接
    kind: TarEntryKind<'a>,
}

/// 条目的落地形态
enum TarEntryKind<'a> {
    /// 普通文件：数据从源文件拷入
    Regular { source: &'a Path, size: u64 },
    /// 符号链接：没有数据体，目标名在 linkname
    Symlink { target: Vec<u8> },
}

/// tar 写入器：头 + 数据（补齐到块长）顺序写进压缩壳
struct TarWriter {
    sink: TarSink,
    /// 归档路径（写失败时的文案用）
    output_path: String,
}

impl TarWriter {
    /// 写一段原始字节；系统错误按 Go 的 PathError 文案报出
    fn put(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.sink
            .write_all(bytes)
            .map_err(|io_err| self.describe(io_err))
    }

    fn describe(&self, io_err: io::Error) -> io::Error {
        if cancel::is_cancel_error(&io_err) || io_err.raw_os_error().is_none() {
            return io_err;
        }
        io::Error::other(gopath::go_path_error("write", &self.output_path, &io_err))
    }

    /// 写一个条目：校验名字 → 编头 → 拷数据
    fn write_entry(&mut self, entry: &TarEntry) -> io::Result<()> {
        if std::str::from_utf8(entry.name).is_err() {
            return Err(invalid_name_error(entry.name, "tar"));
        }
        let (size, link_name, typeflag) = match &entry.kind {
            TarEntryKind::Regular { size, .. } => (*size, &b""[..], TYPEFLAG_REGULAR),
            TarEntryKind::Symlink { target } => (0, target.as_slice(), TYPEFLAG_SYMLINK),
        };
        let header_bytes = encode_headers(&EntryHeader {
            name: entry.name,
            link_name,
            perm: entry.perm,
            size,
            mtime_secs: seconds_floor(entry.modified),
            typeflag,
        });
        self.put(&header_bytes)?;
        if let TarEntryKind::Regular { source, size } = &entry.kind {
            let copied = self.copy_file_content(source, *size)?;
            self.put(&padding_bytes(copied as usize))?;
        }
        Ok(())
    }

    /// 恰好拷 `size` 字节。源文件在压缩期间变短即报错——头里的尺寸已经写下去了，
    /// 硬凑会让归档损坏。读失败按源文件的路径报，写失败按归档路径报
    fn copy_file_content(&mut self, source: &Path, size: u64) -> io::Result<u64> {
        let mut source_file = open_source(source)?;
        let mut reader = CancelAwareReader::new(&mut source_file);
        let mut remaining = size;
        let mut buffer = vec![0u8; COPY_BUFFER_BYTES];
        while remaining > 0 {
            let wanted = buffer.len().min(remaining as usize);
            let read_len = reader
                .read(&mut buffer[..wanted])
                .map_err(|io_err| read_failure(source, io_err))?;
            if read_len == 0 {
                return Err(io::Error::other(format!(
                    "源文件在压缩期间被改动（变短了）: {}",
                    source.to_string_lossy()
                )));
            }
            self.put(&buffer[..read_len])?;
            remaining -= read_len as u64;
        }
        Ok(size)
    }

    /// 收尾：两个全零块 + 压缩流收尾
    fn finish(mut self) -> io::Result<()> {
        self.put(&[0u8; BLOCK_BYTES * TRAILER_BLOCKS])?;
        self.sink.finish().map_err(|io_err| self.describe(io_err))
    }
}

/// 收集任务 → tar 条目。非常规文件在这里拦下（管道 / 设备 / 套接字没有可打包的数据体）
fn build_entry(task: &CompressTask) -> Result<TarEntry<'_>, EngineError> {
    if task.is_irregular {
        return Err(EngineError::Message(format!(
            "非常规文件，无法打包: {}",
            task.display_path()
        )));
    }
    let kind = if task.is_symlink {
        let source_path = Path::new(&task.source_path);
        let target = std::fs::read_link(source_path).map_err(|io_err| {
            EngineError::Message(format!(
                "写入文件失败: {}",
                gopath::go_path_error_os("readlink", source_path.as_os_str(), &io_err)
            ))
        })?;
        TarEntryKind::Symlink {
            target: os_str_to_bytes(target.as_os_str()).into_bytes(),
        }
    } else {
        TarEntryKind::Regular {
            source: Path::new(&task.source_path),
            size: task.size,
        }
    };
    Ok(TarEntry {
        name: task.entry_name.as_bytes(),
        perm: task.perm,
        modified: task.modified,
        kind,
    })
}

/// tar 写入管线入口（`compress` 的 tar 分支；`tasks` 已收集并校验）
pub fn compress_tar(
    options: &CompressOptions,
    tasks: &[CompressTask],
    tar_format: Format,
    log: Logger,
) -> Result<CompressStats, EngineError> {
    let output = create_output_file(&options.output)
        .map_err(|io_err| EngineError::Message(format!("创建 tar 归档失败: {io_err}")))?;
    let sink = build_sink(output, tar_format, options.level, options.jobs.max(1))?;

    let progress = ProgressReporter::new(tasks.len() as i64, 0, log.clone());
    progress.set_input_bytes(total_input_bytes(tasks));
    let mut stopper = progress.start("压缩中");
    let mut writer = TarWriter {
        sink,
        output_path: options.output.clone(),
    };
    let mut failure = None;
    for task in tasks {
        if cancel::is_cancel_requested() {
            failure = Some(EngineError::Cancelled);
            break;
        }
        let entry_outcome = match build_entry(task) {
            Err(entry_err) => Some(entry_err),
            Ok(entry) => writer.write_entry(&entry).err().map(entry_failure),
        };
        if let Some(entry_err) = entry_outcome {
            failure = Some(entry_err);
            break;
        }
        progress.add_done_file();
        progress.add_done_bytes(task.size as i64);
    }
    stopper.stop();
    if let Some(failure) = failure {
        drop(writer);
        let _ = std::fs::remove_file(&options.output); // 中途失败删半成品
        return Err(failure);
    }
    if let Err(commit_err) = writer.finish() {
        let _ = std::fs::remove_file(&options.output);
        return Err(EngineError::Message(format!("写入归档失败: {commit_err}")));
    }
    Ok(CompressStats {
        archive: options.output.clone(),
        file_count: tasks.len(),
        size_bytes: output_size(&options.output)?,
    })
}

/// 一个条目头的全部字段（已解析成数值；uid / gid 恒为 0）
struct EntryHeader<'a> {
    name: &'a [u8],
    link_name: &'a [u8],
    perm: u32,
    size: u64,
    mtime_secs: i64,
    typeflag: u8,
}

/// 写出条目的头块序列：有 PAX 记录时先出一个 `x` 头块（记录按键的字典序排——确定性）
fn encode_headers(entry: &EntryHeader) -> Vec<u8> {
    let mut records: Vec<(&str, Vec<u8>)> = Vec::new();
    if split_ustar_path(entry.name).is_none() {
        records.push(("path", entry.name.to_vec()));
    }
    if entry.link_name.len() > LINK_NAME_RANGE.len() {
        records.push(("linkpath", entry.link_name.to_vec()));
    }
    if entry.size > MAX_OCTAL11 {
        records.push(("size", entry.size.to_string().into_bytes()));
    }
    if entry.mtime_secs < 0 || entry.mtime_secs as u64 > MAX_OCTAL11 {
        records.push(("mtime", entry.mtime_secs.to_string().into_bytes()));
    }
    records.sort_by_key(|(left_key, _)| *left_key);

    let mut bytes = Vec::with_capacity(BLOCK_BYTES * 2);
    if !records.is_empty() {
        let mut data = Vec::new();
        for (key, value) in &records {
            data.extend_from_slice(&pax_record(key, value));
        }
        bytes.extend_from_slice(&build_header_block(&EntryHeader {
            name: &pax_header_name(entry.name),
            link_name: b"",
            perm: 0,
            size: data.len() as u64,
            mtime_secs: 0,
            typeflag: TYPEFLAG_PAX_EXTENDED,
        }));
        bytes.extend_from_slice(&data);
        bytes.extend_from_slice(&padding_bytes(data.len()));
    }
    bytes.extend_from_slice(&build_header_block(entry));
    bytes
}

/// PAX 扩展头的名字：`<目录>/PaxHeaders.0/<文件名>`，截到 100 字节、去掉尾部斜杠
fn pax_header_name(entry_name: &[u8]) -> Vec<u8> {
    let (dir, file) = match entry_name.iter().rposition(|&name_byte| name_byte == b'/') {
        Some(slash_idx) => (&entry_name[..=slash_idx], &entry_name[slash_idx + 1..]),
        None => (&b""[..], entry_name),
    };
    let mut header_name = Vec::with_capacity(dir.len() + "PaxHeaders.0/".len() + file.len());
    header_name.extend_from_slice(dir);
    header_name.extend_from_slice(b"PaxHeaders.0/");
    header_name.extend_from_slice(file);
    header_name.truncate(NAME_LEN);
    while header_name.last() == Some(&b'/') {
        header_name.pop();
    }
    header_name
}

/// ustar 头块（512 字节）：数值字段是零填充的八进制 + NUL，校验和是 6 位八进制 + NUL + 空格。
/// 名字放不进 ustar 字段时截到 100 字节——真实名字在前面的 PAX `path` 记录里
/// （GNU tar / bsdtar 同款写法）
fn build_header_block(entry: &EntryHeader) -> [u8; BLOCK_BYTES] {
    let mut block = [0u8; BLOCK_BYTES];
    let (prefix, name) = split_ustar_path(entry.name)
        .unwrap_or((&b""[..], &entry.name[..entry.name.len().min(NAME_LEN)]));
    put_bytes(&mut block[..NAME_LEN], name);
    put_octal(&mut block[MODE_RANGE], u64::from(entry.perm));
    put_octal(&mut block[UID_RANGE], 0);
    put_octal(&mut block[GID_RANGE], 0);
    put_octal(&mut block[SIZE_RANGE], entry.size);
    put_octal(&mut block[MTIME_RANGE], entry.mtime_secs.max(0) as u64);
    block[TYPEFLAG_OFFSET] = entry.typeflag;
    put_bytes(
        &mut block[LINK_NAME_RANGE],
        &entry.link_name[..entry.link_name.len().min(LINK_NAME_RANGE.len())],
    );
    block[MAGIC_RANGE].copy_from_slice(&USTAR_MAGIC);
    block[VERSION_RANGE].copy_from_slice(&USTAR_VERSION);
    // uname / gname 留空；设备号记 0
    put_octal(&mut block[DEVMAJOR_RANGE], 0);
    put_octal(&mut block[DEVMINOR_RANGE], 0);
    put_bytes(&mut block[PREFIX_RANGE], prefix);
    // 校验和：全块求和，校验和字段本身按空格算
    let checksum: u32 = block
        .iter()
        .map(|&block_byte| u32::from(block_byte))
        .sum::<u32>()
        + u32::from(b' ') * CHKSUM_RANGE.len() as u32;
    put_bytes(
        &mut block[CHKSUM_RANGE],
        format!("{checksum:06o}\0 ").as_bytes(),
    );
    block
}

/// 零填充的八进制字段（末位留 NUL）。超出位数的值写成规范的 0（Python tarfile 同款）——
/// 真实值在前面的 PAX 记录里；字段留全 NUL 的话 tar-rs 这类严格读取器会报
/// 「numeric field was not a number」（Go / GNU tar / libarchive 把空字段当 0，它不当）
fn put_octal(field: &mut [u8], value: u64) {
    let digit_count = field.len() - 1;
    let digits = format!("{value:0digit_count$o}");
    let digits = if digits.len() <= digit_count {
        digits
    } else {
        format!("{:0digit_count$}", 0)
    };
    field[..digit_count].copy_from_slice(digits.as_bytes());
}

/// 定长字段：放得下就整段拷入，放不下截断，余下留 NUL
fn put_bytes(field: &mut [u8], bytes: &[u8]) {
    let copy_len = field.len().min(bytes.len());
    field[..copy_len].copy_from_slice(&bytes[..copy_len]);
}

/// 数据补齐到块长的零字节
fn padding_bytes(data_len: usize) -> Vec<u8> {
    let remainder = data_len % BLOCK_BYTES;
    vec![0u8; (BLOCK_BYTES - remainder) % BLOCK_BYTES]
}

/// PAX 记录：`<长度> <键>=<值>\n`，长度含自身的位数（先估后校，位数变了重来）
fn pax_record(key: &str, value: &[u8]) -> Vec<u8> {
    // 空格 + 键 + `=` + 值 + 换行
    let base_len = 1 + key.len() + 1 + value.len() + 1;
    let mut digit_count = 1usize;
    loop {
        let total = base_len + digit_count;
        if total.to_string().len() == digit_count {
            let mut record = format!("{total} {key}=").into_bytes();
            record.extend_from_slice(value);
            record.push(b'\n');
            return record;
        }
        digit_count += 1;
    }
}

/// ustar 名字放得下的两种写法：整名 ≤ 100 字节，或纯 ASCII 的 `前缀(≤155)/名字(≤100)` 拆分；
/// 都不行返回 None（要 PAX `path` 记录）。返回 (前缀, 名字)
fn split_ustar_path(name: &[u8]) -> Option<(&[u8], &[u8])> {
    if name.len() <= NAME_LEN {
        return Some((&b""[..], name));
    }
    if !name.is_ascii() {
        return None;
    }
    // 分割点（斜杠）至多在第 156 字节：前缀上限 155；名字段留给出斜杠之后的部分
    let search_len = name.len().min(PREFIX_LEN + 1);
    let slash_idx = name[..search_len]
        .iter()
        .rposition(|&name_byte| name_byte == b'/')?;
    let prefix_len = slash_idx;
    let suffix_len = name.len() - slash_idx - 1;
    if prefix_len == 0 || suffix_len == 0 || suffix_len > NAME_LEN || prefix_len > PREFIX_LEN {
        return None;
    }
    Some((&name[..prefix_len], &name[slash_idx + 1..]))
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    /// 修改时间带亚秒（截秒后是 1709611628）
    fn modified() -> SystemTime {
        SystemTime::UNIX_EPOCH + std::time::Duration::new(1_709_611_628, 987_654_321)
    }

    /// 用 `tar` crate（独立实现）读回的一个条目：名字与链接目标取生效值（PAX 长名已应用）
    struct ReadEntry {
        name: Vec<u8>,
        link_name: Option<Vec<u8>>,
        header: tar::Header,
        data: Vec<u8>,
    }

    /// 用 `tar` crate（独立实现）读回一个 tar 字节流
    fn read_tar(bytes: &[u8]) -> Vec<ReadEntry> {
        tar::Archive::new(bytes)
            .entries()
            .unwrap()
            .map(|entry| {
                let mut entry = entry.unwrap();
                let mut data = Vec::new();
                entry.read_to_end(&mut data).unwrap();
                ReadEntry {
                    name: entry.path_bytes().to_vec(),
                    link_name: entry.link_name_bytes().map(|link| link.to_vec()),
                    header: entry.header().clone(),
                    data,
                }
            })
            .collect()
    }

    /// 头块布局逐字段核对（与 POSIX ustar 的偏移一致）
    #[test]
    fn header_block_layout() {
        let entry = EntryHeader {
            name: b"dir/a.txt",
            link_name: b"",
            perm: 0o754,
            size: 0o1000,
            mtime_secs: 1_709_611_628,
            typeflag: TYPEFLAG_REGULAR,
        };
        let block = build_header_block(&entry);
        assert_eq!(&block[..11], b"dir/a.txt\0\0");
        assert_eq!(&block[MODE_RANGE], b"0000754\0");
        assert_eq!(&block[UID_RANGE], b"0000000\0");
        assert_eq!(&block[SIZE_RANGE], b"00000001000\0");
        assert_eq!(
            &block[MTIME_RANGE],
            format!("{:011o}\0", 1_709_611_628).as_bytes()
        );
        assert_eq!(block[TYPEFLAG_OFFSET], b'0');
        assert_eq!(&block[MAGIC_RANGE], b"ustar\0");
        assert_eq!(&block[VERSION_RANGE], b"00");
        assert_eq!(&block[DEVMAJOR_RANGE], b"0000000\0");
        // 校验和：全块求和（校验和字段按空格算）
        let expected_sum: u32 = block
            .iter()
            .enumerate()
            .map(|(byte_idx, &block_byte)| {
                if CHKSUM_RANGE.contains(&byte_idx) {
                    u32::from(b' ')
                } else {
                    u32::from(block_byte)
                }
            })
            .sum();
        assert_eq!(
            &block[CHKSUM_RANGE],
            format!("{expected_sum:06o}\0 ").as_bytes()
        );

        // 前缀 / 名字拆分：121 字节的 ASCII 名字
        let long_ascii = format!("{}{}{}", "a".repeat(60), "/", "b".repeat(60));
        let (prefix, name) = split_ustar_path(long_ascii.as_bytes()).unwrap();
        assert_eq!((prefix.len(), name.len()), (60, 60));
        // 没有斜杠的长名拆不了（拼接时前缀与名字之间要补斜杠）；恰在 155 + 1 处断开也行
        assert_eq!(split_ustar_path(&[b'a'; 101]), None);
        let edge = format!("{}/{}", "p".repeat(155), "n".repeat(100));
        assert_eq!(
            split_ustar_path(edge.as_bytes()),
            Some((&edge.as_bytes()[..155], &edge.as_bytes()[156..]))
        );
        let over = format!("{}/{}", "p".repeat(156), "n".repeat(100));
        assert_eq!(split_ustar_path(over.as_bytes()), None);
        assert!(split_ustar_path("长".repeat(40).as_bytes()).is_none());
        assert_eq!(split_ustar_path(b"short"), Some((&b""[..], &b"short"[..])));
        // 八进制上限 = 8^11 - 1（11 个 7）；9 GiB 的尺寸要进 PAX 记录
        assert_eq!(MAX_OCTAL11, 8_589_934_591);
        assert_eq!(format!("{MAX_OCTAL11:o}"), "77777777777");
        // 时间截秒：带亚秒的向下取整，1970 年前也是更早的整秒
        assert_eq!(seconds_floor(modified()), 1_709_611_628);
        assert_eq!(
            seconds_floor(SystemTime::UNIX_EPOCH - std::time::Duration::from_millis(1500)),
            -2
        );
    }

    /// PAX 扩展记录：长名 / 长链接目标 / 超大尺寸 / 超出八进制范围的时间
    #[test]
    fn pax_records_and_round_trip() {
        assert_eq!(pax_record("path", b"ab"), b"11 path=ab\n");
        assert_eq!(pax_record("size", b"9"), b"9 size=9\n");
        // 长度含自身位数：值长 90 时总长 99，值长 91 时位数进一位、总长 101（100 表达不出来）
        assert_eq!(pax_record("path", &[b'x'; 90]).len(), 99);
        assert_eq!(pax_record("path", &[b'x'; 91]).len(), 101);

        // 长名文件：名字 / 超大尺寸 / 超出八进制范围的时间各出一条记录
        let long_name = format!("{}.txt", "长名字段".repeat(40));
        // 9 GiB：超出 11 位八进制的上限（类型的位数要钉死，i32 字面量左移会悄悄回绕）
        let big_size: u64 = 9 << 30;
        let long_file = EntryHeader {
            name: long_name.as_bytes(),
            link_name: b"",
            perm: 0o644,
            size: big_size,
            // 超出 11 位八进制的上限（2242 年）
            mtime_secs: MAX_OCTAL11 as i64 + 1,
            typeflag: TYPEFLAG_REGULAR,
        };
        let bytes = encode_headers(&long_file);
        assert_eq!(bytes[TYPEFLAG_OFFSET], TYPEFLAG_PAX_EXTENDED);
        assert!(bytes[..NAME_LEN].starts_with(b"PaxHeaders.0/"));
        // 记录按键的字典序排；约 520 字节占两个数据块
        let mut expected = Vec::new();
        expected.extend_from_slice(&pax_record(
            "mtime",
            (MAX_OCTAL11 + 1).to_string().as_bytes(),
        ));
        expected.extend_from_slice(&pax_record("path", long_name.as_bytes()));
        expected.extend_from_slice(&pax_record("size", big_size.to_string().as_bytes()));
        let record_blocks = expected.len().div_ceil(BLOCK_BYTES);
        assert_eq!(record_blocks, 2);
        // 扩展头 = 头块 + 数据块，随后是实体头
        assert_eq!(bytes.len(), BLOCK_BYTES * (2 + record_blocks));
        assert_eq!(
            std::str::from_utf8(&bytes[BLOCK_BYTES..BLOCK_BYTES + expected.len()]).unwrap(),
            std::str::from_utf8(&expected).unwrap(),
            "PAX 记录"
        );
        // 实体头：类型 `0`，名字字段截到 100 字节，尺寸是规范的八进制 0（真实值在 PAX 记录里）
        let real = &bytes[BLOCK_BYTES * (1 + record_blocks)..];
        assert_eq!(real[TYPEFLAG_OFFSET], TYPEFLAG_REGULAR);
        assert!(real[..NAME_LEN].starts_with(&long_name.as_bytes()[..97]));
        assert_eq!(&real[SIZE_RANGE], b"00000000000\0");
        assert_eq!(&real[MTIME_RANGE], b"00000000000\0");

        // 长链接目标的符号链接：只出 linkpath 记录，一个数据块
        let long_link = format!("{}-target", "目标".repeat(40));
        let symlink = EntryHeader {
            name: b"a-link",
            link_name: long_link.as_bytes(),
            perm: 0o644,
            size: 0,
            mtime_secs: 0,
            typeflag: TYPEFLAG_SYMLINK,
        };
        let link_bytes = encode_headers(&symlink);
        assert_eq!(link_bytes.len(), BLOCK_BYTES * 3);
        let link_record = pax_record("linkpath", long_link.as_bytes());
        assert_eq!(
            &link_bytes[BLOCK_BYTES..BLOCK_BYTES + link_record.len()],
            link_record.as_slice()
        );

        // 整个包用 tar crate 读回：名字 / 链接目标 / 尺寸 / 时间都从 PAX 记录取到
        let mut archive = bytes.clone();
        archive.extend_from_slice(&[0u8; BLOCK_BYTES * 2]);
        let mut tar_archive = tar::Archive::new(&archive[..]);
        let mut entries = tar_archive.entries().unwrap();
        let mut entry = entries.next().unwrap().unwrap();
        assert_eq!(entry.path_bytes().as_ref(), long_name.as_bytes());
        assert_eq!(entry.size(), big_size);
        let mtime_record = entry
            .pax_extensions()
            .unwrap()
            .into_iter()
            .flatten()
            .filter_map(|extension| extension.ok())
            .find(|extension| extension.key_bytes() == b"mtime")
            .map(|extension| extension.value_bytes().to_vec());
        assert_eq!(
            mtime_record,
            Some((MAX_OCTAL11 + 1).to_string().into_bytes())
        );
        assert_eq!(entry.header().entry_type(), tar::EntryType::Regular);

        let mut archive = link_bytes.clone();
        archive.extend_from_slice(&[0u8; BLOCK_BYTES * 2]);
        let mut tar_archive = tar::Archive::new(&archive[..]);
        let mut entries = tar_archive.entries().unwrap();
        let entry = entries.next().unwrap().unwrap();
        assert_eq!(entry.path_bytes().as_ref(), b"a-link");
        assert_eq!(
            entry.link_name_bytes().unwrap().as_ref(),
            long_link.as_bytes()
        );
        assert_eq!(entry.header().entry_type(), tar::EntryType::Symlink);
        assert!(entries.next().is_none());

        // 短名的目录条目：扩展头的名字是 `<目录>/PaxHeaders.0/<文件名>`（这里尺寸触发记录）
        assert_eq!(
            pax_header_name(b"a/b/c.txt"),
            &b"a/b/PaxHeaders.0/c.txt"[..]
        );
        assert_eq!(pax_header_name(b"c.txt"), &b"PaxHeaders.0/c.txt"[..]);
        assert_eq!(padding_bytes(513).len(), 511);
        assert_eq!(padding_bytes(1024).len(), 0);
    }

    struct ScratchDir(std::path::PathBuf);

    impl ScratchDir {
        fn new(label: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("zpack-tarwrite-{label}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            ScratchDir(dir)
        }

        fn path(&self, relative: &str) -> String {
            self.0.join(relative).to_string_lossy().into_owned()
        }

        fn base_name(&self) -> String {
            self.0.file_name().unwrap().to_string_lossy().into_owned()
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn compress(source: &ScratchDir, output: &str, level: u32, jobs: usize) -> (Vec<u8>, usize) {
        let options = CompressOptions {
            inputs: vec![source.0.to_string_lossy().into_owned()],
            output: output.to_string(),
            excludes: Vec::new(),
            level,
            jobs,
            volume_size: 0,
            password: String::new(),
            comment: String::new(),
            password_resolver: None,
            temp_dir: String::new(),
        };
        let tasks = crate::archive::collect_for_compress(&options, None).unwrap();
        let stats = compress_tar(
            &options,
            &tasks,
            crate::archive::format::detect_write_format(output),
            None,
        )
        .unwrap();
        assert_eq!(stats.file_count, tasks.len());
        (std::fs::read(output).unwrap(), tasks.len())
    }

    fn decode(tar_format: Format, compressed: &[u8]) -> Vec<u8> {
        let mut decoded = Vec::new();
        let mut reader: Box<dyn Read> = match tar_format {
            Format::Tar => Box::new(compressed),
            Format::TarGz => Box::new(flate2::read::MultiGzDecoder::new(compressed)),
            Format::TarXz => Box::new(lzma_rust2::XzReader::new(compressed, true)),
            Format::TarZst => Box::new(zstd::stream::read::Decoder::new(compressed).unwrap()),
            Format::TarBz2 => Box::new(bzip2::read::MultiBzDecoder::new(compressed)),
            other => panic!("{}", other.name()),
        };
        reader.read_to_end(&mut decoded).unwrap();
        decoded
    }

    /// 五种 tar 格式 × 若干档位：符号链接保留、权限与整秒时间、长名；同输入产出确定
    #[cfg(unix)]
    #[test]
    fn all_shells_round_trip_and_deterministic() {
        let source = ScratchDir::new("shells");
        // 产物另放一个目录：写回源目录会被下一次收集当成输入
        let outputs = ScratchDir::new("shells-out");
        std::fs::write(source.path("a.txt"), "hello tar 中文".as_bytes()).unwrap();
        std::fs::set_permissions(source.path("a.txt"), std::fs::Permissions::from_mode(0o751))
            .unwrap();
        std::fs::create_dir_all(source.path("sub")).unwrap();
        std::fs::write(source.path("sub/b.bin"), vec![7u8; 70_000]).unwrap();
        let long_name = format!("{}.txt", "长名字段".repeat(40));
        std::fs::write(source.path(&long_name), "pax long name".as_bytes()).unwrap();
        std::os::unix::fs::symlink("a.txt", source.path("a-link.txt")).unwrap();
        let base_name = source.base_name();

        let formats = [
            (Format::Tar, "out.tar"),
            (Format::TarGz, "out.tar.gz"),
            (Format::TarXz, "out.tar.xz"),
            (Format::TarZst, "out.tar.zst"),
            (Format::TarBz2, "out.tar.bz2"),
        ];
        for (tar_format, file_name) in formats {
            for (level, jobs) in [(6, 1), (6, 4), (0, 2), (9, 3)] {
                let tag = format!("{level}-{jobs}-{file_name}");
                let (compressed, task_count) = compress(&source, &outputs.path(&tag), level, jobs);
                assert_eq!(task_count, 4);
                let entries = read_tar(&decode(tar_format, &compressed));
                let by_name: HashMap<Vec<u8>, ReadEntry> = entries
                    .into_iter()
                    .map(|entry| (entry.name.clone(), entry))
                    .collect();
                let text = by_name
                    .get(format!("{base_name}/a.txt").as_bytes())
                    .unwrap();
                assert_eq!(text.data, "hello tar 中文".as_bytes());
                assert_eq!(text.header.mode().unwrap(), 0o751);
                // 时间截到整秒
                let expected_secs = std::fs::metadata(source.path("a.txt"))
                    .unwrap()
                    .modified()
                    .unwrap();
                assert_eq!(
                    text.header.mtime().unwrap(),
                    u64::try_from(seconds_floor(expected_secs)).unwrap()
                );
                let link = by_name
                    .get(format!("{base_name}/a-link.txt").as_bytes())
                    .unwrap();
                assert_eq!(link.header.entry_type(), tar::EntryType::Symlink);
                assert_eq!(link.link_name.as_deref(), Some(b"a.txt".as_slice()));
                assert!(link.data.is_empty());
                let long = by_name
                    .get(format!("{base_name}/{long_name}").as_bytes())
                    .unwrap();
                assert_eq!(long.data, "pax long name".as_bytes());
                let binary = by_name
                    .get(format!("{base_name}/sub/b.bin").as_bytes())
                    .unwrap();
                assert_eq!(binary.data, vec![7u8; 70_000]);
                // 同输入产出确定
                let (again, _) =
                    compress(&source, &outputs.path(&format!("again-{tag}")), level, jobs);
                assert_eq!(again, compressed, "{tag}");
            }
        }
    }

    /// 非常规文件（标记由收集期打）在写入口拦下、不留半成品；1970 年前的时间走 mtime 记录
    #[test]
    fn irregular_file_is_rejected() {
        let source = ScratchDir::new("irregular");
        let fifo_path = source.path("pipe");
        let output = source.path("out.tar");
        let options = CompressOptions {
            inputs: vec![fifo_path.clone()],
            output: output.clone(),
            excludes: Vec::new(),
            level: 6,
            jobs: 1,
            volume_size: 0,
            password: String::new(),
            comment: String::new(),
            password_resolver: None,
            temp_dir: String::new(),
        };
        let tasks = vec![CompressTask {
            source_path: fifo_path.clone().into(),
            entry_name: "pipe".into(),
            size: 0,
            perm: 0o644,
            modified: SystemTime::UNIX_EPOCH,
            is_symlink: false,
            is_irregular: true,
        }];
        let failure = compress_tar(&options, &tasks, Format::Tar, None).unwrap_err();
        assert_eq!(
            failure,
            EngineError::Message(format!("非常规文件，无法打包: {fifo_path}"))
        );
        assert!(!std::path::Path::new(&output).exists());
    }

    /// tar.zst 多线程：`--jobs > 1` 时 libzstd 按并行度起线程池——各档并行度都解得回去、
    /// 同参数产出确定；单线程与多线程写出的流解码器都认
    #[test]
    fn tar_zst_multithread_round_trips_and_is_deterministic() {
        let source = ScratchDir::new("zst-mt");
        let outputs = ScratchDir::new("zst-mt-out");
        let text = "zstd 多线程压缩 ".repeat(20_000);
        let mut random_state = 0x0bad_f00d_dead_beefu64;
        let binary: Vec<u8> = (0..3 << 20)
            .map(|_| {
                random_state ^= random_state << 13;
                random_state ^= random_state >> 7;
                random_state ^= random_state << 17;
                random_state as u8
            })
            .collect();
        std::fs::write(source.path("a.txt"), text.as_bytes()).unwrap();
        std::fs::write(source.path("b.bin"), &binary).unwrap();
        let base_name = source.base_name();
        for jobs in [1usize, 2, 8, 64] {
            let tag = format!("{jobs}-out.tar.zst");
            let (compressed, _) = compress(&source, &outputs.path(&tag), 6, jobs);
            assert_eq!(&compressed[..4], &[0x28, 0xb5, 0x2f, 0xfd], "zstd 魔数");
            let entries = read_tar(&decode(Format::TarZst, &compressed));
            assert_eq!(entries.len(), 2, "jobs = {jobs}");
            for entry in &entries {
                let expected = if entry.name == format!("{base_name}/a.txt").as_bytes() {
                    text.as_bytes()
                } else {
                    assert_eq!(
                        entry.name,
                        format!("{base_name}/b.bin").as_bytes(),
                        "jobs = {jobs}"
                    );
                    binary.as_slice()
                };
                assert_eq!(entry.data, expected, "jobs = {jobs}");
                // 普通文件：类型与尺寸对得上、没有链接目标
                assert_eq!(
                    entry.header.entry_type(),
                    tar::EntryType::Regular,
                    "jobs = {jobs}"
                );
                assert_eq!(
                    usize::try_from(entry.header.size().unwrap()),
                    Ok(expected.len()),
                    "jobs = {jobs}"
                );
                assert!(entry.link_name.is_none(), "jobs = {jobs}");
            }
            // 同参数产出确定
            let (again, _) = compress(&source, &outputs.path(&format!("again-{tag}")), 6, jobs);
            assert_eq!(again, compressed, "jobs = {jobs}");
        }
        // --level 0 归一到最快档 1（不落到 libzstd 默认档 3），往返完好
        let (level_zero, _) = compress(&source, &outputs.path("lvl0.tar.zst"), 0, 1);
        let (level_one, _) = compress(&source, &outputs.path("lvl1.tar.zst"), 1, 1);
        assert_eq!(level_zero, level_one, "zstd level 0 应等价于最快档 1");
    }

    /// 回归：全部 tar 压缩壳（Plain / Gzip 单流与并行 / Xz / Zstd / Bzip2）在 `finish()` 时
    /// 必须显式刷新内层写入器，绝不让 `BufWriter::drop` 静默吞掉落盘失败
    #[test]
    fn tar_sink_finish_flushes_inner_writer_for_every_codec() {
        struct FlushFailingWriter;
        impl Write for FlushFailingWriter {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Err(io::Error::other("磁盘刷盘失败"))
            }
        }

        let cases = [
            (Format::Tar, 1usize),
            (Format::TarGz, 1),
            (Format::TarGz, 2),
            (Format::TarXz, 1),
            (Format::TarXz, 2),
            (Format::TarZst, 1),
            (Format::TarBz2, 1),
        ];
        for (format, jobs) in cases {
            let mut sink = build_sink_with(FlushFailingWriter, format, 1, jobs).unwrap();
            sink.write_all(b"tar payload bytes").unwrap();
            let err_text = sink
                .finish()
                .expect_err(&format!("{format:?} (jobs={jobs}) finish 必须传播内层 flush 错误"))
                .to_string();
            assert!(
                err_text.contains("磁盘刷盘失败"),
                "{format:?} (jobs={jobs}): {err_text}"
            );
        }
    }

    /// tar.xz 多线程分块写入与 mtime 恢复往返验证
    #[test]
    fn tar_xz_multithread_round_trips_and_restores_mtime() {
        let source = ScratchDir::new("xz-mt");
        let outputs = ScratchDir::new("xz-mt-out");
        let payload = "tar.xz 多线程分块压缩往返校验 0123456789abcdef\n".repeat(40_000);
        let file_path = source.path("big.txt");
        std::fs::write(&file_path, payload.as_bytes()).unwrap();
        let expected_mtime = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_701_234_567);
        std::fs::File::options()
            .write(true)
            .open(&file_path)
            .unwrap()
            .set_modified(expected_mtime)
            .unwrap();

        let archive_path = outputs.path("mt.tar.xz");
        let (compressed, _) = compress(&source, &archive_path, 3, 4);
        assert_eq!(
            &compressed[..6],
            &[0xfd, b'7', b'z', b'X', b'Z', 0x00],
            "xz 魔数"
        );
        let extract_dir = outputs.path("extracted");
        super::super::extract(
            &super::super::ExtractOptions {
                archive_path,
                output_dir: extract_dir.clone(),
                force: true,
                jobs: 2,
                password: String::new(),
                password_resolver: None,
                temp_dir: String::new(),
            },
            None,
        )
        .unwrap();
        let restored_path = Path::new(&extract_dir)
            .join(source.base_name())
            .join("big.txt");
        assert_eq!(std::fs::read(&restored_path).unwrap(), payload.as_bytes());
        let restored_mtime = std::fs::metadata(&restored_path).unwrap().modified().unwrap();
        let diff = restored_mtime
            .duration_since(expected_mtime)
            .or_else(|_| expected_mtime.duration_since(restored_mtime))
            .unwrap();
        assert!(diff.as_secs() <= 2, "tar.xz 解压应恢复 mtime: diff={diff:?}");
    }
}
