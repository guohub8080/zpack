//! 通用文件系统元数据（创建时间 / 修改时间 / 访问时间 + 只读 / 隐藏属性）跨平台读写与撤销快照。
//!
//! - 零新增外部动态依赖：纯 `std::fs` + Windows 系统自带 `kernel32` / Unix `libc`；
//! - 支持普通文件与文件夹（含可选的目录树非跟随符号链接递归遍历），并自动兼容 `smb://` / UNC 路径；
//! - 返回修改前快照，支持前端一键毫秒级还原全部原始时间与属性。

use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::time::Duration;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::paths::normalize_input_path;

/// 目录树递归修改时的最大条目数护栏，防止误选系统盘根无限遍历
const MAX_RECURSIVE_ENTRIES: usize = 20_000;

/// 每秒包含的毫秒数
#[cfg(unix)]
const MILLIS_PER_SECOND: i64 = 1_000;

/// 每毫秒包含的纳秒数
#[cfg(unix)]
const NANOS_PER_MILLI: u32 = 1_000_000;

/// Windows `FILE_ATTRIBUTE_READONLY`
#[cfg(windows)]
const WIN32_FILE_ATTRIBUTE_READONLY: u32 = 0x0000_0001;

/// Windows `FILE_ATTRIBUTE_HIDDEN`
#[cfg(windows)]
const WIN32_FILE_ATTRIBUTE_HIDDEN: u32 = 0x0000_0002;

/// Windows `FILE_ATTRIBUTE_NORMAL`
#[cfg(windows)]
const WIN32_FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;

/// Windows `INVALID_FILE_ATTRIBUTES`
#[cfg(windows)]
const WIN32_INVALID_FILE_ATTRIBUTES: u32 = 0xFFFF_FFFF;

/// Windows `FILE_WRITE_ATTRIBUTES` 访问掩码（支持只读文件与目录修改时间戳）
#[cfg(windows)]
const WIN32_FILE_WRITE_ATTRIBUTES: u32 = 0x0000_0100;

/// Windows `FILE_FLAG_BACKUP_SEMANTICS`（允许 `CreateFileW` 打开目录句柄以调用 `SetFileTime`）
#[cfg(windows)]
const WIN32_FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;

/// macOS `UF_HIDDEN` 文件隐藏标志位
#[cfg(target_os = "macos")]
const MACOS_UF_HIDDEN: u32 = 0x0000_8000;

/// macOS `ATTR_BIT_MAP_COUNT`
#[cfg(target_os = "macos")]
const MACOS_ATTR_BIT_MAP_COUNT: u16 = 5;

/// macOS `ATTR_CMN_CRTIME`（创建时间属性位）
#[cfg(target_os = "macos")]
const MACOS_ATTR_CMN_CRTIME: u32 = 0x0000_0200;

#[cfg(windows)]
unsafe extern "system" {
    fn GetFileAttributesW(lp_file_name: *const u16) -> u32;
    fn SetFileAttributesW(lp_file_name: *const u16, dw_file_attributes: u32) -> i32;
}

/// 单个文件或目录的文件系统元数据体检条目
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileMetaEntry {
    pub path: String,
    pub exists: bool,
    pub is_dir: bool,
    pub size: Option<u64>,
    pub created_ms: Option<i64>,
    pub modified_ms: Option<i64>,
    pub accessed_ms: Option<i64>,
    pub readonly: bool,
    pub hidden: Option<bool>,
    pub supports_set_created: bool,
    pub supports_set_hidden: bool,
    pub error: Option<String>,
}

/// 单个条目修改前的原始快照（用于一键撤销恢复）
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileMetaUndoSnapshot {
    pub path: String,
    pub created_ms: Option<i64>,
    pub modified_ms: Option<i64>,
    pub accessed_ms: Option<i64>,
    pub readonly: bool,
    pub hidden: Option<bool>,
}

