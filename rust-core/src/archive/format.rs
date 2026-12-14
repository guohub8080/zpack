//! 格式识别：写入格式由输出路径扩展名决定，读取格式靠魔数嗅探（不信任扩展名）。
//! 归档源统一普通文件与 .001 分卷拼接流（[`ArchiveSource`]）——嗅探只见源，不见文件布局。
//!
//! 这是 `core/format.go` 的移植；`无法识别的归档格式: …` 即对外 `error_info`。
//! 比 Go 侧多认一种：没有 ustar 魔数的 v7 tar（头块校验和自证），GNU tar / bsdtar / libmagic 都读。

use std::io::{self, Read};

use super::source::ArchiveSource;
use super::stream::{describe_stream_error, open_decoder};
use super::tarlenient;
use crate::contract::gopath;

/// 魔数嗅探读取的头部长度：覆盖 zip/gzip/bz2/zstd/7z/rar 前缀魔数与
/// tar 的 ustar 魔数（偏移 257 起），512 字节恰为一个 tar 块
const SNIFF_HEADER_LEN: usize = 512;

/// tar 的 `ustar` 魔数偏移（读到该处至少要 262 字节）
const USTAR_MAGIC_OFFSET: usize = 257;

/// ustar 魔数
const USTAR_MAGIC: &[u8; 5] = b"ustar";

/// iso9660 卷描述符标识 `"CD001"` 的偏移（0x8001）
const ISO_IDENT_OFFSET: u64 = 32_769;

/// iso9660 卷描述符标识
const ISO_IDENT: &[u8; 5] = b"CD001";

/// asar 头部探测长度（四个 u32 + JSON 起始字节）
const ASAR_HEADER_PROBE_LEN: usize = 20;

/// asar 外层 pickle 的固定长度值
const ASAR_OUTER_PICKLE_LEN: u32 = 4;

/// 嗅探 uuencode 头行时最多看的字节数
const UUE_PEEK_BYTES: usize = 256;

/// brotli 试解读取的探测字节数
const BROTLI_PROBE_BYTES: usize = 64;

/// 归档格式标识（与 --output 扩展名、魔数识别一一对应）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Zip,
    Tar,
    TarGz,
    /// gzip 单流（内层非 tar）：解出单文件
    GzipSingle,
    /// bzip2 单流：解出单文件
    Bzip2,
    /// zstd 单流：解出单文件
    Zstd,
    /// xz 单流：解出单文件
    Xz,
    /// lz4 单流：解出单文件
    Lz4,
    /// brotli 单流（无魔数，扩展名门控）：解出单文件
    Brotli,
    /// tar.xz：tar 容器 + xz 压缩壳
    TarXz,
    /// tar.bz2：tar 容器 + bzip2 压缩壳
    TarBz2,
    /// tar.zst：tar 容器 + zstd 压缩壳
    TarZst,
    /// 7z 读取
    SevenZ,
    /// rar 读取（创建法律禁止）
    Rar,
    /// .Z（UNIX compress LZW）单流：解出单文件
    Z,
    /// uuencode 单流：解出单文件（内嵌文件名优先）
    Uue,
    /// xxencode 单流：解出单文件（内嵌文件名优先）
    Xxe,
    /// lzip 单流：解出单文件
    Lzip,
    Wim,
    Cab,
    /// ar（Unix 归档）读取：GNU/BSD 双命名系
    Ar,
    /// asar（Electron）读取：.asar 扩展名门控
    Asar,
    Iso,
}

