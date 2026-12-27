//! Linux 的刻录引擎：xorriso。
//!
//! libburn（xorriso 背后的刻录库）是 GPL 的，链不进产物；当外部程序调没有这个问题——用户自己装的。
//! 镜像制作不归它管（[`super::master`] 是纯 Rust 的），它只负责枚举刻录机与把镜像写进光盘。
//!
//! 这一段没有在真机上跑过（开发机是 mac，也没有光驱）：输出格式照 xorriso 的文档与 Go 版的正则移植，
//! 解析函数有单测（喂的是 xorriso 实际输出的样子）。

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use super::{
    AppendJob, BurnConflictPolicy, BurnDevice, BurnJob, BurnMode, BurnOutcome, DISC_SECTOR_BYTES,
    Log,
};
use crate::archive::cancel;
use crate::archive::common::{format_bytes, render_progress_bar};
use crate::process::{RunOutput, run_with_lines};

/// ISO9660 / Joliet 单文件大小上限（32 位长度字段，4 GiB − 1）
const ISO_SINGLE_FILE_LIMIT: u64 = u32::MAX as u64;

/// 进度条字符宽度
const PROGRESS_BAR_WIDTH: usize = 30;

/// Linux sysfs 块设备目录（用于零子进程识别 `/dev/sr*` 物理光驱及配对 `sg*`）
const SYS_BLOCK_DIR: &str = "/sys/block";

/// Linux sysfs SCSI 通用字符设备目录（用于由 `/dev/sg*` 反查配对 `/dev/sr*` 块设备）
const SYS_CLASS_SG_DIR: &str = "/sys/class/scsi_generic";

/// Linux 设备节点目录
const DEV_DIR: &str = "/dev";

/// 没装 xorriso 时的安装引导
const XORRISO_MISSING: &str = "未找到 xorriso（Linux 刻录引擎）——请安装：sudo apt install xorriso / sudo dnf install xorriso / sudo pacman -S xorriso";

