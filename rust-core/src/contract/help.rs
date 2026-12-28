//! 帮助与用法文本：cobra 帮助模板的移植。素材来自 catalog.rs（由 golden 文本生成），
//! tests/golden/help/ 里是 Go CLI 的实际输出，逐命令逐字节比对。

use super::catalog::{COMMANDS, CommandSpec};
use super::gotext;

/// 应用名（Go 侧 `cmdutil.AppName`）
pub const APP_NAME: &str = "zpack";

/// 子命令的注册顺序（建议列表按此顺序给出）。help 不在内——cobra 的 `IsAvailableCommand`
/// 把框架自带的 help 命令排除在建议之外（实测 `zpack hel` 没有「Did you mean this?」）
const SUGGESTION_ORDER: &[&str] = &[
    "compress",
    "extract",
    "base64",
    "crypto",
    "hash",
    "list",
    "test",
    "info",
    "bench",
    "convert",
    "skill",
    "media",
    "image",
    "audio",
    "ffmpeg",
    "pdf",
    "office",
    "json",
    "burn",
    "ebook",
    "font",
    "qr",
    "rename",
    "subtitle",
    "suggest",
    "completion",
];

/// 「Did you mean」的最大编辑距离（cobra 缺省值）
const SUGGESTION_MIN_DISTANCE: usize = 2;

/// 子命令列表的最小名字填充宽度（cobra `minNamePadding`）
const MIN_NAME_PADDING: usize = 11;

/// 按路径找命令；根命令路径是空串
pub fn find(path: &str) -> Option<&'static CommandSpec> {
    COMMANDS.iter().find(|spec| spec.path == path)
}

/// 直接子命令（按名称排序——cobra 展示时排序）
pub fn children(parent_path: &str) -> Vec<&'static CommandSpec> {
    let prefix = if parent_path.is_empty() {
        String::new()
    } else {
        format!("{parent_path} ")
    };
    COMMANDS
        .iter()
        .filter(|spec| {
            spec.path
                .strip_prefix(&prefix)
                .is_some_and(|rest| !rest.is_empty() && !rest.contains(' '))
        })
        .collect()
}

/// 命令路径（`zpack compress`；根命令就是 `zpack`）
pub fn command_path(spec: &CommandSpec) -> String {
    if spec.path.is_empty() {
        APP_NAME.to_string()
    } else {
        format!("{APP_NAME} {}", spec.path)
    }
}

/// UsageString：Usage 行 + 子命令列表 + Flags 区 + 尾注
pub fn usage_string(spec: &CommandSpec) -> String {
    usage_string_with(spec, true)
}

/// 不带 Flags 区的 UsageString。用在 `zpack help <不存在的话题>` 上：那一刻根命令还没挂上
/// help / version 旗标（cobra 只给正在执行的命令初始化旗标），Usage 模板里就没有 Flags 段
pub fn usage_string_without_flags(spec: &CommandSpec) -> String {
    usage_string_with(spec, false)
}

fn usage_string_with(spec: &CommandSpec, include_flags: bool) -> String {
    let mut out = String::from("Usage:\n  ");
    out.push_str(spec.usage_line);
    let child_list = children(spec.path);
    if !child_list.is_empty() {
        out.push_str("\n\nAvailable Commands:");
        let name_padding = child_list
            .iter()
            .map(|child| child.path.rsplit(' ').next().map_or(0, |name| name.len()))
            .max()
            .unwrap_or(0)
            .max(MIN_NAME_PADDING);
        for child in &child_list {
            let name = child.path.rsplit(' ').next().unwrap_or("");
            out.push_str("\n  ");
            out.push_str(name);
            out.push_str(&" ".repeat(name_padding - name.len() + 1));
            out.push_str(child.short);
        }
    }
    if include_flags && !spec.flag_lines.is_empty() {
        out.push_str("\n\nFlags:\n");
        out.push_str(&spec.flag_lines.join("\n"));
    }
    if !child_list.is_empty() {
        out.push_str(&format!(
            "\n\nUse \"{} [command] --help\" for more information about a command.",
            command_path(spec)
        ));
    }
    out.push('\n');
    out
}

