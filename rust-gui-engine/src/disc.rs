//! 光盘已有内容跨平台只读探测：服务刻录页「光盘已有内容（只读灰显）」与多刻录机切换。
//!
//! 探测策略（全程只读、零副作用、带超时与条目护栏）：
//! 1. 空白盘（`blank`）或无介质（`no-media`）直接返回空摘要，不唤醒光驱马达；
//! 2. 优先从宿主操作系统已挂载的光盘文件系统读取（Windows 盘符 / 卷 GUID + `GetVolumeInformationW`，
//!    macOS `getfsstat` 匹配 `/dev/diskN` 及其多区段切片，Linux `/proc/mounts` 匹配 `/dev/srN`），
//!    天然覆盖 ISO9660、Joliet、Rock Ridge、UDF 与多区段续刻后的合并视图；
//! 3. 若光盘已有内容但系统尚未自动挂载（典型如 Linux 桌面未点击挂载的 `/dev/sr0`），回退至纯 Rust
//!    只读解析 ISO9660 / Joliet / Rock Ridge 卷描述符与根目录区段，无需任何外部命令或临时挂载。

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// 前端单次最多返回的根目录已有条目数（超出部分通过 `total_count` 提示「另有 N 项」）
const MAX_RETURNED_DISC_ENTRIES: usize = 200;

/// 子目录可展开预览的最大树深度（1 = 根目录，3 = 根目录 + 两层子目录）
const MAX_DISC_TREE_DEPTH: usize = 3;

/// 每个子目录最多返回的子项数量（超出后体积仍继续统计在预算内，仅截断 UI 展示列表）
const MAX_CHILDREN_PER_DIR: usize = 120;

/// 统计光盘已有文件夹体积时的最大累计访问条目预算（防止含数万小文件的光盘拖慢界面切换）
const DISC_SCAN_MAX_ENTRIES: usize = 4_000;

/// 统计光盘已有文件夹体积时的最大总耗时预算
const DISC_SCAN_TIMEOUT: Duration = Duration::from_millis(1200);

/// ISO9660 标准逻辑扇区字节数
const ISO_SECTOR_BYTES: usize = 2048;

/// ISO9660 卷描述符起始扇区号（前 16 个扇区为系统区）
const ISO_FIRST_DESCRIPTOR_SECTOR: u64 = 16;

/// 最多扫描的 ISO9660 卷描述符扇区数
const ISO_MAX_DESCRIPTOR_SECTORS: u64 = 32;

/// ISO9660 标准标识符
const ISO_STANDARD_ID: &[u8; 5] = b"CD001";

/// ISO9660 根目录区段单次最大读取字节上限（2 MiB，防损坏介质声明超大区段）
const ISO_MAX_ROOT_EXTENT_BYTES: usize = 2 * 1024 * 1024;

/// Windows `SetThreadErrorMode` 静默硬件临界错误标志（`SEM_FAILCRITICALERRORS`，禁止弹出系统「请插入光盘」模态框）
#[cfg(windows)]
const WIN32_SEM_FAILCRITICALERRORS: u32 = 0x0001;

/// 光盘中已存在的只读条目（支持多层级文件夹展开浏览，刻录页灰色只读分区展示）
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscExistingEntry {
    /// 文件或文件夹名
    pub name: String,
    /// 是否为文件夹
    pub is_dir: bool,
    /// 字节大小（文件夹在扫描预算内递归求和，超出预算或未挂载目录项为 `None`）
    pub size: Option<u64>,
    /// 文件夹内的子项预览（最多展开至 `MAX_DISC_TREE_DEPTH` 层）
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<DiscExistingEntry>,
}

/// 指定刻录机当前光盘中的已有内容快照（目录树清单、卷标、文件系统、区段数与可见文件总字节）
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscExistingSummary {
    /// 光盘是否已存在历史刻录内容
    pub has_content: bool,
    /// 光盘当前卷标（未能读出时为空串）
    pub volume_label: String,
    /// 文件系统名称（如 `UDF`、`CDFS`、`ISO9660`，未知为空串）
    pub filesystem: String,
    /// 顶层已有文件与文件夹（文件夹优先、按名称排序，文件夹可展开 `children`）
    pub entries: Vec<DiscExistingEntry>,
    /// 根目录已有总项数（大于 `entries.len()` 时说明已截断展示）
    pub total_count: usize,
    /// 光盘已刻录的历史区段（Session）总数（可探测到时返回）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_count: Option<u32>,
    /// 当前最新目录树中可见文件的累计字节数（小于物理 `used_bytes` 的差值即为多区段导轨开销与被覆盖旧版占用的扇区）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible_files_bytes: Option<u64>,
}

/// 只读探测指定刻录机（`device_path` + `media_status`）当前光盘的已有内容。
/// - `media_status` 为 `"no-media"` 或 `"blank"` 时直接返回 `has_content: false`；
/// - `"appendable"` / `"full"`（或其他非空白状态）优先读取系统挂载目录，未挂载时回退原始 ISO9660/Joliet 解析。
pub fn inspect_disc_existing_content(device_path: &str, media_status: &str) -> DiscExistingSummary {
    let trimmed_status = media_status.trim();
    if trimmed_status == "no-media" || trimmed_status == "blank" {
        return DiscExistingSummary::default();
    }
    let status_implies_content =
        trimmed_status == "appendable" || trimmed_status == "full" || !trimmed_status.is_empty();

    let trimmed_path = device_path.trim();
    if trimmed_path.is_empty() {
        return DiscExistingSummary {
            has_content: status_implies_content,
            ..DiscExistingSummary::default()
        };
    }

    if let Some(mut mounted_summary) = inspect_platform_mounted_disc(trimmed_path) {
        if status_implies_content {
            mounted_summary.has_content = true;
        }
        return mounted_summary;
    }

    #[cfg(target_os = "linux")]
    let raw_resolved = resolve_linux_optical_block_path(trimmed_path);
    #[cfg(not(target_os = "linux"))]
    let raw_resolved = trimmed_path.to_owned();

    let raw_candidate = Path::new(&raw_resolved);
    if !raw_candidate.is_dir()
        && let Ok(mut raw_file) = std::fs::File::open(raw_candidate)
    {
        let session_base_lba = query_raw_disc_last_session_lba(&raw_file);
        if let Some(mut iso_summary) = inspect_iso9660_reader_at(&mut raw_file, session_base_lba)
            .or_else(|| {
                (session_base_lba > 0)
                    .then(|| inspect_iso9660_reader(&mut raw_file))
                    .flatten()
            })
        {
            if status_implies_content {
                iso_summary.has_content = true;
            }
            return iso_summary;
        }
        if detect_raw_pure_udf_reader(&mut raw_file) {
            return DiscExistingSummary {
                has_content: true,
                filesystem: "UDF".to_owned(),
                ..DiscExistingSummary::default()
            };
        }
    }

    #[cfg(target_os = "linux")]
    if let Some(mut xorriso_summary) = inspect_linux_xorriso_disc(&raw_resolved) {
        if status_implies_content {
            xorriso_summary.has_content = true;
        }
        return xorriso_summary;
    }

    DiscExistingSummary {
        has_content: status_implies_content,
        ..DiscExistingSummary::default()
    }
}

