//! 单流压缩格式的解码器（gzip / bzip2 / zstd / xz / lz4 / brotli / lzip）——`core/single.go`
//! 的 `singleStreamDecoders` 的 Rust 版。同一批解码器也是 tar 压缩壳（tar.gz / tar.xz /
//! tar.bz2 / tar.zst）的解压层。
//!
//! 解码直接用成熟 crate 的读取器；容器层的报错文案不与 Go 对齐（对等线见 SPEC）。
//! 拼接流（`cat a.gz b.gz > ab.gz`）一律读到底：gzip、bzip2、zstd、xz、lz4、lzip 都是
//! 「多段拼接照常解」——比 Go 侧的 lzip（整文件读进内存、只读首个成员）覆盖更全。
//! brotli 例外：只读一段（官方 `brotli` 命令对拼接流的判定就是 corrupt input），流后多出来的
//! 字节不再检查；流本身损坏或截断会报错。

use std::io::{self, Read};

use super::format::Format;
use super::legacy::new_z_compress_reader;

/// 解码器读底层流的缓冲大小
const INPUT_BUFFER_BYTES: usize = 64 * 1024;

/// brotli 解码器的工作缓冲
const BROTLI_BUFFER_BYTES: usize = 64 * 1024;

/// lz4 帧魔数的长度（嗅探下一帧用）
const LZ4_MAGIC_BYTES: usize = 4;

/// 解码器的输出载荷类型
pub type BoxedDecoder = Box<dyn Read>;

/// `singleStreamDecoders[format]`：把一条压缩流包成解压读流。
/// 报错在源头换成中文要点（[`describe_decoder_error`]），下游拿到的是同一套文案。
/// `.Z` 的流头在构造时校验，失败文案沿用 zpack 自己的 `无法读取 Z 流: …`
pub fn open_decoder(format: Format, stream: BoxedDecoder) -> Result<BoxedDecoder, String> {
    let decoder: BoxedDecoder = match format {
        Format::GzipSingle => Box::new(flate2::read::MultiGzDecoder::new(stream)),
        Format::Bzip2 => Box::new(bzip2::read::MultiBzDecoder::new(stream)),
        Format::Zstd => {
            let decoder = zstd::stream::read::Decoder::new(io::BufReader::with_capacity(
                INPUT_BUFFER_BYTES,
                stream,
            ))
            .map_err(|zstd_err| format!("无法读取 zstd 流: {zstd_err}"))?;
            Box::new(decoder)
        }
        Format::Xz => Box::new(lzma_rust2::XzReader::new(stream, true)),
        Format::Lz4 => Box::new(Lz4MultiFrameDecoder::new(stream)),
        Format::Brotli => Box::new(brotli::Decompressor::new(stream, BROTLI_BUFFER_BYTES)),
        Format::Z => {
            let reader =
                new_z_compress_reader(stream).map_err(|z_err| format!("无法读取 Z 流: {z_err}"))?;
            Box::new(reader)
        }
        Format::Lzip => Box::new(lzma_rust2::LzipReader::new(stream)),
        _ => return Err(format!("暂不支持的单流格式: {}", format.name())),
    };
    Ok(Box::new(DescribedDecoder {
        codec: format,
        inner: decoder,
    }))
}

/// 解码器报错 → 对外文案：各 crate 的英文要点归成四类（截断 / 校验和 / 不是这个格式 / 其它损坏）。
/// 错误类别（`ErrorKind`）原样保留——下游认得出「截断」
pub fn describe_decoder_error(codec: Format, decode_err: &io::Error) -> String {
    let codec_name = codec.name();
    let detail = decode_err.to_string();
    // 关键词不分大小写：各 crate 的写法不一（WrongMagicNumber / invalid magic / Invalid checksum）
    let lower_detail = detail.to_ascii_lowercase();
    // brotli 解码器只给一句 Invalid Data：截断与损坏分不开
    if codec == Format::Brotli {
        return format!("{codec_name} 流损坏或被截断");
    }
    if decode_err.kind() == io::ErrorKind::UnexpectedEof
        || lower_detail.contains("unexpected end of")
        || lower_detail.contains("incomplete")
    {
        return format!("{codec_name} 流被截断（数据不完整）");
    }
    if lower_detail.contains("checksum") {
        return format!("{codec_name} 流校验和不符（数据损坏）");
    }
    if lower_detail.contains("footer") {
        // xz 的流尾魔数：数据读完了，结束标记对不上
        return format!("{codec_name} 流尾损坏（结束标记不符）");
    }
    if lower_detail.contains("magic")
        || lower_detail.contains("header")
        || lower_detail.contains("frame descriptor")
    {
        return format!("{codec_name} 流头无法识别（不是 {codec_name} 格式或文件已损坏）");
    }
    if codec == Format::Bzip2 {
        // bzip2 crate 把块校验失败、块头损坏并成同一句 invalid data
        return format!("{codec_name} 流损坏（数据校验失败）");
    }
    format!("{codec_name} 流损坏: {detail}")
}

