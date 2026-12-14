//! `.zpackignore`：gitignore 语义的归档排除规则，`core/zpackignore.go` 的移植。
//!
//! 查找：每个输入目录根部一份（模式相对该目录，只作用于这个输入）+ 当前工作目录一份
//! （全局补充，作用于每个输入）。`.zpackignore` 自身始终排除。
//! 语法：glob 模式 / `#` 注释 / 空行 / `!` 反选 / `/` 前缀根限定 / `/` 后缀目录限定。
//!
//! 比 Go 多做对的一条：Go 把所有输入目录的规则混在一起、对每个输入都生效（`dirA/.zpackignore`
//! 里的 `*.log` 会连带排掉 `dirB` 的日志）；这里各管各的，只有 CWD 那份才是全局的。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::glob::path_match;
use crate::contract::gopath;
use crate::contract::gotext;

/// 归档排除规则文件名
pub const ZPACKIGNORE_FILENAME: &str = ".zpackignore";

/// 一条排除规则
#[derive(Debug, Clone, PartialEq, Eq)]
struct IgnorePattern {
    /// glob 模式（去掉 `!` 与首尾 `/` 后的纯净形式）
    pattern: Vec<u8>,
    /// `!` 前缀：反选（不被排除）
    negate: bool,
    /// `/` 后缀：仅匹配目录
    dir_only: bool,
    /// `/` 前缀：仅匹配根级别
    root_only: bool,
}

/// 一个 `.zpackignore` 的解析结果
#[derive(Debug, Clone, Default)]
pub struct ZpackIgnore {
    patterns: Vec<IgnorePattern>,
}

impl ZpackIgnore {
    /// 解析 `.zpackignore` 内容（按字节——文件名可能不是合法 UTF-8）
    pub fn parse(content: &[u8]) -> Self {
        let mut patterns = Vec::new();
        for raw_line in content.split(|&line_byte| line_byte == b'\n') {
            let line = gotext::trim_space(raw_line);
            if line.is_empty() || line[0] == b'#' {
                continue;
            }
            let mut pattern = IgnorePattern {
                pattern: line.to_vec(),
                negate: false,
                dir_only: false,
                root_only: false,
            };
            if pattern.pattern[0] == b'!' {
                pattern.negate = true;
                pattern.pattern.remove(0);
            }
            if pattern.pattern.last() == Some(&b'/') {
                pattern.dir_only = true;
                pattern.pattern.pop();
            }
            if pattern.pattern.first() == Some(&b'/') {
                pattern.root_only = true;
                pattern.pattern.remove(0);
            }
            if !pattern.pattern.is_empty() {
                patterns.push(pattern);
            }
        }
        ZpackIgnore { patterns }
    }

    /// 相对路径是否被排除。gitignore 语义：从上到下最后一条命中的规则生效（反选可覆盖前面的排除）
    pub fn excludes(&self, relative_path: &[u8], is_dir: bool) -> bool {
        let slash_path: Vec<u8> = relative_path
            .iter()
            .copied()
            .map(|path_byte| if path_byte == b'\\' { b'/' } else { path_byte })
            .collect();
        let mut matched = false;
        for pattern in &self.patterns {
            if pattern.dir_only && !is_dir {
                continue;
            }
            if pattern_match(&slash_path, pattern) {
                matched = !pattern.negate;
            }
        }
        matched
    }

    /// 是否一条规则都没有（空文件 = 没有规则）
    pub fn is_empty(&self) -> bool {
        self.patterns.is_empty()
    }
}

/// 单条模式匹配：根限定模式只匹配路径本身；其余模式匹配路径本身或任意一层的尾部
/// （`*.log` 命中 `a/b/debug.log`）。模式语法非法按不命中算（Go 丢弃 path.Match 的错误）
fn pattern_match(slash_path: &[u8], pattern: &IgnorePattern) -> bool {
    if pattern.root_only {
        return path_match(&pattern.pattern, slash_path) == Some(true);
    }
    let mut start_idx = 0;
    loop {
        if path_match(&pattern.pattern, &slash_path[start_idx..]) == Some(true) {
            return true;
        }
        // 挪到下一个 `/` 之后（路径自身先试，再逐层去掉头部段）
        match slash_path[start_idx..]
            .iter()
            .position(|&path_byte| path_byte == b'/')
        {
            Some(slash_offset) => start_idx += slash_offset + 1,
            None => return false,
        }
    }
}

/// 从目录读取 `.zpackignore`：不存在、读不了或没有规则都返回 None
pub fn load_zpackignore(dir: &Path) -> Option<ZpackIgnore> {
    let content = std::fs::read(dir.join(ZPACKIGNORE_FILENAME)).ok()?;
    let ignore = ZpackIgnore::parse(&content);
    (!ignore.is_empty()).then_some(ignore)
}