/// 纯 UDF 光盘（Windows 类似于 U 盘模式，不含 ISO9660 目录树）拒绝混写续刻的提示文案
const PURE_UDF_APPEND_DENIED: &str = "这张盘是 Windows 类似于 U 盘格式，只能在 Windows 资源管理器里继续写入，其他系统只能读取不能续刻，强行写入会导致整盘变空。";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct XorrisoInvokeMode {
    use_sudo: bool,
    use_sg_family: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct XorrisoAccessTarget {
    mode: XorrisoInvokeMode,
    dev_node: String,
}

impl XorrisoAccessTarget {
    fn encode_selector(&self) -> String {
        match (self.mode.use_sudo, self.mode.use_sg_family) {
            (false, false) => format!("sr:{}", self.dev_node),
            (false, true) => format!("sg:{}", self.dev_node),
            (true, false) => format!("sudo:{}", self.dev_node),
            (true, true) => format!("sudo+sg:{}", self.dev_node),
        }
    }

    fn decode_selector(selector: &str) -> Option<Self> {
        let trimmed = selector.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(node) = trimmed.strip_prefix("sudo+sg:") {
            return (!node.is_empty()).then(|| Self {
                mode: XorrisoInvokeMode {
                    use_sudo: true,
                    use_sg_family: true,
                },
                dev_node: node.to_owned(),
            });
        }
        if let Some(node) = trimmed.strip_prefix("sudo:") {
            return (!node.is_empty()).then(|| Self {
                mode: XorrisoInvokeMode {
                    use_sudo: true,
                    use_sg_family: false,
                },
                dev_node: node.to_owned(),
            });
        }
        if let Some(node) = trimmed.strip_prefix("sg:") {
            return (!node.is_empty()).then(|| Self {
                mode: XorrisoInvokeMode {
                    use_sudo: false,
                    use_sg_family: true,
                },
                dev_node: node.to_owned(),
            });
        }
        if let Some(node) = trimmed.strip_prefix("sr:") {
            return (!node.is_empty()).then(|| Self {
                mode: XorrisoInvokeMode {
                    use_sudo: false,
                    use_sg_family: false,
                },
                dev_node: node.to_owned(),
            });
        }
        if trimmed.starts_with('/') {
            let is_sg = Path::new(trimmed)
                .file_name()
                .and_then(|os| os.to_str())
                .is_some_and(is_sg_device_name);
            return Some(Self {
                mode: XorrisoInvokeMode {
                    use_sudo: false,
                    use_sg_family: is_sg,
                },
                dev_node: trimmed.to_owned(),
            });
        }
        None
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SysfsOpticalDrive {
    block_path: String,
    sg_path: Option<String>,
    vendor: String,
    product: String,
}

fn build_xorriso_command(
    xorriso_bin: &Path,
    mode: XorrisoInvokeMode,
    tail_args: &[String],
) -> (Command, Vec<String>) {
    let mut xorriso_args = Vec::with_capacity(tail_args.len() + 2);
    if mode.use_sg_family {
        xorriso_args.push("-scsi_dev_family".to_owned());
        xorriso_args.push("sg".to_owned());
    }
    xorriso_args.extend(tail_args.iter().cloned());

    if mode.use_sudo {
        let mut cmd = Command::new("sudo");
        let mut full_args = Vec::with_capacity(xorriso_args.len() + 3);
        full_args.push("-n".to_owned());
        full_args.push("--".to_owned());
        full_args.push(xorriso_bin.to_string_lossy().into_owned());
        full_args.extend(xorriso_args);
        cmd.args(&full_args);
        (cmd, full_args)
    } else {
        let mut cmd = Command::new(xorriso_bin);
        cmd.args(&xorriso_args);
        (cmd, xorriso_args)
    }
}

/// 枚举刻录机（sysfs 直查优先，每台物理光驱仅执行 1 次 `xorriso -toc`，对外恒暴露 `/dev/srN` 块设备路径）：
/// 1. 直接扫描 `/sys/block/sr*` 获取厂商、型号及配对 `/dev/sg*` 节点；若宿主机无任何 `sr*` 光驱，0.1ms 直接返回 `Ok([])`；
/// 2. 若 `/dev/srN` 已被文件管理器自动挂载（内核块层占 `FMODE_EXCL`），优先走配对 `/dev/sgM` 只读查 `-toc`，彻底省去两次缓慢的全总线 `-devices` 扫描；
/// 3. 普通权限不足时按需回退 `install.sh` 配置的免密 `sudo -n xorriso`。
pub(super) fn list_devices() -> Result<Vec<BurnDevice>, String> {
    let Some(xorriso_bin) = program_on_path("xorriso") else {
        return Err(XORRISO_MISSING.to_string());
    };

    let sys_block_path = Path::new(SYS_BLOCK_DIR);
    let dev_dir_path = Path::new(DEV_DIR);
    if sys_block_path.is_dir() {
        let sysfs_drives = discover_sysfs_optical_drives(sys_block_path, dev_dir_path);
        if sysfs_drives.is_empty() {
            return Ok(Vec::new());
        }
        return probe_sysfs_drives(&xorriso_bin, &sysfs_drives);
    }

    // 极少数未挂载 `/sys/block` 的特殊容器环境才回退旧式 `xorriso -devices`
    list_devices_via_xorriso_scan(&xorriso_bin)
}

fn probe_sysfs_drives(
    xorriso_bin: &Path,
    sysfs_drives: &[SysfsOpticalDrive],
) -> Result<Vec<BurnDevice>, String> {
    let mounted_sources = read_mounted_device_sources();
    let mut sudo_checked: Option<bool> = None;
    let mut devices = Vec::with_capacity(sysfs_drives.len());
    let mut denied_labels = Vec::new();

    for drive in sysfs_drives {
        let is_mounted = mounted_sources.iter().any(|src| src == &drive.block_path);
        let sr_rw = has_device_rw_permission(&drive.block_path);
        let sg_rw = drive
            .sg_path
            .as_deref()
            .is_some_and(has_device_rw_permission);

        let mut candidates = build_direct_access_candidates(drive, is_mounted, sr_rw, sg_rw);
        if candidates.is_empty() {
            let can_sudo = *sudo_checked
                .get_or_insert_with(|| can_run_noninteractive_sudo_xorriso(xorriso_bin));
            if can_sudo {
                candidates = build_sudo_access_candidates(drive, is_mounted);
            }
        }

        let mut probed_device: Option<BurnDevice> = None;
        for candidate in &candidates {
            if let Some(toc_text) = run_xorriso_toc(xorriso_bin, candidate) {
                probed_device = Some(build_burn_device_from_toc(
                    devices.len(),
                    drive,
                    candidate,
                    &toc_text,
                ));
                break;
            }
        }

        // 若普通权限节点因挂载锁等原因未能打开，最后尝试一次免密 sudo 兜底
        if probed_device.is_none() && !candidates.iter().any(|c| c.mode.use_sudo) {
            let can_sudo = *sudo_checked
                .get_or_insert_with(|| can_run_noninteractive_sudo_xorriso(xorriso_bin));
            if can_sudo {
                for candidate in &build_sudo_access_candidates(drive, is_mounted) {
                    if let Some(toc_text) = run_xorriso_toc(xorriso_bin, candidate) {
                        probed_device = Some(build_burn_device_from_toc(
                            devices.len(),
                            drive,
                            candidate,
                            &toc_text,
                        ));
                        break;
                    }
                }
            }
        }

        if let Some(dev) = probed_device {
            devices.push(dev);
        } else {
            denied_labels.push(format_sysfs_drive_label(drive));
        }
    }

    if devices.is_empty() && !denied_labels.is_empty() {
        return Err(format_permission_denied_drives(&denied_labels));
    }
    Ok(devices)
}

fn build_direct_access_candidates(
    drive: &SysfsOpticalDrive,
    is_mounted: bool,
    sr_rw: bool,
    sg_rw: bool,
) -> Vec<XorrisoAccessTarget> {
    let mut out = Vec::with_capacity(2);
    let sr_target = sr_rw.then(|| XorrisoAccessTarget {
        mode: XorrisoInvokeMode {
            use_sudo: false,
            use_sg_family: false,
        },
        dev_node: drive.block_path.clone(),
    });
    let sg_target =
        sg_rw
            .then_some(drive.sg_path.as_ref())
            .flatten()
            .map(|sg| XorrisoAccessTarget {
                mode: XorrisoInvokeMode {
                    use_sudo: false,
                    use_sg_family: true,
                },
                dev_node: sg.clone(),
            });

    if is_mounted {
        if let Some(sg) = sg_target {
            out.push(sg);
        }
        if let Some(sr) = sr_target {
            out.push(sr);
        }
    } else {
        if let Some(sr) = sr_target {
            out.push(sr);
        }
        if let Some(sg) = sg_target {
            out.push(sg);
        }
    }
    out
}

fn build_sudo_access_candidates(
    drive: &SysfsOpticalDrive,
    is_mounted: bool,
) -> Vec<XorrisoAccessTarget> {
    let mut out = Vec::with_capacity(2);
    let sr_target = XorrisoAccessTarget {
        mode: XorrisoInvokeMode {
            use_sudo: true,
            use_sg_family: false,
        },
        dev_node: drive.block_path.clone(),
    };
    let sg_target = drive.sg_path.as_ref().map(|sg| XorrisoAccessTarget {
        mode: XorrisoInvokeMode {
            use_sudo: true,
            use_sg_family: true,
        },
        dev_node: sg.clone(),
    });

    if is_mounted {
        if let Some(sg) = sg_target {
            out.push(sg);
        }
        out.push(sr_target);
    } else {
        out.push(sr_target);
        if let Some(sg) = sg_target {
            out.push(sg);
        }
    }
    out
}

fn run_xorriso_toc(xorriso_bin: &Path, target: &XorrisoAccessTarget) -> Option<String> {
    let toc_args = vec![
        "-abort_on".to_owned(),
        "NEVER".to_owned(),
        "-dev".to_owned(),
        target.dev_node.clone(),
        "-toc".to_owned(),
    ];
    let (mut toc_cmd, _) = build_xorriso_command(xorriso_bin, target.mode, &toc_args);
    let output = run_with_lines(&mut toc_cmd, "xorriso", None, |_| {}).ok()?;
    let combined = combined_output_text(&output);
    if combined.contains("Drive current:")
        && !combined.contains("Failed to open device")
        && !combined.contains("Permission denied")
        && !combined.contains("Device or resource busy")
    {
        Some(combined)
    } else {
        None
    }
}

fn build_burn_device_from_toc(
    index: usize,
    drive: &SysfsOpticalDrive,
    target: &XorrisoAccessTarget,
    toc_text: &str,
) -> BurnDevice {
    let (fallback_vendor, fallback_product) = parse_drive_vendor_product_from_toc(toc_text);
    let mut device = BurnDevice {
        index,
        selector: target.encode_selector(),
        path: drive.block_path.clone(),
        vendor: if drive.vendor.is_empty() {
            fallback_vendor
        } else {
            drive.vendor.clone()
        },
        product: if drive.product.is_empty() {
            fallback_product
        } else {
            drive.product.clone()
        },
        media: String::new(),
        status: String::new(),
        total_bytes: None,
        used_bytes: None,
        free_bytes: None,
    };
    apply_media_lines(&mut device, toc_text);
    device
}

fn parse_drive_vendor_product_from_toc(toc_text: &str) -> (String, String) {
    for line in toc_text.lines() {
        let Some(rest) = toc_field(line, "Drive type") else {
            continue;
        };
        if let Some((_, after_vendor)) = rest.split_once("vendor")
            && let Some((vendor, tail)) = quoted(after_vendor.trim_start())
        {
            let product = tail
                .split_once("product")
                .and_then(|(_, after_prod)| quoted(after_prod.trim_start()))
                .map(|(prod, _)| prod)
                .unwrap_or_default();
            return (vendor.trim().to_owned(), product.trim().to_owned());
        }
    }
    (String::new(), String::new())
}

fn list_devices_via_xorriso_scan(xorriso_bin: &Path) -> Result<Vec<BurnDevice>, String> {
    let primary_mode = XorrisoInvokeMode {
        use_sudo: false,
        use_sg_family: false,
    };
    let (mut command, _) =
        build_xorriso_command(xorriso_bin, primary_mode, &["-devices".to_owned()]);
    let output = run_with_lines(&mut command, "xorriso", None, |_| {})
        .map_err(|reason| format!("xorriso -devices 失败: {reason}"))?;
    let combined = combined_output_text(&output);
    let mut devices = collect_devices_from_output(xorriso_bin, &combined, primary_mode);

    if devices.is_empty() && (is_no_drives_found(&combined) || output.exit_code == 0) {
        let sg_mode = XorrisoInvokeMode {
            use_sudo: false,
            use_sg_family: true,
        };
        let (mut sg_cmd, _) = build_xorriso_command(xorriso_bin, sg_mode, &["-devices".to_owned()]);
        if let Ok(sg_output) = run_with_lines(&mut sg_cmd, "xorriso", None, |_| {}) {
            let sg_combined = combined_output_text(&sg_output);
            let sg_devices = collect_devices_from_output(xorriso_bin, &sg_combined, sg_mode);
            if !sg_devices.is_empty() {
                devices = sg_devices;
            }
        }
    }

    if !devices.is_empty() {
        return Ok(devices);
    }
    if is_no_drives_found(&combined) || output.exit_code == 0 {
        return Ok(Vec::new());
    }
    Err(format!(
        "xorriso -devices 失败: {}",
        failure_reason(&output)
    ))
}

fn can_run_noninteractive_sudo_xorriso(xorriso_bin: &Path) -> bool {
    if program_on_path("sudo").is_none() {
        return false;
    }
    let mut probe = Command::new("sudo");
    probe.args(["-n", "--", &xorriso_bin.to_string_lossy(), "-version"]);
    run_with_lines(&mut probe, "sudo", None, |_| {}).is_ok_and(|out| out.exit_code == 0)
}

fn collect_devices_from_output(
    xorriso_bin: &Path,
    combined: &str,
    mode: XorrisoInvokeMode,
) -> Vec<BurnDevice> {
    let mut devices = Vec::new();
    for line in combined.lines() {
        let Some((raw_path, vendor, product)) = parse_device_line(line) else {
            continue;
        };
        let target = XorrisoAccessTarget {
            mode,
            dev_node: raw_path.clone(),
        };
        let canonical_block = resolve_block_device_for_optical(&raw_path);
        let mut device = BurnDevice {
            index: devices.len(),
            selector: target.encode_selector(),
            path: canonical_block,
            vendor,
            product,
            media: String::new(),
            status: String::new(),
            total_bytes: None,
            used_bytes: None,
            free_bytes: None,
        };
        if let Some(toc_text) = run_xorriso_toc(xorriso_bin, &target) {
            apply_media_lines(&mut device, &toc_text);
        }
        devices.push(device);
    }
    devices
}

/// 合并 stdout 与 stderr（xorriso 会把设备信息与 `-toc` 的 `Media current`/`Media status`/`Media blocks` 分散输出在两个流）
fn combined_output_text(output: &RunOutput) -> String {
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    if !output.stderr.is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&String::from_utf8_lossy(&output.stderr));
    }
    text
}

/// 判断 `xorriso -devices` 输出是否表示「未发现可读写光驱」
fn is_no_drives_found(combined: &str) -> bool {
    combined.contains("No drives found")
}

/// 扫描 `/sys/block/sr*` 识别宿主机物理光驱及其配对 `/dev/sg*` 节点（全程微秒级纯文件属性读取，不要求写权限）
fn discover_sysfs_optical_drives(sys_block_dir: &Path, dev_dir: &Path) -> Vec<SysfsOpticalDrive> {
    let mut names: Vec<String> = Vec::new();
    if let Ok(entries) = fs::read_dir(sys_block_dir) {
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str()
                && is_sr_device_name(name)
            {
                names.push(name.to_owned());
            }
        }
    }
    if names.is_empty()
        && let Ok(entries) = fs::read_dir(dev_dir)
    {
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str()
                && is_sr_device_name(name)
            {
                names.push(name.to_owned());
            }
        }
    }
    names.sort();
    names.dedup();

    names
        .into_iter()
        .filter_map(|name| {
            let block_node = dev_dir.join(&name);
            if !block_node.exists() {
                return None;
            }
            let device_meta_dir = sys_block_dir.join(&name).join("device");
            let vendor = fs::read_to_string(device_meta_dir.join("vendor"))
                .ok()
                .map(|raw| raw.trim().to_owned())
                .unwrap_or_default();
            let product = fs::read_to_string(device_meta_dir.join("model"))
                .ok()
                .map(|raw| raw.trim().to_owned())
                .unwrap_or_default();
            let sg_path = find_paired_sg_node(&device_meta_dir, dev_dir);
            Some(SysfsOpticalDrive {
                block_path: block_node.to_string_lossy().into_owned(),
                sg_path,
                vendor,
                product,
            })
        })
        .collect()
}