/// `zpack <命令> --help` 打印的全文：详述（或简述）+ 空行 + UsageString
pub fn help_text(spec: &CommandSpec) -> String {
    let description = spec.long.unwrap_or(spec.short);
    let mut out = description.trim_end().to_string();
    out.push_str("\n\n");
    out.push_str(&usage_string(spec));
    out
}

/// Levenshtein 编辑距离（cobra `ld`：按字节、可忽略大小写）
fn levenshtein(left: &str, right: &str) -> usize {
    let left_bytes = left.to_lowercase().into_bytes();
    let right_bytes = right.to_lowercase().into_bytes();
    let mut previous_row: Vec<usize> = (0..=right_bytes.len()).collect();
    for (left_idx, left_byte) in left_bytes.iter().enumerate() {
        let mut current_row = vec![left_idx + 1];
        for (right_idx, right_byte) in right_bytes.iter().enumerate() {
            let substitution_cost = usize::from(left_byte != right_byte);
            let best = (previous_row[right_idx] + substitution_cost)
                .min(previous_row[right_idx + 1] + 1)
                .min(current_row[right_idx] + 1);
            current_row.push(best);
        }
        previous_row = current_row;
    }
    previous_row[right_bytes.len()]
}

/// 未知命令的报错全文（cobra：`Error: unknown command ...` + 建议 + `Run '...' for usage.`）
pub fn unknown_command_error(typed_name: &str) -> String {
    let mut suggestions = Vec::new();
    for name in SUGGESTION_ORDER {
        let lower_name = name.to_lowercase();
        let by_distance = levenshtein(typed_name, name) <= SUGGESTION_MIN_DISTANCE;
        let by_prefix = lower_name.starts_with(&typed_name.to_lowercase());
        if by_distance || by_prefix {
            suggestions.push(*name);
        }
    }
    let mut out = format!(
        "Error: unknown command {} for \"{}\"",
        gotext::quote(typed_name),
        APP_NAME
    );
    if !suggestions.is_empty() {
        out.push_str("\n\nDid you mean this?\n");
        // 每条建议自带换行，所以建议列表与下一行之间有一个空行（cobra 实测输出）
        for suggestion in &suggestions {
            out.push_str(&format!("\t{suggestion}\n"));
        }
    }
    out.push_str(&format!("\nRun '{} --help' for usage.\n", APP_NAME));
    out
}

/// `zpack help <不存在的话题>` 的 stderr 正文（不含开头的过程日志行）：
/// cobra 的 `Printf("Unknown help topic %#q\n")` + 根命令的 UsageString
pub fn unknown_help_topic_error(args: &[String]) -> String {
    let quoted: Vec<String> = args.iter().map(|arg| format!("`{arg}`")).collect();
    let root = find("").expect("根命令必在目录里");
    format!(
        "Unknown help topic [{}]\n{}",
        quoted.join(" "),
        usage_string_without_flags(root)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 每条命令的帮助文本与 Go CLI 的 golden 逐字节一致
    #[test]
    fn help_matches_go_golden() {
        for spec in COMMANDS {
            let golden_name = if spec.path.is_empty() {
                "root".to_string()
            } else {
                spec.path.replace(' ', "_")
            };
            let golden_path = format!(
                "{}/tests/golden/help/{golden_name}.txt",
                env!("CARGO_MANIFEST_DIR")
            );
            let golden = std::fs::read_to_string(&golden_path)
                .unwrap_or_else(|read_err| panic!("{golden_path}: {read_err}"));
            assert_eq!(
                help_text(spec),
                golden,
                "命令帮助与 golden 不一致：{}",
                spec.path
            );
        }
    }

    #[test]
    fn unknown_command_texts() {
        assert_eq!(
            unknown_command_error("frobnicate"),
            "Error: unknown command \"frobnicate\" for \"zpack\"\nRun 'zpack --help' for usage.\n"
        );
        assert_eq!(
            unknown_command_error("foo"),
            "Error: unknown command \"foo\" for \"zpack\"\n\nDid you mean this?\n\tfont\n\nRun 'zpack --help' for usage.\n"
        );
        assert_eq!(
            unknown_command_error("compres"),
            "Error: unknown command \"compres\" for \"zpack\"\n\nDid you mean this?\n\tcompress\n\nRun 'zpack --help' for usage.\n"
        );
    }
}