impl Format {
    /// 格式标识 → 人类可读名（信封的 `format` 字段；Go 的 `formatName`）。
    /// uu / xx 在 Go 那边没有专名，报「暂不支持」时打的是 `format(15)`——这里叫它们的名字
    pub fn name(self) -> &'static str {
        match self {
            Format::Zip => "zip",
            Format::Tar => "tar",
            Format::TarGz => "tar.gz",
            Format::TarXz => "tar.xz",
            Format::TarBz2 => "tar.bz2",
            Format::TarZst => "tar.zst",
            Format::SevenZ => "7z",
            Format::Rar => "rar",
            Format::Wim => "wim",
            Format::Cab => "cab",
            Format::GzipSingle => "gzip",
            Format::Bzip2 => "bzip2",
            Format::Zstd => "zstd",
            Format::Xz => "xz",
            Format::Lz4 => "lz4",
            Format::Brotli => "brotli",
            Format::Lzip => "lzip",
            Format::Z => "Z",
            Format::Ar => "ar",
            Format::Asar => "asar",
            Format::Iso => "iso",
            Format::Uue => "uuencode",
            Format::Xxe => "xxencode",
        }
    }

    /// tar 容器 + 压缩壳（tar.gz / tar.xz / tar.bz2 / tar.zst）；其余为 false
    pub fn is_tar_family(self) -> bool {
        matches!(
            self,
            Format::Tar | Format::TarGz | Format::TarXz | Format::TarBz2 | Format::TarZst
        )
    }

    /// tar 压缩壳格式的解压层（Format::Tar 本体无壳 → None）
    pub fn tar_compression_codec(self) -> Option<Format> {
        match self {
            Format::TarGz => Some(Format::GzipSingle),
            Format::TarXz => Some(Format::Xz),
            Format::TarBz2 => Some(Format::Bzip2),
            Format::TarZst => Some(Format::Zstd),
            _ => None,
        }
    }

    /// 解出为单个文件的压缩流（不是容器）
    pub fn is_single_stream(self) -> bool {
        matches!(
            self,
            Format::GzipSingle
                | Format::Bzip2
                | Format::Zstd
                | Format::Xz
                | Format::Lz4
                | Format::Brotli
                | Format::Z
                | Format::Lzip
        )
    }

    /// 单流编解码 → 同编解码的 tar 压缩壳格式（嗅探到内层 tar 时用）
    pub fn tar_wrapped(self) -> Option<Format> {
        match self {
            Format::GzipSingle => Some(Format::TarGz),
            Format::Xz => Some(Format::TarXz),
            Format::Bzip2 => Some(Format::TarBz2),
            Format::Zstd => Some(Format::TarZst),
            _ => None,
        }
    }
}

/// 由输出路径扩展名决定写入格式：.tar / .tar.gz|.tgz / .tar.xz / .tar.bz2 / .tar.zst / .7z /
/// 其余一律 zip（`core.DetectWriteFormat`）
pub fn detect_write_format(output_path: &str) -> Format {
    let lower_output = output_path.to_lowercase();
    let variant = [
        (".7z", Format::SevenZ),
        (".tar", Format::Tar),
        (".tar.gz", Format::TarGz),
        (".tgz", Format::TarGz),
        (".tar.xz", Format::TarXz),
        (".txz", Format::TarXz),
        (".tar.bz2", Format::TarBz2),
        (".tbz2", Format::TarBz2),
        (".tar.zst", Format::TarZst),
        (".tzst", Format::TarZst),
    ];
    for (suffix, write_format) in variant {
        if lower_output.ends_with(suffix) {
            return write_format;
        }
    }
    Format::Zip // .zip 或未识别扩展名：默认 zip
}

/// 已知归档扩展名（含复合 .tar.gz/.tgz），长后缀在前
const ARCHIVE_SUFFIXES: &[&str] = &[
    ".tar.gz", ".tgz", ".tar.xz", ".txz", ".tar.bz2", ".tbz2", ".tar.zst", ".tzst", ".tar", ".zip",
    ".gz", ".bz2", ".zst", ".xz", ".lz4", ".lzma", ".br", ".z", ".uue", ".xxe", ".lz", ".wim",
    ".7z", ".rar", ".cab", ".iso", ".asar", ".ar", ".a",
];

/// 剥离已知归档扩展名（含复合 .tar.gz/.tgz）得到基名，供智能解压散装归档的包层根目录
/// 命名与单流格式输出文件命名（`core.ArchiveBaseName`）。
/// 比 Go 多认 .7z / .rar / .cab / .iso / .asar / .ar / .a：Go 侧这些格式的散装归档会建出
/// `名字.cab/` 这样的根目录，归档就在当前目录时更直接撞名报「创建输出目录失败: … not a directory」。
/// 多卷归档（`名字.part01.rar`）再去掉分卷序号：根目录叫 `名字`，与 unar 一致
pub fn archive_base_name(archive_file_name: &str) -> String {
    let lower_name = archive_file_name.to_lowercase();
    for suffix in ARCHIVE_SUFFIXES {
        if lower_name.ends_with(suffix) {
            let trimmed = &archive_file_name[..archive_file_name.len() - suffix.len()];
            if !trimmed.is_empty() {
                return strip_volume_suffix(trimmed);
            }
        }
    }
    archive_file_name.to_string()
}

