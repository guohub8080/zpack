//! `zpack json`：消费 JSON 结果的零依赖方式（替代 python3 -c / jq）。
//!
//! - `json get <字段路径>`：stdin 读 JSON，字段值裸打印（stdout 纯文本）
//! - `json ok`：stdin 读信封 JSON，is_success → exit 0/1
//!
//! 解析与报错对齐 Go 1.27 `encoding/json`（v1 接口，底层是 jsontext + 报错改写）：
//! 语法错误文案、数字的取值与写法、复合值的紧凑输出都逐条对着 Go 的实测行为移植。

use crate::contract::args;
use crate::contract::gotext;
use crate::contract::{Hooks, Outcome};

/// 解析后的 JSON 值（数字一律按 float64，与 Go 解进 `any` 一致）
#[derive(Clone, Debug, PartialEq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Number(f64),
    Str(String),
    Array(Vec<JsonValue>),
    /// 保序键值对；重复键取最后一个（Go 的 map 语义）
    Object(Vec<(String, JsonValue)>),
}

impl JsonValue {
    /// 对象取值：重复键取最后一个；非对象或键不存在返回 None
    pub fn get(&self, key: &str) -> Option<&JsonValue> {
        match self {
            JsonValue::Object(fields) => fields
                .iter()
                .rev()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }
}

/// `json` 命令入口
pub fn run(command_args: &[String], hooks: &mut Hooks) -> Outcome {
    let Some(subcommand) = args::first_positional(command_args) else {
        return usage_error();
    };
    let rest_args = args::rest_after_positional(command_args, &subcommand);
    match subcommand.as_str() {
        "get" => json_get(&rest_args, hooks),
        "ok" => json_ok(hooks),
        _ => usage_error(),
    }
}

fn usage_error() -> Outcome {
    Outcome::error(
        "用法: json get <字段路径>（stdin 读 JSON，值裸打印）\n或: json ok（stdin 读信封 JSON，is_success → exit 0/1）\n字段路径：点分段 + 数组下标，如 data.entries.0.name",
    )
}

/// stdin 全量读入并解析；空输入与语法错误各自成文。
/// 按原始字节裁剪空白——先做有损 UTF-8 转换会把非法字节洗成 U+FFFD，而 Go 的报错文案引用的是原字节
fn read_stdin_json(hooks: &mut Hooks) -> Result<JsonValue, String> {
    let data = (hooks.read_stdin)().map_err(|read_err| format!("无法读取标准输入: {read_err}"))?;
    let trimmed = gotext::trim_space(&data);
    if trimmed.is_empty() {
        return Err("stdin 无输入".to_string());
    }
    parse_json(trimmed).map_err(|syntax_err| format!("非法 JSON: {syntax_err}"))
}

/// 字段提取：路径点分段 + 数字段 = 数组下标
fn json_get(rest_args: &[String], hooks: &mut Hooks) -> Outcome {
    let Some(field_path) = rest_args.first() else {
        return Outcome::error(
            "用法: json get <字段路径>（如 data.archive / data.entries.0.name / is_success）",
        );
    };
    let parsed = match read_stdin_json(hooks) {
        Ok(parsed) => parsed,
        Err(read_err) => return Outcome::error(read_err),
    };
    let mut current = &parsed;
    for segment in field_path.split('.') {
        match current {
            JsonValue::Object(_) => match current.get(segment) {
                Some(next) => current = next,
                None => {
                    return Outcome::error(format!("字段不存在: {field_path}（段 \"{segment}\"）"));
                }
            },
            JsonValue::Array(items) => match segment.parse::<i64>() {
                Ok(index) if index >= 0 && (index as usize) < items.len() => {
                    current = &items[index as usize]
                }
                _ => {
                    return Outcome::error(format!("数组下标非法: {segment}（路径 {field_path}）"));
                }
            },
            _ => {
                return Outcome::error(format!(
                    "路径越界: {field_path}（段 \"{segment}\" 处非对象/数组）"
                ));
            }
        }
    }
    Outcome::text(value_text(current))
}

/// 信封判定：is_success → exit 0/1（消费方一行 `&&` / `||` 即用）
fn json_ok(hooks: &mut Hooks) -> Outcome {
    let parsed = match read_stdin_json(hooks) {
        Ok(parsed) => parsed,
        Err(read_err) => return Outcome::error(read_err),
    };
    if !matches!(parsed, JsonValue::Object(_)) {
        return Outcome::error("非信封 JSON（顶层应为对象）");
    }
    match parsed.get("is_success") {
        Some(JsonValue::Bool(success)) => Outcome::exit(i32::from(!*success)),
        _ => Outcome::error("缺少 is_success 字段（非 zpack 信封 JSON）"),
    }
}

// ── 值的输出形态（Go `jsonValueText`）──

/// 值的人读形态：字符串裸打 / 数字裸打 / 布尔裸打 / null 空 / 复合 = 紧凑 JSON（v1 排版）
pub fn value_text(value: &JsonValue) -> String {
    match value {
        JsonValue::Str(text) => text.clone(),
        JsonValue::Number(number) => number_text(*number),
        JsonValue::Bool(flag) => flag.to_string(),
        JsonValue::Null => String::new(),
        compound => marshal_v1(compound),
    }
}

/// int64 的精确下界（-2^63，可被 float64 表示）
const INT64_MIN_EXACT: f64 = -9223372036854775808.0;

/// 2^63：超出 int64 范围的最小值（2^63-1 本身无法被 float64 表示）
const INT64_RANGE_LIMIT: f64 = 9223372036854775808.0;

/// Go `%g` 改用指数写法的指数上界（最短精度时按精度 6 判定）
const GENERAL_FORMAT_EXPONENT_LIMIT: i32 = 6;

/// 能无损转成 int64 的整数按整数打印，其余按 `strconv.FormatFloat(…, 'g', -1, 64)`
fn number_text(number: f64) -> String {
    if (INT64_MIN_EXACT..INT64_RANGE_LIMIT).contains(&number) && number == (number as i64) as f64 {
        return (number as i64).to_string();
    }
    format_float_g(number)
}

/// Go `%g`（最短精度）：指数 < -4 或 ≥ 6 用指数写法，指数至少两位
fn format_float_g(number: f64) -> String {
    if number == 0.0 {
        return if number.is_sign_negative() {
            "-0".into()
        } else {
            "0".into()
        };
    }
    let scientific = format!("{:e}", number);
    let (mantissa, exponent_text) = scientific.split_once('e').expect("LowerExp 必含 e");
    let exponent: i32 = exponent_text.parse().expect("LowerExp 的指数是整数");
    let digits: String = mantissa
        .chars()
        .filter(|character| character.is_ascii_digit())
        .collect();
    let mut out = String::new();
    if number.is_sign_negative() {
        out.push('-');
    }
    if !(-4..GENERAL_FORMAT_EXPONENT_LIMIT).contains(&exponent) {
        out.push_str(&digits[..1]);
        if digits.len() > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        let exponent_digits = exponent.unsigned_abs().to_string();
        out.push_str(if exponent >= 0 { "e+" } else { "e-" });
        if exponent_digits.len() < 2 {
            out.push('0');
        }
        out.push_str(&exponent_digits);
    } else if exponent >= 0 {
        let whole_len = exponent as usize + 1;
        if digits.len() <= whole_len {
            out.push_str(&digits);
            for _ in digits.len()..whole_len {
                out.push('0');
            }
        } else {
            out.push_str(&digits[..whole_len]);
            out.push('.');
            out.push_str(&digits[whole_len..]);
        }
    } else {
        out.push_str("0.");
        for _ in 0..(-exponent - 1) {
            out.push('0');
        }
        out.push_str(&digits);
    }
    out
}

/// 复合值的紧凑输出（Go v1 `json.Marshal`）：键排序、HTML 字符与 U+2028/2029 转义
fn marshal_v1(value: &JsonValue) -> String {
    let mut out = String::new();
    write_v1(value, &mut out);
    out
}

fn write_v1(value: &JsonValue, out: &mut String) {
    match value {
        JsonValue::Null => out.push_str("null"),
        JsonValue::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        JsonValue::Number(number) => out.push_str(&crate::contract::json::format_float(*number)),
        JsonValue::Str(text) => write_string_v1(text, out),
        JsonValue::Array(items) => {
            out.push('[');
            for (item_idx, item) in items.iter().enumerate() {
                if item_idx > 0 {
                    out.push(',');
                }
                write_v1(item, out);
            }
            out.push(']');
        }
        JsonValue::Object(fields) => {
            // 重复键取最后一个，再按键排序
            let mut unique: Vec<(&String, &JsonValue)> = Vec::with_capacity(fields.len());
            for (key, value) in fields.iter().rev() {
                if !unique.iter().any(|(seen, _)| *seen == key) {
                    unique.push((key, value));
                }
            }
            unique.sort_by(|(left, _), (right, _)| left.as_bytes().cmp(right.as_bytes()));
            out.push('{');
            for (field_idx, (key, value)) in unique.iter().enumerate() {
                if field_idx > 0 {
                    out.push(',');
                }
                write_string_v1(key, out);
                out.push(':');
                write_v1(value, out);
            }
            out.push('}');
        }
    }
}

/// Go v1 的字符串转义：`<>&` 与 U+2028/2029 也转义成 `\uXXXX`
fn write_string_v1(text: &str, out: &mut String) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '<' => out.push_str("\\u003c"),
            '>' => out.push_str("\\u003e"),
            '&' => out.push_str("\\u0026"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            control if (control as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", control as u32));
            }
            other => out.push(other),
        }
    }
    out.push('"');
}

