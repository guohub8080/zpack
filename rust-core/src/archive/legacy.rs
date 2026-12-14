//! 遗留编码格式：.Z（UNIX compress，LZW）与 uuencode / xxencode（邮件文本编码）。
//! 都不是容器：解出为单文件。
//!
//! `.Z` 解码器按 libarchive `archive_read_support_filter_compress.c` 的公开算法移植
//! （LSB 位序、变宽 9..maxBits、块模式清除码、老 compress 在清除后插垃圾字节的历史兼容跳过、
//! KwKwK 展开）——zpack 自家代码（`core/legacy.go`），所以损坏文案原样保留。

use std::io::{self, BufRead, BufReader, Read};

use crate::contract::gostr::GoStr;

/// .Z 魔数（`1f 9d`）
const Z_MAGIC: [u8; 2] = [0x1f, 0x9d];

/// maxbits 上限（compress 最多 16 位码）
const Z_MAX_BITS_LIMIT: usize = 16;

/// 字典词条数（2^16）
const Z_DICT_ENTRIES: usize = 1 << 16;

/// 单字节词条数（0..255）
const Z_LITERAL_COUNT: usize = 256;

/// 清除码（块模式下重置字典）
const Z_CLEAR_CODE: usize = 256;

/// 块模式下首个空闲词条（256 让给清除码）
const Z_BLOCK_FIRST_FREE_ENTRY: usize = 257;

/// 初始码宽
const Z_INITIAL_CODE_BITS: usize = 9;

/// 参数字节里的块模式标志位
const Z_BLOCK_MODE_FLAG: u8 = 0x80;

/// 参数字节里 maxbits 的掩码
const Z_MAX_BITS_MASK: u8 = 0x1f;

/// 字节位数
const BITS_PER_BYTE: usize = 8;

/// xxencode 字母表（值 = 下标）
const XX_ALPHABET: &[u8; 64] = b"+-0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// xxencode 遇到字母表外的字符时的转换结果（下标 -1 截断成字节）
const XX_UNKNOWN_SYMBOL: u8 = 0xff;

/// uuencode 字母表起点（可打印字符 32 起）
const UU_ALPHABET_SHIFT: u8 = 32;

/// 6 位一组的掩码
const SIX_BIT_MASK: u8 = 0x3f;

/// uuencode 一行最多编码的字节数
const UU_MAX_LINE_BYTES: usize = 63;

/// 窥探 begin 行时最多读的行数
const UU_PEEK_LINES: usize = 32;

/// .Z（compress）流式解码器——LSB 位序、变宽 9..maxBits、块模式清除码、KwKwK 展开
pub struct ZCompressReader {
    source: BufReader<Box<dyn Read>>,
    bit_buffer: u32,
    bits_avail: u32,
    /// 已消费的原始字节数（清除码后垃圾跳过的计算依据）
    bytes_in_section: usize,
    /// 头 flags bit7：块模式（存在 256 清除码）
    use_reset_code: bool,
    end_of_stream: bool,
    /// 流结束时待报的错误（到源尾 = None）
    pending_error: Option<io::Error>,
    /// 1 << maxcode_bits
    maxcode: usize,
    /// 9..16
    maxcode_bits: usize,
    /// 达到即加宽一档
    section_end_code: usize,
    /// 当前码宽
    bits: usize,
    oldcode: isize,
    finbyte: u8,
    free_ent: usize,
    suffix: Vec<u8>,
    prefix: Vec<u16>,
    stack: Vec<u8>,
}

