//! burn 命令的 CLI 面：光盘刻录（设备枚举 + 镜像 / 目录 / 文件刻录）。
//!
//! 命令关了 cobra 的旗标解析：手写扫描——未知旗标静默忽略；带值旗标只认「旗标名 + 下一个参数」这一种
//! 形态，以 `-` 开头的下一个参数不算它的值（`--device -1` 等于没给）。错误文案即对外 `error_info`；
//! 键序见 [`devices_json`] 与 [`result_json`]。
//!
//! - `burn devices`：枚举刻录机与介质，一台都没有是空表
//! - `burn <镜像.iso|目录|文件...>`：一个镜像文件原样刻进去；目录与文件先做成镜像（[`crate::burn::master`]）
//! - `--temp-dir <目录>`：临时镜像的落点，缺省系统临时目录（镜像与数据一样大，系统盘空间紧时指到别的盘）

use crate::burn::{self, BurnConflictPolicy, BurnDevice, BurnFlags, BurnMode};
use crate::contract::Hooks;
use crate::contract::Outcome;
use crate::contract::args;
use crate::contract::json::Json;
use crate::tools::trim_space;

/// `zpack burn` 后面什么都没跟（镜像、目录、文件都收——2026-12-11 起文案照引擎的现状写，不再照抄 Go）
const USAGE: &str = "用法: zpack burn devices | zpack burn <镜像.iso|目录|文件...> [旗标]";

/// 要刻录的输入一个都没给
const WRITE_USAGE: &str = "用法: zpack burn <镜像.iso|目录|文件...> [旗标]";

/// `--device` 的值不是 0 起的整数
const DEVICE_RANGE: &str = "--device 需要 0 起的设备序号（见 zpack burn devices），收到: ";

/// `--speed` 的值不是正整数
const SPEED_RANGE: &str = "--speed 需要正整数（如 8），收到: ";

/// `--mode` 的值不认识
const MODE_VALUES: &str = "--mode 取值 multi / mastered / live，收到: ";

/// `--on-conflict` 的值不认识
const CONFLICT_VALUES: &str = "--on-conflict 取值 rename / skip / overwrite / fail，收到: ";

/// `zpack burn devices | burn <镜像.iso|目录|文件...> [--device 0] …`
pub fn run_burn(command_args: &[String], hooks: &Hooks) -> Outcome {
    if command_args.is_empty() {
        return Outcome::error(USAGE);
    }
    if command_args[0] == "devices" {
        return match burn::list_devices() {
            Ok(devices) => Outcome::success_json(&devices_json(&devices)),
            Err(reason) => Outcome::error(reason),
        };
    }
    run_burn_write(command_args, hooks)
}

/// `burn <输入...>`：拆出输入与旗标 → 刻录
fn run_burn_write(command_args: &[String], hooks: &Hooks) -> Outcome {
    let (inputs, rest) = split_inputs(command_args);
    let (flags, temp_dir) = match parse_flags(&rest) {
        Ok(parsed) => parsed,
        Err(reason) => return Outcome::error(reason),
    };
    if inputs.is_empty() {
        return Outcome::error(WRITE_USAGE);
    }
    // 临时镜像的落点：去首尾空白，空串 = 系统默认。目录到真要做镜像时才去建——刻现成的镜像用不着它，
    // 没有刻录机时也犯不着为一个用不上的目录报错
    let temp_dir = temp_dir.map(|text| trim_space(&text)).unwrap_or_default();
    match burn::burn(&inputs, &flags, &temp_dir, &hooks.log) {
        Ok(outcome) => Outcome::success_json(&result_json(&outcome)),
        Err(reason) => Outcome::error(reason),
    }
}

/// 以 `-` 开头的参数起全是旗标区：它前面的都是输入（路径完整支持空格 / 中文，argv 直传）
fn split_inputs(command_args: &[String]) -> (Vec<String>, Vec<String>) {
    match command_args.iter().position(|arg| arg.starts_with('-')) {
        Some(flag_start) => (
            command_args[..flag_start].to_vec(),
            command_args[flag_start..].to_vec(),
        ),
        None => (command_args.to_vec(), Vec::new()),
    }
}

