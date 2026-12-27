//! Go `path/filepath`（Unix 语义）的移植：路径文案必须与 Go CLI 逐字节一致。
//!
//! 不直接用 `std::path`：它的归一化规则与 Go 的 `Clean` 不同（不消解 `..`），
//! 而 `..`、`.`、重复斜杠的处理结果会原样出现在 stdout 的路径字段里。

use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::path::{Component, Prefix};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

/// Go `filepath.Clean`：词法归一化（消解 `.`、`..`、重复斜杠；不碰符号链接与文件系统）
pub fn clean(path: &str) -> String {
    String::from_utf8(clean_bytes(path.as_bytes())).expect("路径按字节切分，不产生新的 UTF-8 序列")
}

/// 是否是路径分隔符：Unix 只有 `/`；Windows 同时认 `/` 与 `\`
#[inline]
fn is_separator(path_byte: u8) -> bool {
    #[cfg(windows)]
    {
        path_byte == b'/' || path_byte == b'\\'
    }
    #[cfg(not(windows))]
    {
        path_byte == b'/'
    }
}

/// Windows 卷前缀长度（`C:`、UNC `\\server\share`、设备前缀 `\\?\C:`）；不是卷前缀返回 0。
/// 只认反斜杠开头的 UNC（不把 Unix 风格的 `//abc` 当成 UNC，保持 `clean("//abc") == "/abc"`）
#[cfg(windows)]
fn windows_volume_len(bytes: &[u8]) -> usize {
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return 2;
    }
    if bytes.len() >= 2 && bytes[0] == b'\\' && bytes[1] == b'\\' {
        // 扩展路径前缀：`\\?\UNC\server\share` / `\\?\C:` / `\\.\...`
        if bytes.len() >= 4 && (bytes[2] == b'?' || bytes[2] == b'.') && bytes[3] == b'\\' {
            if bytes.len() >= 8
                && bytes[2] == b'?'
                && bytes[4..8].eq_ignore_ascii_case(b"UNC\\")
            {
                return unc_share_end(bytes, 8);
            }
            if bytes.len() >= 6 && bytes[4].is_ascii_alphabetic() && bytes[5] == b':' {
                return 6;
            }
            let mut cursor = 4;
            while cursor < bytes.len() && !is_separator(bytes[cursor]) {
                cursor += 1;
            }
            return cursor;
        }
        return unc_share_end(bytes, 2);
    }
    0
}

/// 从 UNC 的主机名起点向后扫完 `server\share`，返回卷前缀结束下标
#[cfg(windows)]
fn unc_share_end(bytes: &[u8], host_start: usize) -> usize {
    let mut cursor = host_start;
    while cursor < bytes.len() && !is_separator(bytes[cursor]) {
        cursor += 1;
    }
    if cursor == host_start || cursor >= bytes.len() {
        return bytes.len();
    }
    // 跳过主机与共享名之间的分隔符
    cursor += 1;
    while cursor < bytes.len() && !is_separator(bytes[cursor]) {
        cursor += 1;
    }
    cursor
}