fn find_paired_sg_node(device_meta_dir: &Path, dev_dir: &Path) -> Option<String> {
    if let Ok(entries) = fs::read_dir(device_meta_dir.join("scsi_generic")) {
        let mut sg_names: Vec<String> = entries
            .flatten()
            .filter_map(|entry| entry.file_name().to_str().map(str::to_owned))
            .filter(|name| is_sg_device_name(name))
            .collect();
        sg_names.sort();
        for sg_name in sg_names {
            let candidate = dev_dir.join(&sg_name);
            if candidate.exists() {
                return Some(candidate.to_string_lossy().into_owned());
            }
        }
    }
    if let Ok(link_target) = fs::read_link(device_meta_dir.join("generic"))
        && let Some(sg_name) = link_target.file_name().and_then(|os| os.to_str())
        && is_sg_device_name(sg_name)
    {
        let candidate = dev_dir.join(sg_name);
        if candidate.exists() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

/// 若传入的是 `/dev/sgM`，反查 `/sys/class/scsi_generic/sgM/device/block/srN` 归一为 `/dev/srN`
fn resolve_block_device_for_optical(device_path: &str) -> String {
    let Some(leaf) = Path::new(device_path)
        .file_name()
        .and_then(|os| os.to_str())
    else {
        return device_path.to_owned();
    };
    if !is_sg_device_name(leaf) {
        return device_path.to_owned();
    }
    let block_dir = Path::new(SYS_CLASS_SG_DIR)
        .join(leaf)
        .join("device")
        .join("block");
    if let Ok(entries) = fs::read_dir(block_dir) {
        for entry in entries.flatten() {
            if let Some(sr_name) = entry.file_name().to_str()
                && is_sr_device_name(sr_name)
            {
                let sr_path = Path::new(DEV_DIR).join(sr_name);
                if sr_path.exists() {
                    return sr_path.to_string_lossy().into_owned();
                }
            }
        }
    }
    device_path.to_owned()
}

fn format_sysfs_drive_label(drive: &SysfsOpticalDrive) -> String {
    let label = format!("{} {}", drive.vendor, drive.product)
        .trim()
        .to_owned();
    if label.is_empty() {
        drive.block_path.clone()
    } else {
        format!("{}（{label}）", drive.block_path)
    }
}

fn is_sr_device_name(name: &str) -> bool {
    name.strip_prefix("sr")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_digit()))
}

fn is_sg_device_name(name: &str) -> bool {
    name.strip_prefix("sg")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_digit()))
}

fn has_device_rw_permission(device_path: &str) -> bool {
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let Ok(c_path) = CString::new(Path::new(device_path).as_os_str().as_bytes()) else {
            return false;
        };
        // SAFETY: `c_path` 以 NUL 结尾；`libc::access` 仅向内核查询 R_OK|W_OK 权限位及 udev ACL，不打开设备亦不触发光驱旋转
        unsafe { libc::access(c_path.as_ptr(), libc::R_OK | libc::W_OK) == 0 }
    }
    #[cfg(not(unix))]
    {
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(device_path)
            .is_ok()
    }
}

fn read_mounted_device_sources() -> Vec<String> {
    let Ok(proc_mounts) = fs::read_to_string("/proc/mounts") else {
        return Vec::new();
    };
    proc_mounts
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|src| src.starts_with("/dev/"))
        .map(str::to_owned)
        .collect()
}

fn format_permission_denied_drives(hardware_drives: &[String]) -> String {
    let joined = hardware_drives.join("、");
    format!(
        "系统已发现光驱 {joined}，但当前用户尚未放行光驱读写权限——请在安装目录执行一次 `sudo bash ~/zpack-kylin/install.sh` 一劳永逸配置权限（或执行 `sudo usermod -aG cdrom $USER` 后重新登录）"
    )
}

/// 刻录前若目标 `/dev/sr*` 正被桌面文件管理器（如麒麟 Peony）自动挂载，先通过 `udisksctl` 安全卸载，避免 `/dev/sr*` 报 busy
fn try_unmount_automounted_disc(device_path: &str) {
    if device_path.is_empty() {
        return;
    }
    let block_path = resolve_block_device_for_optical(device_path);
    let mounted = read_mounted_device_sources();
    if !mounted.iter().any(|src| src == &block_path) {
        return;
    }
    if program_on_path("udisksctl").is_none() {
        return;
    }
    let mut cmd = Command::new("udisksctl");
    cmd.args(["unmount", "-b", &block_path, "--no-user-interaction"]);
    let _ = run_with_lines(&mut cmd, "udisksctl", None, |_| {});
}

fn resolve_burn_access_target(
    xorriso_bin: &Path,
    device_path: &str,
    selector: &str,
) -> XorrisoAccessTarget {
    if let Some(decoded) = XorrisoAccessTarget::decode_selector(selector) {
        return decoded;
    }
    let direct_rw_denied = !has_device_rw_permission(device_path)
        && OpenOptions::new()
            .read(true)
            .write(true)
            .open(device_path)
            .err()
            .is_some_and(|err| err.kind() == ErrorKind::PermissionDenied);
    let use_sudo = direct_rw_denied && can_run_noninteractive_sudo_xorriso(xorriso_bin);
    let is_sg = Path::new(device_path)
        .file_name()
        .and_then(|os| os.to_str())
        .is_some_and(is_sg_device_name);
    XorrisoAccessTarget {
        mode: XorrisoInvokeMode {
            use_sudo,
            use_sg_family: is_sg,
        },
        dev_node: device_path.to_owned(),
    }
}

/// 判断介质类型是否支持随机整盘覆写（如 `DVD+RW` / `DVD+RW DL` / `DVD-RAM`）
fn is_overwritable_media(media: &str) -> bool {
    let trimmed = media.trim();
    trimmed.starts_with("DVD+RW") || trimmed.starts_with("DVD-RAM")
}

