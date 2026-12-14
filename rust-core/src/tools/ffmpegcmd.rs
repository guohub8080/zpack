//! `zpack ffmpeg <原版任意参数...>`：官方 ffmpeg CLI 的进程内直调——`cli/ffmpeg.go` 的移植。
//!
//! **契约唯一的例外**：stdout / stderr / 退出码全是 ffmpeg 的原生语义，不走 JSON 信封
//! （stdout 可以是二进制媒体流，`-f mp4 pipe:1` 这类场景必需）。ffmpeg 的 main 调完直接写进程的
//! fd 1 / fd 2，这里返回的 Outcome 不带输出字节、只带退出码。
//!
//! 同一个直调还支撑两个内部命令 `zpack __ffmpeg …` / `zpack __ffprobe …`：媒体引擎给工具起子进程时用
//! （见 `media::toolprocess`）。它们不进帮助目录、不打开始日志、原生语义照旧。

use crate::contract::Outcome;
use crate::media::ffmpegcli;
use crate::media::ffmpegcli::Tool;

/// 缺参数时的用法文案
const USAGE_TEXT: &str = "用法: zpack ffmpeg <原版任意参数...>（如 zpack ffmpeg -i in.mp4 out.mp3）\n原版 CLI 全量直调：stdout/stderr/退出码均为 ffmpeg 原生语义";

/// 进程内直调。没有参数 → 用法；库不在 → 需完整版
pub fn run_ffmpeg(command_args: &[String]) -> Outcome {
    if command_args.is_empty() {
        return Outcome::error(USAGE_TEXT);
    }
    passthrough(Tool::Ffmpeg, command_args)
}

/// 内部命令的出口：argv 的第一个词是 `__ffmpeg` / `__ffprobe` 就直调，否则 None（不是内部命令）
pub fn run_internal_tool(argv: &[String]) -> Option<Outcome> {
    let tool = Tool::from_internal_command(argv.first()?)?;
    // 子进程里工具要像原生进程一样响应信号：zpack 入口装的取消处理器（只置标记位）还原成缺省处置
    restore_native_signal_defaults();
    Some(passthrough(tool, &argv[1..]))
}

/// 透传：退出码原样（失败时 ffmpeg 返回负的错误码，进程退出时取低 8 位——与 Go 的 os.Exit(int(ret)) 一致）
fn passthrough(tool: Tool, command_args: &[String]) -> Outcome {
    if !tool.available() {
        return Outcome::error(ffmpegcli::needs_full_build_text(tool.name()));
    }
    // argv 里不会有 NUL（操作系统传进来的参数以 NUL 分隔）
    let args: Vec<std::ffi::CString> = command_args
        .iter()
        .filter_map(|arg| std::ffi::CString::new(arg.as_str()).ok())
        .collect();
    let exit_code = ffmpegcli::run_once(tool, &args).unwrap_or(1);
    Outcome {
        stdout: Vec::new(),
        stderr: Vec::new(),
        exit_code,
    }
}

#[cfg(unix)]
fn restore_native_signal_defaults() {
    // SAFETY: 只改本进程的两个信号处置
    unsafe {
        libc::signal(libc::SIGINT, libc::SIG_DFL);
        libc::signal(libc::SIGTERM, libc::SIG_DFL);
    }
}

#[cfg(not(unix))]
fn restore_native_signal_defaults() {}
