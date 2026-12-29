//! `gui` 任务：移交桌面壳。桌面壳已在运行 → 写收件箱再把它的窗口提到前台（靠它「获得焦点时读收件箱」切页）；
//! 没在运行 → 带参数启动，**不写收件箱**（命令行超长放不下时才只写收件箱、裸启动）。
//! 冷启动时若又写收件箱又传参：桌面壳按命令行解析成功后不会去消费收件箱，文件滞留在磁盘上，
//! 用户切出窗口再回焦时被 `poll_inbox_launch_intent` 再触发一次（2026-12-29 Planner 审计发现）。

use std::path::{Path, PathBuf};
use std::process::Command;

use windows::core::BOOL;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowLongPtrW, GetWindowPlacement, GetWindowTextLengthW, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, SetForegroundWindow, ShowWindow, SW_RESTORE, SwitchToThisWindow, GWL_EXSTYLE, WINDOWPLACEMENT,
    WS_EX_TOOLWINDOW,
};

use zpack_explorer_core::fsutil;
use zpack_explorer_core::intent::{plan_launch, LaunchPlan, LaunchIntentPayload};
use zpack_explorer_core::job::HostJob;
use zpack_explorer_core::paths::{inbox_path, known_dirs, InstallLayout};

/// 进程镜像路径的缓冲上限（字符数）
const IMAGE_PATH_CAPACITY: usize = 32_768;

/// 这次移交走哪条路
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandoffRoute {
    /// 桌面壳已在运行：写收件箱，提窗口（桌面壳获得焦点时读收件箱）
    HotInbox,
    /// 桌面壳没在运行、命令行放得下：带参数启动，不写收件箱
    ColdArguments,
    /// 桌面壳没在运行、命令行超长：写收件箱，裸启动（桌面壳启动时见没有参数意图就读收件箱）
    ColdInbox,
}

impl HandoffRoute {
    /// 这条路要不要写收件箱
    pub fn writes_inbox(self) -> bool {
        self != HandoffRoute::ColdArguments
    }
}

/// 桌面壳在不在运行 + 命令行放不放得下 → 走哪条路（纯逻辑）
pub fn plan_handoff(running: bool, plan: &LaunchPlan) -> HandoffRoute {
    match (running, plan) {
        (true, _) => HandoffRoute::HotInbox,
        (false, LaunchPlan::WithArguments(_)) => HandoffRoute::ColdArguments,
        (false, LaunchPlan::InboxOnly) => HandoffRoute::ColdInbox,
    }
}

/// 一次移交做了什么
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffReport {
    /// `hot` = 桌面壳已在运行，只提窗口；`cold` = 新启动
    pub mode: &'static str,
    /// 走的路（演练模式下也如实报告，门禁据此核对「冷启动带参不写收件箱」）
    pub route: HandoffRoute,
    /// 启动参数（热切换时为空）
    pub arguments: Vec<String>,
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
    let route = plan_handoff(running.is_some(), &plan);
    let arguments = match &plan {
        LaunchPlan::WithArguments(arguments) => arguments.clone(),
        LaunchPlan::InboxOnly => Vec::new(),
    };
    if dry_run {
        return Ok(HandoffReport {
            mode: if running.is_some() { "hot" } else { "cold" },
            route,
            arguments: if running.is_some() { Vec::new() } else { arguments },
        });
    }
    if !layout.desktop_app.is_file() {
        return Err(format!(
            "未找到桌面版 {}：请先安装 zpack 桌面版，再从右键菜单打开交互工具",
            layout.desktop_app.display()
        ));
    }

    if route.writes_inbox() {
        let known = known_dirs().ok_or_else(|| "找不到 %APPDATA%".to_owned())?;
        let inbox = inbox_path(&known);
        fsutil::write_text_atomic(&inbox, &payload.to_json()).map_err(|error| format!("写收件箱失败：{error}"))?;
    }

    if let Some(window) = running {
        bring_to_front(window);
        return Ok(HandoffReport { mode: "hot", route, arguments: Vec::new() });
    }
    let mut command = Command::new(&layout.desktop_app);
    if let LaunchPlan::WithArguments(arguments) = &plan {
        command.args(arguments);
    }
    command
        .current_dir(&layout.install_dir)
        .spawn()
        .map_err(|error| format!("启动桌面版失败（{}）：{error}", layout.desktop_app.display()))?;
    Ok(HandoffReport { mode: "cold", route, arguments })
}

struct WindowFinder<'a> {
    target: &'a Path,
    found: Vec<HWND>,
}