/// 多卷归档的分卷序号后缀（`名字.part01.rar` 的 `.part01`）：散装归档的根目录按整套分卷的名字
/// 命名（unar 的做法），不是按某一卷
fn strip_volume_suffix(base_name: &str) -> String {
    const VOLUME_MARKER: &str = ".part";

    let lower_name = base_name.to_lowercase();
    let Some(marker_offset) = lower_name.rfind(VOLUME_MARKER) else {
        return base_name.to_string();
    };
    let digits = &lower_name[marker_offset + VOLUME_MARKER.len()..];
    let is_volume_suffix =
        digits.len() >= 2 && digits.bytes().all(|digit_byte| digit_byte.is_ascii_digit());
    if is_volume_suffix {
        base_name[..marker_offset].to_string()
    } else {
        base_name.to_string()
    }
}

/// 嗅探失败的两种原因
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SniffFailure {
    /// 不是任何认得的归档，或者源本身打不开；文案即对外 `error_info`。分卷的内层可能是任何
    /// 文件——解压按「不是归档」处置（拼接还原）
    NotAnArchive(String),
    /// 魔数认得出是哪种压缩流，可流在能看清内层之前就坏了（截断 / 损坏）。这不是「不是归档」：
    /// 照实报坏，不按原始字节还原（还原出来的是同一个坏文件，还会报成功）
    Damaged {
        codec: Format,
        /// 解码层给的中文要点（如 `gzip 流被截断（数据不完整）`）
        reason: String,
    },
}

impl SniffFailure {
    /// 对外文案（`error_info`）
    pub fn text(&self) -> String {
        match self {
            SniffFailure::NotAnArchive(message) => message.clone(),
            SniffFailure::Damaged { codec, reason } => {
                format!("无法读取 {} 归档: {reason}", codec.name())
            }
        }
    }
}

