//! 宿主 → 桌面壳：收件箱文件与启动参数，与 macOS 的 `openMainApp` / `writeLaunchIntentInbox` 同一套 wire 格式。
//!
//! 收件箱 `%APPDATA%\top.guohub.zpack\pending-launch-intent.json` 是 camelCase 的
//! `{"pageId":…,"hashMode":…,"paths":[…]}`，桌面壳的 `consume_inbox_launch_intent` 以 rename 原子认领；
//! 启动参数 `--page <id> [--hash-mode <m>] -- <paths...>` 由 `parse_launch_intent_from_args` 解析。
//! 两者的接收代码都在桌面壳的公共部分，不分系统。

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::suggest::{estimate_command_line_length, COMMAND_LINE_SAFETY_MARGIN, WINDOWS_COMMAND_LINE_LIMIT};

/// 收件箱文件名（与桌面壳常量 `LAUNCH_INTENT_INBOX_FILE` 同名）
pub const LAUNCH_INTENT_INBOX_FILE: &str = "pending-launch-intent.json";

/// 桌面壳的应用标识（`tauri.conf.json` 的 `identifier`）：收件箱所在目录名
pub const DESKTOP_APP_IDENTIFIER: &str = "top.guohub.zpack";

/// 桌面壳的可执行文件名（安装目录顶层）
pub const DESKTOP_APP_EXE_FILE: &str = "zpack-tauri.exe";

/// 启动参数：页面 ID 的旗标名
pub const FLAG_PAGE: &str = "--page";

/// 启动参数：哈希模式的旗标名（取值 `manifest` / `compute`）
pub const FLAG_HASH_MODE: &str = "--hash-mode";

/// 启动参数：旗标区结束符，其后全是路径
pub const FLAG_END: &str = "--";

/// 交给桌面壳的启动意图（收件箱文件的正文）
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct LaunchIntentPayload {
    #[serde(rename = "pageId")]
    pub page_id: String,
    #[serde(rename = "hashMode", default, skip_serializing_if = "Option::is_none")]
    pub hash_mode: Option<String>,
    #[serde(rename = "paths")]
    pub paths: Vec<String>,
}

impl LaunchIntentPayload {
    /// 序列化成收件箱正文；序列化失败只会得到空串，桌面壳会按无意图处理
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

/// 冷启动怎么把意图交给桌面壳
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchPlan {
    /// 命令行放得下：路径直接走启动参数（桌面壳启动即解析，不依赖收件箱）
    WithArguments(Vec<String>),
    /// 命令行超长：只裸启动，路径全靠收件箱（桌面壳启动时见没有参数意图就读收件箱）
    InboxOnly,
}

/// `--page <id> [--hash-mode <m>] -- <paths...>`（与 macOS `openMainApp` 拼的参数逐字一致）
pub fn launch_arguments(page_id: &str, hash_mode: Option<&str>, paths: &[String]) -> Vec<String> {
    let mut arguments = vec![FLAG_PAGE.to_owned(), page_id.to_owned()];
    if let Some(hash_mode) = hash_mode.filter(|mode| !mode.is_empty()) {
        arguments.push(FLAG_HASH_MODE.to_owned());
        arguments.push(hash_mode.to_owned());
    }
    arguments.push(FLAG_END.to_owned());
    arguments.extend(paths.iter().cloned());
    arguments
}

/// 冷启动的交付方式：拼出的命令行逼近 Windows 上限就只走收件箱
pub fn plan_launch(desktop_app: &Path, page_id: &str, hash_mode: Option<&str>, paths: &[String]) -> LaunchPlan {
    let arguments = launch_arguments(page_id, hash_mode, paths);
    if estimate_command_line_length(desktop_app, &arguments)
        > WINDOWS_COMMAND_LINE_LIMIT - COMMAND_LINE_SAFETY_MARGIN
    {
        return LaunchPlan::InboxOnly;
    }
    LaunchPlan::WithArguments(arguments)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_arguments_mirror_macos_open_main_app() {
        let paths = vec!["C:\\odd\\-dash.pdf".to_owned(), "C:\\odd\\b.pdf".to_owned()];
        assert_eq!(
            launch_arguments("pdf-edit", None, &paths),
            vec!["--page", "pdf-edit", "--", "C:\\odd\\-dash.pdf", "C:\\odd\\b.pdf"]
        );
        assert_eq!(
            launch_arguments("hash", Some("manifest"), &["C:\\work\\SHA256SUMS".to_owned()]),
            vec!["--page", "hash", "--hash-mode", "manifest", "--", "C:\\work\\SHA256SUMS"]
        );
        assert_eq!(launch_arguments("hash", Some(""), &[]), vec!["--page", "hash", "--"], "空哈希模式不拼旗标");
    }

    #[test]
    fn inbox_payload_is_camel_case_and_matches_desktop_fixture() {
        let payload = LaunchIntentPayload {
            page_id: "pdf-edit".to_owned(),
            hash_mode: None,
            paths: vec!["/Users/test/a.pdf".to_owned()],
        };
        assert_eq!(payload.to_json(), r#"{"pageId":"pdf-edit","paths":["/Users/test/a.pdf"]}"#);

        let parsed: LaunchIntentPayload =
            serde_json::from_str(r#"{"pageId":"pdf-edit","hashMode":null,"paths":["/Users/test/a.pdf"]}"#).expect("桌面壳测试夹具形状应能解析");
        assert_eq!(parsed.hash_mode, None);
        assert_eq!(
            LaunchIntentPayload {
                page_id: "hash".to_owned(),
                hash_mode: Some("manifest".to_owned()),
                paths: vec!["/work/SHA256SUMS".to_owned()]
            }
            .to_json(),
            r#"{"pageId":"hash","hashMode":"manifest","paths":["/work/SHA256SUMS"]}"#
        );
    }

    #[test]
    fn plan_launch_switches_to_inbox_only_when_command_line_would_overflow() {
        let desktop_app = Path::new(r"C:\Program Files\zpack\zpack-tauri.exe");
        let short = vec!["C:\\a.zip".to_owned()];
        assert_eq!(
            plan_launch(desktop_app, "extract", None, &short),
            LaunchPlan::WithArguments(vec![
                "--page".to_owned(),
                "extract".to_owned(),
                "--".to_owned(),
                "C:\\a.zip".to_owned()
            ])
        );

        // 600 条长路径拼出来远超 32767 的上限
        let long_paths: Vec<String> = (0..600)
            .map(|idx| format!("C:\\some\\rather\\long\\directory\\name-{idx}\\file-with-a-long-name.bin"))
            .collect();
        assert_eq!(plan_launch(desktop_app, "home", None, &long_paths), LaunchPlan::InboxOnly);
    }
}