/// 批量修改请求计划
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileMetaApplyPlan {
    pub paths: Vec<String>,
    /// 选中条目含目录时，是否同步递归修改目录内的全部子文件与子文件夹
    pub recursive: bool,
    /// `"exact"` | `"sync"` | `"offset"` | `"none"`
    pub time_mode: String,
    /// `time_mode == "exact"` 时逐项指定的目标毫秒时间戳（`None` 表示该项保持不变）
    pub created_ms: Option<i64>,
    pub modified_ms: Option<i64>,
    pub accessed_ms: Option<i64>,
    /// `time_mode == "sync"` 时的基准时间源：`"modified"` | `"created"` | `"accessed"`
    pub sync_source: String,
    /// `time_mode == "offset"` 时的毫秒偏移量（正数推后，负数提前）
    pub offset_ms: i64,
    /// `sync` 或 `offset` 模式下需要改动的目标时间字段
    pub apply_created: bool,
    pub apply_modified: bool,
    pub apply_accessed: bool,
    /// 只读属性变更（`None` 表示保持不变）
    pub readonly: Option<bool>,
    /// 隐藏属性变更（`None` 表示保持不变）
    pub hidden: Option<bool>,
}

/// 单条失败详情
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileMetaFailure {
    pub path: String,
    pub reason: String,
}

/// 批量修改或撤销结果汇报
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileMetaApplyReport {
    pub updated_count: usize,
    pub total_count: usize,
    pub failures: Vec<FileMetaFailure>,
    pub undo_snapshots: Vec<FileMetaUndoSnapshot>,
}

fn platform_supports_set_created() -> bool {
    cfg!(any(windows, target_os = "macos"))
}

fn platform_supports_set_hidden() -> bool {
    cfg!(any(windows, target_os = "macos"))
}

fn system_time_to_epoch_ms(time_val: SystemTime) -> Option<i64> {
    match time_val.duration_since(UNIX_EPOCH) {
        Ok(positive) => i64::try_from(positive.as_millis()).ok(),
        Err(before_epoch) => {
            let delta = i64::try_from(before_epoch.duration().as_millis()).ok()?;
            Some(-delta)
        }
    }
}

#[cfg(windows)]
fn epoch_ms_to_system_time(epoch_ms: i64) -> Option<SystemTime> {
    if epoch_ms >= 0 {
        let millis = u64::try_from(epoch_ms).ok()?;
        UNIX_EPOCH.checked_add(Duration::from_millis(millis))
    } else {
        let abs_millis = u64::try_from(epoch_ms.checked_neg()?).ok()?;
        UNIX_EPOCH.checked_sub(Duration::from_millis(abs_millis))
    }
}

fn read_hidden_flag(metadata: &std::fs::Metadata) -> Option<bool> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        Some((metadata.file_attributes() & WIN32_FILE_ATTRIBUTE_HIDDEN) != 0)
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt;
        Some((metadata.st_flags() & MACOS_UF_HIDDEN) != 0)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = metadata;
        None
    }
}

fn inspect_single_resolved_path(resolved_path: &str) -> FileMetaEntry {
    let supports_set_created = platform_supports_set_created();
    let supports_set_hidden = platform_supports_set_hidden();

    match std::fs::metadata(resolved_path) {
        Ok(metadata) => {
            let is_dir = metadata.is_dir();
            FileMetaEntry {
                path: resolved_path.to_owned(),
                exists: true,
                is_dir,
                size: if is_dir { None } else { Some(metadata.len()) },
                created_ms: metadata.created().ok().and_then(system_time_to_epoch_ms),
                modified_ms: metadata.modified().ok().and_then(system_time_to_epoch_ms),
                accessed_ms: metadata.accessed().ok().and_then(system_time_to_epoch_ms),
                readonly: metadata.permissions().readonly(),
                hidden: read_hidden_flag(&metadata),
                supports_set_created,
                supports_set_hidden,
                error: None,
            }
        }
        Err(io_err) => FileMetaEntry {
            path: resolved_path.to_owned(),
            exists: false,
            is_dir: false,
            size: None,
            created_ms: None,
            modified_ms: None,
            accessed_ms: None,
            readonly: false,
            hidden: None,
            supports_set_created,
            supports_set_hidden,
            error: Some(format!("无法读取属性：{io_err}")),
        },
    }
}

