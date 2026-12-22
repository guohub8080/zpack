//! 引擎的输出 → 一条命令的结果。
//!
//! 壳只认输出契约：stdout 是一个 JSON 信封（`{"is_success":…,"data":…}` /
//! `{"is_success":false,"error_info":…}`），或者是纯文本 / 二进制。
//!
//! `data` 是从信封里原样切出来的那一段 JSON 文本，不解析再重编——键序、数字写法与引擎的 stdout
//! 逐字节一致（页面要用哪几个字段，自己按需再读）。信封里已经有 `data` / `error_info` 时不再带
//! `stdout`（同一份内容不给两遍）。

/// 进程被信号结束（或状态读不到）时的退出码
pub const SIGNALLED_EXIT: i32 = -1;

/// Base64 的标准字母表（RFC 4648 §4）
const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// 进程怎么结束的：正常退出有退出码，被信号结束有信号编号（两者取其一）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Exit {
    pub code: Option<i32>,
    pub signal: Option<i32>,
}

impl Exit {
    /// 信封里的退出码：被信号结束的记 -1
    pub fn value(self) -> i32 {
        self.code.unwrap_or(SIGNALLED_EXIT)
    }
}

/// 一条命令的结果：[`Done`](super::Event::Done) 的载荷，也是 [`Task::wait`](super::Task::wait)
/// 的返回值。没有的字段是 None
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Reply {
    /// 退出码；被信号结束的记 -1
    pub exit_code: i32,
    /// 信封里的 `data`：原样切出来的 JSON 文本。没有信封、或信封里没有 data 时为 None
    pub data: Option<String>,
    /// 信封里的 `error_info`；信封之外的失败取 stderr 的第一行
    pub error_info: Option<String>,
    /// stdout 不是信封时的纯文本
    pub stdout: Option<String>,
    /// stdout 不是信封、也不是 UTF-8 时的 Base64
    pub stdout_base64: Option<String>,
    /// 取消标记在进程退出的那一刻是否已经立了
    pub cancelled: bool,
}

impl Reply {
    /// 成功：退出码 0（契约里退出码与信封的 `is_success` 同进退）
    pub fn is_ok(&self) -> bool {
        self.exit_code == 0
    }

    /// 信封 `data` 里的一个字符串字段（页面的摘要从这里读）。没有 data、它不是对象、
    /// 没有这个字段、或者字段不是字符串时为 None
    pub fn data_str(&self, name: &str) -> Option<String> {
        self.data_value()?.get(name)?.as_str().map(str::to_owned)
    }

    /// 信封 `data` 里的一个整数字段；其余同 [`Self::data_str`]
    pub fn data_u64(&self, name: &str) -> Option<u64> {
        self.data_value()?.get(name)?.as_u64()
    }

    /// 信封 `data` 解析成的 JSON 值；没有 data 或它不是合法 JSON 时为 None
    pub fn data_value(&self) -> Option<serde_json::Value> {
        serde_json::from_str(self.data.as_deref()?).ok()
    }
}

/// 由引擎的原始输出拼出结果。`stdout` 是它 stdout 的全部字节，`first_stderr_line` 是它
/// stderr 的第一行正文（信封之外的失败原因从这里取）
pub fn build(exit: Exit, stdout: &[u8], first_stderr_line: Option<&str>, cancelled: bool) -> Reply {
    let mut reply = Reply {
        exit_code: exit.value(),
        data: None,
        error_info: None,
        stdout: None,
        stdout_base64: None,
        cancelled,
    };
    match envelope(stdout) {
        Some(envelope) => {
            reply.data = envelope.data;
            reply.error_info = envelope.error_info;
        }
        None => match std::str::from_utf8(stdout) {
            Ok(text) if !text.is_empty() => reply.stdout = Some(text.to_owned()),
            Err(_) if !stdout.is_empty() => {
                reply.stdout_base64 = Some(base64(stdout));
            }
            _ => {}
        },
    }
    // 信封之外（或信封不完整）的失败：原因取 stderr 的第一行；引擎一句话都没留时说清楚它是怎么退的
    if reply.error_info.is_none() && reply.data.is_none() && exit.value() != 0 {
        reply.error_info = Some(failure_text(exit, first_stderr_line));
    }
    reply
}

/// 信封里的两段
struct Envelope {
    data: Option<String>,
    error_info: Option<String>,
}

