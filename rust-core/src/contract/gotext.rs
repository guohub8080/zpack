//! Go 标准库的几段文本小件：`strconv.Quote` / `QuoteRune`、`utf8.DecodeRune`、`unicode.IsPrint`。
//! 报错文案里引用用户输入（未知命令名、非法字符）时的写法必须与 Go CLI 一致。

/// Go `utf8.DecodeRune` 的严格版：合法 rune 返回 (字符, 字节数)；非法返回 None
pub fn decode_rune(bytes: &[u8]) -> Option<(char, usize)> {
    let lead = *bytes.first()?;
    let width = match lead {
        0x00..=0x7f => 1,
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return None,
    };
    if bytes.len() < width {
        return None;
    }
    std::str::from_utf8(&bytes[..width])
        .ok()
        .and_then(|text| text.chars().next())
        .map(|character| (character, width))
}

/// 当前位置起一个 rune 的 UTF-8 字节数（非法字节按 1 计——Go 对 RuneError 的宽度约定）
pub fn rune_width_at(bytes: &[u8]) -> usize {
    decode_rune(bytes).map_or(1, |(_, width)| width)
}

/// `strconv.Quote`：双引号包裹；非法字节 `\x..`，不可打印 rune 按短写或 `\u` / `\U` 转义
pub fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for character in text.chars() {
        push_escaped_rune(&mut out, character, '"');
    }
    out.push('"');
    out
}

/// `strconv.Quote` 的字节版（输入可能含非法 UTF-8）
pub fn quote_bytes(bytes: &[u8]) -> String {
    let mut out = String::from("\"");
    let mut offset = 0;
    while offset < bytes.len() {
        match decode_rune(&bytes[offset..]) {
            Some((character, width)) => {
                push_escaped_rune(&mut out, character, '"');
                offset += width;
            }
            None => {
                out.push_str(&format!("\\x{:02x}", bytes[offset]));
                offset += 1;
            }
        }
    }
    out.push('"');
    out
}

/// `strconv.QuoteRune`：单引号包裹的一个 rune
pub fn quote_rune(character: char) -> String {
    let mut out = String::from("'");
    push_escaped_rune(&mut out, character, '\'');
    out.push('\'');
    out
}

/// `strconv.appendEscapedRune`：引号与反斜杠反转义，具名控制符用短写，其余不可打印用 `\x` / `\u` / `\U`
pub fn push_escaped_rune(out: &mut String, character: char, quote: char) {
    if character == quote || character == '\\' {
        out.push('\\');
        out.push(character);
        return;
    }
    match character {
        '\u{07}' => out.push_str("\\a"),
        '\u{08}' => out.push_str("\\b"),
        '\u{0c}' => out.push_str("\\f"),
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        '\t' => out.push_str("\\t"),
        '\u{0b}' => out.push_str("\\v"),
        control if (control as u32) < 0x20 || control == '\u{7f}' => {
            out.push_str(&format!("\\x{:02x}", control as u32));
        }
        printable if is_print(printable) => out.push(printable),
        unicode if (unicode as u32) < 0x10000 => {
            out.push_str(&format!("\\u{:04x}", unicode as u32));
        }
        unicode => {
            out.push_str(&format!("\\U{:08x}", unicode as u32));
        }
    }
}

/// Go `unicode.IsPrint`：ASCII 空格，以及字母（L）、符号记号（M）、数字（N）、标点（P）、
/// 符号（S）五类。其余（控制、格式、空白、私用、代理项、未分配）都算不可打印——
/// `strconv.Quote` 据此决定一个字符是原样输出还是转义
pub fn is_print(character: char) -> bool {
    use unicode_general_category::GeneralCategory as Category;
    if character == '\u{20}' {
        return true;
    }
    matches!(
        unicode_general_category::get_general_category(character),
        Category::UppercaseLetter
            | Category::LowercaseLetter
            | Category::TitlecaseLetter
            | Category::ModifierLetter
            | Category::OtherLetter
            | Category::NonspacingMark
            | Category::SpacingMark
            | Category::EnclosingMark
            | Category::DecimalNumber
            | Category::LetterNumber
            | Category::OtherNumber
            | Category::ConnectorPunctuation
            | Category::DashPunctuation
            | Category::OpenPunctuation
            | Category::ClosePunctuation
            | Category::InitialPunctuation
            | Category::FinalPunctuation
            | Category::OtherPunctuation
            | Category::MathSymbol
            | Category::CurrencySymbol
            | Category::ModifierSymbol
            | Category::OtherSymbol
    )
}

