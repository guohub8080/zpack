//! zpack CLI 的二进制入口（薄）：把 argv 交给 rust-core 的契约层，把结果字节写回 stdio。
//! 引擎不写流、不退出——进程边界只有这一处。

mod debuglog;

use std::backtrace::Backtrace;
use std::io::Write;
use std::sync::Mutex;

/// 最近一次 panic 的消息与堆栈（供 `catch_unwind` 后落盘到 `Debug/` 排障目录）
static LAST_PANIC_DETAIL: Mutex<Option<String>> = Mutex::new(None);

fn main() {
    restore_sigpipe_default();
    install_cancel_signal_handler();
    install_panic_capture_hook();
    // args_os → 有损转换：参数里的非法 UTF-8 不会让进程 panic
    let argv: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let (outcome, is_panic) = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        rust_core::contract::run_with_process_io(&argv)
    })) {
        Ok(outcome) => (outcome, false),
        // stdout 此时是零字节：给出完整的失败信封，守住「exit 0 ⇔ is_success:true」
        Err(_) => (
            rust_core::contract::Outcome::error("内部错误：命令执行时发生异常"),
            true,
        ),
    };
    if is_panic || outcome.exit_code != 0 {
        let panic_detail = if is_panic {
            LAST_PANIC_DETAIL
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
        } else {
            None
        };
        debuglog::record_failure(&debuglog::FailureReport {
            argv: &argv,
            exit_code: outcome.exit_code,
            is_panic,
            panic_detail: panic_detail.as_deref(),
            stdout: &outcome.stdout,
            stderr: &outcome.stderr,
        });
    }
    let mut stdout = std::io::stdout().lock();
    let _ = stdout.write_all(&outcome.stdout);
    let _ = stdout.flush();
    let mut stderr = std::io::stderr().lock();
    let _ = stderr.write_all(&outcome.stderr);
    let _ = stderr.flush();
    std::process::exit(outcome.exit_code);
}

/// 捕获未处理 panic 的位置、文案与完整调用栈，方便写入 `Debug/` 排障文件
fn install_panic_capture_hook() {
    std::panic::set_hook(Box::new(|info| {
        let location = info
            .location()
            .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()))
            .unwrap_or_else(|| "<unknown>".to_owned());
        let payload = if let Some(text) = info.payload().downcast_ref::<&str>() {
            (*text).to_owned()
        } else if let Some(text) = info.payload().downcast_ref::<String>() {
            text.clone()
        } else {
            "non-string panic payload".to_owned()
        };
        let trace = Backtrace::force_capture();
        let detail = format!("panic at {location}: {payload}\n\nBacktrace:\n{trace}");
        *LAST_PANIC_DETAIL
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(detail);
    }));
}

/// Ctrl+C / SIGTERM：第一次优雅取消（引擎在检查点上收尾、如实报取消），第二次不等清理直接走。
/// 对应 Go CLI 的 `signal.Notify` + `core.RequestCancel()` + 第二次 `os.Exit(130)`
#[cfg(unix)]
fn install_cancel_signal_handler() {
    // 信号处理器的地址在 libc 的类型里是个整数：先转指针再转，绕开「函数直接转整数」的告警
    let handler_address = handle_cancel_signal as *const () as libc::sighandler_t;
    unsafe {
        libc::signal(libc::SIGINT, handler_address);
        libc::signal(libc::SIGTERM, handler_address);
    }
}

#[cfg(not(unix))]
fn install_cancel_signal_handler() {}

/// 信号处理器：只碰原子标记（异步信号安全）；已经在取消中又来一次信号才直接退出
#[cfg(unix)]
extern "C" fn handle_cancel_signal(_signal_number: libc::c_int) {
    if rust_core::archive::cancel::on_cancel_signal() {
        // 等不到清理了：不走 atexit、不刷缓冲，立刻终止。
        // 媒体引擎正在跑的子进程收不到只发给本进程的信号——先结束它，不然本进程一走它就是孤儿
        rust_core::archive::cancel::kill_registered_child();
        unsafe {
            libc::_exit(130);
        }
    }
}

/// Rust 运行时启动时把 SIGPIPE 设成忽略；Unix 命令行工具的惯例（也是 Go CLI 的行为）是
/// 输出管道被关闭时直接被信号终结（`zpack skill | head -1` 的退出码是 141，而不是静默成功）
#[cfg(unix)]
fn restore_sigpipe_default() {
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}

#[cfg(not(unix))]
fn restore_sigpipe_default() {}
