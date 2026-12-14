//! 排除规则的 glob 匹配：`internal/cmdutil/glob.go` 的移植，语义对齐 .gitignore 的子集——
//! `*` 单层、`**` 多层、`?` 单字符、`[abc]` 字符集；尾部 `/` 限定目录；不带 `/` 的模式匹配
//! 路径任意一层的名字。
//!
//! 匹配恒在 `/` 坐标系（Go 的 `path.Match`，不是 `filepath.Match`）——Windows 上 `*` 不会
//! 把 `\` 与 `/` 区别对待。

use crate::contract::gotext;

/// Go `path.Match` 的移植：`None` = 模式语法非法（ErrBadPattern）
pub fn path_match(mut pattern: &[u8], mut name: &[u8]) -> Option<bool> {
    'pattern: while !pattern.is_empty() {
        let (star, chunk, rest) = scan_chunk(pattern);
        pattern = rest;
        if star && chunk.is_empty() {
            // 末尾的 `*` 匹配剩余全部，除非其中含 `/`
            return Some(!name.contains(&b'/'));
        }
        // 在当前位置试匹配
        let (matched_rest, matched) = match_chunk(chunk, name).ok()?;
        // 命中且（名字已用尽，或后面还有模式）才前移
        if matched && (matched_rest.is_empty() || !pattern.is_empty()) {
            name = matched_rest;
            continue;
        }
        if star {
            // 带星：在名字上逐字节后移再试（不能跨过 `/`）
            for skip in 0..name.len() {
                if name[skip] == b'/' {
                    break;
                }
                let (matched_rest, matched) = match_chunk(chunk, &name[skip + 1..]).ok()?;
                if matched {
                    // 已是最后一段模式时必须用尽名字
                    if pattern.is_empty() && !matched_rest.is_empty() {
                        continue;
                    }
                    name = matched_rest;
                    continue 'pattern;
                }
            }
        }
        // 判定不匹配之前，把余下模式走一遍语法校验
        while !pattern.is_empty() {
            let (_, chunk, rest) = scan_chunk(pattern);
            pattern = rest;
            match_chunk(chunk, b"").ok()?;
        }
        return Some(false);
    }
    Some(name.is_empty())
}

/// 拆出下一段模式：前导星号、以及到下一个（不在字符集里的）星号为止的块
fn scan_chunk(mut pattern: &[u8]) -> (bool, &[u8], &[u8]) {
    let mut star = false;
    while pattern.first() == Some(&b'*') {
        pattern = &pattern[1..];
        star = true;
    }
    let mut in_range = false;
    let mut idx = 0;
    while idx < pattern.len() {
        match pattern[idx] {
            b'\\' => {
                // 转义掉下一个字节；残缺的转义在 match_chunk 里报非法
                if idx + 1 < pattern.len() {
                    idx += 1;
                }
            }
            b'[' => in_range = true,
            b']' => in_range = false,
            // 字符集外面的星号：本段到此为止
            b'*' if !in_range => return (star, &pattern[..idx], &pattern[idx..]),
            _ => {}
        }
        idx += 1;
    }
    (star, pattern, &[])
}

/// 用一段模式去匹配名字的开头；返回名字的剩余部分与是否命中。
/// 匹配失败后继续走完模式做语法校验（所以错误可以在失败之后才浮出）
fn match_chunk<'a>(mut chunk: &[u8], mut name: &'a [u8]) -> Result<(&'a [u8], bool), ()> {
    let mut failed = false;
    while !chunk.is_empty() {
        failed = failed || name.is_empty();
        match chunk[0] {
            b'[' => {
                let mut rune: i32 = 0;
                if !failed {
                    let (character, width) = decode_rune_lossy(name);
                    rune = character as i32;
                    name = &name[width..];
                }
                chunk = &chunk[1..];
                let negated = chunk.first() == Some(&b'^');
                if negated {
                    chunk = &chunk[1..];
                }
                let mut in_class = false;
                let mut range_count = 0;
                loop {
                    if chunk.first() == Some(&b']') && range_count > 0 {
                        chunk = &chunk[1..];
                        break;
                    }
                    let (low, rest) = get_escaped(chunk)?;
                    chunk = rest;
                    let mut high = low;
                    if chunk.first() == Some(&b'-') {
                        (high, chunk) = get_escaped(&chunk[1..])?;
                    }
                    in_class = in_class || (low <= rune && rune <= high);
                    range_count += 1;
                }
                failed = failed || in_class == negated;
            }
            b'?' => {
                if !failed {
                    failed = name[0] == b'/';
                    let (_, width) = decode_rune_lossy(name);
                    name = &name[width..];
                }
                chunk = &chunk[1..];
            }
            b'\\' => {
                chunk = &chunk[1..];
                if chunk.is_empty() {
                    return Err(());
                }
                // 转义之后的字节按字面量比较
                if !failed {
                    failed = chunk[0] != name[0];
                    name = &name[1..];
                }
                chunk = &chunk[1..];
            }
            literal => {
                if !failed {
                    failed = literal != name[0];
                    name = &name[1..];
                }
                chunk = &chunk[1..];
            }
        }
    }
    Ok((name, !failed))
}

/// `utf8.DecodeRuneInString`：非法字节给出 U+FFFD、前进 1
fn decode_rune_lossy(bytes: &[u8]) -> (char, usize) {
    gotext::decode_rune(bytes).unwrap_or(('\u{fffd}', 1))
}