/// 从归档源读头部识别格式（源可以是普通文件或 .001 拼接流）——`core.sniffSource`。
/// zip（PK 前缀；SFX 兜底靠 EOCD 尾部定位）/ tar.gz（gzip 魔数 + 内层 ustar 佐证）/
/// gzip 单流（gzip 魔数、内层非 tar）/ bzip2 / zstd / xz / lz4 / tar / 7z / rar / .Z / lzip /
/// wim / cab / ar / iso9660 / uuencode·xxencode（begin 头行）/ brotli（.br 扩展名门控）/
/// asar（.asar 扩展名门控）。失败带原因类别：解压与校验要看得出「认不出」与「认得出但流坏了」
pub fn sniff(source: &mut ArchiveSource) -> Result<Format, SniffFailure> {
    let mut header_bytes = [0u8; SNIFF_HEADER_LEN];
    let read_len = source.read_at(&mut header_bytes, 0).unwrap_or(0);
    let header = &header_bytes[..read_len];

    if has_magic_prefix(header, b"PK\x03\x04")
        || has_magic_prefix(header, b"PK\x05\x06")
        || has_magic_prefix(header, b"PK\x07\x08")
    {
        return Ok(Format::Zip);
    }
    let compressed_codecs: [(&[u8], Format); 5] = [
        (b"\x1f\x8b", Format::GzipSingle),
        (b"BZh", Format::Bzip2),
        (b"\x28\xb5\x2f\xfd", Format::Zstd),
        (b"\xfd7zXZ\x00", Format::Xz),
        (b"\x04\x22\x4d\x18", Format::Lz4),
    ];
    for (magic, codec) in compressed_codecs {
        if has_magic_prefix(header, magic) {
            return sniff_compressed_inner_tar(source, codec);
        }
    }
    let plain_magics: [(&[u8], Format); 6] = [
        (b"7z\xbc\xaf\x27\x1c", Format::SevenZ),
        (b"Rar!\x1a\x07", Format::Rar),
        // RAR 1.3 / 1.4（1993–95）的签名叫 RE~^；Go 时代不认，rars 读得了
        (b"RE~^", Format::Rar),
        (b"LZIP", Format::Lzip),
        (b"MSWIM\x00\x00\x00", Format::Wim),
        // wimlib 的可管道 wim
        (b"WLPWM\x00\x00\x00", Format::Wim),
    ];
    for (magic, plain_format) in plain_magics {
        if has_magic_prefix(header, magic) {
            return Ok(plain_format);
        }
    }
    // .Z（compress）：1F 9D + flags 保留位（0x60）必须为零
    if header.len() >= 3 && header[..2] == [0x1f, 0x9d] && header[2] & 0x60 == 0 {
        return Ok(Format::Z);
    }
    if has_magic_prefix(header, b"MSCF") {
        return Ok(Format::Cab);
    }
    // ar（Unix 归档）：!<arch>\n
    if has_magic_prefix(header, b"!<arch>\n") {
        return Ok(Format::Ar);
    }
    if header.len() > USTAR_MAGIC_OFFSET
        && &header[USTAR_MAGIC_OFFSET..USTAR_MAGIC_OFFSET + 5] == USTAR_MAGIC
    {
        return Ok(Format::Tar);
    }
    // v7 tar 没有 ustar 魔数：头块的校验和对得上就是 tar（`file` / libmagic 同款判法；
    // Go 侧认不出这种归档）
    if tarlenient::is_tar_header_block(header) {
        return Ok(Format::Tar);
    }
    // iso9660：CD001 @ 0x8001（卷描述符区）
    let mut ident_bytes = [0u8; ISO_IDENT.len()];
    if source
        .read_at(&mut ident_bytes, ISO_IDENT_OFFSET)
        .unwrap_or(0)
        == ISO_IDENT.len()
        && ident_bytes == *ISO_IDENT
    {
        return Ok(Format::Iso);
    }
    // uuencode/xxencode：begin 头行（.xxe 扩展名门控区分字母表，缺省按更常见的 uu）
    let first_line = header[..header.len().min(UUE_PEEK_BYTES)]
        .split(|&header_byte| header_byte == b'\n')
        .next()
        .unwrap_or(&[]);
    if first_line.starts_with(b"begin ") {
        return Ok(if has_lower_extension(&source.display_path, ".xxe") {
            Format::Xxe
        } else {
            Format::Uue
        });
    }
    // brotli 流无魔数：仅当扩展名是 .br 时试解开头验证（防任意数据误判）
    if has_lower_extension(&source.display_path, ".br") && sniff_brotli_by_trial(source) {
        return Ok(Format::Brotli);
    }
    // asar：无魔数，扩展名门控 + 头结构试解
    if has_lower_extension(&source.display_path, ".asar") && sniff_asar_by_header(source) {
        return Ok(Format::Asar);
    }
    // SFX zip 兜底：zip 目录结构从尾部 EOCD 定位，exe 壳包着的 zip 也能被标准读取器打开
    if let Ok(mut probe_source) = source.open_stream()
        && zip::ZipArchive::new(&mut probe_source).is_ok()
    {
        return Ok(Format::Zip);
    }
    Err(SniffFailure::NotAnArchive(format!(
        "无法识别的归档格式: {}（支持 zip/7z/rar/tar 系/gzip/bzip2/zstd/xz/lz4/.001 分卷）",
        source.display_path
    )))
}

/// 只要文案的嗅探（list / info 与别的调用方）：失败文案即对外 `error_info`
pub fn sniff_source(source: &mut ArchiveSource) -> Result<Format, String> {
    sniff(source).map_err(|sniff_failure| sniff_failure.text())
}

/// 读满缓冲，读多少算多少，读到一半出的错也一并带回——调用方要分清「流到头了」与
/// 「解到一半坏了」（[`read_fill`](super::source::read_fill) 会把读了一部分之后的错吞掉）
fn read_until_error(reader: &mut impl Read, buf: &mut [u8]) -> (usize, Option<io::Error>) {
    let mut total = 0;
    while total < buf.len() {
        match reader.read(&mut buf[total..]) {
            Ok(0) => break,
            Ok(count) => total += count,
            Err(read_err) if read_err.kind() == io::ErrorKind::Interrupted => {}
            Err(read_err) => return (total, Some(read_err)),
        }
    }
    (total, None)
}

