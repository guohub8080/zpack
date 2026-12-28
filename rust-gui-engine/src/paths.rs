//! 壳的文件小函数：清单行要的体积、保存位置要不要加序号，都从这里问。
//! 只读不写——写文件的活全在引擎。

#[cfg(windows)]
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf, Prefix};
use std::time::{Duration, Instant};

/// 同名探测最多试到这个序号；都占了就原样返回，交给引擎按「已存在则覆盖」处理
const MAX_UNIQUE_INDEX: u32 = 9999;

/// 网络共享目录深扫最大条目数预算（超过后立即停止递归，界面平顺显示「文件夹」，避免慢速 SMB 卡死统计）
const NETWORK_DEEP_SCAN_MAX_ENTRIES: usize = 5_000;

/// 网络共享目录深扫最大耗时预算
const NETWORK_DEEP_SCAN_TIMEOUT: Duration = Duration::from_millis(1800);

/// SMB URL 协议头
const SMB_SCHEME_PREFIX: &str = "smb://";

/// CIFS URL 协议头
const CIFS_SCHEME_PREFIX: &str = "cifs://";

/// Windows `GetDriveTypeW` 网络映射盘常量（`DRIVE_REMOTE`）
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

/// 一条路径的档案
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct PathInfo {
    /// 原样带回的路径
    pub path: String,
    /// 读不到（不存在 / 没权限）时为 false，原因在 `error`
    pub exists: bool,
    pub is_dir: bool,
    /// 文件的字节数。目录在浅查（`deep` 为假）时为 None——求和要遍历整棵树，另发一次深查
    pub size: Option<u64>,
    pub error: Option<String>,
}

/// 量一批路径（支持自动把 `smb://` / `cifs://` 解析为本机挂载或 Windows UNC 路径）。
/// 浅查只看文件本身（`stat` 一次）；深查把目录树里的常规文件加起来（网络共享目录带耗时与条目数护栏）。
/// 符号链接按它指到的那个算（同 `stat`）；目录树里的符号链接不跟随、不计数
pub fn measure(paths: &[String], deep: bool) -> Vec<PathInfo> {
    paths
        .iter()
        .map(|raw_path| {
            let resolved_path = match normalize_input_path(raw_path) {
                Ok(mapped) => mapped,
                Err(reason) => {
                    return PathInfo {
                        path: raw_path.clone(),
                        exists: false,
                        is_dir: false,
                        size: None,
                        error: Some(reason),
                    };
                }
            };
            let mut info = PathInfo {
                path: resolved_path.clone(),
                exists: false,
                is_dir: false,
                size: None,
                error: None,
            };
            match std::fs::metadata(&resolved_path) {
                Ok(metadata) => {
                    info.exists = true;
                    if metadata.is_dir() {
                        info.is_dir = true;
                        if deep {
                            let is_net = is_network_path_str(&resolved_path);
                            info.size = tree_bytes(Path::new(&resolved_path), is_net);
                        }
                    } else {
                        info.size = Some(metadata.len());
                    }
                }
                Err(error) => info.error = Some(format!("读不到路径：{error}")),
            }
            info
        })
        .collect()
}

/// 目录树里的字节数：只数常规文件；读不了的子树静默跳过。遍历用显式的栈，目录再深也不占调用栈。
/// 当 `bounded_for_network` 为真时，超出条目或时间预算返回 `None`，避免大 NAS 共享目录长时间悬停在「计算中…」
fn tree_bytes(root: &Path, bounded_for_network: bool) -> Option<u64> {
    let started_at = Instant::now();
    let mut visited_entries: usize = 0;
    let mut pending = vec![root.to_path_buf()];
    let mut total = 0u64;
    while let Some(dir) = pending.pop() {
        if bounded_for_network
            && (visited_entries >= NETWORK_DEEP_SCAN_MAX_ENTRIES
                || started_at.elapsed() >= NETWORK_DEEP_SCAN_TIMEOUT)
        {
            return None;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            visited_entries += 1;
            if bounded_for_network
                && (visited_entries >= NETWORK_DEEP_SCAN_MAX_ENTRIES
                    || started_at.elapsed() >= NETWORK_DEEP_SCAN_TIMEOUT)
            {
                return None;
            }
            // DirEntry::metadata 不跟随符号链接：链接本身不是常规文件
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if metadata.is_dir() {
                pending.push(entry.path());
            } else if metadata.is_file() {
                total = total.saturating_add(metadata.len());
            }
        }
    }
    Some(total)
}

/// 同名不覆盖（纯函数版，怎么判「已占」由调用方给）：`out.zip` 已在 → `out 2.zip` → `out 3.zip`…；都没占就原样。
/// 全程经 `std::path::Path` 拆分目录与末段文件名并用 `Path::join` 重新组合，扩展名只看末段最后一个点（点在开头也算）。
pub fn numbered_path(path: &Path, is_taken: impl Fn(&Path) -> bool) -> PathBuf {
    if !is_taken(path) {
        return path.to_path_buf();
    }
    let Some(leaf_os) = path.file_name() else {
        return path.to_path_buf();
    };
    let leaf = leaf_os.to_string_lossy();
    let (stem, extension) = split_leaf_extension(&leaf);
    let parent = path.parent();
    for index in 2..=MAX_UNIQUE_INDEX {
        let numbered_leaf = format!("{stem} {index}{extension}");
        let candidate = match parent {
            Some(dir) if !dir.as_os_str().is_empty() => dir.join(&numbered_leaf),
            _ => PathBuf::from(&numbered_leaf),
        };
        if !is_taken(&candidate) {
            return candidate;
        }
    }
    path.to_path_buf()
}