/// [`clean`] 的字节版（归档条目名可能不是合法 UTF-8）
pub fn clean_bytes(path: &[u8]) -> Vec<u8> {
    if path.is_empty() {
        return b".".to_vec();
    }
    #[cfg(windows)]
    let volume_len = windows_volume_len(path);
    #[cfg(not(windows))]
    let volume_len = 0;

    #[cfg(windows)]
    let separator = if volume_len > 0 || path.contains(&b'\\') {
        b'\\'
    } else {
        b'/'
    };
    #[cfg(not(windows))]
    let separator = b'/';

    let bytes = &path[volume_len..];
    let byte_len = bytes.len();
    let rooted = !bytes.is_empty() && is_separator(bytes[0]);
    let mut out: Vec<u8> = Vec::with_capacity(path.len());
    out.extend_from_slice(&path[..volume_len]);
    let mut read_idx = 0;
    // `out` 里最近一个 `..` 之后的位置（可回退的边界）
    let mut dotdot = volume_len;
    if rooted {
        out.push(separator);
        read_idx = 1;
        dotdot = volume_len + 1;
    }
    while read_idx < byte_len {
        if is_separator(bytes[read_idx]) {
            // 空路径元素
            read_idx += 1;
        } else if bytes[read_idx] == b'.' && read_idx + 1 == byte_len {
            // 末尾的 `.` 元素
            read_idx += 1;
        } else if bytes[read_idx] == b'.' && is_separator(bytes[read_idx + 1]) {
            // 中间的 `.` 元素
            read_idx += 1;
        } else if bytes[read_idx] == b'.'
            && bytes[read_idx + 1] == b'.'
            && (read_idx + 2 == byte_len || is_separator(bytes[read_idx + 2]))
        {
            // `..` 元素：回退到上一个分隔符
            read_idx += 2;
            if out.len() > dotdot {
                // 可以回退
                let mut write_idx = out.len() - 1;
                while write_idx > dotdot && out[write_idx] != separator {
                    write_idx -= 1;
                }
                out.truncate(write_idx);
            } else if !rooted {
                // 不能回退且非根路径：保留 `..` 元素
                if out.len() > volume_len {
                    out.push(separator);
                }
                out.push(b'.');
                out.push(b'.');
                dotdot = out.len();
            }
        } else {
            // 真实路径元素
            if (rooted && out.len() != volume_len + 1) || (!rooted && out.len() > volume_len) {
                out.push(separator);
            }
            while read_idx < byte_len && !is_separator(bytes[read_idx]) {
                out.push(bytes[read_idx]);
                read_idx += 1;
            }
        }
    }
    if out.len() == volume_len {
        #[cfg(windows)]
        let is_unc_or_device = volume_len >= 2 && path[0] == b'\\' && path[1] == b'\\';
        #[cfg(not(windows))]
        let is_unc_or_device = false;
        if !is_unc_or_device {
            out.push(b'.');
        }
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
    if path.starts_with('/') {
        return true;
    }
    #[cfg(windows)]
    {
        let bytes = path.as_bytes();
        let volume_len = windows_volume_len(bytes);
        if volume_len > 0 {
            if bytes.starts_with(b"\\\\") {
                return true;
            }
            return bytes
                .get(volume_len)
                .is_some_and(|&path_byte| is_separator(path_byte));
        }
    }
    false
}

/// Go `filepath.Join`：空元素跳过，其余用 `/` 连接后 Clean；全空返回空串
pub fn join(parts: &[&str]) -> String {
    match parts.iter().position(|part| !part.is_empty()) {
        Some(first_idx) => clean(&parts[first_idx..].join("/")),
        None => String::new(),
    }
}

/// Go `filepath.Abs`：支持 `smb://` / `cifs://` 跨平台解析；已是绝对路径则 Clean，否则接到当前工作目录后 Clean
pub fn abs(path: &str) -> std::io::Result<String> {
    match resolve_smb_uri(path) {
        Ok(Some(mapped)) => return Ok(clean(&mapped)),
        Err(reason) => return Err(std::io::Error::new(std::io::ErrorKind::NotFound, reason)),
        Ok(None) => {}
    }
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
    #[cfg(windows)]
    let volume_len = windows_volume_len(bytes);
    #[cfg(not(windows))]
    let volume_len = 0;

    let mut search_idx = bytes.len();
    while search_idx > volume_len && !is_separator(bytes[search_idx - 1]) {
        search_idx -= 1;
    }
    clean(&path[..search_idx])
}

/// Go `filepath.Base`：最后一个元素（先去掉尾部斜杠）；空串给 `.`
pub fn base(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    #[cfg(windows)]
    let volume_len = windows_volume_len(path.as_bytes());
    #[cfg(not(windows))]
    let volume_len = 0;

    let rest = &path[volume_len..];
    #[cfg(windows)]
    let trimmed = rest.trim_end_matches(['/', '\\']);
    #[cfg(not(windows))]
    let trimmed = rest.trim_end_matches('/');

    if trimmed.is_empty() {
        if rest.is_empty() {
            return ".".to_string();
        }
        #[cfg(windows)]
        if rest.contains('\\') {
            return "\\".to_string();
        }
        return "/".to_string();
    }
    let bytes = trimmed.as_bytes();
    let mut search_idx = bytes.len();
    while search_idx > 0 && !is_separator(bytes[search_idx - 1]) {
        search_idx -= 1;
    }
    trimmed[search_idx..].to_string()
}

/// Go `filepath.Ext`：最后一个元素里从最后一个 `.` 起的后缀（含点）
pub fn ext(path: &str) -> &str {
    let bytes = path.as_bytes();
    #[cfg(windows)]
    let volume_len = windows_volume_len(bytes);
    #[cfg(not(windows))]
    let volume_len = 0;

    let mut search_idx = bytes.len();
    while search_idx > volume_len && !is_separator(bytes[search_idx - 1]) {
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
    #[cfg(not(unix))]
    let _ = mode;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    options.mode(mode);
    let mut file = options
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
    #[cfg(windows)]
    let volume_len = windows_volume_len(&path_bytes);
    #[cfg(not(windows))]
    let volume_len = 0;

    let mut separator_idx = path_bytes.len() as isize - 1;
    while separator_idx >= volume_len as isize && is_separator(path_bytes[separator_idx as usize]) {
        separator_idx -= 1;
    }
    while separator_idx >= volume_len as isize && !is_separator(path_bytes[separator_idx as usize])
    {
        separator_idx -= 1;
    }
    let parent_end = if separator_idx < volume_len as isize || separator_idx == 0 {
        0
    } else if volume_len > 0 && separator_idx as usize == volume_len {
        // `C:\foo` 的父目录是根目录 `C:\`（不能截成相对当前目录的 `C:`）
        volume_len + 1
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
    #[cfg_attr(not(unix), allow(unused_mut))]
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
    #[cfg(windows)]
    let volume_len = windows_volume_len(&path_bytes);
    #[cfg(not(windows))]
    let volume_len = 0;

    let dir_end = path_bytes[volume_len..]
        .iter()
        .rposition(|&path_byte| is_separator(path_byte))
        .map_or(volume_len, |sep_idx| volume_len + sep_idx + 1);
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

// ── 跨平台 SMB / 网络共享协议（`smb://` / `cifs://` / UNC / 远程挂载卷）解析与探测 ──

/// SMB URL 协议头（小写，匹配时不分大小写）
const SMB_SCHEME_PREFIX: &str = "smb://";

/// CIFS URL 协议头（小写，匹配时不分大小写）
const CIFS_SCHEME_PREFIX: &str = "cifs://";

/// Windows `GetDriveTypeW` 返回的网络映射驱动器类型常量（`DRIVE_REMOTE`）
#[cfg(windows)]
const WIN32_DRIVE_REMOTE: u32 = 4;

/// Linux `statfs.f_type`：经典 `smbfs` 魔数
#[cfg(target_os = "linux")]
const LINUX_SMB_SUPER_MAGIC: u32 = 0x0000_517B;

/// Linux `statfs.f_type`：内核 `smb2` / `smb3` 魔数
#[cfg(target_os = "linux")]
const LINUX_SMB2_SUPER_MAGIC: u32 = 0xFE53_4D42;

/// Linux `statfs.f_type`：`cifs` 魔数
#[cfg(target_os = "linux")]
const LINUX_CIFS_SUPER_MAGIC: u32 = 0xFF53_4D42;

/// Linux `statfs.f_type`：`nfs` 魔数
#[cfg(target_os = "linux")]
const LINUX_NFS_SUPER_MAGIC: u32 = 0x0000_6969;

/// 解析后的 `smb://` / `cifs://` 结构（主机名 + 共享名 + 共享内相对子路径段）
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedSmbUri {
    pub host: String,
    pub share: String,
    pub segments: Vec<String>,
}

/// 判断字符串是否为 `smb://` 或 `cifs://` 协议 URI（不分大小写）。
/// 普通以 `smb` 开头的文件名或目录名（如 `smb_backup.zip`、`smb/data.txt`）返回 `false`。
pub fn is_smb_uri(raw: &str) -> bool {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    (bytes.len() >= SMB_SCHEME_PREFIX.len()
        && bytes[..SMB_SCHEME_PREFIX.len()].eq_ignore_ascii_case(SMB_SCHEME_PREFIX.as_bytes()))
        || (bytes.len() >= CIFS_SCHEME_PREFIX.len()
            && bytes[..CIFS_SCHEME_PREFIX.len()]
                .eq_ignore_ascii_case(CIFS_SCHEME_PREFIX.as_bytes()))
}

/// 从 Windows UNC 路径（`\\server\share\...`、`//server/share/...` 或 `\\?\UNC\server\share\...`）提取共享名 `share`。
/// 直接委托标准库 `std::path::{Path, Component, Prefix}` 词法解析，零手写分隔符扫描。
#[cfg(windows)]
pub fn unc_share_name(raw: &str) -> Option<&str> {
    let parsed = Path::new(raw.trim());
    if let Some(Component::Prefix(prefix)) = parsed.components().next()
        && let Prefix::UNC(_, share) | Prefix::VerbatimUNC(_, share) = prefix.kind()
    {
        return share.to_str().filter(|name| !name.is_empty());
    }
    None
}

/// 非 Windows 平台的宿主文件系统不存在 UNC 卷前缀（远程共享挂载于普通 POSIX 目录）
#[cfg(not(windows))]
pub fn unc_share_name(_raw: &str) -> Option<&str> {
    None
}

/// 若路径本身是 Linux GVFS SMB 共享挂载根目录（如 `/run/user/1000/gvfs/smb-share:server=192.168.1.5,share=财务库`），
/// 提取干净的共享目录名（如 `财务库`），避免生成光盘卷标或暂存顶层目录名时带入 `smb-share:server=...` 前缀。
pub fn gvfs_share_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches(['/', '\\']);
    let leaf = base(trimmed);
    parse_gvfs_smb_dir_name(&leaf).map(|(_, share)| share)
}

/// URL 百分号解码（`%20`、UTF-8 多字节序列等）；遇到非十六进制的 `%` 原样保留字节以免误伤合法文件名
fn percent_decode_utf8(input: &str) -> Result<String, String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut cursor = 0;
    while cursor < bytes.len() {
        if bytes[cursor] == b'%'
            && cursor + 2 < bytes.len()
            && let (Some(high), Some(low)) =
                (hex_nibble(bytes[cursor + 1]), hex_nibble(bytes[cursor + 2]))
        {
            out.push((high << 4) | low);
            cursor += 3;
            continue;
        }
        out.push(bytes[cursor]);
        cursor += 1;
    }
    let decoded = String::from_utf8(out)
        .map_err(|_| format!("无效的 SMB 路径（UTF-8 编码错误）: {input}"))?;
    if decoded.contains('\0') {
        return Err(format!("无效的 SMB 路径（含空字节）: {input}"));
    }
    Ok(decoded)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// 解析 `smb://[domain;][user[:pass]@]host[:port]/share[/sub/path...]`
pub fn parse_smb_uri(raw: &str) -> Result<Option<ParsedSmbUri>, String> {
    let trimmed = raw.trim();
    let scheme_len = if trimmed.len() >= SMB_SCHEME_PREFIX.len()
        && trimmed.as_bytes()[..SMB_SCHEME_PREFIX.len()]
            .eq_ignore_ascii_case(SMB_SCHEME_PREFIX.as_bytes())
    {
        SMB_SCHEME_PREFIX.len()
    } else if trimmed.len() >= CIFS_SCHEME_PREFIX.len()
        && trimmed.as_bytes()[..CIFS_SCHEME_PREFIX.len()]
            .eq_ignore_ascii_case(CIFS_SCHEME_PREFIX.as_bytes())
    {
        CIFS_SCHEME_PREFIX.len()
    } else {
        return Ok(None);
    };

    let after_scheme = &trimmed[scheme_len..];
    let Some(slash_pos) = after_scheme.find(['/', '\\']) else {
        return Err(format!(
            "无效的 SMB 路径（缺少共享目录名，应形如 smb://服务器/共享名/...）: {trimmed}"
        ));
    };
    let authority = &after_scheme[..slash_pos];
    let raw_tail = &after_scheme[slash_pos + 1..];

    let host_port = match authority.rfind('@') {
        Some(at_idx) => &authority[at_idx + 1..],
        None => authority,
    };
    let raw_host = if let Some(bracketed) = host_port.strip_prefix('[') {
        let Some(end_bracket) = bracketed.find(']') else {
            return Err(format!("无效的 SMB 服务器 IPv6 地址: {trimmed}"));
        };
        &bracketed[..end_bracket]
    } else {
        match host_port.find(':') {
            Some(colon_idx) => {
                let port_part = &host_port[colon_idx + 1..];
                if !port_part.is_empty() && !port_part.bytes().all(|byte| byte.is_ascii_digit()) {
                    return Err(format!("无效的 SMB 端口号: {trimmed}"));
                }
                &host_port[..colon_idx]
            }
            None => host_port,
        }
    };

    let host = percent_decode_utf8(raw_host.trim())?;
    if host.is_empty() || host.contains(['/', '\\']) {
        return Err(format!("无效的 SMB 路径（缺少服务器地址）: {trimmed}"));
    }

    let mut raw_parts = raw_tail
        .split(['/', '\\'])
        .filter(|part| !part.is_empty());
    let Some(raw_share) = raw_parts.next() else {
        return Err(format!(
            "无效的 SMB 路径（缺少共享目录名，应形如 smb://服务器/共享名/...）: {trimmed}"
        ));
    };
    let share = percent_decode_utf8(raw_share)?;
    if share.is_empty() || share == "." || share == ".." {
        return Err(format!("无效的 SMB 共享目录名: {trimmed}"));
    }

    let mut segments = Vec::new();
    for part in raw_parts {
        let decoded = percent_decode_utf8(part)?;
        if decoded.is_empty() || decoded == "." {
            continue;
        }
        if decoded == ".." {
            if segments.pop().is_none() {
                return Err(format!("SMB 路径越出共享根目录: {trimmed}"));
            }
            continue;
        }
        segments.push(decoded);
    }

    Ok(Some(ParsedSmbUri {
        host,
        share,
        segments,
    }))
}

/// 在已知挂载表 `[(host, share, mount_point)]` 中匹配 `ParsedSmbUri` 并用 `PathBuf::push` 拼接子路径。
/// 若主机名因 IP 与 NetBIOS 名称写法不同未精确命中，且当前系统中仅挂载了**唯一一个**同名 `share`，则自动回退至该唯一共享。
pub fn resolve_smb_against_mounts(
    parsed: &ParsedSmbUri,
    mounts: &[(String, String, PathBuf)],
) -> Option<PathBuf> {
    for (mounted_host, mounted_share, mount_root) in mounts {
        if mounted_host.eq_ignore_ascii_case(&parsed.host)
            && mounted_share.eq_ignore_ascii_case(&parsed.share)
        {
            let mut full = mount_root.clone();
            for segment in &parsed.segments {
                full.push(segment);
            }
            return Some(full);
        }
    }
    let mut unique_share_root: Option<&PathBuf> = None;
    for (_, mounted_share, mount_root) in mounts {
        if mounted_share.eq_ignore_ascii_case(&parsed.share) {
            if unique_share_root.is_some() {
                return None;
            }
            unique_share_root = Some(mount_root);
        }
    }
    if let Some(mount_root) = unique_share_root {
        let mut full = mount_root.clone();
        for segment in &parsed.segments {
            full.push(segment);
        }
        return Some(full);
    }
    None
}

/// 解析挂载源形如 `//[domain;][user@]host[:port]/share[/...]` 或 `\\host\share` 的 `(host, share)`
#[cfg(any(unix, test))]
fn parse_mount_source_host_share(source: &str) -> Option<(String, String)> {
    let stripped = source
        .trim()
        .strip_prefix("//")
        .or_else(|| source.trim().strip_prefix(r"\\"))?;
    let slash_idx = stripped.find(['/', '\\'])?;
    let authority = &stripped[..slash_idx];
    let after_host = &stripped[slash_idx + 1..];
    let host_port = match authority.rfind('@') {
        Some(at_idx) => &authority[at_idx + 1..],
        None => authority,
    };
    let host_raw = if let Some(bracketed) = host_port.strip_prefix('[') {
        let end_idx = bracketed.find(']')?;
        &bracketed[..end_idx]
    } else {
        host_port.split(':').next().unwrap_or(host_port)
    };
    let share_raw = after_host.split(['/', '\\']).find(|seg| !seg.is_empty())?;
    let host = percent_decode_utf8(host_raw).ok()?;
    let share = percent_decode_utf8(share_raw).ok()?;
    if host.is_empty() || share.is_empty() {
        return None;
    }
    Some((host, share))
}

/// 解析 Linux GVFS 目录名（如 `smb-share:server=192.168.1.10,share=docs` 或带 `domain=`、`user=`）的 `(host, share)`
fn parse_gvfs_smb_dir_name(dir_name: &str) -> Option<(String, String)> {
    let body = dir_name.strip_prefix("smb-share:")?;
    let mut server: Option<String> = None;
    let mut share: Option<String> = None;
    for pair in body.split(',') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        match key.trim() {
            "server" => server = percent_decode_utf8(value.trim()).ok(),
            "share" => share = percent_decode_utf8(value.trim()).ok(),
            _ => {}
        }
    }
    match (server, share) {
        (Some(host), Some(share_name)) if !host.is_empty() && !share_name.is_empty() => {
            Some((host, share_name))
        }
        _ => None,
    }
}

/// 解码 Linux `/proc/mounts` 中的八进制转义（如 `\040` → 空格、`\134` → `\`）
#[cfg(any(target_os = "linux", test))]
fn unescape_proc_mount_field(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'\\'
            && idx + 3 < bytes.len()
            && (b'0'..=b'7').contains(&bytes[idx + 1])
            && (b'0'..=b'7').contains(&bytes[idx + 2])
            && (b'0'..=b'7').contains(&bytes[idx + 3])
        {
            let octal = ((bytes[idx + 1] - b'0') << 6)
                | ((bytes[idx + 2] - b'0') << 3)
                | (bytes[idx + 3] - b'0');
            out.push(octal);
            idx += 4;
            continue;
        }
        out.push(bytes[idx]);
        idx += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 将 `ParsedSmbUri` 经 `PathBuf::push` 组装为 Windows 原生 UNC `PathBuf`（`\\host\share\...`）
#[cfg(windows)]
fn build_windows_unc_path(parsed: &ParsedSmbUri) -> PathBuf {
    // Windows UNC 对 IPv6 字面量需改用 `.ipv6-literal.net` 域名映射，常规域名 / IPv4 原样写入
    let host = if parsed.host.contains(':') {
        let ipv6_host = parsed.host.replace(':', "-").replace('%', "s");
        format!("{ipv6_host}.ipv6-literal.net")
    } else {
        parsed.host.clone()
    };
    let mut unc_prefix = OsString::from(r"\\");
    unc_prefix.push(&host);
    let mut buf = PathBuf::from(unc_prefix);
    buf.push(&parsed.share);
    for segment in &parsed.segments {
        buf.push(segment);
    }
    buf
}

/// 将 `smb://` / `cifs://` 跨平台解析为当前系统可直接访问的本地/UNC 路径：
/// - 非 `smb://` / `cifs://` 输入返回 `Ok(None)`（普通文件如 `smb_backup.zip` 原样走常规路径）；
/// - Windows 直接转为 `\\host\share\...`；
/// - macOS 查询 `getfsstat` 已挂载 `smbfs` 卷（兜底 `/Volumes/<share>`），未挂载时给出访达挂载引导；
/// - Linux 查询 `/proc/mounts`（CIFS/SMB3）、GVFS `smb-share:` 与 KDE `kio-fuse`，未挂载时给出挂载引导。
pub fn resolve_smb_uri(raw: &str) -> Result<Option<String>, String> {
    let Some(parsed) = parse_smb_uri(raw)? else {
        return Ok(None);
    };
    let trimmed = raw.trim();

    #[cfg(windows)]
    {
        let _ = trimmed;
        Ok(Some(
            build_windows_unc_path(&parsed)
                .to_string_lossy()
                .into_owned(),
        ))
    }

    #[cfg(target_os = "macos")]
    {
        let mounts = collect_macos_smb_mounts();
        if let Some(resolved) = resolve_smb_against_mounts(&parsed, &mounts) {
            return Ok(Some(resolved.to_string_lossy().into_owned()));
        }
        let volumes_candidate = Path::new("/Volumes").join(&parsed.share);
        if volumes_candidate.exists() && is_network_path(&volumes_candidate) {
            let mut full = volumes_candidate;
            for segment in &parsed.segments {
                full.push(segment);
            }
            return Ok(Some(full.to_string_lossy().into_owned()));
        }
        Err(format!(
            "网络共享 {trimmed} 尚未挂载到本机，请先在访达（⌘K 连接服务器）挂载后再试"
        ))
    }

    #[cfg(target_os = "linux")]
    {
        let mounts = collect_linux_smb_mounts();
        if let Some(resolved) = resolve_smb_against_mounts(&parsed, &mounts) {
            return Ok(Some(resolved.to_string_lossy().into_owned()));
        }
        // 若系统已装 gio 且 gnome-keyring 保存了凭据，静默无交互激活一次 GVFS 挂载后再查
        try_noninteractive_gio_mount_smb(&parsed.host, &parsed.share);
        let refreshed_mounts = collect_linux_smb_mounts();
        if let Some(resolved) = resolve_smb_against_mounts(&parsed, &refreshed_mounts) {
            return Ok(Some(resolved.to_string_lossy().into_owned()));
        }
        Err(format!(
            "网络共享 {trimmed} 尚未挂载到本机，请先在文件管理器中打开该共享，或通过 gio mount / mount.cifs 挂载后再试"
        ))
    }

    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        Err(format!("当前平台暂不支持直接解析 SMB 协议路径: {trimmed}"))
    }
}

#[cfg(target_os = "macos")]
fn collect_macos_smb_mounts() -> Vec<(String, String, PathBuf)> {
    // SAFETY: `getfsstat(NULL, 0, MNT_NOWAIT)` 是只读系统调用，返回当前挂载项总数
    let count = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
    if count <= 0 {
        return Vec::new();
    }
    let capacity = (count as usize).saturating_add(8);
    let mut entries: Vec<libc::statfs> = Vec::with_capacity(capacity);
    let byte_size = capacity.saturating_mul(std::mem::size_of::<libc::statfs>());
    let Ok(buf_bytes) = libc::c_int::try_from(byte_size) else {
        return Vec::new();
    };
    // SAFETY: `entries` 已分配 `capacity` 个 `statfs` 的连续内存，内核最多写入 `buf_bytes` 字节
    let written =
        unsafe { libc::getfsstat(entries.as_mut_ptr(), buf_bytes, libc::MNT_NOWAIT) };
    if written <= 0 {
        return Vec::new();
    }
    let valid_len = (written as usize).min(capacity);
    // SAFETY: 前 `valid_len` 项已由 `getfsstat` 完整填充
    unsafe { entries.set_len(valid_len) };

    let mut mounts = Vec::new();
    for item in &entries {
        let fs_type = c_char_slice_to_str(&item.f_fstypename);
        if !matches!(fs_type, "smbfs" | "cifs") {
            continue;
        }
        let from_name = c_char_slice_to_str(&item.f_mntfromname);
        let on_name = c_char_slice_to_str(&item.f_mntonname);
        if on_name.is_empty() {
            continue;
        }
        if let Some((host, share)) = parse_mount_source_host_share(from_name) {
            mounts.push((host, share, PathBuf::from(on_name)));
        }
    }
    mounts
}

#[cfg(target_os = "macos")]
fn c_char_slice_to_str(buf: &[libc::c_char]) -> &str {
    // SAFETY: `c_char` 与 `u8` 大小对齐完全一致，按字节找 NUL 结尾
    let bytes: &[u8] =
        unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), buf.len()) };
    let end = bytes.iter().position(|&byte| byte == 0).unwrap_or(bytes.len());
    std::str::from_utf8(&bytes[..end]).unwrap_or("")
}