/// 构造 .Z 解码流（流已含 3 字节头）；头不合是 `Z 流损坏：…`
pub fn new_z_compress_reader(stream: Box<dyn Read>) -> io::Result<ZCompressReader> {
    let mut source = BufReader::new(stream);
    let mut header = [0u8; 3];
    source.read_exact(&mut header)?;
    if header[..2] != Z_MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Z 流损坏：魔数不符",
        ));
    }
    let maxcode_bits = usize::from(header[2] & Z_MAX_BITS_MASK);
    if maxcode_bits > Z_MAX_BITS_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Z 流损坏：maxBits 越界",
        ));
    }
    let use_reset_code = header[2] & Z_BLOCK_MODE_FLAG != 0;
    let mut suffix = vec![0u8; Z_DICT_ENTRIES];
    let mut prefix = vec![0u16; Z_DICT_ENTRIES];
    for literal in 0..Z_LITERAL_COUNT {
        prefix[literal] = 0;
        suffix[literal] = literal as u8;
    }
    Ok(ZCompressReader {
        source,
        bit_buffer: 0,
        bits_avail: 0,
        bytes_in_section: 0,
        use_reset_code,
        end_of_stream: false,
        pending_error: None,
        maxcode: 1 << maxcode_bits,
        maxcode_bits,
        section_end_code: (1 << Z_INITIAL_CODE_BITS) - 1,
        bits: Z_INITIAL_CODE_BITS,
        oldcode: -1,
        finbyte: 0,
        free_ent: if use_reset_code {
            Z_BLOCK_FIRST_FREE_ENTRY
        } else {
            Z_CLEAR_CODE
        },
        suffix,
        prefix,
        stack: Vec::with_capacity(65_300),
    })
}

impl Read for ZCompressReader {
    /// 栈非空先弹栈，栈空取下一码
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut total = 0;
        while total < buf.len() {
            if let Some(top) = self.stack.pop() {
                buf[total] = top;
                total += 1;
                continue;
            }
            if self.end_of_stream {
                break;
            }
            if let Err(code_err) = self.next_code() {
                self.end_of_stream = true;
                // 数据到头不是错；流中途损坏则等已解字节吐完后如实报出
                if code_err.kind() != io::ErrorKind::UnexpectedEof {
                    self.pending_error = Some(code_err);
                }
            }
        }
        if total > 0 {
            return Ok(total);
        }
        match self.pending_error.take() {
            // 数据到头不是错（Ok(0)）；流中途损坏则如实报出
            Some(stream_err) => Err(stream_err),
            None => Ok(0),
        }
    }
}

impl ZCompressReader {
    /// LSB 取 count 位；数据尽头返回 EOF
    fn get_bits(&mut self, count: usize) -> io::Result<usize> {
        while (self.bits_avail as usize) < count {
            let mut next_byte = [0u8; 1];
            self.source.read_exact(&mut next_byte)?;
            self.bit_buffer |= u32::from(next_byte[0]) << self.bits_avail;
            self.bits_avail += BITS_PER_BYTE as u32;
            self.bytes_in_section += 1;
        }
        let code = (self.bit_buffer & ((1u32 << count) - 1)) as usize;
        self.bit_buffer >>= count;
        self.bits_avail -= count as u32;
        Ok(code)
    }

    /// 处理下一码（算法同 libarchive next_code：清除码 / 垃圾跳过 / 越界校验 / KwKwK /
    /// 登记新词条 / 阶梯加宽）
    fn next_code(&mut self) -> io::Result<()> {
        loop {
            let code_bits = self.bits;
            let code = self.get_bits(code_bits)?;
            let new_code = code;

            // 清除码：老 compress 实现在每次清除后插 (bits - bytesInSection%bits)%bits 字节垃圾，
            // 且要丢弃当前字节残余位——历史兼容，必须照做
            if code == Z_CLEAR_CODE && self.use_reset_code {
                let mut skip_bytes = (self.bits - self.bytes_in_section % self.bits) % self.bits;
                self.bits_avail = 0;
                while skip_bytes > 0 {
                    self.get_bits(BITS_PER_BYTE)?;
                    skip_bytes -= 1;
                }
                self.bytes_in_section = 0;
                self.bits = Z_INITIAL_CODE_BITS;
                self.section_end_code = (1 << self.bits) - 1;
                self.free_ent = Z_BLOCK_FIRST_FREE_ENTRY;
                self.oldcode = -1;
                continue;
            }

            if code > self.free_ent || (code == self.free_ent && self.oldcode < 0) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Z 流损坏：码越界",
                ));
            }
            // 码恰为下一步将登记的词条（KwKwK）：先垫上上一词条的尾字节，再沿上一词条展开。
            // 字典已满时不再登记新词条，这个码只能是损坏（Go 版在此越界崩溃）
            let first_of_phrase = code == self.free_ent;
            if first_of_phrase && self.free_ent >= self.maxcode {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Z 流损坏：码越界",
                ));
            }
            let mut walk = if first_of_phrase {
                self.stack.push(self.finbyte);
                self.oldcode as usize
            } else {
                code
            };
            while walk >= Z_LITERAL_COUNT {
                let next_walk = usize::from(self.prefix[walk]);
                self.stack.push(self.suffix[walk]);
                walk = next_walk;
            }
            self.finbyte = walk as u8;
            self.stack.push(self.finbyte);

            // 登记新词条（字典满后停登，等清除码）
            if self.free_ent < self.maxcode && self.oldcode >= 0 {
                self.prefix[self.free_ent] = self.oldcode as u16;
                self.suffix[self.free_ent] = self.finbyte;
                self.free_ent += 1;
            }
            if self.free_ent > self.section_end_code {
                self.bits += 1;
                self.bytes_in_section = 0;
                if self.bits == self.maxcode_bits {
                    self.section_end_code = self.maxcode;
                } else {
                    self.section_end_code = (1 << self.bits) - 1;
                }
            }

            self.oldcode = new_code as isize;
            return Ok(());
        }
    }
}