/// 纯文件名拆成「去掉最后一个扩展名的基名」与「扩展名」；无扩展名时后半为空串
fn split_leaf_extension(leaf: &str) -> (&str, &str) {
    match leaf.rfind('.') {
        Some(dot) => leaf.split_at(dot),
        None => (leaf, ""),
    }
}

/// 判断路径自身是否为 UNC 共享根目录（如 `\\nas\share`、`\\nas\share\`、`//nas/share`、`\\?\UNC\nas\share`）
/// ——直接委托 `std::path::{Path, Component, Prefix}` 词法组件判定，零手写字节扫描。
pub fn is_unc_share_root(path: &str) -> bool {
    let candidate = Path::new(path.trim());
    candidate.has_root()
        && candidate.parent().is_none()
        && matches!(
            candidate.components().next(),
            Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::UNC(_, _) | Prefix::VerbatimUNC(_, _))
        )
}

/// 判断路径自身是否为卷根目录（`/`、`C:\`、`C:/`、`\\nas\share`）
/// ——直接经 `std::path::Path` 的 `has_root() && parent().is_none()` 判定；压缩整个卷根时默认回退到本机桌面避免自包含写回根内。
pub fn is_volume_root(path: &str) -> bool {
    let candidate = Path::new(path.trim());
    candidate.has_root() && candidate.parent().is_none()
}

/// 路径的最后一段（文件名）；根目录返回空串，Windows UNC 共享根（`\\nas\share`）返回共享名 `share`
/// ——全程由 `std::path::{Path, Component, Prefix}` 提取。
pub fn file_name(path: &str) -> &str {
    let parsed = Path::new(path);
    if let Some(name) = parsed.file_name().and_then(|os| os.to_str()) {
        return name;
    }
    if let Some(Component::Prefix(prefix)) = parsed.components().next()
        && let Prefix::UNC(_, share) | Prefix::VerbatimUNC(_, share) = prefix.kind()
        && let Some(share_str) = share.to_str()
    {
        return share_str;
    }
    ""
}

/// 去掉路径末尾多余的分隔符（保留根目录 `/`、Windows 盘符根 `C:\`/`C:/` 以及 UNC 共享根 `\\server\share`）
/// ——全程委托 `std::path::Path::components()` 归一化视图与 `PrefixComponent`，零手写分隔符索引。
pub fn trim_trailing_separator(path: &str) -> &str {
    let parsed = Path::new(path);
    if is_unc_share_root(path)
        && let Some(Component::Prefix(prefix)) = parsed.components().next()
        && let Some(prefix_str) = prefix.as_os_str().to_str()
    {
        return prefix_str;
    }
    parsed.components().as_path().to_str().unwrap_or(path)
}

/// 路径所在的目录（不带尾斜杠）：
/// - 文件直接在根下时保留根 `/`（或 `C:\`）；
/// - UNC 路径 `\\nas\share\a.zip` 的父目录是 `\\nas\share`，裸共享根 `\\nas\share` 自身也返回 `\\nas\share`（绝不截成非法主机名 `\\nas`）；
/// - 没有目录段是当前目录 `.`。
///
/// 全程经 `std::path::Path::parent()` 计算。
pub fn parent_dir(path: &str) -> String {
    let parsed = Path::new(path);
    match parsed.parent() {
        Some(parent) if parent.as_os_str().is_empty() => ".".to_owned(),
        Some(parent) => {
            let parent_text = parent.to_string_lossy();
            trim_trailing_separator(&parent_text).to_owned()
        }
        None if parsed.has_root() => trim_trailing_separator(path).to_owned(),
        None => ".".to_owned(),
    }
}

/// 相对路径按 `base` 目录经 `Path::join` 算成完整路径；已经是绝对/根路径、或 `base` 是当前目录则原样带回
pub fn resolve_beside(path: &str, base: &str) -> String {
    let candidate = Path::new(path);
    if candidate.is_absolute() || candidate.has_root() || base == "." || base.is_empty() {
        return path.to_owned();
    }
    Path::new(base)
        .join(candidate)
        .to_string_lossy()
        .into_owned()
}

/// 桌面目录在英文/macOS/Windows 系统里的缺省名字
const DESKTOP_DIR_NAME: &str = "Desktop";

/// 中文 Linux（如银河麒麟 / Ubuntu 中文版）的 XDG 桌面目录名字
#[cfg(target_os = "linux")]
const ZH_LINUX_DESKTOP_DIR_NAME: &str = "桌面";

/// Kylin 浏览器沙盒拖放临时暂存目录名（位于该目录下的输入在推导默认输出目录时自动回退至本机桌面）
pub const DROP_CACHE_DIR_NAME: &str = ".zpack-drop-cache";

/// 判断路径是否位于 Kylin 浏览器拖放的临时暂存目录内
pub fn is_transient_drop_cache_path(path: &str) -> bool {
    Path::new(path.trim())
        .components()
        .any(|comp| matches!(comp, Component::Normal(name) if name == DROP_CACHE_DIR_NAME))
}