/// 一组输入的生效规则：CWD 那份是全局的，各输入目录的那份只管自己
#[derive(Debug, Default)]
pub struct IgnoreSet {
    /// 当前工作目录的 `.zpackignore`（作用于每个输入）
    global: Option<ZpackIgnore>,
    /// 输入目录自己的 `.zpackignore`，键 = 输入目录（绝对路径）
    scoped: Vec<(PathBuf, ZpackIgnore)>,
}

impl IgnoreSet {
    /// 收集一组输入的生效 `.zpackignore`：目录输入取其根部一份，CWD 一份全局补充
    /// （CWD 自己就是输入目录时不重复收）。文件输入不遍历，它的目录规则对它没有作用点
    pub fn load(inputs: &[String]) -> IgnoreSet {
        let current_dir = gopath::current_dir_go()
            .map(PathBuf::from)
            .unwrap_or_default();
        let global = load_zpackignore(&current_dir);
        let mut scoped = Vec::new();
        let mut seen_dirs = HashSet::new();
        for input in inputs {
            let absolute_input = gopath::abs(input).unwrap_or_else(|_| input.clone());
            let Ok(metadata) = std::fs::metadata(&absolute_input) else {
                continue;
            };
            if !metadata.is_dir() {
                continue;
            }
            let input_dir = PathBuf::from(absolute_input);
            if input_dir == current_dir || !seen_dirs.insert(input_dir.clone()) {
                continue;
            }
            if let Some(ignore) = load_zpackignore(&input_dir) {
                scoped.push((input_dir, ignore));
            }
        }
        IgnoreSet { global, scoped }
    }

    /// 条目是否被任一生效规则排除。`input_root` 是正在遍历的输入目录，`relative_path` 是
    /// 条目相对它的路径（`/` 风格）
    pub fn excludes(&self, input_root: &Path, relative_path: &[u8], is_dir: bool) -> bool {
        if self
            .global
            .as_ref()
            .is_some_and(|ignore| ignore.excludes(relative_path, is_dir))
        {
            return true;
        }
        self.scoped
            .iter()
            .filter(|(scoped_dir, _)| scoped_dir == input_root)
            .any(|(_, ignore)| ignore.excludes(relative_path, is_dir))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn excludes(rules: &str, path: &str, is_dir: bool) -> bool {
        ZpackIgnore::parse(rules.as_bytes()).excludes(path.as_bytes(), is_dir)
    }

    /// 注释 / 空行 / 反选 / 目录限定 / 根限定 / 任意层尾部匹配
    #[test]
    fn pattern_semantics() {
        let rules = "# 注释\n\n  dist/  \n*.log\n!important.log\n/build\n";
        assert_eq!(ZpackIgnore::parse(rules.as_bytes()).patterns.len(), 4);
        // `dist/` 只排目录
        assert!(excludes(rules, "dist", true));
        assert!(!excludes(rules, "dist", false));
        // 非根限定：匹配任意一层的尾部
        assert!(excludes(rules, "debug.log", false));
        assert!(excludes(rules, "a/b/debug.log", false));
        // 反选：最后一条命中的规则说了算
        assert!(!excludes(rules, "important.log", false));
        assert!(!excludes(rules, "a/important.log", false));
        // 根限定：只管根级别
        assert!(excludes(rules, "build", false));
        assert!(!excludes(rules, "a/build", false));
        // 模式语法非法按不命中
        assert!(!excludes("[", "x", false));
        assert!(!excludes("", "x", false));
        // 残缺的写法：只有 `!` / `/` 的行不成规则
        assert!(ZpackIgnore::parse(b"!\n/\n!/\n").is_empty());
        // 反斜杠归一（Windows 风格分隔符）
        assert!(excludes("dist/", "a\\dist", true));
    }

    /// 从目录加载 + 作用域：输入目录的规则只管自己，CWD 的规则全局
    #[test]
    fn load_and_scope() {
        let base_dir = std::env::temp_dir().join(format!("zpack-ignore-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base_dir);
        let dir_a = base_dir.join("a");
        let dir_b = base_dir.join("b");
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        std::fs::write(dir_a.join(ZPACKIGNORE_FILENAME), "*.log\n").unwrap();

        let dir_a_text = dir_a.to_string_lossy().into_owned();
        let dir_b_text = dir_b.to_string_lossy().into_owned();
        // 没有全局规则时，a 的规则不作用于 b
        let ignores = IgnoreSet::load(&[dir_a_text.clone(), dir_b_text.clone()]);
        assert!(ignores.excludes(&dir_a, b"x.log", false));
        assert!(!ignores.excludes(&dir_b, b"x.log", false));
        // 文件输入：读不了目录也无妨
        let ignores = IgnoreSet::load(&[format!("{dir_a_text}/nothing.txt")]);
        assert!(ignores.scoped.is_empty());

        std::fs::remove_dir_all(&base_dir).unwrap();
    }
}
