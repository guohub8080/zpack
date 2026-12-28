//! `direct` 任务：浮动进度窗 + 引擎子进程（经 `rust-gui-engine` 的 `Tasks` 起停），对应 macOS 的 `runDirectJob` + `JobWindow`。
//!
//! 窗口在主线程跑消息循环；引擎在 `Tasks` 自己的线程上跑，事件经窗口消息回到主线程。
//! 取消 = `Tasks::cancel`（Windows 下是硬杀进程树），半成品输出由这里删掉。
//! 完成后：「确定 (5)」倒计时 5 秒自动关，「完成后打开文件夹」「完成后自动关闭」两个勾选框记住上次选择；
//! 失败或哈希类任务多给一个「在 zpack 中打开…」移交桌面壳。

use std::ffi::c_void;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;

use std::os::windows::process::CommandExt;

use serde::{Deserialize, Serialize};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontIndirectW, DeleteObject, DrawTextW, EndPaint, FillRect, GetSysColor,
    GetSysColorBrush, InvalidateRect, SelectObject, SetBkMode, SetTextColor, COLOR_BTNFACE, COLOR_GRAYTEXT,
    COLOR_HIGHLIGHT, COLOR_WINDOWTEXT, DEFAULT_CHARSET, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE,
    DT_VCENTER, DT_WORDBREAK, DRAW_TEXT_FORMAT, HFONT, HGDIOBJ, HDC, LOGFONTW, PAINTSTRUCT, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::Graphics::Gdi::UpdateWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetWindowLongPtrW, GetSystemMetrics, KillTimer, LoadCursorW, MessageBoxW, MoveWindow, NONCLIENTMETRICSW, PostMessageW,
    PostQuitMessage, RegisterClassExW, SendMessageW, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, SetWindowTextW,
    ShowWindow, SystemParametersInfoW, TranslateMessage, BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX, BS_PUSHBUTTON,
    CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, GWLP_USERDATA, HICON, HMENU, IDC_ARROW,
    MB_ICONERROR, MB_OK, MSG, SM_CXSCREEN, SM_CYSCREEN, SPI_GETNONCLIENTMETRICS, SW_HIDE, SW_SHOW, SWP_NOMOVE,
    SWP_NOZORDER, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE, WM_COMMAND, WM_CREATE, WM_DESTROY, WM_PAINT,
    WM_SETFONT, WM_TIMER, WNDCLASSEXW, WS_CAPTION, WS_CHILD, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_OVERLAPPED,
    WS_SYSMENU, WS_VISIBLE,
};
use zpack_gui_engine::engine::progress::Progress;
use zpack_gui_engine::engine::{Event, Reply, Sink, Tasks};

use zpack_explorer_core::fsutil;
use zpack_explorer_core::job::HostJob;
use zpack_explorer_core::outputs::prepare_arguments;
use zpack_explorer_core::paths::{known_dirs, prefs_path, ENV_DRY_RUN};
use zpack_explorer_core::summary::{build_result_summary, human_size, input_bytes, ResultSummary};

use crate::cli::{EXIT_JOB_FAILED, EXIT_OK};

/// 引擎进度 → 主线程
const WM_JOB_PROGRESS: u32 = WM_APP + 1;

/// 引擎结束 → 主线程
const WM_JOB_DONE: u32 = WM_APP + 2;

/// 进度条流光的计时器
const TIMER_MARQUEE: usize = 1;

/// 「确定 (5)」倒计时的计时器
const TIMER_COUNTDOWN: usize = 2;

/// 流光步进间隔（毫秒）
const MARQUEE_INTERVAL_MS: u32 = 40;

/// 倒计时步进间隔（毫秒）
const COUNTDOWN_INTERVAL_MS: u32 = 1000;

/// 倒计时秒数（与 macOS 一致）
const COUNTDOWN_SECONDS: i32 = 5;

/// 96 DPI 的名义值
const NOMINAL_DPI: u32 = 96;

/// 窗口样式（客户区尺寸换算要用）
fn window_style_flags() -> WINDOW_STYLE {
    WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU
}

/// 窗口扩展样式（不出现在任务栏与 Alt+Tab，始终浮在上面，对应 macOS 的 floating 面板）
fn window_ex_style_flags() -> WINDOW_EX_STYLE {
    WS_EX_TOOLWINDOW | WS_EX_TOPMOST
}

/// 勾选态（BST_CHECKED）
const BST_CHECKED: isize = 1;

/// 控件编号
const ID_OPEN_IN_APP: isize = 1001;
const ID_OPEN_FOLDER: isize = 1002;
const ID_OK: isize = 1003;
const ID_CANCEL: isize = 1004;
const ID_CHECK_OPEN_FOLDER: isize = 1005;
const ID_CHECK_AUTO_CLOSE: isize = 1006;

/// 勾选框文字
const CHECK_OPEN_FOLDER_LABEL: PCWSTR = w!("完成后打开文件夹");

/// 勾选框文字
const CHECK_AUTO_CLOSE_LABEL: PCWSTR = w!("完成后自动关闭");

/// 窗口类名
const WINDOW_CLASS: PCWSTR = w!("zpackExplorerJobWindow");

/// 窗口标题
const WINDOW_TITLE: PCWSTR = w!("zpack");

/// 「半粗」的字重（FW_SEMIBOLD）
const FONT_WEIGHT_SEMIBOLD: i32 = 600;