/// 把镜像写进光盘：xorriso 的 cdrecord 外壳（不封盘加 -multi，以后还能追加；--close 不加）
pub(super) fn burn_image(job: &BurnJob<'_>, log: &Log) -> Result<(), String> {
    let Some(xorriso_bin) = program_on_path("xorriso") else {
        return Err(XORRISO_MISSING.to_string());
    };
    let (device_path, selector) = if !job.device.path.is_empty() {
        (job.device.path.clone(), job.device.selector.clone())
    } else {
        let devices = list_devices()?;
        let Some(device) = devices.get(job.flags.device) else {
            return Err(format!(
                "--device {} 超出范围（共 {} 台，见 zpack burn devices）",
                job.flags.device,
                devices.len()
            ));
        };
        (device.path.clone(), device.selector.clone())
    };

    try_unmount_automounted_disc(&device_path);
    let target = resolve_burn_access_target(&xorriso_bin, &device_path, &selector);

    let mut tail_args = vec![
        "-as".to_string(),
        "cdrecord".to_string(),
        "-v".to_string(),
        format!("dev={}", target.dev_node),
    ];
    if job.flags.speed > 0 {
        tail_args.push(format!("speed={}", job.flags.speed));
    }
    if job.flags.blank
        || (is_overwritable_media(&job.device.media)
            && !job.device.status.is_empty()
            && job.device.status != "blank")
    {
        // 按介质自动选擦除或重格式化方式（覆盖 CD-RW / DVD-RW / DVD+RW / DVD-RAM / BD-RE）
        tail_args.push("blank=as_needed".to_string());
    }
    if !job.flags.close {
        tail_args.push("-multi".to_string());
    }
    if !job.flags.no_eject {
        tail_args.push("-eject".to_string());
    }
    tail_args.push(job.image_path.to_string_lossy().into_owned());

    let (mut command, logged_args) = build_xorriso_command(&xorriso_bin, target.mode, &tail_args);
    let output = run_logged(&mut command, &logged_args, log)?;
    if output.exit_code != 0 {
        return Err(format!("xorriso 刻录失败: {}", failure_reason(&output)));
    }
    Ok(())
}

// ── Linux 多区段续刻（`xorriso -dev` 原生导入前序区段 + 重定位 LBA + 同名冲突策略） ──

#[derive(Clone, Debug, PartialEq, Eq)]
struct ExistingIsoNode {
    iso_path: String,
    is_dir: bool,
}

