//! Linux 的刻录引擎：xorriso。
//!
//! libburn（xorriso 背后的刻录库）是 GPL 的，链不进产物；当外部程序调没有这个问题——用户自己装的。
//! 镜像制作不归它管（[`super::master`] 是纯 Rust 的），它只负责枚举刻录机与把镜像写进光盘。
//!
//! 这一段没有在真机上跑过（开发机是 mac，也没有光驱）：输出格式照 xorriso 的文档与 Go 版的正则移植，
//! 解析函数有单测（喂的是 xorriso 实际输出的样子）。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use super::{BurnDevice, BurnJob, DISC_SECTOR_BYTES, Log};
use crate::process::{RunOutput, run_with_lines};

/// Linux sysfs 块设备目录（用于无权限时仍能识别 `/dev/sr*` 物理光驱）
const SYS_BLOCK_DIR: &str = "/sys/block";

/// Linux 设备节点目录
const DEV_DIR: &str = "/dev";

/// 没装 xorriso 时的安装引导
const XORRISO_MISSING: &str = "未找到 xorriso（Linux 刻录引擎）——请安装：sudo apt install xorriso / sudo dnf install xorriso / sudo pacman -S xorriso";

/// 枚举刻录机：`xorriso -devices` 一行一台，再逐台 `-toc` 问介质（问不到留空，不挡枚举）。
/// 当无任何可访问光驱时，`xorriso -devices` 会返回退出码 32 与 `No drives found`：
/// - 若宿主机确实没有 `/dev/sr*` 物理光驱，按 macOS/Windows 一致约定返回空列表 `Ok([])`，不报错也不刷 Debug 日志；
/// - 若存在 `/dev/sr*` 但被权限或麒麟 `kysec` 设备管控拦住，则返回带设备节点与放行命令的中文引导。
pub(super) fn list_devices() -> Result<Vec<BurnDevice>, String> {
    if program_on_path("xorriso").is_none() {
        return Err(XORRISO_MISSING.to_string());
    }
    let mut command = Command::new("xorriso");
    command.arg("-devices");
    let output = run_with_lines(&mut command, "xorriso", None, |_| {})
        .map_err(|reason| format!("xorriso -devices 失败: {reason}"))?;
    let mut combined = combined_output_text(&output);
    let mut devices = collect_devices_from_output(&combined, false);

    // 部分 Linux / 麒麟机型默认 `sr` 驱动探测不到或被挂载占用，自动尝试 SCSI generic (`sg`) 设备族再扫一次
    if devices.is_empty() && (is_no_drives_found(&combined) || output.exit_code == 0) {
        let mut sg_command = Command::new("xorriso");
        sg_command.args(["-scsi_dev_family", "sg", "-devices"]);
        if let Ok(sg_output) = run_with_lines(&mut sg_command, "xorriso", None, |_| {}) {
            let sg_combined = combined_output_text(&sg_output);
            let sg_devices = collect_devices_from_output(&sg_combined, true);
            if !sg_devices.is_empty() {
                devices = sg_devices;
                combined = sg_combined;
            }
        }
    }

    if !devices.is_empty() {
        return Ok(devices);
    }

    if is_no_drives_found(&combined) || output.exit_code == 0 {
        let detected_hw = discover_optical_block_devices(Path::new(SYS_BLOCK_DIR), Path::new(DEV_DIR));
        if detected_hw.is_empty() {
            return Ok(Vec::new());
        }
        return Err(format_permission_denied_drives(&detected_hw));
    }

    Err(format!(
        "xorriso -devices 失败: {}",
        failure_reason(&output)
    ))
}

