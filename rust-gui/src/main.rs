//! `cargo run`：不经 nsh CLI，直接跑在平台的桌面后端上。
//!
//! `nsh run` / `nsh package` 走的是 nsh.json，不经过这里；两边装配出的根是同一个（`zpack_gui::root`）。

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(target_os = "linux")]
use nsh_platform_linux as platform;
#[cfg(target_os = "macos")]
use nsh_platform_macos as platform;
#[cfg(target_os = "windows")]
use nsh_platform_windows as platform;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn main() -> impl std::process::Termination {
    env_logger::init();
    platform::run_app(
        platform::AppSource::Rust(zpack_gui::root()),
        platform::AppOptions {
            title: "zpack".to_owned(),
            #[cfg(any(target_os = "linux", target_os = "windows"))]
            app_id: zpack_gui::APP_ID.to_owned(),
            size: (
                zpack_gui::DEFAULT_SIZE.0 as i32,
                zpack_gui::DEFAULT_SIZE.1 as i32,
            ),
            ..Default::default()
        },
    )
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
compile_error!("这个可执行文件只在 macOS / Windows / Linux 的桌面后端上跑。");