#[cfg(target_os = "linux")]
fn collect_linux_smb_mounts() -> Vec<(String, String, PathBuf)> {
    let mut mounts = Vec::new();
    if let Ok(proc_mounts) = std::fs::read_to_string("/proc/mounts") {
        for line in proc_mounts.lines() {
            let mut cols = line.split_whitespace();
            let (Some(raw_src), Some(raw_target), Some(fs_type)) =
                (cols.next(), cols.next(), cols.next())
            else {
                continue;
            };
            if !matches!(fs_type, "cifs" | "smb3" | "smbfs") {
                continue;
            }
            let src = unescape_proc_mount_field(raw_src);
            let target = unescape_proc_mount_field(raw_target);
            if let Some((host, share)) = parse_mount_source_host_share(&src) {
                mounts.push((host, share, PathBuf::from(target)));
            }
        }
    }

    let mut gvfs_roots: Vec<PathBuf> = Vec::new();
    if let Some(xdg_dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        let xdg_path = PathBuf::from(xdg_dir);
        gvfs_roots.push(xdg_path.join("gvfs"));
        collect_kio_fuse_smb_mounts(&xdg_path, &mut mounts);
    }
    // SAFETY: `geteuid` 无参数只读系统调用，线程安全
    let uid = unsafe { libc::geteuid() };
    let run_user_dir = Path::new("/run/user").join(uid.to_string());
    let run_gvfs = run_user_dir.join("gvfs");
    if !gvfs_roots.contains(&run_gvfs) {
        gvfs_roots.push(run_gvfs);
        collect_kio_fuse_smb_mounts(&run_user_dir, &mut mounts);
    }
    if let Some(home) = user_home_dir() {
        gvfs_roots.push(Path::new(&home).join(".gvfs"));
    }

    for gvfs_root in gvfs_roots {
        let Ok(entries) = std::fs::read_dir(&gvfs_root) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some((host, share)) = parse_gvfs_smb_dir_name(&name) {
                mounts.push((host, share, entry.path()));
            }
        }
    }
    mounts
}