/// 解码层 / tar 适配层给过的报错：文案已是中文要点。包在 `io::Error` 里往下走，
/// 各处的描述函数（[`described_failure`]）认出它就原样透出，不再当成系统错误翻一遍
#[derive(Debug)]
pub struct StreamFailure {
    pub text: String,
}

impl std::error::Error for StreamFailure {}

impl std::fmt::Display for StreamFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.text)
    }
}

/// 读流上的错误已经由解码层 / tar 适配层给过文案的，取出那段文案
pub fn described_failure(io_err: &io::Error) -> Option<String> {
    io_err
        .get_ref()
        .and_then(|inner_err| inner_err.downcast_ref::<StreamFailure>())
        .map(|failure| failure.text.clone())
}

/// 读流上的错误 → 对外文案：给过中文要点的照用，其余按系统错误文案
pub fn describe_stream_error(io_err: &io::Error) -> String {
    described_failure(io_err).unwrap_or_else(|| crate::contract::gopath::go_io_error_text(io_err))
}

/// 解码读流：crate 的报错在源头换成中文要点，单流解压与 tar 压缩壳拿到的文案一致
struct DescribedDecoder {
    codec: Format,
    inner: BoxedDecoder,
}

impl Read for DescribedDecoder {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf).map_err(|decode_err| {
            io::Error::new(
                decode_err.kind(),
                StreamFailure {
                    text: describe_decoder_error(self.codec, &decode_err),
                },
            )
        })
    }
}

/// 带一小段前缀的读流：窥探下一帧时读走的几个字节要原样还给后面的解码器
struct PrefixedReader {
    prefix: Vec<u8>,
    prefix_pos: usize,
    inner: BoxedDecoder,
}

impl Read for PrefixedReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.prefix_pos < self.prefix.len() {
            let count = (self.prefix.len() - self.prefix_pos).min(buf.len());
            buf[..count].copy_from_slice(&self.prefix[self.prefix_pos..self.prefix_pos + count]);
            self.prefix_pos += count;
            return Ok(count);
        }
        self.inner.read(buf)
    }
}

/// lz4 帧解码器（`lz4_flex`）只管一帧；一个文件里可以连续放多帧
/// （`cat a.lz4 b.lz4 > ab.lz4`），这里在一帧解完后接着解下一帧，直到源结束
struct Lz4MultiFrameDecoder {
    frame: Option<lz4_flex::frame::FrameDecoder<PrefixedReader>>,
}

impl Lz4MultiFrameDecoder {
    fn new(stream: BoxedDecoder) -> Self {
        Lz4MultiFrameDecoder {
            frame: Some(lz4_flex::frame::FrameDecoder::new(PrefixedReader {
                prefix: Vec::new(),
                prefix_pos: 0,
                inner: stream,
            })),
        }
    }
}