/// 标题字号（像素，96 DPI）
const TITLE_FONT_PX: i32 = 16;

/// 取不到系统字体时的正文字号（像素，96 DPI）
const FALLBACK_FONT_PX: i32 = 13;

/// 窗口客户区宽度（96 DPI）
const CLIENT_WIDTH_PX: i32 = 420;

/// 运行中的客户区高度（96 DPI）
const RUNNING_HEIGHT_PX: i32 = 176;

/// 正文区每行的高度（96 DPI）
const LINE_HEIGHT_PX: i32 = 18;

/// 正文区最多占的高度（96 DPI），再多就截断
const BODY_MAX_HEIGHT_PX: i32 = 150;

/// 正文区每行大约放几个字（按 380 像素宽、中文全角估）
const BODY_CHARS_PER_LINE: usize = 28;

/// 页边距（96 DPI）
const MARGIN_PX: i32 = 20;

/// 进度条高度（96 DPI）
const BAR_HEIGHT_PX: i32 = 14;

/// 按钮高度（96 DPI）
const BUTTON_HEIGHT_PX: i32 = 28;

/// 勾选框高度（96 DPI）
const CHECK_HEIGHT_PX: i32 = 22;

/// 标题行的纵向位置与高度（96 DPI）
const TITLE_TOP_PX: i32 = 14;

/// 标题行高度（96 DPI）
const TITLE_HEIGHT_PX: i32 = 22;

/// 进度条 / 正文的纵向位置（96 DPI）
const BODY_TOP_PX: i32 = 46;

/// 明细行离进度条顶部的距离（96 DPI）
const DETAIL_TOP_PX: i32 = 66;

/// 明细行高度（96 DPI）
const DETAIL_HEIGHT_PX: i32 = 22;

/// 勾选框那一行离正文的高度差（96 DPI）
const CHECKS_GAP_PX: i32 = 14;

/// 按钮那一行离勾选框的高度差（96 DPI）
const BUTTONS_GAP_PX: i32 = 10;

/// 底部留白（96 DPI）
const BOTTOM_PADDING_PX: i32 = 16;

/// 流光每步前进的像素（96 DPI）
const MARQUEE_STEP_PX: i32 = 6;

/// 流光带的宽度（96 DPI）
const MARQUEE_BAND_PX: i32 = 70;

/// 进度条上百分比文字的宽度（96 DPI）
const PERCENT_LABEL_PX: i32 = 56;

/// 进度窗两个勾选框的记忆
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobWindowPrefs {
    /// 完成后打开文件夹（默认不勾）
    #[serde(default)]
    pub open_folder_after: bool,
    /// 完成后自动关闭（默认勾）
    #[serde(default = "default_true")]
    pub auto_close_after: bool,
}

fn default_true() -> bool {
    true
}

impl Default for JobWindowPrefs {
    fn default() -> JobWindowPrefs {
        JobWindowPrefs { open_folder_after: false, auto_close_after: true }
    }
}

/// 进度窗两个勾选框的记忆文件
fn prefs_file() -> Option<PathBuf> {
    known_dirs().map(|known| prefs_path(&known))
}