/// 读取一个已挂载光盘根目录下的目录树（最多展开 `MAX_DISC_TREE_DEPTH` 层），并在共享耗时/条目预算内统计文件夹体积
fn collect_mounted_root_entries(
    mount_roots: &[PathBuf],
) -> Option<(Vec<DiscExistingEntry>, usize, Option<u64>)> {
    let started_at = Instant::now();
    let mut visited_entries: usize = 0;
    let mut merged: BTreeMap<String, DiscExistingEntry> = BTreeMap::new();
    let mut any_readable_dir = false;

    for root in mount_roots {
        let Ok(read_dir) = std::fs::read_dir(root) else {
            continue;
        };
        any_readable_dir = true;
        for item in read_dir.flatten() {
            let name = item.file_name().to_string_lossy().trim().to_owned();
            if name.is_empty() || is_system_hidden_disc_entry(&name) {
                continue;
            }
            let Ok(metadata) = item.metadata() else {
                continue;
            };
            let is_dir = metadata.is_dir();
            let (size, children) = if is_dir {
                collect_mounted_subtree(&item.path(), 2, &started_at, &mut visited_entries)
            } else {
                (Some(metadata.len()), Vec::new())
            };
            let key = name.to_lowercase();
            merged
                .entry(key)
                .and_modify(|existing| {
                    if existing.size.is_none() && size.is_some() {
                        existing.size = size;
                    }
                    if existing.children.is_empty() && !children.is_empty() {
                        existing.children = children.clone();
                    }
                })
                .or_insert(DiscExistingEntry {
                    name,
                    is_dir,
                    size,
                    children,
                });
        }
    }

    if !any_readable_dir {
        return None;
    }

    let mut entries: Vec<DiscExistingEntry> = merged.into_values().collect();
    sort_disc_entries(&mut entries);
    let visible_bytes = sum_visible_entries_bytes(&entries);
    let total_count = entries.len();
    if entries.len() > MAX_RETURNED_DISC_ENTRIES {
        entries.truncate(MAX_RETURNED_DISC_ENTRIES);
    }
    Some((entries, total_count, visible_bytes))
}

fn sum_visible_entries_bytes(entries: &[DiscExistingEntry]) -> Option<u64> {
    let mut sum = 0u64;
    for entry in entries {
        sum = sum.saturating_add(entry.size?);
    }
    Some(sum)
}

fn collect_mounted_subtree(
    folder: &Path,
    depth: usize,
    started_at: &Instant,
    visited_entries: &mut usize,
) -> (Option<u64>, Vec<DiscExistingEntry>) {
    if *visited_entries >= DISC_SCAN_MAX_ENTRIES || started_at.elapsed() >= DISC_SCAN_TIMEOUT {
        return (None, Vec::new());
    }
    let Ok(read_dir) = std::fs::read_dir(folder) else {
        return (Some(0), Vec::new());
    };
    let mut total_bytes: Option<u64> = Some(0);
    let mut children = Vec::new();

    for item in read_dir.flatten() {
        *visited_entries += 1;
        if *visited_entries >= DISC_SCAN_MAX_ENTRIES || started_at.elapsed() >= DISC_SCAN_TIMEOUT {
            return (None, Vec::new());
        }
        let name = item.file_name().to_string_lossy().trim().to_owned();
        if name.is_empty() || is_system_hidden_disc_entry(&name) {
            continue;
        }
        let Ok(metadata) = item.metadata() else {
            continue;
        };
        if metadata.is_dir() {
            let (sub_size, sub_children) = if depth < MAX_DISC_TREE_DEPTH {
                collect_mounted_subtree(&item.path(), depth + 1, started_at, visited_entries)
            } else {
                (
                    bounded_tree_bytes(&item.path(), started_at, visited_entries),
                    Vec::new(),
                )
            };
            total_bytes = match (total_bytes, sub_size) {
                (Some(acc), Some(val)) => Some(acc.saturating_add(val)),
                _ => None,
            };
            if children.len() < MAX_CHILDREN_PER_DIR {
                children.push(DiscExistingEntry {
                    name,
                    is_dir: true,
                    size: sub_size,
                    children: sub_children,
                });
            }
        } else if metadata.is_file() {
            let len = metadata.len();
            if let Some(acc) = total_bytes {
                total_bytes = Some(acc.saturating_add(len));
            }
            if children.len() < MAX_CHILDREN_PER_DIR {
                children.push(DiscExistingEntry {
                    name,
                    is_dir: false,
                    size: Some(len),
                    children: Vec::new(),
                });
            }
        }
    }

    sort_disc_entries(&mut children);
    (total_bytes, children)
}

/// 过滤访达 / 系统自动生成的无意义隐藏元数据项，避免污染光盘已有内容展示
fn is_system_hidden_disc_entry(name: &str) -> bool {
    matches!(
        name,
        ".DS_Store" | ".Trashes" | ".Spotlight-V100" | ".fseventsd" | "System Volume Information"
    )
}

/// 共享预算内的目录字节求和：超出条目或时间上限立即返回 `None`（前端平顺显示「文件夹」）
fn bounded_tree_bytes(
    folder: &Path,
    started_at: &Instant,
    visited_entries: &mut usize,
) -> Option<u64> {
    if *visited_entries >= DISC_SCAN_MAX_ENTRIES || started_at.elapsed() >= DISC_SCAN_TIMEOUT {
        return None;
    }
    let mut pending = vec![folder.to_path_buf()];
    let mut total_bytes = 0u64;
    while let Some(current_dir) = pending.pop() {
        if *visited_entries >= DISC_SCAN_MAX_ENTRIES || started_at.elapsed() >= DISC_SCAN_TIMEOUT {
            return None;
        }
        let Ok(entries) = std::fs::read_dir(&current_dir) else {
            continue;
        };
        for entry in entries.flatten() {
            *visited_entries += 1;
            if *visited_entries >= DISC_SCAN_MAX_ENTRIES
                || started_at.elapsed() >= DISC_SCAN_TIMEOUT
            {
                return None;
            }
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if metadata.is_dir() {
                pending.push(entry.path());
            } else if metadata.is_file() {
                total_bytes = total_bytes.saturating_add(metadata.len());
            }
        }
    }
    Some(total_bytes)
}

/// 统一排序：文件夹在前、普通文件在后，同组内按名称不区分大小写升序
fn sort_disc_entries(entries: &mut [DiscExistingEntry]) {
    entries.sort_by(|left, right| {
        right
            .is_dir
            .cmp(&left.is_dir)
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
            .then_with(|| left.name.cmp(&right.name))
    });
}

// ── 各平台已挂载光盘文件系统探测 ──