// ── 解析：先验语法（错误文案逐条对齐 Go），再读值 ──

/// 最大嵌套深度（与 Go 相同）
const MAX_NESTING_DEPTH: usize = 10000;

/// JSON 文本 → 值；语法错误返回 Go 的原文
pub fn parse_json(data: &[u8]) -> Result<JsonValue, String> {
    if let Some(syntax_err) = validate(data) {
        return Err(syntax_err);
    }
    let mut reader = Reader {
        input: data,
        position: 0,
        path: Vec::new(),
    };
    reader.skip_space();
    reader.value()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParseState {
    ObjectKey,
    ObjectValue,
    ArrayValue,
}

/// 扫描器的当前状态（与 Go `encoding/json` 扫描器的状态一一对应）
#[derive(Clone, Copy, PartialEq, Eq)]
enum ScanStep {
    BeginValue,
    BeginValueOrEmpty,
    BeginStringOrEmpty,
    BeginString,
    EndValue,
    EndTop,
    InString,
    InStringEsc,
    /// `\u` 转义的十六进制位
    InStringEscUnicode,
    Negative,
    NonZeroInteger,
    LeadingZero,
    Dot,
    FractionDigits,
    Exponent,
    ExponentSign,
    ExponentDigits,
    /// 字面量 true / false / null 已读到的字符数
    Literal(&'static str, usize),
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScanResult {
    Ok,
    SkipSpace,
    Failed,
}

struct Validator<'input> {
    input: &'input [u8],
    step: ScanStep,
    parse_state: Vec<ParseState>,
    /// 顶层值已完整
    end_top: bool,
    error: Option<String>,
    /// 当前 `\u` 转义里 `u` 的位置（报错文案要带出其后 4 个字节）
    escape_u_position: usize,
    /// 当前 `\u` 转义已读到的十六进制位数
    hex_seen: usize,
}

/// 校验整段输入的语法，返回第一条语法错误的 Go 原文
pub fn validate(data: &[u8]) -> Option<String> {
    let mut validator = Validator {
        input: data,
        step: ScanStep::BeginValue,
        parse_state: Vec::new(),
        end_top: false,
        error: None,
        escape_u_position: 0,
        hex_seen: 0,
    };
    for position in 0..data.len() {
        match validator.step(position) {
            ScanResult::SkipSpace => continue,
            ScanResult::Failed => return validator.error,
            ScanResult::Ok => {}
        }
    }
    if validator.end_top {
        return None;
    }
    // 输入读尽：Go 的 readValue 在 EOF 时再喂一个空格——顶层字面量 / 数字靠这一步收尾
    // （`null` 没有结尾符）；走不到「顶层值结束」就按意外中断报，即使补的这一步本身有语法错
    validator.feed(None, b' ');
    if validator.end_top {
        None
    } else {
        Some("unexpected end of JSON input".to_string())
    }
}

fn is_space(byte: u8) -> bool {
    byte == b' ' || byte == b'\t' || byte == b'\r' || byte == b'\n'
}

fn is_digit(byte: u8) -> bool {
    byte.is_ascii_digit()
}

fn is_hex(byte: u8) -> bool {
    byte.is_ascii_hexdigit()
}

impl Validator<'_> {
    /// 记录错误并切到失败态：`invalid character 'x' <where>`
    /// 记录错误并切到失败态：`invalid character 'x' <上下文>`。
    /// position 为 None 表示这个字节不是输入里的，而是收尾时补的空格
    fn fail(&mut self, position: Option<usize>, byte: u8, context: &str) -> ScanResult {
        let quoted = match position {
            Some(position) => quote_rune_at(&self.input[position..]),
            None => gotext::quote_rune(byte as char),
        };
        self.step = ScanStep::Failed;
        self.error = Some(format!("invalid character {quoted} {context}"));
        ScanResult::Failed
    }

    fn push_parse_state(
        &mut self,
        position: Option<usize>,
        byte: u8,
        new_state: ParseState,
    ) -> ScanResult {
        self.parse_state.push(new_state);
        if self.parse_state.len() <= MAX_NESTING_DEPTH {
            return ScanResult::Ok;
        }
        self.fail(position, byte, "exceeded max depth")
    }

    fn pop_parse_state(&mut self) {
        self.parse_state.pop();
        self.step = if self.parse_state.is_empty() {
            self.end_top = true;
            ScanStep::EndTop
        } else {
            ScanStep::EndValue
        };
    }

    /// 喂输入里的一个字节
    fn step(&mut self, position: usize) -> ScanResult {
        let byte = self.input[position];
        self.feed(Some(position), byte)
    }

    /// 状态机走一步。position 为 None = 收尾时补的空格（见 validate）
    fn feed(&mut self, position: Option<usize>, byte: u8) -> ScanResult {
        match self.step {
            ScanStep::BeginValue => self.begin_value(position, byte),
            ScanStep::BeginValueOrEmpty => {
                if is_space(byte) {
                    ScanResult::SkipSpace
                } else if byte == b']' {
                    self.end_value(position, byte)
                } else {
                    self.begin_value(position, byte)
                }
            }
            ScanStep::BeginStringOrEmpty => {
                if is_space(byte) {
                    ScanResult::SkipSpace
                } else if byte == b'}' {
                    if let Some(last) = self.parse_state.last_mut() {
                        *last = ParseState::ObjectValue;
                    }
                    self.end_value(position, byte)
                } else {
                    self.begin_string(position, byte)
                }
            }
            ScanStep::BeginString => self.begin_string(position, byte),
            ScanStep::EndValue => self.end_value(position, byte),
            ScanStep::EndTop => {
                if is_space(byte) {
                    ScanResult::SkipSpace
                } else {
                    self.fail(position, byte, "after top-level value")
                }
            }
            ScanStep::InString => {
                if byte == b'"' {
                    self.step = ScanStep::EndValue;
                } else if byte == b'\\' {
                    self.step = ScanStep::InStringEsc;
                } else if byte < 0x20 {
                    return self.fail(position, byte, "in string");
                }
                ScanResult::Ok
            }
            ScanStep::InStringEsc => match byte {
                b'b' | b'f' | b'n' | b'r' | b't' | b'\\' | b'/' | b'"' => {
                    self.step = ScanStep::InString;
                    ScanResult::Ok
                }
                b'u' => {
                    self.step = ScanStep::InStringEscUnicode;
                    self.escape_u_position = position.expect("转义的 `u` 必是输入里的字节");
                    self.hex_seen = 0;
                    ScanResult::Ok
                }
                _ => self.fail_escape(&[b'\\', byte]),
            },
            ScanStep::InStringEscUnicode => {
                if is_hex(byte) {
                    self.hex_seen += 1;
                    self.step = if self.hex_seen == 4 {
                        ScanStep::InString
                    } else {
                        ScanStep::InStringEscUnicode
                    };
                    ScanResult::Ok
                } else {
                    // 报错里引用的是 `\u` 之后的 4 个字节（Go 一次读满 4 位十六进制再判，
                    // 文案把这 4 个字节原样带出——可能越过出错位置、越过字符串结尾）
                    let window_start = self.escape_u_position + 1;
                    let window_end = (window_start + 4).min(self.input.len());
                    let mut what = Vec::from(&b"\\u"[..]);
                    what.extend_from_slice(&self.input[window_start..window_end]);
                    self.fail_escape(&what)
                }
            }
            ScanStep::Negative => {
                if byte == b'0' {
                    self.step = ScanStep::LeadingZero;
                } else if is_digit(byte) {
                    self.step = ScanStep::NonZeroInteger;
                } else {
                    return self.fail(position, byte, "in numeric literal");
                }
                ScanResult::Ok
            }
            ScanStep::NonZeroInteger => {
                if is_digit(byte) {
                    ScanResult::Ok
                } else {
                    self.step = ScanStep::LeadingZero;
                    self.leading_zero(position, byte)
                }
            }
            ScanStep::LeadingZero => self.leading_zero(position, byte),
            ScanStep::Dot => {
                if is_digit(byte) {
                    self.step = ScanStep::FractionDigits;
                    ScanResult::Ok
                } else {
                    self.fail(position, byte, "in numeric literal")
                }
            }
            ScanStep::FractionDigits => {
                if is_digit(byte) {
                    ScanResult::Ok
                } else if byte == b'e' || byte == b'E' {
                    self.step = ScanStep::Exponent;
                    ScanResult::Ok
                } else {
                    self.end_value(position, byte)
                }
            }
            ScanStep::Exponent => {
                if byte == b'+' || byte == b'-' {
                    self.step = ScanStep::ExponentSign;
                    ScanResult::Ok
                } else {
                    self.exponent_sign(position, byte)
                }
            }
            ScanStep::ExponentSign => self.exponent_sign(position, byte),
            ScanStep::ExponentDigits => {
                if is_digit(byte) {
                    ScanResult::Ok
                } else {
                    self.end_value(position, byte)
                }
            }
            ScanStep::Literal(literal, read_count) => {
                let expected = literal.as_bytes()[read_count];
                if byte == expected {
                    self.step = if read_count + 1 == literal.len() {
                        ScanStep::EndValue
                    } else {
                        ScanStep::Literal(literal, read_count + 1)
                    };
                    ScanResult::Ok
                } else {
                    self.fail(
                        position,
                        byte,
                        &format!("in literal {literal} (expecting '{}')", expected as char),
                    )
                }
            }
            ScanStep::Failed => ScanResult::Failed,
        }
    }

    fn begin_value(&mut self, position: Option<usize>, byte: u8) -> ScanResult {
        if is_space(byte) {
            return ScanResult::SkipSpace;
        }
        match byte {
            b'{' => {
                self.step = ScanStep::BeginStringOrEmpty;
                self.push_parse_state(position, byte, ParseState::ObjectKey)
            }
            b'[' => {
                self.step = ScanStep::BeginValueOrEmpty;
                self.push_parse_state(position, byte, ParseState::ArrayValue)
            }
            b'"' => {
                self.step = ScanStep::InString;
                ScanResult::Ok
            }
            b'-' => {
                self.step = ScanStep::Negative;
                ScanResult::Ok
            }
            b'0' => {
                self.step = ScanStep::LeadingZero;
                ScanResult::Ok
            }
            b't' => {
                self.step = ScanStep::Literal("true", 1);
                ScanResult::Ok
            }
            b'f' => {
                self.step = ScanStep::Literal("false", 1);
                ScanResult::Ok
            }
            b'n' => {
                self.step = ScanStep::Literal("null", 1);
                ScanResult::Ok
            }
            b'1'..=b'9' => {
                self.step = ScanStep::NonZeroInteger;
                ScanResult::Ok
            }
            _ => self.fail(position, byte, "looking for beginning of value"),
        }
    }

    fn begin_string(&mut self, position: Option<usize>, byte: u8) -> ScanResult {
        if is_space(byte) {
            return ScanResult::SkipSpace;
        }
        if byte == b'"' {
            self.step = ScanStep::InString;
            return ScanResult::Ok;
        }
        self.fail(position, byte, "looking for beginning of object key string")
    }

    fn end_value(&mut self, position: Option<usize>, byte: u8) -> ScanResult {
        if self.parse_state.is_empty() {
            // 顶层值已完整，当前字节起只允许空白
            self.step = ScanStep::EndTop;
            self.end_top = true;
            return self.feed(position, byte);
        }
        if is_space(byte) {
            self.step = ScanStep::EndValue;
            return ScanResult::SkipSpace;
        }
        match self.parse_state.last().copied().expect("解析栈非空") {
            ParseState::ObjectKey => {
                if byte == b':' {
                    if let Some(last) = self.parse_state.last_mut() {
                        *last = ParseState::ObjectValue;
                    }
                    self.step = ScanStep::BeginValue;
                    ScanResult::Ok
                } else {
                    self.fail(position, byte, "after object key")
                }
            }
            ParseState::ObjectValue => {
                if byte == b',' {
                    if let Some(last) = self.parse_state.last_mut() {
                        *last = ParseState::ObjectKey;
                    }
                    self.step = ScanStep::BeginString;
                    ScanResult::Ok
                } else if byte == b'}' {
                    self.pop_parse_state();
                    ScanResult::Ok
                } else {
                    self.fail(position, byte, "after object key:value pair")
                }
            }
            ParseState::ArrayValue => {
                if byte == b',' {
                    self.step = ScanStep::BeginValue;
                    ScanResult::Ok
                } else if byte == b']' {
                    self.pop_parse_state();
                    ScanResult::Ok
                } else {
                    self.fail(position, byte, "after array element")
                }
            }
        }
    }

    fn leading_zero(&mut self, position: Option<usize>, byte: u8) -> ScanResult {
        if byte == b'.' {
            self.step = ScanStep::Dot;
            ScanResult::Ok
        } else if byte == b'e' || byte == b'E' {
            self.step = ScanStep::Exponent;
            ScanResult::Ok
        } else {
            self.end_value(position, byte)
        }
    }

    fn exponent_sign(&mut self, position: Option<usize>, byte: u8) -> ScanResult {
        if is_digit(byte) {
            self.step = ScanStep::ExponentDigits;
            ScanResult::Ok
        } else {
            self.fail(position, byte, "in numeric literal")
        }
    }

    /// 非法的转义序列：`invalid escape sequence `\x` in string`
    fn fail_escape(&mut self, prefix: &[u8]) -> ScanResult {
        self.step = ScanStep::Failed;
        self.error = Some(format!(
            "invalid escape sequence {} in string",
            quote_what(prefix)
        ));
        ScanResult::Failed
    }
}

// ── Go 的字符引用（报错文案用）──

/// jsonwire 的 QuoteRune：合法 rune 按 strconv.QuoteRune 引用，非法字节写成 `'\x..'`
fn quote_rune_at(bytes: &[u8]) -> String {
    match gotext::decode_rune(bytes) {
        Some((character, _)) => gotext::quote_rune(character),
        None => format!("'\\x{:x}'", bytes[0]),
    }
}

/// 转义序列报错里的「违规文本」引用：单 rune 用单引号；含需转义字符用双引号；其余用反引号
fn quote_what(what: &[u8]) -> String {
    if rune_count(what) == 1 {
        return quote_rune_at(what);
    }
    if needs_escape(what) {
        gotext::quote_bytes(what)
    } else {
        format!("`{}`", String::from_utf8_lossy(what))
    }
}

fn rune_count(bytes: &[u8]) -> usize {
    let mut count = 0;
    let mut offset = 0;
    while offset < bytes.len() {
        offset += gotext::rune_width_at(&bytes[offset..]);
        count += 1;
    }
    count
}

fn needs_escape(bytes: &[u8]) -> bool {
    let mut offset = 0;
    while offset < bytes.len() {
        match gotext::decode_rune(&bytes[offset..]) {
            Some((character, width)) => {
                if character == '`' || character.is_whitespace() || !gotext::is_print(character) {
                    return true;
                }
                offset += width;
            }
            None => return true,
        }
    }
    false
}

/// Go `UnmarshalTypeError.Error()`：数字超出 float64 范围时的文案，路径决定「into」后面的说法。
/// 解进 `any` 时没有结构体名，所以是「Go struct field .a.b」——除非路径最后一段是数组下标
/// （Go 判断它多半是切片 / 数组，就不说 struct field）；根值或空键名则是「Go value」
fn overflow_error(literal: &str, path: &[String]) -> String {
    let field = path.join(".");
    if field.is_empty() {
        return format!("json: cannot unmarshal number {literal} into Go value of type float64");
    }
    let last_token = field.rsplit('.').next().unwrap_or("");
    let into_what =
        if !last_token.is_empty() && last_token.bytes().all(|byte| byte.is_ascii_digit()) {
            ""
        } else {
            "Go struct field "
        };
    format!("json: cannot unmarshal number {literal} into {into_what}.{field} of type float64")
}

// ── 读值（语法已验过，这里只会撞上数字越界）──

struct Reader<'input> {
    input: &'input [u8],
    position: usize,
    /// 当前值所在的路径：对象键与数组下标依次压栈（数字越界的报错要说出位置）
    path: Vec<String>,
}