/// Go `strings.TrimSpace` 的字节版：按 Unicode 空白去掉首尾（非法字节按 1 字节、不算空白）
pub fn trim_space(bytes: &[u8]) -> &[u8] {
    let mut start = 0;
    while start < bytes.len() {
        let byte = bytes[start];
        if byte < 0x80 {
            if !is_ascii_space(byte) {
                break;
            }
            start += 1;
            continue;
        }
        match decode_rune(&bytes[start..]) {
            Some((character, width)) if character.is_whitespace() => start += width,
            _ => break,
        }
    }
    let mut end = bytes.len();
    while end > start {
        let byte = bytes[end - 1];
        if byte < 0x80 {
            if !is_ascii_space(byte) {
                break;
            }
            end -= 1;
            continue;
        }
        match decode_last_rune(&bytes[start..end]) {
            Some((character, width)) if character.is_whitespace() => end -= width,
            _ => break,
        }
    }
    &bytes[start..end]
}

/// ASCII 空白集合（Go `asciiSpace`：制表、换行、纵制、换页、回车、空格）
fn is_ascii_space(byte: u8) -> bool {
    matches!(byte, b'\t' | b'\n' | 0x0b | 0x0c | b'\r' | b' ')
}

/// Go `utf8.DecodeLastRune`：从尾部起解出一个 rune；不完整的多字节序列按非法处理
fn decode_last_rune(bytes: &[u8]) -> Option<(char, usize)> {
    let end = bytes.len();
    if end == 0 {
        return None;
    }
    let last_index = end - 1;
    if bytes[last_index] < 0x80 {
        return Some((bytes[last_index] as char, 1));
    }
    let lower_limit = end.saturating_sub(4) as isize;
    let mut cursor = last_index as isize - 1;
    while cursor >= lower_limit {
        if bytes[cursor as usize] & 0xc0 != 0x80 {
            break;
        }
        cursor -= 1;
    }
    if cursor < lower_limit {
        cursor = last_index as isize;
    }
    let start_index = cursor as usize;
    match decode_rune(&bytes[start_index..]) {
        Some((character, width)) if start_index + width == end => Some((character, width)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_matches_strconv() {
        assert_eq!(quote("compress"), "\"compress\"");
        assert_eq!(quote("a\"b\\c\n\t\u{1}"), "\"a\\\"b\\\\c\\n\\t\\x01\"");
        assert_eq!(quote("<>&中"), "\"<>&中\"");
        assert_eq!(
            quote("\u{7f}\u{a0}\u{ad}\u{2028}"),
            "\"\\x7f\\u00a0\\u00ad\\u2028\""
        );
        // 未分配 / 私用 / 格式字符不可打印；U+3007（数字）可打印
        assert_eq!(
            quote("\u{ffff}\u{e000}\u{200b}"),
            "\"\\uffff\\ue000\\u200b\""
        );
        assert_eq!(quote("á中😀\u{3007}"), "\"á中😀\u{3007}\"");
        assert_eq!(quote_rune('x'), "'x'");
        assert_eq!(quote_rune('\''), "'\\''");
        assert_eq!(quote_rune('\n'), "'\\n'");
        assert_eq!(quote_bytes(b"ab\xff"), "\"ab\\xff\"");
        assert_eq!(rune_width_at(b"\xe4\xb8"), 1);
        assert_eq!(rune_width_at("中".as_bytes()), 3);
        assert_eq!(trim_space(b" \t\n{\"a\":1}\r\n "), b"{\"a\":1}");
        assert_eq!(trim_space("\u{3000}中\u{a0}".as_bytes()), "中".as_bytes());
        assert_eq!(trim_space(b"\xff x "), b"\xff x");
        assert_eq!(trim_space(b"  x \xe4\xb8"), b"x \xe4\xb8");
        assert_eq!(trim_space(b""), b"");
    }
}