struct ExistingDiscProbe {
    status: String,
    free_bytes: Option<u64>,
    no_iso9660_image: bool,
    existing_files: usize,
    existing_dirs: usize,
    nodes: BTreeMap<String, ExistingIsoNode>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MappedAppendFile {
    host_path: String,
    iso_path: String,
    size_bytes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct AppendPlan {
    empty_dirs: Vec<String>,
    files: Vec<MappedAppendFile>,
    total_bytes: u64,
}

/// 向已有区段的可追加光盘多区段续刻文件 / 目录：
/// - 经 `xorriso -indev` 导入原盘完整 ISO9660 / Rock Ridge / Joliet 目录树并自动按 NWA 重定位新区段 LBA；
/// - 若检测与开刻之间光盘已变成空白盘，返回 `Ok(None)` 交回上层走 `master_image`（支持 >4 GiB ISO+UDF 桥）。
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(super) fn burn_append(job: &AppendJob<'_>, log: &Log) -> Result<Option<BurnOutcome>, String> {
    if cancel::is_cancel_requested() {
        return Err(cancel::CANCEL_MESSAGE.to_string());
    }
    let Some(xorriso_bin) = program_on_path("xorriso") else {
        return Err(XORRISO_MISSING.to_string());
    };
    let (device_path, selector) = if !job.device.path.is_empty() {
        (job.device.path.clone(), job.device.selector.clone())
    } else {
        let devices = list_devices()?;
        let Some(device) = devices.get(job.flags.device) else {
            return Err(format!(
                "--device {} 超出范围（共 {} 台，见 zpack burn devices）",
                job.flags.device,
                devices.len()
            ));
        };
        (device.path.clone(), device.selector.clone())
    };

    try_unmount_automounted_disc(&device_path);
    let target = resolve_burn_access_target(&xorriso_bin, &device_path, &selector);

    let probe = probe_existing_disc_tree(&xorriso_bin, &target.dev_node, target.mode)?;
    if probe.status == "blank" {
        return Ok(None);
    }
    if probe.status == "no-media" {
        return Err("光驱里没有放入光盘或介质无法识别".to_string());
    }
    if probe.status == "full" {
        return Err("这张光盘已封盘定稿，无法继续写入；请更换空白或可追加光盘".to_string());
    }
    if probe.no_iso9660_image {
        return Err(PURE_UDF_APPEND_DENIED.to_string());
    }

    // 先将网络共享（SMB / Linux GVFS FUSE）输入缓存到本机 0755/0644 临时目录，
    // 既杜绝刻录途中网络断流废盘，也规避 sudo xorriso（UID 0）无法直读用户 GVFS FUSE 的内核限制
    let staged_inputs = super::staging::stage_data_inputs_if_needed(
        job.inputs,
        false,
        ISO_SINGLE_FILE_LIMIT,
        job.temp_dir,
        log,
    )?;

    let mut nodes = probe.nodes;
    let plan = plan_append_operations(
        &staged_inputs.resolved_inputs,
        &mut nodes,
        job.flags.on_conflict,
        ISO_SINGLE_FILE_LIMIT,
        log,
    )?;

    if let Some(free) = probe.free_bytes
        && free > 0
        && plan.total_bytes > free
    {
        return Err(format!(
            "待续刻数据体积 {} 超过光盘可用容量 {}",
            format_bytes(plan.total_bytes as i64),
            format_bytes(free as i64)
        ));
    }

    if cancel::is_cancel_requested() {
        return Err(cancel::CANCEL_MESSAGE.to_string());
    }

    let should_close = job.flags.close || job.flags.mode == BurnMode::Mastered;
    let mut tail_args = vec![
        "-dev".to_string(),
        target.dev_node.clone(),
        "-joliet".to_string(),
        "on".to_string(),
        "-rockridge".to_string(),
        "on".to_string(),
        "-overwrite".to_string(),
        "nondir".to_string(),
    ];

    if let Some(given_vol) = job.volume_id.map(str::trim).filter(|text| !text.is_empty()) {
        let cleaned = super::sanitize_volume_id(given_vol);
        if cleaned != given_vol.to_ascii_uppercase() {
            crate::contract::emit_log(
                log.as_ref(),
                format!("卷标只能用 A-Z、0-9 和下划线，已改成 {cleaned}（原是 {given_vol}）"),
            );
        }
        tail_args.push("-volid".to_string());
        tail_args.push(cleaned);
    }

    if job.flags.speed > 0 {
        tail_args.push("-speed".to_string());
        tail_args.push(format_native_xorriso_speed(
            job.flags.speed,
            &job.device.media,
        ));
    }

    for empty_dir in &plan.empty_dirs {
        tail_args.push("-mkdir".to_string());
        tail_args.push(empty_dir.clone());
    }
    for mapped in &plan.files {
        tail_args.push("-map".to_string());
        tail_args.push(mapped.host_path.clone());
        tail_args.push(mapped.iso_path.clone());
    }

    tail_args.push("-close".to_string());
    tail_args.push(if should_close { "on" } else { "off" }.to_string());
    tail_args.push("-commit_eject".to_string());
    tail_args.push(if job.flags.no_eject { "none" } else { "all" }.to_string());

    crate::contract::emit_log(
        log.as_ref(),
        format!(
            "已读取光盘原有区段（原有 {} 个文件 / {} 个目录），本次续刻写入 {} 个文件（{}，{}）",
            probe.existing_files,
            probe.existing_dirs,
            plan.files.len(),
            format_bytes(plan.total_bytes as i64),
            if should_close {
                "续刻后封盘"
            } else {
                "续刻后保持可追加"
            },
        ),
    );

    let (mut command, logged_args) = build_xorriso_command(&xorriso_bin, target.mode, &tail_args);
    let output = run_logged(&mut command, &logged_args, log)?;
    if output.exit_code != 0 {
        return Err(format!("xorriso 续刻失败: {}", failure_reason(&output)));
    }

    Ok(Some(BurnOutcome {
        image: format!("xorriso-session:{device_path}"),
        size_bytes: plan.total_bytes,
        mode: job.flags.mode,
        close: should_close,
        blank: job.flags.blank,
    }))
}

fn format_native_xorriso_speed(speed: u64, media: &str) -> String {
    let upper = media.trim().to_ascii_uppercase();
    if upper.starts_with("BD") {
        format!("{speed}xBD")
    } else if upper.starts_with("DVD") {
        format!("{speed}xDVD")
    } else if upper.starts_with("CD") {
        format!("{speed}xCD")
    } else {
        speed.to_string()
    }
}

fn probe_existing_disc_tree(
    xorriso_bin: &Path,
    device_path: &str,
    mode: XorrisoInvokeMode,
) -> Result<ExistingDiscProbe, String> {
    let probe_args = vec![
        "-abort_on".to_string(),
        "NEVER".to_string(),
        "-indev".to_string(),
        device_path.to_string(),
        "-toc".to_string(),
        "-pkt_output".to_string(),
        "on".to_string(),
        "-find".to_string(),
        "/".to_string(),
        "-exec".to_string(),
        "lsdl".to_string(),
    ];
    let (mut cmd, _) = build_xorriso_command(xorriso_bin, mode, &probe_args);
    let output = run_with_lines(&mut cmd, "xorriso", None, |_| {})
        .map_err(|reason| format!("读取光盘原有区段失败: {reason}"))?;
    let combined = combined_output_text(&output);
    Ok(parse_existing_disc_probe(&combined))
}

fn strip_xorriso_pkt_prefix(line: &str) -> &str {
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

fn parse_existing_disc_probe(combined: &str) -> ExistingDiscProbe {
    let mut temp_dev = BurnDevice {
        index: 0,
        path: String::new(),
        vendor: String::new(),
        product: String::new(),
        media: String::new(),
        status: String::new(),
        total_bytes: None,
        used_bytes: None,
        free_bytes: None,
        selector: String::new(),
    };
    let mut cleaned_toc = String::new();
    let mut nodes: BTreeMap<String, ExistingIsoNode> = BTreeMap::new();
    let mut existing_files = 0usize;
    let mut existing_dirs = 0usize;

    for raw_line in combined.lines() {
        if raw_line.starts_with("R:")
            && let Some((iso_path, is_dir, _size)) = parse_pkt_lsdl_line(raw_line)
        {
            if iso_path != "/" {
                if is_dir {
                    existing_dirs += 1;
                } else {
                    existing_files += 1;
                }
                nodes.insert(
                    iso_path.to_lowercase(),
                    ExistingIsoNode { iso_path, is_dir },
                );
            }
            continue;
        }
        cleaned_toc.push_str(strip_xorriso_pkt_prefix(raw_line));
        cleaned_toc.push('\n');
    }

    apply_media_lines(&mut temp_dev, &cleaned_toc);
    let no_iso9660_image = cleaned_toc.contains("No ISO 9660 image");
    ExistingDiscProbe {
        status: temp_dev.status,
        free_bytes: temp_dev.free_bytes,
        no_iso9660_image,
        existing_files,
        existing_dirs,
        nodes,
    }
}

/// 解析 `xorriso -pkt_output on -find / -exec lsdl` 的结果行，例如：
/// `R:1: -rw-r--r--    1 0        0              21 Dec 27 13:47 '/照片 2026/图2.jpg'`
fn parse_pkt_lsdl_line(raw_line: &str) -> Option<(String, bool, u64)> {
    let payload = strip_xorriso_pkt_prefix(raw_line).trim_start();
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
    let raw_path = &payload[quote_start + 1..quote_end];
    let unescaped = raw_path.replace("'\\''", "'");
    if !unescaped.starts_with('/') {
        return None;
    }
    Some((unescaped, is_dir, size_bytes))
}

fn join_iso_path(parent_iso_dir: &str, leaf_name: &str) -> String {
    if parent_iso_dir.is_empty() || parent_iso_dir == "/" {
        format!("/{leaf_name}")
    } else {
        format!("{}/{leaf_name}", parent_iso_dir.trim_end_matches('/'))
    }
}

/// 将主机待续刻输入按 `on_conflict` 策略规划为确定的 `xorriso -mkdir / -map` 操作序列
fn plan_append_operations(
    inputs: &[String],
    existing_nodes: &mut BTreeMap<String, ExistingIsoNode>,
    on_conflict: BurnConflictPolicy,
    single_file_limit: u64,
    log: &Log,
) -> Result<AppendPlan, String> {
    let mut plan = AppendPlan::default();

    if inputs.len() == 1 && Path::new(&inputs[0]).is_dir() {
        plan_directory_children(
            Path::new(&inputs[0]),
            "/",
            existing_nodes,
            on_conflict,
            single_file_limit,
            &mut plan,
            log,
        )?;
    } else {
        for input in inputs {
            if cancel::is_cancel_requested() {
                return Err(cancel::CANCEL_MESSAGE.to_string());
            }
            let source_path = Path::new(input);
            let raw_name = crate::contract::gopath::base(input);
            plan_single_entry(
                source_path,
                "/",
                &raw_name,
                existing_nodes,
                on_conflict,
                single_file_limit,
                &mut plan,
                log,
            )?;
        }
    }

    if plan.files.is_empty() && plan.empty_dirs.is_empty() {
        return Err(
            "待追加的文件在光盘中均已存在（当前策略为「跳过同名文件」），无需重复刻录".to_string(),
        );
    }

    Ok(plan)
}

#[allow(clippy::too_many_arguments)]
fn plan_single_entry(
    source_path: &Path,
    parent_iso_dir: &str,
    raw_name: &str,
    existing_nodes: &mut BTreeMap<String, ExistingIsoNode>,
    on_conflict: BurnConflictPolicy,
    single_file_limit: u64,
    plan: &mut AppendPlan,
    log: &Log,
) -> Result<(), String> {
    let metadata = fs::metadata(source_path).map_err(|err| {
        format!(
            "读取文件信息失败 {}: {}",
            source_path.display(),
            crate::contract::gopath::go_io_error_text(&err)
        )
    })?;

    if metadata.is_dir() {
        let desired_iso = join_iso_path(parent_iso_dir, raw_name);
        let desired_key = desired_iso.to_lowercase();
        let target_iso_dir = match existing_nodes.get(&desired_key).cloned() {
            Some(existing) if existing.is_dir => existing.iso_path,
            Some(existing) => match on_conflict {
                BurnConflictPolicy::Fail => {
                    return Err(format!(
                        "光盘中已存在同名文件 `{}`（与待追加文件夹同名，当前策略为「遇同名报错」），已取消刻录",
                        existing.iso_path
                    ));
                }
                BurnConflictPolicy::Skip => {
                    crate::contract::emit_log(
                        log.as_ref(),
                        format!("跳过与光盘已有文件同名的目录: {}", existing.iso_path),
                    );
                    return Ok(());
                }
                BurnConflictPolicy::Rename | BurnConflictPolicy::Overwrite => {
                    let (renamed_leaf, renamed_iso) =
                        allocate_renamed_iso_path(parent_iso_dir, raw_name, true, existing_nodes);
                    crate::contract::emit_log(
                        log.as_ref(),
                        format!("光盘已有同名文件，目录改名为: {raw_name} -> {renamed_leaf}"),
                    );
                    renamed_iso
                }
            },
            None => {
                existing_nodes.insert(
                    desired_key,
                    ExistingIsoNode {
                        iso_path: desired_iso.clone(),
                        is_dir: true,
                    },
                );
                desired_iso
            }
        };

        let files_before = plan.files.len();
        let dirs_before = plan.empty_dirs.len();
        plan_directory_children(
            source_path,
            &target_iso_dir,
            existing_nodes,
            on_conflict,
            single_file_limit,
            plan,
            log,
        )?;
        if plan.files.len() == files_before && plan.empty_dirs.len() == dirs_before {
            plan.empty_dirs.push(target_iso_dir);
        }
        return Ok(());
    }

    if !metadata.is_file() {
        return Ok(());
    }

    let file_size = metadata.len();
    if file_size > single_file_limit {
        return Err(format!(
            "文件 {}（{}）超过 4 GiB，当前可追加光盘的原有区段不含 UDF，无法直接追加超大单文件；请使用空白光盘刻录（会自动启用 ISO + UDF 桥）",
            raw_name,
            format_bytes(file_size as i64)
        ));
    }

    let desired_iso = join_iso_path(parent_iso_dir, raw_name);
    let desired_key = desired_iso.to_lowercase();
    let final_iso = match existing_nodes.get(&desired_key).cloned() {
        None => {
            existing_nodes.insert(
                desired_key,
                ExistingIsoNode {
                    iso_path: desired_iso.clone(),
                    is_dir: false,
                },
            );
            desired_iso
        }
        Some(existing) if existing.is_dir => match on_conflict {
            BurnConflictPolicy::Fail => {
                return Err(format!(
                    "光盘中已存在同名文件夹 `{}`（当前策略为「遇同名报错」），已取消刻录",
                    existing.iso_path
                ));
            }
            BurnConflictPolicy::Skip => {
                crate::contract::emit_log(
                    log.as_ref(),
                    format!("跳过与光盘已有目录同名的文件: {}", existing.iso_path),
                );
                return Ok(());
            }
            BurnConflictPolicy::Rename | BurnConflictPolicy::Overwrite => {
                let (renamed_leaf, renamed_iso) =
                    allocate_renamed_iso_path(parent_iso_dir, raw_name, false, existing_nodes);
                crate::contract::emit_log(
                    log.as_ref(),
                    format!("光盘已有同名目录，文件改名为: {raw_name} -> {renamed_leaf}"),
                );
                renamed_iso
            }
        },
        Some(existing) => match on_conflict {
            BurnConflictPolicy::Fail => {
                return Err(format!(
                    "光盘中已存在同名文件 `{}`（当前策略为「遇同名报错」），已取消刻录",
                    existing.iso_path
                ));
            }
            BurnConflictPolicy::Skip => {
                crate::contract::emit_log(
                    log.as_ref(),
                    format!("跳过光盘已有同名文件: {}", existing.iso_path),
                );
                return Ok(());
            }
            BurnConflictPolicy::Overwrite => {
                crate::contract::emit_log(
                    log.as_ref(),
                    format!(
                        "覆盖光盘同名文件目录入口（原版占用的旧物理扇区仍保留）: {}",
                        existing.iso_path
                    ),
                );
                existing.iso_path
            }
            BurnConflictPolicy::Rename => {
                let (renamed_leaf, renamed_iso) =
                    allocate_renamed_iso_path(parent_iso_dir, raw_name, false, existing_nodes);
                crate::contract::emit_log(
                    log.as_ref(),
                    format!("光盘已有同名条目，本次追加改名为: {raw_name} -> {renamed_leaf}"),
                );
                renamed_iso
            }
        },
    };

    plan.total_bytes = plan.total_bytes.saturating_add(file_size);
    plan.files.push(MappedAppendFile {
        host_path: source_path.to_string_lossy().into_owned(),
        iso_path: final_iso,
        size_bytes: file_size,
    });
    Ok(())
}

fn plan_directory_children(
    host_dir: &Path,
    target_iso_dir: &str,
    existing_nodes: &mut BTreeMap<String, ExistingIsoNode>,
    on_conflict: BurnConflictPolicy,
    single_file_limit: u64,
    plan: &mut AppendPlan,
    log: &Log,
) -> Result<(), String> {
    let entries = fs::read_dir(host_dir).map_err(|err| {
        format!(
            "读取目录失败 {}: {}",
            host_dir.display(),
            crate::contract::gopath::go_io_error_text(&err)
        )
    })?;
    let mut children: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| {
            format!(
                "读取目录项失败 {}: {}",
                host_dir.display(),
                crate::contract::gopath::go_io_error_text(&err)
            )
        })?;
        children.push(entry.path());
    }
    children.sort();

    for child_path in children {
        if cancel::is_cancel_requested() {
            return Err(cancel::CANCEL_MESSAGE.to_string());
        }
        let Some(name_os) = child_path.file_name() else {
            continue;
        };
        let entry_name = name_os.to_string_lossy().into_owned();
        plan_single_entry(
            &child_path,
            target_iso_dir,
            &entry_name,
            existing_nodes,
            on_conflict,
            single_file_limit,
            plan,
            log,
        )?;
    }
    Ok(())
}

fn allocate_renamed_iso_path(
    parent_iso_dir: &str,
    raw_name: &str,
    is_dir: bool,
    existing_nodes: &mut BTreeMap<String, ExistingIsoNode>,
) -> (String, String) {
    let (stem, extension) = if is_dir {
        (raw_name, "")
    } else {
        let ext = crate::contract::gopath::ext(raw_name);
        (raw_name.strip_suffix(ext).unwrap_or(raw_name), ext)
    };
    let mut suffix = 2usize;
    loop {
        let candidate_leaf = format!("{stem}-{suffix}{extension}");
        let candidate_iso = join_iso_path(parent_iso_dir, &candidate_leaf);
        let key = candidate_iso.to_lowercase();
        if let std::collections::btree_map::Entry::Vacant(vacant) = existing_nodes.entry(key) {
            vacant.insert(ExistingIsoNode {
                iso_path: candidate_iso.clone(),
                is_dir,
            });
            return (candidate_leaf, candidate_iso);
        }
        suffix += 1;
    }
}

/// `xorriso -devices` 的一行：`0 -dev '/dev/sr0' rwrw-- : 'HL-DT-ST' 'BDDVDRW GGC-H20L'`
/// → 设备节点、厂商、型号；不是这一种行返回 None
fn parse_device_line(line: &str) -> Option<(String, String, String)> {
    let rest = line.trim_start();
    let digits = rest
        .bytes()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if digits == 0 {
        return None;
    }
    let rest = rest[digits..].trim_start();
    let rest = rest.strip_prefix("-dev")?.trim_start();
    let (path, rest) = quoted(rest)?;
    // 权限位那一列（rwrw-- 这样）
    let (_, rest) = rest.trim_start().split_once(char::is_whitespace)?;
    let rest = rest.trim_start().strip_prefix(':')?.trim_start();
    let (vendor, rest) = quoted(rest)?;
    let (product, _) = quoted(rest.trim_start())?;
    Some((path, vendor, product))
}

/// 单引号里的那一段，以及它后面的余文
fn quoted(text: &str) -> Option<(String, &str)> {
    let inner = text.strip_prefix('\'')?;
    let end = inner.find('\'')?;
    Some((inner[..end].to_string(), &inner[end + 1..]))
}

/// `xorriso -toc` 的输出里认三行：介质类型（Media current）、介质状态（Media status）与物理块数（Media blocks）
fn apply_media_lines(device: &mut BurnDevice, toc: &str) {
    let mut readable_blocks: Option<u64> = None;
    let mut writable_blocks: Option<u64> = None;
    let mut overall_blocks: Option<u64> = None;

    for line in toc.lines() {
        if let Some(kind) = toc_field(line, "Media current") {
            device.media = kind.trim().to_string();
        } else if let Some(status) = toc_field(line, "Media status") {
            device.status = normalize_status(status.trim()).to_string();
        } else if let Some(blocks_line) = toc_field(line, "Media blocks") {
            let (readable, writable, overall) = parse_media_blocks(blocks_line);
            readable_blocks = readable;
            writable_blocks = writable;
            overall_blocks = overall;
        }
    }

    if device.status == "no-media" {
        device.total_bytes = None;
        device.used_bytes = None;
        device.free_bytes = None;
        return;
    }

    let used = readable_blocks.map(|blocks| blocks.saturating_mul(DISC_SECTOR_BYTES));
    let free = writable_blocks.map(|blocks| blocks.saturating_mul(DISC_SECTOR_BYTES));
    let overall = overall_blocks.map(|blocks| blocks.saturating_mul(DISC_SECTOR_BYTES));

    if device.status == "blank" {
        let capacity = overall.or(free).filter(|&bytes| bytes > 0);
        device.total_bytes = capacity;
        device.used_bytes = capacity.map(|_| 0);
        device.free_bytes = capacity;
    } else {
        let total = overall.or_else(|| match (used, free) {
            (Some(used_val), Some(free_val)) => Some(used_val.saturating_add(free_val)),
            (Some(used_val), None) => Some(used_val),
            (None, Some(free_val)) => Some(free_val),
            (None, None) => None,
        });
        device.total_bytes = total;
        device.used_bytes = used;
        device.free_bytes =
            free.or_else(|| (device.status == "full" && total.is_some()).then_some(0));
    }
}

/// 解析 `xorriso -toc` 的 `Media blocks` 行，如：
/// `67376 readable , 2189504 writable , 2256880 overall` 或 `2295104 readable`
fn parse_media_blocks(raw: &str) -> (Option<u64>, Option<u64>, Option<u64>) {
    let mut readable = None;
    let mut writable = None;
    let mut overall = None;
    for segment in raw.split(',') {
        let mut parts = segment.split_whitespace();
        let Some(count_text) = parts.next() else {
            continue;
        };
        let Some(label) = parts.next() else {
            continue;
        };
        let Ok(blocks) = count_text.parse::<u64>() else {
            continue;
        };
        match label {
            "readable" => readable = Some(blocks),
            "writable" => writable = Some(blocks),
            "overall" => overall = Some(blocks),
            _ => {}
        }
    }
    (readable, writable, overall)
}

/// `  Media status :  is blank` → 冒号后面的那一段；不是这个字段的行返回 None
fn toc_field<'a>(line: &'a str, field: &str) -> Option<&'a str> {
    let rest = line.trim_start().strip_prefix(field)?.trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    Some(rest)
}