#[cfg(windows)]
fn inspect_platform_mounted_disc(device_path: &str) -> Option<DiscExistingSummary> {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Component;

    struct ThreadErrorModeGuard {
        previous_mode: u32,
        active: bool,
    }

    impl ThreadErrorModeGuard {
        fn suppress_critical_dialogs() -> Self {
            unsafe extern "system" {
                fn SetThreadErrorMode(dw_new_mode: u32, lp_old_mode: *mut u32) -> i32;
            }
            let mut previous_mode = 0u32;
            // SAFETY: 仅修改当前工作线程的 Win32 错误弹窗模式，防止访问未就绪光驱弹出系统阻塞对话框
            let succeeded = unsafe {
                SetThreadErrorMode(WIN32_SEM_FAILCRITICALERRORS, &mut previous_mode) != 0
            };
            Self {
                previous_mode,
                active: succeeded,
            }
        }
    }

    impl Drop for ThreadErrorModeGuard {
        fn drop(&mut self) {
            if self.active {
                unsafe extern "system" {
                    fn SetThreadErrorMode(dw_new_mode: u32, lp_old_mode: *mut u32) -> i32;
                }
                let mut ignored = 0u32;
                // SAFETY: 恢复进入前的线程错误模式
                let _ = unsafe { SetThreadErrorMode(self.previous_mode, &mut ignored) };
            }
        }
    }

    unsafe extern "system" {
        fn GetVolumeInformationW(
            lp_root_path_name: *const u16,
            lp_volume_name_buffer: *mut u16,
            n_volume_name_size: u32,
            lp_volume_serial_number: *mut u32,
            lp_maximum_component_length: *mut u32,
            lp_file_system_flags: *mut u32,
            lp_file_system_name_buffer: *mut u16,
            n_file_system_name_size: u32,
        ) -> i32;
    }

    let _error_guard = ThreadErrorModeGuard::suppress_critical_dialogs();

    let parsed = Path::new(device_path);
    let root_path = if parsed.has_root() {
        parsed.to_path_buf()
    } else if let Some(Component::Prefix(prefix)) = parsed.components().next() {
        let mut buf = PathBuf::from(prefix.as_os_str());
        buf.push(std::path::MAIN_SEPARATOR_STR);
        buf
    } else {
        return None;
    };

    let mut root_wide: Vec<u16> = root_path.as_os_str().encode_wide().collect();
    root_wide.push(0);

    let mut volume_buf = [0u16; 261];
    let mut fs_buf = [0u16; 65];
    // SAFETY: 传入以 NUL 结尾的根路径及定长输出缓冲区
    let vol_ok = unsafe {
        GetVolumeInformationW(
            root_wide.as_ptr(),
            volume_buf.as_mut_ptr(),
            volume_buf.len() as u32,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            fs_buf.as_mut_ptr(),
            fs_buf.len() as u32,
        ) != 0
    };

    let volume_label = if vol_ok {
        utf16_nul_to_string(&volume_buf)
    } else {
        String::new()
    };
    let mut filesystem = if vol_ok {
        utf16_nul_to_string(&fs_buf)
    } else {
        String::new()
    };
    if filesystem.eq_ignore_ascii_case("UDF")
        && win32_drive_has_iso9660_pvd(&root_path) == Some(true)
    {
        filesystem = "ISO9660+UDF".to_owned();
    }

    let (entries, total_count, visible_files_bytes) =
        collect_mounted_root_entries(std::slice::from_ref(&root_path))?;
    Some(DiscExistingSummary {
        has_content: total_count > 0,
        volume_label,
        filesystem,
        entries,
        total_count,
        session_count: None,
        visible_files_bytes,
    })
}

/// Windows 下只读检查光驱扇区 16 是否含 ISO9660 `CD001`，用于区分纯 UDF（Windows 类似于 U 盘）与 ISO9660+UDF 桥接盘
#[cfg(windows)]
fn win32_drive_has_iso9660_pvd(root_path: &Path) -> Option<bool> {
    use std::path::Component;

    let Some(Component::Prefix(prefix)) = root_path.components().next() else {
        return None;
    };
    let drive_str = prefix.as_os_str().to_str()?;
    if drive_str.len() != 2 || !drive_str.ends_with(':') {
        return None;
    }
    let raw_volume = format!(r"\\.\{drive_str}");
    let mut file = std::fs::File::open(raw_volume).ok()?;
    let mut sector = [0u8; ISO_SECTOR_BYTES];
    file.seek(SeekFrom::Start(
        ISO_FIRST_DESCRIPTOR_SECTOR * ISO_SECTOR_BYTES as u64,
    ))
    .ok()?;
    file.read_exact(&mut sector).ok()?;
    Some(&sector[1..6] == ISO_STANDARD_ID)
}

#[cfg(windows)]
fn utf16_nul_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&unit| unit == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_owned()
}

#[cfg(target_os = "macos")]
fn inspect_platform_mounted_disc(device_path: &str) -> Option<DiscExistingSummary> {
    let base_leaf = Path::new(device_path).file_name()?.to_str()?;
    // SAFETY: 查询当前挂载文件系统总数
    let count = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
    if count <= 0 {
        return None;
    }
    let capacity = (count as usize).saturating_add(8);
    let mut stats: Vec<libc::statfs> = Vec::with_capacity(capacity);
    let byte_len = capacity.saturating_mul(std::mem::size_of::<libc::statfs>());
    let buf_bytes = libc::c_int::try_from(byte_len).ok()?;
    // SAFETY: `stats` 已分配 `buf_bytes` 连续缓冲区
    let written = unsafe { libc::getfsstat(stats.as_mut_ptr(), buf_bytes, libc::MNT_NOWAIT) };
    if written <= 0 {
        return None;
    }
    let valid_len = (written as usize).min(capacity);
    // SAFETY: 前 `valid_len` 项已由内核写入
    unsafe { stats.set_len(valid_len) };

    let mut mount_roots: Vec<PathBuf> = Vec::new();
    let mut volume_label = String::new();
    let mut filesystem = String::new();

    for item in &stats {
        let from_name = c_chars_to_str(&item.f_mntfromname);
        let on_name = c_chars_to_str(&item.f_mntonname);
        if on_name.is_empty() {
            continue;
        }
        let Some(from_leaf) = Path::new(from_name).file_name().and_then(|os| os.to_str()) else {
            continue;
        };
        if !is_bsd_disk_slice_of(from_leaf, base_leaf) {
            continue;
        }
        let mount_path = PathBuf::from(on_name);
        if volume_label.is_empty()
            && let Some(name) = mount_path.file_name().and_then(|os| os.to_str())
        {
            volume_label = name.to_owned();
        }
        if filesystem.is_empty() {
            filesystem = c_chars_to_str(&item.f_fstypename).to_uppercase();
        }
        mount_roots.push(mount_path);
    }

    if mount_roots.is_empty() {
        return None;
    }
    if filesystem == "UDF" && raw_posix_device_has_iso9660_pvd(Path::new(device_path)) == Some(true)
    {
        filesystem = "ISO9660+UDF".to_owned();
    }
    let (entries, total_count, visible_files_bytes) = collect_mounted_root_entries(&mount_roots)?;
    Some(DiscExistingSummary {
        has_content: total_count > 0,
        volume_label,
        filesystem,
        entries,
        total_count,
        session_count: None,
        visible_files_bytes,
    })
}

#[cfg(target_os = "macos")]
fn raw_posix_device_has_iso9660_pvd(device_path: &Path) -> Option<bool> {
    let mut file = std::fs::File::open(device_path).ok()?;
    let mut probe_buf = [0u8; 8];
    let offset = ISO_FIRST_DESCRIPTOR_SECTOR * ISO_SECTOR_BYTES as u64;
    file.seek(SeekFrom::Start(offset)).ok()?;
    file.read_exact(&mut probe_buf).ok()?;
    Some(&probe_buf[1..6] == ISO_STANDARD_ID)
}

#[cfg(target_os = "macos")]
fn c_chars_to_str(buf: &[libc::c_char]) -> &str {
    // SAFETY: `c_char` 与 `u8` 等宽，按字节截取至首个 NUL
    let bytes: &[u8] = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), buf.len()) };
    let end = bytes.iter().position(|&byte| byte == 0).unwrap_or(bytes.len());
    std::str::from_utf8(&bytes[..end]).unwrap_or("")
}