/// 读记忆；读不到就用默认
pub fn load_prefs() -> JobWindowPrefs {
    prefs_file()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// 写记忆；写不进去就算了
pub fn save_prefs(prefs: &JobWindowPrefs) {
    if let (Some(path), Ok(text)) = (prefs_file(), serde_json::to_string(prefs)) {
        let _ = fsutil::write_text_atomic(&path, &text);
    }
}

/// 一次 `direct` 执行的输入
pub struct DirectRun {
    pub job: HostJob,
    pub dry_run: bool,
    /// 「在 zpack 中打开…」：把同一页交给桌面壳
    pub open_in_app: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
}

/// 跑一个 `direct` 任务，返回宿主退出码
pub fn run_direct_job(run: DirectRun) -> i32 {
    let job = run.job;
    let Some(cli_args) = job.cli_args.clone().filter(|arguments| !arguments.is_empty()) else {
        // 没给参数的 direct 任务按 gui 处理
        return match (run.open_in_app)() {
            Ok(()) => EXIT_OK,
            Err(error) => {
                eprintln!("✗ {error}");
                EXIT_JOB_FAILED
            }
        };
    };
    let prepared = prepare_arguments(&cli_args, &job.paths);
    if run.dry_run || std::env::var_os(ENV_DRY_RUN).is_some() {
        println!(
            "{}",
            serde_json::to_string(&serde_json::json!({
                "mode": "direct",
                "title": job.title,
                "page_id": job.page_id,
                "arguments": prepared.arguments,
                "working_directory": prepared.working_directory,
                "partial_output": prepared.partial_output,
                "paths": job.paths,
            }))
            .unwrap_or_default()
        );
        return EXIT_OK;
    }

    enable_dpi_awareness();
    let tasks = Tasks::new();
    let exit_code = Arc::new(AtomicI32::new(EXIT_JOB_FAILED));
    let state = Box::new(WindowState {
        job_title: job.title.clone(),
        command_head: prepared.arguments.first().cloned().unwrap_or_default(),
        partial_output: prepared.partial_output.clone(),
        open_in_app: run.open_in_app,
        prefs: load_prefs(),
        tasks: tasks.clone(),
        task_id: format!("explorer-{}", std::process::id()),
        exit_code: Arc::clone(&exit_code),
        dpi: NOMINAL_DPI,
        phase: Phase::Running,
        percent: None,
        detail: String::new(),
        input_bytes: input_bytes(&job.paths),
        marquee_offset: 0,
        countdown: 0,
        body_height: 0,
        controls: Controls::default(),
        fonts: Fonts::default(),
    });
    let Some(hwnd) = create_window(state) else {
        return EXIT_JOB_FAILED;
    };
    // SAFETY: hwnd 由 CreateWindowExW 刚建立
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = UpdateWindow(hwnd);
    }
    // SAFETY: create_window 成功后 GWLP_USERDATA 指向 WM_CREATE 里存好的 Box
    let task_id = unsafe { (*(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState)).task_id.clone() };
    let sink = make_sink(hwnd);
    match tasks.start(&task_id, &prepared.arguments, prepared.working_directory.as_deref(), sink) {
        Ok(task) => {
            std::thread::spawn(move || {
                task.wait();
            });
        }
        Err(error) => {
            // 起不了引擎：当作失败收尾，窗口给出「在 zpack 中打开…」
            post_done(
                hwnd,
                DoneEvent { success: false, data: None, error_info: Some(format!("启动 zpack 失败：{error}")), cancelled: false },
            );
        }
    }

    let mut message = MSG::default();
    loop {
        // SAFETY: 标准的消息循环
        let fetched = unsafe { GetMessageW(&mut message, None, 0, 0) }.0;
        if fetched <= 0 {
            break;
        }
        // SAFETY: 刚取到的消息
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    exit_code.load(Ordering::SeqCst)
}

/// 让窗口按 DPI 缩放、字体清晰（进程级，只做一次）
pub fn enable_dpi_awareness() {
    // SAFETY: 纯进程级设置
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// 窗口当前处于哪个阶段
enum Phase {
    /// 引擎在跑
    Running,
    /// 引擎结束了
    Finished { summary: ResultSummary },
}

/// 控件句柄
#[derive(Default)]
struct Controls {
    open_in_app: Option<HWND>,
    open_folder: Option<HWND>,
    ok: Option<HWND>,
    cancel: Option<HWND>,
    check_open_folder: Option<HWND>,
    check_auto_close: Option<HWND>,
}

/// 窗口自己建的两个字体
#[derive(Default)]
struct Fonts {
    body: Option<HFONT>,
    title: Option<HFONT>,
}

/// 进度窗的全部状态（挂在窗口的 `GWLP_USERDATA` 上）
struct WindowState {
    job_title: String,
    command_head: String,
    partial_output: Option<String>,
    open_in_app: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
    prefs: JobWindowPrefs,
    tasks: Tasks,
    task_id: String,
    exit_code: Arc<AtomicI32>,
    dpi: u32,
    phase: Phase,
    percent: Option<f64>,
    detail: String,
    input_bytes: u64,
    marquee_offset: i32,
    countdown: i32,
    /// 完成后正文区的高度（设备像素）
    body_height: i32,
    controls: Controls,
    fonts: Fonts,
}

/// 引擎结束时交给主线程的事实
struct DoneEvent {
    success: bool,
    data: Option<String>,
    error_info: Option<String>,
    cancelled: bool,
}

/// 96 DPI 的像素 → 当前 DPI 的像素
fn scale_px(value: i32, dpi: u32) -> i32 {
    (value as i64 * dpi as i64 / NOMINAL_DPI as i64) as i32
}

/// 建窗：先按名义尺寸开一个，`WM_CREATE` 里按真实 DPI 重排并居中
fn create_window(state: Box<WindowState>) -> Option<HWND> {
    let instance = HINSTANCE(unsafe { GetModuleHandleW(None) }.ok()?.0);
    let class = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(window_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: instance,
        hIcon: HICON::default(),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
        hbrBackground: unsafe { GetSysColorBrush(COLOR_BTNFACE) },
        lpszMenuName: PCWSTR::null(),
        lpszClassName: WINDOW_CLASS,
        hIconSm: HICON::default(),
    };
    // 同一进程第二次建窗时类已存在，返回 0 也无妨
    unsafe {
        RegisterClassExW(&class);
    }
    // SAFETY: 参数都来自常量与刚登记的类
    unsafe {
        CreateWindowExW(
            window_ex_style_flags(),
            WINDOW_CLASS,
            WINDOW_TITLE,
            window_style_flags(),
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CLIENT_WIDTH_PX,
            RUNNING_HEIGHT_PX,
            None,
            None,
            Some(instance),
            Some(Box::into_raw(state) as *const c_void),
        )
    }
    .ok()
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: GWLP_USERDATA 只在本文件里写
    let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
    match msg {
        WM_CREATE => {
            // SAFETY: WM_CREATE 的 lParam 指向有效的 CREATESTRUCTW
            let create = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
            // SAFETY: lpCreateParams 就是 create_window 传进来的 Box 指针，这里接管所有权
            let state = unsafe { Box::from_raw(create.lpCreateParams as *mut WindowState) };
            unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize) };
            // SAFETY: 上一行刚写进去
            let state = unsafe { &mut *(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState) };
            on_create(state, hwnd, create.hInstance);
            LRESULT(0)
        }
        WM_DESTROY => {
            // SAFETY: WM_CREATE 一定先于 WM_DESTROY
            let state = unsafe { &mut *(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState) };
            on_destroy(state, hwnd);
            LRESULT(0)
        }
        _ if state_ptr.is_null() => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        // SAFETY: 到这里 GWLP_USERDATA 一定指向存好的 WindowState
        WM_PAINT => {
            unsafe { on_paint(&*state_ptr, hwnd) };
            LRESULT(0)
        }
        WM_TIMER => {
            unsafe { on_timer(&mut *state_ptr, hwnd, wparam.0) };
            LRESULT(0)
        }
        WM_COMMAND => {
            unsafe { on_command(&mut *state_ptr, hwnd, wparam.0 as isize & 0xFFFF, HWND(lparam.0 as *mut c_void)) };
            LRESULT(0)
        }
        WM_CLOSE => {
            unsafe { on_close(&mut *state_ptr, hwnd) };
            LRESULT(0)
        }
        WM_JOB_PROGRESS => {
            unsafe { on_progress(&mut *state_ptr, hwnd, wparam.0 as isize, lparam.0) };
            LRESULT(0)
        }
        WM_JOB_DONE => {
            unsafe { on_done(&mut *state_ptr, hwnd, lparam.0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn on_create(state: &mut WindowState, hwnd: HWND, instance: HINSTANCE) {
    // SAFETY: 窗口自身的查询
    state.dpi = unsafe { GetDpiForWindow(hwnd) }.max(NOMINAL_DPI);
    create_fonts(state);
    let dpi = state.dpi;
    let button_row = RUNNING_HEIGHT_PX - BOTTOM_PADDING_PX - BUTTON_HEIGHT_PX;
    let check_row = button_row - BUTTONS_GAP_PX - CHECK_HEIGHT_PX;
    let make_control = |text: PCWSTR, style: WINDOW_STYLE, x: i32, y: i32, width: i32, height: i32, id: isize| -> Option<HWND> {
        // SAFETY: 参数都来自常量；父窗口与实例有效
        unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("BUTTON"),
                text,
                WS_CHILD | WS_VISIBLE | style,
                scale_px(x, dpi),
                scale_px(y, dpi),
                scale_px(width, dpi),
                scale_px(height, dpi),
                Some(hwnd),
                Some(HMENU(id as *mut c_void)),
                Some(instance),
                None,
            )
        }
        .ok()
    };
    state.controls.cancel = make_control(w!("取消"), WINDOW_STYLE(BS_PUSHBUTTON as u32), 300, button_row, 100, BUTTON_HEIGHT_PX, ID_CANCEL);
    state.controls.ok = make_control(w!("确定"), WINDOW_STYLE(BS_PUSHBUTTON as u32), 300, button_row, 100, BUTTON_HEIGHT_PX, ID_OK);
    state.controls.open_folder = make_control(w!("打开文件夹"), WINDOW_STYLE(BS_PUSHBUTTON as u32), 180, button_row, 110, BUTTON_HEIGHT_PX, ID_OPEN_FOLDER);
    state.controls.open_in_app = make_control(w!("在 zpack 中打开…"), WINDOW_STYLE(BS_PUSHBUTTON as u32), MARGIN_PX, button_row, 150, BUTTON_HEIGHT_PX, ID_OPEN_IN_APP);
    state.controls.check_open_folder = make_control(CHECK_OPEN_FOLDER_LABEL, WINDOW_STYLE(BS_AUTOCHECKBOX as u32), MARGIN_PX, check_row, 190, CHECK_HEIGHT_PX, ID_CHECK_OPEN_FOLDER);
    state.controls.check_auto_close = make_control(CHECK_AUTO_CLOSE_LABEL, WINDOW_STYLE(BS_AUTOCHECKBOX as u32), 220, check_row, 180, CHECK_HEIGHT_PX, ID_CHECK_AUTO_CLOSE);

    let controls: Vec<HWND> = [
        state.controls.cancel,
        state.controls.ok,
        state.controls.open_folder,
        state.controls.open_in_app,
        state.controls.check_open_folder,
        state.controls.check_auto_close,
    ]
    .into_iter()
    .flatten()
    .collect();
    if let Some(body_font) = state.fonts.body {
        for control in &controls {
            // SAFETY: control 是刚建的子窗口
            unsafe {
                SendMessageW(*control, WM_SETFONT, Some(WPARAM(body_font.0 as usize)), Some(LPARAM(1)));
            }
        }
    }
    for (control, checked) in [
        (state.controls.check_open_folder, state.prefs.open_folder_after),
        (state.controls.check_auto_close, state.prefs.auto_close_after),
    ] {
        if let Some(control) = control {
            // SAFETY: control 是刚建的子窗口
            unsafe {
                SendMessageW(control, BM_SETCHECK, Some(WPARAM(if checked { BST_CHECKED as usize } else { 0 })), None);
            }
        }
    }
    // 运行中只露「取消」
    for control in [state.controls.ok, state.controls.open_folder, state.controls.open_in_app].into_iter().flatten() {
        show_control(Some(control), false);
    }
    state.marquee_offset = 0;
    // SAFETY: 窗口自己的定时器
    unsafe {
        SetTimer(Some(hwnd), TIMER_MARQUEE, MARQUEE_INTERVAL_MS, None);
    }
    resize_client(hwnd, dpi, scale_px(RUNNING_HEIGHT_PX, dpi));
}

fn on_destroy(state: &mut WindowState, hwnd: HWND) {
    save_prefs(&state.prefs);
    // SAFETY: 窗口自己的定时器与字体
    unsafe {
        let _ = KillTimer(Some(hwnd), TIMER_MARQUEE);
        let _ = KillTimer(Some(hwnd), TIMER_COUNTDOWN);
        for font in [state.fonts.body, state.fonts.title].into_iter().flatten() {
            let _ = DeleteObject(HGDIOBJ(font.0));
        }
    }
    let exit_code = state.exit_code.load(Ordering::SeqCst);
    // SAFETY: state 来自 GWLP_USERDATA 里的 Box，这里交回所有权并释放
    unsafe {
        drop(Box::from_raw(state as *mut WindowState));
        PostQuitMessage(exit_code);
    }
}

fn create_fonts(state: &mut WindowState) {
    // SAFETY: NONCLIENTMETRICSW 是纯数据结构，清零即有效
    let mut metrics: NONCLIENTMETRICSW = unsafe { std::mem::zeroed() };
    metrics.cbSize = std::mem::size_of::<NONCLIENTMETRICSW>() as u32;
    // SAFETY: metrics 指向本函数栈上的有效结构体
    let fetched = unsafe {
        SystemParametersInfoW(
            SPI_GETNONCLIENTMETRICS,
            metrics.cbSize,
            Some(&mut metrics as *mut NONCLIENTMETRICSW as *mut c_void),
            Default::default(),
        )
    }
    .is_ok();
    let mut body = if fetched { metrics.lfMessageFont } else { fallback_logfont() };
    if body.lfHeight == 0 {
        body.lfHeight = -FALLBACK_FONT_PX;
    }
    body.lfHeight = scale_px(body.lfHeight, state.dpi);
    let mut title = body;
    title.lfWeight = FONT_WEIGHT_SEMIBOLD;
    title.lfHeight = -scale_px(TITLE_FONT_PX, state.dpi);
    // SAFETY: 参数是完整的 LOGFONTW
    state.fonts.body = Some(unsafe { CreateFontIndirectW(&body) });
    state.fonts.title = Some(unsafe { CreateFontIndirectW(&title) });
}

/// 取不到系统消息字体时的底稿：微软雅黑 9pt
fn fallback_logfont() -> LOGFONTW {
    // SAFETY: LOGFONTW 是纯数据结构
    let mut font: LOGFONTW = unsafe { std::mem::zeroed() };
    font.lfHeight = -FALLBACK_FONT_PX;
    font.lfCharSet = DEFAULT_CHARSET;
    for (slot, unit) in font.lfFaceName.iter_mut().zip("Microsoft YaHei UI".encode_utf16()) {
        *slot = unit;
    }
    font
}

fn heading_color() -> COLORREF {
    // SAFETY: 纯查询
    COLORREF(unsafe { GetSysColor(COLOR_WINDOWTEXT) })
}

fn detail_color() -> COLORREF {
    // SAFETY: 纯查询
    COLORREF(unsafe { GetSysColor(COLOR_GRAYTEXT) })
}

/// 进度条的矩形（设备像素）
fn bar_rect(dpi: u32) -> RECT {
    RECT {
        left: scale_px(MARGIN_PX, dpi),
        top: scale_px(BODY_TOP_PX, dpi),
        right: scale_px(CLIENT_WIDTH_PX - MARGIN_PX, dpi),
        bottom: scale_px(BODY_TOP_PX + BAR_HEIGHT_PX, dpi),
    }
}

fn on_paint(state: &WindowState, hwnd: HWND) {
    let mut paint = PAINTSTRUCT::default();
    // SAFETY: 标准的 WM_PAINT 流程
    let hdc = unsafe { BeginPaint(hwnd, &mut paint) };
    let dpi = state.dpi;
    let left = scale_px(MARGIN_PX, dpi);
    let right = scale_px(CLIENT_WIDTH_PX - MARGIN_PX, dpi);
    let title_font = state.fonts.title.unwrap_or_default();
    let body_font = state.fonts.body.unwrap_or_default();

    let heading = match &state.phase {
        Phase::Running => format!("正在{}…", state.job_title),
        Phase::Finished { summary, .. } => summary.title.clone(),
    };
    draw_text(
        hdc,
        &heading,
        RECT {
            left,
            top: scale_px(TITLE_TOP_PX, dpi),
            right,
            bottom: scale_px(TITLE_TOP_PX + TITLE_HEIGHT_PX, dpi),
        },
        heading_color(),
        title_font,
        DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
    );

    match &state.phase {
        Phase::Running => {
            draw_progress_bar(state, hdc, bar_rect(dpi));
            let detail = if state.detail.is_empty() {
                format!("共 {}", human_size(state.input_bytes))
            } else {
                state.detail.clone()
            };
            draw_text(
                hdc,
                &detail,
                RECT {
                    left,
                    top: scale_px(DETAIL_TOP_PX, dpi),
                    right,
                    bottom: scale_px(DETAIL_TOP_PX + DETAIL_HEIGHT_PX, dpi),
                },
                detail_color(),
                body_font,
                DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
            );
        }
        Phase::Finished { summary, .. } => {
            draw_text(
                hdc,
                &summary.body,
                RECT {
                    left,
                    top: scale_px(BODY_TOP_PX, dpi),
                    right,
                    bottom: scale_px(BODY_TOP_PX, dpi) + state.body_height,
                },
                heading_color(),
                body_font,
                DT_WORDBREAK | DT_NOPREFIX,
            );
        }
    }
    // SAFETY: 与 BeginPaint 配对
    unsafe {
        let _ = EndPaint(hwnd, &paint);
    }
}

fn draw_progress_bar(state: &WindowState, hdc: HDC, bar: RECT) {
    let width = bar.right - bar.left;
    let dpi = state.dpi;
    // SAFETY: GDI 画矩形
    unsafe {
        let _ = FillRect(hdc, &bar, GetSysColorBrush(COLOR_BTNFACE));
        match state.percent {
            Some(percent) => {
                let filled = (f64::from(width) * percent.clamp(0.0, 100.0) / 100.0) as i32;
                let fill = RECT { right: bar.left + filled, ..bar };
                let _ = FillRect(hdc, &fill, GetSysColorBrush(COLOR_HIGHLIGHT));
                // 百分比写在条右侧的空白里；条太短就居中盖在条上
                let label = format!("{percent:.1}%");
                let label_width = scale_px(PERCENT_LABEL_PX, dpi);
                let beside = RECT { left: bar.left + filled + 8, right: (bar.left + filled + 8 + label_width).min(bar.right), top: bar.top, bottom: bar.bottom };
                if beside.right - beside.left >= label_width {
                    draw_text(hdc, &label, beside, heading_color(), state.fonts.body.unwrap_or_default(), DT_SINGLELINE | DT_VCENTER | DT_LEFT);
                } else {
                    draw_text(hdc, &label, bar, heading_color(), state.fonts.body.unwrap_or_default(), DT_SINGLELINE | DT_VCENTER | DT_CENTER);
                }
            }
            None => {
                let step = scale_px(MARQUEE_STEP_PX, dpi).max(1);
                let band = scale_px(MARQUEE_BAND_PX, dpi);
                let travel = width + band;
                let band_left = bar.left + (state.marquee_offset * step) % travel - band;
                let visible = RECT {
                    left: band_left.max(bar.left),
                    right: (band_left + band).min(bar.right),
                    top: bar.top,
                    bottom: bar.bottom,
                };
                if visible.right > visible.left {
                    let _ = FillRect(hdc, &visible, GetSysColorBrush(COLOR_HIGHLIGHT));
                }
            }
        }
    }
}

fn draw_text(hdc: HDC, text: &str, rect: RECT, color: COLORREF, font: HFONT, format: DRAW_TEXT_FORMAT) {
    let mut units: Vec<u16> = text.encode_utf16().collect();
    let mut rect = rect;
    // SAFETY: 标准的 GDI 文字绘制；units 在调用期间一直有效
    unsafe {
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, color);
        let previous = SelectObject(hdc, HGDIOBJ(font.0));
        let _ = DrawTextW(hdc, &mut units, &mut rect, format | DT_NOPREFIX);
        SelectObject(hdc, previous);
    }
}

fn on_timer(state: &mut WindowState, hwnd: HWND, timer_id: usize) {
    if timer_id == TIMER_MARQUEE {
        if matches!(state.phase, Phase::Running) && state.percent.is_none() {
            let step = scale_px(MARQUEE_STEP_PX, state.dpi).max(1);
            let bar = bar_rect(state.dpi);
            let travel = ((bar.right - bar.left) + scale_px(MARQUEE_BAND_PX, state.dpi)) / step;
            state.marquee_offset = (state.marquee_offset + 1) % travel.max(2);
            // SAFETY: 窗口自身的重绘请求
            unsafe {
                let _ = InvalidateRect(Some(hwnd), Some(&bar), false);
            }
        }
        return;
    }
    if timer_id == TIMER_COUNTDOWN {
        state.countdown -= 1;
        if state.countdown <= 0 {
            // SAFETY: 窗口自己的定时器
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_COUNTDOWN);
            }
            if state.prefs.auto_close_after {
                close_window(state, hwnd);
            } else {
                set_button_text(state.controls.ok, "确定");
            }
        } else {
            set_button_text(state.controls.ok, &format!("确定 ({})", state.countdown));
        }
    }
}