/// xorriso 的状态短语 → blank / appendable / full / no-media；别的不认识的原样给（Go 版把「已写满、不可追加」判成了可追加）
fn normalize_status(raw: &str) -> &str {
    // 「不可追加」的字面里含「可追加」，所以先判它
    if raw.contains("not present") {
        "no-media"
    } else if raw.contains("is not appendable") {
        "full"
    } else if raw.contains("blank") {
        "blank"
    } else if raw.contains("appendable") {
        "appendable"
    } else {
        raw
    }
}

/// PATH 上有没有这个程序
fn program_on_path(name: &str) -> Option<PathBuf> {
    let search_path = std::env::var_os("PATH")?;
    std::env::split_paths(&search_path).find_map(|directory| {
        let candidate = directory.join(name);
        std::fs::metadata(&candidate)
            .is_ok_and(|metadata| metadata.is_file())
            .then_some(candidate)
    })
}

/// 跑一个外部程序：命令行先记进过程日志，它的输出每读到一行就转发一行（带上时间戳）；
/// 若遇到 `xorriso : UPDATE : Writing: ... XX.X%` 写入进度行，同步转换为 GUI 标准进度条。
fn run_logged(command: &mut Command, arguments: &[String], log: &Log) -> Result<RunOutput, String> {
    crate::contract::emit_log(
        log.as_ref(),
        format!(
            "{} {}",
            command.get_program().to_string_lossy(),
            arguments.join(" ")
        ),
    );
    let sink = Arc::clone(log);
    run_with_lines(command, "xorriso", None, move |line| {
        if let Some(progress_line) = translate_xorriso_progress_line(line) {
            crate::contract::emit_log(sink.as_ref(), progress_line);
        } else {
            crate::contract::emit_log(sink.as_ref(), line.to_string());
        }
    })
}