/// 旗标扫描。带值旗标把紧跟在后面、不以 `-` 开头的那个参数当值；其余以 `-` 开头的静默忽略。
/// 数值严格校验（非法 / 越界即报错）；`--mode mastered` 等于烧完封盘
fn parse_flags(rest: &[String]) -> Result<(BurnFlags, Option<String>), String> {
    let mut flags = BurnFlags::default();
    let mut temp_dir: Option<String> = None;
    let mut arg_idx = 0;
    while arg_idx < rest.len() {
        let token = rest[arg_idx].as_str();
        let value = rest.get(arg_idx + 1).filter(|next| !next.starts_with('-'));
        match token {
            "--device" => {
                if let Some(value_text) = value {
                    let number = args::parse_int_strict(value_text)
                        .filter(|number| *number >= 0)
                        .ok_or_else(|| format!("{DEVICE_RANGE}{value_text}"))?;
                    flags.device = usize::try_from(number).unwrap_or(usize::MAX);
                    arg_idx += 1;
                }
            }
            "--speed" => {
                if let Some(value_text) = value {
                    let number = args::parse_int_strict(value_text)
                        .filter(|number| *number >= 1)
                        .ok_or_else(|| format!("{SPEED_RANGE}{value_text}"))?;
                    flags.speed = number as u64;
                    arg_idx += 1;
                }
            }
            "--volid" => {
                if let Some(value_text) = value {
                    flags.volume_id = Some(value_text.clone());
                    arg_idx += 1;
                }
            }
            "--mode" => {
                if let Some(value_text) = value {
                    flags.mode = BurnMode::parse(value_text)
                        .ok_or_else(|| format!("{MODE_VALUES}{value_text}"))?;
                    arg_idx += 1;
                }
            }
            "--on-conflict" => {
                if let Some(value_text) = value {
                    flags.on_conflict = BurnConflictPolicy::parse(value_text)
                        .ok_or_else(|| format!("{CONFLICT_VALUES}{value_text}"))?;
                    arg_idx += 1;
                }
            }
            "--close" => flags.close = true,
            "--blank" => flags.blank = true,
            "--no-eject" => flags.no_eject = true,
            "--temp-dir" => {
                if let Some(value_text) = value {
                    temp_dir = Some(value_text.clone());
                    arg_idx += 1;
                }
            }
            _ => {}
        }
        arg_idx += 1;
    }
    if flags.mode == BurnMode::Mastered {
        flags.close = true;
    }
    Ok((flags, temp_dir))
}

/// `burn devices` 的 data 载荷：空字段不出
fn devices_json(devices: &[BurnDevice]) -> Json {
    Json::object(vec![(
        "devices",
        Json::Array(devices.iter().map(device_json).collect()),
    )])
}

fn device_json(device: &BurnDevice) -> Json {
    let mut fields = vec![("index", Json::Int(device.index as i64))];
    for (key, value) in [
        ("path", &device.path),
        ("vendor", &device.vendor),
        ("product", &device.product),
        ("media", &device.media),
        ("status", &device.status),
    ] {
        if !value.is_empty() {
            fields.push((key, Json::str(value.clone())));
        }
    }
    for (key, value) in [
        ("total_bytes", device.total_bytes),
        ("used_bytes", device.used_bytes),
        ("free_bytes", device.free_bytes),
    ] {
        if let Some(bytes) = value {
            fields.push((key, Json::Int(i64::try_from(bytes).unwrap_or(i64::MAX))));
        }
    }
    Json::object(fields)
}