/// 压缩流魔数命中后解开头一段验证内层是否 tar：是 → 对应的 tar 压缩壳格式；否 → 单流格式。
/// 一个头块都没读全就出了错 = 流在能看清内层之前就坏了：报损坏，不当成单流——当成单流的话
/// list / test 报出去的是「暂不支持列出 gzip 格式内容」，把坏文件说成了功能缺口
fn sniff_compressed_inner_tar(
    source: &ArchiveSource,
    codec: Format,
) -> Result<Format, SniffFailure> {
    let stream = source.open_stream().map_err(SniffFailure::NotAnArchive)?;
    let mut decoded = open_decoder(codec, Box::new(stream)).map_err(SniffFailure::NotAnArchive)?;
    let mut inner_bytes = [0u8; SNIFF_HEADER_LEN];
    let (inner_len, decode_err) = read_until_error(&mut decoded, &mut inner_bytes);
    if inner_len < SNIFF_HEADER_LEN
        && let Some(decode_err) = decode_err
    {
        return Err(SniffFailure::Damaged {
            codec,
            reason: describe_stream_error(&decode_err),
        });
    }
    let inner_header = &inner_bytes[..inner_len];
    let has_ustar_magic = inner_len > USTAR_MAGIC_OFFSET
        && &inner_bytes[USTAR_MAGIC_OFFSET..USTAR_MAGIC_OFFSET + 5] == USTAR_MAGIC;
    if has_ustar_magic || tarlenient::is_tar_header_block(inner_header) {
        return Ok(codec.tar_wrapped().unwrap_or(codec));
    }
    Ok(codec)
}

/// .br 扩展名门控后的试解验证：解出头几个字节无错即认 brotli（空流也是合法 brotli）
fn sniff_brotli_by_trial(source: &ArchiveSource) -> bool {
    let Ok(stream) = source.open_stream() else {
        return false;
    };
    let Ok(mut decoded) = open_decoder(Format::Brotli, Box::new(stream)) else {
        return false;
    };
    let mut probe_bytes = [0u8; BROTLI_PROBE_BYTES];
    // 读出错且不是「流到头」才算失败
    !matches!(
        decoded.read(&mut probe_bytes),
        Err(read_err) if read_err.kind() != io::ErrorKind::UnexpectedEof
    )
}

/// .asar 扩展名门控后的头结构试解：Electron 归档的头是四个长度字段
/// （`[4][头块长度 H][字符串块长度][JSON 长度 J]`，目录 JSON 从第 16 字节起），`8 + H` 落在归档里。
/// 入库的 basic.asar 是 Go 侧手拼的老写法——三个长度字段、JSON 从第 12 字节起（Go 的读取器只认这一种，
/// 真实的 Electron 归档它读不了），这里两种都认。目录树的逐条安全校验在解压管线里做
fn sniff_asar_by_header(source: &mut ArchiveSource) -> bool {
    let mut probe_bytes = [0u8; ASAR_HEADER_PROBE_LEN];
    if source.read_at(&mut probe_bytes, 0).unwrap_or(0) != ASAR_HEADER_PROBE_LEN {
        return false;
    }
    let header_size = u64::from(le_u32(&probe_bytes[4..8]));
    le_u32(&probe_bytes[0..4]) == ASAR_OUTER_PICKLE_LEN
        && header_size >= 4
        && 8 + header_size <= source.size()
        && (probe_bytes[12] == b'{' || probe_bytes[16] == b'{')
}

/// 小端 u32
fn le_u32(bytes_value: &[u8]) -> u32 {
    u32::from(bytes_value[0])
        | u32::from(bytes_value[1]) << 8
        | u32::from(bytes_value[2]) << 16
        | u32::from(bytes_value[3]) << 24
}

/// header 是否以 magic 开头（头太短不命中）
fn has_magic_prefix(header: &[u8], magic: &[u8]) -> bool {
    header.starts_with(magic)
}