#[cfg(target_os = "linux")]
fn collect_kio_fuse_smb_mounts(runtime_dir: &Path, mounts: &mut Vec<(String, String, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(runtime_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with("kio-fuse-") {
            continue;
        }
        let smb_root = entry.path().join("smb");
        let Ok(host_entries) = std::fs::read_dir(&smb_root) else {
            continue;
        };
        for host_entry in host_entries.flatten() {
            let raw_host_label = host_entry.file_name().to_string_lossy().into_owned();
            let host = match raw_host_label.rfind('@') {
                Some(at_idx) => raw_host_label[at_idx + 1..].to_string(),
                None => raw_host_label,
            };
            let Ok(share_entries) = std::fs::read_dir(host_entry.path()) else {
                continue;
            };
            for share_entry in share_entries.flatten() {
                let share = share_entry.file_name().to_string_lossy().into_owned();
                if !host.is_empty() && !share.is_empty() {
                    mounts.push((host.clone(), share, share_entry.path()));
                }
            }
        }
    }
}

/// 判断字符串路径是否位于网络共享文件系统（支持 `smb://`、Windows UNC / 映射网络盘、macOS 远程挂载、Linux CIFS/SMB/NFS/GVFS）
pub fn is_network_path_str(raw: &str) -> bool {
    if is_smb_uri(raw) {
        return true;
    }
    is_network_path(Path::new(raw.trim()))
}

/// 判断 `Path` 是否位于网络共享文件系统（目标文件尚不存在时自动向上回溯至最近已存在祖先目录判定）
pub fn is_network_path(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    if is_smb_uri(&raw) {
        return true;
    }

    #[cfg(windows)]
    {
        is_windows_network_path(path)
    }

    #[cfg(target_os = "macos")]
    {
        is_macos_network_path(path)
    }

    #[cfg(target_os = "linux")]
    {
        is_linux_network_path(path, &raw)
    }

    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        false
    }
}