/// 刻录成功的 data 载荷
fn result_json(outcome: &burn::BurnOutcome) -> Json {
    Json::object(vec![
        ("image", Json::str(outcome.image.clone())),
        (
            "size_bytes",
            Json::Int(i64::try_from(outcome.size_bytes).unwrap_or(i64::MAX)),
        ),
        ("mode", Json::str(outcome.mode.as_str())),
        ("close", Json::Bool(outcome.close)),
        ("blank", Json::Bool(outcome.blank)),
    ])
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::super::testutil::{argv, error_text};
    use super::*;
    use crate::contract::LogLine;

    /// 跑一条 burn（参数是 `burn` 之后的）：过程日志收进向量，返回输出与日志
    fn run(args: &[&str]) -> (Outcome, Vec<String>) {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let log_lines = Arc::clone(&lines);
        let hooks = Hooks {
            log: Arc::new(move |line: &LogLine| {
                log_lines.lock().expect("日志锁").push(line.message.clone());
            }),
            read_stdin: Box::new(|| Ok(Vec::new())),
        };
        let outcome = run_burn(&argv(args), &hooks);
        (outcome, lines.lock().expect("日志锁").clone())
    }

    /// 用法：什么都没跟；输入一个都没给；`devices` 是子命令不算输入
    #[test]
    fn usage_errors() {
        let (outcome, _) = run(&[]);
        assert_eq!(error_text(&outcome), USAGE);
        for args in [&["--close"][..], &["--device", "1", "--speed", "8"][..]] {
            let (outcome, _) = run(args);
            assert_eq!(error_text(&outcome), WRITE_USAGE, "{args:?}");
        }
    }

    /// 带值旗标的校验与取值规则：非法值报错；以 `-` 开头的下一个参数不算值；未知旗标忽略
    #[test]
    fn flag_values_are_validated() {
        let (flags, temp_dir) = parse_flags(&argv(&[
            "--device",
            "2",
            "--speed",
            "8",
            "--volid",
            "MY DISC",
            "--mode",
            "mastered",
            "--close",
            "--blank",
            "--no-eject",
            "--temp-dir",
            "/tmp/elsewhere",
            "--unknown",
            "x",
        ]))
        .expect("合法");
        assert_eq!(flags.device, 2);
        assert_eq!(flags.speed, 8);
        assert_eq!(flags.volume_id.as_deref(), Some("MY DISC"));
        assert_eq!(flags.mode, BurnMode::Mastered);
        assert!(flags.close && flags.blank && flags.no_eject);
        assert_eq!(temp_dir.as_deref(), Some("/tmp/elsewhere"));

        // 以 `-` 开头的下一个参数不是值：带值的旗标等于没给；那一个参数自己照常按旗标认
        let (flags, temp_dir) = parse_flags(&argv(&[
            "--device", "-1", "--speed", "-5", "--volid", "--close",
        ]))
        .expect("合法");
        assert_eq!(
            flags,
            BurnFlags {
                close: true,
                ..Default::default()
            }
        );
        assert_eq!(temp_dir, None);

        for (args, expected) in [
            (vec!["--device", "x"], format!("{DEVICE_RANGE}x")),
            (vec!["--device", "1.5"], format!("{DEVICE_RANGE}1.5")),
            (vec!["--speed", "0"], format!("{SPEED_RANGE}0")),
            (vec!["--speed", "fast"], format!("{SPEED_RANGE}fast")),
            (vec!["--mode", "foo"], format!("{MODE_VALUES}foo")),
        ] {
            let args: Vec<String> = args.into_iter().map(|arg| arg.to_string()).collect();
            assert_eq!(parse_flags(&args).unwrap_err(), expected, "{args:?}");
        }
    }

    /// `burn devices` 的载荷：键序 index、path、vendor、product、media、status、total_bytes、used_bytes、free_bytes，空字段不出。
    /// 不在这里枚举真的刻录机——单测不能依赖机器上插没插光驱（真枚举在集成测试里只看信封的形状）
    #[test]
    fn devices_json_shape() {
        assert_eq!(devices_json(&[]).encode(), "{\"devices\":[]}");
        let device = BurnDevice {
            index: 1,
            path: "/dev/sr1".to_string(),
            vendor: "Optiarc".to_string(),
            product: String::new(),
            media: "DVD-R".to_string(),
            status: "appendable".to_string(),
            total_bytes: Some(4_622_090_240),
            used_bytes: Some(137_986_048),
            free_bytes: Some(4_484_104_192),
            selector: "unused-in-json".to_string(),
        };
        assert_eq!(
            devices_json(&[device]).encode(),
            "{\"devices\":[{\"index\":1,\"path\":\"/dev/sr1\",\"vendor\":\"Optiarc\",\"media\":\"DVD-R\",\"status\":\"appendable\",\"total_bytes\":4622090240,\"used_bytes\":137986048,\"free_bytes\":4484104192}]}"
        );

        let no_media_device = BurnDevice {
            index: 0,
            path: String::new(),
            vendor: "lenovo".to_string(),
            product: "UltraslimDVD".to_string(),
            media: String::new(),
            status: "no-media".to_string(),
            total_bytes: None,
            used_bytes: None,
            free_bytes: None,
            selector: String::new(),
        };
        assert_eq!(
            devices_json(&[no_media_device]).encode(),
            "{\"devices\":[{\"index\":0,\"vendor\":\"lenovo\",\"product\":\"UltraslimDVD\",\"status\":\"no-media\"}]}"
        );
    }

    /// 载荷的键序：image、size_bytes、mode、close、blank
    #[test]
    fn result_key_order() {
        let outcome = burn::BurnOutcome {
            image: "/tmp/zpack-burn-1-0.iso".to_string(),
            size_bytes: 921600,
            mode: BurnMode::Multi,
            close: true,
            blank: false,
        };
        assert_eq!(
            result_json(&outcome).encode(),
            "{\"image\":\"/tmp/zpack-burn-1-0.iso\",\"size_bytes\":921600,\"mode\":\"multi\",\"close\":true,\"blank\":false}"
        );
    }

    /// 输入校验在枚举刻录机之前：不存在的输入、镜像混排、优盘模式各报各的，都还没碰刻录机
    /// （没有过程日志、没做镜像）。校验之后的路径要靠真的刻录机——单测里不走到那一步：
    /// 插着光驱的机器上它会真的刻
    #[test]
    fn input_errors_come_first() {
        let (outcome, logs) = run(&["/nonexistent-zpack-probe/path.iso"]);
        assert_eq!(
            error_text(&outcome),
            "输入不存在: /nonexistent-zpack-probe/path.iso"
        );
        assert!(logs.is_empty(), "{logs:?}");
        let scratch = std::env::temp_dir().join(format!("zpack-burncmd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(&scratch).expect("建目录");
        let iso = scratch.join("a.iso");
        let txt = scratch.join("b.txt");
        std::fs::write(&iso, "CD001").expect("写文件");
        std::fs::write(&txt, "b").expect("写文件");
        let (outcome, logs) = run(&[iso.to_str().unwrap(), txt.to_str().unwrap()]);
        assert_eq!(error_text(&outcome), burn::MIXED_IMAGES);
        assert!(logs.is_empty(), "{logs:?}");
        let (outcome, logs) = run(&[scratch.to_str().unwrap(), "--mode", "live"]);
        assert_eq!(error_text(&outcome), burn::LIVE_MODE);
        assert!(logs.is_empty(), "{logs:?}");
        let _ = std::fs::remove_dir_all(&scratch);
    }
}
