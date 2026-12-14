//! 信封编码：输出字节与 Go CLI 的 `encoding/json/v2` 逐字节一致。
//!
//! 对齐的几条事实（2026-12-08 用 Go 探针逐条实测，不是照文档写的）：
//! - 键序 = 声明序（这里用 `Vec<(&str, Json)>` 按压入顺序输出）
//! - 字符串不转义 HTML（`<>&` 原样）、非 ASCII 原样 UTF-8；只转义 `"` `\` 与控制字符
//! - 浮点：最短可往返数字；绝对值落在 `[1e-6, 1e21)` 用十进制写法，否则用指数写法
//!   （正指数带 `+`，负指数不带前导零：`1e+21` / `1e-7`）
//! - 空切片、空表编码成 `[]` / `{}`；`Json::Null` 编码成 `null`

/// 信封载荷。命令按 Go 结构体的声明顺序压入字段
#[derive(Clone, Debug)]
pub enum Json {
    /// 空值（Go 的 nil 指针 / nil 接口）
    Null,
    Bool(bool),
    Int(i64),
    /// 浮点（Go 的 float64）
    Float(f64),
    Str(String),
    Array(Vec<Json>),
    /// 键值按声明序
    Object(Vec<(&'static str, Json)>),
}

impl Json {
    pub fn str(text: impl Into<String>) -> Self {
        Json::Str(text.into())
    }

    pub fn object(fields: Vec<(&'static str, Json)>) -> Self {
        Json::Object(fields)
    }

    /// 编码成 JSON 文本（不含尾换行）
    pub fn encode(&self) -> String {
        let mut buffer = String::new();
        self.write(&mut buffer);
        buffer
    }

    fn write(&self, buffer: &mut String) {
        match self {
            Json::Null => buffer.push_str("null"),
            Json::Bool(value) => buffer.push_str(if *value { "true" } else { "false" }),
            Json::Int(value) => buffer.push_str(&value.to_string()),
            Json::Float(value) => buffer.push_str(&format_float(*value)),
            Json::Str(text) => write_string(text, buffer),
            Json::Array(items) => {
                buffer.push('[');
                for (item_idx, item) in items.iter().enumerate() {
                    if item_idx > 0 {
                        buffer.push(',');
                    }
                    item.write(buffer);
                }
                buffer.push(']');
            }
            Json::Object(fields) => {
                buffer.push('{');
                for (field_idx, (key, value)) in fields.iter().enumerate() {
                    if field_idx > 0 {
                        buffer.push(',');
                    }
                    write_string(key, buffer);
                    buffer.push(':');
                    value.write(buffer);
                }
                buffer.push('}');
            }
        }
    }
}

/// 成功信封 `{"is_success":true,"data":...}`（含尾换行）；载荷为空值时省略 data
pub fn success(data: &Json) -> String {
    let mut buffer = String::from("{\"is_success\":true");
    if !matches!(data, Json::Null) {
        buffer.push_str(",\"data\":");
        data.write(&mut buffer);
    }
    buffer.push_str("}\n");
    buffer
}

/// 失败信封 `{"is_success":false,"error_info":"..."}`（含尾换行）
pub fn failure(error_info: &str) -> String {
    let mut buffer = String::from("{\"is_success\":false,\"error_info\":");
    write_string(error_info, &mut buffer);
    buffer.push_str("}\n");
    buffer
}

/// 判定类失败信封 `{"is_success":false,"data":...}`（含尾换行）
pub fn verdict_failure(data: &Json) -> String {
    let mut buffer = String::from("{\"is_success\":false,\"data\":");
    data.write(&mut buffer);
    buffer.push_str("}\n");
    buffer
}

/// 十进制写法的下界（含）：`1e-6` 写成 `0.000001`
const DECIMAL_FORM_MIN_MAGNITUDE: f64 = 1e-6;

/// 十进制写法的上界（不含）：`1e21` 写成 `1e+21`
const DECIMAL_FORM_MAX_MAGNITUDE: f64 = 1e21;

/// Go `encoding/json/v2` 的浮点写法（最短可往返数字 + 十进制/指数写法的选择规则）
pub fn format_float(value: f64) -> String {
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0".into()
        } else {
            "0".into()
        };
    }
    if !value.is_finite() {
        // Go 对非有限值报编码错误；这里不可能出现，给出可辨认的占位
        return if value.is_nan() {
            "null".into()
        } else if value > 0.0 {
            "1e+308".into()
        } else {
            "-1e+308".into()
        };
    }
    // Rust 的 LowerExp 给出最短可往返的数字与十进制指数：`d[.ddd]e<exp>`
    let scientific = format!("{:e}", value);
    let (mantissa, exponent_text) = scientific.split_once('e').expect("LowerExp 必含 e");
    let exponent: i32 = exponent_text.parse().expect("LowerExp 的指数是整数");
    let digits: String = mantissa
        .chars()
        .filter(|character| character.is_ascii_digit())
        .collect();
    let mut out = String::new();
    if value.is_sign_negative() {
        out.push('-');
    }
    if (DECIMAL_FORM_MIN_MAGNITUDE..DECIMAL_FORM_MAX_MAGNITUDE).contains(&value.abs()) {
        // 十进制写法：小数点落在首位数字之后第 exponent 位
        if exponent >= 0 {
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
    } else {
        // 指数写法：首数字、余下数字作小数部分
        out.push_str(&digits[..1]);
        if digits.len() > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        out.push('e');
        // 正指数带 `+`（`e+21`）；负指数直接输出、不带前导零（`e-7`）
        if exponent >= 0 {
            out.push('+');
        }
        out.push_str(&exponent.to_string());
    }
    out
}

/// Go v2 的字符串转义：`"` `\`、`\b \t \n \f \r` 短写，其余控制字符 `\u00xx`（小写十六进制）
pub fn write_string(text: &str, buffer: &mut String) {
    const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";

    buffer.push('"');
    for character in text.chars() {
        match character {
            '"' => buffer.push_str("\\\""),
            '\\' => buffer.push_str("\\\\"),
            '\u{08}' => buffer.push_str("\\b"),
            '\t' => buffer.push_str("\\t"),
            '\n' => buffer.push_str("\\n"),
            '\u{0c}' => buffer.push_str("\\f"),
            '\r' => buffer.push_str("\\r"),
            control if (control as u32) < 0x20 => {
                buffer.push_str("\\u00");
                buffer.push(HEX_DIGITS[(control as usize) >> 4] as char);
                buffer.push(HEX_DIGITS[(control as usize) & 0xf] as char);
            }
            other => buffer.push(other),
        }
    }
    buffer.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 浮点写法对齐 Go 探针的实测输出
    #[test]
    fn float_matches_go_output() {
        let cases: &[(f64, &str)] = &[
            (1.122883466135458, "1.122883466135458"),
            (0.5, "0.5"),
            (1.0, "1"),
            (100.0, "100"),
            (1e21, "1e+21"),
            (1e-7, "1e-7"),
            (1234567890123456789.0, "1234567890123456800"),
            (0.1 + 0.2, "0.30000000000000004"),
            (1.0 / 3.0, "0.3333333333333333"),
            (-0.0, "-0"),
            (5e-324, "5e-324"),
            (f64::MAX, "1.7976931348623157e+308"),
            (2e6, "2000000"),
            (123_456_789.123_456_79, "123456789.12345679"),
            (1e20, "100000000000000000000"),
            (1e-6, "0.000001"),
            (-2.5, "-2.5"),
            (1e100, "1e+100"),
            (1.234e-6, "0.000001234"),
            (1e15 + 0.1, "1000000000000000.1"),
            (2.5e-10, "2.5e-10"),
            (0.0, "0"),
        ];
        for (value, want) in cases {
            assert_eq!(&format_float(*value), want, "value={value}");
        }
    }

    /// 字符串转义与信封形状
    #[test]
    fn string_escaping_and_envelopes() {
        let mut buffer = String::new();
        write_string(
            "a\u{1}\u{8}\t\n\u{b}\u{c}\r\"\\/<>&\u{7f}\u{2028}中",
            &mut buffer,
        );
        assert_eq!(
            buffer,
            "\"a\\u0001\\b\\t\\n\\u000b\\f\\r\\\"\\\\/<>&\u{7f}\u{2028}中\""
        );
        assert_eq!(
            success(&Json::object(vec![
                ("name", Json::str("压缩")),
                ("count", Json::Int(3))
            ])),
            "{\"is_success\":true,\"data\":{\"name\":\"压缩\",\"count\":3}}\n"
        );
        assert_eq!(success(&Json::Null), "{\"is_success\":true}\n");
        assert_eq!(
            failure("无法读取"),
            "{\"is_success\":false,\"error_info\":\"无法读取\"}\n"
        );
        assert_eq!(
            verdict_failure(&Json::object(vec![("is_match", Json::Bool(false))])),
            "{\"is_success\":false,\"data\":{\"is_match\":false}}\n"
        );
    }
}
