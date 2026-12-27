//! Linux 的刻录引擎：xorriso。
//!
//! libburn（xorriso 背后的刻录库）是 GPL 的，链不进产物；当外部程序调没有这个问题——用户自己装的。
//! 镜像制作不归它管（[`super::master`] 是纯 Rust 的），它只负责枚举刻录机与把镜像写进光盘。
//!
//! 这一段没有在真机上跑过（开发机是 mac，也没有光驱）：输出格式照 xorriso 的文档与 Go 版的正则移植，
//! 解析函数有单测（喂的是 xorriso 实际输出的样子）。

use std::process::Command;
use std::sync::Arc;

use super::{BurnDevice, BurnJob, DISC_SECTOR_BYTES, Log};
use crate::process::{RunOutput, run_with_lines};

/// 没装 xorriso 时的安装引导
const XORRISO_MISSING: &str = "未找到 xorriso（Linux 刻录引擎）——请安装：sudo apt install xorriso / sudo dnf install xorriso / sudo pacman -S xorriso";

/// 枚举刻录机：`xorriso -devices` 一行一台，再逐台 `-toc` 问介质（问不到留空，不挡枚举）
pub(super) fn list_devices() -> Result<Vec<BurnDevice>, String> {
    if program_on_path("xorriso").is_none() {
        return Err(XORRISO_MISSING.to_string());
    }
    let mut command = Command::new("xorriso");
    command.arg("-devices");
    let output = run_with_lines(&mut command, "xorriso", None, |_| {})
        .map_err(|reason| format!("xorriso -devices 失败: {reason}"))?;
    if output.exit_code != 0 {
        return Err(format!(
            "xorriso -devices 失败: {}",
            failure_reason(&output)
        ));
    }
    let mut devices = Vec::new();
    for line in output.stdout_text().lines() {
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
        toc.args(["-dev", &device.path, "-toc"]);
        if let Ok(toc_output) = run_with_lines(&mut toc, "xorriso", None, |_| {}) {
            apply_media_lines(&mut device, &toc_output.stdout_text());
        }
        devices.push(device);
    }
    Ok(devices)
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
fn program_on_path(name: &str) -> Option<std::path::PathBuf> {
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
