//! zpack 资源管理器右键菜单的任务宿主：读任务文件，gui 类移交桌面壳，direct 类小的后台静默直跑、
//! 大的与失败的交给桌面壳（人类 2026-12-29 定案：不自绘进度窗）；兼管注册与注销。
//!
//! 两条通道见 [`cli`]：外壳扩展经 `--zpack-job-file` 调用；人用 `--register` / `--unregister` / `--status`。
//! 从资源管理器里被拉起时没有控制台，所以给用户看的错误一律弹窗；在终端里跑时另往 stderr 打一份。

mod cli;
mod handoff;
mod runner;
mod setup;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use windows::core::{w, PCWSTR};
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

use zpack_explorer_core::job;
use zpack_explorer_core::menu::JobMode;
use zpack_explorer_core::paths::{InstallLayout, ENV_DRY_RUN, ENV_ENGINE, ENV_INSTALL_DIR, ENV_QUIET};

fn main() {
    let arguments: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    let code = match cli::parse(&arguments) {
        Ok(cli::Command::Help) => {
            print!("{}", cli::HELP_TEXT);
            cli::EXIT_OK
        }
        Ok(cli::Command::Status) => setup::status(),
        Ok(cli::Command::Register { install_dir, scope, dry_run, restart_explorer }) => {
            let options = setup::RegisterOptions { install_dir, scope, dry_run, restart_explorer };
            match setup::register(&options) {
                Ok(()) => cli::EXIT_OK,
                Err(error) => {
                    report(&error);
                    cli::EXIT_SETUP_FAILED
                }
            }
        }
        Ok(cli::Command::Unregister { scope, dry_run, restart_explorer }) => {
            let options = setup::UnregisterOptions { scope, dry_run, restart_explorer };
            match setup::unregister(&options) {
                Ok(()) => cli::EXIT_OK,
                Err(error) => {
                    report(&error);
                    cli::EXIT_SETUP_FAILED
                }
            }
        }
        Ok(cli::Command::RunJob { job_file }) => run_job_file(&job_file),
        Err(message) => {
            eprintln!("✗ {message}\n\n{}", cli::HELP_TEXT);
            cli::EXIT_USAGE
        }
    };
    std::process::exit(code);
}

/// 外壳扩展交来的任务：取单、分派
fn run_job_file(job_file: &Path) -> i32 {
    let job = match job::claim(job_file) {
        Ok(job) => job,
        Err(job::JobFileError::Read(error)) => {
            report(&format!("无法读取任务文件 {}：{error}", job_file.display()));
            return cli::EXIT_JOB_FAILED;
        }
        Err(job::JobFileError::Parse(error)) => {
            report(&format!("任务文件 {} 不是合法的任务：{error}", job_file.display()));
            return cli::EXIT_JOB_FAILED;
        }
    };
    if job.paths.is_empty() {
        report("任务里没有选中任何路径");
        return cli::EXIT_JOB_FAILED;
    }
    let dry_run = std::env::var_os(ENV_DRY_RUN).is_some();
    let layout = resolve_layout();
    match job.mode {
        JobMode::Gui => match handoff::hand_off(&job, &layout, dry_run) {
            Ok(report) => {
                if dry_run {
                    println!(
                        "{}",
                        serde_json::to_string(&serde_json::json!({
                            "mode": "gui",
                            "page_id": job.page_id,
                            "hash_mode": job.hash_mode,
                            "paths": job.paths,
                            "handoff": report.mode,
                            "handoff_inbox": report.route.writes_inbox(),
                            "arguments": report.arguments,
                        }))
                        .unwrap_or_default()
                    );
                }
                cli::EXIT_OK
            }
            Err(error) => {
                report(&error);
                cli::EXIT_JOB_FAILED
            }
        },
        JobMode::Direct => {
            // 引擎：外壳扩展用 ZPACK_BIN 点了名就用它，否则指到安装目录里的 resources\zpack.exe
            if std::env::var_os(ENV_ENGINE).is_none() && layout.engine.is_file() {
                // SAFETY: 此刻还没有别的线程读环境变量
                unsafe {
                    std::env::set_var(ENV_ENGINE, &layout.engine);
                }
            }
            let handoff_job = job.clone();
            let open_in_app = Arc::new(move || handoff::hand_off(&handoff_job, &layout, false).map(|_| ()));
            runner::run_direct_job(runner::DirectRun { job, dry_run, open_in_app })
        }
    }
}

/// 桌面版安装布局：外壳扩展用环境变量点名，否则从卸载登记项找；都没有就是一个空布局（移交时报「未找到桌面版」）
fn resolve_layout() -> InstallLayout {
    let install_dir = std::env::var_os(ENV_INSTALL_DIR)
        .map(PathBuf::from)
        .or_else(zpack_explorer_core::windows::discover_install_dir);
    match install_dir {
        Some(install_dir) => InstallLayout::new(&install_dir),
        None => InstallLayout::new(Path::new("")),
    }
}

/// 给用户看的错误：弹窗 + stderr；演练模式与安静模式（门禁脚本）只打 stderr，不弹窗
pub(crate) fn report(message: &str) {
    eprintln!("✗ {message}");
    if std::env::var_os(ENV_DRY_RUN).is_some() || std::env::var_os(ENV_QUIET).is_some() {
        return;
    }
    let units: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: 标准的消息框；units 在调用期间有效
    unsafe {
        MessageBoxW(None, PCWSTR(units.as_ptr()), w!("zpack 右键菜单"), MB_OK | MB_ICONERROR);
    }
}