impl Reader<'_> {
    fn peek(&self) -> Option<u8> {
        self.input.get(self.position).copied()
    }

    fn skip_space(&mut self) {
        while self.peek().is_some_and(is_space) {
            self.position += 1;
        }
    }

    fn value(&mut self) -> Result<JsonValue, String> {
        self.skip_space();
        match self.peek().expect("语法已验过，此处必有值") {
            b'{' => self.object(),
            b'[' => self.array(),
            b'"' => Ok(JsonValue::Str(self.string())),
            b't' => {
                self.position += 4;
                Ok(JsonValue::Bool(true))
            }
            b'f' => {
                self.position += 5;
                Ok(JsonValue::Bool(false))
            }
            b'n' => {
                self.position += 4;
                Ok(JsonValue::Null)
            }
            _ => self.number(),
        }
    }

    fn object(&mut self) -> Result<JsonValue, String> {
        self.position += 1;
        let mut fields = Vec::new();
        self.skip_space();
        if self.peek() == Some(b'}') {
            self.position += 1;
            return Ok(JsonValue::Object(fields));
        }
        loop {
            self.skip_space();
            let key = self.string();
            self.skip_space();
            self.position += 1; // 冒号
            self.path.push(key.clone());
            let value = self.value();
            self.path.pop();
            fields.push((key, value?));
            self.skip_space();
            match self.peek().expect("语法已验过") {
                b',' => self.position += 1,
                b'}' => {
                    self.position += 1;
                    return Ok(JsonValue::Object(fields));
                }
                _ => unreachable!("语法已验过"),
            }
        }
    }

    fn array(&mut self) -> Result<JsonValue, String> {
        self.position += 1;
        let mut items = Vec::new();
        self.skip_space();
        if self.peek() == Some(b']') {
            self.position += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            self.path.push(items.len().to_string());
            let value = self.value();
            self.path.pop();
            items.push(value?);
            self.skip_space();
            match self.peek().expect("语法已验过") {
                b',' => self.position += 1,
                b']' => {
                    self.position += 1;
                    return Ok(JsonValue::Array(items));
                }
                _ => unreachable!("语法已验过"),
            }
        }
    }

    /// 数字字面量 → float64；超出 float64 范围时返回 Go 的原文（由调用方拼进错误）
    fn number(&mut self) -> Result<JsonValue, String> {
        let start = self.position;
        while self.peek().is_some_and(|byte| {
            is_digit(byte)
                || byte == b'-'
                || byte == b'+'
                || byte == b'.'
                || byte == b'e'
                || byte == b'E'
        }) {
            self.position += 1;
        }
        let literal =
            std::str::from_utf8(&self.input[start..self.position]).expect("数字字面量是 ASCII");
        let parsed: f64 = literal.parse().expect("语法已验过");
        if parsed.is_infinite() {
            return Err(overflow_error(literal, &self.path));
        }
        Ok(JsonValue::Number(parsed))
    }

    /// 字符串字面量：转义展开；非法 UTF-8 与落单的代理项换成 U+FFFD
    fn string(&mut self) -> String {
        self.position += 1; // 开头的引号
        let mut out = String::new();
        loop {
            let byte = self.peek().expect("语法已验过");
            match byte {
                b'"' => {
                    self.position += 1;
                    return out;
                }
                b'\\' => {
                    self.position += 1;
                    self.escape(&mut out);
                }
                _ => match gotext::decode_rune(&self.input[self.position..]) {
                    Some((character, width)) => {
                        out.push(character);
                        self.position += width;
                    }
                    None => {
                        out.push('\u{fffd}');
                        self.position += 1;
                    }
                },
            }
        }
    }

    fn escape(&mut self, out: &mut String) {
        let byte = self.peek().expect("语法已验过");
        self.position += 1;
        match byte {
            b'b' => out.push('\u{08}'),
            b'f' => out.push('\u{0c}'),
            b'n' => out.push('\n'),
            b'r' => out.push('\r'),
            b't' => out.push('\t'),
            b'\\' | b'/' | b'"' => out.push(byte as char),
            b'u' => {
                let code = self.hex4();
                if (0xd800..0xdc00).contains(&code) {
                    // 高代理项：后面必须紧跟 `\uDC00-\uDFFF`，否则换成 U+FFFD
                    if self.input[self.position..].starts_with(b"\\u") {
                        let saved = self.position;
                        self.position += 2;
                        let low = self.hex4();
                        if (0xdc00..0xe000).contains(&low) {
                            let combined = 0x10000 + ((code - 0xd800) << 10) + (low - 0xdc00);
                            out.push(char::from_u32(combined).expect("合法的增补平面字符"));
                            return;
                        }
                        self.position = saved;
                    }
                    out.push('\u{fffd}');
                    return;
                }
                out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
            }
            _ => unreachable!("语法已验过"),
        }
    }

    fn hex4(&mut self) -> u32 {
        let hex_text =
            std::str::from_utf8(&self.input[self.position..self.position + 4]).expect("语法已验过");
        self.position += 4;
        u32::from_str_radix(hex_text, 16).expect("语法已验过")
    }
}