#[cfg(windows)]
fn is_windows_network_path(path: &Path) -> bool {
    unsafe extern "system" {
        fn GetDriveTypeW(lp_root_path_name: *const u16) -> u32;
    }

    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    match prefix.kind() {
        Prefix::UNC(_, _) | Prefix::VerbatimUNC(_, _) => true,
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
            is_remote_drive_letter(letter, GetDriveTypeW)
        }
        Prefix::Verbatim(_) | Prefix::DeviceNS(_) => false,
    }
}

#[cfg(windows)]
fn is_remote_drive_letter(letter: u8, get_drive_type: unsafe extern "system" fn(*const u16) -> u32) -> bool {
    let root_wide: [u16; 4] = [
        letter.to_ascii_uppercase() as u16,
        b':' as u16,
        b'\\' as u16,
        0,
    ];
    // SAFETY: `root_wide` 是以 NUL 结尾的合法 `X:\` 根路径，只读查询驱动器类型
    unsafe { get_drive_type(root_wide.as_ptr()) == WIN32_DRIVE_REMOTE }
}

#[cfg(unix)]
fn nearest_existing_ancestor(path: &Path) -> Option<PathBuf> {
    let mut current = Some(path);
    while let Some(candidate) = current {
        if !candidate.as_os_str().is_empty() && std::fs::metadata(candidate).is_ok() {
            return Some(candidate.to_path_buf());
        }
        current = candidate.parent();
    }
    None
}

