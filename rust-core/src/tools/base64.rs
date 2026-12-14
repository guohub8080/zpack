//! `zpack base64`：文本/文件/标准输入的 Base64 互转（`cli/base64.go` 的移植）。
//!
//! 解码是 Go `encoding/base64` 的逐行移植——错误文案 `illegal base64 data at input byte N`
//! 里的偏移量按 Go 的量子算法算（换行跳过、填充位置、尾部垃圾各自的报错点），
//! `crypto decrypt` 也经这里解码。

use crate::contract::args;
use crate::contract::gopath;
use crate::contract::json::Json;
use crate::contract::{Hooks, Outcome};

/// 标准字母表（RFC 4648 §4）
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// 填充字符
const PADDING: u8 = b'=';

/// `base64` 命令入口：encode / decode 两个子命令
pub fn run(command_args: &[String], hooks: &mut Hooks) -> Outcome {
    let subcommand = args::first_positional(command_args).unwrap_or_default();
    let rest_args = args::rest_after_first_positional(command_args);
    match subcommand.as_str() {
        "encode" => encode(&rest_args, hooks),
        "decode" => decode(&rest_args, hooks),
        _ => Outcome::error(
            "用法: base64 encode <文本|--file 路径> 或 base64 decode <Base64|--file 路径> [--output 路径]",
        ),
    }
}

/// 解析输入源：位置参数文本 / --file 文件 / 标准输入
fn resolve_input(rest_args: &[String], hooks: &mut Hooks) -> Result<Vec<u8>, String> {
    let mut input_path = String::new();
    let mut positional = String::new();
    let mut arg_idx = 0;
    while arg_idx < rest_args.len() {
        if rest_args[arg_idx] == "--file" {
            if arg_idx + 1 >= rest_args.len() {
                return Err("--file 缺少值".to_string());
            }
            input_path = rest_args[arg_idx + 1].clone();
            arg_idx += 1;
        } else if !rest_args[arg_idx].starts_with('-') {
            positional = rest_args[arg_idx].clone();
        }
        arg_idx += 1;
    }
    if !input_path.is_empty() {
        return gopath::read_file(&input_path)
            .map_err(|read_err| format!("无法读取文件: {read_err}"));
    }
    if !positional.is_empty() {
        return Ok(positional.into_bytes());
    }
    (hooks.read_stdin)().map_err(|read_err| format!("无法读取标准输入: {read_err}"))
}

/// 解析输出目标：--output 文件 / stdout
fn resolve_output(rest_args: &[String]) -> String {
    args::flag_value(rest_args, "--output").unwrap_or_default()
}

fn encode(rest_args: &[String], hooks: &mut Hooks) -> Outcome {
    let data = match resolve_input(rest_args, hooks) {
        Ok(data) => data,
        Err(read_err) => return Outcome::error(read_err),
    };
    let encoded = encode_standard(&data);
    let output_path = resolve_output(rest_args);
    if !output_path.is_empty() {
        if let Err(write_err) = gopath::write_file(&output_path, encoded.as_bytes(), 0o644) {
            return Outcome::error(format!("无法写入文件: {write_err}"));
        }
        return file_output_json(&output_path, encoded.len());
    }
    Outcome::text(encoded)
}

fn decode(rest_args: &[String], hooks: &mut Hooks) -> Outcome {
    let data = match resolve_input(rest_args, hooks) {
        Ok(data) => data,
        Err(read_err) => return Outcome::error(read_err),
    };
    let decoded = match decode_standard(&data) {
        Ok(decoded) => decoded,
        Err(decode_err) => return Outcome::error(format!("无效的 Base64 输入: {decode_err}")),
    };
    let output_path = resolve_output(rest_args);
    if !output_path.is_empty() {
        if let Err(write_err) = gopath::write_file(&output_path, &decoded, 0o644) {
            return Outcome::error(format!("无法写入文件: {write_err}"));
        }
        return file_output_json(&output_path, decoded.len());
    }
    // stdout：二进制安全输出，不补换行
    Outcome::raw(decoded)
}

/// `--output` 落盘时的载荷（base64 / crypto encrypt、decrypt 共用）
pub fn file_output_json(output_path: &str, size_bytes: usize) -> Outcome {
    Outcome::success_json(&Json::object(vec![
        ("output", Json::str(output_path)),
        ("size_bytes", Json::Int(size_bytes as i64)),
    ]))
}

/// 标准编码（带填充）
pub fn encode_standard(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let byte0 = chunk[0] as u32;
        let byte1 = *chunk.get(1).unwrap_or(&0) as u32;
        let byte2 = *chunk.get(2).unwrap_or(&0) as u32;
        let packed = byte0 << 16 | byte1 << 8 | byte2;
        out.push(ALPHABET[(packed >> 18 & 0x3f) as usize] as char);
        out.push(ALPHABET[(packed >> 12 & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[(packed >> 6 & 0x3f) as usize] as char);
        } else {
            out.push(PADDING as char);
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[(packed & 0x3f) as usize] as char);
        } else {
            out.push(PADDING as char);
        }
    }
    out
}

