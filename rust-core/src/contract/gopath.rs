//! Go `path/filepath`（Unix 语义）的移植：路径文案必须与 Go CLI 逐字节一致。
//!
//! 不直接用 `std::path`：它的归一化规则与 Go 的 `Clean` 不同（不消解 `..`），
//! 而 `..`、`.`、重复斜杠的处理结果会原样出现在 stdout 的路径字段里。

use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

/// Go `filepath.Clean`：词法归一化（消解 `.`、`..`、重复斜杠；不碰符号链接与文件系统）
pub fn clean(path: &str) -> String {
    String::from_utf8(clean_bytes(path.as_bytes())).expect("路径按字节切分，不产生新的 UTF-8 序列")
}

/// [`clean`] 的字节版（归档条目名可能不是合法 UTF-8）
pub fn clean_bytes(path: &[u8]) -> Vec<u8> {
    if path.is_empty() {
        return b".".to_vec();
    }
    let bytes = path;
    let byte_len = bytes.len();
    let rooted = bytes[0] == b'/';
    let mut out: Vec<u8> = Vec::with_capacity(byte_len);
    let mut read_idx = 0;
    // `out` 里最近一个 `..` 之后的位置（可回退的边界）
    let mut dotdot = 0;
    if rooted {
        out.push(b'/');
        read_idx = 1;
        dotdot = 1;
    }
    while read_idx < byte_len {
        if bytes[read_idx] == b'/' {
            // 空路径元素
            read_idx += 1;
        } else if bytes[read_idx] == b'.' && read_idx + 1 == byte_len {
            // 末尾的 `.` 元素
            read_idx += 1;
        } else if bytes[read_idx] == b'.' && bytes[read_idx + 1] == b'/' {
            // 中间的 `.` 元素
            read_idx += 1;
        } else if bytes[read_idx] == b'.'
            && bytes[read_idx + 1] == b'.'
            && (read_idx + 2 == byte_len || bytes[read_idx + 2] == b'/')
        {
            // `..` 元素：回退到上一个分隔符
            read_idx += 2;
            if out.len() > dotdot {
                // 可以回退
                let mut write_idx = out.len() - 1;
                while write_idx > dotdot && out[write_idx] != b'/' {
                    write_idx -= 1;
                }
                out.truncate(write_idx);
            } else if !rooted {
                // 不能回退且非根路径：保留 `..` 元素
                if !out.is_empty() {
                    out.push(b'/');
                }
                out.push(b'.');
                out.push(b'.');
                dotdot = out.len();
            }
        } else {
            // 真实路径元素
            if (rooted && out.len() != 1) || (!rooted && !out.is_empty()) {
                out.push(b'/');
            }
            while read_idx < byte_len && bytes[read_idx] != b'/' {
                out.push(bytes[read_idx]);
                read_idx += 1;
            }
        }
    }
    if out.is_empty() {
        return b".".to_vec();
    }
    out
}

/// [`join`] 的字节版
pub fn join_bytes(parts: &[&[u8]]) -> Vec<u8> {
    match parts.iter().position(|part| !part.is_empty()) {
        Some(first_idx) => {
            let mut joined = Vec::new();
            for (part_idx, part) in parts[first_idx..].iter().enumerate() {
                if part_idx > 0 {
                    joined.push(b'/');
                }
                joined.extend_from_slice(part);
            }
            clean_bytes(&joined)
        }
        None => Vec::new(),
    }
}

pub fn is_abs(path: &str) -> bool {
    path.starts_with('/')
}

/// Go `filepath.Join`：空元素跳过，其余用 `/` 连接后 Clean；全空返回空串
pub fn join(parts: &[&str]) -> String {
    match parts.iter().position(|part| !part.is_empty()) {
        Some(first_idx) => clean(&parts[first_idx..].join("/")),
        None => String::new(),
    }
}

/// Go `filepath.Abs`：已是绝对路径则 Clean，否则接到当前工作目录后 Clean
pub fn abs(path: &str) -> std::io::Result<String> {
    if is_abs(path) {
        return Ok(clean(path));
    }
    Ok(join(&[&current_dir_go()?, path]))
}