impl Read for Lz4MultiFrameDecoder {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            let Some(frame) = self.frame.as_mut() else {
                return Ok(0);
            };
            let count = frame.read(buf)?;
            if count > 0 {
                return Ok(count);
            }
            // 当前帧解完：窥 4 字节看后面是否还有一帧（帧解码器只读自己的帧，底层流停在帧尾）
            let mut rest = self.frame.take().expect("上面刚取到帧解码器").into_inner();
            let mut magic = [0u8; LZ4_MAGIC_BYTES];
            match rest.inner.read_exact(&mut magic) {
                Ok(()) => {
                    rest.prefix = magic.to_vec();
                    rest.prefix_pos = 0;
                    self.frame = Some(lz4_flex::frame::FrameDecoder::new(rest));
                }
                Err(read_err) if read_err.kind() == io::ErrorKind::UnexpectedEof => {
                    return Ok(0);
                }
                Err(read_err) => return Err(read_err),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    /// 把若干段载荷各压成一帧 lz4 后首尾相接
    fn compress_lz4_frames(payloads: &[&[u8]]) -> Vec<u8> {
        let mut stream = Vec::new();
        for payload in payloads {
            let mut encoder = lz4_flex::frame::FrameEncoder::new(&mut stream);
            encoder.write_all(payload).unwrap();
            encoder.finish().unwrap();
        }
        stream
    }

    /// 多帧 lz4：逐帧接续解到源结束
    #[test]
    fn lz4_concatenated_frames() {
        let first = b"first frame payload\n".repeat(50);
        let second: Vec<u8> = (0..5000u32).map(|idx| idx.wrapping_mul(31) as u8).collect();
        let stream = compress_lz4_frames(&[&first, &second]);
        let mut decoder =
            open_decoder(Format::Lz4, Box::new(std::io::Cursor::new(stream))).unwrap();
        let mut decoded = Vec::new();
        decoder.read_to_end(&mut decoded).unwrap();
        let mut expected = first.clone();
        expected.extend_from_slice(&second);
        assert_eq!(decoded, expected);
    }

    /// gzip / bzip2 / zstd / xz / lzip 的单流与拼接流
    #[test]
    fn single_streams_and_concatenation() {
        let plain: Vec<u8> = (0..40_000u32)
            .map(|idx| idx.wrapping_mul(idx + 7) as u8)
            .collect();

        let mut gzip_encoder =
            flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gzip_encoder.write_all(&plain).unwrap();
        let gzip_member = gzip_encoder.finish().unwrap();

        let mut bzip2_encoder =
            bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
        bzip2_encoder.write_all(&plain).unwrap();
        let bzip2_member = bzip2_encoder.finish().unwrap();

        let mut zstd_member = zstd::stream::write::Encoder::new(Vec::new(), 3).unwrap();
        zstd_member.write_all(&plain).unwrap();
        let zstd_member = zstd_member.finish().unwrap();

        let xz_member = {
            let mut writer =
                lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::default()).unwrap();
            writer.write_all(&plain).unwrap();
            writer.finish().unwrap()
        };

        // lzip 写入器：带 CRC32 与数据长度的成员尾，读完一帧即校验
        let lzip_member = {
            let mut writer =
                lzma_rust2::LzipWriter::new(Vec::new(), lzma_rust2::LzipOptions::default());
            writer.write_all(&plain).unwrap();
            writer.finish().unwrap()
        };

        let members = [
            (Format::GzipSingle, gzip_member),
            (Format::Bzip2, bzip2_member),
            (Format::Zstd, zstd_member),
            (Format::Xz, xz_member),
            (Format::Lzip, lzip_member),
        ];
        for (format, member) in members {
            let mut decoder =
                open_decoder(format, Box::new(std::io::Cursor::new(member.clone()))).unwrap();
            let mut decoded = Vec::new();
            decoder.read_to_end(&mut decoded).unwrap();
            assert_eq!(decoded, plain, "{format:?} 单流");

            let mut doubled = member.clone();
            doubled.extend_from_slice(&member);
            let mut decoder =
                open_decoder(format, Box::new(std::io::Cursor::new(doubled))).unwrap();
            let mut decoded = Vec::new();
            decoder.read_to_end(&mut decoded).unwrap();
            let mut expected = plain.clone();
            expected.extend_from_slice(&plain);
            assert_eq!(decoded, expected, "{format:?} 拼接流");
        }
    }