/// 解码表的一个格子：字母表字符给 6 位值，其余 None
fn decode_value(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Go `base64.StdEncoding.DecodeString`：错误文案 `illegal base64 data at input byte N`
pub fn decode_standard(source: &[u8]) -> Result<Vec<u8>, String> {
    if source.is_empty() {
        return Ok(Vec::new());
    }
    let mut destination: Vec<u8> = Vec::with_capacity(source.len() / 4 * 3 + 3);
    let mut source_idx = 0;
    while source_idx < source.len() {
        source_idx = decode_quantum(&mut destination, source, source_idx)?;
    }
    Ok(destination)
}

fn corrupt_input(position: usize) -> String {
    format!("illegal base64 data at input byte {position}")
}

/// Go `decodeQuantum`：解一组（至多 4 个有效字符）。返回下一个读取位置
fn decode_quantum(
    destination: &mut Vec<u8>,
    source: &[u8],
    mut source_idx: usize,
) -> Result<usize, String> {
    let mut decoded_buffer = [0u8; 4];
    // 参与本组的有效字符数（2 / 3 / 4）；产出字节数 = 它 - 1
    let mut decoded_len = 4;
    let mut quantum_idx = 0;
    // 填充之后若还有别的字符：记下位置，字节产出后报错
    let mut trailing_garbage: Option<usize> = None;
    while quantum_idx < 4 {
        if source.len() == source_idx {
            return if quantum_idx == 0 {
                Ok(source_idx)
            } else {
                Err(corrupt_input(source_idx - quantum_idx))
            };
        }
        let input_byte = source[source_idx];
        source_idx += 1;

        if let Some(decoded) = decode_value(input_byte) {
            decoded_buffer[quantum_idx] = decoded;
            quantum_idx += 1;
            continue;
        }
        if input_byte == b'\n' || input_byte == b'\r' {
            continue;
        }
        if input_byte != PADDING {
            return Err(corrupt_input(source_idx - 1));
        }
        // 读到填充：本组提前结束（先核对 `==` 的第二个填充）
        match quantum_idx {
            0 | 1 => return Err(corrupt_input(source_idx - 1)),
            2 => {
                // 期望 `==`，第一个 `=` 已读：跳过换行后必须还是填充
                while source_idx < source.len()
                    && (source[source_idx] == b'\n' || source[source_idx] == b'\r')
                {
                    source_idx += 1;
                }
                if source_idx == source.len() {
                    return Err(corrupt_input(source.len()));
                }
                if source[source_idx] != PADDING {
                    return Err(corrupt_input(source_idx - 1));
                }
                source_idx += 1;
            }
            _ => {}
        }
        // 填充之后跳过换行；还有别的字符 = 尾部垃圾
        while source_idx < source.len()
            && (source[source_idx] == b'\n' || source[source_idx] == b'\r')
        {
            source_idx += 1;
        }
        if source_idx < source.len() {
            trailing_garbage = Some(source_idx);
        }
        decoded_len = quantum_idx;
        break;
    }

    // 4 个 6 位拼成 3 个字节：高位在前
    let packed = u32::from(decoded_buffer[0]) << 18
        | u32::from(decoded_buffer[1]) << 12
        | u32::from(decoded_buffer[2]) << 6
        | u32::from(decoded_buffer[3]);
    let bytes = [(packed >> 16) as u8, (packed >> 8) as u8, packed as u8];
    destination.extend_from_slice(&bytes[..decoded_len - 1]);
    match trailing_garbage {
        Some(position) => Err(corrupt_input(position)),
        None => Ok(source_idx),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_padding() {
        assert_eq!(encode_standard(b""), "");
        assert_eq!(encode_standard(b"f"), "Zg==");
        assert_eq!(encode_standard(b"fo"), "Zm8=");
        assert_eq!(encode_standard(b"foo"), "Zm9v");
        assert_eq!(encode_standard(b"foob"), "Zm9vYg==");
        assert_eq!(encode_standard("中文".as_bytes()), "5Lit5paH");
        for length in 0..40 {
            let data: Vec<u8> = (0..length).map(|idx| (idx * 7) as u8).collect();
            assert_eq!(
                decode_standard(encode_standard(&data).as_bytes()).unwrap(),
                data
            );
        }
    }

    /// 错误偏移逐条对照 Go `encoding/base64` 的算法
    #[test]
    fn decode_errors_match_go() {
        assert_eq!(decode_standard(b"Zm9v\n").unwrap(), b"foo");
        assert_eq!(decode_standard(b"Zm\r\n9v\r\n").unwrap(), b"foo");
        assert_eq!(decode_standard(b"Zm9vYg==").unwrap(), b"foob");
        assert_eq!(decode_standard(b"!").unwrap_err(), corrupt_input(0));
        assert_eq!(decode_standard(b"Zm9v!").unwrap_err(), corrupt_input(4));
        assert_eq!(decode_standard(b"Zm=v").unwrap_err(), corrupt_input(2));
        assert_eq!(decode_standard(b"Zg=").unwrap_err(), corrupt_input(3));
        assert_eq!(decode_standard(b"Zg==x").unwrap_err(), corrupt_input(4));
        assert_eq!(decode_standard(b"Zg==x\n").unwrap_err(), corrupt_input(4));
        // 换行夹在两个填充之间不影响
        assert_eq!(decode_standard(b"Zg=\n=").unwrap(), b"f");
        // 填充后只跟换行：按「填充不足」报在末尾
        assert_eq!(decode_standard(b"Zg\n=").unwrap_err(), corrupt_input(4));
        // 有效字符不足两位（单字符 / 三字符无填充）：报在本组起点
        assert_eq!(decode_standard(b"Z").unwrap_err(), corrupt_input(0));
        assert_eq!(decode_standard(b"Zg").unwrap_err(), corrupt_input(0));
        assert_eq!(decode_standard(b"Zm9").unwrap_err(), corrupt_input(0));
        // 完整一组后单跟一个 `=`：填充出现在下一组的第 0 位，报在该字符上
        assert_eq!(decode_standard(b"Zm9v=").unwrap_err(), corrupt_input(4));
        assert_eq!(decode_standard(b"====").unwrap_err(), corrupt_input(0));
    }
}
