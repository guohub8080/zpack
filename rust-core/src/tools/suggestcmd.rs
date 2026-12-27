//! `zpack suggest` CLI 面：为桌面端万能入口与系统右键菜单（macOS FinderSync / Windows Explorer）
//! 返回基于选中文件/文件夹集合的结构化操作建议（含直跑 CLI 参数模板与 GUI 目标页 ID）。
//!
//! 用法：
//! - `zpack suggest <路径1> [路径2 ...] [--no-probe]`
//! - 支持 `--` 显式结束旗标区（安全接收以 `-` 开头的文件名）
//! - 零输入返回错误信封（exit 1）

use crate::contract::Outcome;
use crate::contract::json::Json;
use crate::suggest::{self, ClassifiedItem, SuggestAction, SuggestPlan};

/// 未提供路径时的用法文案
const USAGE: &str = "用法: zpack suggest <路径...> [--no-probe]";

/// `zpack suggest <路径...> [--no-probe]`
pub fn run_suggest(command_args: &[String]) -> Outcome {
    let mut probe_fs = true;
    let mut paths: Vec<String> = Vec::new();
    let mut after_double_dash = false;

    for token in command_args {
        if !after_double_dash {
            if token == "--" {
                after_double_dash = true;
                continue;
            }
            if token == "--no-probe" {
                probe_fs = false;
                continue;
            }
            if token.starts_with('-') {
                return Outcome::error(format!("未知旗标: {token}（{USAGE}）"));
            }
        }
        paths.push(token.clone());
    }

    if paths.is_empty() {
        return Outcome::error(USAGE);
    }

    let plan = suggest::suggest_paths(&paths, probe_fs);
    Outcome::success_json(&plan_json(&plan))
}

fn plan_json(plan: &SuggestPlan) -> Json {
    Json::object(vec![
        ("kind_label", Json::str(plan.kind_label.clone())),
        ("headline", Json::str(plan.headline.clone())),
        (
            "items",
            Json::Array(plan.items.iter().map(item_json).collect()),
        ),
        (
            "primary",
            Json::Array(plan.primary.iter().map(action_json).collect()),
        ),
        (
            "more",
            Json::Array(plan.more.iter().map(action_json).collect()),
        ),
        (
            "universal",
            Json::Array(plan.universal.iter().map(action_json).collect()),
        ),
    ])
}

fn item_json(item: &ClassifiedItem) -> Json {
    let mut fields = vec![
        ("path", Json::str(item.path.clone())),
        ("is_dir", Json::Bool(item.is_dir)),
        ("exists", Json::Bool(item.exists)),
        ("kind", Json::str(item.kind.as_str())),
        ("kind_name", Json::str(item.kind.display_name())),
        ("detected_by_magic", Json::Bool(item.detected_by_magic)),
    ];
    if !item.extension.is_empty() {
        fields.push(("extension", Json::str(item.extension.clone())));
    }
    Json::object(fields)
}

fn action_json(action: &SuggestAction) -> Json {
    let mut fields = vec![
        ("page_id", Json::str(action.page_id)),
        ("title", Json::str(action.title.clone())),
        ("description", Json::str(action.description.clone())),
        ("mode", Json::str(action.mode.as_str())),
    ];
    if let Some(badge) = action.badge {
        fields.push(("badge", Json::str(badge)));
    }
    if let Some(hash_mode) = action.hash_mode {
        fields.push(("hash_mode", Json::str(hash_mode)));
    }
    if let Some(cli_args) = &action.cli_args {
        fields.push((
            "cli_args",
            Json::Array(cli_args.iter().cloned().map(Json::str).collect()),
        ));
    }
    Json::object(fields)
}

#[cfg(test)]
mod tests {
    use super::super::testutil::{argv, error_text};
    use super::*;

    #[test]
    fn empty_args_and_unknown_flag_fail_cleanly() {
        let outcome = run_suggest(&[]);
        assert_eq!(outcome.exit_code, 1);
        assert_eq!(error_text(&outcome), USAGE);

        let unknown = run_suggest(&argv(&["--bogus", "a.zip"]));
        assert_eq!(unknown.exit_code, 1);
        assert!(error_text(&unknown).contains("未知旗标: --bogus"));
    }

    #[test]
    fn double_dash_accepts_leading_hyphen_filename() {
        let outcome = run_suggest(&argv(&["--no-probe", "--", "-weird.pdf"]));
        assert_eq!(outcome.exit_code, 0);
        let stdout_text = String::from_utf8_lossy(&outcome.stdout);
        assert!(stdout_text.contains("\"is_success\":true"));
        assert!(stdout_text.contains("\"kind\":\"pdf\""));
        assert!(stdout_text.contains("\"page_id\":\"pdf-edit\""));
        assert!(stdout_text.contains("\"mode\":\"direct\""));
    }
}