fn on_command(state: &mut WindowState, hwnd: HWND, id: isize, control: HWND) {
    match id {
        ID_CANCEL => cancel_job(state, hwnd),
        ID_OK => close_window(state, hwnd),
        ID_OPEN_FOLDER => {
            if let Phase::Finished { summary: ResultSummary { reveal_path: Some(path), .. }, .. } = &state.phase {
                reveal_in_explorer(path);
            }
        }
        ID_OPEN_IN_APP => {
            if let Err(error) = (state.open_in_app)() {
                report_error(hwnd, &error);
            }
            close_window(state, hwnd);
        }
        ID_CHECK_OPEN_FOLDER => state.prefs.open_folder_after = is_checked(control),
        ID_CHECK_AUTO_CLOSE => state.prefs.auto_close_after = is_checked(control),
        _ => {}
    }
}

fn on_close(state: &mut WindowState, hwnd: HWND) {
    if matches!(state.phase, Phase::Running) {
        cancel_job(state, hwnd);
    } else {
        close_window(state, hwnd);
    }
}

fn on_progress(state: &mut WindowState, hwnd: HWND, percent_fixed: isize, detail_ptr: isize) {
    // SAFETY: lParam 是 sink 线程 Box::into_raw 的 String
    let detail = unsafe { Box::from_raw(detail_ptr as *mut String) };
    state.percent = if percent_fixed < 0 { None } else { Some(percent_fixed as f64 / 10.0) };
    state.detail = *detail;
    // SAFETY: 窗口自身的重绘请求
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

fn on_done(state: &mut WindowState, hwnd: HWND, done_ptr: isize) {
    // SAFETY: lParam 是 sink 线程 Box::into_raw 的 DoneEvent
    let done = unsafe { Box::from_raw(done_ptr as *mut DoneEvent) };
    // SAFETY: 窗口自己的定时器
    unsafe {
        let _ = KillTimer(Some(hwnd), TIMER_MARQUEE);
    }
    if done.cancelled {
        // 取消：删半成品，直接关窗（与 macOS 一致）
        if let Some(partial) = &state.partial_output {
            let _ = std::fs::remove_file(partial);
        }
        state.exit_code.store(EXIT_JOB_FAILED, Ordering::SeqCst);
        close_window(state, hwnd);
        return;
    }
    let data = done
        .data
        .as_deref()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok());
    let summary = build_result_summary(
        done.success,
        &state.job_title,
        &state.command_head,
        data.as_ref(),
        done.error_info.as_deref(),
        state.partial_output.as_deref(),
    );
    state.exit_code.store(if done.success { EXIT_OK } else { EXIT_JOB_FAILED }, Ordering::SeqCst);
    let offer_open_in_app = !done.success || state.command_head == COMMAND_HASH;
    let reveal = summary.reveal_path.clone();
    state.phase = Phase::Finished { summary };

    show_control(state.controls.cancel, false);
    show_control(state.controls.ok, true);
    show_control(state.controls.open_folder, reveal.is_some());
    show_control(state.controls.open_in_app, offer_open_in_app);
    relayout_finished(state, hwnd);
    // SAFETY: 窗口自身的重绘请求
    unsafe {
        let _ = InvalidateRect(Some(hwnd), None, true);
    }
    if done.success {
        if state.prefs.open_folder_after && let Some(path) = reveal {
            reveal_in_explorer(&path);
        }
        state.countdown = COUNTDOWN_SECONDS;
        set_button_text(state.controls.ok, &format!("确定 ({})", state.countdown));
        // SAFETY: 窗口自己的定时器
        unsafe {
            SetTimer(Some(hwnd), TIMER_COUNTDOWN, COUNTDOWN_INTERVAL_MS, None);
        }
    } else {
        set_button_text(state.controls.ok, "确定");
    }
}

