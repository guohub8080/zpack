//! 旗标解析：`internal/cmdutil` 语义的逐条移植。
//!
//! 为什么不用 clap：需要完全控制语义——未知旗标静默忽略、`--help` 在任意位置恒可用、
//! 值旗标只认「旗标名 + 下一个参数」这一种形态（不收 `--flag=value`，除非命令自己收）。
//! 每个函数对应 Go 侧的同名函数，行为逐条对齐。

/// 判断旗标是否出现（任意位置、精确等于）
pub fn has_flag(args: &[String], flag_name: &str) -> bool {
    args.iter().any(|arg| arg == flag_name)
}

/// 取旗标的下一个参数值；旗标缺值或不存在时返回 None
pub fn flag_value(args: &[String], flag_name: &str) -> Option<String> {
    args.iter()
        .position(|arg| arg == flag_name)
        .filter(|arg_idx| arg_idx + 1 < args.len())
        .map(|arg_idx| args[arg_idx + 1].clone())
}

/// 严格解析整数：整个字符串必须是合法十进制整数（可带正负号）。
/// 与 JS `parseInt` 的前缀语义不同——`"5abc"` / `""` 一律返回 None（Go `strconv.Atoi`）
pub fn parse_int_strict(text: &str) -> Option<i64> {
    let digits = text
        .strip_prefix('+')
        .or_else(|| text.strip_prefix('-'))
        .unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse::<i64>().ok()
}

/// 宽松解析整数：`fmt.Sscanf(text, "%d", &value)` 的语义——允许前后夹杂其他字符，
/// 只看开头那一段整数（`"12abc"` → 12；`"3.5"` → 3；`"abc"` / `""` → None）
pub fn parse_int_prefix(text: &str) -> Option<i64> {
    let trimmed = text.trim_start();
    let (sign, unsigned) = if let Some(after_sign) = trimmed.strip_prefix('-') {
        ("-", after_sign)
    } else if let Some(after_sign) = trimmed.strip_prefix('+') {
        ("", after_sign)
    } else {
        ("", trimmed)
    };
    let digit_len = unsigned
        .bytes()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if digit_len == 0 {
        return None;
    }
    format!("{sign}{}", &unsigned[..digit_len])
        .parse::<i64>()
        .ok()
}

/// 取首个非旗标位置参数（子命令名常用）；没有返回 None
pub fn first_positional(args: &[String]) -> Option<String> {
    args.iter().find(|arg| !arg.starts_with('-')).cloned()
}

/// 去掉首个非旗标参数（子命令名）：其前后的参数都保留
pub fn rest_after_first_positional(args: &[String]) -> Vec<String> {
    match args.iter().position(|arg| !arg.starts_with('-')) {
        Some(arg_idx) => {
            let mut rest = args[..arg_idx].to_vec();
            rest.extend_from_slice(&args[arg_idx + 1..]);
            rest
        }
        None => args.to_vec(),
    }
}

/// 去掉首个等于 `subcommand` 的参数（子命令名）：其前后的参数都保留
pub fn rest_after_positional(args: &[String], subcommand: &str) -> Vec<String> {
    match args.iter().position(|arg| arg == subcommand) {
        Some(arg_idx) => {
            let mut rest = args[..arg_idx].to_vec();
            rest.extend_from_slice(&args[arg_idx + 1..]);
            rest
        }
        None => args.to_vec(),
    }
}

/// 布尔旗标：`--flag` 裸写恒为 true；`--flag false` / `--flag=false` 两式都收
/// （密码 / UUID 命令的字符类开关）。返回 (取值, 旗标是否出现)。
/// 值不合法时返回 Err(原值)，由调用方组织文案
pub fn bool_flag(args: &[String], flag_name: &str) -> Result<Option<bool>, String> {
    let inline_prefix = format!("{flag_name}=");
    // 按出现顺序决定：首次出现的形态（裸旗标或 `=` 形态）说了算
    for (arg_idx, arg) in args.iter().enumerate() {
        if arg == flag_name {
            // 后随 token 是值；是下一个旗标或已到尾 → 裸旗标恒为 true
            if arg_idx + 1 < args.len() && !args[arg_idx + 1].starts_with('-') {
                return match parse_bool_strict(&args[arg_idx + 1]) {
                    Some(value) => Ok(Some(value)),
                    None => Err(args[arg_idx + 1].clone()),
                };
            }
            return Ok(Some(true));
        }
        if let Some(inline_value) = arg.strip_prefix(&inline_prefix) {
            return match parse_bool_strict(inline_value) {
                Some(value) => Ok(Some(value)),
                None => Err(inline_value.to_string()),
            };
        }
    }
    Ok(None)
}

fn parse_bool_strict(value_text: &str) -> Option<bool> {
    match value_text.to_lowercase().as_str() {
        "false" | "0" | "no" => Some(false),
        "true" | "1" | "yes" => Some(true),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owned(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| item.to_string()).collect()
    }

    #[test]
    fn int_parsing_semantics() {
        assert_eq!(parse_int_strict("12"), Some(12));
        assert_eq!(parse_int_strict("-3"), Some(-3));
        assert_eq!(parse_int_strict("+7"), Some(7));
        assert_eq!(parse_int_strict("5abc"), None);
        assert_eq!(parse_int_strict(""), None);
        assert_eq!(parse_int_strict(" 5"), None);
        assert_eq!(parse_int_prefix("12abc"), Some(12));
        assert_eq!(parse_int_prefix(" 12"), Some(12));
        assert_eq!(parse_int_prefix("-7x"), Some(-7));
        assert_eq!(parse_int_prefix("3.5"), Some(3));
        assert_eq!(parse_int_prefix("0x10"), Some(0));
        assert_eq!(parse_int_prefix("abc"), None);
        assert_eq!(parse_int_prefix(""), None);
    }

    #[test]
    fn flag_helpers() {
        let args = owned(&["--output", "out.zip", "a.txt", "--jobs", "4"]);
        assert!(has_flag(&args, "--output"));
        assert!(!has_flag(&args, "--force"));
        assert_eq!(flag_value(&args, "--jobs"), Some("4".to_string()));
        assert_eq!(flag_value(&args, "--output"), Some("out.zip".to_string()));
        assert_eq!(flag_value(&args, "--missing"), None);
        // 「首个非旗标参数」只看前缀：旗标的值也算（与 Go 的 cmdutil.FirstPositional 相同）
        assert_eq!(first_positional(&args), Some("out.zip".to_string()));
        assert_eq!(
            rest_after_first_positional(&args),
            owned(&["--output", "a.txt", "--jobs", "4"])
        );
        assert_eq!(
            rest_after_positional(&args, "a.txt"),
            owned(&["--output", "out.zip", "--jobs", "4"])
        );
        assert_eq!(
            bool_flag(&owned(&["--upper", "false"]), "--upper"),
            Ok(Some(false))
        );
        assert_eq!(
            bool_flag(&owned(&["--upper=false"]), "--upper"),
            Ok(Some(false))
        );
        assert_eq!(bool_flag(&owned(&["--upper"]), "--upper"), Ok(Some(true)));
        assert_eq!(
            bool_flag(&owned(&["--upper", "--x"]), "--upper"),
            Ok(Some(true))
        );
        assert_eq!(bool_flag(&owned(&[]), "--upper"), Ok(None));
        assert_eq!(
            bool_flag(&owned(&["--upper", "maybe"]), "--upper"),
            Err("maybe".to_string())
        );
    }
}