/// 批量读取文件或文件夹的时间戳与只读/隐藏属性
pub fn inspect_file_meta(raw_paths: &[String]) -> Vec<FileMetaEntry> {
    let supports_set_created = platform_supports_set_created();
    let supports_set_hidden = platform_supports_set_hidden();

    raw_paths
        .iter()
        .map(|raw_path| match normalize_input_path(raw_path) {
            Ok(resolved) => inspect_single_resolved_path(&resolved),
            Err(reason) => FileMetaEntry {
                path: raw_path.clone(),
                exists: false,
                is_dir: false,
                size: None,
                created_ms: None,
                modified_ms: None,
                accessed_ms: None,
                readonly: false,
                hidden: None,
                supports_set_created,
                supports_set_hidden,
                error: Some(reason),
            },
        })
        .collect()
}

/// 展开待处理目标清单（开启 `recursive` 时显式栈遍历目录树，不跟随符号链接避免环路）
fn collect_target_paths(raw_paths: &[String], recursive: bool) -> Result<Vec<PathBuf>, String> {
    let mut collected: Vec<PathBuf> = Vec::new();
    let mut seen = std::collections::HashSet::<PathBuf>::new();

    for raw_path in raw_paths {
        let resolved = normalize_input_path(raw_path)?;
        let root_buf = PathBuf::from(&resolved);
        if seen.insert(root_buf.clone()) {
            collected.push(root_buf.clone());
        }
        if recursive
            && let Ok(meta) = std::fs::symlink_metadata(&root_buf)
            && meta.is_dir()
        {
            let mut pending_dirs = vec![root_buf];
            while let Some(current_dir) = pending_dirs.pop() {
                let Ok(read_dir) = std::fs::read_dir(&current_dir) else {
                    continue;
                };
                for dir_entry in read_dir.flatten() {
                    let child_path = dir_entry.path();
                    let Ok(child_meta) = std::fs::symlink_metadata(&child_path) else {
                        continue;
                    };
                    if child_meta.file_type().is_symlink() {
                        continue;
                    }
                    if seen.insert(child_path.clone()) {
                        collected.push(child_path.clone());
                        if collected.len() >= MAX_RECURSIVE_ENTRIES {
                            return Err(format!(
                                "递归目录条目超过安全上限（{MAX_RECURSIVE_ENTRIES} 项），请分批处理"
                            ));
                        }
                    }
                    if child_meta.is_dir() {
                        pending_dirs.push(child_path);
                    }
                }
            }
        }
    }

    Ok(collected)
}

