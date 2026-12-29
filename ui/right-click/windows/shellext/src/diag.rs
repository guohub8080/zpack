//! 诊断日志：环境变量 `ZPACK_EXPLORER_MENU_LOG` 指向一个文件时才写，平时零开销。
//! DLL 在资源管理器进程里没有控制台，排查「菜单没出来 / 子菜单没换推荐」全靠它。

use std::io::Write;

/// 开关：环境变量名。值为日志文件路径；没设就不写
const ENV_LOG_FILE: &str = "ZPACK_EXPLORER_MENU_LOG";

/// 诊断日志是否开着（开着才值得做昂贵的诊断采集）
pub fn is_enabled() -> bool {
    std::env::var_os(ENV_LOG_FILE).is_some()
}

/// 追加一行（带进程号与时间）；写失败静默
pub fn log(message: &str) {
    let Some(path) = std::env::var_os(ENV_LOG_FILE) else {
        return;
    };
    let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) else {
        return;
    };
    let elapsed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let _ = writeln!(file, "[{elapsed}] [pid {}] {message}", std::process::id());
}