/// 判断 BSD 设备节点名是否为同一张光盘（例如 `disk2` 自身或其分区/多区段切片 `disk2s1`，但排除 `disk20`）
#[cfg(any(target_os = "macos", test))]
fn is_bsd_disk_slice_of(candidate_leaf: &str, base_leaf: &str) -> bool {
    if candidate_leaf == base_leaf {
        return true;
    }
    let Some(rest) = candidate_leaf.strip_prefix(base_leaf) else {
        return false;
    };
    let Some(after_s) = rest.strip_prefix('s') else {
        return false;
    };
    !after_s.is_empty() && after_s.bytes().next().is_some_and(|byte| byte.is_ascii_digit())
}

#[cfg(target_os = "linux")]
fn resolve_linux_optical_block_path(device_path: &str) -> String {
    let Some(leaf) = Path::new(device_path).file_name().and_then(|os| os.to_str()) else {
        return device_path.to_owned();
    };
    if !leaf
        .strip_prefix("sg")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
    {
        return device_path.to_owned();
    }
    let block_dir = Path::new("/sys/class/scsi_generic")
        .join(leaf)
        .join("device")
        .join("block");
    if let Ok(entries) = std::fs::read_dir(block_dir) {
        for entry in entries.flatten() {
            if let Some(sr_name) = entry.file_name().to_str()
                && sr_name
                    .strip_prefix("sr")
                    .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
            {
                let sr_path = Path::new("/dev").join(sr_name);
                if sr_path.exists() {
                    return sr_path.to_string_lossy().into_owned();
                }
            }
        }
    }
    device_path.to_owned()
}