/// 字母表转换：uuencode 逐字节算术（'`' 归一为 0），xxencode 查表
fn convert_symbol(symbol: u8, xx_style: bool) -> u8 {
    if xx_style {
        return XX_ALPHABET
            .iter()
            .position(|&table_symbol| table_symbol == symbol)
            .map_or(XX_UNKNOWN_SYMBOL, |table_idx| table_idx as u8);
    }
    symbol.wrapping_sub(UU_ALPHABET_SHIFT) & SIX_BIT_MASK
}

/// uuencode / xxencode 文本流解码器：begin 行取内嵌文件名，逐行解码体
pub struct UuDecodeReader {
    source: BufReader<Box<dyn Read>>,
    xx_style: bool,
    started: bool,
    done: bool,
    /// 已解码待吐的字节
    pending: Vec<u8>,
    pending_pos: usize,
    line_buffer: Vec<u8>,
    /// begin 行内嵌的目标文件名（解析后可用）
    pub filename: GoStr,
}

/// 构造；`xx_style` 选择字母表（false = uuencode，true = xxencode）
pub fn new_uu_decode_reader(stream: Box<dyn Read>, xx_style: bool) -> UuDecodeReader {
    UuDecodeReader {
        source: BufReader::new(stream),
        xx_style,
        started: false,
        done: false,
        pending: Vec::new(),
        pending_pos: 0,
        line_buffer: Vec::new(),
        filename: GoStr::default(),
    }
}

impl Read for UuDecodeReader {
    /// 消费行 → 解码组 → 吐字节
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut total = 0;
        while total < buf.len() {
            while self.pending_pos < self.pending.len() && total < buf.len() {
                buf[total] = self.pending[self.pending_pos];
                self.pending_pos += 1;
                total += 1;
            }
            if self.pending_pos >= self.pending.len() {
                self.pending.clear();
                self.pending_pos = 0;
            }
            if total == buf.len() {
                return Ok(total);
            }
            if self.done {
                break;
            }
            // 行缓冲复用（省分配）：read_until 是追加写，用前必须清空
            let mut line_buffer = std::mem::take(&mut self.line_buffer);
            line_buffer.clear();
            let line_len = self.source.read_until(b'\n', &mut line_buffer)?;
            if line_len == 0 {
                self.done = true; // 源结束（end 行可能缺省）
            } else {
                self.consume_line(trim_line_end(&line_buffer));
            }
            self.line_buffer = line_buffer;
        }
        if total > 0 { Ok(total) } else { Ok(0) }
    }
}