/// 家目录（跨平台标准库 `std::env::home_dir`，找不到回落当前目录）
pub fn home_dir() -> PathBuf {
    std::env::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// 分卷文件名的后缀长度：`.001`
const VOLUME_SUFFIX_LENGTH: usize = 4;

/// 7-Zip 同目录原子替换临时归档前缀（与 `rust-core/src/archive/sevenzwrite.rs` 保持一致）
const SEVENZ_STAGING_PREFIX: &str = ".zpack-7z-out-";

/// 删归档及其分卷（`out.zip`、`out.zip.001`…）——取消压缩时清半成品
pub fn remove_archive_and_volumes(archive: &Path) {
    remove_partial_task_outputs(archive, None);
}

/// 取消任务后清理半成品输出文件、分卷集（`out.zip.001`…）以及关联引擎 PID 留下的 7z 同目录临时产物（`.zpack-7z-out-<pid>-*.7z`）；
/// 仅调用 `remove_file`，绝不误删用户已有目录。
pub fn remove_partial_task_outputs(output: &Path, engine_pid: Option<u32>) {
    let _ = std::fs::remove_file(output);
    let (Some(parent), Some(stem)) = (output.parent(), output.file_name()) else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    let pid_staging_prefix = engine_pid.map(|pid| format!("{SEVENZ_STAGING_PREFIX}{pid}-"));
    for entry in entries.flatten() {
        let name = entry.file_name();
        if is_volume_of(&name, stem) {
            let _ = std::fs::remove_file(entry.path());
            continue;
        }
        if let Some(ref prefix) = pid_staging_prefix
            && let Some(name_text) = name.to_str()
            && name_text.starts_with(prefix)
            && name_text.ends_with(".7z")
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// `name` 是不是 `stem` 的一卷分卷（`out.zip.001`）
fn is_volume_of(name: &std::ffi::OsStr, stem: &std::ffi::OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    let Some(stem) = stem.to_str() else {
        return false;
    };
    name.strip_prefix(stem).is_some_and(|tail| {
        tail.len() == VOLUME_SUFFIX_LENGTH
            && tail.starts_with('.')
            && tail[1..].bytes().all(|byte| byte.is_ascii_digit())
    })
}

/// 桌面目录：Linux 优先解析 XDG `user-dirs.dirs` 与已存在的 `~/桌面`，其余平台用 `~/Desktop`
pub fn desktop_dir() -> PathBuf {
    let home = home_dir();
    #[cfg(target_os = "linux")]
    {
        if let Some(xdg_desktop) = resolve_linux_xdg_desktop_dir(&home)
            && xdg_desktop.is_dir()
        {
            return xdg_desktop;
        }
        let zh_desktop = home.join(ZH_LINUX_DESKTOP_DIR_NAME);
        if zh_desktop.is_dir() {
            return zh_desktop;
        }
        let en_desktop = home.join(DESKTOP_DIR_NAME);
        if en_desktop.is_dir() {
            return en_desktop;
        }
        return zh_desktop;
    }
    #[cfg(not(target_os = "linux"))]
    {
        home.join(DESKTOP_DIR_NAME)
    }
}

#[cfg(target_os = "linux")]
fn resolve_linux_xdg_desktop_dir(home: &Path) -> Option<PathBuf> {
    let config_root = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|val| !val.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    let text = std::fs::read_to_string(config_root.join("user-dirs.dirs")).ok()?;
    for line in text.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("XDG_DESKTOP_DIR=") else {
            continue;
        };
        let unquoted = rest.trim().trim_matches('"');
        if let Some(rel) = unquoted.strip_prefix("$HOME") {
            let mut out = home.to_path_buf();
            for seg in rel.split('/').filter(|s| !s.is_empty()) {
                out.push(seg);
            }
            return Some(out);
        }
        if unquoted.starts_with('/') {
            return Some(PathBuf::from(unquoted));
        }
    }
    None
}

// ── 跨平台 `smb://` / `cifs://` 路径解析与网络共享存储位置探测 ──

/// 解析后的 `smb://` / `cifs://` 结构
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedSmbUri {
    pub host: String,
    pub share: String,
    pub segments: Vec<String>,
}

/// 前端提示条与默认落点推导用的存储位置摘要
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageLocationInfo {
    /// 输入中是否含有 SMB / NFS / 远程挂载路径
    pub has_network: bool,
    /// 首项是否为卷根目录（如 `\\nas\share`、`D:\`、`/`），此时压缩默认落点回退至本机桌面
    pub root_fallback_to_desktop: bool,
    /// 默认输出目录是否位于网络共享上
    pub default_out_is_network: bool,
    /// 默认输出目录完整路径
    pub default_out_dir: String,
    /// 本机桌面目录（供前端一键切回本机目录）
    pub desktop_dir: String,
}

/// 判断字符串是否为 `smb://` 或 `cifs://` 协议路径（不分大小写；普通 `smb_xxx.zip` 文件名返回 `false`）
pub fn is_smb_uri(raw: &str) -> bool {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    (bytes.len() >= SMB_SCHEME_PREFIX.len()
        && bytes[..SMB_SCHEME_PREFIX.len()].eq_ignore_ascii_case(SMB_SCHEME_PREFIX.as_bytes()))
        || (bytes.len() >= CIFS_SCHEME_PREFIX.len()
            && bytes[..CIFS_SCHEME_PREFIX.len()]
                .eq_ignore_ascii_case(CIFS_SCHEME_PREFIX.as_bytes()))
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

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
        .map_err(|_| format!("无效的 SMB 路径（UTF-8 编码错误）：{input}"))?;
    if decoded.contains('\0') {
        return Err(format!("无效的 SMB 路径（含空字节）：{input}"));
    }
    Ok(decoded)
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
            "无效的 SMB 路径（缺少共享目录名，应形如 smb://服务器/共享名/...）：{trimmed}"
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
            return Err(format!("无效的 SMB 服务器 IPv6 地址：{trimmed}"));
        };
        &bracketed[..end_bracket]
    } else {
        match host_port.find(':') {
            Some(colon_idx) => {
                let port_part = &host_port[colon_idx + 1..];
                if !port_part.is_empty() && !port_part.bytes().all(|byte| byte.is_ascii_digit()) {
                    return Err(format!("无效的 SMB 端口号：{trimmed}"));
                }
                &host_port[..colon_idx]
            }
            None => host_port,
        }
    };

    let host = percent_decode_utf8(raw_host.trim())?;
    if host.is_empty() || host.contains(['/', '\\']) {
        return Err(format!("无效的 SMB 路径（缺少服务器地址）：{trimmed}"));
    }

    let mut raw_parts = raw_tail.split(['/', '\\']).filter(|part| !part.is_empty());
    let Some(raw_share) = raw_parts.next() else {
        return Err(format!(
            "无效的 SMB 路径（缺少共享目录名，应形如 smb://服务器/共享名/...）：{trimmed}"
        ));
    };
    let share = percent_decode_utf8(raw_share)?;
    if share.is_empty() || share == "." || share == ".." {
        return Err(format!("无效的 SMB 共享目录名：{trimmed}"));
    }

    let mut segments = Vec::new();
    for part in raw_parts {
        let decoded = percent_decode_utf8(part)?;
        if decoded.is_empty() || decoded == "." {
            continue;
        }
        if decoded == ".." {
            if segments.pop().is_none() {
                return Err(format!("SMB 路径越出共享根目录：{trimmed}"));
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

/// 在挂载表中匹配 `(host, share)` 并用 `PathBuf::push` 拼接子路径；
/// 若主机名因 IP / NetBIOS 名称差异未命中且系统当前仅挂载了唯一同名 `share`，则回退至该唯一共享。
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

#[cfg(any(target_os = "linux", test))]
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

#[cfg(windows)]
fn build_windows_unc_path(parsed: &ParsedSmbUri) -> PathBuf {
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

/// 跨平台解析 `smb://` / `cifs://` 路径；非此类协议路径返回 `Ok(None)`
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
        let share_uri = format!("smb://{}/{}", parsed.host, parsed.share);
        let _ = std::process::Command::new("gio")
            .args(["mount", &share_uri])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        let refreshed = collect_linux_smb_mounts();
        if let Some(resolved) = resolve_smb_against_mounts(&parsed, &refreshed) {
            return Ok(Some(resolved.to_string_lossy().into_owned()));
        }
        Err(format!(
            "网络共享 {trimmed} 尚未挂载到本机，请先在文件管理器打开该共享，或通过 gio mount / mount.cifs 挂载后再试"
        ))
    }

    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        Err(format!("当前平台暂不支持直接解析 SMB 协议路径：{trimmed}"))
    }
}

/// 统一规范化输入路径：若为 `smb://` / `cifs://` 先解析为宿主路径，再安全修剪尾部分隔符
pub fn normalize_input_path(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if let Some(mapped) = resolve_smb_uri(trimmed)? {
        return Ok(trim_trailing_separator(&mapped).to_owned());
    }
    Ok(trim_trailing_separator(trimmed).to_owned())
}

#[cfg(target_os = "macos")]
fn collect_macos_smb_mounts() -> Vec<(String, String, PathBuf)> {
    // SAFETY: 只读查询当前挂载文件系统总数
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
    // SAFETY: `entries` 分配了 `buf_bytes` 连续空间供内核写入
    let written = unsafe { libc::getfsstat(entries.as_mut_ptr(), buf_bytes, libc::MNT_NOWAIT) };
    if written <= 0 {
        return Vec::new();
    }
    let valid_len = (written as usize).min(capacity);
    // SAFETY: 前 `valid_len` 项已由 `getfsstat` 初始化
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
    // SAFETY: `c_char` 与 `u8` 布局等宽，按字节查找 NUL 终结符
    let bytes: &[u8] = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), buf.len()) };
    let end = bytes
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(bytes.len());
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
    // SAFETY: `geteuid` 无参数只读系统调用
    let uid = unsafe { libc::geteuid() };
    let run_user_dir = Path::new("/run/user").join(uid.to_string());
    let run_gvfs = run_user_dir.join("gvfs");
    if !gvfs_roots.contains(&run_gvfs) {
        gvfs_roots.push(run_gvfs);
        collect_kio_fuse_smb_mounts(&run_user_dir, &mut mounts);
    }
    gvfs_roots.push(home_dir().join(".gvfs"));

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
        if !entry.file_name().to_string_lossy().starts_with("kio-fuse-") {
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

/// 判断字符串路径是否位于网络共享文件系统（`smb://`、Windows UNC / 映射网络盘、macOS 远程卷、Linux CIFS/SMB/NFS/GVFS）
pub fn is_network_path_str(raw: &str) -> bool {
    if is_smb_uri(raw) {
        return true;
    }
    is_network_path(Path::new(raw.trim()))
}

/// 判断 `Path` 是否位于网络共享文件系统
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
fn is_remote_drive_letter(
    letter: u8,
    get_drive_type: unsafe extern "system" fn(*const u16) -> u32,
) -> bool {
    let root_wide: [u16; 4] = [
        letter.to_ascii_uppercase() as u16,
        b':' as u16,
        b'\\' as u16,
        0,
    ];
    // SAFETY: `root_wide` 是以 NUL 结尾的 `X:\` 根路径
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
    // SAFETY: `statfs` 为 POD 结构
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c_path` 以 NUL 结尾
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
    // SAFETY: `statfs` 为 POD 结构
    let mut stat: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c_path` 以 NUL 结尾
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

/// 综合评估一批输入的存储属性与安全默认落点（供压缩 / 解压 / 刻录页展示 SMB 提示与一键切本机目录）
pub fn inspect_storage_location(paths: &[String]) -> StorageLocationInfo {
    let desktop = desktop_dir().to_string_lossy().into_owned();
    let normalized: Vec<String> = paths
        .iter()
        .map(|raw| {
            normalize_input_path(raw).unwrap_or_else(|_| trim_trailing_separator(raw).to_owned())
        })
        .filter(|item| !item.is_empty())
        .collect();
    let has_network = normalized.iter().any(|item| is_network_path_str(item));
    let Some(first) = normalized.first() else {
        return StorageLocationInfo {
            has_network,
            root_fallback_to_desktop: false,
            default_out_is_network: false,
            default_out_dir: String::new(),
            desktop_dir: desktop,
        };
    };
    let root_fallback = is_volume_root(first) || is_transient_drop_cache_path(first);
    let default_out_dir = if root_fallback {
        desktop.clone()
    } else {
        parent_dir(first)
    };
    let default_out_is_network =
        !default_out_dir.is_empty() && is_network_path_str(&default_out_dir);
    StorageLocationInfo {
        has_network,
        root_fallback_to_desktop: root_fallback,
        default_out_is_network,
        default_out_dir,
        desktop_dir: desktop,
    }
}

/// 批量重命名等场景从路径列表展开文件夹时的默认最大文件数预算（防止误拖根目录卡死界面）
pub const DEFAULT_COLLECT_MAX_FILES: usize = 5_000;

/// 显式覆盖 Debug 日志目录的环境变量（与 `rust-cli/src/debuglog.rs` 完全同源）
const DEBUG_DIR_ENV: &str = "ZPACK_DEBUG_DIR";

/// 默认 Debug 子目录名
const DEBUG_DIR_NAME: &str = "Debug";

/// 路径集合展开为普通文件清单的结果（供批量重命名等支持拖入文件夹的工具页复用）
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectedFiles {
    pub files: Vec<String>,
    pub expanded_dir_count: usize,
    pub truncated: bool,
}

fn is_ignored_system_junk_name(name: &str) -> bool {
    name.starts_with("._")
        || name.eq_ignore_ascii_case(".DS_Store")
        || name.eq_ignore_ascii_case("Thumbs.db")
        || name.eq_ignore_ascii_case("desktop.ini")
        || name.eq_ignore_ascii_case("__MACOSX")
}

/// 将用户拖入或选中的路径列表展开为普通文件列表：
/// - 普通文件原样保留；
/// - 文件夹展开其内部普通文件（`recursive = true` 时递归扫描子文件夹），自动跳过系统垃圾文件与符号链接；
/// - 按目录与文件名确定性排序并去重，超出 `max_files` 时置 `truncated = true`。
pub fn collect_files_from_paths(
    raw_paths: &[String],
    recursive: bool,
    max_files: usize,
) -> CollectedFiles {
    let limit = max_files.max(1);
    let mut files = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut expanded_dir_count = 0usize;
    let mut truncated = false;

    for raw in raw_paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let normalized = normalize_input_path(trimmed)
            .unwrap_or_else(|_| trim_trailing_separator(trimmed).to_owned());
        let path = PathBuf::from(&normalized);
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            expanded_dir_count += 1;
            collect_dir_files(
                &path,
                recursive,
                limit,
                &mut files,
                &mut seen,
                &mut truncated,
            );
            if truncated {
                break;
            }
        } else if meta.is_file() {
            let text = path.to_string_lossy().into_owned();
            if seen.insert(text.clone()) {
                if files.len() >= limit {
                    truncated = true;
                    break;
                }
                files.push(text);
            }
        }
    }

    CollectedFiles {
        files,
        expanded_dir_count,
        truncated,
    }
}