fn collect_devices_from_output(combined: &str, use_sg_family: bool) -> Vec<BurnDevice> {
    let mut devices = Vec::new();
    for line in combined.lines() {
        let Some((path, vendor, product)) = parse_device_line(line) else {
            continue;
        };
        let mut device = BurnDevice {
            index: devices.len(),
            selector: path.clone(),
            path,
            vendor,
            product,
            media: String::new(),
            status: String::new(),
            total_bytes: None,
            used_bytes: None,
            free_bytes: None,
        };
        let mut toc = Command::new("xorriso");
        if use_sg_family {
            toc.args(["-scsi_dev_family", "sg"]);
        }
        toc.args(["-dev", &device.path, "-toc"]);
        if let Ok(toc_output) = run_with_lines(&mut toc, "xorriso", None, |_| {}) {
            apply_media_lines(&mut device, &combined_output_text(&toc_output));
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

/// 扫描 `/sys/block/sr*` 与 `/dev/sr*` 识别宿主机物理光驱（不要求对 `/dev/sr*` 具备写权限）
fn discover_optical_block_devices(sys_block_dir: &Path, dev_dir: &Path) -> Vec<String> {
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
        .map(|name| {
            let dev_path = dev_dir.join(&name);
            let device_meta_dir = sys_block_dir.join(&name).join("device");
            let vendor = fs::read_to_string(device_meta_dir.join("vendor"))
                .ok()
                .map(|raw| raw.trim().to_owned())
                .unwrap_or_default();
            let model = fs::read_to_string(device_meta_dir.join("model"))
                .ok()
                .map(|raw| raw.trim().to_owned())
                .unwrap_or_default();
            let label = format!("{vendor} {model}").trim().to_owned();
            if label.is_empty() {
                dev_path.display().to_string()
            } else {
                format!("{}（{label}）", dev_path.display())
            }
        })
        .collect()
}

fn is_sr_device_name(name: &str) -> bool {
    name.strip_prefix("sr")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_digit()))
}

fn format_permission_denied_drives(hardware_drives: &[String]) -> String {
    let joined = hardware_drives.join("、");
    format!(
        "系统已发现光驱 {joined}，但当前用户无权直接读写设备（xorriso 未能打开）——请将当前用户加入 cdrom 组（sudo usermod -aG cdrom $USER 后重新登录），或检查银河麒麟安全中心外设/光驱写权限"
    )
}

/// 把镜像写进光盘：xorriso 的 cdrecord 外壳（不封盘加 -multi，以后还能追加；--close 不加）
pub(super) fn burn_image(job: &BurnJob<'_>, log: &Log) -> Result<(), String> {
    if program_on_path("xorriso").is_none() {
        return Err(XORRISO_MISSING.to_string());
    }
    let device_path = if !job.device.path.is_empty() {
        job.device.path.clone()
    } else {
        let devices = list_devices()?;
        let Some(device) = devices.get(job.flags.device) else {
            return Err(format!(
                "--device {} 超出范围（共 {} 台，见 zpack burn devices）",
                job.flags.device,
                devices.len()
            ));
        };
        device.path.clone()
    };
    let mut command = Command::new("xorriso");
    let mut arguments = vec![
        "-as".to_string(),
        "cdrecord".to_string(),
        "-v".to_string(),
        format!("dev={device_path}"),
    ];
    if job.flags.speed > 0 {
        arguments.push(format!("speed={}", job.flags.speed));
    }
    if job.flags.blank {
        // 按介质自动选擦除方式（CD-RW / DVD-RW 的擦法不同）
        arguments.push("blank=as_needed".to_string());
    }
    if !job.flags.close {
        arguments.push("-multi".to_string());
    }
    if !job.flags.no_eject {
        arguments.push("-eject".to_string());
    }
    arguments.push(job.image_path.to_string_lossy().into_owned());
    command.args(&arguments);
    let output = run_logged(&mut command, &arguments, log)?;
    if output.exit_code != 0 {
        return Err(format!("xorriso 刻录失败: {}", failure_reason(&output)));
    }
    Ok(())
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
        device.free_bytes = free.or_else(|| (device.status == "full" && total.is_some()).then_some(0));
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

/// 跑一个外部程序：命令行先记进过程日志，它的输出每读到一行就转发一行（带上时间戳）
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
        crate::contract::emit_log(sink.as_ref(), line.to_string());
    })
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