/// 将 `xorriso : UPDATE : Writing:       1440s    7.2%   fifo  98%  buf  99%   4.0xD`
/// 转为 GUI 识别的 `刻录中 ██░░░░ 7.2% | 4.0xD` 标准进度行
fn translate_xorriso_progress_line(line: &str) -> Option<String> {
    let (_, after_writing) = line.split_once("Writing:")?;
    let mut percent_val: Option<f64> = None;
    let mut speed_token: Option<&str> = None;
    for token in after_writing.split_whitespace() {
        if percent_val.is_none()
            && let Some(num_str) = token.strip_suffix('%')
            && let Ok(parsed) = num_str.parse::<f64>()
        {
            percent_val = Some(parsed.clamp(0.0, 100.0));
            continue;
        }
        if (token.ends_with("xC") || token.ends_with("xD") || token.ends_with("xB"))
            && token.bytes().next().is_some_and(|b| b.is_ascii_digit())
        {
            speed_token = Some(token);
        }
    }
    let pct = percent_val?;
    let bar = render_progress_bar(pct / 100.0, PROGRESS_BAR_WIDTH);
    match speed_token {
        Some(speed) => Some(format!("刻录中 {bar} {pct:.1}% | {speed}")),
        None => Some(format!("刻录中 {bar} {pct:.1}%")),
    }
}