impl UuDecodeReader {
    /// 状态机：begin 头 → 数据行（首字符 = 本行字节数）→ end 终止
    fn consume_line(&mut self, line: &[u8]) {
        if !self.started {
            if !line.starts_with(b"begin ") {
                return; // 头前空行 / 邮件前文：跳过
            }
            let parts = split_fields(line);
            if parts.len() >= 3 {
                self.filename = GoStr::from_bytes(parts[2..].join(&b" "[..]));
            }
            self.started = true;
            return;
        }
        if line == b"end" || line.starts_with(b"end ") {
            self.done = true;
            return;
        }
        if line.is_empty() {
            return;
        }
        let count = usize::from(convert_symbol(line[0], self.xx_style));
        if count > 0 && count <= UU_MAX_LINE_BYTES && line.len() > count.div_ceil(3) * 4 {
            self.pending = self.decode_groups(&line[1..], count);
            self.pending_pos = 0;
        } else if count == 0 {
            self.done = true; // '`' / 空长度行：体结束（end 行可能缺省）
        }
    }

    /// 解码 4 字符组（MSB-first 4×6bit → 3 字节），按 count 截断
    fn decode_groups(&self, body: &[u8], count: usize) -> Vec<u8> {
        let mut decoded = Vec::with_capacity(count);
        let mut group_start = 0;
        while group_start + 4 <= body.len() && decoded.len() < count {
            let mut packed: u32 = 0;
            for (symbol_idx, symbol) in body[group_start..group_start + 4].iter().enumerate() {
                packed |=
                    u32::from(convert_symbol(*symbol, self.xx_style)) << (18 - 6 * symbol_idx);
            }
            let chunk = [
                (packed >> 16) as u8,
                ((packed >> 8) & 0xff) as u8,
                (packed & 0xff) as u8,
            ];
            let take = (count - decoded.len()).min(chunk.len());
            decoded.extend_from_slice(&chunk[..take]);
            group_start += 4;
        }
        decoded
    }
}

/// 窥探 begin 行拿内嵌文件名（只读头部几行，代价极小）；没有 begin 行返回 None
pub fn peek_uu_embedded_name(stream: &mut (impl Read + ?Sized)) -> io::Result<Option<GoStr>> {
    let mut source = BufReader::new(stream);
    let mut line_buffer = Vec::new();
    for _ in 0..UU_PEEK_LINES {
        line_buffer.clear();
        if source.read_until(b'\n', &mut line_buffer)? == 0 {
            break;
        }
        let line = trim_line_end(&line_buffer);
        if !line.starts_with(b"begin ") {
            continue;
        }
        let parts = split_fields(line);
        if parts.len() >= 3 {
            return Ok(Some(GoStr::from_bytes(parts[2..].join(&b" "[..]))));
        }
        break;
    }
    Ok(None)
}

/// 去掉行尾换行（含 CRLF 的回车）
fn trim_line_end(line: &[u8]) -> &[u8] {
    let without_newline = line.strip_suffix(b"\n").unwrap_or(line);
    let end = without_newline
        .iter()
        .rposition(|&line_byte| line_byte != b'\r')
        .map_or(0, |last_pos| last_pos + 1);
    &without_newline[..end]
}