/// 字符集里取一个码位：空、`-`、`]` 或残缺转义都是非法模式
fn get_escaped(mut chunk: &[u8]) -> Result<(i32, &[u8]), ()> {
    if matches!(chunk.first(), None | Some(b'-') | Some(b']')) {
        return Err(());
    }
    if chunk[0] == b'\\' {
        chunk = &chunk[1..];
        if chunk.is_empty() {
            return Err(());
        }
    }
    let Some((character, width)) = gotext::decode_rune(chunk) else {
        return Err(());
    };
    let rest = &chunk[width..];
    if rest.is_empty() {
        return Err(());
    }
    Ok((character as i32, rest))
}

/// 判断路径是否命中排除模式（相对路径或基名匹配）。
/// 模式示例：`*.bak`（任意层 .bak）、`node_modules/`（目录）、`**/test/**`（深层 test）
pub fn match_glob(rel_path: &str, is_dir: bool, pattern: &str) -> bool {
    let pattern = String::from_utf8_lossy(gotext::trim_space(pattern.as_bytes())).into_owned();
    if pattern.is_empty() {
        return false;
    }
    // 尾部 `/` → 仅匹配目录
    let pattern = match pattern.strip_suffix('/') {
        Some(stripped) if is_dir => stripped,
        Some(_) => return false,
        None => pattern.as_str(),
    };
    // 不含 `/` 的模式：匹配路径任意一层的名字
    if !pattern.contains('/') {
        let base_name = crate::contract::gopath::base(rel_path);
        return glob_match(rel_path, pattern) || glob_match(&base_name, pattern);
    }
    glob_match(rel_path, pattern)
}

/// 任一模式命中即真
pub fn match_any_glob(rel_path: &str, is_dir: bool, patterns: &[String]) -> bool {
    patterns
        .iter()
        .any(|pattern| match_glob(rel_path, is_dir, pattern))
}

/// 简化版路径 glob：`*` 任意非分隔符序列、`**` 任意含分隔符、`?` 单字符、`[...]` 字符集
fn glob_match(rel_path: &str, pattern: &str) -> bool {
    // 先走标准 path.Match（`*`、`?`、`[]`——不含 `**`；恒 `/` 分隔语义）
    if path_match(pattern.as_bytes(), rel_path.as_bytes()) == Some(true) {
        return true;
    }
    // `**` 支持：按段拆开递归匹配
    match_segments(rel_path, pattern)
}

fn match_segments(rel_path: &str, pattern: &str) -> bool {
    let path_parts: Vec<&str> = rel_path.split('/').collect();
    let pattern_parts: Vec<&str> = pattern.split('/').collect();
    match_segments_recursive(&path_parts, &pattern_parts)
}

fn match_segments_recursive(path_parts: &[&str], pattern_parts: &[&str]) -> bool {
    let Some((head, tail_patterns)) = pattern_parts.split_first() else {
        return path_parts.is_empty();
    };
    if *head == "**" {
        // `**` 匹配零或多段
        return (0..=path_parts.len())
            .any(|skip| match_segments_recursive(&path_parts[skip..], tail_patterns));
    }
    let Some((name, tail_parts)) = path_parts.split_first() else {
        return false;
    };
    path_match(head.as_bytes(), name.as_bytes()) == Some(true)
        && match_segments_recursive(tail_parts, tail_patterns)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 对齐 Go `cmdutil.MatchGlob` 的语义：分层、目录限定、任意层匹配
    #[test]
    fn glob_semantics_match_go() {
        assert!(match_glob("dist/out.js", false, "out.js"));
        assert!(match_glob("dist/out.js", false, "*.js"));
        assert!(
            !match_glob("dist/sub/out.js", false, "dist/*"),
            "`*` 不跨层"
        );
        assert!(match_glob("dist/sub/out.js", false, "dist/**"));
        assert!(match_glob("a/test/b/c.txt", false, "**/test/**"));
        assert!(!match_glob("a/test.txt", false, "test/"));
        assert!(match_glob("a/test", true, "test/"));
        assert!(match_glob("debug.log", false, " debug.log "));
        assert!(!match_glob("x", false, "   "));
        assert!(match_glob("a/b.log", false, "a/*.log"));
        assert!(match_glob("photo1.jpg", false, "photo[0-9].jpg"));
        assert!(!match_glob("photox.jpg", false, "photo[0-9].jpg"));
        assert!(match_glob("ab", false, "a?"));
    }

    /// `path.Match` 的边界：尾星不跨分隔符、语法错误、转义、否定字符集
    #[test]
    fn path_match_edges() {
        assert_eq!(path_match(b"*", b"a/b"), Some(false));
        assert_eq!(path_match(b"a*", b"a/b"), Some(false));
        assert_eq!(
            path_match(b"a*b", b"axxbyy"),
            Some(false),
            "末段模式必须用尽名字"
        );
        assert_eq!(path_match(b"a*", b"abc"), Some(true));
        assert_eq!(path_match(b"[", b"a"), None);
        assert_eq!(path_match(b"[]a]", b"a"), None);
        assert_eq!(path_match(b"[^a]", b"b"), Some(true));
        assert_eq!(path_match(b"a\\", b"a"), None);
        assert_eq!(path_match(b"\\*", b"*"), Some(true));
        assert_eq!(path_match(b"", b""), Some(true));
        assert_eq!(path_match(b"", b"a"), Some(false));
        assert_eq!(
            path_match("中[文]".as_bytes(), "中文".as_bytes()),
            Some(true)
        );
        assert_eq!(path_match(b"[a-\xff]", b"z"), None, "非法 UTF-8 的模式");
    }
}