/// 失败原因：输出里的非空行不超过 3 行就全要，多了只要末 3 行（xorriso 的 -v 日志很长，结论在末尾）
fn failure_reason(output: &RunOutput) -> String {
    let lines = output.tail_lines(3);
    if lines.is_empty() {
        format!("退出码 {}", output.exit_code)
    } else {
        lines.join("；")
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::sync::Mutex;

    use super::*;
    use crate::contract::LogLine;

    /// xorriso -devices 的行：序号、-dev、带引号的设备节点、权限位、冒号、带引号的厂商与型号
    #[test]
    fn device_lines_are_parsed() {
        assert_eq!(
            parse_device_line("0 -dev '/dev/sr0' rwrw-- : 'HL-DT-ST' 'BDDVDRW GGC-H20L'"),
            Some((
                "/dev/sr0".to_string(),
                "HL-DT-ST".to_string(),
                "BDDVDRW GGC-H20L".to_string()
            ))
        );
        assert_eq!(
            parse_device_line("1 -dev '/dev/sr1' rwrw-- : 'Optiarc' 'DVD RW AD-7170A'"),
            Some((
                "/dev/sr1".to_string(),
                "Optiarc".to_string(),
                "DVD RW AD-7170A".to_string()
            ))
        );
        assert_eq!(
            parse_device_line("xorriso 1.5.4 : RockRidge filesystem formatter"),
            None
        );
        assert_eq!(
            parse_device_line("0 -dev '/dev/sr0' rwrw-- : '' ''"),
            Some(("/dev/sr0".to_string(), String::new(), String::new()))
        );
    }

    /// -toc 的两行落在介质类型与状态上；状态的几种写法各归各位
    #[test]
    fn toc_lines_fill_in_the_media() {
        let mut device = BurnDevice {
            index: 0,
            path: "/dev/sr0".to_string(),
            vendor: String::new(),
            product: String::new(),
            media: String::new(),
            status: String::new(),
            total_bytes: None,
            used_bytes: None,
            free_bytes: None,
            selector: String::new(),
        };
        apply_media_lines(
            &mut device,
            "Media current : DVD-R\nMedia status : is blank\nMedia blocks : 0 readable , 2298496 writable , 2298496 overall\nMedia summary: 0 sessions, 0 tracks\n",
        );
        assert_eq!(device.media, "DVD-R");
        assert_eq!(device.status, "blank");
        assert_eq!(device.total_bytes, Some(2_298_496 * DISC_SECTOR_BYTES));
        assert_eq!(device.used_bytes, Some(0));
        assert_eq!(device.free_bytes, Some(2_298_496 * DISC_SECTOR_BYTES));

        apply_media_lines(
            &mut device,
            "Media current : DVD-R\nMedia status : is written , is appendable\nMedia blocks : 67376 readable , 2189504 writable , 2256880 overall\n",
        );
        assert_eq!(device.status, "appendable");
        assert_eq!(device.total_bytes, Some(2_256_880 * DISC_SECTOR_BYTES));
        assert_eq!(device.used_bytes, Some(67_376 * DISC_SECTOR_BYTES));
        assert_eq!(device.free_bytes, Some(2_189_504 * DISC_SECTOR_BYTES));

        apply_media_lines(
            &mut device,
            "Media current : DVD-R\nMedia status : is written , is not appendable\nMedia blocks : 2295104 readable\n",
        );
        assert_eq!(device.status, "full");
        assert_eq!(device.total_bytes, Some(2_295_104 * DISC_SECTOR_BYTES));
        assert_eq!(device.used_bytes, Some(2_295_104 * DISC_SECTOR_BYTES));
        assert_eq!(device.free_bytes, Some(0));

        assert_eq!(normalize_status("is written , is appendable"), "appendable");
        assert_eq!(normalize_status("is written , is not appendable"), "full");
        assert_eq!(normalize_status("is not present"), "no-media");
        assert_eq!(normalize_status("something else"), "something else");
        assert_eq!(
            toc_field("Media blocks : 2295104 readable", "Media blocks"),
            Some("2295104 readable")
        );
        assert_eq!(toc_field("Drive current : /dev/sr0", "Media current"), None);
        assert!(is_no_drives_found(
            "xorriso : SORRY : No drives found\nxorriso : NOTE : -return_with SORRY 32"
        ));
        assert!(is_sr_device_name("sr0"));
        assert!(is_sr_device_name("sr12"));
        assert!(!is_sr_device_name("sr"));
        assert!(!is_sr_device_name("sda1"));

        let combined = combined_output_text(&RunOutput {
            exit_code: 0,
            stdout: b"Media current : DVD-R\n".to_vec(),
            stderr: b"Media status : is blank\n".to_vec(),
        });
        assert!(combined.contains("Media current : DVD-R"));
        assert!(combined.contains("Media status : is blank"));

        let perm_msg = format_permission_denied_drives(&["/dev/sr0（HL-DT-ST DVDRAM）".to_owned()]);
        assert!(perm_msg.contains("/dev/sr0"));
        assert!(perm_msg.contains("cdrom"));
    }

    /// 跑外部程序的那一层：命令行先记进过程日志，输出逐行跟上；失败原因取末几行
    #[test]
    fn running_a_program_logs_and_explains() {
        #[cfg(unix)]
        {
            let lines = Arc::new(Mutex::new(Vec::new()));
            let sink = Arc::clone(&lines);
            let log: Log = Arc::new(move |line| {
                sink.lock().expect("日志锁").push(line.message.clone());
            });
            let script = "echo first; echo second 1>&2; exit 3";
            let mut command = Command::new("sh");
            command.args(["-c", script]);
            let arguments = vec!["-c".to_string(), script.to_string()];
            let output = run_logged(&mut command, &arguments, &log).expect("跑得起来");
            assert_eq!(output.exit_code, 3);
            assert_eq!(output.tail_lines(3), ["first", "second"]);
            let mut logged = lines.lock().expect("日志锁").clone();
            assert_eq!(logged.remove(0), format!("sh -c {script}"));
            // 两个流各一个线程，先后不保证
            logged.sort();
            assert_eq!(logged, ["first", "second"]);
            assert!(program_on_path("sh").is_some());
        }

        // 不超过 3 行全要，多了只要末 3 行
        let output = RunOutput {
            exit_code: 1,
            stdout: b"a\nb\n".to_vec(),
            stderr: b"c\n \n".to_vec(),
        };
        assert_eq!(failure_reason(&output), "a；b；c");
        let output = RunOutput {
            exit_code: 1,
            stdout: b"a\nb\nc\nd\ne\n".to_vec(),
            stderr: Vec::new(),
        };
        assert_eq!(failure_reason(&output), "c；d；e");
        let output = RunOutput {
            exit_code: 9,
            stdout: Vec::new(),
            stderr: b" \n".to_vec(),
        };
        assert_eq!(failure_reason(&output), "退出码 9");

        assert_eq!(program_on_path("zpack-no-such-program-please"), None);
    }

    #[test]
    fn xorriso_pkt_lsdl_and_append_conflict_policies_work() {
        let sample = "\
I:1: Media current: DVD-R\n\
I:1: Media status : is written , is appendable\n\
I:1: Media blocks : 192 readable , 100000 writable , 100192 overall\n\
R:1: drwxr-xr-x    1 0        0               0 Dec 27 13:47 '/'\n\
R:1: -rw-r--r--    1 0        0              16 Dec 27 13:47 '/报告.txt'\n\
R:1: drwxr-xr-x    1 0        0               0 Dec 27 13:47 '/照片 2026'\n\
R:1: -rw-r--r--    1 0        0              13 Dec 27 13:47 '/照片 2026/图1.jpg'\n";
        let probe = parse_existing_disc_probe(sample);
        assert_eq!(probe.status, "appendable");
        assert!(!probe.no_iso9660_image);
        assert_eq!(probe.existing_files, 2);
        assert_eq!(probe.existing_dirs, 1);
        assert_eq!(probe.free_bytes, Some(100_000 * DISC_SECTOR_BYTES));

        let pure_udf_sample = "\
M:1: xorriso : NOTE : Loading ISO image tree from LBA 0\n\
M:1: libisoburn: WARNING : No ISO 9660 image at LBA 0. Creating blank image.\n\
I:1: Media current: DVD-R sequential recording\n\
I:1: Media status : is written , is appendable\n\
I:1: Media summary: 1 session, 65264 data blocks,  127m data, 4305m free\n\
I:1: Volume id    : 'ISOIMAGE'\n\
R:1: drwxr-xr-x    1 0        0               0 Dec 27 22:30 '/'\n";
        let udf_probe = parse_existing_disc_probe(pure_udf_sample);
        assert_eq!(udf_probe.status, "appendable");
        assert!(udf_probe.no_iso9660_image);
        assert_eq!(udf_probe.existing_files, 0);

        let sg_target = XorrisoAccessTarget {
            mode: XorrisoInvokeMode {
                use_sudo: false,
                use_sg_family: true,
            },
            dev_node: "/dev/sg1".to_owned(),
        };
        assert_eq!(
            XorrisoAccessTarget::decode_selector(&sg_target.encode_selector()),
            Some(sg_target)
        );

        let scratch =
            std::env::temp_dir().join(format!("zpack-linux-append-plan-{}", std::process::id()));
        let _ = fs::remove_dir_all(&scratch);
        fs::create_dir_all(scratch.join("照片 2026")).expect("建目录");
        let dup_report = scratch.join("报告.txt");
        let new_photo = scratch.join("照片 2026").join("图2.jpg");
        fs::write(&dup_report, b"new report").expect("写文件");
        fs::write(&new_photo, b"photo2").expect("写文件");

        let inputs = vec![
            dup_report.to_string_lossy().into_owned(),
            scratch.join("照片 2026").to_string_lossy().into_owned(),
        ];
        let log: Log = Arc::new(|_: &LogLine| {});

        // 1. Rename 策略：同名文件自动改名为 /报告-2.txt，同名文件夹合并追加 /照片 2026/图2.jpg
        let mut nodes_rename = probe.nodes.clone();
        let plan_rename = plan_append_operations(
            &inputs,
            &mut nodes_rename,
            BurnConflictPolicy::Rename,
            ISO_SINGLE_FILE_LIMIT,
            &log,
        )
        .expect("Rename 规划成功");
        assert_eq!(plan_rename.files.len(), 2);
        assert_eq!(plan_rename.files[0].iso_path, "/报告-2.txt");
        assert_eq!(plan_rename.files[1].iso_path, "/照片 2026/图2.jpg");

        // 2. Skip 策略：跳过 /报告.txt，只追加 /照片 2026/图2.jpg
        let mut nodes_skip = probe.nodes.clone();
        let plan_skip = plan_append_operations(
            &inputs,
            &mut nodes_skip,
            BurnConflictPolicy::Skip,
            ISO_SINGLE_FILE_LIMIT,
            &log,
        )
        .expect("Skip 规划成功");
        assert_eq!(plan_skip.files.len(), 1);
        assert_eq!(plan_skip.files[0].iso_path, "/照片 2026/图2.jpg");

        // 3. Overwrite 策略：原路径替换 /报告.txt
        let mut nodes_overwrite = probe.nodes.clone();
        let plan_overwrite = plan_append_operations(
            &inputs,
            &mut nodes_overwrite,
            BurnConflictPolicy::Overwrite,
            ISO_SINGLE_FILE_LIMIT,
            &log,
        )
        .expect("Overwrite 规划成功");
        assert_eq!(plan_overwrite.files.len(), 2);
        assert_eq!(plan_overwrite.files[0].iso_path, "/报告.txt");

        // 4. Fail 策略：遇同名立即报错中止
        let mut nodes_fail = probe.nodes.clone();
        let fail_err = plan_append_operations(
            &inputs,
            &mut nodes_fail,
            BurnConflictPolicy::Fail,
            ISO_SINGLE_FILE_LIMIT,
            &log,
        )
        .expect_err("Fail 应报错中止");
        assert!(fail_err.contains("/报告.txt"));

        assert_eq!(format_native_xorriso_speed(8, "DVD-R"), "8xDVD");
        assert_eq!(format_native_xorriso_speed(4, "BD-RE"), "4xBD");
        assert!(is_overwritable_media("DVD+RW"));
        assert!(is_overwritable_media("DVD+RW DL"));
        assert!(is_overwritable_media("DVD-RAM"));
        assert!(!is_overwritable_media("DVD-RW"));
        assert!(!is_overwritable_media("DVD-R"));
        assert!(
            translate_xorriso_progress_line(
                "xorriso : UPDATE : Writing:       1440s   42.5%   fifo  98%  buf  99%   4.0xD"
            )
            .is_some_and(|text| text.contains("42.5%") && text.contains("4.0xD"))
        );

        let _ = fs::remove_dir_all(&scratch);
    }

    /// 没装 xorriso：枚举与刻录都报安装引导（装了的机器上这一条不比——那上面是真的在问光驱）
    #[test]
    fn missing_xorriso_is_reported() {
        if program_on_path("xorriso").is_some() {
            return;
        }
        assert_eq!(list_devices().unwrap_err(), XORRISO_MISSING);
        let device = BurnDevice {
            index: 0,
            path: "/dev/sr0".to_string(),
            vendor: String::new(),
            product: String::new(),
            media: String::new(),
            status: String::new(),
            total_bytes: None,
            used_bytes: None,
            free_bytes: None,
            selector: String::new(),
        };
        let job = BurnJob {
            image_path: std::path::Path::new("/nonexistent-zpack-probe/disc.iso"),
            flags: &crate::burn::BurnFlags::default(),
            device: &device,
        };
        let log: Log = Arc::new(|_: &LogLine| {});
        assert_eq!(burn_image(&job, &log).unwrap_err(), XORRISO_MISSING);
    }
}