/// Go `os.Getwd`：`$PWD` 指向的就是当前目录时优先用它——保留 shell 给的逻辑路径
/// （macOS 上 `/var` 是 `/private/var` 的符号链接，系统调用给的是物理路径），否则问系统
pub(crate) fn current_dir_go() -> std::io::Result<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(pwd) = std::env::var("PWD")
            && pwd.starts_with('/')
            && let (Ok(dot_info), Ok(pwd_info)) = (std::fs::metadata("."), std::fs::metadata(&pwd))
            && dot_info.dev() == pwd_info.dev()
            && dot_info.ino() == pwd_info.ino()
        {
            return Ok(pwd);
        }
    }
    let working_dir = std::env::current_dir()?;
    Ok(working_dir.to_string_lossy().into_owned())
}

/// Go `filepath.Dir`：最后一个分隔符之前的部分（Clean 过）
pub fn dir(path: &str) -> String {
    let bytes = path.as_bytes();
    let mut search_idx = bytes.len();
    while search_idx > 0 && bytes[search_idx - 1] != b'/' {
        search_idx -= 1;
    }
    clean(&path[..search_idx])
}

/// Go `filepath.Base`：最后一个元素（先去掉尾部斜杠）；空串给 `.`
pub fn base(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    let trimmed = path.trim_end_matches('/');
    let trimmed = if trimmed.is_empty() { path } else { trimmed };
    let bytes = trimmed.as_bytes();
    let mut search_idx = bytes.len();
    while search_idx > 0 && bytes[search_idx - 1] != b'/' {
        search_idx -= 1;
    }
    let last_element = &trimmed[search_idx..];
    if last_element.is_empty() {
        return "/".to_string();
    }
    last_element.to_string()
}

/// Go `filepath.Ext`：最后一个元素里从最后一个 `.` 起的后缀（含点）
pub fn ext(path: &str) -> &str {
    let bytes = path.as_bytes();
    let mut search_idx = bytes.len();
    while search_idx > 0 && bytes[search_idx - 1] != b'/' {
        search_idx -= 1;
        if bytes[search_idx] == b'.' {
            return &path[search_idx..];
        }
    }
    ""
}

/// Go 系统调用错误的文案（`syscall.Errno.Error()`：小写的 strerror 文本）。
/// Rust 的 `io::Error` 文案是 `No such file or directory (os error 2)`，去掉尾巴再小写首字母即得
pub fn go_io_error_text(run_err: &std::io::Error) -> String {
    match run_err.raw_os_error() {
        Some(errno) => {
            let full = run_err.to_string();
            let suffix = format!(" (os error {errno})");
            let trimmed = full.strip_suffix(&suffix).unwrap_or(&full);
            let mut characters = trimmed.chars();
            match characters.next() {
                Some(first) => first.to_lowercase().chain(characters).collect(),
                None => String::new(),
            }
        }
        None => match run_err.kind() {
            // 不是系统调用产出的 EOF：Go 的 `io.ErrUnexpectedEOF` 就叫这个
            std::io::ErrorKind::UnexpectedEof => "unexpected EOF".to_string(),
            _ => run_err.to_string(),
        },
    }
}

/// Go `fs.PathError` 的文案：`<操作> <路径>: <原因>`
pub fn go_path_error(operation: &str, path: &str, run_err: &std::io::Error) -> String {
    format!("{operation} {path}: {}", go_io_error_text(run_err))
}

/// [`go_path_error`] 的字节版（路径来自归档条目名时可能不是合法 UTF-8，文案按有损文本呈现）
pub fn go_path_error_bytes(operation: &str, path: &[u8], run_err: &std::io::Error) -> String {
    format!(
        "{operation} {}: {}",
        super::gostr::decode_lossy(path),
        go_io_error_text(run_err)
    )
}

// ── 文件小件：错误文案与 Go 的 `os` 包逐字一致（这些文案会原样进 error_info）──

/// Go `os.ReadFile`：打开失败报 `open <路径>: ...`，读取失败报 `read <路径>: ...`
pub fn read_file(path: &str) -> Result<Vec<u8>, String> {
    let mut file =
        std::fs::File::open(path).map_err(|open_err| go_path_error("open", path, &open_err))?;
    let mut buffer = Vec::new();
    file.read_to_end(&mut buffer)
        .map_err(|read_err| go_path_error("read", path, &read_err))?;
    Ok(buffer)
}

/// Go `os.WriteFile`：新建或截断写入；权限位受 umask 约束（与 Go 相同）
pub fn write_file(path: &str, data: &[u8], mode: u32) -> Result<(), String> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(mode)
        .open(path)
        .map_err(|open_err| go_path_error("open", path, &open_err))?;
    file.write_all(data)
        .map_err(|write_err| go_path_error("write", path, &write_err))
}

