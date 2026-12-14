//! 密码映射表（`--password-table`）：每行「匹配模式=密码」。
//!
//! `golang-core/engine/archive.go` 的 `parsePasswordTable` 的移植——压缩与解压共用：
//! 压缩侧按条目名挑密码加密，解压侧按条目名挑密码解密。错误文案即对外 `error_info`。

use super::glob::path_match;
use crate::contract::gopath;
use crate::contract::gostr::GoStr;
use crate::contract::gotext;

/// 密码表的注释行前缀
const COMMENT_PREFIX: u8 = b'#';

/// 一条密码规则
#[derive(Debug, Clone)]
struct PasswordRule {
    pattern: String,
    password: String,
}

/// 解析后的密码表：按文件名查密码，先命中的规则说了算
#[derive(Debug, Clone)]
pub struct PasswordTable {
    rules: Vec<PasswordRule>,
}

impl PasswordTable {
    /// 解析密码映射文件：`#` 注释、空行忽略；匹配模式为精确文件名或 glob，`*=密码` 兜底
    pub fn parse_file(table_path: &str) -> Result<Self, String> {
        let table_bytes = gopath::read_file(table_path)
            .map_err(|read_err| format!("无法读取密码表: {read_err}"))?;
        let table_text = GoStr::from_bytes(table_bytes);
        let mut rules = Vec::new();
        for (line_idx, raw_line) in table_text
            .split(|&line_byte| line_byte == b'\n')
            .enumerate()
        {
            let line = gotext::trim_space(raw_line);
            if line.is_empty() || line[0] == COMMENT_PREFIX {
                continue;
            }
            // `=` 缺失或落在行首，都不成一条规则
            let equals_idx = line
                .iter()
                .position(|&line_byte| line_byte == b'=')
                .unwrap_or(0);
            if equals_idx < 1 {
                return Err(format!(
                    "密码表第 {} 行格式错误（应为 匹配模式=密码）: {}",
                    line_idx + 1,
                    GoStr::from_bytes(line)
                ));
            }
            let pattern = GoStr::from_bytes(gotext::trim_space(&line[..equals_idx]));
            let password = GoStr::from_bytes(gotext::trim_space(&line[equals_idx + 1..]));
            rules.push(PasswordRule {
                pattern: pattern.lossy_text(),
                password: password.lossy_text(),
            });
        }
        if rules.is_empty() {
            return Err(format!("密码表为空: {table_path}"));
        }
        Ok(PasswordTable { rules })
    }

    /// 按条目名查密码：取文件名部分，精确名或 glob 命中的第一条规则生效；都不中返回 None
    pub fn resolve(&self, entry_name: &GoStr) -> Option<String> {
        let base_name = entry_name
            .iter()
            .rposition(|&name_byte| name_byte == b'/')
            .map_or(entry_name.as_bytes(), |slash_idx| {
                &entry_name[slash_idx + 1..]
            });
        self.rules
            .iter()
            .find(|rule| {
                rule.pattern.as_bytes() == base_name
                    || path_match(rule.pattern.as_bytes(), base_name) == Some(true)
            })
            .map(|rule| rule.password.clone())
    }

    /// `*=密码` 兜底规则的密码：整档单密码的场合（7z / rar 的头加密）拿不到单个条目名时用它
    pub fn wildcard_password(&self) -> Option<String> {
        self.rules
            .iter()
            .find(|rule| rule.pattern == "*")
            .map(|rule| rule.password.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 解析：注释、空行、首尾空白；格式错误与空表的文案；查找顺序
    #[test]
    fn parse_errors_and_lookup() {
        let table_path =
            std::env::temp_dir().join(format!("zpack-passtable-{}", std::process::id()));
        let table_path_text = table_path.to_string_lossy().into_owned();

        std::fs::write(
            &table_path,
            "# 注释\n\n  secret.txt = p1 \n*.doc=p2\n*=fallback\n",
        )
        .unwrap();
        let table = PasswordTable::parse_file(&table_path_text).unwrap();
        assert_eq!(
            table.resolve(&GoStr::from("docs/secret.txt")).as_deref(),
            Some("p1")
        );
        assert_eq!(
            table.resolve(&GoStr::from("a/b/report.doc")).as_deref(),
            Some("p2")
        );
        assert_eq!(
            table.resolve(&GoStr::from("other.bin")).as_deref(),
            Some("fallback")
        );
        assert_eq!(table.wildcard_password().as_deref(), Some("fallback"));
        // 规则按书写顺序生效：glob 在前、精确名在后时，glob 先命中
        std::fs::write(&table_path, "*.txt=first\nsecret.txt=second\n").unwrap();
        let table = PasswordTable::parse_file(&table_path_text).unwrap();
        assert_eq!(
            table.resolve(&GoStr::from("secret.txt")).as_deref(),
            Some("first")
        );

        std::fs::write(&table_path, "good=1\nno-equals-here\n").unwrap();
        assert_eq!(
            PasswordTable::parse_file(&table_path_text).unwrap_err(),
            "密码表第 2 行格式错误（应为 匹配模式=密码）: no-equals-here"
        );
        std::fs::write(&table_path, "=leading\n").unwrap();
        assert_eq!(
            PasswordTable::parse_file(&table_path_text).unwrap_err(),
            "密码表第 1 行格式错误（应为 匹配模式=密码）: =leading"
        );
        std::fs::write(&table_path, "# only comments\n").unwrap();
        assert_eq!(
            PasswordTable::parse_file(&table_path_text).unwrap_err(),
            format!("密码表为空: {table_path_text}")
        );
        assert_eq!(
            PasswordTable::parse_file(&format!("{table_path_text}.missing")).unwrap_err(),
            format!("无法读取密码表: open {table_path_text}.missing: no such file or directory")
        );
        std::fs::remove_file(&table_path).unwrap();
    }
}