#[cfg(target_os = "macos")]
fn is_macos_network_path(path: &Path) -> bool {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let Some(existing) = nearest_existing_ancestor(path) else {
        return false;
    };
    let Ok(c_path) = CString::new(existing.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `statfs` 按值清零初始化是合法的 POD 结构
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c_path` 以 NUL 结尾，`stat` 指向可写 `statfs`
    if unsafe { libc::statfs(c_path.as_ptr(), &mut stat) } != 0 {
        return false;
    }
    if (stat.f_flags & (libc::MNT_LOCAL as u32)) == 0 {
        return true;
    }
    let fs_type = c_char_slice_to_str(&stat.f_fstypename);
    matches!(fs_type, "smbfs" | "cifs" | "nfs" | "afpfs" | "webdav")
}

#[cfg(target_os = "linux")]
fn try_noninteractive_gio_mount_smb(host: &str, share: &str) {
    use std::process::{Command, Stdio};
    let share_uri = format!("smb://{host}/{share}");
    let _ = Command::new("gio")
        .args(["mount", &share_uri])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(target_os = "linux")]
fn is_gvfs_or_kio_network_str(text: &str) -> bool {
    text.contains("/gvfs/smb-share:")
        || text.contains("/gvfs/dav:")
        || text.contains("/gvfs/davs:")
        || text.contains("/gvfs/sftp:")
        || text.contains("/gvfs/ftp:")
        || text.contains("/gvfs/afp-volume:")
        || text.contains("/gvfs/nfs:")
        || (text.contains("/kio-fuse-") && text.contains("/smb/"))
}

#[cfg(target_os = "linux")]
fn is_linux_network_path(path: &Path, raw: &str) -> bool {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    if is_gvfs_or_kio_network_str(raw) {
        return true;
    }
    let Some(existing) = nearest_existing_ancestor(path) else {
        return false;
    };
    if let Ok(canon) = std::fs::canonicalize(&existing)
        && is_gvfs_or_kio_network_str(&canon.to_string_lossy())
    {
        return true;
    }
    let Ok(c_path) = CString::new(existing.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `statfs` 按值清零初始化是合法的 POD 结构
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c_path` 以 NUL 结尾，`stat` 指向可写 `statfs`
    if unsafe { libc::statfs(c_path.as_ptr(), &mut stat) } != 0 {
        return false;
    }
    matches!(
        stat.f_type as u32,
        LINUX_SMB_SUPER_MAGIC
            | LINUX_SMB2_SUPER_MAGIC
            | LINUX_CIFS_SUPER_MAGIC
            | LINUX_NFS_SUPER_MAGIC
    )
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
        #[cfg(unix)]
        assert_eq!(
            missing,
            "open /nonexistent-zpack-probe/file.txt: no such file or directory"
        );
        #[cfg(windows)]
        assert!(
            missing.starts_with("open /nonexistent-zpack-probe/file.txt: "),
            "{missing}"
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

    #[cfg(windows)]
    #[test]
    fn windows_drive_and_unc_paths() {
        assert!(is_abs(r"C:\Users\pop"));
        assert!(is_abs("C:/Users/pop"));
        assert!(is_abs(r"\\server\share\dir"));
        assert!(is_abs(r"\\?\D:\work"));
        assert!(!is_abs("C:relative"));
        assert!(!is_abs(r"a\b"));

        assert_eq!(clean(r"C:\a\b\..\c"), r"C:\a\c");
        assert_eq!(clean(r"C:\a\..\.."), r"C:\");
        assert_eq!(clean("C:/a//b/."), r"C:\a\b");
        assert_eq!(clean("C:"), "C:.");
        assert_eq!(clean(r"C:a\.."), "C:.");
        assert_eq!(clean(r"C:a\..\.."), "C:..");
        assert_eq!(clean(r"\\server\share\a\..\b"), r"\\server\share\b");
        assert_eq!(
            clean(r"\\server\share"),
            r"\\server\share",
            "裸 UNC 共享根绝不能误拼尾部点号"
        );
        assert_eq!(clean(r"\\server\share\"), r"\\server\share\");
        assert_eq!(dir(r"\\server\share"), r"\\server\share");
        assert_eq!(dir(r"\\server\share\a.txt"), r"\\server\share\");

        assert_eq!(dir(r"C:\a\b\file.txt"), r"C:\a\b");
        assert_eq!(dir(r"C:\a"), r"C:\");
        assert_eq!(dir(r"C:\"), r"C:\");
        assert_eq!(base(r"C:\Users\pop\holiday photos 2026\"), "holiday photos 2026");
        assert_eq!(base(r"C:\Users\pop\a.txt"), "a.txt");
        assert_eq!(base(r"C:\"), r"\");
        assert_eq!(ext(r"C:\dir.ext\file"), "");
        assert_eq!(ext(r"C:\dir\disc.ISO"), ".ISO");
        assert_eq!(abs(r"C:\Users\pop\disc.iso").unwrap(), r"C:\Users\pop\disc.iso");
        assert_eq!(
            abs("smb://WORKGROUP;alice@192.168.1.10:445/Media/%E7%85%A7%E7%89%87%202026/a.zip")
                .unwrap(),
            r"\\192.168.1.10\Media\照片 2026\a.zip"
        );
        assert!(is_network_path_str(r"\\192.168.1.10\Media\a.zip"));
        assert!(is_network_path_str("//192.168.1.10/Media/a.zip"));
        assert!(is_network_path_str(r"\\?\UNC\192.168.1.10\Media\a.zip"));
        assert!(!is_network_path_str(r"\\?\C:\Users\pop\a.zip"));
        assert_eq!(unc_share_name(r"\\nas\photos\2026"), Some("photos"));
        assert_eq!(unc_share_name("//nas/photos/2026"), Some("photos"));
        assert_eq!(unc_share_name(r"\\?\UNC\nas\photos"), Some("photos"));
        assert_eq!(unc_share_name(r"C:\photos"), None);
    }

    #[test]
    fn smb_uri_parsing_mount_matching_and_smb_prefixed_filenames() {
        // 普通以 smb 开头的文件名或文件夹绝不能被误判为 smb:// 协议
        assert!(!is_smb_uri("smb_backup.zip"));
        assert!(!is_smb_uri("smb-folder/report.pdf"));
        assert!(!is_smb_uri("/Volumes/smb_local/test.iso"));
        assert_eq!(parse_smb_uri("smb_backup.zip").unwrap(), None);
        assert_eq!(resolve_smb_uri("smb_backup.zip").unwrap(), None);

        // 标准与带认证、端口、中文百分号编码的 smb:// / CIFS:// 解析
        let parsed = parse_smb_uri(
            "SMB://CORP;bob:pass@nas.local:445/Public/docs/%E5%90%88%E5%90%8C%201.zip",
        )
        .unwrap()
        .expect("应识别为 SMB URI");
        assert_eq!(parsed.host, "nas.local");
        assert_eq!(parsed.share, "Public");
        assert_eq!(parsed.segments, vec!["docs", "合同 1.zip"]);

        // 模拟 macOS /Volumes 与 Linux GVFS / CIFS 挂载表匹配
        let mounts = vec![
            (
                "nas.local".to_string(),
                "public".to_string(),
                PathBuf::from("/Volumes/Public-1"),
            ),
            (
                "192.168.1.20".to_string(),
                "backup".to_string(),
                PathBuf::from("/run/user/1000/gvfs/smb-share:server=192.168.1.20,share=backup"),
            ),
        ];
        let mac_resolved = resolve_smb_against_mounts(&parsed, &mounts).expect("应命中挂载点");
        assert_eq!(
            mac_resolved,
            PathBuf::from("/Volumes/Public-1")
                .join("docs")
                .join("合同 1.zip")
        );

        assert_eq!(
            parse_mount_source_host_share("//alice@nas.local/Public"),
            Some(("nas.local".to_string(), "Public".to_string()))
        );
        assert_eq!(
            parse_gvfs_smb_dir_name("smb-share:domain=WORK,server=192.168.1.20,share=backup,user=u"),
            Some(("192.168.1.20".to_string(), "backup".to_string()))
        );
        assert_eq!(
            unescape_proc_mount_field(r"/mnt/My\040NAS\040Share"),
            "/mnt/My NAS Share"
        );
    }
}
