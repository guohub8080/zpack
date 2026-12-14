//! 跟外部程序打交道：LibreOffice 的 soffice、mac 的 osascript / mdfind、Windows 的 powershell / reg。
//!
//! 起进程收齐输出、看着取消标记这些在 [`crate::process`]（刻录的 hdiutil / drutil 也用同一个运行器），
//! 这里只剩探测小件：PATH 查找与 Spotlight 找 .app，以及问版本号。

use std::process::Command;
use std::time::Duration;

pub(super) use crate::process::run;

/// 问一个程序的版本号最多等多久（只在 `office detect` 里问，转换前不问）
pub(super) const VERSION_TIMEOUT: Duration = Duration::from_secs(30);

/// 在 PATH 的各个目录里找一个可执行文件，按 `names` 的顺序认名字；找不到返回 None
pub(super) fn find_on_path(names: &[&str]) -> Option<String> {
    let search_path = std::env::var_os("PATH")?;
    std::env::split_paths(&search_path).find_map(|directory| {
        names.iter().find_map(|name| {
            let candidate = directory.join(name);
            is_runnable_file(&candidate).then(|| candidate.to_string_lossy().into_owned())
        })
    })
}

/// PATH 的各个目录里各有哪个可执行文件，按目录顺序全列出来（同一个软件可能在好几个目录里各有一份）
pub(super) fn all_on_path(names: &[&str]) -> Vec<String> {
    let Some(search_path) = std::env::var_os("PATH") else {
        return Vec::new();
    };
    std::env::split_paths(&search_path)
        .filter_map(|directory| {
            names.iter().find_map(|name| {
                let candidate = directory.join(name);
                is_runnable_file(&candidate).then(|| candidate.to_string_lossy().into_owned())
            })
        })
        .collect()
}

/// mac 的 .app 包（或它的 Info.plist）里记的版本号（CFBundleShortVersionString）。XML 与二进制的 plist
/// 都交给系统自带的 plutil 读；读不到返回空串
pub(super) fn bundle_version(bundle: &std::path::Path) -> String {
    let plist = if bundle.extension().is_some_and(|ext| ext == "plist") {
        bundle.to_path_buf()
    } else {
        bundle.join("Contents").join("Info.plist")
    };
    if !std::fs::metadata(&plist).is_ok_and(|metadata| metadata.is_file()) {
        return String::new();
    }
    let Ok(run_output) = run(
        Command::new("plutil")
            .args(["-extract", "CFBundleShortVersionString", "raw", "-o", "-"])
            .arg(&plist),
        "plutil",
        Some(VERSION_TIMEOUT),
    ) else {
        return String::new();
    };
    if run_output.exit_code == 0 {
        run_output.stdout_text().trim().to_string()
    } else {
        String::new()
    }
}

/// Spotlight 按包 ID 找到的全部 .app 路径（mac 任意安装位；顺序 Spotlight 说了算）
pub(super) fn spotlight_apps(bundle_id: &str) -> Vec<String> {
    let query = format!("kMDItemCFBundleIdentifier == '{bundle_id}'");
    let output = run(
        Command::new("mdfind").arg(query),
        "Spotlight（mdfind）",
        None,
    )
    .ok();
    output
        .map(|output| output.stdout_text())
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|line| line.ends_with(".app"))
        .map(str::to_string)
        .collect()
}

/// Spotlight 按包 ID 找到的头一个 .app（有没有装某个套件用它问）
pub(super) fn spotlight_app(bundle_id: &str) -> Option<String> {
    spotlight_apps(bundle_id).into_iter().next()
}

/// 是个文件，并且（在类 Unix 上）有执行位
fn is_runnable_file(path: &std::path::Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}