#[cfg(windows)]
fn apply_platform_times_and_attrs(
    target_path: &Path,
    next_created_ms: Option<i64>,
    next_modified_ms: Option<i64>,
    next_accessed_ms: Option<i64>,
    next_readonly: Option<bool>,
    next_hidden: Option<bool>,
) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::{FileTimesExt, OpenOptionsExt};

    let wide_path: Vec<u16> = target_path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let raw_attrs = unsafe { GetFileAttributesW(wide_path.as_ptr()) };
    if raw_attrs == WIN32_INVALID_FILE_ATTRIBUTES {
        return Err(format!(
            "读取系统文件属性失败：{}",
            std::io::Error::last_os_error()
        ));
    }

    // 若原文件带只读位且要改时间，部分网络卷（SMB）需要先临时摘掉只读位再调 SetFileTime
    let was_readonly = (raw_attrs & WIN32_FILE_ATTRIBUTE_READONLY) != 0;
    let wants_any_time =
        next_created_ms.is_some() || next_modified_ms.is_some() || next_accessed_ms.is_some();
    if was_readonly && wants_any_time {
        let unlocked_attrs = {
            let stripped = raw_attrs & !WIN32_FILE_ATTRIBUTE_READONLY;
            if stripped == 0 {
                WIN32_FILE_ATTRIBUTE_NORMAL
            } else {
                stripped
            }
        };
        let _ = unsafe { SetFileAttributesW(wide_path.as_ptr(), unlocked_attrs) };
    }

    let time_result = if wants_any_time {
        (|| -> Result<(), String> {
            let mut file_times = std::fs::FileTimes::new();
            if let Some(ms) = next_created_ms {
                let sys_time =
                    epoch_ms_to_system_time(ms).ok_or_else(|| "创建时间超出系统范围".to_owned())?;
                file_times = file_times.set_created(sys_time);
            }
            if let Some(ms) = next_modified_ms {
                let sys_time =
                    epoch_ms_to_system_time(ms).ok_or_else(|| "修改时间超出系统范围".to_owned())?;
                file_times = file_times.set_modified(sys_time);
            }
            if let Some(ms) = next_accessed_ms {
                let sys_time =
                    epoch_ms_to_system_time(ms).ok_or_else(|| "访问时间超出系统范围".to_owned())?;
                file_times = file_times.set_accessed(sys_time);
            }
            let handle = std::fs::OpenOptions::new()
                .access_mode(WIN32_FILE_WRITE_ATTRIBUTES)
                .custom_flags(WIN32_FILE_FLAG_BACKUP_SEMANTICS)
                .open(target_path)
                .map_err(|io_err| format!("打开句柄失败：{io_err}"))?;
            handle
                .set_times(file_times)
                .map_err(|io_err| format!("写入时间戳失败：{io_err}"))
        })()
    } else {
        Ok(())
    };

    // 计算并落盘最终属性位（若未要求修改只读，恢复原只读位）
    let mut final_attrs = raw_attrs;
    let desired_readonly = next_readonly.unwrap_or(was_readonly);
    if desired_readonly {
        final_attrs |= WIN32_FILE_ATTRIBUTE_READONLY;
    } else {
        final_attrs &= !WIN32_FILE_ATTRIBUTE_READONLY;
    }
    if let Some(hidden_flag) = next_hidden {
        if hidden_flag {
            final_attrs |= WIN32_FILE_ATTRIBUTE_HIDDEN;
        } else {
            final_attrs &= !WIN32_FILE_ATTRIBUTE_HIDDEN;
        }
    }
    let normalized_attrs = if final_attrs == 0 {
        WIN32_FILE_ATTRIBUTE_NORMAL
    } else {
        final_attrs
    };
    if normalized_attrs != raw_attrs || (was_readonly && wants_any_time) {
        let ok = unsafe { SetFileAttributesW(wide_path.as_ptr(), normalized_attrs) };
        if ok == 0 {
            return Err(format!(
                "更新文件属性失败：{}",
                std::io::Error::last_os_error()
            ));
        }
    }

    time_result
}

#[cfg(unix)]
fn epoch_ms_to_timespec(epoch_ms: i64) -> libc::timespec {
    let sec = epoch_ms.div_euclid(MILLIS_PER_SECOND);
    let rem_ms = epoch_ms.rem_euclid(MILLIS_PER_SECOND) as u32;
    libc::timespec {
        tv_sec: sec as libc::time_t,
        tv_nsec: i64::from(rem_ms * NANOS_PER_MILLI) as libc::c_long,
    }
}