/// 没有信封的失败：原因取 stderr 的第一行；引擎一句话都没留时说清楚它是怎么退的
fn failure_text(exit: Exit, first_stderr_line: Option<&str>) -> String {
    if let Some(line) = first_stderr_line {
        return line.to_owned();
    }
    match (exit.code, exit.signal) {
        (_, Some(signal)) => format!("引擎被信号 {signal} 结束，没有任何输出"),
        (Some(code), None) => format!("引擎以退出码 {code} 结束，没有任何输出"),
        (None, None) => "引擎异常结束，没有任何输出".to_owned(),
    }
}

/// 信封里的 `data` / `error_info`；stdout 不是信封（或是被截断的信封）时返回 None
fn envelope(stdout: &[u8]) -> Option<Envelope> {
    let text = std::str::from_utf8(stdout).ok()?;
    match member(text, "is_success")? {
        "true" => {}
        "false" => {}
        _ => return None,
    }
    let data = member(text, "data");
    let error_info = member(text, "error_info").and_then(unquote);
    // 成功必须有 data，失败必须有 data（判定类）或 error_info；缺了说明信封不完整，当普通输出原样带回
    let has_data = data.is_some_and(|span| span != "null");
    if !has_data && error_info.is_none() {
        return None;
    }
    Some(Envelope {
        data: data.filter(|span| *span != "null").map(str::to_owned),
        error_info,
    })
}

/// 顶层对象里名为 `name` 的成员的值的原文。读到结构不完整的地方（输出被截断）返回 None
fn member<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let bytes = text.as_bytes();
    let mut position = skip_space(bytes, 0);
    position = expect(bytes, position, b'{')?;
    loop {
        position = skip_space(bytes, position);
        match bytes.get(position) {
            None | Some(b'}') => return None,
            Some(b',') => {
                position += 1;
                continue;
            }
            Some(b'"') => {}
            _ => return None,
        }
        let (key, next) = read_string(text, position)?;
        position = expect(bytes, skip_space(bytes, next), b':')?;
        position = skip_space(bytes, position);
        let value_end = skip_value(bytes, position)?;
        if key == name {
            return Some(&text[position..value_end]);
        }
        position = value_end;
    }
}

fn skip_space(bytes: &[u8], mut position: usize) -> usize {
    while bytes.get(position).is_some_and(u8::is_ascii_whitespace) {
        position += 1;
    }
    position
}

fn expect(bytes: &[u8], position: usize, byte: u8) -> Option<usize> {
    (bytes.get(position) == Some(&byte)).then_some(position + 1)
}

/// 从 `position` 处的引号读到这一段字符串的末尾，返回内容与末尾之后的位置
fn read_string(text: &str, position: usize) -> Option<(String, usize)> {
    let end = string_end(text.as_bytes(), position)?;
    Some((unquote(&text[position..end])?, end))
}

/// 字符串末尾之后的位置（字面量里的转义不算结束）
fn string_end(bytes: &[u8], position: usize) -> Option<usize> {
    expect(bytes, position, b'"')?;
    let mut cursor = position + 1;
    loop {
        match bytes.get(cursor) {
            None => return None,
            Some(b'\\') => cursor += 2,
            Some(b'"') => return Some(cursor + 1),
            Some(_) => cursor += 1,
        }
    }
}

/// 从 `position` 处读过一个完整的值，返回它末尾之后的位置；对象与括号不闭合返回 None
fn skip_value(bytes: &[u8], position: usize) -> Option<usize> {
    match bytes.get(position)? {
        b'"' => string_end(bytes, position),
        b'{' | b'[' => {
            let mut depth = 0usize;
            let mut cursor = position;
            loop {
                match bytes.get(cursor)? {
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(cursor + 1);
                        }
                    }
                    b'"' => cursor = string_end(bytes, cursor)? - 1,
                    _ => {}
                }
                cursor += 1;
            }
        }
        _ => {
            let mut end = position;
            while bytes.get(end).is_some_and(|byte| {
                !matches!(byte, b',' | b'}' | b']') && !byte.is_ascii_whitespace()
            }) {
                end += 1;
            }
            (end > position).then_some(end)
        }
    }
}

/// JSON 字符串（带引号的那一段）→ 它的内容。引号里的转义按 JSON 规则还原
fn unquote(text: &str) -> Option<String> {
    let body = text.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::with_capacity(body.len());
    let mut characters = body.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            if character == '"' {
                return None;
            }
            out.push(character);
            continue;
        }
        match characters.next()? {
            '"' => out.push('"'),
            '\\' => out.push('\\'),
            '/' => out.push('/'),
            'b' => out.push('\u{08}'),
            'f' => out.push('\u{0c}'),
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            'u' => out.push(unicode_escape(&mut characters)?),
            _ => return None,
        }
    }
    Some(out)
}