fn collect_dir_files(
    dir: &Path,
    recursive: bool,
    limit: usize,
    out: &mut Vec<String>,
    seen: &mut std::collections::HashSet<String>,
    truncated: &mut bool,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut sorted_entries: Vec<(String, PathBuf)> = entries
        .flatten()
        .map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            (name, entry.path())
        })
        .collect();
    sorted_entries.sort_by_key(|entry| entry.0.to_lowercase());

    let mut subdirs: Vec<PathBuf> = Vec::new();
    for (name, path) in sorted_entries {
        if is_ignored_system_junk_name(&name) {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            if recursive {
                subdirs.push(path);
            }
        } else if meta.is_file() {
            let text = path.to_string_lossy().into_owned();
            if seen.insert(text.clone()) {
                if out.len() >= limit {
                    *truncated = true;
                    return;
                }
                out.push(text);
            }
        }
    }

    for subdir in subdirs {
        if *truncated {
            return;
        }
        collect_dir_files(&subdir, recursive, limit, out, seen, truncated);
    }
}

/// 判断路径是否位于 macOS `.app/Contents/...` 已签名应用包内部（绝不可往签名包内写文件）
fn is_inside_macos_app_bundle(dir: &Path) -> bool {
    let components: Vec<String> = dir
        .components()
        .filter_map(|component| match component {
            Component::Normal(segment) => Some(segment.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    components
        .windows(2)
        .any(|pair| pair[0].ends_with(".app") && pair[1] == "Contents")
}

fn ensure_writable_debug_dir(dir: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".zpack-debug-probe-{}", std::process::id()));
    match std::fs::File::create(&probe) {
        Ok(file) => {
            drop(file);
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn fallback_user_debug_dir() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME")?;
        Some(
            PathBuf::from(home)
                .join("Library")
                .join("Logs")
                .join("zpack")
                .join(DEBUG_DIR_NAME),
        )
    }
    #[cfg(target_os = "windows")]
    {
        let base = std::env::var_os("LOCALAPPDATA").or_else(|| std::env::var_os("APPDATA"))?;
        Some(PathBuf::from(base).join("zpack").join(DEBUG_DIR_NAME))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(state_home) =
            std::env::var_os("XDG_STATE_HOME").filter(|value| !value.is_empty())
        {
            return Some(PathBuf::from(state_home).join("zpack").join(DEBUG_DIR_NAME));
        }
        let home = std::env::var_os("HOME")?;
        Some(
            PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("zpack")
                .join(DEBUG_DIR_NAME),
        )
    }
}

/// 解析与 `rust-cli/src/debuglog.rs` 完全一致的可写 `Debug/` 目录（并确保目录已创建，便于设置页一键打开）：
/// 1. 显式环境变量 `ZPACK_DEBUG_DIR`；
/// 2. CLI 二进制所在目录同级 `Debug/`（自动跳过 macOS 已签名 `.app/Contents/`）；
/// 3. 平台用户日志/数据目录兜底（macOS `~/Library/Logs/zpack/Debug`、Windows `%LOCALAPPDATA%\zpack\Debug`、Linux `~/.local/share/zpack/Debug`）。
pub fn resolve_debug_dir_for_engine(engine_exe: Option<&Path>) -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var(DEBUG_DIR_ENV) {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            let candidate = PathBuf::from(trimmed);
            if ensure_writable_debug_dir(&candidate) {
                return Some(candidate);
            }
            return None;
        }
    }

    if let Some(cli_path) = engine_exe
        && let Some(cli_dir) = cli_path.parent()
        && !cli_dir.as_os_str().is_empty()
        && !is_inside_macos_app_bundle(cli_dir)
    {
        let beside_cli = cli_dir.join(DEBUG_DIR_NAME);
        if ensure_writable_debug_dir(&beside_cli) {
            return Some(beside_cli);
        }
    }

    let fallback = fallback_user_debug_dir()?;
    ensure_writable_debug_dir(&fallback).then_some(fallback)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// 一个用例一个草稿目录；名字带进程号与序号——并行的用例各写各的
    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            static NEXT_ID: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "zpack-files-{}-{}",
                std::process::id(),
                NEXT_ID.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("建目录");
            Scratch(dir)
        }

        fn path(&self, relative: &str) -> PathBuf {
            self.0.join(relative)
        }

        fn write(&self, relative: &str, bytes: &[u8]) -> PathBuf {
            let path = self.path(relative);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("建父目录");
            }
            std::fs::write(&path, bytes).expect("写文件");
            path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn text(path: &Path) -> String {
        path.to_string_lossy().into_owned()
    }

    /// 一条读得到的路径的档案
    fn info(path: &Path, is_dir: bool, size: Option<u64>) -> PathInfo {
        PathInfo {
            path: text(path),
            exists: true,
            is_dir,
            size,
            error: None,
        }
    }

    #[test]
    fn shallow_measure_reports_files_and_leaves_directories_unsized() {
        let scratch = Scratch::new();
        let file = scratch.write("a.bin", b"12345");
        let folder = scratch.path("folder");
        std::fs::create_dir_all(folder.join("inner")).expect("建子目录");
        std::fs::write(folder.join("inner/deep.bin"), b"1234567890").expect("写子目录里的文件");
        let missing = scratch.path("nope.bin");

        let infos = measure(&[text(&file), text(&folder), text(&missing)], false);
        assert_eq!(infos[0], info(&file, false, Some(5)));
        assert_eq!(infos[1], info(&folder, true, None), "浅查不遍历目录");
        assert!(!infos[2].exists);
        assert!(
            infos[2]
                .error
                .as_deref()
                .is_some_and(|error| error.starts_with("读不到路径：")),
            "读不到要说原因：{:?}",
            infos[2].error
        );
    }

    #[test]
    fn deep_measure_sums_the_whole_tree() {
        let scratch = Scratch::new();
        scratch.write("tree/a.bin", b"1234567890");
        scratch.write("tree/deep/b.bin", b"12345");
        let folder = scratch.path("tree");

        let infos = measure(&[text(&folder)], true);
        assert_eq!(infos[0], info(&folder, true, Some(15)));
    }

    #[cfg(unix)]
    #[test]
    fn deep_measure_does_not_follow_symlinks() {
        let scratch = Scratch::new();
        scratch.write("tree/a.bin", b"12345");
        let outside = scratch.write("outside.bin", b"12345678901234567890");
        std::os::unix::fs::symlink(&outside, scratch.path("tree/link.bin")).expect("建符号链接");
        let folder = scratch.path("tree");

        let infos = measure(&[text(&folder)], true);
        assert_eq!(
            infos[0],
            info(&folder, true, Some(5)),
            "链接指到的文件不算进这棵树"
        );
    }

    #[test]
    fn numbered_path_appends_a_number_before_the_extension() {
        let taken: std::collections::HashSet<PathBuf> = ["out.zip", "out 2.zip", "out 3.zip"]
            .iter()
            .map(PathBuf::from)
            .collect();
        let is_taken = |path: &Path| taken.contains(path);
        assert_eq!(
            numbered_path(Path::new("free.zip"), is_taken),
            PathBuf::from("free.zip")
        );
        assert_eq!(
            numbered_path(Path::new("out.zip"), is_taken),
            PathBuf::from("out 4.zip")
        );
        assert_eq!(
            numbered_path(Path::new("out.tar.gz"), |path| path
                == Path::new("out.tar.gz")),
            PathBuf::from("out.tar 2.gz")
        );
        assert_eq!(
            numbered_path(Path::new("noext"), |path| path == Path::new("noext")),
            PathBuf::from("noext 2")
        );
    }

    #[test]
    fn numbered_path_gives_up_after_the_last_index() {
        assert_eq!(
            numbered_path(Path::new("out.zip"), |_| true),
            PathBuf::from("out.zip")
        );
    }

    #[test]
    fn extension_starts_at_the_last_dot_of_the_file_name() {
        assert_eq!(split_leaf_extension("out.tar.gz"), ("out.tar", ".gz"));
        assert_eq!(split_leaf_extension("out"), ("out", ""));
        assert_eq!(split_leaf_extension(".bashrc"), ("", ".bashrc"));
        assert_eq!(
            numbered_path(Path::new("/a/.bashrc"), |candidate| {
                candidate == Path::new("/a/.bashrc")
            }),
            Path::new("/a").join(" 2.bashrc")
        );
    }

    /// 文件名与所在目录的拆法：不带尾斜杠、根下是 `/`、没有目录段是 `.`
    #[test]
    fn names_and_parents_split_like_filepath() {
        assert_eq!(file_name("/tmp/work/a.zip"), "a.zip");
        assert_eq!(file_name("a.zip"), "a.zip");
        assert_eq!(file_name("/"), "");
        assert_eq!(parent_dir("/tmp/work/a.zip"), "/tmp/work");
        assert_eq!(parent_dir("/a.zip"), "/");
        assert_eq!(parent_dir("a.zip"), ".");
        assert_eq!(trim_trailing_separator("/Users/me/dir/"), "/Users/me/dir");
        assert_eq!(trim_trailing_separator("/"), "/");
        assert!(is_volume_root("/"));
        assert!(!is_volume_root("/tmp/work"));
    }

    #[cfg(windows)]
    #[test]
    fn windows_drive_and_unc_roots_decompose_via_std_path() {
        assert_eq!(
            trim_trailing_separator(r"C:\Users\me\dir\"),
            r"C:\Users\me\dir"
        );
        assert_eq!(trim_trailing_separator(r"C:\"), r"C:\");
        assert_eq!(trim_trailing_separator(r"\\nas\share\"), r"\\nas\share");
        assert_eq!(trim_trailing_separator("//nas/share/"), "//nas/share");
        assert_eq!(
            trim_trailing_separator(r"\\nas\share\dir\"),
            r"\\nas\share\dir"
        );
        assert_eq!(parent_dir(r"\\nas\share\a.zip"), r"\\nas\share");
        assert_eq!(parent_dir(r"\\nas\share\sub\a.zip"), r"\\nas\share\sub");
        assert_eq!(
            parent_dir(r"\\nas\share"),
            r"\\nas\share",
            "UNC 共享根绝不能截成非法主机名 \\\\nas"
        );
        assert_eq!(file_name(r"\\nas\share\"), "share");
        assert_eq!(file_name("//nas/share/"), "share");
        assert!(is_unc_share_root(r"\\nas\share"));
        assert!(is_unc_share_root(r"\\nas\share\"));
        assert!(is_unc_share_root("//nas/share"));
        assert!(is_unc_share_root(r"\\?\UNC\nas\share"));
        assert!(!is_unc_share_root(r"\\nas\share\sub"));
        assert!(is_volume_root(r"\\nas\share\"));
        assert!(is_volume_root("//nas/share"));
        assert!(is_volume_root(r"C:\"));
        assert!(!is_volume_root("C:"));
        assert!(!is_volume_root(r"C:\work"));
        assert!(is_network_path_str(r"\\nas\share\a.zip"));
        assert!(is_network_path_str("//nas/share/a.zip"));
        assert!(is_network_path_str(r"\\?\UNC\nas\share\a.zip"));
    }

    #[test]
    fn smb_uris_and_smb_prefixed_names_behave_accurately() {
        assert!(!is_smb_uri("smb_archive.zip"));
        assert!(!is_smb_uri("smb/nested/file.txt"));
        assert_eq!(parse_smb_uri("smb_archive.zip").expect("合法文件名"), None);

        let parsed = parse_smb_uri("smb://alice@192.168.1.8:445/Share/%E8%B5%84%E6%96%99/a.7z")
            .expect("解析成功")
            .expect("是 SMB URI");
        assert_eq!(parsed.host, "192.168.1.8");
        assert_eq!(parsed.share, "Share");
        assert_eq!(parsed.segments, vec!["资料", "a.7z"]);
        #[cfg(windows)]
        assert_eq!(
            build_windows_unc_path(&parsed),
            PathBuf::from(r"\\192.168.1.8\Share")
                .join("资料")
                .join("a.7z")
        );

        let mounts = vec![(
            "192.168.1.8".to_string(),
            "share".to_string(),
            PathBuf::from("/Volumes/Share"),
        )];
        assert_eq!(
            resolve_smb_against_mounts(&parsed, &mounts),
            Some(PathBuf::from("/Volumes/Share").join("资料").join("a.7z"))
        );
        assert_eq!(
            parse_mount_source_host_share("//alice@192.168.1.8/Share"),
            Some(("192.168.1.8".to_string(), "Share".to_string()))
        );
        assert_eq!(
            parse_gvfs_smb_dir_name("smb-share:server=nas.local,share=media"),
            Some(("nas.local".to_string(), "media".to_string()))
        );
        assert_eq!(
            unescape_proc_mount_field(r"//nas/My\040Share"),
            "//nas/My Share"
        );
    }

    /// 相对路径按给的目录算；绝对路径原样；没有可依托的目录（当前目录）也原样
    #[test]
    fn relative_paths_resolve_against_a_base_directory() {
        assert_eq!(
            PathBuf::from(resolve_beside("out.enc", "/tmp/work")),
            Path::new("/tmp/work").join("out.enc")
        );
        assert_eq!(
            PathBuf::from(resolve_beside("sub/out.enc", "/tmp/work")),
            Path::new("/tmp/work").join("sub").join("out.enc")
        );
        assert_eq!(resolve_beside("/abs/out.enc", "/tmp/work"), "/abs/out.enc");
        assert_eq!(resolve_beside("out.enc", "."), "out.enc");
        assert_eq!(resolve_beside("out.enc", ""), "out.enc");
    }

    #[test]
    fn partial_task_cleanup_removes_output_volumes_and_matching_7z_staging() {
        let scratch =
            std::env::temp_dir().join(format!("zpack-partial-clean-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(&scratch).expect("创建临时目录");

        let target = scratch.join("archive.7z");
        let vol1 = scratch.join("archive.7z.001");
        let staging_own = scratch.join(".zpack-7z-out-4242-deadbeef.7z");
        let staging_other = scratch.join(".zpack-7z-out-9999-cafebabe.7z");
        let bystander = scratch.join("keep.txt");

        for file in [&target, &vol1, &staging_own, &staging_other, &bystander] {
            std::fs::write(file, b"partial").expect("写测试文件");
        }

        remove_partial_task_outputs(&target, Some(4242));

        assert!(!target.exists());
        assert!(!vol1.exists());
        assert!(!staging_own.exists(), "所属引擎 PID 的 7z 临时归档应被清理");
        assert!(staging_other.exists(), "其他并发任务的 7z 临时归档不得误删");
        assert!(bystander.exists(), "同目录普通文件不得误删");

        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn collect_files_from_paths_expands_folders_and_skips_system_junk() {
        let scratch = Scratch::new();
        let top_file = scratch.write("single.txt", b"1");
        let dir_root = scratch.path("album");
        scratch.write("album/b.jpg", b"2");
        scratch.write("album/a.jpg", b"3");
        scratch.write("album/.DS_Store", b"junk");
        scratch.write("album/._a.jpg", b"junk");
        scratch.write("album/Thumbs.db", b"junk");
        scratch.write("album/sub/c.jpg", b"4");
        let empty_dir = scratch.path("empty");
        std::fs::create_dir_all(&empty_dir).expect("建空目录");

        let expanded = collect_files_from_paths(
            &[text(&top_file), text(&dir_root), text(&empty_dir)],
            true,
            100,
        );
        assert_eq!(expanded.expanded_dir_count, 2);
        assert!(!expanded.truncated);
        assert_eq!(
            expanded.files,
            vec![
                text(&top_file),
                text(&scratch.path("album/a.jpg")),
                text(&scratch.path("album/b.jpg")),
                text(&scratch.path("album/sub/c.jpg")),
            ]
        );

        let capped = collect_files_from_paths(&[text(&dir_root)], true, 2);
        assert_eq!(capped.files.len(), 2);
        assert!(capped.truncated);
    }

    #[test]
    fn resolve_debug_dir_skips_macos_signed_app_bundle() {
        let scratch = Scratch::new();
        let standalone_cli = scratch.write("cli_home/zpack", b"bin");
        let resolved = resolve_debug_dir_for_engine(Some(&standalone_cli))
            .expect("独立 CLI 目录应解析出同级 Debug");
        assert_eq!(resolved, scratch.path("cli_home/Debug"));
        assert!(resolved.is_dir());

        let bundle_cli = scratch.path("zpack.app/Contents/Resources/zpack");
        assert!(is_inside_macos_app_bundle(
            bundle_cli.parent().expect("父目录")
        ));
    }
}