/// 顶层窗口里，第一个像主窗口的：可见、有标题、不是工具窗口、尺寸够大。
/// 桌面版最小化时 Z 序最前的是 Tauri 的 16×16 辅助窗口（"Tao Thread Event Target"），提到前台的若是它，
/// 主窗口不会还原、也没有获得焦点事件，收件箱就没人消费（2026-12-29 真机复验踩到）
pub fn find_desktop_window(desktop_app: &Path) -> Option<HWND> {
    let mut finder = WindowFinder { target: desktop_app, found: Vec::new() };
    let context = LPARAM(&mut finder as *mut WindowFinder<'_> as isize);
    // SAFETY: context 指向本函数栈上的 finder，回调期间一直有效
    unsafe {
        let _ = EnumWindows(Some(enumerate_top_level), context);
    }
    finder.found.into_iter().next()
}

/// 主窗口的最小宽高（像素）：再小的是辅助窗口
const MIN_MAIN_WINDOW_EXTENT: i32 = 100;

/// 这是不是一个可以提到前台的主窗口（而不是消息循环用的辅助窗口）。
/// 最小化的窗口当前矩形只是屏幕外的占位（160×28），要按「正常状态」的矩形判断
fn looks_like_main_window(window: HWND) -> bool {
    // SAFETY: 纯查询
    unsafe {
        let extended_style = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32;
        if extended_style & WS_EX_TOOLWINDOW.0 != 0 || GetWindowTextLengthW(window) == 0 {
            return false;
        }
        let mut placement = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        if GetWindowPlacement(window, &mut placement).is_err() {
            return false;
        }
        let rect = placement.rcNormalPosition;
        rect.right - rect.left >= MIN_MAIN_WINDOW_EXTENT && rect.bottom - rect.top >= MIN_MAIN_WINDOW_EXTENT
    }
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
        && looks_like_main_window(window)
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
        let job = universal_entry_job(&[r"C:\a.txt".to_owned()]);
        let report = hand_off(&job, &layout, true).expect("dry-run 不该失败");
        assert_eq!(report.mode, "cold");
        assert_eq!(report.route, HandoffRoute::ColdArguments);
        assert!(!report.route.writes_inbox(), "冷启动带参数不该写收件箱");
        assert_eq!(report.arguments, vec!["--page", "home", "--", r"C:\a.txt"]);
    }

    #[test]
    fn a_cold_start_with_arguments_never_writes_the_inbox() {
        // 冷启动带参：桌面壳按命令行解析成功后不会消费收件箱，写了就会滞留、回焦时二次触发
        let plan = LaunchPlan::WithArguments(vec!["--page".to_owned(), "home".to_owned()]);
        assert_eq!(plan_handoff(false, &plan), HandoffRoute::ColdArguments);
        assert!(!plan_handoff(false, &plan).writes_inbox());
        // 冷启动但命令行超长：只能靠收件箱
        assert_eq!(plan_handoff(false, &LaunchPlan::InboxOnly), HandoffRoute::ColdInbox);
        assert!(plan_handoff(false, &LaunchPlan::InboxOnly).writes_inbox());
        // 热唤起：已在运行的桌面壳只认收件箱（禁止二次启动）
        assert_eq!(plan_handoff(true, &plan), HandoffRoute::HotInbox);
        assert_eq!(plan_handoff(true, &LaunchPlan::InboxOnly), HandoffRoute::HotInbox);
        assert!(plan_handoff(true, &plan).writes_inbox());
    }

    #[test]
    fn a_huge_selection_falls_back_to_the_inbox_even_when_cold() {
        let layout = InstallLayout::new(Path::new(r"Z:\definitely\missing\zpack"));
        // 每条约 29 字符（含引号与空格），1200 条 ≈ 34800 > 32767 − 2000
        let paths: Vec<String> = (0..1200).map(|idx| format!(r"C:\photos\海边度假照片第{idx:04}张.png")).collect();
        let job = universal_entry_job(&paths);
        let report = hand_off(&job, &layout, true).expect("dry-run 不该失败");
        assert_eq!(report.mode, "cold");
        assert_eq!(report.route, HandoffRoute::ColdInbox, "命令行放不下，只能走收件箱");
        assert!(report.arguments.is_empty());
    }

    fn universal_entry_job(paths: &[String]) -> HostJob {
        HostJob::from_action(
            &zpack_explorer_core::menu::MenuAction::new(
                zpack_explorer_core::menu::JobMode::Gui,
                "万能入口",
                "",
                "home",
                None,
                None,
            ),
            paths,
        )
    }
}