/// `\uXXXX` 的四个十六进制位；高代理项后面跟的 `\uXXXX` 是低代理项，两个合成一个字符
fn unicode_escape(characters: &mut std::str::Chars<'_>) -> Option<char> {
    let code = hex4(characters)?;
    let first = u16::try_from(code).ok()?;
    if (0xd800..0xdc00).contains(&first) {
        let mut lookahead = characters.clone();
        if lookahead.next() == Some('\\') && lookahead.next() == Some('u') {
            let low = u16::try_from(hex4(&mut lookahead)?).ok()?;
            if (0xdc00..0xe000).contains(&low) {
                *characters = lookahead;
                return char::from_u32(
                    0x10000 + ((first as u32 - 0xd800) << 10) + (low as u32 - 0xdc00),
                );
            }
        }
        return Some('\u{fffd}');
    }
    char::from_u32(code).or(Some('\u{fffd}'))
}

/// 接下来四个字符是十六进制位，读成一个数
fn hex4(characters: &mut std::str::Chars<'_>) -> Option<u32> {
    let mut value = 0u32;
    for _ in 0..4 {
        value = value * 16 + characters.next()?.to_digit(16)?;
    }
    Some(value)
}

/// 字节 → Base64（带填充）
fn base64(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let packed = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        // 一字节 8 位、两字节 16 位：凑得出的六位组数分别是 2、3、4，其余补等号
        let groups = (chunk.len() * 8).div_ceil(6);
        for (group, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            if group < groups {
                let index = (packed >> shift) & 0x3f;
                out.push(BASE64_ALPHABET[usize::try_from(index).expect("六位")] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXIT_OK: Exit = Exit {
        code: Some(0),
        signal: None,
    };
    const EXIT_FAIL: Exit = Exit {
        code: Some(1),
        signal: None,
    };

    /// 一条只有退出码与取消标记的结果
    fn bare(exit_code: i32, cancelled: bool) -> Reply {
        Reply {
            exit_code,
            data: None,
            error_info: None,
            stdout: None,
            stdout_base64: None,
            cancelled,
        }
    }

    /// 成功信封：data 原样带出（键序、数字写法、中文都不动），不再带 stdout
    #[test]
    fn success_envelope_carries_data_verbatim() {
        let stdout = r#"{"is_success":true,"data":{"archive":"/tmp/中 文.zip","file_count":3,"size_bytes":9007199254740993,"ratio":0.5,"nested":[1,{"z":1,"a":2}]}}"#.as_bytes();
        let mut expected = bare(0, false);
        expected.data = Some(
            r#"{"archive":"/tmp/中 文.zip","file_count":3,"size_bytes":9007199254740993,"ratio":0.5,"nested":[1,{"z":1,"a":2}]}"#
                .to_owned(),
        );
        assert_eq!(
            build(EXIT_OK, stdout, Some("zpack compress 开始执行"), false),
            expected
        );
        assert!(expected.is_ok());
    }

    /// 失败信封：error_info 解码转义；判定类失败（is_success 为否、带 data）两样都带
    #[test]
    fn failure_envelope_gives_error_info() {
        let stdout = "{\"is_success\":false,\"error_info\":\"路径不存在：/a\\\"b\\\\c\\n第二行\"}"
            .as_bytes();
        let mut expected = bare(1, false);
        expected.error_info = Some("路径不存在：/a\"b\\c\n第二行".to_owned());
        assert_eq!(build(EXIT_FAIL, stdout, None, false), expected);

        let verdict =
            br#"{"is_success":false,"data":{"is_match":false,"hash":"ab","expected":"cd"}}"#;
        let mut expected = bare(1, false);
        expected.data = Some(r#"{"is_match":false,"hash":"ab","expected":"cd"}"#.to_owned());
        assert_eq!(build(EXIT_FAIL, verdict, None, false), expected);
    }

    /// 纯文本与二进制输出：没有信封时 stdout 原样带回；不是 UTF-8 的改用 Base64
    #[test]
    fn plain_and_binary_outputs() {
        let mut expected = bare(0, false);
        expected.stdout = Some("pw-one\npw-two\n".to_owned());
        assert_eq!(
            build(EXIT_OK, "pw-one\npw-two\n".as_bytes(), None, false),
            expected
        );

        // 长得像 JSON、但不是信封的对象：照样当文本
        let object = br#"{"is_match":true}"#;
        let reply = build(EXIT_OK, object, None, false);
        assert_eq!(reply.stdout.as_deref(), Some(r#"{"is_match":true}"#));

        let mut expected = bare(0, false);
        expected.stdout_base64 = Some("/wBoZWxsbw==".to_owned());
        assert_eq!(build(EXIT_OK, b"\xff\x00hello", None, false), expected);

        // 什么都没输出（json ok 成功）
        assert_eq!(build(EXIT_OK, b"", None, false), bare(0, false));
    }

    /// 信封之外的失败：原因取 stderr 的第一行；一句都没留时说清楚是退出码还是信号
    #[test]
    fn plain_failure_quotes_stderr() {
        let mut expected = bare(1, false);
        expected.error_info = Some("Error: unknown command \"foo\" for \"zpack\"".to_owned());
        assert_eq!(
            build(
                EXIT_FAIL,
                b"",
                Some("Error: unknown command \"foo\" for \"zpack\""),
                false
            ),
            expected
        );

        let mut expected = bare(101, false);
        expected.error_info = Some("引擎以退出码 101 结束，没有任何输出".to_owned());
        assert_eq!(
            build(
                Exit {
                    code: Some(101),
                    signal: None
                },
                b"",
                None,
                false
            ),
            expected
        );

        let signalled = Exit {
            code: None,
            signal: Some(11),
        };
        let mut expected = bare(SIGNALLED_EXIT, true);
        expected.error_info = Some("引擎被信号 11 结束，没有任何输出".to_owned());
        assert_eq!(build(signalled, b"", None, true), expected);
        assert_eq!(
            Exit {
                code: None,
                signal: None
            }
            .value(),
            SIGNALLED_EXIT
        );
    }

    /// 被截断的、缺成员的信封不当信封吞掉：退回原样带回
    #[test]
    fn broken_envelopes_fall_back_to_plain() {
        let truncated = br#"{"is_success":true,"data":{"a":1"#;
        let reply = build(EXIT_OK, truncated, None, false);
        assert_eq!(
            reply.stdout.as_deref(),
            Some(r#"{"is_success":true,"data":{"a":1"#)
        );
        let dataless = br#"{"is_success":true}"#;
        assert!(build(EXIT_OK, dataless, None, false).stdout.is_some());
        // 失败却没有 error_info：信封不完整，原样带回，原因退到 stderr
        let reasonless = br#"{"is_success":false,"data":null}"#;
        let reply = build(EXIT_FAIL, reasonless, Some("引擎没说原因"), false);
        assert_eq!(
            reply.stdout.as_deref(),
            Some(r#"{"is_success":false,"data":null}"#)
        );
        assert_eq!(reply.error_info.as_deref(), Some("引擎没说原因"));
    }

    /// Base64：RFC 4648 的几组向量与任意长度
    #[test]
    fn base64_vectors() {
        for (data, expected) in [
            (&b""[..], ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"foob", "Zm9vYg=="),
            (b"fooba", "Zm9vYmE="),
            (b"foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(data), expected, "{data:?}");
        }
    }

    /// 成员定位：值里的逗号与括号（嵌套、字符串里的）不干扰；空白随意；缺的成员返回 None
    #[test]
    fn member_finds_top_level_values() {
        let text = r#" { "a" : [ 1 , 2 , {"b":"]}" } ] , "c" : "x,y" } "#;
        assert_eq!(member(text, "a"), Some(r#"[ 1 , 2 , {"b":"]}" } ]"#));
        assert_eq!(member(text, "c"), Some(r#""x,y""#));
        assert_eq!(member(text, "missing"), None);
        // 值本身完整就给：对象后面被截断不影响已经读全的这个成员
        assert_eq!(member(r#"{"a":"1""#, "a"), Some("\"1\""));
        assert_eq!(
            member(r#"{"a":"1""#, "b"),
            None,
            "对象没闭合，后面的成员读不到"
        );
        assert_eq!(member(r#"{"a":"1"#, "a"), None, "字符串没闭合");
        assert_eq!(member("[1,2]", "a"), None);
    }

    /// 还原：全部单字符转义、\u（含 emoji 的代理对）、孤立的高代理项
    #[test]
    fn unquote_restores_escapes() {
        assert_eq!(
            unquote("\"a\\\"b\\\\c\\/\\b\\f\\n\\r\\t\"").unwrap(),
            "a\"b\\c/\u{08}\u{0c}\n\r\t"
        );
        assert_eq!(unquote("\"\\u4e2d\\u6587\"").unwrap(), "中文");
        assert_eq!(unquote("\"\\ud83c\\udf89\"").unwrap(), "🎉");
        assert_eq!(unquote("\"\\ud83c x\"").unwrap(), "\u{fffd} x");
        // 不是带引号的字符串、转义不完整：认不出
        assert_eq!(unquote("abc"), None);
        assert_eq!(unquote("\"a\\q\""), None);
        assert_eq!(unquote("\"a\\u12\""), None);
    }
}