/// Go `os.MkdirAll`：逐级建目录；已存在的是目录则成功，是文件则报 `mkdir <路径>: not a directory`
pub fn mkdir_all(path: &str, mode: u32) -> Result<(), String> {
    mkdir_all_os(OsStr::new(path), mode)
}

/// [`mkdir_all`] 的字节路径版（归档条目名可能不是合法 UTF-8）
pub fn mkdir_all_os(path: &OsStr, mode: u32) -> Result<(), String> {
    if let Ok(info) = std::fs::metadata(path) {
        return if info.is_dir() {
            Ok(())
        } else {
            Err(format!("mkdir {}: not a directory", path.to_string_lossy()))
        };
    }
    // 先保证父目录存在：去掉尾部斜杠后回退到上一个分隔符
    let path_bytes = os_str_bytes(path);
    let mut separator_idx = path_bytes.len() as isize - 1;
    while separator_idx >= 0 && path_bytes[separator_idx as usize] == b'/' {
        separator_idx -= 1;
    }
    while separator_idx >= 0 && path_bytes[separator_idx as usize] != b'/' {
        separator_idx -= 1;
    }
    let parent_end = if separator_idx <= 0 {
        0
    } else {
        separator_idx as usize
    };
    if parent_end > 0 {
        mkdir_all_os(
            &super::gostr::bytes_to_os_string(&path_bytes[..parent_end]),
            mode,
        )?;
    }
    // 权限位受 umask 约束（与 Go 的 os.Mkdir 相同）
    #[cfg(not(unix))]
    let _ = mode;
    let mut dir_builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    dir_builder.mode(mode);
    match dir_builder.create(path) {
        Ok(()) => Ok(()),
        Err(mkdir_err) => {
            // 目标已存在且是目录（并发创建、或 `foo/.` 这类写法）视为成功
            if std::fs::symlink_metadata(path).is_ok_and(|info| info.is_dir()) {
                return Ok(());
            }
            Err(go_path_error_os("mkdir", path, &mkdir_err))
        }
    }
}

/// Go `filepath.Dir`（字节路径版）：最后一个分隔符之前的部分，Clean 过
pub fn dir_os(path: &OsStr) -> OsString {
    let path_bytes = os_str_bytes(path);
    let dir_end = path_bytes
        .iter()
        .rposition(|&path_byte| path_byte == b'/')
        .map_or(0, |sep_idx| sep_idx + 1);
    super::gostr::bytes_to_os_string(&clean_bytes(&path_bytes[..dir_end]))
}

/// Go `fs.PathError` 的文案（字节路径版）：`<操作> <路径>: <原因>`，路径按有损文本呈现
pub fn go_path_error_os(operation: &str, path: &OsStr, run_err: &std::io::Error) -> String {
    format!(
        "{operation} {}: {}",
        path.to_string_lossy(),
        go_io_error_text(run_err)
    )
}

/// `OsStr` 的字节视图：Unix 原样；Windows 按有损文本（这条路上的条目名已是合法 UTF-16）
fn os_str_bytes(path: &OsStr) -> std::borrow::Cow<'_, [u8]> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        std::borrow::Cow::Borrowed(path.as_bytes())
    }
    #[cfg(not(unix))]
    {
        std::borrow::Cow::Owned(path.to_string_lossy().into_owned().into_bytes())
    }
}

