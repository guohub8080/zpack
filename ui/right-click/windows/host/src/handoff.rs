//! `gui` 任务：移交桌面壳。桌面壳已在运行 → 写收件箱再把它的窗口提到前台（靠它「获得焦点时读收件箱」切页）；
//! 没在运行 → 写收件箱并带参数启动。参数与收件箱是同一个意图，启动后两条路殊途同归。

use std::path::{Path, PathBuf};
use std::process::Command;

use windows::core::BOOL;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, IsIconic, IsWindowVisible, SetForegroundWindow, ShowWindow, SW_RESTORE,
    SwitchToThisWindow,
};

use zpack_explorer_core::fsutil;
use zpack_explorer_core::intent::{plan_launch, LaunchPlan, LaunchIntentPayload};
use zpack_explorer_core::job::HostJob;
use zpack_explorer_core::paths::{inbox_path, known_dirs, InstallLayout};

/// 进程镜像路径的缓冲上限（字符数）
const IMAGE_PATH_CAPACITY: usize = 32_768;

/// 一次移交做了什么
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffReport {
    /// `hot` = 桌面壳已在运行，只提窗口；`cold` = 新启动
    pub mode: &'static str,
    /// 启动参数（热切换时为空）
    pub arguments: Vec<String>,
    /// 收件箱是否真的写了
    pub inbox_written: bool,
}

/// 把 `gui` 任务交给桌面壳；`dry_run` 只返回计划
pub fn hand_off(job: &HostJob, layout: &InstallLayout, dry_run: bool) -> Result<HandoffReport, String> {
    let payload = LaunchIntentPayload {
        page_id: job.page_id.clone(),
        hash_mode: job.hash_mode.clone(),
        paths: job.paths.clone(),
    };
    let running = find_desktop_window(&layout.desktop_app);
    let plan = plan_launch(&layout.desktop_app, &job.page_id, job.hash_mode.as_deref(), &job.paths);
    if dry_run {
        return Ok(HandoffReport {
            mode: if running.is_some() { "hot" } else { "cold" },
            arguments: match &plan {
                LaunchPlan::WithArguments(arguments) => arguments.clone(),
                LaunchPlan::InboxOnly => Vec::new(),
            },
            inbox_written: false,
        });
    }
    if !layout.desktop_app.is_file() {
        return Err(format!(
            "未找到桌面版 {}：请先安装 zpack 桌面版，再从右键菜单打开交互工具",
            layout.desktop_app.display()
        ));
    }

    let known = known_dirs().ok_or_else(|| "找不到 %APPDATA%".to_owned())?;
    let inbox = inbox_path(&known);
    fsutil::write_text_atomic(&inbox, &payload.to_json()).map_err(|error| format!("写收件箱失败：{error}"))?;

    if let Some(window) = running {
        bring_to_front(window);
        return Ok(HandoffReport { mode: "hot", arguments: Vec::new(), inbox_written: true });
    }
    let mut command = Command::new(&layout.desktop_app);
    if let LaunchPlan::WithArguments(arguments) = &plan {
        command.args(arguments);
    }
    command
        .current_dir(&layout.install_dir)
        .spawn()
        .map_err(|error| format!("启动桌面版失败（{}）：{error}", layout.desktop_app.display()))?;
    Ok(match plan {
        LaunchPlan::WithArguments(arguments) => HandoffReport { mode: "cold", arguments, inbox_written: true },
        LaunchPlan::InboxOnly => HandoffReport { mode: "cold", arguments: Vec::new(), inbox_written: true },
    })
}

struct WindowFinder<'a> {
    target: &'a Path,
    found: Vec<HWND>,
}