/// 按正文行数放大窗口并重排控件
fn relayout_finished(state: &mut WindowState, hwnd: HWND) {
    let body = match &state.phase {
        Phase::Finished { summary, .. } => summary.body.clone(),
        Phase::Running => String::new(),
    };
    let lines: usize = body
        .lines()
        .map(|line| line.chars().count().div_ceil(BODY_CHARS_PER_LINE))
        .sum();
    let body_height = scale_px((lines.max(1) as i32 * LINE_HEIGHT_PX).min(BODY_MAX_HEIGHT_PX), state.dpi);
    state.body_height = body_height;
    let check_row = scale_px(BODY_TOP_PX, state.dpi) + body_height + scale_px(CHECKS_GAP_PX, state.dpi);
    let dpi = state.dpi;
    let button_row = check_row + scale_px(CHECK_HEIGHT_PX + BUTTONS_GAP_PX, dpi);
    for (control, x, width) in [(state.controls.check_open_folder, MARGIN_PX, 190), (state.controls.check_auto_close, 220, 180)] {
        if let Some(control) = control {
            // SAFETY: 本窗口的子窗口
            unsafe {
                let _ = MoveWindow(control, scale_px(x, dpi), check_row, scale_px(width, dpi), scale_px(CHECK_HEIGHT_PX, dpi), true);
            }
        }
    }
    for (control, x, width) in [
        (state.controls.open_in_app, MARGIN_PX, 150),
        (state.controls.open_folder, 180, 110),
        (state.controls.ok, 300, 100),
        (state.controls.cancel, 300, 100),
    ] {
        if let Some(control) = control {
            // SAFETY: 本窗口的子窗口
            unsafe {
                let _ = MoveWindow(control, scale_px(x, dpi), button_row, scale_px(width, dpi), scale_px(BUTTON_HEIGHT_PX, dpi), true);
            }
        }
    }
    resize_client(hwnd, dpi, button_row + scale_px(BUTTON_HEIGHT_PX + BOTTOM_PADDING_PX, dpi));
}

