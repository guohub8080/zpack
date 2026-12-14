//! GBK → UTF-8 解码：Go `x/text` 的 `simplifiedchinese.GBK` 解码器的移植。
//!
//! 归档里不带 UTF-8 标志位、且不是合法 UTF-8 的文件名按它尽力修复——中文 Windows 的系统
//! 压缩工具产出的归档名字就是 GBK 字节。解码器对非法字节一律换成 U+FFFD、不报错
//! （非 GBK 也非 UTF-8 的名字只能尽力，属启发式的已知局限）。
//!
//! 不用 `encoding_rs`：它采用 WHATWG 的 index-gbk，与 x/text 有 294 处映射不同
//! （`gen_gbk_table.py` 的说明）。表在 [`super::gbk_table`]，逐字节的实测样本在单测里。

use super::gbk_table::GBK_DECODE;

/// 每个 GBK 首字节下的尾字节映射数（0x40–0x7E 与 0x80–0xFE，共 190 个）
const TRAIL_SPAN: usize = 190;

/// 解不出来的码位的替换字符
const REPLACEMENT: char = '\u{fffd}';

/// 整段字节按 GBK 解码（相当于 Go 的 `GBK.NewDecoder().String(bytes)`）
pub fn decode_gbk(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len());
    let mut idx = 0;
    while idx < input.len() {
        let lead = input[idx];
        match lead {
            // ASCII 原样
            0x00..=0x7f => {
                out.push(lead as char);
                idx += 1;
            }
            // 微软 CP936 把 0x80 扩展成欧元符号（WHATWG 规范同样把 GBK 当 CP936）
            0x80 => {
                out.push('\u{20ac}');
                idx += 1;
            }
            // 0xFF 非法
            0xff => {
                out.push(REPLACEMENT);
                idx += 1;
            }
            // 0x81..=0xFE：两字节码
            _ => {
                let Some(&trail_raw) = input.get(idx + 1) else {
                    // 流尾只剩首字节
                    out.push(REPLACEMENT);
                    idx += 1;
                    continue;
                };
                // 尾字节非法：只吞掉首字节，尾字节留到下一轮当首字节处理
                let trail_index = match trail_raw {
                    0x40..=0x7e => trail_raw as usize - 0x40,
                    0x80..=0xfe => trail_raw as usize - 0x41,
                    _ => {
                        out.push(REPLACEMENT);
                        idx += 1;
                        continue;
                    }
                };
                let table_idx = (lead as usize - 0x81) * TRAIL_SPAN + trail_index;
                // 表值 0 = 非法码位（不是 U+0000——GBK 没有映射到 NUL 的码）
                let mapped = GBK_DECODE.get(table_idx).copied().unwrap_or(0);
                if mapped == 0 {
                    out.push(REPLACEMENT);
                } else {
                    out.push(char::from_u32(u32::from(mapped)).unwrap_or(REPLACEMENT));
                }
                idx += 2;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 门禁夹具同款：GBK 字节的「中文 文件.txt」
    #[test]
    fn decodes_common_names() {
        assert_eq!(decode_gbk(&[0xd6, 0xd0, 0xce, 0xc4]), "中文");
        assert_eq!(decode_gbk(b"ascii\x80"), "ascii\u{20ac}");
        assert_eq!(decode_gbk(&[0xff, 0x81]), "\u{fffd}\u{fffd}");
        // 合法尾字节但码位未定义：U+FFFD，而不是表值 0 对应的 NUL
        assert_eq!(decode_gbk(&[0x00, 0xa1, 0x41]), "\0\u{fffd}");
    }

    /// 与 Go x/text 解码器的实测样本逐条一致（含与 encoding_rs 不同的全部取样行）
    #[test]
    fn matches_go_x_text_samples() {
        let sample_path = format!(
            "{}/tests/golden/gbk/gbk-samples.txt",
            env!("CARGO_MANIFEST_DIR")
        );
        let samples = std::fs::read_to_string(&sample_path).expect("GBK 样本文件必在仓库里");
        let mut checked = 0;
        for line in samples
            .lines()
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
        {
            let (input_hex, want_hex) = line.split_once(' ').expect("样本行两列");
            let input = parse_hex(input_hex);
            let want = parse_hex(want_hex);
            assert_eq!(
                decode_gbk(&input).as_bytes(),
                want,
                "输入 {input_hex} 的解码结果与 Go 不符"
            );
            checked += 1;
        }
        assert!(checked > 3000, "样本数异常：{checked}");
    }

    fn parse_hex(text: &str) -> Vec<u8> {
        text.as_bytes()
            .chunks(2)
            .map(|pair| {
                u8::from_str_radix(std::str::from_utf8(pair).expect("十六进制"), 16)
                    .expect("十六进制")
            })
            .collect()
    }
}