    /// 解码报错的中文要点：截断 / 校验和 / 流头不对各归各类，错误类别保留
    #[test]
    fn decoder_errors_are_described() {
        let plain: Vec<u8> = b"checksum me please\n".repeat(64);
        let mut gzip_encoder =
            flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gzip_encoder.write_all(&plain).unwrap();
        let gzip_member = gzip_encoder.finish().unwrap();

        let describe = |format: Format, bytes: Vec<u8>| {
            let mut decoder = open_decoder(format, Box::new(std::io::Cursor::new(bytes))).unwrap();
            decoder.read_to_end(&mut Vec::new()).unwrap_err()
        };

        // 数据区被砍掉一半：截断，类别也是 UnexpectedEof
        let truncated = describe(
            Format::GzipSingle,
            gzip_member[..gzip_member.len() / 2].to_vec(),
        );
        assert_eq!(truncated.kind(), io::ErrorKind::UnexpectedEof);
        assert_eq!(truncated.to_string(), "gzip 流被截断（数据不完整）");

        // 尾部校验和被改
        let mut flipped = gzip_member.clone();
        let last = flipped.len() - 1;
        flipped[last] ^= 0xff;
        assert_eq!(
            describe(Format::GzipSingle, flipped).to_string(),
            "gzip 流校验和不符（数据损坏）"
        );

        // 流头的压缩方法不是 deflate
        let mut foreign = gzip_member;
        foreign[2] = 9;
        assert_eq!(
            describe(Format::GzipSingle, foreign).to_string(),
            "gzip 流头无法识别（不是 gzip 格式或文件已损坏）"
        );

        // 其余 crate 的英文短句按关键词归类：拿它们实际报的句子当样本
        let sample = |codec: Format, error_kind: io::ErrorKind, message: &str| {
            describe_decoder_error(codec, &io::Error::new(error_kind, message))
        };
        assert_eq!(
            sample(
                Format::Xz,
                io::ErrorKind::InvalidData,
                "invalid XZ footer magic bytes"
            ),
            "xz 流尾损坏（结束标记不符）"
        );
        assert_eq!(
            sample(
                Format::Xz,
                io::ErrorKind::InvalidData,
                "invalid block checksum"
            ),
            "xz 流校验和不符（数据损坏）"
        );
        assert_eq!(
            sample(Format::Lz4, io::ErrorKind::InvalidData, "WrongMagicNumber"),
            "lz4 流头无法识别（不是 lz4 格式或文件已损坏）"
        );
        assert_eq!(
            sample(Format::Bzip2, io::ErrorKind::Other, "bzip2: invalid data"),
            "bzip2 流损坏（数据校验失败）"
        );
        assert_eq!(
            sample(
                Format::Zstd,
                io::ErrorKind::Other,
                "Restored data doesn't match checksum"
            ),
            "zstd 流校验和不符（数据损坏）"
        );
        assert_eq!(
            sample(Format::Brotli, io::ErrorKind::InvalidData, "Invalid Data"),
            "brotli 流损坏或被截断"
        );
        assert_eq!(
            sample(
                Format::Lzip,
                io::ErrorKind::UnexpectedEof,
                "failed to fill whole buffer"
            ),
            "lzip 流被截断（数据不完整）"
        );
    }

    /// 引擎错误的缺省描述：解码层的中文要点不被系统 EOF 文案盖掉；普通 EOF 照旧
    #[test]
    fn engine_error_keeps_described_failure() {
        let truncated = io::Error::new(
            io::ErrorKind::UnexpectedEof,
            StreamFailure {
                text: "gzip 流被截断（数据不完整）".to_string(),
            },
        );
        assert_eq!(
            crate::archive::EngineError::from_io(&truncated).to_string(),
            "gzip 流被截断（数据不完整）"
        );
        assert_eq!(
            crate::archive::EngineError::from_io(&io::Error::from(io::ErrorKind::UnexpectedEof))
                .to_string(),
            "unexpected EOF"
        );
    }

    /// brotli 只读一段：流后多出的字节不再检查；流损坏或截断报错
    #[test]
    fn brotli_single_stream() {
        let plain: Vec<u8> = b"brotli payload line\n".repeat(200);
        let mut member = Vec::new();
        {
            let mut encoder = brotli::CompressorWriter::new(&mut member, 4096, 5, 22);
            encoder.write_all(&plain).unwrap();
        }

        let mut decoder = open_decoder(
            Format::Brotli,
            Box::new(std::io::Cursor::new(member.clone())),
        )
        .unwrap();
        let mut decoded = Vec::new();
        decoder.read_to_end(&mut decoded).unwrap();
        assert_eq!(decoded, plain);

        let mut doubled = member.clone();
        doubled.extend_from_slice(&member);
        let mut decoder =
            open_decoder(Format::Brotli, Box::new(std::io::Cursor::new(doubled))).unwrap();
        let mut decoded = Vec::new();
        decoder.read_to_end(&mut decoded).unwrap();
        assert_eq!(decoded, plain, "拼接的 brotli 只解第一段");

        let mut truncated = member.clone();
        truncated.truncate(truncated.len() / 2);
        let mut decoder =
            open_decoder(Format::Brotli, Box::new(std::io::Cursor::new(truncated))).unwrap();
        let mut decoded = Vec::new();
        assert!(decoder.read_to_end(&mut decoded).is_err(), "截断的流应报错");

        let mut corrupt = member.clone();
        let middle = corrupt.len() / 2;
        corrupt[middle] ^= 0xff;
        let mut decoder =
            open_decoder(Format::Brotli, Box::new(std::io::Cursor::new(corrupt))).unwrap();
        let mut decoded = Vec::new();
        assert!(decoder.read_to_end(&mut decoded).is_err(), "损坏的流应报错");
    }
}