#[cfg(target_os = "linux")]
fn find_paired_linux_sg_path(block_path: &str) -> Option<String> {
    let leaf = Path::new(block_path).file_name()?.to_str()?;
    let sg_dir = Path::new("/sys/block")
        .join(leaf)
        .join("device")
        .join("scsi_generic");
    let entries = std::fs::read_dir(sg_dir).ok()?;
    for entry in entries.flatten() {
        if let Some(sg_name) = entry.file_name().to_str()
            && sg_name
                .strip_prefix("sg")
                .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
        {
            let sg_path = Path::new("/dev").join(sg_name);
            if sg_path.exists() {
                return Some(sg_path.to_string_lossy().into_owned());
            }
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn raw_block_has_iso9660_pvd(block_path: &Path) -> Option<bool> {
    let mut file = std::fs::File::open(block_path).ok()?;
    let mut probe_buf = [0u8; 8];
    let last_lba = query_raw_disc_last_session_lba(&file);
    for base_lba in [0u64, last_lba] {
        let offset = (base_lba + ISO_FIRST_DESCRIPTOR_SECTOR) * ISO_SECTOR_BYTES as u64;
        if file.seek(SeekFrom::Start(offset)).is_ok()
            && file.read_exact(&mut probe_buf).is_ok()
            && &probe_buf[1..6] == ISO_STANDARD_ID
        {
            return Some(true);
        }
        if last_lba == 0 {
            break;
        }
    }
    Some(false)
}

#[cfg(target_os = "linux")]
fn inspect_platform_mounted_disc(device_path: &str) -> Option<DiscExistingSummary> {
    let resolved_block = resolve_linux_optical_block_path(device_path);
    let proc_mounts = std::fs::read_to_string("/proc/mounts").ok()?;
    let target_canonical = std::fs::canonicalize(&resolved_block).ok();
    let target_path = Path::new(&resolved_block);

    let mut mount_roots: Vec<PathBuf> = Vec::new();
    let mut filesystem = String::new();

    for line in proc_mounts.lines() {
        let mut cols = line.split_whitespace();
        let (Some(raw_src), Some(raw_mount), Some(raw_fs)) =
            (cols.next(), cols.next(), cols.next())
        else {
            continue;
        };
        let src = unescape_octal_field(raw_src);
        let src_matches = Path::new(&src) == target_path
            || (target_canonical.is_some() && std::fs::canonicalize(&src).ok() == target_canonical);
        if !src_matches {
            continue;
        }
        let mount_dir = PathBuf::from(unescape_octal_field(raw_mount));
        if filesystem.is_empty() {
            filesystem = raw_fs.to_uppercase();
        }
        mount_roots.push(mount_dir);
    }

    let first_root = mount_roots.first()?.clone();
    let volume_label = first_root
        .file_name()
        .and_then(|os| os.to_str())
        .unwrap_or("")
        .to_owned();

    // 若内核以 `udf` 挂载的是 ISO9660+UDF 混合桥接盘（扇区 16 存在 `CD001`），区分标记为 `ISO9660+UDF`
    if filesystem == "UDF" && raw_block_has_iso9660_pvd(target_path) == Some(true) {
        filesystem = "ISO9660+UDF".to_owned();
    }

    let (entries, total_count, visible_files_bytes) = collect_mounted_root_entries(&mount_roots)?;
    Some(DiscExistingSummary {
        has_content: total_count > 0,
        volume_label,
        filesystem,
        entries,
        total_count,
        session_count: None,
        visible_files_bytes,
    })
}

#[cfg(target_os = "linux")]
fn find_program_on_path(name: &str) -> Option<PathBuf> {
    let search_path = std::env::var_os("PATH")?;
    std::env::split_paths(&search_path).find_map(|dir| {
        let candidate = dir.join(name);
        std::fs::metadata(&candidate)
            .is_ok_and(|meta| meta.is_file())
            .then_some(candidate)
    })
}

#[cfg(target_os = "linux")]
fn run_linux_xorriso_readonly(device_path: &str, tail_args: &[&str]) -> Option<String> {
    use std::process::{Command, Stdio};

    let xorriso_bin = find_program_on_path("xorriso")?;
    let paired_sg = find_paired_linux_sg_path(device_path);
    let modes = [(false, false), (false, true), (true, false), (true, true)];

    for (use_sudo, use_sg) in modes {
        if use_sudo && find_program_on_path("sudo").is_none() {
            continue;
        }
        let target_node = if use_sg {
            let Some(ref sg_node) = paired_sg else {
                continue;
            };
            sg_node.as_str()
        } else {
            device_path
        };
        let mut cmd = if use_sudo {
            let mut c = Command::new("sudo");
            c.args(["-n", "--", &xorriso_bin.to_string_lossy()]);
            c
        } else {
            Command::new(&xorriso_bin)
        };
        if use_sg {
            cmd.args(["-scsi_dev_family", "sg"]);
        }
        cmd.args(["-abort_on", "NEVER", "-indev", target_node]);
        cmd.args(tail_args);
        cmd.stdin(Stdio::null());

        let Ok(output) = cmd.output() else {
            continue;
        };
        let mut combined = String::from_utf8_lossy(&output.stdout).into_owned();
        if !output.stderr.is_empty() {
            if !combined.is_empty() && !combined.ends_with('\n') {
                combined.push('\n');
            }
            combined.push_str(&String::from_utf8_lossy(&output.stderr));
        }
        if combined.contains("Drive current: -indev")
            && !combined.contains("Failed to open device")
            && !combined.contains("Permission denied")
            && !combined.contains("Device or resource busy")
        {
            return Some(combined);
        }
    }
    None
}

/// Linux 未挂载光盘通过 `xorriso -indev`（支持普通权限、配对 `sg` 与 `sudo -n` 免密回退）读取最新多区段完整目录树
#[cfg(target_os = "linux")]
fn inspect_linux_xorriso_disc(device_path: &str) -> Option<DiscExistingSummary> {
    let combined = run_linux_xorriso_readonly(
        device_path,
        &["-toc", "-pkt_output", "on", "-find", "/", "-exec", "lsdl"],
    )?;
    parse_xorriso_disc_summary(&combined)
}

#[cfg(any(target_os = "linux", test))]
fn strip_pkt_prefix(line: &str) -> &str {
    let bytes = line.as_bytes();
    if bytes.len() >= 4
        && matches!(bytes[0], b'R' | b'I' | b'M')
        && bytes[1] == b':'
        && matches!(bytes[2], b'0' | b'1')
        && bytes[3] == b':'
    {
        return line[4..].strip_prefix(' ').unwrap_or(&line[4..]);
    }
    line
}

#[cfg(any(target_os = "linux", test))]
fn parse_xorriso_session_count(combined: &str) -> Option<u32> {
    for raw_line in combined.lines() {
        let line = strip_pkt_prefix(raw_line).trim_start();
        let Some(rest) = line.strip_prefix("Media summary:") else {
            continue;
        };
        let first_seg = rest.split(',').next()?.trim();
        let count_str = first_seg.split_whitespace().next()?;
        if let Ok(parsed) = count_str.parse::<u32>()
            && parsed > 0
        {
            return Some(parsed);
        }
    }
    None
}

#[cfg(any(target_os = "linux", test))]
fn parse_xorriso_disc_summary(combined: &str) -> Option<DiscExistingSummary> {
    #[derive(Default)]
    struct TempTreeNode {
        name: String,
        is_dir: bool,
        file_size: u64,
        children: BTreeMap<String, TempTreeNode>,
    }

    fn insert_iso_node(root: &mut TempTreeNode, iso_path: &str, is_dir: bool, size_bytes: u64) {
        let segments: Vec<&str> = iso_path
            .split('/')
            .map(str::trim)
            .filter(|seg| !seg.is_empty())
            .collect();
        if segments.is_empty() {
            return;
        }
        let mut cursor = root;
        for (idx, seg) in segments.iter().enumerate() {
            if is_system_hidden_disc_entry(seg) {
                return;
            }
            let is_last = idx + 1 == segments.len();
            let key = seg.to_lowercase();
            cursor = cursor.children.entry(key).or_insert_with(|| TempTreeNode {
                name: (*seg).to_owned(),
                is_dir: if is_last { is_dir } else { true },
                file_size: 0,
                children: BTreeMap::new(),
            });
            if is_last {
                cursor.is_dir = is_dir;
                if !is_dir {
                    cursor.file_size = size_bytes;
                }
            } else {
                cursor.is_dir = true;
            }
        }
    }

    fn materialize_node(node: TempTreeNode, depth: usize) -> (DiscExistingEntry, u64) {
        if !node.is_dir {
            return (
                DiscExistingEntry {
                    name: node.name,
                    is_dir: false,
                    size: Some(node.file_size),
                    children: Vec::new(),
                },
                node.file_size,
            );
        }
        let mut dir_total = 0u64;
        let mut child_entries = Vec::new();
        for (_, child_node) in node.children {
            let (entry, sub_bytes) = materialize_node(child_node, depth + 1);
            dir_total = dir_total.saturating_add(sub_bytes);
            if depth < MAX_DISC_TREE_DEPTH && child_entries.len() < MAX_CHILDREN_PER_DIR {
                child_entries.push(entry);
            }
        }
        sort_disc_entries(&mut child_entries);
        (
            DiscExistingEntry {
                name: node.name,
                is_dir: true,
                size: Some(dir_total),
                children: child_entries,
            },
            dir_total,
        )
    }

    let mut volume_label = String::new();
    let session_count = parse_xorriso_session_count(combined);
    let mut tree_root = TempTreeNode {
        is_dir: true,
        ..TempTreeNode::default()
    };
    let mut saw_lsdl = false;

    for raw_line in combined.lines() {
        if raw_line.starts_with("R:")
            && let Some((iso_path, is_dir, size_bytes)) = parse_xorriso_pkt_lsdl(raw_line)
        {
            saw_lsdl = true;
            if iso_path != "/" {
                insert_iso_node(&mut tree_root, &iso_path, is_dir, size_bytes);
            }
            continue;
        }
        let stripped = strip_pkt_prefix(raw_line).trim_start();
        if volume_label.is_empty()
            && let Some(after_vol) = stripped.strip_prefix("Volume id")
            && let Some((_, right)) = after_vol.split_once(':')
        {
            let trimmed = right.trim().trim_matches('\'').trim();
            if !trimmed.is_empty() {
                volume_label = trimmed.to_owned();
            }
        }
    }

    let no_iso9660 = combined.contains("No ISO 9660 image");
    if no_iso9660 && tree_root.children.is_empty() {
        return Some(DiscExistingSummary {
            has_content: true,
            volume_label: String::new(),
            filesystem: "UDF".to_owned(),
            entries: Vec::new(),
            total_count: 0,
            session_count,
            visible_files_bytes: None,
        });
    }
    if !saw_lsdl && volume_label.is_empty() && session_count.is_none() {
        return None;
    }

    let mut top_entries = Vec::new();
    let mut visible_total = 0u64;
    for (_, child) in tree_root.children {
        let (entry, sub_bytes) = materialize_node(child, 1);
        visible_total = visible_total.saturating_add(sub_bytes);
        top_entries.push(entry);
    }
    sort_disc_entries(&mut top_entries);
    let total_count = top_entries.len();
    if top_entries.len() > MAX_RETURNED_DISC_ENTRIES {
        top_entries.truncate(MAX_RETURNED_DISC_ENTRIES);
    }

    Some(DiscExistingSummary {
        has_content: total_count > 0 || session_count.is_some_and(|c| c > 0),
        volume_label,
        filesystem: "ISO9660".to_owned(),
        entries: top_entries,
        total_count,
        session_count,
        visible_files_bytes: Some(visible_total),
    })
}

#[cfg(any(target_os = "linux", test))]
fn parse_xorriso_pkt_lsdl(raw_line: &str) -> Option<(String, bool, u64)> {
    let payload = strip_pkt_prefix(raw_line).trim_start();
    let mut fields = payload.split_whitespace();
    let perms = fields.next()?;
    let first_ch = perms.bytes().next()?;
    if !matches!(first_ch, b'd' | b'-' | b'l') {
        return None;
    }
    let is_dir = first_ch == b'd';
    let _links = fields.next()?;
    let _uid = fields.next()?;
    let _gid = fields.next()?;
    let size_bytes = fields.next()?.parse::<u64>().ok()?;
    let _month = fields.next()?;
    let _day = fields.next()?;
    let _time_or_year = fields.next()?;

    let quote_start = payload.find('\'')?;
    let quote_end = payload.rfind('\'')?;
    if quote_end <= quote_start {
        return None;
    }
    let raw_path = &payload[quote_start + 1..quote_end].replace("'\\''", "'");
    if !raw_path.starts_with('/') {
        return None;
    }
    Some((raw_path.clone(), is_dir, size_bytes))
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
fn inspect_platform_mounted_disc(_device_path: &str) -> Option<DiscExistingSummary> {
    None
}

#[cfg(any(target_os = "linux", test))]
fn unescape_octal_field(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'\\'
            && idx + 3 < bytes.len()
            && (b'0'..=b'7').contains(&bytes[idx + 1])
            && (b'0'..=b'7').contains(&bytes[idx + 2])
            && (b'0'..=b'7').contains(&bytes[idx + 3])
        {
            let value = ((bytes[idx + 1] - b'0') << 6)
                | ((bytes[idx + 2] - b'0') << 3)
                | (bytes[idx + 3] - b'0');
            decoded.push(value);
            idx += 4;
            continue;
        }
        decoded.push(bytes[idx]);
        idx += 1;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

// ── 未挂载光盘 / 原始 ISO9660 + Joliet + Rock Ridge 根目录只读回退解析 ──

#[derive(Clone, Debug)]
struct IsoRootDescriptor {
    volume_label: String,
    block_size: u64,
    volume_blocks: u64,
    root_extent_lba: u64,
    root_extent_len: u64,
    is_joliet: bool,
}

/// Linux 光驱设备经 `CDROMMULTISESSION` ioctl 查询最新区段起始 LBA（非光驱或不支持时回退 0）
fn query_raw_disc_last_session_lba(file: &std::fs::File) -> u64 {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;

        /// `<linux/cdrom.h>`: `CDROMMULTISESSION = 0x5310`, `CDROM_LBA = 0x01`
        const LINUX_CDROMMULTISESSION: libc::c_ulong = 0x5310;
        const LINUX_CDROM_LBA: u8 = 0x01;

        #[repr(C)]
        struct CdromMultisession {
            lba: libc::c_int,
            xa_flag: u8,
            addr_format: u8,
        }

        let mut ms = CdromMultisession {
            lba: 0,
            xa_flag: 0,
            addr_format: LINUX_CDROM_LBA,
        };
        // SAFETY: `file` 是已打开的有效描述符，`CdromMultisession` 与内核 `struct cdrom_multisession` 布局一致
        let rc = unsafe { libc::ioctl(file.as_raw_fd(), LINUX_CDROMMULTISESSION, &mut ms) };
        if rc == 0 && ms.xa_flag != 0 && ms.lba > 0 {
            return ms.lba as u64;
        }
        0
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = file;
        0
    }
}

fn inspect_iso9660_reader(reader: &mut (impl Read + Seek)) -> Option<DiscExistingSummary> {
    inspect_iso9660_reader_at(reader, 0)
}

/// 纯 Rust 识别未挂载的纯 UDF 光盘（扇区 16..24 存在 ECMA-167 `BEA01` / `NSR02` / `NSR03` 且无 `CD001`）
fn detect_raw_pure_udf_reader(reader: &mut (impl Read + Seek)) -> bool {
    let mut saw_udf_vrs = false;
    let mut head = [0u8; 8];
    for offset_idx in 0..8u64 {
        let byte_pos = (ISO_FIRST_DESCRIPTOR_SECTOR + offset_idx) * ISO_SECTOR_BYTES as u64;
        if reader.seek(SeekFrom::Start(byte_pos)).is_err() || reader.read_exact(&mut head).is_err()
        {
            break;
        }
        let ident = &head[1..6];
        if ident == ISO_STANDARD_ID {
            return false;
        }
        if matches!(ident, b"BEA01" | b"NSR02" | b"NSR03" | b"TEA01") {
            saw_udf_vrs = true;
        }
    }
    saw_udf_vrs
}

fn inspect_iso9660_reader_at(
    reader: &mut (impl Read + Seek),
    session_base_lba: u64,
) -> Option<DiscExistingSummary> {
    let mut primary: Option<IsoRootDescriptor> = None;
    let mut joliet: Option<IsoRootDescriptor> = None;
    let mut sector = [0u8; ISO_SECTOR_BYTES];

    for offset_idx in 0..ISO_MAX_DESCRIPTOR_SECTORS {
        let sector_num = session_base_lba + ISO_FIRST_DESCRIPTOR_SECTOR + offset_idx;
        reader
            .seek(SeekFrom::Start(sector_num * ISO_SECTOR_BYTES as u64))
            .ok()?;
        if reader.read_exact(&mut sector).is_err() {
            break;
        }
        if &sector[1..6] != ISO_STANDARD_ID {
            if offset_idx == 0 {
                return None;
            }
            break;
        }
        let kind = sector[0];
        match kind {
            1 => {
                primary = parse_iso_volume_descriptor(&sector, false);
            }
            2 => {
                let escape = &sector[88..91];
                if matches!(escape, b"%/@" | b"%/C" | b"%/E") {
                    joliet = parse_iso_volume_descriptor(&sector, true);
                }
            }
            255 => break,
            _ => {}
        }
    }

    let chosen = joliet.as_ref().or(primary.as_ref())?;
    let primary_label = primary
        .as_ref()
        .map(|desc| desc.volume_label.as_str())
        .unwrap_or("");
    let volume_label = if !chosen.volume_label.is_empty() {
        chosen.volume_label.clone()
    } else {
        primary_label.to_owned()
    };

    let block_size = chosen.block_size.max(ISO_SECTOR_BYTES as u64);
    let used_bytes = (chosen.volume_blocks > 0).then(|| chosen.volume_blocks.saturating_mul(block_size));
    let extent_len = usize::try_from(chosen.root_extent_len)
        .unwrap_or(ISO_MAX_ROOT_EXTENT_BYTES)
        .min(ISO_MAX_ROOT_EXTENT_BYTES);

    let mut dir_bytes = vec![0u8; extent_len];
    reader
        .seek(SeekFrom::Start(
            chosen.root_extent_lba.saturating_mul(block_size),
        ))
        .ok()?;
    reader.read_exact(&mut dir_bytes).ok()?;

    let mut entries_map: BTreeMap<String, DiscExistingEntry> = BTreeMap::new();
    let mut cursor = 0usize;
    while cursor < dir_bytes.len() {
        let record_len = usize::from(dir_bytes[cursor]);
        if record_len == 0 {
            // ISO9660 目录记录不跨逻辑扇区边界，零字节代表跳至下一扇区起点
            let sector_step = usize::try_from(block_size).unwrap_or(ISO_SECTOR_BYTES);
            let next_sector = ((cursor / sector_step) + 1).saturating_mul(sector_step);
            if next_sector <= cursor {
                break;
            }
            cursor = next_sector;
            continue;
        }
        if record_len < 34 || cursor + record_len > dir_bytes.len() {
            break;
        }
        let record = &dir_bytes[cursor..cursor + record_len];
        cursor += record_len;

        let name_len = usize::from(record[32]);
        if 33 + name_len > record.len() || name_len == 0 {
            continue;
        }
        let raw_name = &record[33..33 + name_len];
        if raw_name == [0] || raw_name == [1] {
            continue;
        }

        let data_len = u64::from(u32::from_le_bytes([
            record[10], record[11], record[12], record[13],
        ]));
        let file_flags = record[25];
        let is_dir = (file_flags & 0x02) != 0;

        let su_start = 33 + name_len + usize::from(name_len.is_multiple_of(2));
        let rock_ridge_name = if !chosen.is_joliet && su_start < record.len() {
            parse_rock_ridge_nm(&record[su_start..])
        } else {
            None
        };

        let decoded_name = if let Some(rr_name) = rock_ridge_name {
            rr_name
        } else if chosen.is_joliet {
            decode_joliet_name(raw_name)
        } else {
            strip_iso_version_suffix(&String::from_utf8_lossy(raw_name)).to_owned()
        };

        let cleaned_name = decoded_name.trim().to_owned();
        if cleaned_name.is_empty() || is_system_hidden_disc_entry(&cleaned_name) {
            continue;
        }

        let key = cleaned_name.to_lowercase();
        entries_map
            .entry(key)
            .and_modify(|existing| {
                if !is_dir
                    && let Some(prev) = existing.size
                {
                    existing.size = Some(prev.saturating_add(data_len));
                }
            })
            .or_insert(DiscExistingEntry {
                name: cleaned_name,
                is_dir,
                size: if is_dir { None } else { Some(data_len) },
                children: Vec::new(),
            });
    }

    let mut entries: Vec<DiscExistingEntry> = entries_map.into_values().collect();
    sort_disc_entries(&mut entries);
    let visible_files_bytes = sum_visible_entries_bytes(&entries);
    let total_count = entries.len();
    if entries.len() > MAX_RETURNED_DISC_ENTRIES {
        entries.truncate(MAX_RETURNED_DISC_ENTRIES);
    }

    Some(DiscExistingSummary {
        has_content: total_count > 0 || used_bytes.is_some_and(|used| used > 0),
        volume_label,
        filesystem: "ISO9660".to_owned(),
        entries,
        total_count,
        session_count: None,
        visible_files_bytes,
    })
}

fn parse_iso_volume_descriptor(sector: &[u8; ISO_SECTOR_BYTES], is_joliet: bool) -> Option<IsoRootDescriptor> {
    let raw_vol_id = &sector[40..72];
    let volume_label = if is_joliet {
        decode_utf16be_trimmed(raw_vol_id)
    } else {
        String::from_utf8_lossy(raw_vol_id).trim().to_owned()
    };
    let volume_blocks = u64::from(u32::from_le_bytes([
        sector[80], sector[81], sector[82], sector[83],
    ]));
    let raw_block_size = u16::from_le_bytes([sector[128], sector[129]]);
    let block_size = if raw_block_size == 0 {
        ISO_SECTOR_BYTES as u64
    } else {
        u64::from(raw_block_size)
    };
    let root_record = &sector[156..190];
    if root_record[0] < 34 {
        return None;
    }
    let root_extent_lba = u64::from(u32::from_le_bytes([
        root_record[2],
        root_record[3],
        root_record[4],
        root_record[5],
    ]));
    let root_extent_len = u64::from(u32::from_le_bytes([
        root_record[10],
        root_record[11],
        root_record[12],
        root_record[13],
    ]));
    Some(IsoRootDescriptor {
        volume_label,
        block_size,
        volume_blocks,
        root_extent_lba,
        root_extent_len,
        is_joliet,
    })
}

fn decode_utf16be_trimmed(bytes: &[u8]) -> String {
    let mut units = Vec::with_capacity(bytes.len() / 2);
    let mut idx = 0;
    while idx + 1 < bytes.len() {
        let code_unit = u16::from_be_bytes([bytes[idx], bytes[idx + 1]]);
        if code_unit == 0 {
            break;
        }
        units.push(code_unit);
        idx += 2;
    }
    String::from_utf16_lossy(&units).trim().to_owned()
}

fn decode_joliet_name(bytes: &[u8]) -> String {
    let decoded = decode_utf16be_trimmed(bytes);
    strip_iso_version_suffix(&decoded).to_owned()
}

fn strip_iso_version_suffix(name: &str) -> &str {
    let stripped = match name.rsplit_once(';') {
        Some((before, version))
            if !version.is_empty() && version.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            before
        }
        _ => name,
    };
    stripped.strip_suffix('.').unwrap_or(stripped)
}

/// 从 ISO9660 目录记录尾部的 System Use 区提取 Rock Ridge `NM`（Alternate Name）完整文件名
fn parse_rock_ridge_nm(system_use: &[u8]) -> Option<String> {
    let mut collected = Vec::new();
    let mut cursor = 0usize;
    while cursor + 4 <= system_use.len() {
        let sig_first = system_use[cursor];
        let sig_second = system_use[cursor + 1];
        let entry_len = usize::from(system_use[cursor + 2]);
        if entry_len < 4 || cursor + entry_len > system_use.len() {
            break;
        }
        if sig_first == b'N' && sig_second == b'M' && entry_len >= 5 {
            let flags = system_use[cursor + 4];
            // bit 1 (CURRENT) 或 bit 2 (PARENT) 置位时不带名称字节
            if (flags & 0x06) == 0 {
                collected.extend_from_slice(&system_use[cursor + 5..cursor + entry_len]);
            }
            if (flags & 0x01) == 0 {
                break;
            }
        }
        cursor += entry_len;
    }
    if collected.is_empty() {
        None
    } else {
        Some(String::from_utf8_lossy(&collected).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn blank_and_no_media_skip_inspection() {
        let blank = inspect_disc_existing_content("E:\\", "blank");
        assert!(!blank.has_content);
        assert!(blank.entries.is_empty());

        let no_media = inspect_disc_existing_content("/dev/sr0", "no-media");
        assert!(!no_media.has_content);
        assert!(no_media.entries.is_empty());

        let appendable_without_path = inspect_disc_existing_content("", "appendable");
        assert!(appendable_without_path.has_content);
    }

    #[test]
    fn mounted_root_entries_sort_dirs_first_and_sum_sizes() {
        let scratch =
            std::env::temp_dir().join(format!("zpack-disc-mounted-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(scratch.join("照片备份")).expect("创建目录");
        std::fs::write(scratch.join("照片备份").join("a.jpg"), vec![1u8; 120]).expect("写子文件");
        std::fs::write(scratch.join("readme.txt"), b"hello disc").expect("写根文件");
        std::fs::write(scratch.join(".DS_Store"), b"junk").expect("写隐藏文件");

        let (entries, total, visible_bytes) =
            collect_mounted_root_entries(std::slice::from_ref(&scratch)).expect("可读取目录");
        assert_eq!(total, 2);
        assert_eq!(visible_bytes, Some(130));
        assert_eq!(entries.len(), 2);
        assert_eq!(
            entries[0],
            DiscExistingEntry {
                name: "照片备份".to_owned(),
                is_dir: true,
                size: Some(120),
                children: vec![DiscExistingEntry {
                    name: "a.jpg".to_owned(),
                    is_dir: false,
                    size: Some(120),
                    children: Vec::new(),
                }],
            }
        );
        assert_eq!(
            entries[1],
            DiscExistingEntry {
                name: "readme.txt".to_owned(),
                is_dir: false,
                size: Some(10),
                children: Vec::new(),
            }
        );

        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn iso9660_joliet_raw_fallback_reads_unicode_volume_and_entries() {
        // 构造一个最小合法 ISO9660 + Joliet 镜像：
        // - 扇区 16: PVD（卷标 BACKUP_2026，根目录在扇区 20）
        // - 扇区 17: Joliet SVD（UTF-16BE 卷标 年度归档，根目录在扇区 21）
        // - 扇区 18: 终止描述符（type 255）
        // - 扇区 21: Joliet 根目录（`.`、`..`、文件夹 `历史照片`、文件 `报告.pdf;1` 大小 4096）
        let mut image = vec![0u8; 24 * ISO_SECTOR_BYTES];

        let write_vd_header = |buf: &mut [u8], kind: u8| {
            buf[0] = kind;
            buf[1..6].copy_from_slice(b"CD001");
            buf[6] = 1;
        };

        // PVD @ sector 16
        {
            let pvd = &mut image[16 * ISO_SECTOR_BYTES..17 * ISO_SECTOR_BYTES];
            write_vd_header(pvd, 1);
            pvd[40..51].copy_from_slice(b"BACKUP_2026");
            pvd[80..84].copy_from_slice(&24u32.to_le_bytes());
            pvd[128..130].copy_from_slice(&(ISO_SECTOR_BYTES as u16).to_le_bytes());
            pvd[156] = 34;
            pvd[158..162].copy_from_slice(&20u32.to_le_bytes());
            pvd[166..170].copy_from_slice(&(ISO_SECTOR_BYTES as u32).to_le_bytes());
        }

        // Joliet SVD @ sector 17
        {
            let svd = &mut image[17 * ISO_SECTOR_BYTES..18 * ISO_SECTOR_BYTES];
            write_vd_header(svd, 2);
            let vol_utf16: Vec<u8> = "年度归档"
                .encode_utf16()
                .flat_map(u16::to_be_bytes)
                .collect();
            svd[40..40 + vol_utf16.len()].copy_from_slice(&vol_utf16);
            svd[80..84].copy_from_slice(&24u32.to_le_bytes());
            svd[88..91].copy_from_slice(b"%/E");
            svd[128..130].copy_from_slice(&(ISO_SECTOR_BYTES as u16).to_le_bytes());
            svd[156] = 34;
            svd[158..162].copy_from_slice(&21u32.to_le_bytes());
            svd[166..170].copy_from_slice(&(ISO_SECTOR_BYTES as u32).to_le_bytes());
        }

        // Terminator @ sector 18
        {
            let term = &mut image[18 * ISO_SECTOR_BYTES..19 * ISO_SECTOR_BYTES];
            write_vd_header(term, 255);
        }

        // Joliet root dir @ sector 21
        {
            let root = &mut image[21 * ISO_SECTOR_BYTES..22 * ISO_SECTOR_BYTES];
            let mut offset = 0usize;
            let mut push_record = |name_bytes: &[u8], size: u32, is_dir: bool| {
                let rec_len = 33 + name_bytes.len() + usize::from(name_bytes.len().is_multiple_of(2));
                root[offset] = rec_len as u8;
                root[offset + 10..offset + 14].copy_from_slice(&size.to_le_bytes());
                root[offset + 25] = if is_dir { 0x02 } else { 0x00 };
                root[offset + 32] = name_bytes.len() as u8;
                root[offset + 33..offset + 33 + name_bytes.len()].copy_from_slice(name_bytes);
                offset += rec_len;
            };
            push_record(&[0], ISO_SECTOR_BYTES as u32, true);
            push_record(&[1], ISO_SECTOR_BYTES as u32, true);
            let dir_utf16: Vec<u8> = "历史照片"
                .encode_utf16()
                .flat_map(u16::to_be_bytes)
                .collect();
            push_record(&dir_utf16, ISO_SECTOR_BYTES as u32, true);
            let file_utf16: Vec<u8> = "报告.pdf;1"
                .encode_utf16()
                .flat_map(u16::to_be_bytes)
                .collect();
            push_record(&file_utf16, 4096, false);
        }

        let mut cursor = Cursor::new(image);
        let summary = inspect_iso9660_reader(&mut cursor).expect("解析 Joliet 镜像成功");
        assert!(summary.has_content);
        assert_eq!(summary.volume_label, "年度归档");
        assert_eq!(summary.filesystem, "ISO9660");
        assert_eq!(summary.total_count, 2);
        assert_eq!(
            summary.entries,
            vec![
                DiscExistingEntry {
                    name: "历史照片".to_owned(),
                    is_dir: true,
                    size: None,
                    children: Vec::new(),
                },
                DiscExistingEntry {
                    name: "报告.pdf".to_owned(),
                    is_dir: false,
                    size: Some(4096),
                    children: Vec::new(),
                },
            ]
        );
    }

    #[test]
    fn xorriso_pkt_summary_parses_multisession_tree_and_sizes() {
        let sample = "\
I:1: Media summary: 2 sessions, 415 data blocks, 830k data, 4200m free\n\
I:1: Volume id    : 'KYLIN_ARCHIVE'\n\
R:1: drwxr-xr-x    1 0        0               0 Dec 27 13:47 '/'\n\
R:1: -rw-r--r--    1 0        0             100 Dec 27 13:47 '/说明.txt'\n\
R:1: drwxr-xr-x    1 0        0               0 Dec 27 13:47 '/财务报表'\n\
R:1: -rw-r--r--    1 0        0            2048 Dec 27 13:47 '/财务报表/2026汇总.xlsx'\n";
        let summary = parse_xorriso_disc_summary(sample).expect("解析 xorriso 输出成功");
        assert!(summary.has_content);
        assert_eq!(summary.volume_label, "KYLIN_ARCHIVE");
        assert_eq!(summary.session_count, Some(2));
        assert_eq!(summary.visible_files_bytes, Some(2148));
        assert_eq!(summary.entries.len(), 2);
        assert_eq!(summary.entries[0].name, "财务报表");
        assert_eq!(summary.entries[0].size, Some(2048));
        assert_eq!(summary.entries[0].children.len(), 1);
        assert_eq!(summary.entries[0].children[0].name, "2026汇总.xlsx");

        let pure_udf_sample = "\
M:1: libisoburn: WARNING : No ISO 9660 image at LBA 0. Creating blank image.\n\
I:1: Media summary: 1 session, 65264 data blocks, 127m data, 4305m free\n\
I:1: Volume id    : 'ISOIMAGE'\n\
R:1: drwxr-xr-x    1 0        0               0 Dec 27 22:30 '/'\n";
        let udf_summary = parse_xorriso_disc_summary(pure_udf_sample).expect("纯 UDF 摘要");
        assert!(udf_summary.has_content);
        assert_eq!(udf_summary.filesystem, "UDF");
        assert!(udf_summary.entries.is_empty());

        let mut udf_img = vec![0u8; 20 * ISO_SECTOR_BYTES];
        udf_img[16 * ISO_SECTOR_BYTES + 1..16 * ISO_SECTOR_BYTES + 6].copy_from_slice(b"BEA01");
        udf_img[17 * ISO_SECTOR_BYTES + 1..17 * ISO_SECTOR_BYTES + 6].copy_from_slice(b"NSR03");
        let mut udf_cursor = Cursor::new(udf_img);
        assert!(detect_raw_pure_udf_reader(&mut udf_cursor));
    }

    #[test]
    fn bsd_slice_matching_distinguishes_disk2_from_disk20() {
        assert!(is_bsd_disk_slice_of("disk2", "disk2"));
        assert!(is_bsd_disk_slice_of("disk2s1", "disk2"));
        assert!(is_bsd_disk_slice_of("disk2s0", "disk2"));
        assert!(!is_bsd_disk_slice_of("disk20", "disk2"));
        assert!(!is_bsd_disk_slice_of("disk20s1", "disk2"));
        assert_eq!(unescape_octal_field("/media/user/MY\\040DISC"), "/media/user/MY DISC");
    }
}