/// 路径的文件名部分是否以该扩展名结尾（大小写不敏感）
fn has_lower_extension(path: &str, extension: &str) -> bool {
    gopath::base(path).to_lowercase().ends_with(extension)
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;
    use crate::archive::tarfixture;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("zpack-format-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        dir
    }

    fn sniff_file(dir: &std::path::Path, file_name: &str, bytes: &[u8]) -> Format {
        std::fs::write(dir.join(file_name), bytes).unwrap();
        let path = dir.join(file_name).to_string_lossy().into_owned();
        let mut source = ArchiveSource::open_file(&path).unwrap();
        sniff_source(&mut source).unwrap()
    }

    fn sniff_error(dir: &std::path::Path, file_name: &str, bytes: &[u8]) -> String {
        std::fs::write(dir.join(file_name), bytes).unwrap();
        let path = dir.join(file_name).to_string_lossy().into_owned();
        let mut source = ArchiveSource::open_file(&path).unwrap();
        sniff_source(&mut source).unwrap_err()
    }

    /// 一个含单文件的 tar 归档字节
    fn tar_bytes() -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        let plain = b"hello tar\n";
        let mut header = tar::Header::new_gnu();
        header.set_size(plain.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, "dir/notes.txt", plain.as_slice())
            .unwrap();
        builder.into_inner().unwrap()
    }

    fn compress(codec: Format, plain: &[u8]) -> Vec<u8> {
        match codec {
            Format::GzipSingle => {
                let mut encoder =
                    flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
                encoder.write_all(plain).unwrap();
                encoder.finish().unwrap()
            }
            Format::Bzip2 => {
                let mut encoder =
                    bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
                encoder.write_all(plain).unwrap();
                encoder.finish().unwrap()
            }
            Format::Zstd => {
                let mut encoder = zstd::stream::write::Encoder::new(Vec::new(), 3).unwrap();
                encoder.write_all(plain).unwrap();
                encoder.finish().unwrap()
            }
            Format::Xz => {
                let mut writer =
                    lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::default())
                        .unwrap();
                writer.write_all(plain).unwrap();
                writer.finish().unwrap()
            }
            Format::Lz4 => {
                let mut encoder = lz4_flex::frame::FrameEncoder::new(Vec::new());
                encoder.write_all(plain).unwrap();
                encoder.finish().unwrap()
            }
            other => panic!("测试没配这种压缩: {other:?}"),
        }
    }

    /// 压缩壳内层是 tar → tar 压缩壳格式；不是 → 单流格式
    #[test]
    fn compressed_inner_tar_vs_single_stream() {
        let dir = temp_dir("inner");
        let codecs = [
            (Format::GzipSingle, Format::TarGz, "gz"),
            (Format::Bzip2, Format::TarBz2, "bz2"),
            (Format::Zstd, Format::TarZst, "zst"),
            (Format::Xz, Format::TarXz, "xz"),
        ];
        let tar_stream = tar_bytes();
        let plain: Vec<u8> = b"plain text, not a tar at all\n".repeat(40);
        for (codec, wrapped, tag) in codecs {
            assert_eq!(
                sniff_file(&dir, &format!("book.{tag}"), &compress(codec, &tar_stream)),
                wrapped
            );
            assert_eq!(
                sniff_file(&dir, &format!("note.{tag}"), &compress(codec, &plain)),
                codec
            );
        }
        assert_eq!(
            sniff_file(&dir, "note.lz4", &compress(Format::Lz4, &plain)),
            Format::Lz4
        );
        assert_eq!(sniff_file(&dir, "book.tar", &tar_stream), Format::Tar);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 压缩壳的流在能看清内层之前就坏了（下载断在开头这一类）：报「无法读取 <格式> 归档」带解码层的
    /// 原因，不当成单流格式——当成单流，list / test 对外就成了「暂不支持列出」。截在任何位置都
    /// 不会认成 gzip / bzip2 / zstd / xz 单流；很小的合法单流照旧认得出
    #[test]
    fn damaged_compressed_head_is_reported_as_damaged() {
        let dir = temp_dir("damaged");
        let tar_stream = tar_bytes();
        let tiny: Vec<u8> = b"tiny\n".to_vec();
        let codecs = [
            (Format::GzipSingle, Format::TarGz, "gz", 2usize),
            (Format::Bzip2, Format::TarBz2, "bz2", 3),
            (Format::Zstd, Format::TarZst, "zst", 4),
            (Format::Xz, Format::TarXz, "xz", 6),
        ];
        for (codec, wrapped, tag, magic_len) in codecs {
            let whole = compress(codec, &tar_stream);
            let path = dir.join(format!("cut.{tag}"));
            let path = path.to_string_lossy().into_owned();
            let mut saw_damaged = false;
            // 截得连魔数都不全的是「认不出」，从魔数齐了的地方起算
            for cut_len in magic_len..whole.len() {
                std::fs::write(&path, &whole[..cut_len]).unwrap();
                let mut source = ArchiveSource::open_file(&path).unwrap();
                match sniff(&mut source) {
                    Err(SniffFailure::Damaged {
                        codec: found,
                        reason,
                    }) => {
                        assert_eq!(found, codec);
                        assert!(
                            !reason.is_empty(),
                            "{tag} 截到 {cut_len} 字节：原因不能是空的"
                        );
                        saw_damaged = true;
                    }
                    Ok(format) => assert_eq!(
                        format, wrapped,
                        "{tag} 截到 {cut_len} 字节：内层看清了是 tar，不该是 {format:?}"
                    ),
                    Err(other) => panic!("{tag} 截到 {cut_len} 字节: {other:?}"),
                }
            }
            assert!(saw_damaged, "{tag}: 截在开头总有一段报损坏");
            // 很小的合法单流：解到头没出错，照旧是单流格式
            assert_eq!(
                sniff_file(&dir, &format!("tiny.{tag}"), &compress(codec, &tiny)),
                codec
            );
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 裸魔数：zip / 7z / rar / .Z / lzip / wim / cab / ar
    #[test]
    fn bare_magics() {
        let dir = temp_dir("magic");
        let plain: Vec<u8> = b"payload\n".repeat(80);

        let mut zip_file = std::fs::File::create(dir.join("a.zip")).unwrap();
        let mut zip_writer = zip::ZipWriter::new(&mut zip_file);
        zip_writer
            .start_file("a.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip_writer.write_all(&plain).unwrap();
        zip_writer.finish().unwrap();
        drop(zip_file);
        assert_eq!(
            sniff_file(&dir, "a.zip", &std::fs::read(dir.join("a.zip")).unwrap()),
            Format::Zip
        );
        assert_eq!(sniff_file(&dir, "x.bin", b"PK\x03\x04rest"), Format::Zip);

        let mut sfx = b"MZ\x90\x00 padded executable stub ----".to_vec();
        sfx.extend_from_slice(&std::fs::read(dir.join("a.zip")).unwrap());
        assert_eq!(sniff_file(&dir, "setup.exe", &sfx), Format::Zip, "SFX 兜底");

        assert_eq!(
            sniff_file(&dir, "a.7z", b"7z\xbc\xaf\x27\x1c\x00\x00"),
            Format::SevenZ
        );
        assert_eq!(
            sniff_file(&dir, "a.rar", b"Rar!\x1a\x07\x01\x00"),
            Format::Rar
        );
        assert_eq!(sniff_file(&dir, "old.rar", b"RE~^\x07\x00"), Format::Rar);
        assert_eq!(
            sniff_file(&dir, "a.Z", &[0x1f, 0x9d, 0x90, 0x00]),
            Format::Z
        );
        assert_eq!(sniff_file(&dir, "a.lz", b"LZIP\x01"), Format::Lzip);
        assert_eq!(sniff_file(&dir, "a.wim", b"MSWIM\0\0\0rest"), Format::Wim);
        // wimlib 的可管道 wim（7-Zip 不认，zpack 认）
        assert_eq!(sniff_file(&dir, "a.wim", b"WLPWM\0\0\0rest"), Format::Wim);
        assert_eq!(sniff_file(&dir, "a.cab", b"MSCFrest"), Format::Cab);
        assert_eq!(sniff_file(&dir, "a.a", b"!<arch>\nrest"), Format::Ar);

        let mut iso = vec![0u8; 32_769 + 5];
        iso[32_769..32_774].copy_from_slice(b"CD001");
        assert_eq!(sniff_file(&dir, "disc.iso", &iso), Format::Iso);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 扩展名门控的三个无魔数格式：brotli / asar / uuencode·xxencode
    /// 没有 ustar 魔数的 v7 tar：头块校验和自证（裸流与压缩壳都认）；全零块 / 乱字节不误判
    #[test]
    fn v7_tar_without_magic_is_recognized() {
        let dir = temp_dir("v7");
        let v7_tar = tarfixture::build_tar(
            &[tarfixture::file("root/a.txt", b"v7 payload")],
            tarfixture::BuildOptions {
                magic: tarfixture::NO_MAGIC,
                end_blocks: 0,
                ..tarfixture::BuildOptions::default()
            },
        );
        assert_eq!(sniff_file(&dir, "old.dat", &v7_tar), Format::Tar);
        assert_eq!(
            sniff_file(&dir, "old.dat.gz", &compress(Format::GzipSingle, &v7_tar)),
            Format::TarGz
        );
        let unrecognized_prefix = "无法识别的归档格式";
        assert!(sniff_error(&dir, "zeros.bin", &[0u8; 1024]).starts_with(unrecognized_prefix));
        let noise: Vec<u8> = (0..2048u32)
            .map(|value_idx| (value_idx.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect();
        assert!(sniff_error(&dir, "noise.bin", &noise).starts_with(unrecognized_prefix));
    }

    #[test]
    fn extension_gated_formats() {
        let dir = temp_dir("gated");
        let plain: Vec<u8> = b"brotli payload line\n".repeat(30);

        let mut brotli_member = Vec::new();
        {
            let mut encoder = brotli::CompressorWriter::new(&mut brotli_member, 4096, 5, 22);
            encoder.write_all(&plain).unwrap();
        }
        assert_eq!(sniff_file(&dir, "a.br", &brotli_member), Format::Brotli);
        // 不是 brotli 数据的 .br：试解失败，继续往下走（最终无法识别）
        assert!(sniff_error(&dir, "b.br", &plain).starts_with("无法识别的归档格式: "));

        // asar：Electron 的四个长度字段，或 Go 侧手拼的三个（JSON 从第 12 字节起）
        let json = br#"{"files":{"main.js":{"size":3,"offset":"0"}}}"#;
        let padded_json_len = (json.len() + 3) & !3;
        let mut asar = Vec::new();
        for field in [
            4u32,
            (padded_json_len + 8) as u32,
            (padded_json_len + 4) as u32,
            json.len() as u32,
        ] {
            asar.extend_from_slice(&field.to_le_bytes());
        }
        asar.extend_from_slice(json);
        asar.extend_from_slice(&[b' '; 3]);
        assert_eq!(sniff_file(&dir, "app.asar", &asar), Format::Asar);
        // 手拼的三个长度字段：头块就是字符串块本身（[JSON 长度][JSON][补齐到 4 的倍数]）
        let mut compact = Vec::new();
        for field in [4u32, (padded_json_len + 4) as u32, json.len() as u32] {
            compact.extend_from_slice(&field.to_le_bytes());
        }
        compact.extend_from_slice(json);
        compact.extend_from_slice(&[b' '; 3]);
        assert_eq!(sniff_file(&dir, "compact.asar", &compact), Format::Asar);
        assert!(sniff_error(&dir, "bad.asar", json).starts_with("无法识别的归档格式: "));

        let uu = b"begin 644 out.txt\n#0V%T\n`\nend\n";
        assert_eq!(sniff_file(&dir, "a.uue", uu), Format::Uue);
        assert_eq!(sniff_file(&dir, "a.xxe", uu), Format::Xxe);
        assert_eq!(sniff_file(&dir, "a", uu), Format::Uue, "无扩展名缺省按 uu");

        assert!(sniff_error(&dir, "blob.bin", &plain).starts_with("无法识别的归档格式: "));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 写入格式由扩展名定；基名剥离复合后缀
    #[test]
    fn write_format_and_base_name() {
        assert_eq!(detect_write_format("out.ZIP"), Format::Zip);
        assert_eq!(detect_write_format("out.unknown"), Format::Zip);
        assert_eq!(detect_write_format("out.tar"), Format::Tar);
        assert_eq!(detect_write_format("out.TGZ"), Format::TarGz);
        assert_eq!(detect_write_format("out.tar.xz"), Format::TarXz);
        assert_eq!(detect_write_format("out.tbz2"), Format::TarBz2);
        assert_eq!(detect_write_format("out.tar.zst"), Format::TarZst);
        assert_eq!(detect_write_format("out.7z"), Format::SevenZ);

        assert_eq!(archive_base_name("photos.tar.gz"), "photos");
        assert_eq!(archive_base_name("photos.TGZ"), "photos");
        assert_eq!(archive_base_name("book.tar"), "book");
        assert_eq!(archive_base_name("notes.gz"), "notes");
        assert_eq!(archive_base_name("x.Z"), "x");
        assert_eq!(archive_base_name(".zip"), ".zip", "剥完为空则保留原名");
        assert_eq!(archive_base_name("stored.cab"), "stored");
        assert_eq!(archive_base_name("x.7z"), "x");
        assert_eq!(archive_base_name("libfoo.a"), "libfoo");
        assert_eq!(archive_base_name("noext"), "noext");

        assert_eq!(Format::Uue.name(), "uuencode");
        assert_eq!(Format::Xxe.name(), "xxencode");
        assert_eq!(Format::TarGz.name(), "tar.gz");
        assert_eq!(
            Format::TarGz.tar_compression_codec(),
            Some(Format::GzipSingle)
        );
        assert_eq!(Format::Tar.tar_compression_codec(), None);
        assert!(Format::TarBz2.is_tar_family() && !Format::GzipSingle.is_tar_family());
    }
}