#[cfg(target_os = "macos")]
fn set_macos_creation_time(c_path: &std::ffi::CStr, created_ms: i64) -> Result<(), String> {
    #[repr(C)]
    struct AttrList {
        bitmapcount: libc::c_ushort,
        reserved: u16,
        commonattr: u32,
        volattr: u32,
        dirattr: u32,
        fileattr: u32,
        forkattr: u32,
    }

    let mut attr_list = AttrList {
        bitmapcount: MACOS_ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: MACOS_ATTR_CMN_CRTIME,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    let spec = epoch_ms_to_timespec(created_ms);
    let rc = unsafe {
        libc::setattrlist(
            c_path.as_ptr(),
            (&raw mut attr_list).cast::<libc::c_void>(),
            (&raw const spec).cast::<libc::c_void>().cast_mut(),
            std::mem::size_of::<libc::timespec>(),
            0,
        )
    };
    if rc != 0 {
        return Err(format!(
            "写入创建时间失败：{}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn apply_platform_times_and_attrs(
    target_path: &Path,
    next_created_ms: Option<i64>,
    next_modified_ms: Option<i64>,
    next_accessed_ms: Option<i64>,
    next_readonly: Option<bool>,
    next_hidden: Option<bool>,
) -> Result<(), String> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;

    let c_path = CString::new(target_path.as_os_str().as_bytes())
        .map_err(|_| "路径包含非法空字节".to_owned())?;

    let metadata =
        std::fs::metadata(target_path).map_err(|io_err| format!("读取元数据失败：{io_err}"))?;
    let orig_mode = metadata.permissions().mode();
    let was_readonly = (orig_mode & 0o200) == 0;
    let wants_any_time =
        next_created_ms.is_some() || next_modified_ms.is_some() || next_accessed_ms.is_some();

    if was_readonly && wants_any_time {
        let _ = std::fs::set_permissions(
            target_path,
            std::fs::Permissions::from_mode(orig_mode | 0o200),
        );
    }

    #[cfg(target_os = "macos")]
    if let Some(created_ms) = next_created_ms {
        set_macos_creation_time(&c_path, created_ms)?;
    }
    #[cfg(not(target_os = "macos"))]
    let _ = next_created_ms;

    if next_modified_ms.is_some() || next_accessed_ms.is_some() {
        let omit_spec = libc::timespec {
            tv_sec: 0,
            tv_nsec: libc::UTIME_OMIT,
        };
        let specs = [
            next_accessed_ms.map_or(omit_spec, epoch_ms_to_timespec),
            next_modified_ms.map_or(omit_spec, epoch_ms_to_timespec),
        ];
        let rc = unsafe { libc::utimensat(libc::AT_FDCWD, c_path.as_ptr(), specs.as_ptr(), 0) };
        if rc != 0 {
            return Err(format!(
                "写入修改/访问时间失败：{}",
                std::io::Error::last_os_error()
            ));
        }
    }

    // macOS APFS 在修改 mtime 早于原 btime 时可能自动钳制 btime，再次落盘确保 btime 与用户指定完全一致
    #[cfg(target_os = "macos")]
    if let Some(created_ms) = next_created_ms
        && (next_modified_ms.is_some() || next_accessed_ms.is_some())
    {
        set_macos_creation_time(&c_path, created_ms)?;
    }

    #[cfg(target_os = "macos")]
    if let Some(hidden_flag) = next_hidden {
        use std::os::macos::fs::MetadataExt;
        let current_flags = metadata.st_flags();
        let updated_flags = if hidden_flag {
            current_flags | MACOS_UF_HIDDEN
        } else {
            current_flags & !MACOS_UF_HIDDEN
        };
        if updated_flags != current_flags {
            let rc = unsafe { libc::chflags(c_path.as_ptr(), updated_flags) };
            if rc != 0 {
                return Err(format!(
                    "更新隐藏属性失败：{}",
                    std::io::Error::last_os_error()
                ));
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = next_hidden;

    let desired_readonly = next_readonly.unwrap_or(was_readonly);
    let target_mode = if desired_readonly {
        orig_mode & !0o222
    } else {
        orig_mode | 0o200
    };
    if target_mode != orig_mode || (was_readonly && wants_any_time) {
        std::fs::set_permissions(target_path, std::fs::Permissions::from_mode(target_mode))
            .map_err(|io_err| format!("更新读写权限失败：{io_err}"))?;
    }

    Ok(())
}

/// 执行批量时间戳与属性修改，并返回供一键撤销使用的原始快照
pub fn apply_file_meta(plan: &FileMetaApplyPlan) -> Result<FileMetaApplyReport, String> {
    if plan.paths.is_empty() {
        return Err("未提供待修改的文件或文件夹".to_owned());
    }
    let targets = collect_target_paths(&plan.paths, plan.recursive)?;
    let total_count = targets.len();
    let mut updated_count = 0usize;
    let mut failures = Vec::new();
    let mut undo_snapshots = Vec::with_capacity(total_count);
    let can_set_created = platform_supports_set_created();
    let can_set_hidden = platform_supports_set_hidden();

    for target_buf in targets {
        let path_str = target_buf.to_string_lossy().into_owned();
        let current = inspect_single_resolved_path(&path_str);
        if !current.exists {
            failures.push(FileMetaFailure {
                path: path_str,
                reason: current
                    .error
                    .unwrap_or_else(|| "路径不存在或无访问权限".to_owned()),
            });
            continue;
        }

        let (next_created_ms, next_modified_ms, next_accessed_ms) = match plan.time_mode.as_str() {
            "exact" => (
                if can_set_created {
                    plan.created_ms
                } else {
                    None
                },
                plan.modified_ms,
                plan.accessed_ms,
            ),
            "sync" => {
                let anchor_ms = match plan.sync_source.as_str() {
                    "created" => current.created_ms.or(current.modified_ms),
                    "accessed" => current.accessed_ms.or(current.modified_ms),
                    _ => current.modified_ms.or(current.created_ms),
                };
                (
                    if can_set_created && plan.apply_created {
                        anchor_ms
                    } else {
                        None
                    },
                    if plan.apply_modified { anchor_ms } else { None },
                    if plan.apply_accessed { anchor_ms } else { None },
                )
            }
            "offset" => {
                let shift = plan.offset_ms;
                (
                    if can_set_created && plan.apply_created {
                        current.created_ms.and_then(|base| base.checked_add(shift))
                    } else {
                        None
                    },
                    if plan.apply_modified {
                        current.modified_ms.and_then(|base| base.checked_add(shift))
                    } else {
                        None
                    },
                    if plan.apply_accessed {
                        current.accessed_ms.and_then(|base| base.checked_add(shift))
                    } else {
                        None
                    },
                )
            }
            _ => (None, None, None),
        };

        let next_hidden = if can_set_hidden { plan.hidden } else { None };

        match apply_platform_times_and_attrs(
            &target_buf,
            next_created_ms,
            next_modified_ms,
            next_accessed_ms,
            plan.readonly,
            next_hidden,
        ) {
            Ok(()) => {
                updated_count += 1;
                undo_snapshots.push(FileMetaUndoSnapshot {
                    path: path_str,
                    created_ms: current.created_ms,
                    modified_ms: current.modified_ms,
                    accessed_ms: current.accessed_ms,
                    readonly: current.readonly,
                    hidden: current.hidden,
                });
            }
            Err(reason) => {
                failures.push(FileMetaFailure {
                    path: path_str,
                    reason,
                });
            }
        }
    }

    Ok(FileMetaApplyReport {
        updated_count,
        total_count,
        failures,
        undo_snapshots,
    })
}

/// 按快照批量还原上次修改前的原始时间戳与只读/隐藏属性
pub fn restore_file_meta_snapshots(snapshots: &[FileMetaUndoSnapshot]) -> FileMetaApplyReport {
    let total_count = snapshots.len();
    let mut updated_count = 0usize;
    let mut failures = Vec::new();
    let can_set_created = platform_supports_set_created();
    let can_set_hidden = platform_supports_set_hidden();

    for item in snapshots {
        let target_buf = PathBuf::from(&item.path);
        match apply_platform_times_and_attrs(
            &target_buf,
            if can_set_created {
                item.created_ms
            } else {
                None
            },
            item.modified_ms,
            item.accessed_ms,
            Some(item.readonly),
            if can_set_hidden { item.hidden } else { None },
        ) {
            Ok(()) => {
                updated_count += 1;
            }
            Err(reason) => {
                failures.push(FileMetaFailure {
                    path: item.path.clone(),
                    reason,
                });
            }
        }
    }

    FileMetaApplyReport {
        updated_count,
        total_count,
        failures,
        undo_snapshots: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_repo_sandbox(case_name: &str) -> PathBuf {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("dev_temp")
            .join("filemeta-unit-tests")
            .join(format!("{}-{case_name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("创建 dev_temp 测试沙盒目录失败");
        root
    }

    #[test]
    fn exact_timestamps_attributes_and_undo_work_on_files_and_dirs() {
        let sandbox = create_repo_sandbox("exact-and-undo");
        let sub_dir = sandbox.join("nested_folder");
        std::fs::create_dir_all(&sub_dir).expect("创建子目录失败");
        let file_path = sub_dir.join("sample.txt");
        std::fs::write(&file_path, b"hello zpack").expect("写入测试文件失败");

        let before = inspect_file_meta(&[
            file_path.to_string_lossy().into_owned(),
            sub_dir.to_string_lossy().into_owned(),
        ]);
        assert_eq!(before.len(), 2);
        assert!(before[0].exists && !before[0].is_dir);
        assert!(before[1].exists && before[1].is_dir);

        // 2023-05-18 10:20:30 UTC = 1684405230_000 ms
        let target_created = 1_684_405_230_000i64;
        // 2024-02-10 15:40:12 UTC = 1707579612_000 ms
        let target_modified = 1_707_579_612_000i64;
        // 2024-06-01 08:00:00 UTC = 1717228800_000 ms
        let target_accessed = 1_717_228_800_000i64;

        let plan = FileMetaApplyPlan {
            paths: vec![sub_dir.to_string_lossy().into_owned()],
            recursive: true,
            time_mode: "exact".to_owned(),
            created_ms: Some(target_created),
            modified_ms: Some(target_modified),
            accessed_ms: Some(target_accessed),
            sync_source: "modified".to_owned(),
            offset_ms: 0,
            apply_created: true,
            apply_modified: true,
            apply_accessed: true,
            readonly: Some(true),
            hidden: Some(true),
        };

        let report = apply_file_meta(&plan).expect("执行 apply_file_meta 失败");
        assert_eq!(report.failures.len(), 0, "failures={:?}", report.failures);
        assert_eq!(report.updated_count, 2);
        assert_eq!(report.undo_snapshots.len(), 2);

        let after = inspect_file_meta(&[
            file_path.to_string_lossy().into_owned(),
            sub_dir.to_string_lossy().into_owned(),
        ]);
        assert_eq!(after[0].modified_ms, Some(target_modified));
        assert_eq!(after[1].modified_ms, Some(target_modified));
        assert_eq!(after[0].accessed_ms, Some(target_accessed));
        assert!(after[0].readonly);
        if platform_supports_set_created() {
            assert_eq!(after[0].created_ms, Some(target_created));
            assert_eq!(after[1].created_ms, Some(target_created));
        }
        if platform_supports_set_hidden() {
            assert_eq!(after[0].hidden, Some(true));
        }

        // 在只读状态下继续执行时间偏移（验证只读文件也能平滑改时间）
        let shift_ms = 3_600_000i64;
        let offset_plan = FileMetaApplyPlan {
            paths: vec![file_path.to_string_lossy().into_owned()],
            recursive: false,
            time_mode: "offset".to_owned(),
            created_ms: None,
            modified_ms: None,
            accessed_ms: None,
            sync_source: "modified".to_owned(),
            offset_ms: shift_ms,
            apply_created: false,
            apply_modified: true,
            apply_accessed: false,
            readonly: None,
            hidden: None,
        };
        let offset_report = apply_file_meta(&offset_plan).expect("只读文件偏移时间失败");
        assert_eq!(offset_report.failures.len(), 0);
        let shifted = inspect_file_meta(&[file_path.to_string_lossy().into_owned()]);
        assert_eq!(shifted[0].modified_ms, Some(target_modified + shift_ms));
        assert!(shifted[0].readonly);

        // 一键撤销恢复初始时间与读写属性
        let undo_report = restore_file_meta_snapshots(&report.undo_snapshots);
        assert_eq!(undo_report.failures.len(), 0);
        let restored = inspect_file_meta(&[file_path.to_string_lossy().into_owned()]);
        assert!(!restored[0].readonly);
        if platform_supports_set_hidden() {
            assert_eq!(restored[0].hidden, Some(false));
        }
        assert_eq!(restored[0].modified_ms, before[0].modified_ms);

        let _ = std::fs::remove_dir_all(&sandbox);
    }
}