/// `strings.Fields`：按 ASCII 空白切分，丢空段
fn split_fields(line: &[u8]) -> Vec<&[u8]> {
    line.split(|&line_byte| line_byte.is_ascii_whitespace())
        .filter(|part| !part.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    /// 把一段字节包成解码器输入（`Box<dyn Read>` 要求 `'static`）
    fn reader_input(bytes: impl Into<Vec<u8>>) -> Box<dyn Read> {
        Box::new(Cursor::new(bytes.into()))
    }

    /// `core/testdata/z/` 的真样本（libarchive compat-mac，maxBits=16）：头 9 字节与解出尺寸
    #[test]
    fn z_real_samples() {
        let compressed = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/z/sample.txt.Z"
        ))
        .unwrap();
        let mut decoder = new_z_compress_reader(reader_input(compressed)).unwrap();
        let mut decoded = Vec::new();
        decoder.read_to_end(&mut decoded).unwrap();
        assert!(
            decoded.starts_with(b"1E0A;0044"),
            "头 9 字节: {:?}",
            &decoded[..9]
        );

        let compressed_tar = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/z/compat-mac.tar.Z"
        ))
        .unwrap();
        let mut decoder = new_z_compress_reader(reader_input(compressed_tar)).unwrap();
        let mut decoded = Vec::new();
        decoder.read_to_end(&mut decoded).unwrap();
        assert_eq!(&decoded[257..262], b"ustar", "解出的 tar.Z 内层应是 tar");
    }

    /// 流头校验与损坏码的文案
    #[test]
    fn z_header_and_corruption() {
        let bad_magic = new_z_compress_reader(reader_input(b"\x1f\x9c\x90".to_vec()))
            .err()
            .unwrap();
        assert_eq!(bad_magic.to_string(), "Z 流损坏：魔数不符");

        let bad_bits = new_z_compress_reader(reader_input([0x1f, 0x9d, 0x91]))
            .err()
            .unwrap();
        assert_eq!(bad_bits.to_string(), "Z 流损坏：maxBits 越界");

        // maxBits=9、非块模式：首码 9 位全 1（511）即越界（空闲词条从 256 起）
        let mut decoder =
            new_z_compress_reader(reader_input([0x1f, 0x9d, 0x09, 0xff, 0xff])).unwrap();
        let mut decoded = Vec::new();
        let read_err = decoder.read_to_end(&mut decoded).err().unwrap();
        assert_eq!(read_err.to_string(), "Z 流损坏：码越界");

        // 截断的头：EOF
        let short = new_z_compress_reader(reader_input([0x1f, 0x9d]))
            .err()
            .unwrap();
        assert_eq!(short.kind(), io::ErrorKind::UnexpectedEof);
    }

    /// 按每行 45 字节把载荷编成文本行（行尾 CRLF）；字符取值查给定字母表
    fn encode_lines(payload: &[u8], alphabet: &[u8; 64], trailer: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        for chunk in payload.chunks(45) {
            body.push(alphabet[chunk.len()]);
            for group in chunk.chunks(3) {
                let mut packed = 0u32;
                for (byte_idx, byte) in group.iter().enumerate() {
                    packed |= u32::from(*byte) << (16 - 8 * byte_idx);
                }
                // 不足 3 字节的组按零补位编满 4 个字符，解码侧按行长截断
                for shift in [18, 12, 6, 0] {
                    body.push(alphabet[(packed >> shift) as usize & 0x3f]);
                }
            }
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(trailer);
        body
    }

    /// uuencode / xxencode：begin 行取名、体解码、CRLF、end 行与零长度行两种收尾
    #[test]
    fn uu_and_xx_round_trip() {
        let payload: Vec<u8> = (0..=255u8)
            .chain((0..200u32).map(|idx| idx as u8))
            .collect();
        let uu_alphabet: Vec<u8> = (0..64).map(|idx| idx as u8 + 32).collect();
        let uu_alphabet: &[u8; 64] = uu_alphabet.as_slice().try_into().unwrap();

        // uuencode：前文噪音 + CRLF + end 行
        let mut uu_stream = b"pre-header noise\nbegin 644 my file.bin\r\n".to_vec();
        uu_stream.extend_from_slice(&encode_lines(&payload, uu_alphabet, b"`\r\nend\r\n"));
        let mut decoder = new_uu_decode_reader(reader_input(uu_stream.clone()), false);
        let mut decoded = Vec::new();
        decoder.read_to_end(&mut decoded).unwrap();
        assert_eq!(decoded, payload);
        assert_eq!(decoder.filename.as_str(), Some("my file.bin"));

        // xxencode：LF 行尾、没有 end 行（零长度行收尾）
        let mut xx_stream = b"begin 644 out.bin\n".to_vec();
        xx_stream.extend_from_slice(&encode_lines(&payload, XX_ALPHABET, b"+\n"));
        let mut decoder = new_uu_decode_reader(reader_input(xx_stream.clone()), true);
        let mut decoded = Vec::new();
        decoder.read_to_end(&mut decoded).unwrap();
        assert_eq!(decoded, payload);
        assert_eq!(decoder.filename.as_str(), Some("out.bin"));

        let peeked = peek_uu_embedded_name(&mut xx_stream.as_slice()).unwrap();
        assert_eq!(
            peeked.map(|name| name.lossy_text()),
            Some("out.bin".to_string())
        );
        assert_eq!(
            peek_uu_embedded_name(&mut &b"no header here\n"[..]).unwrap(),
            None
        );
    }
}