/// 把客户区调成 `client_height` 个设备像素，并在屏幕上居中
fn resize_client(hwnd: HWND, dpi: u32, client_height: i32) {
    let mut frame = RECT { left: 0, top: 0, right: scale_px(CLIENT_WIDTH_PX, dpi), bottom: client_height };
    // SAFETY: 纯计算
    unsafe {
        let _ = AdjustWindowRectEx(&mut frame, window_style_flags(), false, window_ex_style_flags());
    }
    let width = frame.right - frame.left;
    let height = frame.bottom - frame.top;
    // SAFETY: 读屏幕尺寸
    let (screen_w, screen_h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let x = (screen_w - width).max(0) / 2;
    let y = (screen_h - height).max(0) / 2;
    // SAFETY: 本窗口
    unsafe {
        let _ = SetWindowPos(hwnd, None, x, y, width, height, SWP_NOMOVE | SWP_NOZORDER);
    }
}

/// 哈希类任务的命令头：它们完成后要给「在 zpack 中打开…」
const COMMAND_HASH: &str = "hash";

/// 引擎事件 → 窗口消息（引擎在别的线程上回调）
fn make_sink(hwnd: HWND) -> Sink {
    let target = hwnd.0 as isize;
    Arc::new(move |event: Event| match event {
        Event::Progress(progress) => post_progress(target, &progress),
        Event::Done(reply) => post_reply(target, &reply),
        Event::Log { .. } => {}
    })
}

fn post_progress(target: isize, progress: &Progress) {
    let percent_fixed = progress
        .percent
        .map(|percent| (percent.clamp(0.0, 100.0) * 10.0) as isize)
        .unwrap_or(-1);
    let detail = Box::into_raw(Box::new(progress.detail.clone()));
    // SAFETY: target 是本进程窗口句柄的数值形式
    let posted = unsafe {
        PostMessageW(
            Some(HWND(target as *mut c_void)),
            WM_JOB_PROGRESS,
            WPARAM(percent_fixed as usize),
            LPARAM(detail as isize),
        )
    };
    if posted.is_err() {
        // 窗口已经没了：把刚才交出去的堆内存收回来
        // SAFETY: 与上面的 Box::into_raw 成对
        unsafe {
            drop(Box::from_raw(detail));
        }
    }
}

fn post_reply(target: isize, reply: &Reply) {
    post_done_raw(
        target,
        DoneEvent {
            success: reply.exit_code == 0,
            data: reply.data.clone(),
            error_info: reply.error_info.clone(),
            cancelled: reply.cancelled,
        },
    );
}

fn post_done(hwnd: HWND, event: DoneEvent) {
    post_done_raw(hwnd.0 as isize, event);
}

fn post_done_raw(target: isize, event: DoneEvent) {
    let boxed = Box::into_raw(Box::new(event));
    // SAFETY: target 是本进程窗口句柄的数值形式
    let posted = unsafe {
        PostMessageW(Some(HWND(target as *mut c_void)), WM_JOB_DONE, WPARAM(0), LPARAM(boxed as isize))
    };
    if posted.is_err() {
        // 窗口已经没了：收回堆内存
        // SAFETY: 与 Box::into_raw 成对
        unsafe {
            drop(Box::from_raw(boxed));
        }
    }
}

fn cancel_job(state: &mut WindowState, hwnd: HWND) {
    state.exit_code.store(EXIT_JOB_FAILED, Ordering::SeqCst);
    // 取消成功时引擎被结束，Done 事件会带着 cancelled 回来关窗；找不到任务就直接关
    if !state.tasks.cancel(&state.task_id) {
        close_window(state, hwnd);
    }
}

fn close_window(state: &mut WindowState, hwnd: HWND) {
    save_prefs(&state.prefs);
    // SAFETY: 本窗口
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

fn is_checked(control: HWND) -> bool {
    // SAFETY: 标准的按钮消息
    unsafe { SendMessageW(control, BM_GETCHECK, None, None) }.0 == BST_CHECKED
}

fn set_button_text(control: Option<HWND>, text: &str) {
    if let Some(control) = control {
        let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: control 是本窗口的子窗口；units 在调用期间有效
        unsafe {
            let _ = SetWindowTextW(control, PCWSTR(units.as_ptr()));
        }
    }
}

fn show_control(control: Option<HWND>, show: bool) {
    if let Some(control) = control {
        // SAFETY: control 是本窗口的子窗口
        unsafe {
            let _ = ShowWindow(control, if show { SW_SHOW } else { SW_HIDE });
        }
    }
}

/// 在资源管理器里定位产物
fn reveal_in_explorer(path: &str) {
    let _ = Command::new("explorer.exe")
        .raw_arg(format!("/select,\"{path}\""))
        .creation_flags(CREATE_NO_WINDOW.0)
        .spawn();
}

fn report_error(hwnd: HWND, message: &str) {
    let units: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: 标准的消息框
    unsafe {
        MessageBoxW(Some(hwnd), PCWSTR(units.as_ptr()), WINDOW_TITLE, MB_OK | MB_ICONERROR);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefs_round_trip_and_default_to_auto_close() {
        assert_eq!(JobWindowPrefs::default(), JobWindowPrefs { open_folder_after: false, auto_close_after: true });
        let prefs = JobWindowPrefs { open_folder_after: true, auto_close_after: false };
        let text = serde_json::to_string(&prefs).expect("序列化");
        assert_eq!(serde_json::from_str::<JobWindowPrefs>(&text).expect("反序列化"), prefs);
        assert_eq!(serde_json::from_str::<JobWindowPrefs>("{}").expect("空对象"), JobWindowPrefs::default());
        assert!(serde_json::from_str::<JobWindowPrefs>("not json").is_err());
    }

    #[test]
    fn scaling_follows_dpi() {
        assert_eq!(scale_px(100, 96), 100);
        assert_eq!(scale_px(100, 144), 150);
        assert_eq!(scale_px(100, 192), 200);
    }
}
