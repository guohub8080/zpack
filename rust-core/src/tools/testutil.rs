//! 命令面单测共用的小件：临时目录、argv、输出文本

use std::path::PathBuf;

use crate::contract::Outcome;

/// 用完即删的临时目录
pub(crate) struct ScratchDir(PathBuf);

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl ScratchDir {
    /// `family` 区分命令面，`name` 区分用例
    pub(crate) fn new(family: &str, name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("zpack-{family}cmd-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建临时目录");
        ScratchDir(dir)
    }

    pub(crate) fn path(&self, name: &str) -> String {
        self.0.join(name).to_string_lossy().into_owned()
    }
}

pub(crate) fn argv(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

/// stdout 的文本（去掉尾部的换行）
pub(crate) fn stdout_text(outcome: &Outcome) -> String {
    String::from_utf8_lossy(&outcome.stdout)
        .trim_end()
        .to_string()
}

/// 失败输出里的 error_info
pub(crate) fn error_text(outcome: &Outcome) -> String {
    assert_eq!(outcome.exit_code, 1, "应当失败: {}", stdout_text(outcome));
    stdout_text(outcome)
        .strip_prefix(r#"{"is_success":false,"error_info":""#)
        .and_then(|rest| rest.strip_suffix(r#""}"#))
        .unwrap_or_else(|| panic!("不是失败信封: {}", stdout_text(outcome)))
        .to_string()
}