/// Go `os.UserHomeDir`：`$HOME` 为空时退回系统查询（查不到返回 None）
pub fn user_home_dir() -> Option<String> {
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() => Some(home),
        _ => std::env::home_dir().and_then(|home| home.into_os_string().into_string().ok()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 用例取自 Go `path/filepath` 文档与 Clean 的实现注释
    #[test]
    fn clean_matches_go() {
        let cases = [
            ("", "."),
            ("abc", "abc"),
            ("abc/def", "abc/def"),
            ("a/b/c", "a/b/c"),
            (".", "."),
            ("..", ".."),
            ("../..", "../.."),
            ("../../abc", "../../abc"),
            ("/abc", "/abc"),
            ("/", "/"),
            ("abc/", "abc"),
            ("abc/def/", "abc/def"),
            ("a/b/c/", "a/b/c"),
            (".", "."),
            ("./", "."),
            ("abc/def", "abc/def"),
            ("abc//def//ghi", "abc/def/ghi"),
            ("//abc", "/abc"),
            ("///abc", "/abc"),
            ("//abc//", "/abc"),
            ("abc//", "abc"),
            ("abc/./def", "abc/def"),
            ("/./abc/def", "/abc/def"),
            ("abc/.", "abc"),
            ("abc/def/ghi/../jkl", "abc/def/jkl"),
            ("abc/def/../ghi/../jkl", "abc/jkl"),
            ("abc/def/..", "abc"),
            ("abc/def/../..", "."),
            ("/abc/def/../..", "/"),
            ("abc/def/../../..", ".."),
            ("/abc/def/../../..", "/"),
            ("abc/def/../../../ghi/jkl/../../../mno", "../../mno"),
            ("/../abc", "/abc"),
            ("a/../b:/../../c", "../c"),
            ("com1:/abc", "com1:/abc"),
        ];
        for (input, want) in cases {
            assert_eq!(clean(input), want, "input={input:?}");
        }
    }

    /// 字节版 Clean / Join 与文本版同源
    #[test]
    fn byte_clean_and_join() {
        assert_eq!(clean_bytes(b""), b".");
        assert_eq!(clean_bytes(b"a//b/./../c"), b"a/c");
        assert_eq!(
            clean_bytes(&[0xff, b'/', b'.', b'/', b'x']),
            &[0xff, b'/', b'x']
        );
        assert_eq!(
            clean_bytes(&[0xff, b'/', b'.', b'x']),
            &[0xff, b'/', b'.', b'x'],
            "`.x` 是真实段"
        );
        assert_eq!(
            join_bytes(&[b"", b"a", &[0xff, b'b']]),
            &[b'a', b'/', 0xff, b'b']
        );
        assert_eq!(join_bytes(&[b"", b""]), b"");
    }

    #[test]
    fn helpers_match_go() {
        assert_eq!(dir("a.txt"), ".");
        assert_eq!(dir("/a/b"), "/a");
        assert_eq!(dir("a/"), "a");
        assert_eq!(dir(""), ".");
        assert_eq!(dir("/"), "/");
        assert_eq!(base(""), ".");
        assert_eq!(base("/"), "/");
        assert_eq!(base("/a/b/"), "b");
        assert_eq!(base("a.txt"), "a.txt");
        assert_eq!(base("///"), "/");
        assert_eq!(ext("a/b.tar.gz"), ".gz");
        assert_eq!(ext("a.b/c"), "");
        assert_eq!(ext(".hidden"), ".hidden");
        assert_eq!(join(&["", "a", "b"]), "a/b");
        assert_eq!(join(&["a", "/b"]), "a/b");
        assert_eq!(join(&["", ""]), "");
        assert_eq!(join(&["/a", "../b"]), "/b");
    }

    /// 文件小件的错误文案与 Go 的 PathError 一致
    #[test]
    fn file_errors_match_go() {
        let missing = read_file("/nonexistent-zpack-probe/file.txt").unwrap_err();
        assert_eq!(
            missing,
            "open /nonexistent-zpack-probe/file.txt: no such file or directory"
        );
        let work_dir = std::env::temp_dir().join(format!("zpack-gopath-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&work_dir);
        assert!(mkdir_all(work_dir.join("a/b/c").to_str().unwrap(), 0o755).is_ok());
        assert!(mkdir_all(work_dir.join("a/b/c").to_str().unwrap(), 0o755).is_ok());
        let file_in_dir = work_dir.join("a/b/c/f.txt").to_str().unwrap().to_string();
        write_file(&file_in_dir, b"x", 0o644).unwrap();
        let as_dir = work_dir.join("a/b/c/f.txt/d").to_str().unwrap().to_string();
        // Go 报的是建失败的那一级——这里是父目录 f.txt（它是个文件）
        assert_eq!(
            mkdir_all(&as_dir, 0o755).unwrap_err(),
            format!("mkdir {file_in_dir}: not a directory")
        );
        assert_eq!(
            mkdir_all(&file_in_dir, 0o755).unwrap_err(),
            format!("mkdir {file_in_dir}: not a directory")
        );
        assert_eq!(read_file(&file_in_dir).unwrap(), b"x");
        let _ = std::fs::remove_dir_all(&work_dir);
    }
}