/// 顶层可见窗口里，第一个属于桌面壳进程的
pub fn find_desktop_window(desktop_app: &Path) -> Option<HWND> {
    let mut finder = WindowFinder { target: desktop_app, found: Vec::new() };
    let context = LPARAM(&mut finder as *mut WindowFinder<'_> as isize);
    // SAFETY: context 指向本函数栈上的 finder，回调期间一直有效
    unsafe {
        let _ = EnumWindows(Some(enumerate_top_level), context);
    }
    finder.found.into_iter().next()
}

unsafe extern "system" fn enumerate_top_level(window: HWND, context: LPARAM) -> BOOL {
    // SAFETY: EnumWindows 传回的就是我们给的那个指针
    let finder = unsafe { &mut *(context.0 as *mut WindowFinder<'_>) };
    let mut process_id = 0u32;
    // SAFETY: window 由 EnumWindows 给出，有效
    unsafe {
        GetWindowThreadProcessId(window, Some(&mut process_id));
    }
    if process_id != 0
        && unsafe { IsWindowVisible(window) }.as_bool()
        && process_image(process_id).is_some_and(|image| same_path(&image, finder.target))
    {
        finder.found.push(window);
    }
    BOOL(1)
}

/// 进程镜像路径（Win32 路径形态）
fn process_image(process_id: u32) -> Option<PathBuf> {
    // SAFETY: 只是查询信息
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id) }.ok()?;
    let mut buffer = vec![0u16; IMAGE_PATH_CAPACITY];
    let mut length = buffer.len() as u32;
    // SAFETY: buffer 与 length 都指向本函数的有效内存
    let queried = unsafe {
        QueryFullProcessImageNameW(process, PROCESS_NAME_FORMAT(0), windows::core::PWSTR(buffer.as_mut_ptr()), &mut length)
    };
    // SAFETY: 句柄由 OpenProcess 给出
    unsafe {
        let _ = CloseHandle(process);
    }
    queried.ok()?;
    Some(PathBuf::from(String::from_utf16_lossy(&buffer[..length as usize])))
}

/// 两条路径是不是同一个文件：能规范化就按规范化比，否则不分大小写按字面比
fn same_path(left: &Path, right: &Path) -> bool {
    if let (Ok(left), Ok(right)) = (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        return left == right;
    }
    left.to_string_lossy().eq_ignore_ascii_case(&right.to_string_lossy())
}

/// 把窗口提到前台：还原最小化 → SetForegroundWindow → 退到 SwitchToThisWindow
fn bring_to_front(window: HWND) {
    // SAFETY: window 是刚枚举到的有效窗口
    unsafe {
        if IsIconic(window).as_bool() {
            let _ = ShowWindow(window, SW_RESTORE);
        }
        if !SetForegroundWindow(window).as_bool() {
            SwitchToThisWindow(window, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_path_is_case_insensitive_and_canonicalizing() {
        let scratch = tempfile::tempdir().expect("临时目录");
        let file = scratch.path().join("App.exe");
        std::fs::write(&file, b"x").expect("写文件");
        let lower = PathBuf::from(file.to_string_lossy().to_lowercase());
        assert!(same_path(&file, &lower));
        assert!(!same_path(&file, &scratch.path().join("Other.exe")));
        assert!(same_path(Path::new(r"Z:\no\A.exe"), Path::new(r"z:\no\a.exe")));
    }

    #[test]
    fn a_missing_image_path_matches_no_window() {
        assert_eq!(find_desktop_window(Path::new(r"Z:\definitely\missing\zpack-tauri.exe")), None);
    }

    #[test]
    fn dry_run_reports_hot_or_cold_without_touching_anything() {
        let layout = InstallLayout::new(Path::new(r"Z:\definitely\missing\zpack"));
        let job = HostJob::from_action(
            &zpack_explorer_core::menu::MenuAction::new(
                zpack_explorer_core::menu::JobMode::Gui,
                "万能入口",
                "",
                "home",
                None,
                None,
            ),
            &[r"C:\a.txt".to_owned()],
        );
        let report = hand_off(&job, &layout, true).expect("dry-run 不该失败");
        assert_eq!(report.mode, "cold");
        assert_eq!(report.arguments, vec!["--page", "home", "--", r"C:\a.txt"]);
        assert!(!report.inbox_written);
    }
}
